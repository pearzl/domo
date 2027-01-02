use std::convert::Infallible;
use std::time::Duration;

use axum::extract::{Path as AxPath, Request, State};
use axum::http::{header::AUTHORIZATION, HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use futures::stream::Stream;
use serde_json::{json, Value};

use crate::collab;
use crate::models::{Artifact, Member, Project};
use crate::state::AppState;

mod agents;
mod fs;
mod member;
mod memories;
mod project_items;
mod project_views;
mod projects;
mod quotas;
mod schedules;
mod teams;
mod traces;
mod usage;

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

impl ApiError {
    pub fn bad(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
        }
    }
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            message: message.into(),
        }
    }
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            message: message.into(),
        }
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        Self::bad(format!("{error:#}"))
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        Self::bad(format!("数据库错误: {error}"))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

pub type ApiResult = Result<Json<Value>, ApiError>;

pub fn ok(value: Value) -> ApiResult {
    Ok(Json(value))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/session", get(session_token))
        .route("/api/events", get(sse_events))
        // Agents
        .route("/api/agents", get(agents::list_agents).post(agents::create_agent))
        .route("/api/agents/discover", get(agents::discover_agents))
        .route("/api/agents/discover/import", post(agents::import_discovered))
        .route(
            "/api/agents/{id}",
            axum::routing::patch(agents::update_agent).delete(agents::delete_agent),
        )
        .route("/api/agents/{id}/probe", post(agents::probe_agent))
        // Teams
        .route("/api/teams", get(teams::list_teams).post(teams::create_team))
        .route(
            "/api/teams/{id}",
            get(teams::get_team)
                .patch(teams::update_team)
                .delete(teams::delete_team),
        )
        .route("/api/teams/{id}/duplicate", post(teams::duplicate_team))
        .route("/api/teams/{id}/revisions", get(teams::list_revisions))
        .route("/api/teams/{id}/rollback", post(teams::rollback_team))
        .route("/api/teams/suggest", post(teams::suggest_team))
        // Usage statistics / quotas / prices
        .route("/api/usage/summary", get(usage::usage_summary))
        .route("/api/usage/records", get(usage::usage_records))
        .route("/api/usage/options", get(usage::usage_options))
        .route("/api/usage/prices", get(usage::list_prices).post(usage::create_price))
        .route("/api/usage/prices/reset", post(usage::reset_prices))
        .route(
            "/api/usage/prices/{id}",
            patch(usage::update_price).delete(usage::delete_price),
        )
        .route("/api/quotas", get(quotas::list_quotas).post(quotas::create_quota))
        .route("/api/quotas/cycle-preview", get(quotas::cycle_preview))
        .route("/api/quotas/audit", get(quotas::quota_audit))
        .route(
            "/api/quotas/{id}",
            patch(quotas::update_quota).delete(quotas::delete_quota),
        )
        // Global memories / preferences
        .route("/api/memories", get(memories::list_memories).post(memories::create_memory))
        .route(
            "/api/memories/{id}",
            axum::routing::patch(memories::update_memory).delete(memories::delete_memory),
        )
        // Global Domo assistant
        .route(
            "/api/domo/messages",
            get(crate::domo::list_messages).delete(crate::domo::clear_messages),
        )
        .route("/api/domo/chat", post(crate::domo::chat))
        .route(
            "/api/domo/config",
            get(crate::domo_config::get_config)
                .put(crate::domo_config::put_config)
                .delete(crate::domo_config::delete_config),
        )
        // Local filesystem (directory picker)
        .route("/api/fs/list", get(fs::list_dir))
        .route("/api/fs/mkdir", post(fs::mkdir))
        // Projects
        .route("/api/projects", get(projects::list_projects).post(projects::create_project))
        .route(
            "/api/projects/{id}",
            get(projects::get_project).patch(projects::update_project),
        )
        .route("/api/projects/{id}/bundle", get(projects::get_bundle))
        .route(
            "/api/projects/{id}/messages",
            get(project_views::list_messages_page).post(project_items::send_message),
        )
        .route("/api/projects/{id}/work-items", get(project_views::list_work_items))
        .route("/api/projects/{id}/events", get(project_views::list_events_page))
        .route(
            "/api/projects/{id}/members/{mid}/turns",
            get(traces::list_turns),
        )
        .route(
            "/api/projects/{id}/members/{mid}/turns/{tid}/events",
            get(traces::list_turn_events),
        )
        .route("/api/projects/{id}/pause", post(projects::pause_project))
        .route("/api/projects/{id}/resume", post(projects::resume_project))
        .route("/api/projects/{id}/archive", post(projects::archive_project))
        .route("/api/projects/{id}/acceptance/accept", post(projects::accept_project))
        .route("/api/projects/{id}/acceptance/reject", post(projects::reject_project))
        .route("/api/projects/{id}/update-team", post(projects::update_project_team))
        .route(
            "/api/projects/{id}/requirements",
            post(crate::requirement_handoff::submit_requirement),
        )
        .route(
            "/api/projects/{id}/conversations/{cid}/messages",
            post(project_items::post_to_conversation),
        )
        .route("/api/projects/{id}/threads", post(project_items::create_project_thread))
        .route("/api/projects/{id}/members/{mid}/pause", post(project_items::pause_member))
        .route("/api/projects/{id}/members/{mid}/resume", post(project_items::resume_member))
        .route("/api/projects/{id}/members/{mid}/stop", post(project_items::stop_member))
        .route(
            "/api/projects/{id}/members/{mid}/quota-retry",
            post(project_items::retry_quota_member),
        )
        .route("/api/projects/{id}/work-items", post(project_items::upsert_work_item))
        .route("/api/projects/{id}/artifacts", post(project_items::create_artifact))
        .route(
            "/api/projects/{id}/artifacts/{aid}/content",
            get(project_items::artifact_content),
        )
        .route(
            "/api/projects/{id}/artifacts/{aid}/raw",
            get(crate::artifact_raw::artifact_raw),
        )
        .route(
            "/api/projects/{id}/artifacts/{aid}/open",
            post(crate::artifact_open::open_artifact),
        )
        .route(
            "/api/projects/{id}/workspace/file",
            get(crate::workspace_file::workspace_file),
        )
        .route(
            "/api/projects/{id}/workspace/open",
            post(crate::artifact_open::open_project_workspace),
        )
        .route(
            "/api/projects/{id}/decisions/{did}/resolve",
            post(project_items::resolve_project_decision),
        )
        .route(
            "/api/projects/{id}/memories",
            get(project_views::list_project_memories).post(project_items::create_project_memory),
        )
        .route(
            "/api/projects/{id}/memories/{mid}",
            patch(project_items::update_project_memory),
        )
        // Scheduled triggers
        .route(
            "/api/projects/{id}/schedules",
            get(schedules::list_schedules).post(schedules::create_schedule),
        )
        .route(
            "/api/projects/{id}/schedules/{sid}",
            patch(schedules::update_schedule).delete(schedules::delete_schedule),
        )
        .route(
            "/api/projects/{id}/schedules/{sid}/run",
            post(schedules::run_schedule_now),
        )
        // Internal member API (Bearer member token)
        .route("/api/member/state", get(member::member_state))
        .route("/api/member/project", get(member::member_project))
        .route("/api/member/message", post(member::member_message))
        .route("/api/member/thread", post(member::member_thread))
        .route("/api/member/reply", post(member::member_reply))
        .route("/api/member/dm", post(member::member_dm))
        .route("/api/member/artifact", post(member::member_artifact))
        .route("/api/member/work-item", post(member::member_work_item))
        .route("/api/member/schedule-wake", post(member::member_schedule_wake))
        .route("/api/member/decision", post(member::member_decision))
        .route("/api/member/approval", post(member::member_approval))
        .route("/api/member/report", post(member::member_report))
        .route("/api/member/memory", post(member::member_memory))
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn session_token(State(state): State<AppState>) -> Json<Value> {
    Json(json!({ "token": state.inner.local_token }))
}

/// 是否为允许的本机页面来源（localhost / 127.0.0.1 / ::1，任意端口）。
pub fn is_local_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    let rest = match trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
    {
        Some(r) => r,
        None => return false,
    };
    let host = if rest.starts_with('[') {
        match rest.find(']') {
            Some(end) => &rest[..=end],
            None => return false,
        }
    } else {
        rest.split(&['/', ':'][..]).next().unwrap_or("")
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// 保护本机 API：
/// - 带 Origin 的请求必须来自本机页面来源；
/// - 公共写接口（POST/PATCH/PUT/DELETE，成员内部 API 除外）必须携带启动时随机生成的 X-Domo-Token；
/// - /api/member/* 继续由成员 Bearer 令牌鉴权，不要求 X-Domo-Token。
pub async fn local_api_guard(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    if !path.starts_with("/api/") {
        return next.run(req).await;
    }
    if let Some(origin) = req.headers().get("origin") {
        let origin_str = origin.to_str().unwrap_or("");
        if !is_local_origin(origin_str) {
            return json_error(StatusCode::FORBIDDEN, "拒绝非本机来源的 API 请求");
        }
    }
    let method = req.method();
    let safe = matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    let is_member_api = path.starts_with("/api/member/");
    if !safe && !is_member_api {
        let provided = req
            .headers()
            .get("x-domo-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if provided.is_empty() || provided != state.inner.local_token {
            return json_error(StatusCode::UNAUTHORIZED, "缺少或无效的本地会话令牌，请刷新页面后重试");
        }
    }
    next.run(req).await
}

fn sse_seq(text: &str) -> Option<u64> {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|value| value.get("seq").and_then(Value::as_u64))
}

fn resync_payload(seq: u64) -> String {
    json!({
        "seq": seq,
        "kind": "resync",
        "project_id": null,
        "data": {},
        "at": crate::models::now(),
    })
    .to_string()
}

struct SseCursor {
    state: AppState,
    rx: tokio::sync::broadcast::Receiver<String>,
    pending: std::collections::VecDeque<(u64, String)>,
    last_seq: u64,
}

async fn sse_events(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let last_id = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok());
    let rx = state.inner.events_tx.subscribe();
    let mut pending = std::collections::VecDeque::new();
    let mut last_seq = 0u64;
    if let Some(after) = last_id {
        let (events, gap) = state.replay_events_after(after);
        if gap {
            let current = state.current_event_seq();
            pending.push_back((current, resync_payload(current)));
            last_seq = current;
        } else {
            pending.extend(events);
            last_seq = after;
        }
    }
    let stream = futures::stream::unfold(
        SseCursor {
            state,
            rx,
            pending,
            last_seq,
        },
        |mut cursor| async move {
            loop {
                if let Some((seq, text)) = cursor.pending.pop_front() {
                    if seq <= cursor.last_seq && !text.contains("\"resync\"") {
                        continue;
                    }
                    cursor.last_seq = cursor.last_seq.max(seq);
                    let ev = Event::default().id(seq.to_string()).data(text);
                    return Some((Ok(ev), cursor));
                }
                match cursor.rx.recv().await {
                    Ok(msg) => {
                        if let Some(seq) = sse_seq(&msg) {
                            if seq <= cursor.last_seq {
                                continue;
                            }
                            cursor.last_seq = seq;
                            let ev = Event::default().id(seq.to_string()).data(msg);
                            return Some((Ok(ev), cursor));
                        }
                        let ev = Event::default().data(msg);
                        return Some((Ok(ev), cursor));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let current = cursor.state.current_event_seq();
                        cursor.last_seq = current;
                        let ev = Event::default()
                            .id(current.to_string())
                            .data(resync_payload(current));
                        return Some((Ok(ev), cursor));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        },
    );
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

pub fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(AUTHORIZATION)?.to_str().ok()?.trim();
    if raw.len() > 7 && raw[..7].eq_ignore_ascii_case("bearer ") {
        Some(raw[7..].trim().to_string())
    } else {
        None
    }
}

pub async fn auth_member(state: &AppState, headers: &HeaderMap) -> Result<Member, ApiError> {
    let token = bearer_token(headers).ok_or_else(|| ApiError::unauthorized("缺少成员令牌"))?;
    collab::find_member_by_token(state, &token)
        .await
        .map_err(|_| ApiError::unauthorized("无效的成员令牌"))
}

pub fn cancel_member_token(state: &AppState, member_id: &str) {
    if let Some(token) = state.inner.cancels.lock().get(member_id) {
        token.cancel();
    }
}

pub fn cancel_project_tokens(state: &AppState, project_id: &str) {
    let ids: Vec<String> = state
        .inner
        .running_members
        .lock()
        .iter()
        .filter(|(_, pid)| pid.as_str() == project_id)
        .map(|(mid, _)| mid.clone())
        .collect();
    let cancels = state.inner.cancels.lock();
    for mid in ids {
        if let Some(token) = cancels.get(&mid) {
            token.cancel();
        }
    }
}

pub fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max).collect();
        out.push('…');
        out
    }
}

pub async fn decorate_project(state: &AppState, project: &Project) -> Value {
    let open_decisions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM decisions WHERE project_id = ? AND status = 'open'",
    )
    .bind(&project.id)
    .fetch_one(state.db())
    .await
    .unwrap_or(0);
    let pending_inbox: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM inbox WHERE project_id = ? AND status = 'pending'",
    )
    .bind(&project.id)
    .fetch_one(state.db())
    .await
    .unwrap_or(0);
    let member_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM project_members WHERE project_id = ?")
            .bind(&project.id)
            .fetch_one(state.db())
            .await
            .unwrap_or(0);
    let assistant_name: String = sqlx::query_scalar(
        "SELECT name FROM project_members WHERE project_id = ? AND kind = 'assistant' LIMIT 1",
    )
    .bind(&project.id)
    .fetch_optional(state.db())
    .await
    .ok()
    .flatten()
    .unwrap_or_else(|| "助理".to_string());
    let display_status = if project.status == "archived" {
        "archived"
    } else if project.status == "paused" {
        "paused"
    } else if project.accepted_at.is_some() {
        "accepted"
    } else if open_decisions > 0 {
        "waiting_user"
    } else if project.delivery_submitted {
        "delivered"
    } else {
        "active"
    };
    let mut value = serde_json::to_value(project).unwrap_or_else(|_| json!({}));
    if let Some(obj) = value.as_object_mut() {
        obj.insert("display_status".into(), json!(display_status));
        obj.insert("open_decisions".into(), json!(open_decisions));
        obj.insert("pending_inbox".into(), json!(pending_inbox));
        obj.insert("member_count".into(), json!(member_count));
        obj.insert("assistant_name".into(), json!(assistant_name));
    }
    value
}

pub fn infer_artifact_kind(kind: Option<&str>, path: Option<&str>) -> String {
    if let Some(k) = kind {
        if !k.trim().is_empty() {
            return k.to_string();
        }
    }
    let ext = path
        .and_then(|p| std::path::Path::new(p).extension())
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "html" | "htm" => "html",
        "md" | "txt" | "doc" | "docx" | "pdf" => "doc",
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "json" | "toml" | "yaml" | "yml"
        | "css" | "sh" => "code",
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "bmp" | "avif" => "image",
        _ => "file",
    }
    .to_string()
}

/// 产物文件缺失/被移动时统一使用的中文提示（与 artifact-preview-spec §3 对齐）。
pub const ARTIFACT_MISSING_MESSAGE: &str = "产物文件不存在（可能已移动或删除）";

/// 读取产物文本内容的结构化结果：保留旧的可读文本，同时给出大文件/真实字节数元信息。
pub struct ArtifactBody {
    pub content: String,
    pub too_large: bool,
    pub size_bytes: Option<u64>,
}

/// 读取产物内容；当产物关联了工作区路径但文件不存在/不可读时返回 404 中文错误，
/// 不再用 `[暂无内容]` 占位掩盖缺失文件。
pub async fn read_artifact_body_checked(
    _state: &AppState,
    artifact: &Artifact,
    project: &Project,
) -> Result<ArtifactBody, ApiError> {
    if let Some(path) = artifact
        .path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        let clean = collab::sanitize_relative_path(path)
            .map_err(|_| ApiError::bad("非法的产物路径"))?;
        let full = std::path::PathBuf::from(&project.workspace_path).join(clean);
        let meta = match std::fs::metadata(&full) {
            Ok(meta) => meta,
            Err(_) => return Err(ApiError::not_found(ARTIFACT_MISSING_MESSAGE)),
        };
        if meta.is_dir() {
            return Err(ApiError::bad("产物路径不是可读取的文件"));
        }
        let size = meta.len();
        // 大文件直接返回元信息，避免把大体积 PDF/视频/文档整份读入内存。
        if size > 400_000 {
            return Ok(ArtifactBody {
                content: format!(
                    "[文件较大（{} 字节），请在本地工作区打开：{}]",
                    size,
                    full.display()
                ),
                too_large: true,
                size_bytes: Some(size),
            });
        }
        match std::fs::read(&full) {
            Ok(bytes) => {
                let content = match String::from_utf8(bytes) {
                    Ok(text) => text,
                    Err(_) => "[二进制文件，请在本地工作区打开查看]".to_string(),
                };
                return Ok(ArtifactBody {
                    content,
                    too_large: false,
                    size_bytes: Some(size),
                });
            }
            Err(_) => return Err(ApiError::not_found(ARTIFACT_MISSING_MESSAGE)),
        }
    }
    Ok(ArtifactBody {
        content: artifact
            .content
            .clone()
            .unwrap_or_else(|| "[暂无内容]".to_string()),
        too_large: false,
        size_bytes: None,
    })
}

/// 兼容旧调用方（成员详情等）的字符串读取；缺失文件返回统一中文提示。
pub async fn read_artifact_body(state: &AppState, artifact: &Artifact, project: &Project) -> String {
    match read_artifact_body_checked(state, artifact, project).await {
        Ok(body) => body.content,
        Err(err) => err.message,
    }
}

#[allow(dead_code)]
pub async fn _remove_project_implementation_placeholder(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> ApiResult {
    let project = collab::get_project(&state, &id).await?;
    ok(decorate_project(&state, &project).await)
}
