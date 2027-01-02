//! 成员执行轨迹只读接口：轮次列表与单轮事件分页。
//! 所有查询都校验 project / member / turn 归属，避免跨项目或跨成员读取。

use axum::extract::{Path, Query, State};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{ok, ApiError, ApiResult};
use crate::collab;
use crate::models::{Member, MemberTurn, MemberTurnEvent};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct TurnsQuery {
    pub before: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct TurnEventsQuery {
    pub after_seq: Option<i64>,
    pub before_seq: Option<i64>,
    pub limit: Option<i64>,
}

async fn ensure_member(state: &AppState, project_id: &str, member_id: &str) -> Result<(), ApiError> {
    collab::get_project(state, project_id).await?;
    let member: Option<Member> = sqlx::query_as::<_, Member>(
        "SELECT * FROM project_members WHERE id = ? AND project_id = ?",
    )
    .bind(member_id)
    .bind(project_id)
    .fetch_optional(state.db())
    .await?;
    if member.is_none() {
        return Err(ApiError::not_found("成员不存在或不属于该项目"));
    }
    Ok(())
}

async fn ensure_turn(
    state: &AppState,
    project_id: &str,
    member_id: &str,
    turn_id: &str,
) -> Result<(), ApiError> {
    let exists: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM member_turns WHERE id = ? AND project_id = ? AND member_id = ? LIMIT 1",
    )
    .bind(turn_id)
    .bind(project_id)
    .bind(member_id)
    .fetch_optional(state.db())
    .await?;
    if exists.is_none() {
        return Err(ApiError::not_found("轮次不存在或不属于该成员"));
    }
    Ok(())
}

/// 某成员的轮次列表（按开始时间倒序分页），附带最近一条轨迹事件摘要用于卡片/列表展示。
pub async fn list_turns(
    State(state): State<AppState>,
    Path((project_id, member_id)): Path<(String, String)>,
    Query(query): Query<TurnsQuery>,
) -> ApiResult {
    ensure_member(&state, &project_id, &member_id).await?;
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let fetch_limit = limit + 1;
    let before = query
        .before
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut turns: Vec<MemberTurn> = if let Some(before_id) = before {
        let cursor: Option<(String, String)> = sqlx::query_as(
            "SELECT started_at, id FROM member_turns WHERE id = ? AND project_id = ? AND member_id = ?",
        )
        .bind(before_id)
        .bind(&project_id)
        .bind(&member_id)
        .fetch_optional(state.db())
        .await?;
        let Some((started_at, id)) = cursor else {
            return Err(ApiError::bad("before 轮次不存在或不属于该成员"));
        };
        sqlx::query_as::<_, MemberTurn>(
            "SELECT * FROM member_turns WHERE project_id = ? AND member_id = ? \
             AND (started_at < ? OR (started_at = ? AND id < ?)) \
             ORDER BY started_at DESC, id DESC LIMIT ?",
        )
        .bind(&project_id)
        .bind(&member_id)
        .bind(&started_at)
        .bind(&started_at)
        .bind(&id)
        .bind(fetch_limit)
        .fetch_all(state.db())
        .await?
    } else {
        sqlx::query_as::<_, MemberTurn>(
            "SELECT * FROM member_turns WHERE project_id = ? AND member_id = ? \
             ORDER BY started_at DESC, id DESC LIMIT ?",
        )
        .bind(&project_id)
        .bind(&member_id)
        .bind(fetch_limit)
        .fetch_all(state.db())
        .await?
    };
    let has_more = turns.len() > limit as usize;
    turns.truncate(limit as usize);
    let mut payload: Vec<Value> = Vec::with_capacity(turns.len());
    for turn in turns {
        let latest: Option<(String, String, String)> = sqlx::query_as(
            "SELECT kind, summary, ts FROM member_turn_events WHERE turn_id = ? ORDER BY seq DESC LIMIT 1",
        )
        .bind(&turn.id)
        .fetch_optional(state.db())
        .await?;
        let mut value = serde_json::to_value(&turn).unwrap_or_else(|_| json!({}));
        if let Some(obj) = value.as_object_mut() {
            if let Some((kind, summary, ts)) = latest {
                obj.insert("latest_event_kind".to_string(), json!(kind));
                obj.insert("latest_event_summary".to_string(), json!(summary));
                obj.insert("latest_event_ts".to_string(), json!(ts));
            }
        }
        payload.push(value);
    }
    ok(json!({ "turns": payload, "has_more": has_more }))
}

/// 单轮事件列表：默认返回最新一页（按 seq 倒序取再正序返回）；
/// 用 `before_seq` 加载更早事件，用 `after_seq` 续接更新的增量。
pub async fn list_turn_events(
    State(state): State<AppState>,
    Path((project_id, member_id, turn_id)): Path<(String, String, String)>,
    Query(query): Query<TurnEventsQuery>,
) -> ApiResult {
    ensure_member(&state, &project_id, &member_id).await?;
    ensure_turn(&state, &project_id, &member_id, &turn_id).await?;
    let limit = query.limit.unwrap_or(300).clamp(1, 500);
    let fetch_limit = limit + 1;
    let mut rows: Vec<MemberTurnEvent>;
    let has_more: bool;
    if let Some(after) = query.after_seq.filter(|v| *v >= 0) {
        rows = sqlx::query_as::<_, MemberTurnEvent>(
            "SELECT * FROM member_turn_events WHERE turn_id = ? AND seq > ? ORDER BY seq ASC LIMIT ?",
        )
        .bind(&turn_id)
        .bind(after)
        .bind(fetch_limit)
        .fetch_all(state.db())
        .await?;
        has_more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
    } else {
        let before_seq = query.before_seq.filter(|v| *v >= 0);
        if let Some(before) = before_seq {
            rows = sqlx::query_as::<_, MemberTurnEvent>(
                "SELECT * FROM member_turn_events WHERE turn_id = ? AND seq < ? ORDER BY seq DESC LIMIT ?",
            )
            .bind(&turn_id)
            .bind(before)
            .bind(fetch_limit)
            .fetch_all(state.db())
            .await?;
        } else {
            rows = sqlx::query_as::<_, MemberTurnEvent>(
                "SELECT * FROM member_turn_events WHERE turn_id = ? ORDER BY seq DESC LIMIT ?",
            )
            .bind(&turn_id)
            .bind(fetch_limit)
            .fetch_all(state.db())
            .await?;
        }
        has_more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
        rows.reverse();
    }
    ok(json!({ "events": rows, "has_more": has_more }))
}
