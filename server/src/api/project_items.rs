use std::path::PathBuf;

use axum::extract::{Path, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    cancel_member_token, infer_artifact_kind, ok, read_artifact_body_checked, truncate_chars,
    ApiError,
    ApiResult,
};
use crate::collab::{self, NewMessage};
use crate::models::{new_id, now, Artifact, Conversation, Decision, Member};
use crate::state::AppState;

async fn member_in_project(state: &AppState, project_id: &str, mid: &str) -> Result<Member, ApiError> {
    let member = collab::get_member(state, mid)
        .await
        .map_err(|_| ApiError::not_found("成员不存在"))?;
    if member.project_id != project_id {
        return Err(ApiError::not_found("成员不属于该项目"));
    }
    Ok(member)
}

#[derive(Debug, Deserialize)]
pub struct MessageInput {
    pub content: Option<String>,
    pub mentions: Option<Vec<String>>,
}

pub async fn send_message(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<MessageInput>,
) -> ApiResult {
    let content = input.content.unwrap_or_default().trim().to_string();
    if content.is_empty() {
        return Err(ApiError::bad("消息内容不能为空"));
    }
    let message = collab::user_send_message(&state, &id, &content).await?;
    state.notify_scheduler();
    ok(json!({ "message": message }))
}

pub async fn post_to_conversation(
    State(state): State<AppState>,
    Path((id, cid)): Path<(String, String)>,
    Json(input): Json<MessageInput>,
) -> ApiResult {
    let content = input.content.unwrap_or_default().trim().to_string();
    if content.is_empty() {
        return Err(ApiError::bad("消息内容不能为空"));
    }
    let conv = collab::get_conversation(&state, &cid)
        .await
        .map_err(|_| ApiError::not_found("会话不存在"))?;
    if conv.project_id != id {
        return Err(ApiError::not_found("会话不属于该项目"));
    }
    let message =
        collab::user_post_to_conversation(&state, &id, &cid, &content, input.mentions).await?;
    state.notify_scheduler();
    ok(json!({ "message": message }))
}

#[derive(Debug, Deserialize)]
pub struct ThreadInput {
    pub topic: Option<String>,
    pub content: Option<String>,
    pub mentions: Option<Vec<String>>,
}

pub async fn create_project_thread(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ThreadInput>,
) -> ApiResult {
    let _project = collab::get_project(&state, &id).await?;
    let topic = input.topic.unwrap_or_default().trim().to_string();
    if topic.is_empty() {
        return Err(ApiError::bad("话题标题不能为空"));
    }
    let conv = collab::create_thread(&state, &id, &topic, None).await?;
    let content = input.content.unwrap_or_default().trim().to_string();
    let message = if content.is_empty() {
        None
    } else {
        let msg = collab::user_post_to_conversation(&state, &id, &conv.id, &content, input.mentions).await?;
        state.notify_scheduler();
        Some(msg)
    };
    ok(json!({ "conversation": conv, "message": message }))
}

pub async fn pause_member(
    State(state): State<AppState>,
    Path((id, mid)): Path<(String, String)>,
) -> ApiResult {
    let _member = member_in_project(&state, &id, &mid).await?;
    let ts = now();
    sqlx::query("UPDATE project_members SET status = 'paused', current_work = '' WHERE id = ?")
        .bind(&mid)
        .execute(state.db())
        .await?;
    let _ = ts;
    cancel_member_token(&state, &mid);
    let member = collab::get_member(&state, &mid).await?;
    collab::emit_event(
        &state,
        Some(&id),
        Some(&mid),
        "member.paused",
        &format!("{} 已被暂停", member.name),
        json!({ "member_id": mid }),
    )
    .await;
    state.broadcast(Some(&id), "member", json!({ "member_id": mid, "status": "paused" }));
    state.broadcast(Some(&id), "project", json!({ "project_id": id }));
    state.notify_scheduler();
    ok(json!({ "member": collab::get_member(&state, &mid).await? }))
}

pub async fn resume_member(
    State(state): State<AppState>,
    Path((id, mid)): Path<(String, String)>,
) -> ApiResult {
    let project = collab::get_project(&state, &id).await?;
    if project.status == "archived" {
        return Err(ApiError::bad("项目已归档，无法恢复成员"));
    }
    let _member = member_in_project(&state, &id, &mid).await?;
    sqlx::query("UPDATE project_members SET status = 'idle', current_work = '' WHERE id = ? AND project_id = ?")
        .bind(&mid)
        .bind(&id)
        .execute(state.db())
        .await?;
    let member = collab::get_member(&state, &mid).await?;
    collab::emit_event(
        &state,
        Some(&id),
        Some(&mid),
        "member.resumed",
        &format!("{} 已恢复待命", member.name),
        json!({ "member_id": mid }),
    )
    .await;
    state.broadcast(Some(&id), "member", json!({ "member_id": mid, "status": "idle" }));
    state.notify_scheduler();
    ok(json!({ "member": collab::get_member(&state, &mid).await? }))
}

pub async fn stop_member(
    State(state): State<AppState>,
    Path((id, mid)): Path<(String, String)>,
) -> ApiResult {
    let _member = member_in_project(&state, &id, &mid).await?;
    sqlx::query("UPDATE project_members SET status = 'stopped', current_work = '' WHERE id = ?")
        .bind(&mid)
        .execute(state.db())
        .await?;
    cancel_member_token(&state, &mid);
    state.clear_quota_wait(&mid);
    state.clear_quota_resume_hint(&mid);
    state.clear_recovery_wait(&mid);
    state.clear_recovery_resume_hint(&mid);
    sqlx::query("UPDATE inbox SET status = 'cancelled' WHERE member_id = ? AND status = 'pending'")
        .bind(&mid)
        .execute(state.db())
        .await?;
    let member = collab::get_member(&state, &mid).await?;
    collab::emit_event(
        &state,
        Some(&id),
        Some(&mid),
        "member.stopped",
        &format!("{} 已被停止", member.name),
        json!({ "member_id": mid }),
    )
    .await;
    if let Ok(assistant) = collab::assistant_member(&state, &id).await {
        if assistant.id != mid && assistant.status != "stopped" && assistant.status != "paused" {
            let _ = collab::enqueue_inbox(
                &state,
                &id,
                &assistant.id,
                "member_stopped",
                None,
                None,
                json!({
                    "member_id": mid,
                    "member_name": member.name,
                    "member_title": member.title,
                    "role_key": member.role_key
                }),
                0,
            )
            .await;
        }
    }
    state.broadcast(Some(&id), "member", json!({ "member_id": mid, "status": "stopped" }));
    state.broadcast(Some(&id), "project", json!({ "project_id": id }));
    state.notify_scheduler();
    ok(json!({ "member": collab::get_member(&state, &mid).await? }))
}

/// 手动立即重试：清除该成员的额度等待状态（若存在），让排队中的事项立刻运行一轮。
pub async fn retry_quota_member(
    State(state): State<AppState>,
    Path((id, mid)): Path<(String, String)>,
) -> ApiResult {
    let project = collab::get_project(&state, &id).await?;
    if project.status == "archived" {
        return Err(ApiError::bad("项目已归档，无法重试"));
    }
    if project.status != "active" {
        return Err(ApiError::bad("项目当前已暂停，请先恢复项目后再重试"));
    }
    if project.delivery_submitted || project.accepted_at.is_some() {
        return Err(ApiError::bad("项目已提交交付，无法重试"));
    }
    let member = member_in_project(&state, &id, &mid).await?;
    if member.status == "paused" || member.status == "stopped" {
        return Err(ApiError::bad("成员当前已暂停或停止，无法立即重试"));
    }
    let Some(wait) = state.clear_quota_wait(&mid) else {
        return Err(ApiError::bad("该成员当前没有额度等待"));
    };
    state.clear_quota_resume_hint(&mid);
    let pending: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM inbox WHERE member_id = ? AND status = 'pending'")
            .bind(&mid)
            .fetch_one(state.db())
            .await
            .unwrap_or(0);
    if pending > 0 {
        state.set_quota_resume_hint(&mid, crate::state::QuotaResumeHint);
    }
    collab::emit_event(
        &state,
        Some(&id),
        Some(&mid),
        "member.quota_retry_requested",
        &format!("用户要求 {} 立即重试", member.name),
        json!({
            "member_id": mid,
            "member_name": member.name,
            "reset_at": wait.reset_at,
            "pending": pending,
        }),
    )
    .await;
    state.broadcast(
        Some(&id),
        "member",
        json!({ "member_id": mid, "status": member.status }),
    );
    state.broadcast(Some(&id), "project", json!({ "project_id": id }));
    state.notify_scheduler();
    ok(json!({ "retried": true, "member": collab::get_member(&state, &mid).await?, "pending": pending }))
}

pub async fn upsert_work_item(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    let _project = collab::get_project(&state, &id).await?;
    let item = collab::work_item_upsert(&state, None, Some("我"), Some(&id), &body).await?;
    ok(json!({ "work_item": item }))
}

#[derive(Debug, Deserialize)]
pub struct DecisionResolveInput {
    pub option_index: Option<i64>,
    pub response: Option<String>,
}

pub async fn resolve_project_decision(
    State(state): State<AppState>,
    Path((id, did)): Path<(String, String)>,
    Json(input): Json<DecisionResolveInput>,
) -> ApiResult {
    let _decision = sqlx::query_as::<_, Decision>(
        "SELECT * FROM decisions WHERE id = ? AND project_id = ?",
    )
    .bind(&did)
    .bind(&id)
    .fetch_optional(state.db())
    .await?
    .ok_or_else(|| ApiError::not_found("决策不存在"))?;
    let decision = collab::resolve_decision(&state, &did, input.option_index, input.response).await?;
    state.notify_scheduler();
    ok(json!({ "decision": decision }))
}

#[derive(Debug, Deserialize)]
pub struct ProjectMemoryInput {
    pub id: Option<String>,
    pub scope: Option<String>,
    pub category: Option<String>,
    pub content: Option<String>,
    pub source: Option<String>,
    pub status: Option<String>,
    pub superseded_by: Option<String>,
    pub archived_at: Option<String>,
    pub pinned: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ProjectMemoryPatch {
    pub category: Option<String>,
    pub content: Option<String>,
    pub source: Option<String>,
    pub status: Option<String>,
    pub superseded_by: Option<String>,
    pub archived_at: Option<String>,
    pub pinned: Option<bool>,
}

async fn apply_project_memory_update(
    state: &AppState,
    project_id: &str,
    mid: &str,
    patch: collab::MemoryPatch,
) -> ApiResult {
    let project = collab::get_project(state, project_id).await?;
    let existing = collab::get_memory(state, mid)
        .await
        .map_err(|_| ApiError::not_found("记忆条目不存在"))?;
    let allowed = match existing.scope.as_str() {
        "project" => existing.project_id.as_deref() == Some(project_id),
        "team" => existing.team_id.as_deref() == Some(project.team_id.as_str()),
        "user" => true,
        _ => false,
    };
    if !allowed {
        return Err(ApiError::not_found("记忆条目不存在"));
    }
    let (memory, hints) = collab::update_memory(state, &existing.id, patch, "我").await?;
    ok(json!({ "memory": memory, "hints": hints }))
}

pub async fn update_project_memory(
    State(state): State<AppState>,
    Path((id, mid)): Path<(String, String)>,
    Json(input): Json<ProjectMemoryPatch>,
) -> ApiResult {
    apply_project_memory_update(
        &state,
        &id,
        &mid,
        collab::MemoryPatch {
            category: input.category,
            content: input.content,
            source: input.source,
            status: input.status,
            superseded_by: input.superseded_by,
            archived_at: input.archived_at,
            pinned: input.pinned,
        },
    )
    .await
}

pub async fn create_project_memory(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ProjectMemoryInput>,
) -> ApiResult {
    if let Some(mid) = input.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let mid = mid.to_string();
        let patch = collab::MemoryPatch {
            category: input.category,
            content: input.content,
            source: input.source,
            status: input.status,
            superseded_by: input.superseded_by,
            archived_at: input.archived_at,
            pinned: input.pinned,
        };
        return apply_project_memory_update(&state, &id, &mid, patch).await;
    }
    let _project = collab::get_project(&state, &id).await?;
    let content = input.content.unwrap_or_default().trim().to_string();
    if content.is_empty() {
        return Err(ApiError::bad("记忆内容不能为空"));
    }
    let scope = input.scope.unwrap_or_else(|| "project".to_string());
    let scope = match scope.as_str() {
        "project" | "team" | "user" => scope,
        _ => return Err(ApiError::bad("未知的记忆范围")),
    };
    let category = input
        .category
        .filter(|c| !c.trim().is_empty())
        .unwrap_or_else(|| "事实".to_string());
    let source = input
        .source
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "用户手动添加".to_string());
    let (memory, hints) =
        collab::add_memory_with_hints(&state, Some(&id), &scope, &category, &content, &source, "我")
            .await?;
    state.broadcast(Some(&id), "memory", json!({ "memory_id": memory.id }));
    ok(json!({ "memory": memory, "hints": hints }))
}

#[derive(Debug, Deserialize)]
pub struct ArtifactInput {
    pub title: Option<String>,
    pub kind: Option<String>,
    pub path: Option<String>,
    pub description: Option<String>,
    pub content: Option<String>,
    pub url: Option<String>,
}

pub async fn create_artifact(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ArtifactInput>,
) -> ApiResult {
    let artifact = create_user_artifact(&state, &id, input).await?;
    ok(json!({ "artifact": artifact }))
}

async fn create_user_artifact(
    state: &AppState,
    project_id: &str,
    input: ArtifactInput,
) -> Result<Artifact, ApiError> {
    let project = collab::get_project(state, project_id).await?;
    let title = input.title.unwrap_or_default().trim().to_string();
    if title.is_empty() {
        return Err(ApiError::bad("产物标题不能为空"));
    }
    let path = input
        .path
        .and_then(|p| {
            let t = p.trim().replace('\\', "/");
            if t.is_empty() { None } else { Some(t) }
        });
    let mut preview: Option<String> = input.content.clone().map(|c| truncate_chars(&c, 8000));
    if let (Some(rel), Some(content)) = (path.as_deref(), input.content.as_deref()) {
        collab::write_workspace_file(&project, rel, content)?;
        collab::emit_event(
            state,
            Some(project_id),
            None,
            "file_change",
            &format!("写入文件 {}", rel),
            json!({ "path": rel }),
        )
        .await;
    } else if let Some(rel) = path.as_deref() {
        if let Ok(clean) = collab::sanitize_relative_path(rel) {
            let full = PathBuf::from(&project.workspace_path).join(clean);
            if let Ok(bytes) = std::fs::read(&full) {
                preview = Some(match String::from_utf8(bytes) {
                    Ok(text) => truncate_chars(&text, 8000),
                    Err(_) => "[二进制文件，请在本地工作区打开查看]".to_string(),
                });
            }
        }
    }
    let kind = infer_artifact_kind(input.kind.as_deref(), path.as_deref());
    let description = input.description.unwrap_or_default();
    let url = input.url.filter(|u| !u.trim().is_empty());
    let ts = now();
    let existing: Option<Artifact> = if let Some(rel) = &path {
        sqlx::query_as::<_, Artifact>(
            "SELECT * FROM artifacts WHERE project_id = ? AND path = ? LIMIT 1",
        )
        .bind(project_id)
        .bind(rel)
        .fetch_optional(state.db())
        .await?
    } else {
        None
    };
    let artifact_id = if let Some(ex) = existing {
        let version = ex.version + 1;
        sqlx::query(
            "UPDATE artifacts SET member_id = NULL, title = ?, kind = ?, description = ?, content = ?, url = ?, version = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&title)
        .bind(&kind)
        .bind(&description)
        .bind(&preview)
        .bind(&url)
        .bind(version)
        .bind(&ts)
        .bind(&ex.id)
        .execute(state.db())
        .await?;
        ex.id
    } else {
        let new_artifact_id = new_id("art");
        sqlx::query(
            "INSERT INTO artifacts (id, project_id, member_id, title, kind, path, description, content, url, version, created_at, updated_at) VALUES (?, ?, NULL, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
        )
        .bind(&new_artifact_id)
        .bind(project_id)
        .bind(&title)
        .bind(&kind)
        .bind(&path)
        .bind(&description)
        .bind(&preview)
        .bind(&url)
        .bind(&ts)
        .bind(&ts)
        .execute(state.db())
        .await?;
        new_artifact_id
    };
    let artifact = sqlx::query_as::<_, Artifact>("SELECT * FROM artifacts WHERE id = ?")
        .bind(&artifact_id)
        .fetch_one(state.db())
        .await?;
    collab::emit_event(
        state,
        Some(project_id),
        None,
        "artifact.shared",
        &format!("用户添加产物「{}」", artifact.title),
        json!({ "artifact_id": artifact.id, "path": artifact.path, "kind": artifact.kind }),
    )
    .await;
    state.broadcast(Some(project_id), "artifact", json!({ "artifact_id": artifact.id }));
    let assistant_conv = collab::ensure_conversation(state, project_id, "assistant").await?;
    let body_content = if description.trim().is_empty() {
        match &path {
            Some(p) => format!("产物：{}（{}）", artifact.title, p),
            None => format!("产物：{}", artifact.title),
        }
    } else {
        description.clone()
    };
    let _ = collab::post_message(
        state,
        NewMessage {
            project_id: project_id.to_string(),
            conversation_id: assistant_conv.id,
            sender_type: "user".to_string(),
            sender_member_id: None,
            sender_name: Some("我".to_string()),
            kind: "artifact".to_string(),
            title: Some(artifact.title.clone()),
            content: body_content,
            mentions: None,
            refs: Some(json!({
                "artifact_id": artifact.id,
                "path": artifact.path,
                "artifact_kind": artifact.kind
            })),
            allow_triggers: false,
        },
    )
    .await;
    Ok(artifact)
}

pub async fn artifact_content(
    State(state): State<AppState>,
    Path((id, aid)): Path<(String, String)>,
) -> ApiResult {
    let project = collab::get_project(&state, &id)
        .await
        .map_err(|_| ApiError::not_found("项目不存在"))?;
    let artifact = sqlx::query_as::<_, Artifact>(
        "SELECT * FROM artifacts WHERE id = ? AND project_id = ?",
    )
    .bind(&aid)
    .bind(&id)
    .fetch_optional(state.db())
    .await?
    .ok_or_else(|| ApiError::not_found("产物不存在"))?;
    let body = read_artifact_body_checked(&state, &artifact, &project).await?;
    ok(json!({
        "id": artifact.id,
        "title": artifact.title,
        "kind": artifact.kind,
        "path": artifact.path,
        "content": body.content,
        "size_bytes": body.size_bytes,
        "too_large": body.too_large,
        "version": artifact.version
    }))
}

#[allow(dead_code)]
async fn _unused_conversation(state: &AppState, id: &str) -> Result<Conversation, ApiError> {
    collab::get_conversation(state, id).await.map_err(ApiError::from)
}
