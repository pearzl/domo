use std::path::{Component, Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{Column, Row, SqlitePool};

use crate::models::*;
use crate::state::AppState;

pub async fn emit_event(
    state: &AppState,
    project_id: Option<&str>,
    member_id: Option<&str>,
    event_type: &str,
    summary: &str,
    data: Value,
) {
    let member_name: Option<String> = if let Some(mid) = member_id {
        sqlx::query_scalar::<_, String>("SELECT name FROM project_members WHERE id = ?")
            .bind(mid)
            .fetch_optional(state.db())
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let ts = now();
    let result = sqlx::query(
        "INSERT INTO events (project_id, member_id, member_name, event_type, summary, data, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(project_id)
    .bind(member_id)
    .bind(&member_name)
    .bind(event_type)
    .bind(summary)
    .bind(json_text(&data))
    .bind(&ts)
    .execute(state.db())
    .await;
    if let Ok(done) = result {
        state.broadcast(
            project_id,
            "event",
            json!({"event_id": done.last_insert_rowid(), "event_type": event_type}),
        );
    }
}

pub async fn get_project(state: &AppState, project_id: &str) -> Result<Project> {
    sqlx::query_as::<_, Project>("SELECT * FROM projects WHERE id = ?")
        .bind(project_id)
        .fetch_one(state.db())
        .await
        .context("项目不存在")
}

pub async fn get_member(state: &AppState, member_id: &str) -> Result<Member> {
    sqlx::query_as::<_, Member>("SELECT * FROM project_members WHERE id = ?")
        .bind(member_id)
        .fetch_one(state.db())
        .await
        .context("成员不存在")
}

pub async fn get_conversation(state: &AppState, conversation_id: &str) -> Result<Conversation> {
    sqlx::query_as::<_, Conversation>("SELECT * FROM conversations WHERE id = ?")
        .bind(conversation_id)
        .fetch_one(state.db())
        .await
        .context("会话不存在")
}

pub async fn list_members(state: &AppState, project_id: &str) -> Result<Vec<Member>> {
    Ok(
        sqlx::query_as::<_, Member>("SELECT * FROM project_members WHERE project_id = ? ORDER BY sort_order, created_at")
            .bind(project_id)
            .fetch_all(state.db())
            .await?,
    )
}

/// 推导工作项的等待/阻塞对象：优先使用显式 waiting_on，兼容旧数据按备注判断。
pub fn effective_waiting_on(w: &WorkItem) -> String {
    let explicit = w.waiting_on.trim().to_lowercase();
    if matches!(explicit.as_str(), "user" | "team" | "external") {
        return explicit;
    }
    let text = format!("{} {}", w.title, w.note);
    if text.contains("等待用户")
        || text.contains("待用户")
        || text.contains("等待你")
        || text.contains("用户拍板")
        || text.contains("用户确认")
        || text.contains("用户回复")
        || text.contains("请用户")
    {
        return "user".to_string();
    }
    if w.status == "blocked"
        && (text.contains("依赖") || text.contains("等待") || text.contains("内部"))
    {
        return "team".to_string();
    }
    String::new()
}

pub fn work_item_display_label(w: &WorkItem) -> &'static str {
    let waiting = effective_waiting_on(w);
    match (w.status.as_str(), waiting.as_str()) {
        ("blocked", "user") | ("in_progress", "user") => "等待你确认",
        ("blocked", "team") => "内部等待",
        ("blocked", "external") => "等待外部",
        ("blocked", _) => "阻塞",
        ("in_progress", _) => "进行中",
        ("done", _) => "已完成",
        ("cancelled", _) => "已取消",
        _ => "待办",
    }
}

/// 成员展示视图：把真实运行状态与名下任务合并，避免“有进行中任务但所有成员都待命”的误解。
/// - working：真实执行轮次中
/// - waiting_user：名下有等待用户确认/拍板的事项（需要用户介入）
/// - assigned：名下有进行中事项但当前未在执行轮次（排队/待下一轮调度）
/// - idle：真正待命
///
/// paused/stopped 保持原状态优先。
pub async fn member_views_with_work(
    state: &AppState,
    project_id: &str,
    members: &[Member],
) -> Result<Vec<Value>> {
    let active = sqlx::query_as::<_, WorkItem>(
        "SELECT * FROM work_items WHERE project_id = ? AND status IN ('in_progress', 'blocked') ORDER BY CASE status WHEN 'in_progress' THEN 0 ELSE 1 END, updated_at DESC",
    )
    .bind(project_id)
    .fetch_all(state.db())
    .await?;
    let project_status: String = sqlx::query_scalar("SELECT status FROM projects WHERE id = ?")
        .bind(project_id)
        .fetch_optional(state.db())
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "active".to_string());
    let project_active = project_status == "active";
    let mut out = Vec::new();
    for m in members {
        let tasks: Vec<&WorkItem> = active
            .iter()
            .filter(|w| w.owner_member_id.as_deref() == Some(m.id.as_str()))
            .collect();
        let mut v = serde_json::to_value(m).unwrap_or_else(|_| json!({}));
        let has_waiting_user = tasks.iter().any(|w| {
            !matches!(w.status.as_str(), "done" | "cancelled")
                && effective_waiting_on(w) == "user"
                && matches!(w.status.as_str(), "blocked" | "in_progress")
        });
        let has_executing = tasks
            .iter()
            .any(|w| w.status == "in_progress" && effective_waiting_on(w) != "user");
        let display_status = match m.status.as_str() {
            "paused" | "stopped" | "working" => m.status.clone(),
            _ if has_waiting_user => "waiting_user".to_string(),
            _ if project_active && has_executing => "assigned".to_string(),
            other => other.to_string(),
        };
        if !tasks.is_empty() && m.status != "working" {
            let titles: Vec<String> = tasks
                .iter()
                .take(3)
                .map(|w| format!("{}（{}）", w.title, work_item_display_label(w)))
                .collect();
            let more = if tasks.len() > 3 {
                format!(" 等 {} 项", tasks.len())
            } else {
                String::new()
            };
            let prefix = if project_active {
                ""
            } else {
                "项目暂停中 · 名下事项："
            };
            v["current_work"] = json!(format!("{}{}{}", prefix, titles.join("；"), more));
        }
        v["display_status"] = json!(display_status);
        v["active_tasks"] = json!(tasks
            .iter()
            .take(5)
            .map(|w| json!({
                "id": w.id,
                "title": w.title,
                "status": w.status,
                "waiting_on": effective_waiting_on(w)
            }))
            .collect::<Vec<_>>());
        out.push(v);
    }
    Ok(out)
}

pub async fn assistant_member(state: &AppState, project_id: &str) -> Result<Member> {
    sqlx::query_as::<_, Member>(
        "SELECT * FROM project_members WHERE project_id = ? AND kind = 'assistant' LIMIT 1",
    )
    .bind(project_id)
    .fetch_one(state.db())
    .await
    .context("项目缺少团队助理")
}

async fn conversation_by_kind(state: &AppState, project_id: &str, kind: &str) -> Result<Option<Conversation>> {
    Ok(sqlx::query_as::<_, Conversation>(
        "SELECT * FROM conversations WHERE project_id = ? AND kind = ? ORDER BY created_at LIMIT 1",
    )
    .bind(project_id)
    .bind(kind)
    .fetch_optional(state.db())
    .await?)
}

pub async fn ensure_conversation(state: &AppState, project_id: &str, kind: &str) -> Result<Conversation> {
    if let Some(conv) = conversation_by_kind(state, project_id, kind).await? {
        return Ok(conv);
    }
    let id = new_id("conv");
    let ts = now();
    let title = match kind {
        "assistant" => "与助理对话",
        "channel" => "团队频道",
        _ => "会话",
    };
    sqlx::query(
        "INSERT INTO conversations (id, project_id, kind, title, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(project_id)
    .bind(kind)
    .bind(title)
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await?;
    let conv = get_conversation(state, &id).await?;
    state.broadcast(Some(project_id), "conversation", json!({"conversation_id": id}));
    Ok(conv)
}

pub async fn find_or_create_dm(
    state: &AppState,
    project_id: &str,
    a_id: &str,
    b_id: &str,
) -> Result<Conversation> {
    let (a, b) = if a_id <= b_id { (a_id, b_id) } else { (b_id, a_id) };
    if let Some(conv) = sqlx::query_as::<_, Conversation>(
        "SELECT * FROM conversations WHERE project_id = ? AND kind = 'dm' AND member_a_id = ? AND member_b_id = ? LIMIT 1",
    )
    .bind(project_id)
    .bind(a)
    .bind(b)
    .fetch_optional(state.db())
    .await?
    {
        return Ok(conv);
    }
    let name_a = get_member(state, a).await.map(|m| m.name).unwrap_or_default();
    let name_b = get_member(state, b).await.map(|m| m.name).unwrap_or_default();
    let id = new_id("conv");
    let ts = now();
    sqlx::query(
        "INSERT INTO conversations (id, project_id, kind, title, member_a_id, member_b_id, created_at, updated_at) VALUES (?, ?, 'dm', ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(project_id)
    .bind(format!("{name_a} ↔ {name_b}"))
    .bind(a)
    .bind(b)
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await?;
    state.broadcast(Some(project_id), "conversation", json!({"conversation_id": id}));
    get_conversation(state, &id).await
}

pub async fn create_thread(
    state: &AppState,
    project_id: &str,
    topic: &str,
    created_by: Option<&str>,
) -> Result<Conversation> {
    let channel = ensure_conversation(state, project_id, "channel").await?;
    let id = new_id("conv");
    let ts = now();
    sqlx::query(
        "INSERT INTO conversations (id, project_id, kind, title, parent_id, created_by, created_at, updated_at) VALUES (?, ?, 'thread', ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(project_id)
    .bind(topic)
    .bind(&channel.id)
    .bind(created_by)
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await?;
    state.broadcast(Some(project_id), "conversation", json!({"conversation_id": id}));
    get_conversation(state, &id).await
}

#[allow(clippy::too_many_arguments)]
pub async fn enqueue_inbox(
    state: &AppState,
    project_id: &str,
    member_id: &str,
    trigger_type: &str,
    source_message_id: Option<&str>,
    conversation_id: Option<&str>,
    payload: Value,
    depth: i64,
) -> Result<bool> {
    let max_depth: i64 = std::env::var("DOMO_MAX_CHAIN_DEPTH")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10);
    if depth > max_depth {
        emit_event(
            state,
            Some(project_id),
            Some(member_id),
            "chain.stop",
            "自动协作已达本次任务轮次上限，已暂停自动继续（新消息仍可继续推进）",
            json!({"depth": depth, "max_depth": max_depth, "trigger": trigger_type}),
        )
        .await;
        return Ok(false);
    }
    let statuses: Option<(String, String)> = sqlx::query_as(
        "SELECT p.status, m.status FROM projects p JOIN project_members m ON m.project_id = p.id WHERE p.id = ? AND m.id = ?",
    )
    .bind(project_id)
    .bind(member_id)
    .fetch_optional(state.db())
    .await?;
    let Some((project_status, member_status)) = statuses else {
        return Ok(false);
    };
    // 暂停中的项目仍可把消息/触发保留在 pending inbox 中，待恢复（或调整预算自动恢复）后继续处理；归档项目不再入队。
    if (project_status != "active" && project_status != "paused")
        || member_status == "paused"
        || member_status == "stopped"
    {
        return Ok(false);
    }
    if let Some(source_id) = source_message_id {
        let dup: Option<String> = sqlx::query_scalar(
            "SELECT id FROM inbox WHERE member_id = ? AND source_message_id = ? AND status IN ('pending','processing') LIMIT 1",
        )
        .bind(member_id)
        .bind(source_id)
        .fetch_optional(state.db())
        .await?;
        if dup.is_some() {
            return Ok(false);
        }
    }
    let id = new_id("inb");
    let ts = now();
    sqlx::query(
        "INSERT INTO inbox (id, project_id, member_id, trigger_type, source_message_id, conversation_id, payload, status, depth, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, 'pending', ?, ?)",
    )
    .bind(&id)
    .bind(project_id)
    .bind(member_id)
    .bind(trigger_type)
    .bind(source_message_id)
    .bind(conversation_id)
    .bind(json_text(&payload))
    .bind(depth)
    .bind(&ts)
    .execute(state.db())
    .await?;
    state.broadcast(Some(project_id), "inbox", json!({"member_id": member_id}));
    state.notify_scheduler();
    Ok(true)
}

async fn touch_project(state: &AppState, project_id: &str) {
    let ts = now();
    let _ = sqlx::query("UPDATE projects SET last_activity_at = ?, updated_at = ? WHERE id = ?")
        .bind(&ts)
        .bind(&ts)
        .bind(project_id)
        .execute(state.db())
        .await;
}

#[derive(Debug, Clone)]
pub struct NewMessage {
    pub project_id: String,
    pub conversation_id: String,
    pub sender_type: String,
    pub sender_member_id: Option<String>,
    pub sender_name: Option<String>,
    pub kind: String,
    pub title: Option<String>,
    pub content: String,
    pub mentions: Option<Vec<String>>,
    pub refs: Option<Value>,
    pub allow_triggers: bool,
}

fn resolve_member_refs(members: &[Member], raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in raw {
        let needle = item.trim().trim_start_matches('@');
        if needle.is_empty() {
            continue;
        }
        if let Some(m) = members.iter().find(|m| m.id == needle) {
            if !out.contains(&m.id) {
                out.push(m.id.clone());
            }
            continue;
        }
        let lower = needle.to_lowercase();
        if let Some(m) = members.iter().find(|m| {
            m.name.to_lowercase() == lower
                || m.title.to_lowercase() == lower
                || m.role_key.to_lowercase() == lower
                || (m.kind == "assistant" && (lower == "助理" || lower == "小助" || lower == "assistant"))
        }) {
            if !out.contains(&m.id) {
                out.push(m.id.clone());
            }
        }
    }
    out
}

pub async fn post_message(state: &AppState, input: NewMessage) -> Result<Message> {
    let conv = get_conversation(state, &input.conversation_id).await?;
    if conv.project_id != input.project_id {
        return Err(anyhow!("会话不属于该项目"));
    }
    let members = list_members(state, &input.project_id).await?;
    let mut mention_ids: Vec<String> = Vec::new();
    if let Some(list) = &input.mentions {
        mention_ids.extend(resolve_member_refs(&members, list));
    }
    // Parse @name in content as well.
    for m in &members {
        let candidates = [m.name.clone(), m.title.clone()];
        for cand in candidates {
            if !cand.is_empty()
                && input.content.contains(&format!("@{cand}"))
                && !mention_ids.contains(&m.id)
            {
                mention_ids.push(m.id.clone());
            }
        }
    }
    if input.content.contains("@助理") || input.content.contains("@小助") {
        if let Some(a) = members.iter().find(|m| m.kind == "assistant") {
            if !mention_ids.contains(&a.id) {
                mention_ids.push(a.id.clone());
            }
        }
    }

    let sender_name = if let Some(name) = &input.sender_name {
        name.clone()
    } else if let Some(mid) = &input.sender_member_id {
        members
            .iter()
            .find(|m| &m.id == mid)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| "成员".to_string())
    } else if input.sender_type == "user" {
        "我".to_string()
    } else {
        "系统".to_string()
    };

    let id = new_id("msg");
    let ts = now();
    let refs = input.refs.unwrap_or_else(|| json!({}));
    let mentions_json = json!(&mention_ids);
    let kind = if input.kind.is_empty() { "chat".to_string() } else { input.kind.clone() };
    sqlx::query(
        "INSERT INTO messages (id, project_id, conversation_id, sender_type, sender_member_id, sender_name, kind, title, content, refs, mentions, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&input.project_id)
    .bind(&input.conversation_id)
    .bind(&input.sender_type)
    .bind(&input.sender_member_id)
    .bind(&sender_name)
    .bind(&kind)
    .bind(&input.title)
    .bind(&input.content)
    .bind(json_text(&refs))
    .bind(mentions_json.to_string())
    .bind(&ts)
    .execute(state.db())
    .await?;
    let _ = sqlx::query("UPDATE conversations SET updated_at = ? WHERE id = ?")
        .bind(&ts)
        .bind(&input.conversation_id)
        .execute(state.db())
        .await;
    touch_project(state, &input.project_id).await;
    state.broadcast(
        Some(&input.project_id),
        "message",
        json!({"message_id": id, "conversation_id": input.conversation_id}),
    );

    if input.allow_triggers {
        let sender_member = input.sender_member_id.as_ref();
        let child_depth = if input.sender_type == "member" {
            if let Some(mid) = sender_member {
                members
                    .iter()
                    .find(|m| &m.id == mid)
                    .map(|m| m.current_depth + 1)
                    .unwrap_or(1)
            } else {
                1
            }
        } else {
            0
        };
        let payload = json!({
            "message_id": id,
            "conversation_id": input.conversation_id,
            "conversation_kind": conv.kind,
            "conversation_title": conv.title,
            "sender_name": sender_name,
            "sender_type": input.sender_type,
            "content": input.content,
            "title": input.title,
            "refs": refs,
        });
        let mut targets: Vec<(String, &str)> = Vec::new();
        // Mentions always wake the mentioned member (except the sender).
        for mid in &mention_ids {
            if Some(mid) != sender_member && !(input.sender_type == "member" && Some(mid) == sender_member) {
                targets.push((mid.clone(), "mention"));
            }
        }
        match conv.kind.as_str() {
            "assistant" => {
                if input.sender_type == "user" {
                    let assistant = members.iter().find(|m| m.kind == "assistant");
                    if let Some(a) = assistant {
                        targets.push((a.id.clone(), "user_message"));
                    }
                }
            }
            "channel" => {
                if input.sender_type == "user" && targets.is_empty() {
                    if let Some(a) = members.iter().find(|m| m.kind == "assistant") {
                        targets.push((a.id.clone(), "channel_message"));
                    }
                }
            }
            "thread" => {
                if input.sender_type == "user" && targets.is_empty() {
                    if let Some(a) = members.iter().find(|m| m.kind == "assistant") {
                        targets.push((a.id.clone(), "thread_message"));
                    }
                }
                if input.sender_type == "member" {
                    // Direct reply wakes the previous member sender in this thread.
                    let prev: Option<Option<String>> = sqlx::query_scalar(
                        "SELECT sender_member_id FROM messages WHERE conversation_id = ? AND id != ? AND sender_type = 'member' AND sender_member_id IS NOT NULL ORDER BY created_at DESC LIMIT 1",
                    )
                    .bind(&input.conversation_id)
                    .bind(&id)
                    .fetch_optional(state.db())
                    .await?;
                    if let Some(Some(prev_member)) = prev {
                        if Some(&prev_member) != sender_member {
                            targets.push((prev_member, "reply"));
                        }
                    }
                }
            }
            "dm" => {
                let sender_str = sender_member.map(|s| s.as_str());
                let other = if conv.member_a_id.as_deref() == sender_str {
                    conv.member_b_id.clone()
                } else {
                    conv.member_a_id.clone()
                };
                if let Some(other_id) = other {
                    if Some(other_id.as_str()) != sender_str {
                        targets.push((other_id, "dm"));
                    }
                }
            }
            _ => {}
        }
        let mut seen = Vec::new();
        for (target_id, trigger) in targets {
            if seen.contains(&target_id) {
                continue;
            }
            if !members.iter().any(|m| m.id == target_id) {
                continue;
            }
            seen.push(target_id.clone());
            enqueue_inbox(
                state,
                &input.project_id,
                &target_id,
                trigger,
                Some(&id),
                Some(&input.conversation_id),
                payload.clone(),
                child_depth,
            )
            .await?;
        }
    }

    sqlx::query_as::<_, Message>("SELECT * FROM messages WHERE id = ?")
        .bind(&id)
        .fetch_one(state.db())
        .await
        .context("消息写入失败")
}

pub async fn user_send_message(state: &AppState, project_id: &str, content: &str) -> Result<Message> {
    let project = get_project(state, project_id).await?;
    if project.status == "archived" {
        return Err(anyhow!("项目已归档，无法发送消息"));
    }
    let assistant_conv = ensure_conversation(state, project_id, "assistant").await?;
    post_message(
        state,
        NewMessage {
            project_id: project_id.to_string(),
            conversation_id: assistant_conv.id,
            sender_type: "user".to_string(),
            sender_member_id: None,
            sender_name: Some("我".to_string()),
            kind: "chat".to_string(),
            title: None,
            content: content.to_string(),
            mentions: None,
            refs: None,
            allow_triggers: true,
        },
    )
    .await
}

pub async fn user_post_to_conversation(
    state: &AppState,
    project_id: &str,
    conversation_id: &str,
    content: &str,
    mentions: Option<Vec<String>>,
) -> Result<Message> {
    post_message(
        state,
        NewMessage {
            project_id: project_id.to_string(),
            conversation_id: conversation_id.to_string(),
            sender_type: "user".to_string(),
            sender_member_id: None,
            sender_name: Some("我".to_string()),
            kind: "chat".to_string(),
            title: None,
            content: content.to_string(),
            mentions,
            refs: None,
            allow_triggers: true,
        },
    )
    .await
}

pub fn sanitize_relative_path(rel: &str) -> Result<PathBuf> {
    let normalized = rel.replace('\\', "/");
    let path = Path::new(&normalized);
    if path.is_absolute() {
        return Err(anyhow!("只能使用项目工作区内的相对路径"));
    }
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(c) => clean.push(c),
            Component::CurDir => {}
            _ => return Err(anyhow!("路径不能包含 .. 或根目录")),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(anyhow!("路径为空"));
    }
    Ok(clean)
}

pub fn write_workspace_file(project: &Project, rel_path: &str, content: &str) -> Result<PathBuf> {
    let rel = sanitize_relative_path(rel_path)?;
    let root = PathBuf::from(&project.workspace_path);
    std::fs::create_dir_all(&root)?;
    let full = root.join(&rel);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&full, content)?;
    Ok(full)
}

fn infer_artifact_kind(kind: Option<&str>, path: Option<&str>) -> String {
    if let Some(k) = kind {
        if !k.trim().is_empty() {
            return k.to_string();
        }
    }
    let ext = path
        .and_then(|p| Path::new(p).extension())
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "html" | "htm" => "prototype".to_string(),
        "md" | "txt" | "rst" => "doc".to_string(),
        "diff" | "patch" => "diff".to_string(),
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" => "image".to_string(),
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "java" | "json" | "toml" | "yaml" | "yml" | "css" => "file".to_string(),
        _ => "doc".to_string(),
    }
}

const MAX_PREVIEW: usize = 80_000;

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push_str("\n...（内容已截断）");
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareArtifactInput {
    pub title: String,
    pub kind: Option<String>,
    pub path: Option<String>,
    pub description: Option<String>,
    pub content: Option<String>,
    pub url: Option<String>,
    pub target: Option<String>,
    /// true：仅登记/写入产物并返回，不写活动事件、不广播、不向会话发产物卡片（自动详情文档用）
    #[serde(default)]
    pub silent: bool,
}

pub async fn share_artifact(
    state: &AppState,
    member_id: &str,
    input: ShareArtifactInput,
) -> Result<Artifact> {
    let silent = input.silent;
    let member = get_member(state, member_id).await?;
    let project = get_project(state, &member.project_id).await?;
    let path = input
        .path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| p.replace('\\', "/"));
    let mut preview = input.content.clone();
    if let (Some(rel), Some(content)) = (path.as_deref(), input.content.as_deref()) {
        let full = write_workspace_file(&project, rel, content)?;
        if !silent {
            emit_event(
                state,
                Some(&project.id),
                Some(member_id),
                "file_change",
                &format!("写入文件 {}", rel),
                json!({"path": rel, "absolute_path": full.to_string_lossy()}),
            )
            .await;
        }
        preview = Some(truncate_chars(content, MAX_PREVIEW));
    } else if let Some(rel) = path.as_deref() {
        if let Ok(rel_clean) = sanitize_relative_path(rel) {
            let full = PathBuf::from(&project.workspace_path).join(rel_clean);
            if full.exists() {
                if let Ok(bytes) = std::fs::read(&full) {
                    if let Ok(text) = String::from_utf8(bytes) {
                        preview = Some(truncate_chars(&text, MAX_PREVIEW));
                    } else {
                        preview = Some("[二进制文件，请在本地打开查看]".to_string());
                    }
                }
            }
        }
    }
    let kind = infer_artifact_kind(input.kind.as_deref(), path.as_deref());
    let description = input.description.unwrap_or_default();
    let url = input.url.clone().filter(|u| !u.trim().is_empty());
    let ts = now();

    let existing: Option<Artifact> = if let Some(rel) = &path {
        sqlx::query_as::<_, Artifact>("SELECT * FROM artifacts WHERE project_id = ? AND path = ? LIMIT 1")
            .bind(&project.id)
            .bind(rel)
            .fetch_optional(state.db())
            .await?
    } else {
        None
    };

    let artifact_id = if let Some(existing) = existing {
        let new_version = existing.version + 1;
        sqlx::query(
            "UPDATE artifacts SET member_id = ?, title = ?, kind = ?, description = ?, content = ?, url = ?, version = ?, updated_at = ? WHERE id = ?",
        )
        .bind(member_id)
        .bind(&input.title)
        .bind(&kind)
        .bind(&description)
        .bind(&preview)
        .bind(&url)
        .bind(new_version)
        .bind(&ts)
        .bind(&existing.id)
        .execute(state.db())
        .await?;
        existing.id
    } else {
        let id = new_id("art");
        sqlx::query(
            "INSERT INTO artifacts (id, project_id, member_id, title, kind, path, description, content, url, version, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
        )
        .bind(&id)
        .bind(&project.id)
        .bind(member_id)
        .bind(&input.title)
        .bind(&kind)
        .bind(&path)
        .bind(&description)
        .bind(&preview)
        .bind(&url)
        .bind(&ts)
        .bind(&ts)
        .execute(state.db())
        .await?;
        id
    };

    let artifact = sqlx::query_as::<_, Artifact>("SELECT * FROM artifacts WHERE id = ?")
        .bind(&artifact_id)
        .fetch_one(state.db())
        .await?;

    if !silent {
        emit_event(
            state,
            Some(&project.id),
            Some(member_id),
            "artifact.shared",
            &format!("{} 共享产物「{}」", member.name, artifact.title),
            json!({"artifact_id": artifact.id, "path": artifact.path, "kind": artifact.kind}),
        )
        .await;
        state.broadcast(Some(&project.id), "artifact", json!({"artifact_id": artifact.id}));

        let target_conv = match input.target.as_deref().unwrap_or("channel") {
            "" | "channel" => Some(ensure_conversation(state, &project.id, "channel").await?),
            "assistant" => Some(ensure_conversation(state, &project.id, "assistant").await?),
            other => get_conversation(state, other).await.ok().filter(|c| c.project_id == project.id),
        };
        if let Some(conv) = target_conv {
            let content = if description.trim().is_empty() {
                match &path {
                    Some(p) => format!("产物：{}（{}）", artifact.title, p),
                    None => format!("产物：{}", artifact.title),
                }
            } else {
                description.clone()
            };
            let _ = post_message(
                state,
                NewMessage {
                    project_id: project.id.clone(),
                    conversation_id: conv.id,
                    sender_type: "member".to_string(),
                    sender_member_id: Some(member_id.to_string()),
                    sender_name: Some(member.name.clone()),
                    kind: "artifact".to_string(),
                    title: Some(artifact.title.clone()),
                    content,
                    mentions: None,
                    refs: Some(json!({
                        "artifact_id": artifact.id,
                        "path": artifact.path,
                        "artifact_kind": artifact.kind
                    })),
                    allow_triggers: true,
                },
            )
            .await;
        }
    }
    Ok(artifact)
}

const INLINE_DETAIL_MAX_CHARS: usize = 1500;

fn char_count(text: &str) -> usize {
    text.chars().count()
}

fn take_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// 在句界内截断（优先完整句子，过短则保留首段并加省略号），返回（可见正文, 溢出部分）。
fn truncate_at_sentence(text: &str, max_chars: usize) -> (String, String) {
    let trimmed = text.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= max_chars {
        return (trimmed.to_string(), String::new());
    }
    let min_cut = (max_chars / 2).max(1);
    let mut boundary: Option<usize> = None;
    for i in min_cut..=max_chars.min(chars.len()) {
        if matches!(chars[i - 1], '。' | '！' | '？' | '；' | '!' | '?' | ';' | '\n') {
            boundary = Some(i);
        }
    }
    let (visible, cut) = match boundary {
        Some(cut) => {
            let v: String = chars[..cut].iter().collect();
            (v.trim_end().to_string(), cut)
        }
        None => {
            let cut = max_chars.saturating_sub(1).max(1);
            let v: String = chars[..cut].iter().collect();
            let mut v = v.trim_end().to_string();
            v.push('…');
            (v, cut)
        }
    };
    let overflow = trimmed
        .char_indices()
        .nth(cut)
        .map(|(idx, _)| trimmed[idx..].trim().to_string())
        .unwrap_or_default();
    (visible, overflow)
}

pub fn assistant_reply_limit() -> usize {
    std::env::var("DOMO_ASSISTANT_REPLY_MAX_CHARS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(300)
}

/// H2/H5 交付硬闸门：超长按句截断；溢出 <=1500 字放 refs.detail_markdown，更长写产物文档并引用（静默，不广播/不触发）。
pub async fn gate_reply(
    state: &AppState,
    project: &Project,
    member: &Member,
    output: &str,
    limit: usize,
    trim_event: &str,
) -> (String, Value) {
    let original = output.trim();
    let original_chars = char_count(original);
    if original_chars <= limit {
        return (
            original.to_string(),
            json!({
                "reply_meta": {
                    "trimmed": false,
                    "original_chars": original_chars,
                    "delivered_chars": original_chars,
                    "kind": "summary"
                }
            }),
        );
    }
    let (visible, overflow) = truncate_at_sentence(original, limit);
    let visible_chars = char_count(&visible);
    let overflow_chars = char_count(&overflow);
    let mut refs = json!({
        "reply_meta": {
            "trimmed": true,
            "original_chars": original_chars,
            "delivered_chars": visible_chars,
            "overflow_chars": overflow_chars,
            "kind": "summary",
            "detail": "none"
        }
    });
    let mut detail = "none".to_string();
    if overflow_chars > 0 {
        if overflow_chars <= INLINE_DETAIL_MAX_CHARS {
            refs["detail_markdown"] = json!(overflow);
            detail = "inline".to_string();
        } else {
            let ts = now().replace(|c: char| !c.is_ascii_alphanumeric(), "");
            let rel = format!(
                "{}/assistant/details/reply-{}-{}.md",
                project.output_dir_name(),
                member.role_key,
                ts
            );
            let title = format!("{}回复详情（{}）", member.name, ts);
            let saved = share_artifact(
                state,
                &member.id,
                ShareArtifactInput {
                    title: title.clone(),
                    kind: Some("doc".to_string()),
                    path: Some(rel.clone()),
                    description: Some(format!("自动截断保留的回复完整内容（原 {} 字）", original_chars)),
                    content: Some(overflow.clone()),
                    url: None,
                    target: None,
                    silent: true,
                },
            )
            .await;
            match saved {
                Ok(artifact) => {
                    refs["artifact_ids"] = json!([artifact.id]);
                    refs["detail_path"] = json!(rel);
                    refs["detail_title"] = json!(title);
                    refs["detail_markdown"] = json!(take_chars(&overflow, INLINE_DETAIL_MAX_CHARS));
                    detail = "artifact".to_string();
                }
                Err(error) => {
                    tracing::warn!("保存回复详情文档失败，降级为内联详情: {error:#}");
                    refs["detail_markdown"] = json!(overflow);
                    detail = "inline".to_string();
                }
            }
        }
    }
    refs["reply_meta"]["detail"] = json!(detail);
    let _ = emit_event(
        state,
        Some(&project.id),
        Some(&member.id),
        trim_event,
        &format!("{} 回复超长，已按长度硬上限裁剪并保留详情", member.name),
        json!({
            "original_chars": original_chars,
            "delivered_chars": visible_chars,
            "overflow_chars": overflow_chars,
            "detail": detail,
            "detail_path": refs.get("detail_path").cloned().unwrap_or(Value::Null),
        }),
    )
    .await;
    (visible, refs)
}

fn normalize_options(options: &Value) -> Value {
    let mut out = Vec::new();
    if let Some(arr) = options.as_array() {
        for item in arr {
            if let Some(s) = item.as_str() {
                out.push(json!({"label": s, "impact": ""}));
            } else if item.is_object() {
                let label = item
                    .get("label")
                    .and_then(|v| v.as_str())
                    .unwrap_or("选项")
                    .to_string();
                let impact = item
                    .get("impact")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                out.push(json!({"label": label, "impact": impact}));
            }
        }
    }
    Value::Array(out)
}

pub async fn request_decision(
    state: &AppState,
    member_id: &str,
    kind: &str,
    title: &str,
    background: &str,
    options: Value,
    recommendation: &str,
) -> Result<Decision> {
    let member = get_member(state, member_id).await?;
    let project_id = member.project_id.clone();
    let opts = normalize_options(&options);
    let id = new_id("dec");
    let ts = now();
    sqlx::query(
        "INSERT INTO decisions (id, project_id, created_by_member_id, created_by_name, kind, title, background, options, recommendation, status, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'open', ?)",
    )
    .bind(&id)
    .bind(&project_id)
    .bind(member_id)
    .bind(&member.name)
    .bind(kind)
    .bind(title)
    .bind(background)
    .bind(opts.to_string())
    .bind(recommendation)
    .bind(&ts)
    .execute(state.db())
    .await?;

    let assistant_conv = ensure_conversation(state, &project_id, "assistant").await?;
    let msg = post_message(
        state,
        NewMessage {
            project_id: project_id.clone(),
            conversation_id: assistant_conv.id.clone(),
            sender_type: "member".to_string(),
            sender_member_id: Some(member_id.to_string()),
            sender_name: Some(member.name.clone()),
            kind: if kind == "approval" { "approval".to_string() } else { "decision".to_string() },
            title: Some(title.to_string()),
            content: background.to_string(),
            mentions: None,
            refs: Some(json!({"decision_id": id})),
            allow_triggers: false,
        },
    )
    .await?;

    let assistant = assistant_member(state, &project_id).await?;
    enqueue_inbox(
        state,
        &project_id,
        &assistant.id,
        if kind == "approval" { "approval" } else { "decision" },
        Some(&msg.id),
        Some(&assistant_conv.id),
        json!({
            "decision_id": id,
            "decision_kind": kind,
            "title": title,
            "background": background,
            "recommendation": recommendation,
            "requested_by": member.name,
            "requested_by_member_id": member_id,
        }),
        0,
    )
    .await?;

    emit_event(
        state,
        Some(&project_id),
        Some(member_id),
        "decision.created",
        &format!("{} 发起{}：{}", member.name, if kind == "approval" { "审批请求" } else { "决策请求" }, title),
        json!({"decision_id": id, "kind": kind}),
    )
    .await;
    state.broadcast(Some(&project_id), "decision", json!({"decision_id": id}));
    update_project_waiting_flag(state, &project_id).await;
    sqlx::query_as::<_, Decision>("SELECT * FROM decisions WHERE id = ?")
        .bind(&id)
        .fetch_one(state.db())
        .await
        .context("决策写入失败")
}

pub async fn update_project_waiting_flag(state: &AppState, project_id: &str) {
    // Derived status is computed on read; this just nudges the UI.
    state.broadcast(Some(project_id), "project", json!({"project_id": project_id}));
    touch_project_and_broadcast(state, project_id).await;
}

async fn touch_project_and_broadcast(state: &AppState, project_id: &str) {
    touch_project(state, project_id).await;
}

pub async fn resolve_decision(
    state: &AppState,
    decision_id: &str,
    option_index: Option<i64>,
    response: Option<String>,
) -> Result<Decision> {
    let decision = sqlx::query_as::<_, Decision>("SELECT * FROM decisions WHERE id = ?")
        .bind(decision_id)
        .fetch_one(state.db())
        .await
        .context("决策不存在")?;
    if decision.status != "open" {
        return Err(anyhow!("该决策已经处理过了"));
    }
    let options = decision.options.as_array().cloned().unwrap_or_default();
    let chosen_label = if let Some(idx) = option_index {
        let opt = options
            .get(idx as usize)
            .ok_or_else(|| anyhow!("无效的选项"))?;
        Some(
            opt.get("label")
                .and_then(|v| v.as_str())
                .unwrap_or("选项")
                .to_string(),
        )
    } else {
        response
            .as_ref()
            .filter(|r| !r.trim().is_empty())
            .map(|resp| resp.trim().to_string())
    };
    let Some(chosen_label) = chosen_label else {
        return Err(anyhow!("请选择一个选项或填写回复"));
    };
    let normalized_response = response.filter(|r| !r.trim().is_empty());
    let normalized_response = normalized_response.map(|r| r.trim().to_string());
    let ts = now();
    let updated = sqlx::query(
        "UPDATE decisions SET status = 'resolved', chosen_option = ?, chosen_label = ?, user_response = ?, resolved_at = ? WHERE id = ? AND status = 'open'",
    )
    .bind(option_index)
    .bind(&chosen_label)
    .bind(&normalized_response)
    .bind(&ts)
    .bind(decision_id)
    .execute(state.db())
    .await?;
    if updated.rows_affected() == 0 {
        return Err(anyhow!("该决策已经处理过了"));
    }
    let project_id = decision.project_id.clone();
    let assistant_conv = ensure_conversation(state, &project_id, "assistant").await?;
    let result_content = match (&normalized_response, option_index) {
        (Some(r), Some(_)) => format!("{}（补充说明：{}）", chosen_label, r),
        (Some(r), None) => r.clone(),
        (None, _) => chosen_label.clone(),
    };
    let msg = post_message(
        state,
        NewMessage {
            project_id: project_id.clone(),
            conversation_id: assistant_conv.id.clone(),
            sender_type: "user".to_string(),
            sender_member_id: None,
            sender_name: Some("我".to_string()),
            kind: "decision_result".to_string(),
            title: Some(format!("已决定：{}", decision.title)),
            content: result_content,
            mentions: None,
            refs: Some(json!({
                "decision_id": decision.id,
                "chosen_option": option_index,
                "chosen_label": chosen_label
            })),
            allow_triggers: false,
        },
    )
    .await?;

    let payload = json!({
        "decision_id": decision.id,
        "decision_kind": decision.kind,
        "title": decision.title,
        "chosen_option": option_index,
        "chosen_label": chosen_label,
        "user_response": normalized_response,
        "requested_by_member_id": decision.created_by_member_id,
        "result_message_id": msg.id,
    });
    let assistant = assistant_member(state, &project_id).await?;
    enqueue_inbox(
        state,
        &project_id,
        &assistant.id,
        "decision_resolved",
        Some(&msg.id),
        Some(&assistant_conv.id),
        payload.clone(),
        0,
    )
    .await?;
    if let Some(requester) = &decision.created_by_member_id {
        if requester != &assistant.id {
            enqueue_inbox(
                state,
                &project_id,
                requester,
                "decision_resolved",
                Some(&msg.id),
                None,
                payload.clone(),
                1,
            )
            .await?;
        }
    }
    emit_event(
        state,
        Some(&project_id),
        None,
        "decision.resolved",
        &format!("用户已决定「{}」：{}", decision.title, chosen_label),
        json!({"decision_id": decision.id, "chosen_label": chosen_label}),
    )
    .await;
    state.broadcast(Some(&project_id), "decision", json!({"decision_id": decision.id}));
    update_project_waiting_flag(state, &project_id).await;
    sqlx::query_as::<_, Decision>("SELECT * FROM decisions WHERE id = ?")
        .bind(decision_id)
        .fetch_one(state.db())
        .await
        .context("决策读取失败")
}

pub async fn work_item_upsert(
    state: &AppState,
    actor_member_id: Option<&str>,
    actor_label: Option<&str>,
    project_id: Option<&str>,
    input: &Value,
) -> Result<WorkItem> {
    let (project_id, actor_name) = if let Some(mid) = actor_member_id {
        let m = get_member(state, mid).await?;
        (m.project_id, m.name)
    } else {
        (
            project_id
                .map(|s| s.to_string())
                .ok_or_else(|| anyhow!("缺少项目"))?,
            actor_label.unwrap_or("我").to_string(),
        )
    };
    let id = input.get("id").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
    let title = input.get("title").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
    let description = input.get("description").and_then(|v| v.as_str()).map(|s| s.to_string());
    let status = input.get("status").and_then(|v| v.as_str()).map(|s| s.to_string());
    let priority = input.get("priority").and_then(|v| v.as_str()).map(|s| s.to_string());
    let note = input.get("note").and_then(|v| v.as_str()).map(|s| s.to_string());
    let waiting_on_raw = input
        .get("waiting_on")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_lowercase());
    if let Some(w) = waiting_on_raw.as_deref() {
        if !matches!(w, "" | "user" | "team" | "external") {
            return Err(anyhow!(
                "waiting_on 只能是 user（需要用户处理）、team（团队内部依赖）或 external（外部条件），或留空"
            ));
        }
    }
    let owner_raw = input.get("owner").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
    let members = list_members(state, &project_id).await?;
    let resolve_owner = |raw: &str| -> Option<String> {
        let needle = raw.trim().trim_start_matches('@').to_lowercase();
        if needle.is_empty() || needle == "none" || needle == "无" {
            return None;
        }
        members
            .iter()
            .find(|m| {
                m.id.to_lowercase() == needle
                    || m.name.to_lowercase() == needle
                    || m.title.to_lowercase() == needle
                    || m.role_key.to_lowercase() == needle
            })
            .map(|m| m.id.clone())
    };

    let existing: Option<WorkItem> = if let Some(wid) = id {
        let item = sqlx::query_as::<_, WorkItem>("SELECT * FROM work_items WHERE id = ?")
            .bind(wid)
            .fetch_optional(state.db())
            .await?
            .ok_or_else(|| anyhow!("工作项不存在"))?;
        if item.project_id != project_id {
            return Err(anyhow!("工作项不属于该项目"));
        }
        Some(item)
    } else {
        None
    };

    let ts = now();
    let item_id = if let Some(existing) = existing {
        let new_title = title.unwrap_or(existing.title.clone());
        if new_title.trim().is_empty() {
            return Err(anyhow!("工作项标题不能为空"));
        }
        let new_status = status.unwrap_or(existing.status.clone());
        let new_owner = match &owner_raw {
            Some(raw) => resolve_owner(raw),
            None => existing.owner_member_id.clone(),
        };
        let new_desc = description.unwrap_or(existing.description.clone());
        let new_priority = priority.unwrap_or(existing.priority.clone());
        let new_note = note.unwrap_or(existing.note.clone());
        let new_waiting_on = match &waiting_on_raw {
            Some(w) => w.clone(),
            None if new_status != "blocked" => String::new(),
            None => existing.waiting_on.clone(),
        };
        sqlx::query(
            "UPDATE work_items SET title = ?, description = ?, status = ?, owner_member_id = ?, priority = ?, note = ?, waiting_on = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&new_title)
        .bind(&new_desc)
        .bind(&new_status)
        .bind(&new_owner)
        .bind(&new_priority)
        .bind(&new_note)
        .bind(&new_waiting_on)
        .bind(&ts)
        .bind(&existing.id)
        .execute(state.db())
        .await?;
        let updated = sqlx::query_as::<_, WorkItem>("SELECT * FROM work_items WHERE id = ?")
            .bind(&existing.id)
            .fetch_one(state.db())
            .await?;
        if updated.owner_member_id != existing.owner_member_id {
            if let Some(owner_id) = &updated.owner_member_id {
                if actor_member_id != Some(owner_id.as_str()) {
                    enqueue_inbox(
                        state,
                        &project_id,
                        owner_id,
                        "assigned",
                        None,
                        None,
                        json!({"work_item_id": updated.id, "title": updated.title, "description": updated.description, "assigned_by": actor_name}),
                        0,
                    )
                    .await?;
                }
            }
        }
        if updated.status == "blocked" && existing.status != "blocked" {
            if let Ok(assistant) = assistant_member(state, &project_id).await {
                if actor_member_id != Some(assistant.id.as_str()) {
                    enqueue_inbox(
                        state,
                        &project_id,
                        &assistant.id,
                        "blocked",
                        None,
                        None,
                        json!({"work_item_id": updated.id, "title": updated.title, "note": updated.note, "blocked_by": actor_name}),
                        0,
                    )
                    .await?;
                }
            }
        }
        updated
    } else {
        let title = title.unwrap_or_default();
        if title.trim().is_empty() {
            return Err(anyhow!("工作项标题不能为空"));
        }
        let new_id_val = new_id("wi");
        let new_status = status.unwrap_or_else(|| "todo".to_string());
        let new_owner = owner_raw.as_deref().and_then(resolve_owner);
        let new_desc = description.unwrap_or_default();
        let new_priority = priority.unwrap_or_else(|| "normal".to_string());
        let new_note = note.unwrap_or_default();
        let new_waiting_on = waiting_on_raw.unwrap_or_default();
        sqlx::query(
            "INSERT INTO work_items (id, project_id, title, description, status, owner_member_id, priority, note, waiting_on, created_by, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&new_id_val)
        .bind(&project_id)
        .bind(&title)
        .bind(&new_desc)
        .bind(&new_status)
        .bind(&new_owner)
        .bind(&new_priority)
        .bind(&new_note)
        .bind(&new_waiting_on)
        .bind(actor_member_id.map(|s| s.to_string()).or_else(|| Some(actor_name.clone())))
        .bind(&ts)
        .bind(&ts)
        .execute(state.db())
        .await?;
        let created = sqlx::query_as::<_, WorkItem>("SELECT * FROM work_items WHERE id = ?")
            .bind(&new_id_val)
            .fetch_one(state.db())
            .await?;
        if let Some(owner_id) = &created.owner_member_id {
            if actor_member_id != Some(owner_id.as_str()) {
                enqueue_inbox(
                    state,
                    &project_id,
                    owner_id,
                    "assigned",
                    None,
                    None,
                    json!({"work_item_id": created.id, "title": created.title, "description": created.description, "assigned_by": actor_name}),
                    0,
                )
                .await?;
            }
        }
        created
    };

    emit_event(
        state,
        Some(&project_id),
        actor_member_id,
        "work_item.updated",
        &format!("{}：{}", actor_name, item_id.title),
        json!({
            "work_item_id": item_id.id,
            "status": item_id.status,
            "waiting_on": effective_waiting_on(&item_id)
        }),
    )
    .await;
    state.broadcast(Some(&project_id), "work_item", json!({"work_item_id": item_id.id}));
    Ok(item_id)
}

pub const MEMORY_SUGGEST_CHARS: usize = 200;
pub const MEMORY_MAX_CHARS: usize = 300;

pub fn normalize_memory_content(content: &str) -> Result<String> {
    let trimmed = content.trim().to_string();
    if trimmed.is_empty() {
        return Err(anyhow!("记忆内容不能为空"));
    }
    let count = trimmed.chars().count();
    if count > MEMORY_MAX_CHARS {
        return Err(anyhow!(
            "单条记忆不能超过 {MEMORY_MAX_CHARS} 字（当前 {count} 字），请精简或拆分后写入"
        ));
    }
    Ok(trimmed)
}

/// 审计类内容与长度提示（不硬拒审计关键词，仅提示改写到 QA 报告/产物/台账/活动）。
pub fn memory_audit_hints(content: &str) -> Vec<String> {
    let mut hints: Vec<String> = Vec::new();
    let count = content.chars().count();
    if count > MEMORY_SUGGEST_CHARS {
        hints.push(format!(
            "内容超过建议的 {MEMORY_SUGGEST_CHARS} 字（当前 {count} 字，硬上限 {MEMORY_MAX_CHARS} 字），建议一条一事并精炼"
        ));
    }
    let keywords = [
        "回归通过",
        "验收通过",
        "断言",
        "已验证关闭",
        "测试结论",
        "台账 v",
        "台账版本",
        "发布提交",
        "commit 哈希",
        "commit哈希",
        "提交哈希",
    ];
    let mut hit: Vec<&str> = keywords
        .iter()
        .copied()
        .filter(|k| content.contains(k))
        .collect();
    let lower = content.to_ascii_lowercase();
    if lower.contains("commit") || content.contains("哈希") {
        let has_hex_hash = content.split_whitespace().any(|tok| {
            let t = tok.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            (7..=40).contains(&t.len()) && t.chars().all(|c| c.is_ascii_hexdigit())
        });
        if has_hex_hash {
            hit.push("提交哈希");
        }
    }
    if !hit.is_empty() {
        hit.sort_unstable();
        hit.dedup();
        hints.push(format!(
            "内容疑似审计留档（命中：{}），记忆只保留长期有效的事实/约束/决策/偏好；请改写到 QA 报告、产物、台账或活动",
            hit.join("、")
        ));
    }
    hints
}

async fn memory_scope_rows(
    state: &AppState,
    scope: &str,
    project_id: Option<&str>,
    team_id: Option<&str>,
    exclude_id: Option<&str>,
) -> Result<Vec<Memory>> {
    let exclude = exclude_id.unwrap_or("");
    let rows = match scope {
        "project" => {
            sqlx::query_as::<_, Memory>(
                "SELECT * FROM memories WHERE scope = 'project' AND project_id = ? AND status = 'active' AND id != ? ORDER BY updated_at DESC",
            )
            .bind(project_id.unwrap_or(""))
            .bind(exclude)
            .fetch_all(state.db())
            .await?
        }
        "team" => {
            sqlx::query_as::<_, Memory>(
                "SELECT * FROM memories WHERE scope = 'team' AND team_id = ? AND status = 'active' AND id != ? ORDER BY updated_at DESC",
            )
            .bind(team_id.unwrap_or(""))
            .bind(exclude)
            .fetch_all(state.db())
            .await?
        }
        "user" | "domo" => {
            sqlx::query_as::<_, Memory>(
                "SELECT * FROM memories WHERE scope = ? AND status = 'active' AND id != ? ORDER BY updated_at DESC",
            )
            .bind(scope)
            .bind(exclude)
            .fetch_all(state.db())
            .await?
        }
        _ => Vec::new(),
    };
    Ok(rows)
}

/// 同 scope + 目标（项目/团队/用户）内的查重与合并提示（不阻止写入）。
pub async fn memory_target_hints(
    state: &AppState,
    scope: &str,
    project_id: Option<&str>,
    team_id: Option<&str>,
    category: &str,
    content: &str,
    exclude_id: Option<&str>,
) -> Vec<String> {
    let Ok(rows) = memory_scope_rows(state, scope, project_id, team_id, exclude_id).await else {
        return Vec::new();
    };
    let normalized = content.trim();
    let mut hints = Vec::new();
    if let Some(same) = rows.iter().find(|m| m.content.trim() == normalized) {
        hints.push(format!(
            "已存在内容相同的记忆（{}，分类：{}），建议直接更新或复用，避免重复新增",
            same.id, same.category
        ));
    }
    let same_category: Vec<&Memory> = rows
        .iter()
        .filter(|m| m.category == category && m.content.trim() != normalized)
        .take(3)
        .collect();
    if !same_category.is_empty() {
        let ids: Vec<&str> = same_category.iter().map(|m| m.id.as_str()).collect();
        hints.push(format!(
            "同分类「{}」已有记忆（{}），新增前请确认是否应更新/合并原条目",
            category,
            ids.join("、")
        ));
    }
    hints
}

pub async fn get_memory(state: &AppState, id: &str) -> Result<Memory> {
    sqlx::query_as::<_, Memory>("SELECT * FROM memories WHERE id = ?")
        .bind(id)
        .fetch_one(state.db())
        .await
        .context("记忆不存在")
}

pub async fn add_memory_with_hints(
    state: &AppState,
    project_id: Option<&str>,
    scope: &str,
    category: &str,
    content: &str,
    source: &str,
    updated_by: &str,
) -> Result<(Memory, Vec<String>)> {
    let content = normalize_memory_content(content)?;
    let mut team_id: Option<String> = None;
    let resolved_project: Option<String> = match scope {
        "project" => {
            let pid = project_id.ok_or_else(|| anyhow!("项目记忆需要项目"))?;
            let p = get_project(state, pid).await?;
            team_id = Some(p.team_id);
            Some(pid.to_string())
        }
        "team" => {
            if let Some(pid) = project_id {
                let p = get_project(state, pid).await?;
                team_id = Some(p.team_id);
            }
            None
        }
        "user" | "domo" => None,
        _ => return Err(anyhow!("未知的记忆范围")),
    };
    let category = {
        let c = category.trim();
        if c.is_empty() { "事实".to_string() } else { c.to_string() }
    };
    let source = {
        let s = source.trim();
        if s.is_empty() { "对话记录".to_string() } else { s.to_string() }
    };
    let mut hints = memory_audit_hints(&content);
    hints.extend(
        memory_target_hints(
            state,
            scope,
            resolved_project.as_deref(),
            team_id.as_deref(),
            &category,
            &content,
            None,
        )
        .await,
    );
    let id = new_id("mem");
    let ts = now();
    sqlx::query(
        "INSERT INTO memories (id, project_id, team_id, scope, category, content, source, updated_by, status, pinned, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'active', 0, ?, ?)",
    )
    .bind(&id)
    .bind(&resolved_project)
    .bind(&team_id)
    .bind(scope)
    .bind(&category)
    .bind(&content)
    .bind(&source)
    .bind(updated_by)
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await?;
    emit_event(
        state,
        resolved_project.as_deref(),
        None,
        "memory.updated",
        &format!("更新{scope}记忆「{category}」"),
        json!({"memory_id": id, "scope": scope, "status": "active"}),
    )
    .await;
    if let Some(pid) = resolved_project.as_deref() {
        state.broadcast(Some(pid), "memory", json!({"memory_id": id}));
        touch_project(state, pid).await;
    } else {
        state.broadcast(None, "memory", json!({"memory_id": id, "scope": scope}));
    }
    let memory = get_memory(state, &id).await?;
    Ok((memory, hints))
}

pub async fn add_team_memory_with_hints(
    state: &AppState,
    team_id: &str,
    category: &str,
    content: &str,
    source: &str,
    updated_by: &str,
) -> Result<(Memory, Vec<String>)> {
    let content = normalize_memory_content(content)?;
    let category = {
        let c = category.trim();
        if c.is_empty() { "事实".to_string() } else { c.to_string() }
    };
    let source = {
        let s = source.trim();
        if s.is_empty() { "手动添加".to_string() } else { s.to_string() }
    };
    let mut hints = memory_audit_hints(&content);
    hints.extend(
        memory_target_hints(state, "team", None, Some(team_id), &category, &content, None).await,
    );
    let id = new_id("mem");
    let ts = now();
    sqlx::query(
        "INSERT INTO memories (id, team_id, scope, category, content, source, updated_by, status, pinned, created_at, updated_at)
         VALUES (?, ?, 'team', ?, ?, ?, ?, 'active', 0, ?, ?)",
    )
    .bind(&id)
    .bind(team_id)
    .bind(&category)
    .bind(&content)
    .bind(&source)
    .bind(updated_by)
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await?;
    emit_event(
        state,
        None,
        None,
        "memory.updated",
        &format!("更新团队记忆「{category}」"),
        json!({"memory_id": id, "scope": "team", "team_id": team_id, "status": "active"}),
    )
    .await;
    state.broadcast(None, "memory", json!({"memory_id": id, "scope": "team"}));
    let memory = get_memory(state, &id).await?;
    Ok((memory, hints))
}

#[derive(Debug, Default, Clone)]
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
    state: &AppState,
    id: &str,
    patch: MemoryPatch,
    updated_by: &str,
) -> Result<(Memory, Vec<String>)> {
    let existing = get_memory(state, id).await?;
    let content_changed = patch.content.is_some();
    let category_changed = patch.category.is_some();
    let category = match patch.category {
        Some(c) => {
            let t = c.trim();
            if t.is_empty() {
                return Err(anyhow!("分类不能为空"));
            }
            t.to_string()
        }
        None => existing.category.clone(),
    };
    let content = match patch.content {
        Some(c) => normalize_memory_content(&c)?,
        None => existing.content.clone(),
    };
    let source = match patch.source {
        Some(s) => {
            let t = s.trim();
            if t.is_empty() {
                return Err(anyhow!("来源不能为空"));
            }
            t.to_string()
        }
        None => existing.source.clone(),
    };
    let status = patch
        .status
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| existing.status.clone());
    if !matches!(status.as_str(), "active" | "superseded" | "archived") {
        return Err(anyhow!(
            "无效的记忆状态：{status}（仅支持 active / superseded / archived）"
        ));
    }
    let superseded_by = match status.as_str() {
        "superseded" => {
            let target = patch
                .superseded_by
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| existing.superseded_by.clone())
                .unwrap_or_default();
            if target.is_empty() {
                return Err(anyhow!(
                    "标记为 superseded 时需要提供 superseded_by 指向替代它的记忆"
                ));
            }
            if target == existing.id {
                return Err(anyhow!("superseded_by 不能指向自身"));
            }
            Some(target)
        }
        "archived" => patch
            .superseded_by
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        _ => None,
    };
    let archived_at = match status.as_str() {
        "archived" => Some(
            patch
                .archived_at
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| existing.archived_at.clone())
                .unwrap_or_else(now),
        ),
        _ => None,
    };
    let pinned = patch.pinned.unwrap_or(existing.pinned);
    let ts = now();
    sqlx::query(
        "UPDATE memories SET category = ?, content = ?, source = ?, status = ?, superseded_by = ?, archived_at = ?, pinned = ?, updated_at = ?, updated_by = ? WHERE id = ?",
    )
    .bind(&category)
    .bind(&content)
    .bind(&source)
    .bind(&status)
    .bind(&superseded_by)
    .bind(&archived_at)
    .bind(pinned)
    .bind(&ts)
    .bind(updated_by)
    .bind(id)
    .execute(state.db())
    .await?;
    let memory = get_memory(state, id).await?;
    let mut hints = memory_audit_hints(&memory.content);
    if content_changed || category_changed {
        hints.extend(
            memory_target_hints(
                state,
                &memory.scope,
                memory.project_id.as_deref(),
                memory.team_id.as_deref(),
                &memory.category,
                &memory.content,
                Some(&memory.id),
            )
            .await,
        );
    }
    emit_event(
        state,
        memory.project_id.as_deref(),
        None,
        "memory.updated",
        &format!("更新{}记忆「{}」", memory.scope, memory.category),
        json!({
            "memory_id": memory.id,
            "scope": memory.scope,
            "status": memory.status,
            "superseded_by": memory.superseded_by,
            "archived_at": memory.archived_at,
            "pinned": memory.pinned,
            "action": "updated"
        }),
    )
    .await;
    if let Some(pid) = memory.project_id.as_deref() {
        state.broadcast(Some(pid), "memory", json!({"memory_id": memory.id}));
        touch_project(state, pid).await;
    } else {
        state
            .broadcast(None, "memory", json!({"memory_id": memory.id, "scope": memory.scope}));
    }
    Ok((memory, hints))
}

pub async fn post_report(
    state: &AppState,
    member_id: &str,
    kind: &str,
    title: &str,
    content: &str,
    artifact_ids: Vec<String>,
) -> Result<Message> {
    let member = get_member(state, member_id).await?;
    let project_id = member.project_id.clone();
    let kind = match kind {
        "delivery" | "progress" | "report" => kind,
        _ => "report",
    };
    let assistant_conv = ensure_conversation(state, &project_id, "assistant").await?;
    let msg = post_message(
        state,
        NewMessage {
            project_id: project_id.clone(),
            conversation_id: assistant_conv.id,
            sender_type: "member".to_string(),
            sender_member_id: Some(member_id.to_string()),
            sender_name: Some(member.name.clone()),
            kind: kind.to_string(),
            title: Some(title.to_string()),
            content: content.to_string(),
            mentions: Some(match kind {
                "delivery" => vec!["我".to_string()],
                _ => Vec::new(),
            }),
            refs: Some(json!({"artifact_ids": artifact_ids})),
            allow_triggers: false,
        },
    )
    .await?;
    if kind == "delivery" {
        let ts = now();
        sqlx::query("UPDATE projects SET delivery_submitted = 1, updated_at = ?, last_activity_at = ? WHERE id = ?")
            .bind(&ts)
            .bind(&ts)
            .bind(&project_id)
            .execute(state.db())
            .await?;
        emit_event(
            state,
            Some(&project_id),
            Some(member_id),
            "delivery.submitted",
            &format!("{} 提交交付说明：{}", member.name, title),
            json!({"message_id": msg.id}),
        )
        .await;
        state.broadcast(Some(&project_id), "project", json!({"delivery_submitted": true}));
        update_project_waiting_flag(state, &project_id).await;
    } else {
        emit_event(
            state,
            Some(&project_id),
            Some(member_id),
            "report.posted",
            &format!("{} 发布{}：{}", member.name, if kind == "progress" { "进展" } else { "汇报" }, title),
            json!({"message_id": msg.id, "kind": kind}),
        )
        .await;
    }
    Ok(msg)
}

pub const MEMORY_INJECT_MAX_ITEMS: usize = 30;
pub const MEMORY_INJECT_MAX_CHARS: usize = 4000;

/// 精炼记忆注入项：只给 id/scope/category/content/source/updated_at，不注入历史版本与审计字段。
pub fn memory_injection_item(memory: &Memory, content_override: Option<&str>) -> Value {
    json!({
        "id": memory.id,
        "scope": memory.scope,
        "category": memory.category,
        "content": content_override.unwrap_or(&memory.content),
        "source": memory.source,
        "updated_at": memory.updated_at,
    })
}

/// 仅选取 active 记忆，并按条数/字数预算截断（保持传入顺序）。
/// 返回 (注入项, 注入字数, 是否截断)。
pub fn select_memory_injection(
    memories: &[Memory],
    max_items: usize,
    max_chars: usize,
) -> (Vec<Value>, usize, bool) {
    let mut out: Vec<Value> = Vec::new();
    let mut used = 0usize;
    let mut truncated = false;
    for memory in memories.iter().filter(|m| m.status == "active") {
        if out.len() >= max_items {
            truncated = true;
            break;
        }
        let chars = memory.content.chars().count();
        if used + chars > max_chars {
            let remaining = max_chars.saturating_sub(used);
            if out.is_empty() && remaining > 0 {
                let clipped: String = memory.content.chars().take(remaining).collect();
                let clipped_len = clipped.chars().count();
                out.push(memory_injection_item(memory, Some(&clipped)));
                used += clipped_len;
            }
            truncated = true;
            break;
        }
        out.push(memory_injection_item(memory, None));
        used += chars;
    }
    (out, used, truncated)
}

pub fn memory_full_item(memory: &Memory) -> Value {
    json!({
        "id": memory.id,
        "project_id": memory.project_id,
        "team_id": memory.team_id,
        "scope": memory.scope,
        "category": memory.category,
        "content": memory.content,
        "source": memory.source,
        "updated_by": memory.updated_by,
        "status": memory.status,
        "superseded_by": memory.superseded_by,
        "archived_at": memory.archived_at,
        "pinned": memory.pinned,
        "created_at": memory.created_at,
        "updated_at": memory.updated_at,
    })
}

pub async fn build_state_snapshot(
    state: &AppState,
    project_id: &str,
    member_id: Option<&str>,
    conversation_id: Option<&str>,
    limit: Option<i64>,
    include_archived: bool,
) -> Result<Value> {
    let project = get_project(state, project_id).await?;
    let members = list_members(state, project_id).await?;
    let me = match member_id {
        Some(mid) => members.iter().find(|m| m.id == mid).cloned(),
        None => None,
    };
    const SNAPSHOT_WORK_ITEM_DESC_CHARS: usize = 120;
    const SNAPSHOT_WORK_ITEM_NOTE_CHARS: usize = 200;
    const SNAPSHOT_ARTIFACT_DESC_CHARS: usize = 160;
    const SNAPSHOT_ARTIFACT_PREVIEW_CHARS: usize = 100;
    let work_items = sqlx::query_as::<_, WorkItem>(
        "SELECT * FROM work_items WHERE project_id = ? ORDER BY CASE status WHEN 'in_progress' THEN 0 WHEN 'blocked' THEN 1 WHEN 'todo' THEN 2 WHEN 'done' THEN 3 ELSE 4 END, created_at",
    )
    .bind(project_id)
    .fetch_all(state.db())
    .await?;
    let work_items_payload: Vec<Value> = work_items
        .iter()
        .map(|w| {
            let mut item = json!({
                "id": w.id,
                "title": w.title,
                "status": w.status,
                "owner_member_id": w.owner_member_id,
                "priority": w.priority,
                "waiting_on": w.waiting_on,
                "updated_at": w.updated_at
            });
            // done/cancelled 只保留索引字段；在办事项保留短摘要，完整内容按 id 查询。
            if w.status != "done" && w.status != "cancelled" {
                let description_chars = w.description.chars().count();
                let note_chars = w.note.chars().count();
                if let Some(obj) = item.as_object_mut() {
                    obj.insert(
                        "description".to_string(),
                        json!(truncate_chars(&w.description, SNAPSHOT_WORK_ITEM_DESC_CHARS)),
                    );
                    obj.insert("description_chars".to_string(), json!(description_chars));
                    obj.insert(
                        "description_truncated".to_string(),
                        json!(description_chars > SNAPSHOT_WORK_ITEM_DESC_CHARS),
                    );
                    obj.insert(
                        "note".to_string(),
                        json!(truncate_chars(&w.note, SNAPSHOT_WORK_ITEM_NOTE_CHARS)),
                    );
                    obj.insert("note_chars".to_string(), json!(note_chars));
                    obj.insert(
                        "note_truncated".to_string(),
                        json!(note_chars > SNAPSHOT_WORK_ITEM_NOTE_CHARS),
                    );
                }
            }
            item
        })
        .collect();
    let artifacts = sqlx::query_as::<_, Artifact>(
        "SELECT id, project_id, member_id, title, kind, path, description, substr(COALESCE(content, ''), 1, 1200) AS content, url, version, created_at, updated_at FROM artifacts WHERE project_id = ? ORDER BY updated_at DESC LIMIT 30",
    )
    .bind(project_id)
    .fetch_all(state.db())
    .await?;
    let artifacts_payload: Vec<Value> = artifacts
        .iter()
        .map(|a| {
            let preview = truncate_chars(a.content.as_deref().unwrap_or(""), SNAPSHOT_ARTIFACT_PREVIEW_CHARS);
            json!({
                "id": a.id,
                "title": a.title,
                "kind": a.kind,
                "path": a.path,
                "description": truncate_chars(&a.description, SNAPSHOT_ARTIFACT_DESC_CHARS),
                "content_preview": preview,
                "has_content": a.content.as_deref().map(|c| !c.is_empty()).unwrap_or(false),
                "url": a.url,
                "version": a.version,
                "updated_at": a.updated_at
            })
        })
        .collect();
    let decisions = sqlx::query_as::<_, Decision>(
        "SELECT * FROM decisions WHERE project_id = ? ORDER BY CASE status WHEN 'open' THEN 0 ELSE 1 END, created_at DESC LIMIT 25",
    )
    .bind(project_id)
    .fetch_all(state.db())
    .await?;
    let decisions_payload: Vec<Value> = decisions
        .iter()
        .map(|d| {
            if d.status == "open" {
                json!({
                    "id": d.id,
                    "kind": d.kind,
                    "title": d.title,
                    "background": d.background,
                    "options": d.options,
                    "recommendation": d.recommendation,
                    "status": d.status,
                    "created_by_name": d.created_by_name,
                    "created_at": d.created_at
                })
            } else {
                json!({
                    "id": d.id,
                    "kind": d.kind,
                    "title": d.title,
                    "status": d.status,
                    "chosen_option": d.chosen_option,
                    "chosen_label": d.chosen_label,
                    "user_response": truncate_chars(&d.user_response.clone().unwrap_or_default(), 300),
                    "resolved_at": d.resolved_at,
                    "created_at": d.created_at
                })
            }
        })
        .collect();
    let all_memories = sqlx::query_as::<_, Memory>(
        "SELECT * FROM memories
         WHERE ((scope = 'project' AND project_id = ?) OR (scope = 'team' AND team_id = ?) OR scope = 'user')
         ORDER BY CASE status WHEN 'active' THEN 0 WHEN 'superseded' THEN 1 ELSE 2 END,
                  CASE scope WHEN 'user' THEN 0 WHEN 'project' THEN 1 WHEN 'team' THEN 2 ELSE 3 END,
                  CASE category WHEN '用户偏好' THEN 0 WHEN '约束条件' THEN 1 WHEN '已定决策' THEN 2 WHEN '协作约定' THEN 3 WHEN '产物索引' THEN 4 ELSE 5 END,
                  updated_at DESC",
    )
    .bind(project_id)
    .bind(&project.team_id)
    .fetch_all(state.db())
    .await?;
    let active_count = all_memories.iter().filter(|m| m.status == "active").count();
    let active_chars: usize = all_memories
        .iter()
        .filter(|m| m.status == "active")
        .map(|m| m.content.chars().count())
        .sum();
    let archived_count = all_memories.iter().filter(|m| m.status == "archived").count();
    let last_governance_at = all_memories
        .iter()
        .map(|m| m.updated_at.clone())
        .max();
    let (injected_memories, injected_chars, truncated) =
        select_memory_injection(&all_memories, MEMORY_INJECT_MAX_ITEMS, MEMORY_INJECT_MAX_CHARS);
    let injected_count = injected_memories.len();
    let (memories_payload, summary_injected_count, summary_injected_chars, summary_truncated) =
        if include_archived {
            (
                all_memories.iter().map(memory_full_item).collect::<Vec<_>>(),
                active_count,
                active_chars,
                false,
            )
        } else {
            (
                injected_memories,
                injected_count,
                injected_chars,
                truncated,
            )
        };
    let mut memory_summary = json!({
        "active_count": active_count,
        "active_chars": active_chars,
        "archived_count": archived_count,
        "injected_count": summary_injected_count,
        "injected_chars": summary_injected_chars,
        "truncated": summary_truncated,
        "last_governance_at": last_governance_at,
    });
    if summary_truncated {
        if let Some(obj) = memory_summary.as_object_mut() {
            obj.insert(
                "note".to_string(),
                json!("记忆已截断，完整列表用 domo_list_state 查询（include_archived=true）"),
            );
        }
    }
    let conversations = sqlx::query_as::<_, Conversation>(
        "SELECT * FROM conversations WHERE project_id = ? ORDER BY updated_at DESC",
    )
    .bind(project_id)
    .fetch_all(state.db())
    .await?;
    let limit = limit.unwrap_or(40).clamp(1, 200);
    // 只注入会话索引与最后一条消息摘要，完整最近消息按需通过
    // domo_list_state(conversation_id=..., limit=...) 拉取，避免把全部会话历史重复塞进每轮上下文。
    let mut conversation_index = Vec::new();
    for conv in &conversations {
        if conv.kind == "dm" {
            if let Some(mid) = member_id {
                if conv.member_a_id.as_deref() != Some(mid) && conv.member_b_id.as_deref() != Some(mid) {
                    continue;
                }
            }
        }
        let message_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM messages WHERE conversation_id = ?",
        )
        .bind(&conv.id)
        .fetch_one(state.db())
        .await
        .unwrap_or(0);
        let last_message: Option<Message> = sqlx::query_as::<_, Message>(
            "SELECT * FROM messages WHERE conversation_id = ? ORDER BY created_at DESC, rowid DESC LIMIT 1",
        )
        .bind(&conv.id)
        .fetch_optional(state.db())
        .await?;
        let last_message_json = last_message.map(|m| {
            json!({
                "sender_type": m.sender_type,
                "sender_name": m.sender_name,
                "kind": m.kind,
                "title": m.title,
                "content_preview": truncate_chars(&m.content, 160),
                "created_at": m.created_at
            })
        });
        conversation_index.push(json!({
            "id": conv.id,
            "kind": conv.kind,
            "title": conv.title,
            "parent_id": conv.parent_id,
            "updated_at": conv.updated_at,
            "message_count": message_count,
            "last_message": last_message_json
        }));
    }
    const SNAPSHOT_MSG_MAX_CHARS: usize = 500;
    const SNAPSHOT_FOCUSED_TOTAL_CHARS: usize = 12_000;
    let focused_messages: Vec<Value> = if let Some(cid) = conversation_id {
        let msgs = sqlx::query_as::<_, Message>(
            "SELECT * FROM messages WHERE conversation_id = ? ORDER BY created_at DESC LIMIT ?",
        )
        .bind(cid)
        .bind(limit)
        .fetch_all(state.db())
        .await?;
        let mut selected: Vec<Value> = Vec::new();
        let mut used_chars = 0usize;
        // 从最新消息向前按预算选取，避免旧长消息（如历史拼接）把上下文撑爆（H4）。
        for m in msgs.iter() {
            let content = truncate_chars(&m.content, SNAPSHOT_MSG_MAX_CHARS);
            let cost = content.chars().count();
            if !selected.is_empty() && used_chars + cost > SNAPSHOT_FOCUSED_TOTAL_CHARS {
                break;
            }
            used_chars += cost;
            let original_chars = m.content.chars().count();
            selected.push(json!({
                "id": m.id,
                "sender_type": m.sender_type,
                "sender_name": m.sender_name,
                "kind": m.kind,
                "title": m.title,
                "content": content,
                "original_chars": original_chars,
                "truncated": original_chars > SNAPSHOT_MSG_MAX_CHARS,
                "refs": m.refs,
                "created_at": m.created_at
            }));
        }
        selected.reverse();
        selected
    } else {
        Vec::new()
    };
    Ok(json!({
        "now": now(),
        "project": {
            "id": project.id,
            "name": project.name,
            "goal": project.goal,
            "background": project.background,
            "expected_outcome": project.expected_outcome,
            "constraints": project.constraints,
            "workspace_path": project.workspace_path,
            "output_dir": project.output_dir_name(),
            "status": project.status,
            "delivery_submitted": project.delivery_submitted,
            "guardrails": project.guardrails,
            "budget_limit_usd": project.budget_limit_usd,
            "budget_used_usd": project.budget_used_usd,
            "team_name": project.team_name,
            "team_revision": project.team_revision,
        },
        "me": me.map(|m| json!({
            "id": m.id, "name": m.name, "title": m.title, "kind": m.kind, "role_key": m.role_key,
            "status": m.status
        })),
        "members": members.iter().map(|m| json!({
            "id": m.id, "name": m.name, "title": m.title, "kind": m.kind, "role_key": m.role_key,
            "status": m.status, "current_work": m.current_work
        })).collect::<Vec<_>>(),
        "work_items": work_items_payload,
        "artifacts": artifacts_payload,
        "decisions": decisions_payload,
        "memories": memories_payload,
        "memory_summary": memory_summary,
        "conversations": conversation_index,
        "focused_conversation_messages": focused_messages,
        "detail_hint": "本快照只保留索引与摘要：工作项/产物/决策完整内容按 id 调用 domo_list_state(work_item_id/artifact_id/decision_id=...)，某会话最近消息用 domo_list_state(conversation_id=..., limit=...)，工作区文件内容直接读取 path。",
        "guardrails_hint": "用户明确声明的把关规则必须遵守；对外副作用动作（推送、发布、部署、删除工作区外文件、付费等）默认需要用户确认。",
        "collab_tools_hint": "你有一个名为 domo_collab 的协作 MCP 工具集：domo_list_state, domo_send_message, domo_start_thread, domo_reply, domo_share_artifact, domo_update_work_item, domo_request_decision, domo_post_report, domo_update_memory, domo_request_approval。请通过这些工具完成协作动作。"
    }))
}

pub async fn find_member_by_token(state: &AppState, token: &str) -> Result<Member> {
    sqlx::query_as::<_, Member>("SELECT * FROM project_members WHERE token = ?")
        .bind(token)
        .fetch_one(state.db())
        .await
        .context("无效的成员令牌")
}

pub async fn resolve_member_target(
    state: &AppState,
    member: &Member,
    to: Option<&str>,
) -> Result<Conversation> {
    let members = list_members(state, &member.project_id).await?;
    let to_raw = to.unwrap_or("channel").trim();
    if to_raw.is_empty() || to_raw == "channel" || to_raw == "团队频道" || to_raw == "team" {
        return ensure_conversation(state, &member.project_id, "channel").await;
    }
    if to_raw == "assistant" || to_raw == "助理" || to_raw == "小助" {
        return ensure_conversation(state, &member.project_id, "assistant").await;
    }
    if let Some(conv) = sqlx::query_as::<_, Conversation>(
        "SELECT * FROM conversations WHERE project_id = ? AND (id = ? OR title = ?) ORDER BY updated_at DESC LIMIT 1",
    )
    .bind(&member.project_id)
    .bind(to_raw)
    .bind(to_raw)
    .fetch_optional(state.db())
    .await?
    {
        if conv.kind != "dm"
            || conv.member_a_id.as_deref() == Some(member.id.as_str())
            || conv.member_b_id.as_deref() == Some(member.id.as_str())
        {
            return Ok(conv);
        }
    }
    let needle = to_raw.trim_start_matches('@').to_lowercase();
    if let Some(other) = members.iter().find(|m| {
        m.id != member.id
            && (m.name.to_lowercase() == needle
                || m.title.to_lowercase() == needle
                || m.role_key.to_lowercase() == needle
                || (m.kind == "assistant" && (needle == "助理" || needle == "小助" || needle == "assistant")))
    }) {
        return find_or_create_dm(state, &member.project_id, &member.id, &other.id).await;
    }
    // fall back to channel
    ensure_conversation(state, &member.project_id, "channel").await
}

pub fn resolve_owner_name<'a>(members: &'a [Member], needle: &str) -> Option<&'a Member> {
    let n = needle.trim().trim_start_matches('@').to_lowercase();
    members.iter().find(|m| {
        m.id.to_lowercase() == n
            || m.name.to_lowercase() == n
            || m.title.to_lowercase() == n
            || m.role_key.to_lowercase() == n
    })
}

#[derive(Debug, Clone)]
pub struct ResolvedPrice {
    pub input_rate_usd_per_m: f64,
    pub output_rate_usd_per_m: f64,
    pub price_version: String,
}

/// 解析当前生效价格：模型精确覆盖优先，其次默认规则，最后内置 $3/$15 兜底。
/// 写入 usage 前解析并保存快照；修改价格表只影响之后的记录。
pub async fn resolve_price(state: &AppState, model: &str) -> ResolvedPrice {
    let model_trim = model.trim();
    let mut rule: Option<PriceRule> = None;
    if !model_trim.is_empty() {
        rule = sqlx::query_as::<_, PriceRule>("SELECT * FROM price_rules WHERE model = ? LIMIT 1")
            .bind(model_trim)
            .fetch_optional(state.db())
            .await
            .ok()
            .flatten();
    }
    if rule.is_none() {
        rule = sqlx::query_as::<_, PriceRule>(
            "SELECT * FROM price_rules WHERE model = '' LIMIT 1",
        )
        .fetch_optional(state.db())
        .await
        .ok()
        .flatten();
    }
    match rule {
        Some(r) if r.input_price_per_m.is_finite() && r.output_price_per_m.is_finite() => ResolvedPrice {
            input_rate_usd_per_m: r.input_price_per_m.max(0.0),
            output_rate_usd_per_m: r.output_price_per_m.max(0.0),
            price_version: format!("rule:{}", r.id),
        },
        _ => ResolvedPrice {
            input_rate_usd_per_m: 3.0,
            output_rate_usd_per_m: 15.0,
            price_version: "builtin_fixed_3_15".to_string(),
        },
    }
}

/// token 估算统一口径：字符数 / 4（至少 1）；历史数据不重算。
pub fn estimate_usage_tokens(char_count: usize) -> i64 {
    ((char_count / 4).max(1)) as i64
}

pub struct UsageWrite<'a> {
    pub project_id: &'a str,
    pub member_id: Option<&'a str>,
    pub member_name: &'a str,
    pub model: &'a str,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub source: &'a str,
    pub agent_profile_id: Option<&'a str>,
    pub agent_name: &'a str,
    pub role_key: &'a str,
    pub project_name_snapshot: &'a str,
    pub status: &'a str,
    pub duration_ms: i64,
    pub meta: Value,
}

pub struct UsageWritten {
    pub id: String,
    pub cost_usd: f64,
}

/// 写入一条 usage 记录并保存来源/Agent/费率/状态快照；不修改项目预算，由调用方按项目语义累加。
pub async fn write_usage(state: &AppState, input: UsageWrite<'_>) -> Result<UsageWritten> {
    let price = resolve_price(state, input.model).await;
    let cost_usd = input.input_tokens as f64 * price.input_rate_usd_per_m / 1_000_000.0
        + input.output_tokens as f64 * price.output_rate_usd_per_m / 1_000_000.0;
    let id = new_id("use");
    let ts = now();
    sqlx::query(
        "INSERT INTO usage (id, project_id, member_id, member_name, model, input_tokens, output_tokens, cost_usd, source, agent_profile_id, agent_name, role_key, project_name_snapshot, input_rate_usd_per_m, output_rate_usd_per_m, price_version, status, duration_ms, meta, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(input.project_id)
    .bind(input.member_id)
    .bind(input.member_name)
    .bind(input.model)
    .bind(input.input_tokens)
    .bind(input.output_tokens)
    .bind(cost_usd)
    .bind(input.source)
    .bind(input.agent_profile_id)
    .bind(input.agent_name)
    .bind(input.role_key)
    .bind(input.project_name_snapshot)
    .bind(price.input_rate_usd_per_m)
    .bind(price.output_rate_usd_per_m)
    .bind(&price.price_version)
    .bind(input.status)
    .bind(input.duration_ms)
    .bind(json_text(&input.meta))
    .bind(&ts)
    .execute(state.db())
    .await?;
    Ok(UsageWritten { id, cost_usd })
}

pub async fn get_usage_summary(state: &AppState, project_id: &str) -> Result<Value> {
    let rows: Vec<(String, i64, i64, f64)> = sqlx::query_as(
        "SELECT COALESCE(member_name, '未知'), COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0), COALESCE(SUM(cost_usd),0) FROM usage WHERE project_id = ? GROUP BY member_name ORDER BY 4 DESC",
    )
    .bind(project_id)
    .fetch_all(state.db())
    .await?;
    let mut by_member = Vec::new();
    let mut total_cost = 0.0;
    let mut total_in = 0i64;
    let mut total_out = 0i64;
    for (name, input, output, cost) in rows {
        total_cost += cost;
        total_in += input;
        total_out += output;
        by_member.push(json!({"member_name": name, "input_tokens": input, "output_tokens": output, "cost_usd": cost}));
    }
    Ok(json!({
        "total_cost_usd": total_cost,
        "total_input_tokens": total_in,
        "total_output_tokens": total_out,
        "by_member": by_member
    }))
}

pub async fn latest_team_revision(state: &AppState, team_id: &str) -> Result<i64> {
    let rev: Option<i64> = sqlx::query_scalar("SELECT revision FROM teams WHERE id = ?")
        .bind(team_id)
        .fetch_optional(state.db())
        .await?;
    Ok(rev.unwrap_or(1))
}

#[allow(dead_code)]
pub async fn rows_to_json(pool: &SqlitePool, sql: &str, project_id: &str) -> Result<Vec<Value>> {
    let rows = sqlx::query(sql).bind(project_id).fetch_all(pool).await?;
    let mut out = Vec::new();
    for r in rows {
        let mut obj = serde_json::Map::new();
        for (i, col) in r.columns().iter().enumerate() {
            let val: Option<String> = r.try_get(i).ok();
            obj.insert(col.name().to_string(), json!(val));
        }
        out.push(Value::Object(obj));
    }
    Ok(out)
}
