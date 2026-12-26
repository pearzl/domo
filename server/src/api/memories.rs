use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use super::{ok, ApiError, ApiResult};
use crate::collab;
use crate::models::{new_id, now, Memory};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct MemoryQuery {
    pub scope: Option<String>,
    pub project_id: Option<String>,
    pub team_id: Option<String>,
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
    let memories: Vec<Memory> = match query.scope.as_deref() {
        Some("user") => {
            sqlx::query_as::<_, Memory>(
                "SELECT * FROM memories WHERE scope = 'user' ORDER BY updated_at DESC",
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
    let memory = match scope.as_str() {
        "user" => {
            collab::add_memory(&state, None, "user", &category, &content, &source, "我").await?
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
            let id = new_id("mem");
            let ts = now();
            sqlx::query(
                "INSERT INTO memories (id, team_id, scope, category, content, source, updated_by, created_at, updated_at) VALUES (?, ?, 'team', ?, ?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(&team_id)
            .bind(&category)
            .bind(&content)
            .bind(&source)
            .bind("我")
            .bind(&ts)
            .bind(&ts)
            .execute(state.db())
            .await?;
            collab::emit_event(
                &state,
                None,
                None,
                "memory.updated",
                &format!("更新团队记忆「{}」", category),
                json!({ "memory_id": id, "scope": "team", "team_id": team_id }),
            )
            .await;
            fetch_memory(&state, &id).await?
        }
        "project" => {
            let pid = input
                .project_id
                .as_deref()
                .ok_or_else(|| ApiError::bad("项目记忆需要指定项目"))?;
            collab::add_memory(&state, Some(pid), "project", &category, &content, &source, "我")
                .await?
        }
        _ => return Err(ApiError::bad("未知的记忆范围")),
    };
    state.broadcast(memory.project_id.as_deref(), "memory", json!({ "memory_id": memory.id }));
    ok(json!({ "memory": memory }))
}

#[derive(Debug, Deserialize)]
pub struct MemoryPatch {
    pub category: Option<String>,
    pub content: Option<String>,
}

pub async fn update_memory(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<MemoryPatch>,
) -> ApiResult {
    let existing = fetch_memory(&state, &id).await?;
    let category = match input.category {
        Some(c) if !c.trim().is_empty() => c.trim().to_string(),
        Some(_) => return Err(ApiError::bad("分类不能为空")),
        None => existing.category.clone(),
    };
    let content = match input.content {
        Some(c) if !c.trim().is_empty() => c.trim().to_string(),
        Some(_) => return Err(ApiError::bad("内容不能为空")),
        None => existing.content.clone(),
    };
    let ts = now();
    sqlx::query("UPDATE memories SET category = ?, content = ?, updated_at = ?, updated_by = '我' WHERE id = ?")
        .bind(&category)
        .bind(&content)
        .bind(&ts)
        .bind(&id)
        .execute(state.db())
        .await?;
    let memory = fetch_memory(&state, &id).await?;
    let pid = memory.project_id.clone();
    state.broadcast(pid.as_deref(), "memory", json!({ "memory_id": id }));
    ok(json!({ "memory": memory }))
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
