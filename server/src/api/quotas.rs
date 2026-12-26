use std::collections::{HashMap, HashSet};

use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::Deserialize;
use serde_json::{json, Value};

use super::usage::{utc_bound_from_local_naive, USAGE_ESTIMATION_NOTE, USAGE_PRICE_NOTE};
use super::{ok, ApiError, ApiResult};
use crate::models::{new_id, now, Quota};
use crate::state::AppState;

const MAX_TOKEN_LIMIT: i64 = 1_000_000_000_000;

fn clean(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn parse_bound_date(raw: &str, field: &str) -> Result<NaiveDate, ApiError> {
    NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d")
        .map_err(|_| ApiError::bad(format!("{field} 需为 YYYY-MM-DD 日期")))
}

fn parse_as_of(raw: Option<&str>) -> Result<DateTime<Local>, ApiError> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Local::now());
    };
    if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        let naive = date
            .and_hms_opt(0, 0, 0)
            .ok_or_else(|| ApiError::bad("as_of 日期无效"))?;
        return Local
            .from_local_datetime(&naive)
            .single()
            .ok_or_else(|| ApiError::bad("as_of 无法转换为本地时间"));
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(text) {
        return Ok(dt.with_timezone(&Local));
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(text, fmt) {
            if let Some(dt) = Local.from_local_datetime(&naive).single() {
                return Ok(dt);
            }
        }
    }
    Err(ApiError::bad(format!(
        "as_of 时间格式无效：{text}（支持 YYYY-MM-DD、YYYY-MM-DDTHH:MM 或 RFC3339）"
    )))
}

fn local_date_from_utc(value: &str) -> Option<NaiveDate> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&Local).date_naive())
}

fn local_start_utc(date: NaiveDate) -> Result<String, ApiError> {
    let naive = date
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| ApiError::bad("无效日期"))?;
    utc_bound_from_local_naive(naive)
}

fn prev_month(year: i32, month: u32) -> (i32, u32) {
    if month == 1 {
        (year - 1, 12)
    } else {
        (year, month - 1)
    }
}

fn next_month(year: i32, month: u32) -> (i32, u32) {
    if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PeriodInfo {
    pub start_at: String,
    pub end_at: Option<String>,
    pub cycle_label: String,
}

pub(crate) fn monthly_period(
    reset_day: i64,
    period_start: Option<&str>,
    as_of: DateTime<Local>,
) -> Result<PeriodInfo, ApiError> {
    let reset_day = reset_day.clamp(1, 28) as u32;
    let today = as_of.date_naive();
    let (y, m) = (today.year(), today.month());
    let candidate = if today.day() >= reset_day {
        NaiveDate::from_ymd_opt(y, m, reset_day)
            .ok_or_else(|| ApiError::bad("无法计算月度周期"))?
    } else {
        let (py, pm) = prev_month(y, m);
        NaiveDate::from_ymd_opt(py, pm, reset_day)
            .ok_or_else(|| ApiError::bad("无法计算月度周期"))?
    };
    let mut start = candidate;
    if let Some(anchor_raw) = period_start {
        if let Ok(anchor) = parse_bound_date(anchor_raw, "period_start") {
            if anchor <= today && anchor > start {
                start = anchor;
            }
        }
    }
    let next = if start.day() < reset_day {
        NaiveDate::from_ymd_opt(start.year(), start.month(), reset_day)
            .ok_or_else(|| ApiError::bad("无法计算月度周期结束"))?
    } else {
        let (ny, nm) = next_month(start.year(), start.month());
        NaiveDate::from_ymd_opt(ny, nm, reset_day)
            .ok_or_else(|| ApiError::bad("无法计算月度周期结束"))?
    };
    let start_at = local_start_utc(start)?;
    let end_at = local_start_utc(next)?;
    Ok(PeriodInfo {
        start_at,
        end_at: Some(end_at),
        cycle_label: start.format("%Y-%m").to_string(),
    })
}

pub(crate) fn cumulative_period(
    period_start: Option<&str>,
    fallback_start_at: &str,
) -> Result<PeriodInfo, ApiError> {
    let start_at = if let Some(raw) = period_start {
        let date = parse_bound_date(raw, "period_start")?;
        local_start_utc(date)?
    } else {
        fallback_start_at.to_string()
    };
    Ok(PeriodInfo {
        start_at,
        end_at: None,
        cycle_label: "累计".to_string(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuotaState {
    Unset,
    Disabled,
    Normal,
    Warning,
    Reached,
    Exceeded,
}

impl QuotaState {
    fn as_str(self) -> &'static str {
        match self {
            QuotaState::Unset => "unset",
            QuotaState::Disabled => "disabled",
            QuotaState::Normal => "normal",
            QuotaState::Warning => "warning",
            QuotaState::Reached => "reached",
            QuotaState::Exceeded => "exceeded",
        }
    }
    fn severity(self) -> i32 {
        match self {
            QuotaState::Unset => 0,
            QuotaState::Disabled => 1,
            QuotaState::Normal => 2,
            QuotaState::Warning => 3,
            QuotaState::Reached => 4,
            QuotaState::Exceeded => 5,
        }
    }
}

fn limit_state(used: f64, limit: f64, threshold: f64, is_cost: bool) -> QuotaState {
    if limit <= 0.0 {
        return QuotaState::Normal;
    }
    let ratio = used / limit;
    if is_cost {
        if (used - limit).abs() <= 1e-9 {
            return QuotaState::Reached;
        }
        if used > limit {
            return QuotaState::Exceeded;
        }
    } else if (used - limit).abs() < f64::EPSILON {
        return QuotaState::Reached;
    } else if used > limit {
        return QuotaState::Exceeded;
    }
    if ratio * 100.0 >= threshold {
        QuotaState::Warning
    } else {
        QuotaState::Normal
    }
}

fn compute_state(
    quota: &Quota,
    used_tokens: i64,
    used_cost: f64,
) -> (QuotaState, f64, i64, f64) {
    let token_limit = quota.token_limit.max(0);
    let cost_limit = quota.cost_limit_usd.max(0.0);
    let has_token = token_limit > 0;
    let has_cost = cost_limit > 0.0;
    let over_tokens = if has_token {
        (used_tokens - token_limit).max(0)
    } else {
        0
    };
    let over_cost = if has_cost {
        (used_cost - cost_limit).max(0.0)
    } else {
        0.0
    };
    let mut ratio = 0.0f64;
    if has_token {
        ratio = ratio.max(used_tokens as f64 / token_limit as f64);
    }
    if has_cost {
        ratio = ratio.max(used_cost / cost_limit);
    }
    if !has_token && !has_cost {
        return (QuotaState::Unset, ratio, over_tokens, over_cost);
    }
    if !quota.enabled {
        return (QuotaState::Disabled, ratio, over_tokens, over_cost);
    }
    let threshold = quota.warning_threshold.clamp(1, 99) as f64;
    let mut state = QuotaState::Normal;
    if has_token {
        let s = limit_state(used_tokens as f64, token_limit as f64, threshold, false);
        if s.severity() > state.severity() {
            state = s;
        }
    }
    if has_cost {
        let s = limit_state(used_cost, cost_limit, threshold, true);
        if s.severity() > state.severity() {
            state = s;
        }
    }
    (state, ratio, over_tokens, over_cost)
}

async fn quota_fallback_start(
    state: &AppState,
    quota: &Quota,
) -> Result<String, ApiError> {
    let earliest: Option<String> = if quota.kind == "project_token" {
        sqlx::query_scalar(
            "SELECT MIN(created_at) FROM usage WHERE project_id = ? AND source = 'project'",
        )
        .bind(quota.project_id.clone().unwrap_or_default())
        .fetch_one(state.db())
        .await
        .unwrap_or(None)
    } else {
        sqlx::query_scalar(
            "SELECT MIN(created_at) FROM usage WHERE agent_profile_id = ? AND source IN ('project','global_domo')",
        )
        .bind(quota.agent_profile_id.clone().unwrap_or_default())
        .fetch_one(state.db())
        .await
        .unwrap_or(None)
    };
    if let Some(t) = earliest {
        return Ok(t);
    }
    if quota.kind == "project_token" {
        if let Some(pid) = quota.project_id.as_deref() {
            if let Ok(Some(created)) = sqlx::query_scalar::<_, String>(
                "SELECT created_at FROM projects WHERE id = ?",
            )
            .bind(pid)
            .fetch_optional(state.db())
            .await
            {
                return Ok(created);
            }
        }
    }
    Ok(quota.created_at.clone())
}

async fn quota_usage_sum(
    state: &AppState,
    quota: &Quota,
    period: &PeriodInfo,
) -> Result<(i64, i64, f64, i64), ApiError> {
    let (sql, binds): (String, Vec<String>) = if quota.kind == "project_token" {
        (
            "SELECT COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0), CAST(COALESCE(SUM(cost_usd),0) AS REAL), COUNT(*) FROM usage WHERE project_id = ? AND source = 'project' AND created_at >= ?".to_string(),
            vec![
                quota.project_id.clone().unwrap_or_default(),
                period.start_at.clone(),
            ],
        )
    } else {
        (
            "SELECT COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0), CAST(COALESCE(SUM(cost_usd),0) AS REAL), COUNT(*) FROM usage WHERE agent_profile_id = ? AND source IN ('project','global_domo') AND created_at >= ?".to_string(),
            vec![
                quota.agent_profile_id.clone().unwrap_or_default(),
                period.start_at.clone(),
            ],
        )
    };
    let (sql, binds) = if let Some(end) = &period.end_at {
        let mut binds = binds;
        binds.push(end.clone());
        (format!("{sql} AND created_at < ?"), binds)
    } else {
        (sql, binds)
    };
    let mut q = sqlx::query_as::<_, (i64, i64, f64, i64)>(&sql);
    for b in &binds {
        q = q.bind(b);
    }
    let (input, output, cost, records) = q.fetch_one(state.db()).await?;
    Ok((input, output, cost, records))
}

pub(crate) async fn compute_quota(
    state: &AppState,
    quota: &Quota,
    as_of: DateTime<Local>,
) -> Result<(Value, PeriodInfo), ApiError> {
    let period = if quota.period_type == "cumulative" {
        let fallback = quota_fallback_start(state, quota).await?;
        cumulative_period(quota.period_start.as_deref(), &fallback)?
    } else {
        monthly_period(quota.reset_day, quota.period_start.as_deref(), as_of)?
    };
    let (input, output, used_cost, records) = quota_usage_sum(state, quota, &period).await?;
    let used_tokens = input + output;
    let (state_enum, ratio, over_tokens, over_cost) =
        compute_state(quota, used_tokens, used_cost);
    let remaining_tokens = if quota.token_limit > 0 {
        (quota.token_limit - used_tokens).max(0)
    } else {
        0
    };
    let computed = json!({
        "used_tokens": used_tokens,
        "used_input_tokens": input,
        "used_output_tokens": output,
        "used_cost_usd": used_cost,
        "limit_tokens": quota.token_limit,
        "limit_cost_usd": quota.cost_limit_usd,
        "remaining_tokens": remaining_tokens,
        "over_tokens": over_tokens,
        "ratio": ratio,
        "status": state_enum.as_str(),
        "cost_estimate": used_cost,
        "over_cost_estimate": over_cost,
        "period_start": period.start_at,
        "period_end": period.end_at,
        "cycle_label": period.cycle_label,
        "records": records,
        "warning_threshold": quota.warning_threshold,
        "subscription_cost_usd": quota.subscription_cost_usd,
        "enabled": quota.enabled,
        "agent_profile_id": quota.agent_profile_id,
        "project_id": quota.project_id
    });
    Ok((computed, period))
}

fn quota_with_computed(quota: &Quota, computed: &Value) -> Value {
    let mut obj = serde_json::to_value(quota).unwrap_or_else(|_| json!({}));
    if let Some(map) = obj.as_object_mut() {
        map.insert("computed".to_string(), computed.clone());
    }
    obj
}

async fn fetch_quota(state: &AppState, id: &str) -> Result<Quota, ApiError> {
    sqlx::query_as::<_, Quota>("SELECT * FROM quotas WHERE id = ?")
        .bind(id)
        .fetch_one(state.db())
        .await
        .map_err(|_| ApiError::not_found("额度配置不存在"))
}

#[derive(Debug, Deserialize, Default)]
pub struct QuotaQuery {
    pub kind: Option<String>,
    pub agent_id: Option<String>,
    pub agent_profile_id: Option<String>,
    pub project_id: Option<String>,
    pub enabled: Option<bool>,
}

pub async fn list_quotas(
    State(state): State<AppState>,
    Query(query): Query<QuotaQuery>,
) -> ApiResult {
    let mut sql = "SELECT * FROM quotas WHERE 1=1".to_string();
    let mut binds: Vec<String> = Vec::new();
    if let Some(kind) = clean(query.kind) {
        if !matches!(kind.as_str(), "subscription" | "project_token" | "agent_management") {
            return Err(ApiError::bad("kind 仅支持 subscription / project_token / agent_management"));
        }
        sql.push_str(" AND kind = ?");
        binds.push(kind);
    }
    if let Some(agent_id) = clean(query.agent_id).or_else(|| clean(query.agent_profile_id)) {
        sql.push_str(" AND agent_profile_id = ?");
        binds.push(agent_id);
    }
    if let Some(project_id) = clean(query.project_id) {
        sql.push_str(" AND project_id = ?");
        binds.push(project_id);
    }
    if let Some(enabled) = query.enabled {
        sql.push_str(" AND enabled = ?");
        binds.push(if enabled { "1".to_string() } else { "0".to_string() });
    }
    sql.push_str(" ORDER BY CASE kind WHEN 'subscription' THEN 0 WHEN 'project_token' THEN 1 ELSE 2 END, created_at ASC");
    let mut q = sqlx::query_as::<_, Quota>(&sql);
    for b in &binds {
        q = q.bind(b);
    }
    let quotas = q.fetch_all(state.db()).await?;
    let as_of = Local::now();
    let mut out = Vec::new();
    for quota in &quotas {
        let (computed, _) = compute_quota(&state, quota, as_of).await?;
        out.push(quota_with_computed(quota, &computed));
    }
    ok(json!({
        "quotas": out,
        "as_of": as_of.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "coverage": { "global_domo_included": true },
        "price_note": USAGE_PRICE_NOTE,
        "estimation_note": USAGE_ESTIMATION_NOTE
    }))
}

#[derive(Debug, Deserialize, Default)]
pub struct QuotaInput {
    pub kind: Option<String>,
    pub name: Option<String>,
    pub agent_profile_id: Option<String>,
    pub agent_id: Option<String>,
    pub project_id: Option<String>,
    pub token_limit: Option<i64>,
    pub cost_limit_usd: Option<f64>,
    pub period_type: Option<String>,
    pub reset_day: Option<i64>,
    pub period_start: Option<String>,
    pub warning_threshold: Option<i64>,
    pub subscription_cost_usd: Option<f64>,
    pub note: Option<String>,
    pub enabled: Option<bool>,
}

struct ValidatedQuota {
    kind: String,
    name: String,
    agent_profile_id: Option<String>,
    project_id: Option<String>,
    token_limit: i64,
    cost_limit_usd: f64,
    period_type: String,
    reset_day: i64,
    period_start: Option<String>,
    warning_threshold: i64,
    subscription_cost_usd: Option<f64>,
    note: String,
    enabled: bool,
}

async fn validate_quota(
    state: &AppState,
    fields: ValidatedQuota,
    exclude_id: Option<&str>,
) -> Result<ValidatedQuota, ApiError> {
    if !matches!(
        fields.kind.as_str(),
        "subscription" | "project_token" | "agent_management"
    ) {
        return Err(ApiError::bad("kind 仅支持 subscription / project_token / agent_management"));
    }
    if fields.token_limit < 0 || fields.token_limit > MAX_TOKEN_LIMIT {
        return Err(ApiError::bad(format!(
            "token_limit 需为 0..={MAX_TOKEN_LIMIT} 的整数"
        )));
    }
    if !fields.cost_limit_usd.is_finite() || fields.cost_limit_usd < 0.0 {
        return Err(ApiError::bad("cost_limit_usd 必须为非负有限数字"));
    }
    if !(1..=28).contains(&fields.reset_day) {
        return Err(ApiError::bad("reset_day 需在 1-28 之间"));
    }
    if !(1..=99).contains(&fields.warning_threshold) {
        return Err(ApiError::bad("warning_threshold 需在 1-99 之间"));
    }
    if let Some(sub) = fields.subscription_cost_usd {
        if !sub.is_finite() || sub < 0.0 {
            return Err(ApiError::bad("subscription_cost_usd 必须为非负有限数字"));
        }
    }
    if let Some(ps) = fields.period_start.as_deref() {
        parse_bound_date(ps, "period_start")?;
    }
    if !matches!(fields.period_type.as_str(), "monthly" | "cumulative") {
        return Err(ApiError::bad("period_type 仅支持 monthly / cumulative"));
    }
    let id = exclude_id.unwrap_or("");
    match fields.kind.as_str() {
        "subscription" => {
            if fields.token_limit <= 0 {
                return Err(ApiError::bad("订阅额度需设置大于 0 的 token_limit"));
            }
            let Some(agent_id) = fields.agent_profile_id.as_deref() else {
                return Err(ApiError::bad("订阅额度需要绑定 Agent"));
            };
            let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agent_profiles WHERE id = ?")
                .bind(agent_id)
                .fetch_one(state.db())
                .await
                .unwrap_or(0);
            if exists == 0 {
                return Err(ApiError::bad("绑定的 Agent 不存在"));
            }
        }
        "project_token" => {
            let Some(project_id) = fields.project_id.as_deref() else {
                return Err(ApiError::bad("项目 Token 额度需要绑定项目"));
            };
            let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM projects WHERE id = ?")
                .bind(project_id)
                .fetch_one(state.db())
                .await
                .unwrap_or(0);
            if exists == 0 {
                return Err(ApiError::bad("绑定的项目不存在"));
            }
        }
        "agent_management" => {
            if fields.token_limit <= 0 && fields.cost_limit_usd <= 0.0 {
                return Err(ApiError::bad(
                    "Agent 管理额度需至少设置 Token 上限或费用上限之一",
                ));
            }
            let Some(agent_id) = fields.agent_profile_id.as_deref() else {
                return Err(ApiError::bad("Agent 管理额度需要绑定 Agent"));
            };
            let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agent_profiles WHERE id = ?")
                .bind(agent_id)
                .fetch_one(state.db())
                .await
                .unwrap_or(0);
            if exists == 0 {
                return Err(ApiError::bad("绑定的 Agent 不存在"));
            }
        }
        _ => {}
    }
    if fields.enabled {
        let dup: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM quotas WHERE enabled = 1 AND kind = ? AND COALESCE(agent_profile_id,'') = ? AND COALESCE(project_id,'') = ? AND id != ?",
        )
        .bind(&fields.kind)
        .bind(fields.agent_profile_id.clone().unwrap_or_default())
        .bind(fields.project_id.clone().unwrap_or_default())
        .bind(id)
        .fetch_one(state.db())
        .await
        .unwrap_or(0);
        if dup > 0 {
            return Err(ApiError::bad(
                "已存在启用中的同作用域额度配置，请先停用或编辑已有配置",
            ));
        }
    }
    Ok(fields)
}

fn quota_input_to_fields(input: QuotaInput) -> ValidatedQuota {
    ValidatedQuota {
        kind: input.kind.unwrap_or_default().trim().to_string(),
        name: input.name.unwrap_or_default().trim().to_string(),
        agent_profile_id: clean(input.agent_profile_id).or_else(|| clean(input.agent_id)),
        project_id: clean(input.project_id),
        token_limit: input.token_limit.unwrap_or(0),
        cost_limit_usd: input.cost_limit_usd.unwrap_or(0.0),
        period_type: clean(input.period_type).unwrap_or_default(),
        reset_day: input.reset_day.unwrap_or(1),
        period_start: clean(input.period_start),
        warning_threshold: input.warning_threshold.unwrap_or(80),
        subscription_cost_usd: input.subscription_cost_usd,
        note: input.note.unwrap_or_default(),
        enabled: input.enabled.unwrap_or(true),
    }
}

pub async fn create_quota(
    State(state): State<AppState>,
    Json(input): Json<QuotaInput>,
) -> ApiResult {
    let mut fields = quota_input_to_fields(input);
    if fields.kind.is_empty() {
        return Err(ApiError::bad("请指定额度类型 kind"));
    }
    if fields.period_type.is_empty() {
        fields.period_type = if fields.kind == "project_token" {
            "cumulative".to_string()
        } else {
            "monthly".to_string()
        };
    }
    if fields.kind == "project_token" {
        fields.agent_profile_id = None;
        fields.cost_limit_usd = 0.0;
        fields.subscription_cost_usd = None;
    } else if fields.kind == "subscription" {
        fields.project_id = None;
        fields.cost_limit_usd = 0.0;
    } else if fields.kind == "agent_management" {
        fields.project_id = None;
        fields.subscription_cost_usd = None;
    }
    let fields = validate_quota(&state, fields, None).await?;
    let id = new_id("quota");
    let ts = now();
    let result = sqlx::query(
        "INSERT INTO quotas (id, kind, name, agent_profile_id, project_id, token_limit, cost_limit_usd, period_type, reset_day, period_start, warning_threshold, subscription_cost_usd, note, enabled, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&fields.kind)
    .bind(&fields.name)
    .bind(&fields.agent_profile_id)
    .bind(&fields.project_id)
    .bind(fields.token_limit)
    .bind(fields.cost_limit_usd)
    .bind(&fields.period_type)
    .bind(fields.reset_day)
    .bind(&fields.period_start)
    .bind(fields.warning_threshold)
    .bind(fields.subscription_cost_usd)
    .bind(&fields.note)
    .bind(if fields.enabled { 1 } else { 0 })
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await;
    if let Err(error) = result {
        let text = error.to_string();
        if text.contains("UNIQUE") {
            return Err(ApiError::bad(
                "已存在启用中的同作用域额度配置，请先停用或编辑已有配置",
            ));
        }
        return Err(ApiError::from(error));
    }
    let quota = fetch_quota(&state, &id).await?;
    let (computed, _) = compute_quota(&state, &quota, Local::now()).await?;
    ok(json!({ "quota": quota_with_computed(&quota, &computed) }))
}

pub async fn update_quota(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<QuotaInput>,
) -> ApiResult {
    let existing = fetch_quota(&state, &id).await?;
    if let Some(kind) = clean(input.kind) {
        if kind != existing.kind {
            return Err(ApiError::bad("不支持修改额度类型 kind"));
        }
    }
    let agent_input = clean(input.agent_profile_id).or_else(|| clean(input.agent_id));
    if let Some(agent_id) = agent_input {
        if existing.agent_profile_id.as_deref() != Some(agent_id.as_str()) {
            return Err(ApiError::bad("不支持修改额度绑定的 Agent"));
        }
    }
    if let Some(project_id) = clean(input.project_id) {
        if existing.project_id.as_deref() != Some(project_id.as_str()) {
            return Err(ApiError::bad("不支持修改额度绑定的项目"));
        }
    }
    let mut fields = ValidatedQuota {
        kind: existing.kind.clone(),
        name: input.name.unwrap_or(existing.name),
        agent_profile_id: existing.agent_profile_id.clone(),
        project_id: existing.project_id.clone(),
        token_limit: input.token_limit.unwrap_or(existing.token_limit),
        cost_limit_usd: input.cost_limit_usd.unwrap_or(existing.cost_limit_usd),
        period_type: clean(input.period_type).unwrap_or(existing.period_type),
        reset_day: input.reset_day.unwrap_or(existing.reset_day),
        period_start: match input.period_start {
            Some(v) => clean(Some(v)),
            None => existing.period_start,
        },
        warning_threshold: input.warning_threshold.unwrap_or(existing.warning_threshold),
        subscription_cost_usd: input.subscription_cost_usd.or(existing.subscription_cost_usd),
        note: input.note.unwrap_or(existing.note),
        enabled: input.enabled.unwrap_or(existing.enabled),
    };
    if fields.kind == "project_token" {
        fields.agent_profile_id = None;
        fields.cost_limit_usd = 0.0;
        fields.subscription_cost_usd = None;
    } else if fields.kind == "subscription" {
        fields.project_id = None;
        fields.cost_limit_usd = 0.0;
    } else if fields.kind == "agent_management" {
        fields.project_id = None;
        fields.subscription_cost_usd = None;
    }
    let fields = validate_quota(&state, fields, Some(&id)).await?;
    let ts = now();
    let result = sqlx::query(
        "UPDATE quotas SET name = ?, token_limit = ?, cost_limit_usd = ?, period_type = ?, reset_day = ?, period_start = ?, warning_threshold = ?, subscription_cost_usd = ?, note = ?, enabled = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&fields.name)
    .bind(fields.token_limit)
    .bind(fields.cost_limit_usd)
    .bind(&fields.period_type)
    .bind(fields.reset_day)
    .bind(&fields.period_start)
    .bind(fields.warning_threshold)
    .bind(fields.subscription_cost_usd)
    .bind(&fields.note)
    .bind(if fields.enabled { 1 } else { 0 })
    .bind(&ts)
    .bind(&id)
    .execute(state.db())
    .await;
    if let Err(error) = result {
        let text = error.to_string();
        if text.contains("UNIQUE") {
            return Err(ApiError::bad(
                "已存在启用中的同作用域额度配置，请先停用或编辑已有配置",
            ));
        }
        return Err(ApiError::from(error));
    }
    let quota = fetch_quota(&state, &id).await?;
    let (computed, _) = compute_quota(&state, &quota, Local::now()).await?;
    ok(json!({ "quota": quota_with_computed(&quota, &computed) }))
}

pub async fn delete_quota(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let _existing = fetch_quota(&state, &id).await?;
    sqlx::query("DELETE FROM quotas WHERE id = ?")
        .bind(&id)
        .execute(state.db())
        .await?;
    ok(json!({ "ok": true }))
}

#[derive(Debug, Deserialize, Default)]
pub struct CyclePreviewQuery {
    pub period_type: Option<String>,
    pub reset_day: Option<i64>,
    pub period_start: Option<String>,
    pub as_of: Option<String>,
}

pub async fn cycle_preview(Query(query): Query<CyclePreviewQuery>) -> ApiResult {
    let period_type = clean(query.period_type).unwrap_or_else(|| "monthly".to_string());
    if !matches!(period_type.as_str(), "monthly" | "cumulative") {
        return Err(ApiError::bad("period_type 仅支持 monthly / cumulative"));
    }
    let reset_day = query.reset_day.unwrap_or(1);
    if !(1..=28).contains(&reset_day) {
        return Err(ApiError::bad("reset_day 需在 1-28 之间"));
    }
    let period_start = clean(query.period_start);
    if let Some(ps) = period_start.as_deref() {
        parse_bound_date(ps, "period_start")?;
    }
    let as_of = parse_as_of(query.as_of.as_deref())?;
    let info = if period_type == "cumulative" {
        cumulative_period(period_start.as_deref(), &as_of.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))?
    } else {
        monthly_period(reset_day, period_start.as_deref(), as_of)?
    };
    ok(json!({
        "period_type": period_type,
        "reset_day": reset_day,
        "period_start_anchor": period_start,
        "as_of": as_of.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "period_start": info.start_at,
        "period_end": info.end_at,
        "cycle_label": info.cycle_label
    }))
}

async fn breakdown_top(
    state: &AppState,
    quota: &Quota,
    period: &PeriodInfo,
    project_names: &HashMap<String, String>,
    _agent_names: &HashMap<String, String>,
) -> Result<Vec<Value>, ApiError> {
    let end_clause = if period.end_at.is_some() {
        " AND created_at < ?"
    } else {
        ""
    };
    if quota.kind == "project_token" {
        let sql = format!(
            "SELECT COALESCE(NULLIF(member_name,''), '未知成员'), COALESCE(SUM(input_tokens + output_tokens),0), CAST(COALESCE(SUM(cost_usd),0) AS REAL), COUNT(*) FROM usage WHERE project_id = ? AND source = 'project' AND created_at >= ?{end_clause} GROUP BY COALESCE(NULLIF(member_name,''), '未知成员') ORDER BY SUM(cost_usd) DESC, SUM(input_tokens + output_tokens) DESC LIMIT 3"
        );
        let mut q = sqlx::query_as::<_, (String, i64, f64, i64)>(&sql);
        q = q
            .bind(quota.project_id.clone().unwrap_or_default())
            .bind(&period.start_at);
        if let Some(end) = &period.end_at {
            q = q.bind(end);
        }
        Ok(q.fetch_all(state.db())
            .await?
            .into_iter()
            .map(|(key, tokens, cost, records)| {
                json!({ "key": key, "label": key, "total_tokens": tokens, "cost_usd": cost, "records": records })
            })
            .collect())
    } else {
        let sql = format!(
            "SELECT project_id, COALESCE(SUM(input_tokens + output_tokens),0), CAST(COALESCE(SUM(cost_usd),0) AS REAL), COUNT(*) FROM usage WHERE agent_profile_id = ? AND source IN ('project','global_domo') AND created_at >= ?{end_clause} GROUP BY project_id ORDER BY SUM(cost_usd) DESC, SUM(input_tokens + output_tokens) DESC LIMIT 3"
        );
        let mut q = sqlx::query_as::<_, (String, i64, f64, i64)>(&sql);
        q = q
            .bind(quota.agent_profile_id.clone().unwrap_or_default())
            .bind(&period.start_at);
        if let Some(end) = &period.end_at {
            q = q.bind(end);
        }
        Ok(q.fetch_all(state.db())
            .await?
            .into_iter()
            .map(|(project_id, tokens, cost, records)| {
                let label = if project_id.is_empty() {
                    "不归属项目 · 全局 Domo".to_string()
                } else {
                    project_names
                        .get(&project_id)
                        .cloned()
                        .unwrap_or_else(|| project_id.clone())
                };
                json!({
                    "key": if project_id.is_empty() { "__global_domo__".to_string() } else { project_id },
                    "label": label,
                    "total_tokens": tokens,
                    "cost_usd": cost,
                    "records": records
                })
            })
            .collect())
    }
}

fn status_message(kind: &str, name: &str, status: &str, ratio: f64) -> String {
    let label = match kind {
        "subscription" => "订阅额度",
        "project_token" => "项目 Token 额度",
        _ => "Agent 管理额度",
    };
    let pct = (ratio * 100.0).round() as i64;
    match status {
        "exceeded" => format!("{label}「{name}」已超出上限（约 {pct}%），请查看明细并调整额度"),
        "reached" => format!("{label}「{name}」已达上限（100%），请查看明细并调整额度"),
        "warning" => format!("{label}「{name}」接近上限（约 {pct}%），建议关注"),
        "disabled" => format!("{label}「{name}」已停用"),
        "unset" => format!("{label}「{name}」尚未设置上限"),
        _ => format!("{label}「{name}」正常（约 {pct}%）"),
    }
}

fn finding_severity(status: &str) -> &'static str {
    match status {
        "exceeded" => "high",
        "reached" => "medium",
        "warning" => "low",
        _ => "info",
    }
}

fn finding_rank(severity: &str) -> i32 {
    match severity {
        "high" => 3,
        "medium" => 2,
        "low" => 1,
        _ => 0,
    }
}

pub async fn quota_audit(
    State(state): State<AppState>,
    Query(query): Query<CyclePreviewQuery>,
) -> ApiResult {
    let as_of = parse_as_of(query.as_of.as_deref())?;
    let as_of_utc = as_of.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    let projects: Vec<(String, String, String, String, f64, f64)> = sqlx::query_as(
        "SELECT id, name, status, COALESCE(created_at,''), CAST(COALESCE(budget_used_usd,0) AS REAL), CAST(COALESCE(budget_limit_usd,0) AS REAL) FROM projects ORDER BY name COLLATE NOCASE",
    )
    .fetch_all(state.db())
    .await?;
    let project_names: HashMap<String, String> = projects
        .iter()
        .map(|(id, name, _, _, _, _)| (id.clone(), name.clone()))
        .collect();
    let agents: Vec<(String, String)> =
        sqlx::query_as("SELECT id, name FROM agent_profiles ORDER BY name COLLATE NOCASE")
            .fetch_all(state.db())
            .await?;
    let agent_names: HashMap<String, String> = agents.iter().cloned().collect();
    let quotas: Vec<Quota> = sqlx::query_as("SELECT * FROM quotas ORDER BY created_at ASC")
        .fetch_all(state.db())
        .await?;

    let mut computed_rows: Vec<(Quota, Value, PeriodInfo)> = Vec::new();
    for quota in &quotas {
        let (computed, period) = compute_quota(&state, quota, as_of).await?;
        computed_rows.push((quota.clone(), computed, period));
    }

    let mut subscriptions: Vec<Value> = Vec::new();
    let mut agent_quotas: Vec<Value> = Vec::new();
    let mut project_quota_map: HashMap<String, &Quota> = HashMap::new();
    let mut project_computed_map: HashMap<String, (Value, PeriodInfo)> = HashMap::new();
    let mut findings: Vec<Value> = Vec::new();

    for (quota, computed, period) in &computed_rows {
        let status = computed["status"].as_str().unwrap_or("normal");
        let ratio = computed["ratio"].as_f64().unwrap_or(0.0);
        let target_name = if quota.kind == "project_token" {
            quota
                .project_id
                .as_deref()
                .and_then(|pid| project_names.get(pid).cloned())
                .unwrap_or_else(|| quota.name.clone())
        } else {
            let agent_name = quota
                .agent_profile_id
                .as_deref()
                .and_then(|aid| agent_names.get(aid).cloned())
                .unwrap_or_default();
            if quota.name.trim().is_empty() {
                agent_name
            } else {
                quota.name.clone()
            }
        };
        let top = breakdown_top(&state, quota, period, &project_names, &agent_names).await?;
        let mut item = quota_with_computed(quota, computed);
        if let Some(map) = item.as_object_mut() {
            for key in [
                "used_tokens",
                "used_input_tokens",
                "used_output_tokens",
                "used_cost_usd",
                "limit_tokens",
                "limit_cost_usd",
                "remaining_tokens",
                "over_tokens",
                "ratio",
                "status",
                "cost_estimate",
                "over_cost_estimate",
                "records",
                "warning_threshold",
                "subscription_cost_usd",
                "enabled",
            ] {
                if let Some(v) = computed.get(key) {
                    map.insert(key.to_string(), v.clone());
                }
            }
            map.insert("target_name".to_string(), json!(target_name));
            map.insert("period_start".to_string(), json!(period.start_at));
            map.insert("period_end".to_string(), json!(period.end_at));
            map.insert("cycle_label".to_string(), json!(period.cycle_label));
            map.insert("breakdown_top".to_string(), json!(top));
        }
        match quota.kind.as_str() {
            "subscription" => subscriptions.push(item),
            "project_token" => {
                if let Some(pid) = quota.project_id.as_deref() {
                    if quota.enabled && !project_quota_map.contains_key(pid) {
                        project_quota_map.insert(pid.to_string(), quota);
                        project_computed_map.insert(pid.to_string(), (computed.clone(), period.clone()));
                    } else if !project_quota_map.contains_key(pid) {
                        project_quota_map.insert(pid.to_string(), quota);
                        project_computed_map.insert(pid.to_string(), (computed.clone(), period.clone()));
                    }
                }
            }
            _ => agent_quotas.push(item),
        }
        if matches!(status, "warning" | "reached" | "exceeded" | "disabled" | "unset") {
            findings.push(json!({
                "type": "quota",
                "id": quota.id,
                "quota_kind": quota.kind,
                "scope": if quota.kind == "project_token" { "project" } else { "agent" },
                "target_id": quota.project_id.clone().or(quota.agent_profile_id.clone()),
                "target_name": target_name,
                "status": status,
                "severity": finding_severity(status),
                "ratio": ratio,
                "used_tokens": computed["used_tokens"],
                "limit_tokens": computed["limit_tokens"],
                "used_cost_usd": computed["used_cost_usd"],
                "limit_cost_usd": computed["limit_cost_usd"],
                "period_start": period.start_at,
                "period_end": period.end_at,
                "cycle_label": period.cycle_label,
                "message": status_message(&quota.kind, &target_name, status, ratio)
            }));
        }
    }

    // 项目视图：token 配额（若配置）+ 现有费用预算对照；无配置项目展示 unconfigured
    let mut project_rows: Vec<Value> = Vec::new();
    let mut unconfigured_projects = 0i64;
    for (pid, pname, pstatus, pcreated, budget_used, budget_limit) in &projects {
        let quota = project_quota_map.get(pid).copied();
        let (used_tokens, used_cost, records, period_start, period_end, cycle_label, quota_status, ratio, remaining_tokens, over_tokens, token_limit, quota_id, enabled, breakdown) =
            if let Some(q) = quota {
                let (computed, period) = project_computed_map.get(pid).unwrap();
                let top = breakdown_top(&state, q, period, &project_names, &agent_names).await?;
                (
                    computed["used_tokens"].as_i64().unwrap_or(0),
                    computed["used_cost_usd"].as_f64().unwrap_or(0.0),
                    computed["records"].as_i64().unwrap_or(0),
                    Some(period.start_at.clone()),
                    period.end_at.clone(),
                    period.cycle_label.clone(),
                    computed["status"].as_str().unwrap_or("normal").to_string(),
                    computed["ratio"].as_f64().unwrap_or(0.0),
                    computed["remaining_tokens"].as_i64().unwrap_or(0),
                    computed["over_tokens"].as_i64().unwrap_or(0),
                    q.token_limit,
                    Some(q.id.clone()),
                    q.enabled,
                    top,
                )
            } else {
                unconfigured_projects += 1;
                let (input, output, cost, records): (i64, i64, f64, i64) = sqlx::query_as(
                    "SELECT COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0), CAST(COALESCE(SUM(cost_usd),0) AS REAL), COUNT(*) FROM usage WHERE project_id = ? AND source = 'project'",
                )
                .bind(pid)
                .fetch_one(state.db())
                .await?;
                let top = breakdown_top_members(&state, pid).await?;
                (
                    input + output,
                    cost,
                    records,
                    if pcreated.is_empty() { None } else { Some(pcreated.clone()) },
                    None,
                    "累计".to_string(),
                    "unconfigured".to_string(),
                    0.0,
                    0,
                    0,
                    0,
                    None,
                    false,
                    top,
                )
            };
        let budget_status = if *budget_limit <= 0.0 {
            "unset"
        } else {
            let r = *budget_used / *budget_limit;
            if *budget_used > *budget_limit {
                "exceeded"
            } else if (*budget_used - *budget_limit).abs() <= 1e-9 {
                "reached"
            } else if r >= 0.8 {
                "warning"
            } else {
                "normal"
            }
        };
        let budget_ratio = if *budget_limit > 0.0 {
            *budget_used / *budget_limit
        } else {
            0.0
        };
        project_rows.push(json!({
            "project_id": pid,
            "project_name": pname,
            "project_status": pstatus,
            "quota_id": quota_id,
            "enabled": enabled,
            "token_limit": token_limit,
            "limit_tokens": token_limit,
            "used_tokens": used_tokens,
            "remaining_tokens": remaining_tokens,
            "over_tokens": over_tokens,
            "ratio": ratio,
            "status": quota_status,
            "period_start": period_start,
            "period_end": period_end,
            "cycle_label": cycle_label,
            "records": records,
            "cost_estimate": used_cost,
            "subscription_cost_usd": null,
            "budget_used_usd": budget_used,
            "budget_limit_usd": budget_limit,
            "budget_ratio": budget_ratio,
            "budget_status": budget_status,
            "breakdown_top": breakdown,
            "computed": quota.and_then(|_| project_computed_map.get(pid).map(|(c, _)| c.clone()))
        }));
        if quota_status == "unconfigured" {
            findings.push(json!({
                "type": "unconfigured_project",
                "target_id": pid,
                "target_name": pname,
                "status": "unconfigured",
                "severity": "info",
                "ratio": 0.0,
                "used_tokens": used_tokens,
                "limit_tokens": 0,
                "cycle_label": "累计",
                "message": format!("项目「{pname}」尚未配置项目 Token 额度（当前累计估算 {used_tokens} tokens）")
            }));
        }
    }

    let configured_agents: HashSet<String> = quotas
        .iter()
        .filter(|q| q.kind == "subscription" || q.kind == "agent_management")
        .filter_map(|q| q.agent_profile_id.clone())
        .collect();
    let unconfigured_agents = agents
        .iter()
        .filter(|(id, _)| !configured_agents.contains(id))
        .count() as i64;
    for (aid, aname) in &agents {
        if !configured_agents.contains(aid) {
            findings.push(json!({
                "type": "unconfigured_agent",
                "target_id": aid,
                "target_name": aname,
                "status": "unconfigured",
                "severity": "info",
                "ratio": 0.0,
                "message": format!("Agent「{aname}」尚未配置订阅额度或 Agent 管理额度")
            }));
        }
    }

    let unattributed_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM usage WHERE agent_profile_id IS NULL",
    )
    .fetch_one(state.db())
    .await
    .unwrap_or(0);
    if unattributed_count > 0 {
        findings.push(json!({
            "type": "unattributed",
            "status": "unattributed",
            "severity": "info",
            "count": unattributed_count,
            "message": format!("有 {unattributed_count} 条历史用量未记录 Agent 快照，已归入「未记录 Agent（历史）」桶（不参与 Agent 额度计算）")
        }));
    }
    findings.push(json!({
        "type": "coverage",
        "status": "info",
        "severity": "info",
        "message": "统计已纳入全局 Domo 对话计量（计入总消耗与 Agent 订阅/管理额度，不计入项目预算与项目 Token 额度）"
    }));

    findings.sort_by(|a, b| {
        let sa = finding_rank(a["severity"].as_str().unwrap_or("info"));
        let sb = finding_rank(b["severity"].as_str().unwrap_or("info"));
        sb.cmp(&sa).then_with(|| {
            let ra = a["ratio"].as_f64().unwrap_or(0.0);
            let rb = b["ratio"].as_f64().unwrap_or(0.0);
            rb.partial_cmp(&ra).unwrap_or(std::cmp::Ordering::Equal)
        })
    });

    let status_counts = |status: &str| -> usize {
        computed_rows
            .iter()
            .filter(|(_, c, _)| c["status"].as_str() == Some(status))
            .count()
    };
    let summary = json!({
        "total_quotas": quotas.len(),
        "active": computed_rows.iter().filter(|(q, c, _)| q.enabled && c["status"].as_str() != Some("unset")).count(),
        "normal": status_counts("normal"),
        "warning": status_counts("warning"),
        "reached": status_counts("reached"),
        "exceeded": status_counts("exceeded"),
        "disabled": status_counts("disabled"),
        "unset": status_counts("unset"),
        "unconfigured_projects": unconfigured_projects,
        "unconfigured_agents": unconfigured_agents,
        "unattributed_count": unattributed_count
    });

    ok(json!({
        "as_of": as_of_utc,
        "subscriptions": subscriptions,
        "projects": project_rows,
        "agent_quotas": agent_quotas,
        "summary": summary,
        "findings": findings,
        "unattributed_count": unattributed_count,
        "has_unattributed": unattributed_count > 0,
        "coverage": { "global_domo_included": true },
        "price_note": USAGE_PRICE_NOTE,
        "estimation_note": USAGE_ESTIMATION_NOTE
    }))
}

async fn breakdown_top_members(state: &AppState, project_id: &str) -> Result<Vec<Value>, ApiError> {
    let rows: Vec<(String, i64, f64, i64)> = sqlx::query_as(
        "SELECT COALESCE(NULLIF(member_name,''), '未知成员'), COALESCE(SUM(input_tokens + output_tokens),0), CAST(COALESCE(SUM(cost_usd),0) AS REAL), COUNT(*) FROM usage WHERE project_id = ? AND source = 'project' GROUP BY COALESCE(NULLIF(member_name,''), '未知成员') ORDER BY SUM(cost_usd) DESC, SUM(input_tokens + output_tokens) DESC LIMIT 3",
    )
    .bind(project_id)
    .fetch_all(state.db())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(key, tokens, cost, records)| {
            json!({ "key": key, "label": key, "total_tokens": tokens, "cost_usd": cost, "records": records })
        })
        .collect())
}

// 保留引用避免未使用告警（时间计算工具供后续扩展）
#[allow(dead_code)]
fn _keep_chrono_types(_dt: DateTime<Utc>, _dur: ChronoDuration) {}
