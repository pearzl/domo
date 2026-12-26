use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use super::{ok, ApiError, ApiResult};
use crate::collab;
use crate::models::Memory;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct MemoryQuery {
    pub scope: Option<String>,
    pub project_id: Option<String>,
    pub team_id: Option<String>,
    pub status: Option<String>,
    pub include_archived: Option<bool>,
}

async fn fetch_memory(state: &AppState, id: &str) -> Result<Memory, ApiError> {
    sqlx::query_as::<_, Memory>("SELECT * FROM memories WHERE id = ?")
        .bind(id)
        .fetch_one(state.db())
        .await
        .map_err(|_| ApiError::not_found("记忆条目不存在"))
}

pub async fn list_memories(
    State(state): State<AppState>,
    Query(query): Query<MemoryQuery>,
) -> ApiResult {
    let mut memories: Vec<Memory> = match query.scope.as_deref() {
        Some("user") => {
            sqlx::query_as::<_, Memory>(
                "SELECT * FROM memories WHERE scope = 'user' ORDER BY updated_at DESC",
            )
            .fetch_all(state.db())
            .await?
        }
        Some("domo") => {
            sqlx::query_as::<_, Memory>(
                "SELECT * FROM memories WHERE scope = 'domo' ORDER BY updated_at DESC",
            )
            .fetch_all(state.db())
            .await?
        }
        Some("team") => {
            if let Some(team_id) = &query.team_id {
                sqlx::query_as::<_, Memory>(
                    "SELECT * FROM memories WHERE scope = 'team' AND team_id = ? ORDER BY updated_at DESC",
                )
                .bind(team_id)
                .fetch_all(state.db())
                .await?
            } else {
                sqlx::query_as::<_, Memory>(
                    "SELECT * FROM memories WHERE scope = 'team' ORDER BY updated_at DESC",
                )
                .fetch_all(state.db())
                .await?
            }
        }
        Some("project") => {
            if let Some(project_id) = &query.project_id {
                sqlx::query_as::<_, Memory>(
                    "SELECT * FROM memories WHERE scope = 'project' AND project_id = ? ORDER BY updated_at DESC",
                )
                .bind(project_id)
                .fetch_all(state.db())
                .await?
            } else {
                sqlx::query_as::<_, Memory>(
                    "SELECT * FROM memories WHERE scope = 'project' ORDER BY updated_at DESC",
                )
                .fetch_all(state.db())
                .await?
            }
        }
        _ => {
            if let Some(project_id) = &query.project_id {
                sqlx::query_as::<_, Memory>(
                    "SELECT * FROM memories WHERE scope = 'project' AND project_id = ? ORDER BY updated_at DESC",
                )
                .bind(project_id)
                .fetch_all(state.db())
                .await?
            } else {
                sqlx::query_as::<_, Memory>(
                    "SELECT * FROM memories WHERE scope IN ('user', 'team') ORDER BY CASE scope WHEN 'user' THEN 0 ELSE 1 END, updated_at DESC",
                )
                .fetch_all(state.db())
                .await?
            }
        }
    };
    let status_filter = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(status) = status_filter {
        memories.retain(|m| m.status == status);
    } else if query.include_archived == Some(false) {
        memories.retain(|m| m.status == "active");
    }
    ok(json!({ "memories": memories }))
}

#[derive(Debug, Deserialize)]
pub struct MemoryCreate {
    pub scope: Option<String>,
    pub category: Option<String>,
    pub content: Option<String>,
    pub source: Option<String>,
    pub project_id: Option<String>,
    pub team_id: Option<String>,
}

pub async fn create_memory(
    State(state): State<AppState>,
    Json(input): Json<MemoryCreate>,
) -> ApiResult {
    let content = input.content.unwrap_or_default().trim().to_string();
    if content.is_empty() {
        return Err(ApiError::bad("记忆内容不能为空"));
    }
    let scope = input.scope.unwrap_or_else(|| "user".to_string());
    let category = input
        .category
        .filter(|c| !c.trim().is_empty())
        .unwrap_or_else(|| "事实".to_string());
    let source = input
        .source
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "手动添加".to_string());
    let (memory, hints) = match scope.as_str() {
        "user" => {
            collab::add_memory_with_hints(&state, None, "user", &category, &content, &source, "我")
                .await?
        }
        "domo" => {
            collab::add_memory_with_hints(&state, None, "domo", &category, &content, &source, "我")
                .await?
        }
        "team" => {
            let team_id = if let Some(tid) = input.team_id.filter(|t| !t.trim().is_empty()) {
                Some(tid)
            } else if let Some(pid) = input.project_id.as_deref() {
                Some(collab::get_project(&state, pid).await?.team_id)
            } else {
                None
            };
            let Some(team_id) = team_id else {
                return Err(ApiError::bad("团队记忆需要指定团队"));
            };
            collab::add_team_memory_with_hints(&state, &team_id, &category, &content, &source, "我")
                .await?
        }
        "project" => {
            let pid = input
                .project_id
                .as_deref()
                .ok_or_else(|| ApiError::bad("项目记忆需要指定项目"))?;
            collab::add_memory_with_hints(
                &state,
                Some(pid),
                "project",
                &category,
                &content,
                &source,
                "我",
            )
            .await?
        }
        _ => return Err(ApiError::bad("未知的记忆范围")),
    };
    state.broadcast(memory.project_id.as_deref(), "memory", json!({ "memory_id": memory.id }));
    ok(json!({ "memory": memory, "hints": hints }))
}

#[derive(Debug, Deserialize)]
pub struct MemoryPatch {
    pub category: Option<String>,
    pub content: Option<String>,
    pub source: Option<String>,
    pub status: Option<String>,
    pub superseded_by: Option<String>,
    pub archived_at: Option<String>,
    pub pinned: Option<bool>,
}

pub async fn update_memory(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<MemoryPatch>,
) -> ApiResult {
    let existing = fetch_memory(&state, &id).await?;
    let patch = collab::MemoryPatch {
        category: input.category,
        content: input.content,
        source: input.source,
        status: input.status,
        superseded_by: input.superseded_by,
        archived_at: input.archived_at,
        pinned: input.pinned,
    };
    let (memory, hints) = collab::update_memory(&state, &existing.id, patch, "我").await?;
    ok(json!({ "memory": memory, "hints": hints }))
}

pub async fn delete_memory(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let existing = fetch_memory(&state, &id).await?;
    sqlx::query("DELETE FROM memories WHERE id = ?")
        .bind(&id)
        .execute(state.db())
        .await?;
    let pid = existing.project_id.clone();
    state.broadcast(pid.as_deref(), "memory", json!({ "memory_id": id, "deleted": true }));
    ok(json!({ "ok": true }))
}
