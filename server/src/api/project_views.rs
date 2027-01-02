//! 项目工作台分节只读接口：骨架接口不再携带全量消息/工作项/记忆/活动/定时任务，
//! 各 Tab 按需分页加载，避免整包重拉。

use axum::extract::{Path, Query, State};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{ok, ApiError, ApiResult};
use crate::collab;
use crate::models::{Event, Memory, Message, WorkItem};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct MessagesQuery {
    pub conversation_id: Option<String>,
    pub before: Option<String>,
    pub limit: Option<i64>,
}

/// 分页返回某会话（或整个项目）的消息，按时间正序返回，默认每页 50 条、最大 200 条。
/// 使用 `before=<消息 id>` 作为游标加载更早的消息。
pub async fn list_messages_page(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<MessagesQuery>,
) -> ApiResult {
    let _project = collab::get_project(&state, &id).await?;
    let conversation_id = query
        .conversation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(cid) = conversation_id {
        let conv = collab::get_conversation(&state, cid)
            .await
            .map_err(|_| ApiError::not_found("会话不存在"))?;
        if conv.project_id != id {
            return Err(ApiError::not_found("会话不属于该项目"));
        }
    }
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let before = query
        .before
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let before_row: Option<(i64, String)> = if let Some(before_id) = before.as_deref() {
        let row = match conversation_id {
            Some(cid) => {
                sqlx::query_as::<_, (i64, String)>(
                    "SELECT rowid, created_at FROM messages WHERE id = ? AND project_id = ? AND conversation_id = ?",
                )
                .bind(before_id)
                .bind(&id)
                .bind(cid)
                .fetch_optional(state.db())
                .await?
            }
            None => {
                sqlx::query_as::<_, (i64, String)>(
                    "SELECT rowid, created_at FROM messages WHERE id = ? AND project_id = ?",
                )
                .bind(before_id)
                .bind(&id)
                .fetch_optional(state.db())
                .await?
            }
        };
        Some(row.ok_or_else(|| ApiError::bad("before 消息不存在或不属于当前会话"))?)
    } else {
        None
    };
    let fetch_limit = limit + 1;
    let mut rows: Vec<Message> = match (conversation_id, before_row) {
        (Some(cid), Some((rowid, created_at))) => {
            sqlx::query_as::<_, Message>(
                "SELECT * FROM messages WHERE project_id = ? AND conversation_id = ? \
                 AND (created_at < ? OR (created_at = ? AND rowid < ?)) \
                 ORDER BY created_at DESC, rowid DESC LIMIT ?",
            )
            .bind(&id)
            .bind(cid)
            .bind(&created_at)
            .bind(&created_at)
            .bind(rowid)
            .bind(fetch_limit)
            .fetch_all(state.db())
            .await?
        }
        (Some(cid), None) => {
            sqlx::query_as::<_, Message>(
                "SELECT * FROM messages WHERE project_id = ? AND conversation_id = ? \
                 ORDER BY created_at DESC, rowid DESC LIMIT ?",
            )
            .bind(&id)
            .bind(cid)
            .bind(fetch_limit)
            .fetch_all(state.db())
            .await?
        }
        (None, Some((rowid, created_at))) => {
            sqlx::query_as::<_, Message>(
                "SELECT * FROM messages WHERE project_id = ? \
                 AND (created_at < ? OR (created_at = ? AND rowid < ?)) \
                 ORDER BY created_at DESC, rowid DESC LIMIT ?",
            )
            .bind(&id)
            .bind(&created_at)
            .bind(&created_at)
            .bind(rowid)
            .bind(fetch_limit)
            .fetch_all(state.db())
            .await?
        }
        (None, None) => {
            sqlx::query_as::<_, Message>(
                "SELECT * FROM messages WHERE project_id = ? \
                 ORDER BY created_at DESC, rowid DESC LIMIT ?",
            )
            .bind(&id)
            .bind(fetch_limit)
            .fetch_all(state.db())
            .await?
        }
    };
    let has_more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    rows.reverse();
    let mut queued_messages = Vec::new();
    if let Some(cid) = conversation_id {
        if let Ok(conv) = collab::get_conversation(&state, cid).await {
            if conv.kind == "assistant" {
                if let Ok(assistant) = collab::assistant_member(&state, &id).await {
                    let queued_rows: Vec<(String, String)> = sqlx::query_as(
                        "SELECT payload, created_at FROM inbox \
                         WHERE project_id = ? AND member_id = ? AND conversation_id = ? \
                           AND trigger_type = 'user_message' AND source_message_id IS NULL \
                           AND status IN ('pending', 'processing') \
                         ORDER BY created_at ASC, rowid ASC",
                    )
                    .bind(&id)
                    .bind(&assistant.id)
                    .bind(cid)
                    .fetch_all(state.db())
                    .await?;
                    for (payload_raw, created_at) in queued_rows {
                        let payload: Value =
                            serde_json::from_str(&payload_raw).unwrap_or_else(|_| json!({}));
                        let Some(content) = payload.get("content").and_then(Value::as_str) else {
                            continue;
                        };
                        let message_id = payload
                            .get("message_id")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if message_id.is_empty() {
                            continue;
                        }
                        queued_messages.push(json!({
                            "id": message_id,
                            "project_id": id,
                            "conversation_id": cid,
                            "sender_type": "user",
                            "sender_member_id": null,
                            "sender_name": payload.get("sender_name").and_then(Value::as_str).unwrap_or("我"),
                            "kind": "chat",
                            "title": null,
                            "content": content,
                            "refs": {},
                            "mentions": [],
                            "created_at": created_at,
                        }));
                    }
                }
            }
        }
    }
    ok(json!({ "messages": rows, "has_more": has_more, "queued_messages": queued_messages }))
}

pub async fn list_work_items(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult {
    let _project = collab::get_project(&state, &id).await?;
    let work_items = sqlx::query_as::<_, WorkItem>(
        "SELECT * FROM work_items WHERE project_id = ? ORDER BY CASE status WHEN 'in_progress' THEN 0 WHEN 'blocked' THEN 1 WHEN 'todo' THEN 2 WHEN 'done' THEN 3 ELSE 4 END, created_at ASC",
    )
    .bind(&id)
    .fetch_all(state.db())
    .await?;
    ok(json!({ "work_items": work_items }))
}

pub async fn list_project_memories(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult {
    let project = collab::get_project(&state, &id).await?;
    let memories = sqlx::query_as::<_, Memory>(
        "SELECT * FROM memories WHERE (scope = 'project' AND project_id = ?) OR (scope = 'team' AND team_id = ?) OR scope = 'user' ORDER BY CASE scope WHEN 'project' THEN 0 WHEN 'team' THEN 1 ELSE 2 END, updated_at DESC",
    )
    .bind(&id)
    .bind(&project.team_id)
    .fetch_all(state.db())
    .await?;
    ok(json!({ "memories": memories }))
}

#[derive(Debug, Deserialize)]
pub struct EventsQuery {
    pub before_id: Option<i64>,
    pub limit: Option<i64>,
}

/// 活动记录按 id 倒序分页（最新在前），默认 200 条、最大 500 条。
pub async fn list_events_page(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<EventsQuery>,
) -> ApiResult {
    let _project = collab::get_project(&state, &id).await?;
    let limit = query.limit.unwrap_or(200).clamp(1, 500);
    let fetch_limit = limit + 1;
    let mut rows: Vec<Event> = if let Some(before_id) = query.before_id {
        sqlx::query_as::<_, Event>(
            "SELECT * FROM events WHERE project_id = ? AND id < ? ORDER BY id DESC LIMIT ?",
        )
        .bind(&id)
        .bind(before_id)
        .bind(fetch_limit)
        .fetch_all(state.db())
        .await?
    } else {
        sqlx::query_as::<_, Event>(
            "SELECT * FROM events WHERE project_id = ? ORDER BY id DESC LIMIT ?",
        )
        .bind(&id)
        .bind(fetch_limit)
        .fetch_all(state.db())
        .await?
    };
    let has_more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let payload: Vec<Value> = rows
        .into_iter()
        .map(|event| serde_json::to_value(event).unwrap_or_else(|_| json!({})))
        .collect();
    ok(json!({ "events": payload, "has_more": has_more }))
}
