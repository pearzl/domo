use std::collections::{BTreeMap, HashMap};

use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{ok, ApiError, ApiResult};
use crate::models::{new_id, now, PriceRule, Usage};
use crate::state::AppState;

pub(crate) const USAGE_PRICE_NOTE: &str = "Tokens 为 DOMO 估算值：按字符数/4 估算（新口径生效日 2026-12-26，历史记录不重算）；费用按写入时的价格表费率快照计算（默认 $3/$15 每百万 tokens），非供应商真实账单，单位 USD。";
pub(crate) const USAGE_ESTIMATION_NOTE: &str =
    "Token 估算口径：字符数 / 4（至少 1）；2026-12-26 起对新记录生效，历史记录保持原值不重算。";

fn clean(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub(crate) fn utc_bound_from_local_naive(naive: NaiveDateTime) -> Result<String, ApiError> {
    let dt = Local
        .from_local_datetime(&naive)
        .single()
        .ok_or_else(|| ApiError::bad("无效的本地时间（可能存在夏令时歧义）"))?;
    Ok(dt
        .with_timezone(&Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

/// 解析 from/to：支持本地日期 YYYY-MM-DD（to 解析为次日 00:00 不含边界）、
/// 本地日期时间 YYYY-MM-DDTHH:MM[:SS] 与 RFC3339；统一转 UTC RFC3339 毫秒字符串用于比较。
pub(crate) fn parse_time_bound(raw: &str, is_end: bool) -> Result<String, ApiError> {
    let text = raw.trim();
    if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        let date = if is_end {
            date.succ_opt().ok_or_else(|| ApiError::bad("结束日期超出范围"))?
        } else {
            date
        };
        let naive = date
            .and_hms_opt(0, 0, 0)
            .ok_or_else(|| ApiError::bad("无效日期"))?;
        return utc_bound_from_local_naive(naive);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(text) {
        return Ok(dt
            .with_timezone(&Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(text, fmt) {
            return utc_bound_from_local_naive(naive);
        }
    }
    Err(ApiError::bad(format!(
        "时间格式无效：{raw}（支持 YYYY-MM-DD、YYYY-MM-DDTHH:MM 或 RFC3339）"
    )))
}

#[derive(Debug, Deserialize, Default)]
pub struct UsageQuery {
    pub from: Option<String>,
    pub to: Option<String>,
    pub project_id: Option<String>,
    pub agent_id: Option<String>,
    pub agent_profile_id: Option<String>,
    pub model: Option<String>,
    pub source: Option<String>,
    pub member_id: Option<String>,
    pub role_key: Option<String>,
    pub group_by: Option<String>,
    pub bucket: Option<String>,
    pub page: Option<i64>,
    pub page_size: Option<i64>,
    pub sort: Option<String>,
    pub order: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct UsageFilter {
    pub from: Option<String>,
    pub to: Option<String>,
    pub project_id: Option<String>,
    pub agent_id: Option<String>,
    pub model: Option<String>,
    pub source: Option<String>,
    pub member_id: Option<String>,
    pub role_key: Option<String>,
}

impl UsageFilter {
    pub(crate) fn from_query(q: &UsageQuery) -> Result<Self, ApiError> {
        let from_raw = clean(q.from.clone());
        let to_raw = clean(q.to.clone());
        let from = match &from_raw {
            Some(v) => Some(parse_time_bound(v, false)?),
            None => None,
        };
        let to = match &to_raw {
            Some(v) => Some(parse_time_bound(v, true)?),
            None => None,
        };
        if let (Some(f), Some(t)) = (&from, &to) {
            if f >= t {
                return Err(ApiError::bad("开始时间不能晚于结束时间"));
            }
        }
        let mut source = clean(q.source.clone());
        if let Some(s) = &source {
            let lower = s.to_lowercase();
            if lower == "domo" || lower == "global_domo" {
                source = Some("global_domo".to_string());
            } else if lower == "project" {
                source = Some("project".to_string());
            } else {
                return Err(ApiError::bad("来源仅支持 project / global_domo"));
            }
        }
        let agent_id = clean(q.agent_id.clone()).or_else(|| clean(q.agent_profile_id.clone()));
        Ok(Self {
            from,
            to,
            project_id: clean(q.project_id.clone()),
            agent_id,
            model: clean(q.model.clone()),
            source,
            member_id: clean(q.member_id.clone()),
            role_key: clean(q.role_key.clone()),
        })
    }

    pub(crate) fn where_sql(&self, alias: &str) -> (String, Vec<String>) {
        let mut clauses: Vec<String> = Vec::new();
        let mut params: Vec<String> = Vec::new();
        if let Some(v) = &self.from {
            clauses.push(format!("{alias}.created_at >= ?"));
            params.push(v.clone());
        }
        if let Some(v) = &self.to {
            clauses.push(format!("{alias}.created_at < ?"));
            params.push(v.clone());
        }
        if let Some(v) = &self.project_id {
            clauses.push(format!("{alias}.project_id = ?"));
            params.push(v.clone());
        }
        if let Some(v) = &self.agent_id {
            if v == "__unattributed__" {
                clauses.push(format!("{alias}.agent_profile_id IS NULL"));
            } else {
                clauses.push(format!("{alias}.agent_profile_id = ?"));
                params.push(v.clone());
            }
        }
        if let Some(v) = &self.model {
            clauses.push(format!("{alias}.model = ?"));
            params.push(v.clone());
        }
        if let Some(v) = &self.source {
            clauses.push(format!("{alias}.source = ?"));
            params.push(v.clone());
        }
        if let Some(v) = &self.member_id {
            clauses.push(format!("{alias}.member_id = ?"));
            params.push(v.clone());
        }
        if let Some(v) = &self.role_key {
            clauses.push(format!("{alias}.role_key = ?"));
            params.push(v.clone());
        }
        let sql = if clauses.is_empty() {
            "1=1".to_string()
        } else {
            clauses.join(" AND ")
        };
        (sql, params)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct UsageTotals {
    pub records: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: f64,
    pub unattributed_count: i64,
}

impl UsageTotals {
    pub(crate) fn total_tokens(&self) -> i64 {
        self.input_tokens + self.output_tokens
    }
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "total_tokens": self.total_tokens(),
            "records": self.records,
            "cost_usd": self.cost_usd
        })
    }
}

pub(crate) async fn fetch_usage_totals(
    state: &AppState,
    filter: &UsageFilter,
    alias: &str,
) -> Result<UsageTotals, ApiError> {
    let (where_sql, params) = filter.where_sql(alias);
    let sql = format!(
        "SELECT COUNT(*), COALESCE(SUM({alias}.input_tokens),0), COALESCE(SUM({alias}.output_tokens),0), CAST(COALESCE(SUM({alias}.cost_usd),0) AS REAL), COALESCE(SUM(CASE WHEN {alias}.agent_profile_id IS NULL THEN 1 ELSE 0 END),0) FROM usage {alias} WHERE {where_sql}"
    );
    let mut q = sqlx::query_as::<_, (i64, i64, i64, f64, i64)>(&sql);
    for p in &params {
        q = q.bind(p);
    }
    let (records, input_tokens, output_tokens, cost_usd, unattributed_count) =
        q.fetch_one(state.db()).await?;
    Ok(UsageTotals {
        records,
        input_tokens,
        output_tokens,
        cost_usd,
        unattributed_count,
    })
}

fn group_label_for_project(key: &str, snapshot: &str, current: &str) -> String {
    if key.is_empty() {
        "不归属项目 · 全局 Domo".to_string()
    } else if !snapshot.trim().is_empty() {
        snapshot.trim().to_string()
    } else if !current.trim().is_empty() {
        current.trim().to_string()
    } else {
        key.to_string()
    }
}

fn group_label_for_agent(key: &str, snapshot: &str, current: &str) -> String {
    if key == "__unattributed__" {
        "未记录 Agent（历史）".to_string()
    } else if !snapshot.trim().is_empty() {
        snapshot.trim().to_string()
    } else if !current.trim().is_empty() {
        current.trim().to_string()
    } else {
        key.to_string()
    }
}

async fn fetch_groups(
    state: &AppState,
    filter: &UsageFilter,
    group_by: &str,
    totals: &UsageTotals,
) -> Result<Vec<Value>, ApiError> {
    let (where_sql, params) = filter.where_sql("u");
    let mut groups: Vec<Value> = Vec::new();
    let ratio_of_cost = |cost: f64| -> f64 {
        if totals.cost_usd > 0.0 {
            cost / totals.cost_usd
        } else {
            0.0
        }
    };
    match group_by {
        "project" => {
            let sql = format!(
                "SELECT u.project_id, MAX(COALESCE(u.project_name_snapshot,'')), MAX(COALESCE(p.name,'')), COALESCE(SUM(u.input_tokens),0), COALESCE(SUM(u.output_tokens),0), COUNT(*), CAST(COALESCE(SUM(u.cost_usd),0) AS REAL)
                 FROM usage u LEFT JOIN projects p ON p.id = u.project_id
                 WHERE {where_sql}
                 GROUP BY u.project_id
                 ORDER BY SUM(u.cost_usd) DESC, SUM(u.input_tokens + u.output_tokens) DESC"
            );
            let mut q = sqlx::query_as::<_, (String, String, String, i64, i64, i64, f64)>(&sql);
            for p in &params {
                q = q.bind(p);
            }
            for (key, snapshot, current, input, output, records, cost) in
                q.fetch_all(state.db()).await?
            {
                groups.push(json!({
                    "key": key,
                    "label": group_label_for_project(&key, &snapshot, &current),
                    "project_id": key,
                    "input_tokens": input,
                    "output_tokens": output,
                    "total_tokens": input + output,
                    "records": records,
                    "cost_usd": cost,
                    "ratio": ratio_of_cost(cost)
                }));
            }
        }
        "agent" => {
            let sql = format!(
                "SELECT COALESCE(u.agent_profile_id, '__unattributed__'), MAX(COALESCE(u.agent_name,'')), MAX(COALESCE(ap.name,'')), COALESCE(SUM(u.input_tokens),0), COALESCE(SUM(u.output_tokens),0), COUNT(*), CAST(COALESCE(SUM(u.cost_usd),0) AS REAL)
                 FROM usage u LEFT JOIN agent_profiles ap ON ap.id = u.agent_profile_id
                 WHERE {where_sql}
                 GROUP BY COALESCE(u.agent_profile_id, '__unattributed__')
                 ORDER BY SUM(u.cost_usd) DESC, SUM(u.input_tokens + u.output_tokens) DESC"
            );
            let mut q = sqlx::query_as::<_, (String, String, String, i64, i64, i64, f64)>(&sql);
            for p in &params {
                q = q.bind(p);
            }
            for (key, snapshot, current, input, output, records, cost) in
                q.fetch_all(state.db()).await?
            {
                let agent_profile_id = if key == "__unattributed__" {
                    None
                } else {
                    Some(key.clone())
                };
                groups.push(json!({
                    "key": key,
                    "label": group_label_for_agent(&key, &snapshot, &current),
                    "agent_profile_id": agent_profile_id,
                    "input_tokens": input,
                    "output_tokens": output,
                    "total_tokens": input + output,
                    "records": records,
                    "cost_usd": cost,
                    "ratio": ratio_of_cost(cost)
                }));
            }
        }
        "model" => {
            let sql = format!(
                "SELECT COALESCE(NULLIF(u.model,''), ''), COALESCE(SUM(u.input_tokens),0), COALESCE(SUM(u.output_tokens),0), COUNT(*), CAST(COALESCE(SUM(u.cost_usd),0) AS REAL)
                 FROM usage u WHERE {where_sql}
                 GROUP BY COALESCE(NULLIF(u.model,''), '')
                 ORDER BY SUM(u.cost_usd) DESC, SUM(u.input_tokens + u.output_tokens) DESC"
            );
            let mut q = sqlx::query_as::<_, (String, i64, i64, i64, f64)>(&sql);
            for p in &params {
                q = q.bind(p);
            }
            for (model, input, output, records, cost) in q.fetch_all(state.db()).await? {
                let label = if model.trim().is_empty() {
                    "未知模型".to_string()
                } else {
                    model.clone()
                };
                groups.push(json!({
                    "key": model,
                    "label": label,
                    "model": model,
                    "input_tokens": input,
                    "output_tokens": output,
                    "total_tokens": input + output,
                    "records": records,
                    "cost_usd": cost,
                    "ratio": ratio_of_cost(cost)
                }));
            }
        }
        _ => {}
    }
    Ok(groups)
}

#[derive(Default, Clone, Copy)]
struct TrendAccum {
    input_tokens: i64,
    output_tokens: i64,
    records: i64,
    cost_usd: f64,
}

fn bucket_floor(date: NaiveDate, bucket: &str) -> NaiveDate {
    match bucket {
        "week" => date - ChronoDuration::days(date.weekday().num_days_from_monday() as i64),
        "month" => date.with_day(1).unwrap_or(date),
        _ => date,
    }
}

fn next_bucket(date: NaiveDate, bucket: &str) -> Option<NaiveDate> {
    match bucket {
        "week" => date.checked_add_days(chrono::Days::new(7)),
        "month" => {
            let (y, m) = (date.year(), date.month());
            if m == 12 {
                NaiveDate::from_ymd_opt(y + 1, 1, 1)
            } else {
                NaiveDate::from_ymd_opt(y, m + 1, 1)
            }
        }
        _ => date.succ_opt(),
    }
}

fn bucket_label(date: NaiveDate, bucket: &str) -> String {
    match bucket {
        "month" => date.format("%Y-%m").to_string(),
        _ => date.format("%Y-%m-%d").to_string(),
    }
}

fn local_date_from_utc_bound(bound: &str, end_exclusive: bool) -> Option<NaiveDate> {
    let dt = DateTime::parse_from_rfc3339(bound).ok()?;
    let local = dt.with_timezone(&Local);
    if end_exclusive {
        (local - ChronoDuration::milliseconds(1)).date_naive().into()
    } else {
        Some(local.date_naive())
    }
}

async fn fetch_trend(
    state: &AppState,
    filter: &UsageFilter,
    bucket: &str,
) -> Result<Vec<Value>, ApiError> {
    let (where_sql, params) = filter.where_sql("u");
    let sql = format!(
        "SELECT u.created_at, u.input_tokens, u.output_tokens, u.cost_usd FROM usage u WHERE {where_sql} ORDER BY u.created_at ASC"
    );
    let mut q = sqlx::query_as::<_, (String, i64, i64, f64)>(&sql);
    for p in &params {
        q = q.bind(p);
    }
    let rows = q.fetch_all(state.db()).await?;
    let mut map: BTreeMap<NaiveDate, TrendAccum> = BTreeMap::new();
    for (created_at, input, output, cost) in rows {
        let Ok(dt) = DateTime::parse_from_rfc3339(&created_at) else {
            continue;
        };
        let date = bucket_floor(dt.with_timezone(&Local).date_naive(), bucket);
        let entry = map.entry(date).or_default();
        entry.input_tokens += input;
        entry.output_tokens += output;
        entry.records += 1;
        entry.cost_usd += cost;
    }
    if map.is_empty() {
        return Ok(Vec::new());
    }
    let min_present = *map.keys().next().unwrap();
    let max_present = *map.keys().next_back().unwrap();
    let start = filter
        .from
        .as_deref()
        .and_then(|b| local_date_from_utc_bound(b, false))
        .map(|d| bucket_floor(d, bucket))
        .unwrap_or(min_present);
    let end = filter
        .to
        .as_deref()
        .and_then(|b| local_date_from_utc_bound(b, true))
        .map(|d| bucket_floor(d, bucket))
        .unwrap_or(max_present);
    let start = start.min(min_present);
    let end = end.max(max_present);
    // 防止超大自定义范围生成过多空桶：超过 400 桶时只返回有数据的桶。
    let mut count = 0usize;
    let mut cursor = start;
    let mut capped = false;
    loop {
        count += 1;
        if count > 400 {
            capped = true;
            break;
        }
        if cursor >= end {
            break;
        }
        match next_bucket(cursor, bucket) {
            Some(next) if next > cursor => cursor = next,
            _ => break,
        }
    }
    let mut out = Vec::new();
    if capped {
        for (date, acc) in map {
            out.push(trend_item(date, bucket, acc));
        }
        return Ok(out);
    }
    let mut cursor = start;
    loop {
        let acc = map.get(&cursor).copied().unwrap_or_default();
        out.push(trend_item(cursor, bucket, acc));
        if cursor >= end {
            break;
        }
        match next_bucket(cursor, bucket) {
            Some(next) if next > cursor => cursor = next,
            _ => break,
        }
    }
    Ok(out)
}

fn trend_item(date: NaiveDate, bucket: &str, acc: TrendAccum) -> Value {
    let start_str = match bucket {
        "month" => date.format("%Y-%m-01").to_string(),
        _ => date.format("%Y-%m-%d").to_string(),
    };
    json!({
        "bucket_start": start_str,
        "bucket_label": bucket_label(date, bucket),
        "input_tokens": acc.input_tokens,
        "output_tokens": acc.output_tokens,
        "total_tokens": acc.input_tokens + acc.output_tokens,
        "records": acc.records,
        "cost_usd": acc.cost_usd
    })
}

pub async fn usage_summary(
    State(state): State<AppState>,
    Query(query): Query<UsageQuery>,
) -> ApiResult {
    let filter = UsageFilter::from_query(&query)?;
    let group_by = clean(query.group_by.clone()).unwrap_or_else(|| "none".to_string());
    if !matches!(group_by.as_str(), "project" | "agent" | "model" | "none") {
        return Err(ApiError::bad("group_by 仅支持 project / agent / model / none"));
    }
    let bucket = clean(query.bucket.clone()).unwrap_or_else(|| "day".to_string());
    if !matches!(bucket.as_str(), "day" | "week" | "month") {
        return Err(ApiError::bad("bucket 仅支持 day / week / month"));
    }
    let totals = fetch_usage_totals(&state, &filter, "u").await?;
    let groups = fetch_groups(&state, &filter, &group_by, &totals).await?;
    let trend = fetch_trend(&state, &filter, &bucket).await?;
    ok(json!({
        "totals": totals.to_json(),
        "groups": groups,
        "trend": trend,
        "unattributed_count": totals.unattributed_count,
        "has_unattributed": totals.unattributed_count > 0,
        "coverage": { "global_domo_included": true },
        "price_note": USAGE_PRICE_NOTE,
        "estimation_note": USAGE_ESTIMATION_NOTE,
        "group_by": group_by,
        "bucket": bucket
    }))
}

fn usage_item_json(
    u: &Usage,
    project_names: &HashMap<String, String>,
    agent_names: &HashMap<String, String>,
) -> Value {
    let project_name = if u.project_id.is_empty() {
        "不归属项目 · 全局 Domo".to_string()
    } else if !u.project_name_snapshot.trim().is_empty() {
        u.project_name_snapshot.trim().to_string()
    } else {
        project_names
            .get(&u.project_id)
            .cloned()
            .unwrap_or_else(|| u.project_id.clone())
    };
    let agent_name = if !u.agent_name.trim().is_empty() {
        u.agent_name.trim().to_string()
    } else if let Some(aid) = u.agent_profile_id.as_deref() {
        agent_names.get(aid).cloned().unwrap_or_default()
    } else {
        String::new()
    };
    json!({
        "id": u.id,
        "project_id": u.project_id,
        "project_name": project_name,
        "project_name_snapshot": u.project_name_snapshot,
        "member_id": u.member_id,
        "member_name": u.member_name,
        "role_key": u.role_key,
        "agent_profile_id": u.agent_profile_id,
        "agent_name": agent_name,
        "model": u.model,
        "source": u.source,
        "source_label": if u.source == "global_domo" { "全局 Domo" } else { "项目成员" },
        "input_tokens": u.input_tokens,
        "output_tokens": u.output_tokens,
        "total_tokens": u.input_tokens + u.output_tokens,
        "cost_usd": u.cost_usd,
        "input_rate_usd_per_m": u.input_rate_usd_per_m,
        "output_rate_usd_per_m": u.output_rate_usd_per_m,
        "price_version": u.price_version,
        "status": u.status,
        "duration_ms": u.duration_ms,
        "meta": u.meta,
        "created_at": u.created_at
    })
}

pub async fn usage_records(
    State(state): State<AppState>,
    Query(query): Query<UsageQuery>,
) -> ApiResult {
    let filter = UsageFilter::from_query(&query)?;
    let page = query.page.unwrap_or(1);
    if page < 1 {
        return Err(ApiError::bad("page 必须大于等于 1"));
    }
    let page_size = query.page_size.unwrap_or(20);
    if !(1..=200).contains(&page_size) {
        return Err(ApiError::bad("page_size 需在 1-200 之间"));
    }
    let sort = clean(query.sort.clone()).unwrap_or_else(|| "created_at".to_string());
    let sort_expr = match sort.as_str() {
        "created_at" => "u.created_at",
        "total_tokens" => "(u.input_tokens + u.output_tokens)",
        "cost_usd" => "u.cost_usd",
        _ => return Err(ApiError::bad("sort 仅支持 created_at / total_tokens / cost_usd")),
    };
    let order = clean(query.order.clone())
        .unwrap_or_else(|| "desc".to_string())
        .to_lowercase();
    let order_sql = match order.as_str() {
        "asc" => "ASC",
        "desc" => "DESC",
        _ => return Err(ApiError::bad("order 仅支持 asc / desc")),
    };
    let totals = fetch_usage_totals(&state, &filter, "u").await?;
    let (where_sql, params) = filter.where_sql("u");
    let sql = format!(
        "SELECT u.* FROM usage u WHERE {where_sql} ORDER BY {sort_expr} {order_sql}, u.rowid DESC LIMIT ? OFFSET ?"
    );
    let mut q = sqlx::query_as::<_, Usage>(&sql);
    for p in &params {
        q = q.bind(p);
    }
    let rows = q
        .bind(page_size)
        .bind((page - 1) * page_size)
        .fetch_all(state.db())
        .await?;

    let projects: Vec<(String, String)> =
        sqlx::query_as("SELECT id, name FROM projects ORDER BY name COLLATE NOCASE")
            .fetch_all(state.db())
            .await?;
    let project_names: HashMap<String, String> = projects.into_iter().collect();
    let agents: Vec<(String, String)> =
        sqlx::query_as("SELECT id, name FROM agent_profiles ORDER BY name COLLATE NOCASE")
            .fetch_all(state.db())
            .await?;
    let agent_names: HashMap<String, String> = agents.into_iter().collect();
    let items: Vec<Value> = rows
        .iter()
        .map(|u| usage_item_json(u, &project_names, &agent_names))
        .collect();
    ok(json!({
        "items": items,
        "total": totals.records,
        "page": page,
        "page_size": page_size,
        "filtered_totals": totals.to_json(),
        "unattributed_count": totals.unattributed_count,
        "has_unattributed": totals.unattributed_count > 0,
        "coverage": { "global_domo_included": true },
        "price_note": USAGE_PRICE_NOTE,
        "estimation_note": USAGE_ESTIMATION_NOTE
    }))
}

pub async fn usage_options(State(state): State<AppState>) -> ApiResult {
    let projects: Vec<(String, String, String)> =
        sqlx::query_as("SELECT id, name, status FROM projects ORDER BY name COLLATE NOCASE")
            .fetch_all(state.db())
            .await?;
    let projects_json: Vec<Value> = projects
        .into_iter()
        .map(|(id, name, status)| json!({ "id": id, "name": name, "status": status, "archived": status == "archived" }))
        .collect();
    let agents: Vec<(String, String)> =
        sqlx::query_as("SELECT id, name FROM agent_profiles ORDER BY name COLLATE NOCASE")
            .fetch_all(state.db())
            .await?;
    let mut agents_json: Vec<Value> = agents
        .into_iter()
        .map(|(id, name)| json!({ "id": id, "name": name, "historical": false }))
        .collect();
    let unattributed_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM usage WHERE agent_profile_id IS NULL",
    )
    .fetch_one(state.db())
    .await
    .unwrap_or(0);
    if unattributed_count > 0 {
        agents_json.push(json!({
            "id": "__unattributed__",
            "name": "未记录 Agent（历史）",
            "historical": true,
            "count": unattributed_count
        }));
    }
    let models: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT model FROM usage WHERE trim(COALESCE(model,'')) != '' ORDER BY model COLLATE NOCASE",
    )
    .fetch_all(state.db())
    .await
    .unwrap_or_default();
    let members: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT member_name FROM usage WHERE trim(COALESCE(member_name,'')) != '' ORDER BY member_name COLLATE NOCASE",
    )
    .fetch_all(state.db())
    .await
    .unwrap_or_default();
    let role_keys: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT role_key FROM usage WHERE trim(COALESCE(role_key,'')) != '' ORDER BY role_key COLLATE NOCASE",
    )
    .fetch_all(state.db())
    .await
    .unwrap_or_default();
    let (earliest_at, latest_at): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT MIN(created_at), MAX(created_at) FROM usage")
            .fetch_one(state.db())
            .await
            .unwrap_or((None, None));
    ok(json!({
        "projects": projects_json,
        "agents": agents_json,
        "models": models,
        "members": members,
        "role_keys": role_keys,
        "sources": [
            { "value": "project", "label": "项目成员" },
            { "value": "global_domo", "label": "全局 Domo" }
        ],
        "earliest_at": earliest_at,
        "latest_at": latest_at,
        "unattributed_count": unattributed_count,
        "has_unattributed": unattributed_count > 0,
        "coverage": { "global_domo_included": true },
        "price_note": USAGE_PRICE_NOTE,
        "estimation_note": USAGE_ESTIMATION_NOTE,
        "estimation_effective_date": "2026-12-26"
    }))
}

/* ------------------------------- 价格规则 ------------------------------- */

#[derive(Debug, Deserialize)]
pub struct PriceInput {
    pub model: Option<String>,
    pub input_price_per_m: Option<f64>,
    pub output_price_per_m: Option<f64>,
}

fn validate_price_value(name: &str, value: f64) -> Result<f64, ApiError> {
    if !value.is_finite() || value < 0.0 {
        return Err(ApiError::bad(format!("{name}必须为非负有限数字")));
    }
    Ok(value)
}

async fn fetch_price_rule(state: &AppState, id: &str) -> Result<PriceRule, ApiError> {
    sqlx::query_as::<_, PriceRule>("SELECT * FROM price_rules WHERE id = ?")
        .bind(id)
        .fetch_one(state.db())
        .await
        .map_err(|_| ApiError::not_found("价格规则不存在"))
}

pub async fn list_prices(State(state): State<AppState>) -> ApiResult {
    let all: Vec<PriceRule> =
        sqlx::query_as("SELECT * FROM price_rules ORDER BY CASE WHEN model = '' THEN 0 ELSE 1 END, model COLLATE NOCASE")
            .fetch_all(state.db())
            .await?;
    let default_rule = all
        .iter()
        .find(|r| r.model.is_empty())
        .cloned()
        .unwrap_or_else(|| PriceRule {
            id: "price_default".to_string(),
            model: String::new(),
            input_price_per_m: 3.0,
            output_price_per_m: 15.0,
            created_at: String::new(),
            updated_at: String::new(),
        });
    let overrides: Vec<PriceRule> = all.into_iter().filter(|r| !r.model.is_empty()).collect();
    ok(json!({
        "default": default_rule,
        "overrides": overrides,
        "formula": "费用（USD）= 输入 tokens / 1,000,000 × 输入单价 + 输出 tokens / 1,000,000 × 输出单价",
        "note": "修改价格只影响之后写入的新记录；历史记录按写入时的费率快照，不追溯重算。",
        "price_note": USAGE_PRICE_NOTE
    }))
}

pub async fn create_price(State(state): State<AppState>, Json(input): Json<PriceInput>) -> ApiResult {
    let model = input.model.unwrap_or_default().trim().to_string();
    if model.is_empty() {
        return Err(ApiError::bad("模型名不能为空（默认规则请编辑默认价格）"));
    }
    if model == "__default__" {
        return Err(ApiError::bad("无效的模型名"));
    }
    let input_rate = validate_price_value(
        "输入单价",
        input
            .input_price_per_m
            .ok_or_else(|| ApiError::bad("请填写输入单价（USD / 百万 tokens）"))?,
    )?;
    let output_rate = validate_price_value(
        "输出单价",
        input
            .output_price_per_m
            .ok_or_else(|| ApiError::bad("请填写输出单价（USD / 百万 tokens）"))?,
    )?;
    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM price_rules WHERE model = ?")
        .bind(&model)
        .fetch_one(state.db())
        .await
        .unwrap_or(0);
    if exists > 0 {
        return Err(ApiError::bad(format!("模型「{model}」已存在价格规则，请直接编辑")));
    }
    let id = new_id("price");
    let ts = now();
    sqlx::query(
        "INSERT INTO price_rules (id, model, input_price_per_m, output_price_per_m, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&model)
    .bind(input_rate)
    .bind(output_rate)
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await?;
    let rule = fetch_price_rule(&state, &id).await?;
    ok(json!({ "rule": rule }))
}

pub async fn update_price(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<PriceInput>,
) -> ApiResult {
    let existing = fetch_price_rule(&state, &id).await?;
    let is_default = existing.model.is_empty();
    let model = match input.model {
        Some(v) => {
            let trimmed = v.trim().to_string();
            if is_default && !trimmed.is_empty() {
                return Err(ApiError::bad("默认价格规则的模型标识必须保持为空"));
            }
            if !is_default {
                if trimmed.is_empty() {
                    return Err(ApiError::bad("模型名不能为空"));
                }
                trimmed
            } else {
                String::new()
            }
        }
        None => existing.model.clone(),
    };
    if !is_default && model != existing.model {
        let dup: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM price_rules WHERE model = ? AND id != ?",
        )
        .bind(&model)
        .bind(&id)
        .fetch_one(state.db())
        .await
        .unwrap_or(0);
        if dup > 0 {
            return Err(ApiError::bad(format!("模型「{model}」已存在价格规则")));
        }
    }
    let input_rate = validate_price_value(
        "输入单价",
        input.input_price_per_m.unwrap_or(existing.input_price_per_m),
    )?;
    let output_rate = validate_price_value(
        "输出单价",
        input.output_price_per_m.unwrap_or(existing.output_price_per_m),
    )?;
    let ts = now();
    sqlx::query(
        "UPDATE price_rules SET model = ?, input_price_per_m = ?, output_price_per_m = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&model)
    .bind(input_rate)
    .bind(output_rate)
    .bind(&ts)
    .bind(&id)
    .execute(state.db())
    .await?;
    let rule = fetch_price_rule(&state, &id).await?;
    ok(json!({ "rule": rule }))
}

#[derive(Debug, Deserialize, Default)]
pub struct PriceResetInput {
    pub model: Option<String>,
}

pub async fn reset_prices(
    State(state): State<AppState>,
    Json(input): Json<PriceResetInput>,
) -> ApiResult {
    let ts = now();
    if let Some(model) = clean(input.model) {
        sqlx::query("DELETE FROM price_rules WHERE model = ? AND model != ''")
            .bind(&model)
            .execute(state.db())
            .await?;
        ok(json!({ "ok": true, "reset": "override", "model": model }))
    } else {
        sqlx::query(
            "INSERT INTO price_rules (id, model, input_price_per_m, output_price_per_m, created_at, updated_at)
             VALUES ('price_default', '', 3.0, 15.0, ?, ?)
             ON CONFLICT(id) DO UPDATE SET input_price_per_m = 3.0, output_price_per_m = 15.0, updated_at = excluded.updated_at",
        )
        .bind(&ts)
        .bind(&ts)
        .execute(state.db())
        .await?;
        sqlx::query("DELETE FROM price_rules WHERE model != ''")
            .execute(state.db())
            .await?;
        ok(json!({ "ok": true, "reset": "all", "default_input_price_per_m": 3.0, "default_output_price_per_m": 15.0 }))
    }
}

pub async fn delete_price(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let existing = fetch_price_rule(&state, &id).await?;
    if existing.model.is_empty() {
        return Err(ApiError::bad("默认价格规则不能删除，可修改价格或恢复默认"));
    }
    sqlx::query("DELETE FROM price_rules WHERE id = ?")
        .bind(&id)
        .execute(state.db())
        .await?;
    ok(json!({ "ok": true }))
}
