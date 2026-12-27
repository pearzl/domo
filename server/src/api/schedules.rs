use axum::extract::{Path, State};
use axum::Json;
use chrono::{Local, NaiveDateTime, TimeZone, Utc};
use serde::Deserialize;
use serde_json::json;

use super::{ok, ApiError, ApiResult};
use crate::collab;
use crate::models::{new_id, Member, Schedule};
use crate::schedule;
use crate::state::AppState;

const MAX_NAME_CHARS: usize = 100;
const MAX_PROMPT_CHARS: usize = 8000;

#[derive(Debug, Deserialize)]
pub struct ScheduleInput {
    pub member_id: Option<String>,
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub schedule_type: Option<String>,
    pub interval_minutes: Option<i64>,
    pub daily_time: Option<String>,
    pub once_at: Option<String>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone)]
struct Timing {
    schedule_type: String,
    interval_minutes: i64,
    daily_time: String,
    once_at: Option<String>,
}

fn normalize_once_at(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad("请选择一次性执行时间"));
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Ok(schedule::format_ts(dt.with_timezone(&Utc)));
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M") {
        if let Some(local) = Local.from_local_datetime(&naive).earliest() {
            return Ok(schedule::format_ts(local.with_timezone(&Utc)));
        }
    }
    Err(ApiError::bad(
        "一次性执行时间格式无效，请使用本地日期时间或 ISO 时间",
    ))
}

fn validate_timing(
    schedule_type_raw: Option<&str>,
    interval: Option<i64>,
    daily: Option<&str>,
    once_at_raw: Option<&str>,
    existing: Option<&Schedule>,
) -> Result<Timing, ApiError> {
    let base_type = existing
        .map(|s| s.schedule_type.clone())
        .unwrap_or_else(|| "interval".to_string());
    let schedule_type = match schedule_type_raw.map(|s| s.trim().to_lowercase()) {
        Some(s) if !s.is_empty() => s,
        _ => base_type,
    };
    let base_interval = existing.map(|s| s.interval_minutes).unwrap_or(60);
    let base_daily = existing
        .map(|s| s.daily_time.clone())
        .unwrap_or_else(|| "09:00".to_string());
    let interval_minutes = interval.unwrap_or(base_interval);
    let daily_raw = daily
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(base_daily);
    match schedule_type.as_str() {
        "interval" => {
            if !(1..=43200).contains(&interval_minutes) {
                return Err(ApiError::bad("间隔分钟数需在 1 到 43200 之间（最长 30 天）"));
            }
            let daily_time = normalize_daily_time(&daily_raw).unwrap_or_else(|_| "09:00".to_string());
            Ok(Timing {
                schedule_type: "interval".to_string(),
                interval_minutes,
                daily_time,
                once_at: None,
            })
        }
        "daily" => {
            let daily_time = normalize_daily_time(&daily_raw)?;
            let interval_minutes = if (1..=43200).contains(&interval_minutes) {
                interval_minutes
            } else {
                60
            };
            Ok(Timing {
                schedule_type: "daily".to_string(),
                interval_minutes,
                daily_time,
                once_at: None,
            })
        }
        "once" => {
            let provided = once_at_raw.map(str::trim).filter(|s| !s.is_empty());
            let once_at = match provided {
                Some(raw) => normalize_once_at(raw)?,
                None => existing
                    .filter(|e| e.schedule_type == "once")
                    .map(|e| e.next_run_at.clone())
                    .ok_or_else(|| ApiError::bad("请选择一次性执行时间"))?,
            };
            if provided.is_some() || existing.is_none() {
                if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&once_at) {
                    if dt.with_timezone(&Utc) <= Utc::now() {
                        return Err(ApiError::bad("一次性执行时间需晚于当前时间"));
                    }
                }
            }
            let daily_time = normalize_daily_time(&daily_raw).unwrap_or_else(|_| "09:00".to_string());
            let interval_minutes = if (1..=43200).contains(&interval_minutes) {
                interval_minutes
            } else {
                60
            };
            Ok(Timing {
                schedule_type: "once".to_string(),
                interval_minutes,
                daily_time,
                once_at: Some(once_at),
            })
        }
        _ => Err(ApiError::bad(
            "触发方式仅支持 interval（按间隔）、daily（每日定时）或 once（仅一次）",
        )),
    }
}

fn normalize_daily_time(raw: &str) -> Result<String, ApiError> {
    let (hour, minute) =
        schedule::parse_daily_time(raw).map_err(|e| ApiError::bad(format!("{e}")))?;
    Ok(format!("{hour:02}:{minute:02}"))
}

fn clean_name(raw: Option<String>, fallback: Option<&str>) -> Result<String, ApiError> {
    let name = match raw {
        Some(v) => v.trim().to_string(),
        None => fallback.unwrap_or_default().to_string(),
    };
    if name.is_empty() {
        return Err(ApiError::bad("请填写定时任务名称"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(ApiError::bad(format!(
            "定时任务名称不能超过 {MAX_NAME_CHARS} 字"
        )));
    }
    Ok(name)
}

fn clean_prompt(raw: Option<String>, fallback: Option<&str>) -> Result<String, ApiError> {
    let prompt = match raw {
        Some(v) => v.trim().to_string(),
        None => fallback.unwrap_or_default().to_string(),
    };
    if prompt.is_empty() {
        return Err(ApiError::bad("请填写定时任务要执行的指令"));
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(ApiError::bad(format!(
            "定时任务指令不能超过 {MAX_PROMPT_CHARS} 字"
        )));
    }
    Ok(prompt)
}

fn describe_timing(timing: &Timing) -> String {
    if timing.schedule_type == "once" {
        format!("仅一次（{}）", timing.once_at.as_deref().unwrap_or(""))
    } else if timing.schedule_type == "daily" {
        format!("每天 {}", timing.daily_time)
    } else if timing.interval_minutes >= 60 && timing.interval_minutes % 60 == 0 {
        format!("每 {} 小时", timing.interval_minutes / 60)
    } else {
        format!("每 {} 分钟", timing.interval_minutes)
    }
}

async fn member_in_project(
    state: &AppState,
    project_id: &str,
    member_id: &str,
) -> Result<Member, ApiError> {
    let member = collab::get_member(state, member_id)
        .await
        .map_err(|_| ApiError::not_found("成员不存在"))?;
    if member.project_id != project_id {
        return Err(ApiError::not_found("成员不属于该项目"));
    }
    Ok(member)
}

async fn load_schedule(state: &AppState, project_id: &str, schedule_id: &str) -> Result<Schedule, ApiError> {
    sqlx::query_as::<_, Schedule>("SELECT * FROM schedules WHERE id = ? AND project_id = ?")
        .bind(schedule_id)
        .bind(project_id)
        .fetch_optional(state.db())
        .await?
        .ok_or_else(|| ApiError::not_found("定时任务不存在"))
}

pub async fn list_schedules(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult {
    let _project = collab::get_project(&state, &id).await?;
    let schedules = sqlx::query_as::<_, Schedule>(
        "SELECT * FROM schedules WHERE project_id = ? ORDER BY created_at ASC, rowid ASC",
    )
    .bind(&id)
    .fetch_all(state.db())
    .await?;
    ok(json!({ "schedules": schedules }))
}

pub async fn create_schedule(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ScheduleInput>,
) -> ApiResult {
    let project = collab::get_project(&state, &id).await?;
    if project.status == "archived" {
        return Err(ApiError::bad("项目已归档，无法新建定时任务"));
    }
    if project.delivery_submitted || project.accepted_at.is_some() {
        return Err(ApiError::bad("项目已交付待验收/已验收，暂不允许新建定时任务"));
    }
    let member_id = input.member_id.unwrap_or_default().trim().to_string();
    if member_id.is_empty() {
        return Err(ApiError::bad("请选择执行成员"));
    }
    let member = member_in_project(&state, &id, &member_id).await?;
    if member.status == "stopped" {
        return Err(ApiError::bad("所选成员已停止，无法绑定定时任务"));
    }
    let name = clean_name(input.name, None)?;
    let prompt = clean_prompt(input.prompt, None)?;
    let timing = validate_timing(
        input.schedule_type.as_deref(),
        input.interval_minutes,
        input.daily_time.as_deref(),
        input.once_at.as_deref(),
        None,
    )?;
    let enabled = input.enabled.unwrap_or(true);
    let now_utc = Utc::now();
    let ts = schedule::format_ts(now_utc);
    let next_run_at = if timing.schedule_type == "once" {
        timing.once_at.clone().unwrap_or_default()
    } else {
        schedule::format_ts(
            schedule::compute_next_run(
                &timing.schedule_type,
                timing.interval_minutes,
                &timing.daily_time,
                now_utc,
            )
            .map_err(ApiError::from)?,
        )
    };
    let sid = new_id("sch");
    sqlx::query(
        "INSERT INTO schedules (id, project_id, member_id, name, prompt, schedule_type, interval_minutes, daily_time, enabled, next_run_at, last_run_at, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?)",
    )
    .bind(&sid)
    .bind(&id)
    .bind(&member_id)
    .bind(&name)
    .bind(&prompt)
    .bind(&timing.schedule_type)
    .bind(timing.interval_minutes)
    .bind(&timing.daily_time)
    .bind(enabled)
    .bind(&next_run_at)
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await?;
    collab::emit_event(
        &state,
        Some(&id),
        Some(&member_id),
        "schedule.created",
        &format!(
            "新建定时任务「{}」：{}，由{}执行{}",
            name,
            describe_timing(&timing),
            member.name,
            if enabled { "" } else { "（已停用）" }
        ),
        json!({
            "schedule_id": sid,
            "schedule_name": name,
            "member_id": member_id,
            "member_name": member.name,
            "schedule_type": timing.schedule_type,
            "interval_minutes": timing.interval_minutes,
            "daily_time": timing.daily_time,
            "once_at": timing.once_at,
            "enabled": enabled,
        }),
    )
    .await;
    state.broadcast(Some(&id), "schedule", json!({ "schedule_id": sid, "changed": "created" }));
    state.notify_scheduler();
    let created = load_schedule(&state, &id, &sid).await?;
    ok(json!({ "schedule": created }))
}

pub async fn update_schedule(
    State(state): State<AppState>,
    Path((id, sid)): Path<(String, String)>,
    Json(input): Json<ScheduleInput>,
) -> ApiResult {
    let project = collab::get_project(&state, &id).await?;
    if project.status == "archived" {
        return Err(ApiError::bad("项目已归档，无法修改定时任务"));
    }
    let existing = load_schedule(&state, &id, &sid).await?;
    let member_id = match input
        .member_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(m) => m.to_string(),
        None => existing.member_id.clone(),
    };
    let member = member_in_project(&state, &id, &member_id).await?;
    if member.status == "stopped" && member_id != existing.member_id {
        return Err(ApiError::bad("所选成员已停止，无法绑定定时任务"));
    }
    let name = clean_name(input.name, Some(&existing.name))?;
    let prompt = clean_prompt(input.prompt, Some(&existing.prompt))?;
    let timing = validate_timing(
        input.schedule_type.as_deref(),
        input.interval_minutes,
        input.daily_time.as_deref(),
        input.once_at.as_deref(),
        Some(&existing),
    )?;
    let enabled = input.enabled.unwrap_or(existing.enabled);
    let now_utc = Utc::now();
    let now_ts = schedule::format_ts(now_utc);
    let next_run_at = if timing.schedule_type == "once" {
        match &timing.once_at {
            Some(value) if existing.schedule_type != "once" || value != &existing.next_run_at => {
                value.clone()
            }
            _ => existing.next_run_at.clone(),
        }
    } else if !enabled {
        existing.next_run_at.clone()
    } else if timing.schedule_type != existing.schedule_type
        || timing.interval_minutes != existing.interval_minutes
        || timing.daily_time != existing.daily_time
        || !existing.enabled
        || existing.next_run_at.trim().is_empty()
    {
        schedule::format_ts(
            schedule::compute_next_run(
                &timing.schedule_type,
                timing.interval_minutes,
                &timing.daily_time,
                now_utc,
            )
            .map_err(ApiError::from)?,
        )
    } else {
        existing.next_run_at.clone()
    };
    sqlx::query(
        "UPDATE schedules SET member_id = ?, name = ?, prompt = ?, schedule_type = ?, interval_minutes = ?, daily_time = ?, enabled = ?, next_run_at = ?, updated_at = ? WHERE id = ? AND project_id = ?",
    )
    .bind(&member_id)
    .bind(&name)
    .bind(&prompt)
    .bind(&timing.schedule_type)
    .bind(timing.interval_minutes)
    .bind(&timing.daily_time)
    .bind(enabled)
    .bind(&next_run_at)
    .bind(&now_ts)
    .bind(&sid)
    .bind(&id)
    .execute(state.db())
    .await?;
    collab::emit_event(
        &state,
        Some(&id),
        Some(&member_id),
        "schedule.updated",
        &format!(
            "更新定时任务「{}」：{}，由{}执行{}",
            name,
            describe_timing(&timing),
            member.name,
            if enabled { "" } else { "（已停用）" }
        ),
        json!({
            "schedule_id": sid,
            "schedule_name": name,
            "member_id": member_id,
            "enabled": enabled,
            "next_run_at": next_run_at,
        }),
    )
    .await;
    state.broadcast(Some(&id), "schedule", json!({ "schedule_id": sid, "changed": "updated" }));
    state.notify_scheduler();
    let updated = load_schedule(&state, &id, &sid).await?;
    ok(json!({ "schedule": updated }))
}

pub async fn delete_schedule(
    State(state): State<AppState>,
    Path((id, sid)): Path<(String, String)>,
) -> ApiResult {
    let _project = collab::get_project(&state, &id).await?;
    let existing = load_schedule(&state, &id, &sid).await?;
    sqlx::query("DELETE FROM schedules WHERE id = ? AND project_id = ?")
        .bind(&sid)
        .bind(&id)
        .execute(state.db())
        .await?;
    sqlx::query(
        "UPDATE inbox SET status = 'cancelled' WHERE project_id = ? AND trigger_type = 'scheduled' AND source_message_id = ? AND status = 'pending'",
    )
    .bind(&id)
    .bind(&sid)
    .execute(state.db())
    .await?;
    collab::emit_event(
        &state,
        Some(&id),
        Some(&existing.member_id),
        "schedule.deleted",
        &format!("删除定时任务「{}」", existing.name),
        json!({ "schedule_id": sid, "schedule_name": existing.name }),
    )
    .await;
    state.broadcast(Some(&id), "schedule", json!({ "schedule_id": sid, "changed": "deleted" }));
    ok(json!({ "ok": true }))
}

pub async fn run_schedule_now(
    State(state): State<AppState>,
    Path((id, sid)): Path<(String, String)>,
) -> ApiResult {
    let project = collab::get_project(&state, &id).await?;
    if project.status == "archived" {
        return Err(ApiError::bad("项目已归档，无法执行定时任务"));
    }
    if project.status != "active" {
        return Err(ApiError::bad("项目当前已暂停，请先继续项目后再立即执行"));
    }
    if project.delivery_submitted || project.accepted_at.is_some() {
        return Err(ApiError::bad("项目已交付待验收/已验收，暂不允许立即执行定时任务"));
    }
    let sched = load_schedule(&state, &id, &sid).await?;
    let member = member_in_project(&state, &id, &sched.member_id).await?;
    if member.status == "paused" || member.status == "stopped" {
        let state_label = if member.status == "paused" { "暂停" } else { "停止" };
        return Err(ApiError::bad(format!(
            "成员「{}」当前已{}，无法执行定时任务",
            member.name, state_label
        )));
    }
    let now_utc = Utc::now();
    let now_ts = schedule::format_ts(now_utc);
    let payload = json!({
        "schedule_id": sched.id,
        "schedule_name": sched.name,
        "prompt": sched.prompt,
        "scheduled_for": now_ts,
        "manual": true,
    });
    let enqueued = collab::enqueue_inbox(
        &state,
        &id,
        &sched.member_id,
        "scheduled",
        Some(&sched.id),
        None,
        payload,
        0,
    )
    .await?;
    if enqueued {
        sqlx::query("UPDATE schedules SET last_run_at = ?, updated_at = ? WHERE id = ?")
            .bind(&now_ts)
            .bind(&now_ts)
            .bind(&sid)
            .execute(state.db())
            .await?;
        collab::emit_event(
            &state,
            Some(&id),
            Some(&sched.member_id),
            "schedule.triggered",
            &format!("手动触发定时任务「{}」", sched.name),
            json!({
                "schedule_id": sid,
                "schedule_name": sched.name,
                "scheduled_for": now_ts,
                "manual": true,
            }),
        )
        .await;
        state.broadcast(Some(&id), "schedule", json!({ "schedule_id": sid, "changed": "ran" }));
    }
    state.notify_scheduler();
    ok(json!({
        "ok": true,
        "triggered": enqueued,
        "message": if enqueued { "已加入成员执行队列" } else { "该定时任务已有待处理或执行中的触发，已合并" }
    }))
}
