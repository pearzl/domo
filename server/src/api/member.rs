use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{auth_member, ok, read_artifact_body, ApiError, ApiResult};
use crate::collab::{self, NewMessage, ShareArtifactInput};
use crate::models::{new_id, Artifact, Decision, Schedule, WorkItem};
use crate::schedule;
use crate::state::AppState;
use chrono::{Duration, Utc};

#[derive(Debug, Deserialize)]
pub struct StateQuery {
    pub conversation_id: Option<String>,
    pub limit: Option<i64>,
    pub include_archived: Option<bool>,
    pub work_item_id: Option<String>,
    pub artifact_id: Option<String>,
    pub decision_id: Option<String>,
}

fn non_empty(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

pub async fn member_state(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<StateQuery>,
) -> ApiResult {
    let me = auth_member(&state, &headers).await?;
    let mut snapshot = collab::build_state_snapshot(
        &state,
        &me.project_id,
        Some(&me.id),
        query.conversation_id.as_deref(),
        query.limit,
        query.include_archived.unwrap_or(false),
    )
    .await?;
    if let Some(wid) = non_empty(&query.work_item_id) {
        let item = sqlx::query_as::<_, WorkItem>(
            "SELECT * FROM work_items WHERE id = ? AND project_id = ?",
        )
        .bind(wid)
        .bind(&me.project_id)
        .fetch_optional(state.db())
        .await?;
        if let Some(obj) = snapshot.as_object_mut() {
            obj.insert(
                "work_item_detail".to_string(),
                item.map(|v| json!(v))
                    .unwrap_or_else(|| json!({"error": "工作项不存在或不属于当前项目"})),
            );
        }
    }
    if let Some(aid) = non_empty(&query.artifact_id) {
        let artifact = sqlx::query_as::<_, Artifact>(
            "SELECT * FROM artifacts WHERE id = ? AND project_id = ?",
        )
        .bind(aid)
        .bind(&me.project_id)
        .fetch_optional(state.db())
        .await?;
        let detail = if let Some(a) = artifact {
            let project = collab::get_project(&state, &me.project_id).await?;
            let content = read_artifact_body(&state, &a, &project).await;
            json!({
                "id": a.id,
                "title": a.title,
                "kind": a.kind,
                "path": a.path,
                "description": a.description,
                "content": content,
                "url": a.url,
                "version": a.version,
                "created_at": a.created_at,
                "updated_at": a.updated_at
            })
        } else {
            json!({"error": "产物不存在或不属于当前项目"})
        };
        if let Some(obj) = snapshot.as_object_mut() {
            obj.insert("artifact_detail".to_string(), detail);
        }
    }
    if let Some(did) = non_empty(&query.decision_id) {
        let decision = sqlx::query_as::<_, Decision>(
            "SELECT * FROM decisions WHERE id = ? AND project_id = ?",
        )
        .bind(did)
        .bind(&me.project_id)
        .fetch_optional(state.db())
        .await?;
        if let Some(obj) = snapshot.as_object_mut() {
            obj.insert(
                "decision_detail".to_string(),
                decision.map(|v| json!(v))
                    .unwrap_or_else(|| json!({"error": "决策不存在或不属于当前项目"})),
            );
        }
    }
    ok(snapshot)
}

pub async fn member_project(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let me = auth_member(&state, &headers).await?;
    let project = collab::get_project(&state, &me.project_id).await?;
    let members = collab::list_members(&state, &me.project_id).await?;
    let member_views = collab::member_views_with_work(&state, &me.project_id, &members).await?;
    let conversations: Vec<crate::models::Conversation> = sqlx::query_as(
        "SELECT * FROM conversations WHERE project_id = ? ORDER BY updated_at DESC",
    )
    .bind(&me.project_id)
    .fetch_all(state.db())
    .await?;
    ok(json!({ "project": project, "members": member_views, "conversations": conversations }))
}

#[derive(Debug, Deserialize)]
pub struct SendInput {
    pub to: Option<String>,
    pub content: Option<String>,
    pub title: Option<String>,
    pub mentions: Option<Vec<String>>,
}

pub async fn member_message(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<SendInput>,
) -> ApiResult {
    let me = auth_member(&state, &headers).await?;
    let content = input.content.unwrap_or_default().trim().to_string();
    if content.is_empty() {
        return Err(ApiError::bad("消息内容不能为空"));
    }
    let target = collab::resolve_member_target(&state, &me, input.to.as_deref()).await?;
    // 小助通过工具发到助理对话（用户可见会话）的消息与自动交付同走 H2 长度硬闸门+详情。
    let (content, refs) = if me.kind == "assistant" && target.kind == "assistant" {
        let project = collab::get_project(&state, &me.project_id).await?;
        let (gated, refs) = collab::gate_reply(
            &state,
            &project,
            &me,
            &content,
            collab::assistant_reply_limit(),
            "assistant.reply_trimmed",
        )
        .await;
        (gated, Some(refs))
    } else {
        (content, None)
    };
    let message = collab::post_message(
        &state,
        NewMessage {
            project_id: me.project_id.clone(),
            conversation_id: target.id.clone(),
            sender_type: "member".to_string(),
            sender_member_id: Some(me.id.clone()),
            sender_name: Some(me.name.clone()),
            kind: "chat".to_string(),
            title: input.title.filter(|t| !t.trim().is_empty()),
            content,
            mentions: input.mentions,
            refs,
            allow_triggers: true,
        },
    )
    .await?;
    state.notify_scheduler();
    ok(json!({ "message": message, "conversation_id": target.id, "conversation": target }))
}

#[derive(Debug, Deserialize)]
pub struct ThreadInput {
    pub topic: Option<String>,
    pub content: Option<String>,
    pub mentions: Option<Vec<String>>,
}

pub async fn member_thread(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<ThreadInput>,
) -> ApiResult {
    let me = auth_member(&state, &headers).await?;
    let topic = input.topic.unwrap_or_default().trim().to_string();
    if topic.is_empty() {
        return Err(ApiError::bad("话题标题不能为空"));
    }
    let conv = collab::create_thread(&state, &me.project_id, &topic, Some(&me.id)).await?;
    let content = input.content.unwrap_or_default().trim().to_string();
    let message = if content.is_empty() {
        None
    } else {
        let msg = collab::post_message(
            &state,
            NewMessage {
                project_id: me.project_id.clone(),
                conversation_id: conv.id.clone(),
                sender_type: "member".to_string(),
                sender_member_id: Some(me.id.clone()),
                sender_name: Some(me.name.clone()),
                kind: "chat".to_string(),
                title: None,
                content,
                mentions: input.mentions,
                refs: None,
                allow_triggers: true,
            },
        )
        .await?;
        Some(msg)
    };
    state.notify_scheduler();
    ok(json!({ "conversation": conv, "message": message }))
}

#[derive(Debug, Deserialize)]
pub struct ReplyInput {
    pub conversation_id: Option<String>,
    pub content: Option<String>,
    pub title: Option<String>,
    pub mentions: Option<Vec<String>>,
}

pub async fn member_reply(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<ReplyInput>,
) -> ApiResult {
    let me = auth_member(&state, &headers).await?;
    let content = input.content.unwrap_or_default().trim().to_string();
    if content.is_empty() {
        return Err(ApiError::bad("回复内容不能为空"));
    }
    let cid = input
        .conversation_id
        .filter(|c| !c.trim().is_empty())
        .ok_or_else(|| ApiError::bad("缺少 conversation_id"))?;
    let conv = collab::get_conversation(&state, &cid)
        .await
        .map_err(|_| ApiError::not_found("会话不存在"))?;
    if conv.project_id != me.project_id {
        return Err(ApiError::bad("会话不属于本项目"));
    }
    // 小助通过工具回复助理对话（用户可见会话）同样走 H2 长度硬闸门+详情。
    let (content, refs) = if me.kind == "assistant" && conv.kind == "assistant" {
        let project = collab::get_project(&state, &me.project_id).await?;
        let (gated, refs) = collab::gate_reply(
            &state,
            &project,
            &me,
            &content,
            collab::assistant_reply_limit(),
            "assistant.reply_trimmed",
        )
        .await;
        (gated, Some(refs))
    } else {
        (content, None)
    };
    let message = collab::post_message(
        &state,
        NewMessage {
            project_id: me.project_id.clone(),
            conversation_id: conv.id.clone(),
            sender_type: "member".to_string(),
            sender_member_id: Some(me.id.clone()),
            sender_name: Some(me.name.clone()),
            kind: "chat".to_string(),
            title: input.title.filter(|t| !t.trim().is_empty()),
            content,
            mentions: input.mentions,
            refs,
            allow_triggers: true,
        },
    )
    .await?;
    state.notify_scheduler();
    ok(json!({ "message": message, "conversation_id": conv.id }))
}

#[derive(Debug, Deserialize)]
pub struct DmInput {
    pub to: Option<String>,
    pub content: Option<String>,
}

pub async fn member_dm(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<DmInput>,
) -> ApiResult {
    let me = auth_member(&state, &headers).await?;
    let content = input.content.unwrap_or_default().trim().to_string();
    if content.is_empty() {
        return Err(ApiError::bad("私聊内容不能为空"));
    }
    let to = input.to.unwrap_or_default();
    let members = collab::list_members(&state, &me.project_id).await?;
    let other = collab::resolve_owner_name(&members, &to)
        .cloned()
        .ok_or_else(|| ApiError::bad(format!("找不到成员：{to}")))?;
    if other.id == me.id {
        return Err(ApiError::bad("不能给自己发私聊"));
    }
    let conv = collab::find_or_create_dm(&state, &me.project_id, &me.id, &other.id).await?;
    let message = collab::post_message(
        &state,
        NewMessage {
            project_id: me.project_id.clone(),
            conversation_id: conv.id.clone(),
            sender_type: "member".to_string(),
            sender_member_id: Some(me.id.clone()),
            sender_name: Some(me.name.clone()),
            kind: "chat".to_string(),
            title: None,
            content,
            mentions: None,
            refs: None,
            allow_triggers: true,
        },
    )
    .await?;
    state.notify_scheduler();
    ok(json!({ "conversation": conv, "message": message }))
}

#[derive(Debug, Deserialize)]
pub struct ArtifactInput {
    pub title: Option<String>,
    pub kind: Option<String>,
    pub path: Option<String>,
    pub description: Option<String>,
    pub content: Option<String>,
    pub url: Option<String>,
    pub target: Option<String>,
}

pub async fn member_artifact(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<ArtifactInput>,
) -> ApiResult {
    let me = auth_member(&state, &headers).await?;
    let title = input.title.unwrap_or_default().trim().to_string();
    if title.is_empty() {
        return Err(ApiError::bad("产物标题不能为空"));
    }
    let artifact = collab::share_artifact(
        &state,
        &me.id,
        ShareArtifactInput {
            title,
            kind: input.kind,
            path: input.path,
            description: input.description,
            content: input.content,
            url: input.url,
            target: input.target,
            silent: false,
        },
    )
    .await?;
    state.notify_scheduler();
    ok(json!({ "artifact": artifact }))
}

pub async fn member_work_item(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult {
    let me = auth_member(&state, &headers).await?;
    if !body.is_object() {
        return Err(ApiError::bad("请求体必须是 JSON 对象"));
    }
    let item = collab::work_item_upsert(&state, Some(&me.id), None, None, &body).await?;
    state.notify_scheduler();
    ok(json!({ "work_item": item }))
}

#[derive(Debug, Deserialize)]
pub struct ScheduleWakeInput {
    pub minutes: Option<i64>,
    pub note: Option<String>,
    pub to: Option<String>,
}

pub async fn member_schedule_wake(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<ScheduleWakeInput>,
) -> ApiResult {
    let me = auth_member(&state, &headers).await?;
    let project = collab::get_project(&state, &me.project_id).await?;
    if project.status == "archived" {
        return Err(ApiError::bad("项目已归档，无法设定提醒"));
    }
    let minutes = input.minutes.unwrap_or(0);
    if !(1..=43200).contains(&minutes) {
        return Err(ApiError::bad(
            "minutes 需为 1 到 43200 之间的整数（多少分钟后唤醒）",
        ));
    }
    let note = input.note.unwrap_or_default().trim().to_string();
    if note.is_empty() {
        return Err(ApiError::bad("提醒说明不能为空"));
    }
    if note.chars().count() > 8000 {
        return Err(ApiError::bad("提醒说明不能超过 8000 字"));
    }
    let members = collab::list_members(&state, &me.project_id).await?;
    let to = input.to.unwrap_or_default().trim().to_string();
    let target = if to.is_empty() {
        me.clone()
    } else {
        let needle = to.trim_start_matches('@').to_lowercase();
        let resolved = if matches!(needle.as_str(), "assistant" | "助理" | "小助") {
            members.iter().find(|m| m.kind == "assistant").cloned()
        } else {
            collab::resolve_owner_name(&members, &to).cloned()
        };
        resolved.ok_or_else(|| ApiError::bad(format!("找不到成员：{to}")))?
    };
    if target.status == "stopped" {
        return Err(ApiError::bad("目标成员已停止，无法设定提醒"));
    }
    let now_utc = Utc::now();
    let ts = schedule::format_ts(now_utc);
    let due = now_utc + Duration::minutes(minutes);
    let next_run_at = schedule::format_ts(due);
    let short: String = note.chars().take(32).collect();
    let name = if note.chars().count() > 32 {
        format!("提醒：{short}…")
    } else {
        format!("提醒：{short}")
    };
    let sid = new_id("sch");
    sqlx::query(
        "INSERT INTO schedules (id, project_id, member_id, name, prompt, schedule_type, interval_minutes, daily_time, enabled, next_run_at, last_run_at, created_at, updated_at) VALUES (?, ?, ?, ?, ?, 'once', 60, '09:00', 1, ?, NULL, ?, ?)",
    )
    .bind(&sid)
    .bind(&me.project_id)
    .bind(&target.id)
    .bind(&name)
    .bind(&note)
    .bind(&next_run_at)
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await?;
    collab::emit_event(
        &state,
        Some(&me.project_id),
        Some(&me.id),
        "schedule.created",
        &format!(
            "{} 设定了延迟唤醒「{}」：{} 分钟后提醒{}",
            me.name, name, minutes, target.name
        ),
        json!({
            "schedule_id": sid,
            "schedule_name": name,
            "member_id": target.id,
            "member_name": target.name,
            "schedule_type": "once",
            "next_run_at": next_run_at,
            "enabled": true,
            "created_by": me.name,
        }),
    )
    .await;
    state.broadcast(
        Some(&me.project_id),
        "schedule",
        json!({ "schedule_id": sid, "changed": "created" }),
    );
    state.notify_scheduler();
    let schedule: Schedule = sqlx::query_as::<_, Schedule>("SELECT * FROM schedules WHERE id = ?")
        .bind(&sid)
        .fetch_one(state.db())
        .await?;
    ok(json!({
        "schedule": schedule,
        "summary": format!("已设定：{} 分钟后（{}）唤醒{}：{}", minutes, next_run_at, target.name, note)
    }))
}

#[derive(Debug, Deserialize)]
pub struct DecisionInput {
    pub kind: Option<String>,
    pub title: Option<String>,
    pub background: Option<String>,
    pub options: Option<Value>,
    pub recommendation: Option<String>,
}

async fn create_decision(
    state: &AppState,
    headers: &HeaderMap,
    input: DecisionInput,
    forced_kind: Option<&str>,
) -> ApiResult {
    let me = auth_member(state, headers).await?;
    let title = input.title.unwrap_or_default().trim().to_string();
    if title.is_empty() {
        return Err(ApiError::bad("决策标题不能为空"));
    }
    let kind = forced_kind
        .map(|s| s.to_string())
        .unwrap_or_else(|| match input.kind.as_deref() {
            Some("approval") => "approval".to_string(),
            _ => "decision".to_string(),
        });
    let decision = collab::request_decision(
        state,
        &me.id,
        &kind,
        &title,
        &input.background.unwrap_or_default(),
        input.options.unwrap_or_else(|| json!([])),
        &input.recommendation.unwrap_or_default(),
    )
    .await?;
    state.notify_scheduler();
    ok(json!({ "decision": decision }))
}

pub async fn member_decision(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<DecisionInput>,
) -> ApiResult {
    create_decision(&state, &headers, input, None).await
}

pub async fn member_approval(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<DecisionInput>,
) -> ApiResult {
    create_decision(&state, &headers, input, Some("approval")).await
}

#[derive(Debug, Deserialize)]
pub struct ReportInput {
    pub kind: Option<String>,
    pub title: Option<String>,
    pub content: Option<String>,
    pub artifact_ids: Option<Vec<String>>,
}

pub async fn member_report(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<ReportInput>,
) -> ApiResult {
    let me = auth_member(&state, &headers).await?;
    let content = input.content.unwrap_or_default().trim().to_string();
    if content.is_empty() {
        return Err(ApiError::bad("报告内容不能为空"));
    }
    let kind = match input.kind.as_deref() {
        Some("delivery") => "delivery".to_string(),
        Some("progress") => "progress".to_string(),
        _ => "report".to_string(),
    };
    let title = input
        .title
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| {
            let first = content.lines().next().unwrap_or("进展报告").trim();
            super::truncate_chars(first, 36)
        });
    let artifact_ids = input.artifact_ids.unwrap_or_default();
    let message = collab::post_report(
        &state,
        &me.id,
        &kind,
        &title,
        &content,
        artifact_ids.clone(),
    )
    .await?;
    if me.kind != "assistant" && (kind == "delivery" || kind == "report") {
        if let Ok(assistant) = collab::assistant_member(&state, &me.project_id).await {
            if assistant.status != "paused" && assistant.status != "stopped" && assistant.id != me.id {
                let _ = collab::enqueue_inbox(
                    &state,
                    &me.project_id,
                    &assistant.id,
                    "report_posted",
                    None,
                    None,
                    json!({
                        "member_id": me.id,
                        "member_name": me.name,
                        "report_kind": kind,
                        "title": title,
                        "content": super::truncate_chars(&content, 1800),
                        "artifact_ids": artifact_ids
                    }),
                    0,
                )
                .await;
            }
        }
    }
    state.notify_scheduler();
    ok(json!({ "message": message, "report_kind": kind, "delivery_submitted": kind == "delivery" }))
}

#[derive(Debug, Deserialize)]
pub struct MemoryInput {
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

pub async fn member_memory(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<MemoryInput>,
) -> ApiResult {
    let me = auth_member(&state, &headers).await?;
    // 按 id 更新/归档/替代
    if let Some(id) = input.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let existing = collab::get_memory(&state, id)
            .await
            .map_err(|_| ApiError::not_found("记忆条目不存在"))?;
        if existing.scope == "project" {
            if existing.project_id.as_deref() != Some(me.project_id.as_str()) {
                return Err(ApiError::forbidden("无权修改其他项目的记忆"));
            }
        } else if me.kind != "assistant" {
            return Err(ApiError::forbidden(
                "角色成员只能修改本项目记忆；团队/用户记忆需由助理或用户确认后处理",
            ));
        }
        if let Some(scope) = input.scope.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if scope != existing.scope {
                return Err(ApiError::bad("不支持在更新记忆时修改作用域"));
            }
        }
        let patch = collab::MemoryPatch {
            category: input.category,
            content: input.content,
            source: input.source,
            status: input.status,
            superseded_by: input.superseded_by,
            archived_at: input.archived_at,
            pinned: input.pinned,
        };
        let (memory, hints) = collab::update_memory(&state, &existing.id, patch, &me.name).await?;
        return ok(json!({ "memory": memory, "hints": hints }));
    }
    let scope = match input.scope.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some("project") | None => "project",
        Some("team") => "team",
        Some("user") => "user",
        Some(other) => return Err(ApiError::bad(format!("未知的记忆范围：{other}"))),
    };
    if scope != "project" && me.kind != "assistant" {
        return Err(ApiError::forbidden(
            "成员令牌仅允许写入 project 记忆；team/user 记忆需由助理或用户确认后写入",
        ));
    }
    let content = input.content.unwrap_or_default().trim().to_string();
    if content.is_empty() {
        return Err(ApiError::bad("记忆内容不能为空"));
    }
    let category = input
        .category
        .filter(|c| !c.trim().is_empty())
        .unwrap_or_else(|| "事实".to_string());
    let source = input
        .source
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "协作记录".to_string());
    let (memory, hints) = collab::add_memory_with_hints(
        &state,
        Some(&me.project_id),
        scope,
        &category,
        &content,
        &source,
        &me.name,
    )
    .await?;
    ok(json!({ "memory": memory, "hints": hints }))
}
