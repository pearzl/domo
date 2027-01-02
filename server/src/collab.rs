use std::path::{Component, Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{Column, Row, SqlitePool};

use crate::models::*;
use crate::state::AppState;

mod memory;
mod snapshot;

pub use memory::{
    add_memory_with_hints, add_team_memory_with_hints, get_memory, select_memory_injection,
    update_memory, MemoryPatch,
};
pub use snapshot::build_state_snapshot;

fn is_progress_event(event_type: &str, data: &Value) -> bool {
    // 定时任务自身的触发/配置/无变化抑制事件不代表项目进展，不刷新无进展计时。
    if matches!(
        event_type,
        "schedule.created"
            | "schedule.updated"
            | "schedule.deleted"
            | "schedule.triggered"
            | "member.scheduled_output_suppressed"
            | "member.turn_anomaly"
    ) {
        return false;
    }
    // 纯定时任务轮次的收尾/失败事件同样不计入项目进展。
    if matches!(
        event_type,
        "member.turn_done"
            | "member.turn_failed"
            | "member.error"
            | "member.turn_recovered"
            | "member.cancelled"
    ) {
        if let Some(triggers) = data.get("triggers").and_then(|v| v.as_array()) {
            if !triggers.is_empty()
                && triggers
                    .iter()
                    .all(|t| t.as_str() == Some("scheduled"))
            {
                return false;
            }
        }
    }
    true
}

pub async fn emit_event(
    state: &AppState,
    project_id: Option<&str>,
    member_id: Option<&str>,
    event_type: &str,
    summary: &str,
    data: Value,
) {
    if !crate::contracts::is_known_event_type(event_type) {
        tracing::warn!(event_type, "事件类型未登记在 contracts/domo-contracts.json 中");
    }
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
        if let Some(pid) = project_id {
            if is_progress_event(event_type, &data) {
                state.touch_project_progress(pid);
            }
        }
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

fn work_item_status_label(status: &str) -> &'static str {
    match status {
        "in_progress" => "进行中",
        "blocked" => "阻塞",
        "done" => "已完成",
        "cancelled" => "已取消",
        _ => "待办",
    }
}

/// 成员视图：展示真实运行状态，并附上 AI 在计划中声明的事项，不做额外状态推导。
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
        if !tasks.is_empty() && m.status != "working" {
            let titles: Vec<String> = tasks
                .iter()
                .take(3)
                .map(|w| format!("{}（{}）", w.title, work_item_status_label(&w.status)))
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
        v["active_tasks"] = json!(tasks
            .iter()
            .take(5)
            .map(|w| json!({
                "id": w.id,
                "title": w.title,
                "status": w.status
            }))
            .collect::<Vec<_>>());
        if let Some(wait) = state.quota_wait(&m.id) {
            v["quota_wait"] = json!(wait);
        }
        if let Some(wait) = state.recovery_wait(&m.id) {
            v["recovery_wait"] = json!(wait);
        }
        let latest_trace: Option<(String, String, String, String)> = sqlx::query_as(
            "SELECT turn_id, kind, summary, ts FROM member_turn_events \
             WHERE project_id = ? AND member_id = ? ORDER BY id DESC LIMIT 1",
        )
        .bind(project_id)
        .bind(&m.id)
        .fetch_optional(state.db())
        .await?;
        if let Some((turn_id, kind, summary, ts)) = latest_trace {
            v["latest_trace"] = json!({
                "turn_id": turn_id,
                "kind": kind,
                "summary": summary,
                "ts": ts,
            });
        } else {
            v["latest_trace"] = Value::Null;
        }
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
    let statuses: Option<(String, String, bool, Option<String>)> = sqlx::query_as(
        "SELECT p.status, m.status, p.delivery_submitted, p.accepted_at FROM projects p JOIN project_members m ON m.project_id = p.id WHERE p.id = ? AND m.id = ?",
    )
    .bind(project_id)
    .bind(member_id)
    .fetch_optional(state.db())
    .await?;
    let Some((project_status, member_status, delivery_submitted, accepted_at)) = statuses else {
        return Ok(false);
    };
    // 暂停中的项目仍可把消息/触发保留在 pending inbox 中，待恢复（或调整预算自动恢复）后继续处理；归档项目不再入队。
    if (project_status != "active" && project_status != "paused")
        || member_status == "paused"
        || member_status == "stopped"
    {
        return Ok(false);
    }
    // 已交付待验收/已验收项目冻结后台协作：只允许用户明确发起的消息唤醒助理，不再产生定时任务或成员链路触发。
    if (delivery_submitted || accepted_at.is_some()) && trigger_type != "user_message" {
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

pub(super) async fn touch_project(state: &AppState, project_id: &str) {
    let ts = now();
    let _ = sqlx::query("UPDATE projects SET last_activity_at = ?, updated_at = ? WHERE id = ?")
        .bind(&ts)
        .bind(&ts)
        .bind(project_id)
        .execute(state.db())
        .await;
    state.touch_project_progress(project_id);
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
    // 助理正在处理上一轮时，用户新发的消息先进入 inbox 队列暂存，等当前轮回复交付后、
    // 下一轮启动前再写入对话，避免用户消息插到上一轮回复前面、打断视觉上的来回顺序。
    if let Ok(assistant) = assistant_member(state, project_id).await {
        let running = state
            .inner
            .running_members
            .lock()
            .contains_key(&assistant.id);
        if running {
            let message_id = new_id("msg");
            let ts = now();
            let payload = json!({
                "message_id": message_id,
                "conversation_id": assistant_conv.id,
                "conversation_kind": assistant_conv.kind,
                "conversation_title": assistant_conv.title,
                "sender_name": "我",
                "sender_type": "user",
                "content": content,
                "title": null,
                "refs": {},
            });
            if enqueue_inbox(
                state,
                project_id,
                &assistant.id,
                "user_message",
                None,
                Some(&assistant_conv.id),
                payload,
                0,
            )
            .await?
            {
                state.broadcast(
                    Some(project_id),
                    "message",
                    json!({
                        "message_id": message_id,
                        "conversation_id": assistant_conv.id,
                        "queued": true,
                    }),
                );
                return Ok(Message {
                    id: message_id,
                    project_id: project_id.to_string(),
                    conversation_id: assistant_conv.id,
                    sender_type: "user".to_string(),
                    sender_member_id: None,
                    sender_name: "我".to_string(),
                    kind: "chat".to_string(),
                    title: None,
                    content: content.to_string(),
                    refs: json!({}),
                    mentions: json!([]),
                    created_at: ts,
                });
            }
        }
    }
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

/// 把助理上一轮处理期间暂存的用户消息写入对话。调用方应在下一轮助理构建状态快照前调用，
/// 保证这批消息按顺序出现在上一轮助理回复之后，并被下一轮一起看见。
pub async fn release_queued_user_messages(
    state: &AppState,
    project_id: &str,
    assistant_id: &str,
) -> Result<usize> {
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT id, payload, conversation_id FROM inbox \
         WHERE project_id = ? AND member_id = ? AND trigger_type = 'user_message' \
           AND source_message_id IS NULL AND status IN ('pending', 'processing') \
         ORDER BY created_at ASC, rowid ASC",
    )
    .bind(project_id)
    .bind(assistant_id)
    .fetch_all(state.db())
    .await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let base = chrono::Utc::now();
    let mut released = 0usize;
    for (idx, (inbox_id, payload_raw, conv_id)) in rows.into_iter().enumerate() {
        let mut payload: Value = serde_json::from_str(&payload_raw).unwrap_or_else(|_| json!({}));
        let Some(content) = payload
            .get("content")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        let message_id = payload
            .get("message_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| new_id("msg"));
        let conversation_id = payload
            .get("conversation_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(conv_id)
            .unwrap_or_default();
        if conversation_id.is_empty() {
            continue;
        }
        let created_at = (base + chrono::Duration::milliseconds(idx as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let inserted = sqlx::query(
            "INSERT OR IGNORE INTO messages (id, project_id, conversation_id, sender_type, sender_member_id, sender_name, kind, title, content, refs, mentions, created_at) \
             VALUES (?, ?, ?, 'user', NULL, '我', 'chat', NULL, ?, '{}', '[]', ?)",
        )
        .bind(&message_id)
        .bind(project_id)
        .bind(&conversation_id)
        .bind(&content)
        .bind(&created_at)
        .execute(state.db())
        .await?;
        if inserted.rows_affected() > 0 {
            let _ = sqlx::query("UPDATE conversations SET updated_at = ? WHERE id = ?")
                .bind(&created_at)
                .bind(&conversation_id)
                .execute(state.db())
                .await;
            touch_project(state, project_id).await;
            state.broadcast(
                Some(project_id),
                "message",
                json!({ "message_id": message_id, "conversation_id": conversation_id }),
            );
        }
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("message_id".to_string(), json!(message_id));
        }
        let _ = sqlx::query("UPDATE inbox SET source_message_id = ?, payload = ? WHERE id = ?")
            .bind(&message_id)
            .bind(payload.to_string())
            .bind(&inbox_id)
            .execute(state.db())
            .await;
        released += 1;
    }
    Ok(released)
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

pub(super) fn truncate_chars(s: &str, max: usize) -> String {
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
    state.touch_project_progress(&project.id);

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
    let kind = crate::contracts::DecisionKind::parse(kind)
        .ok_or_else(|| anyhow!("无效的决策类型：{kind}（仅支持 decision / approval）"))?
        .as_str();
    let title = title.trim();
    if title.is_empty() {
        return Err(anyhow!("决策标题不能为空"));
    }
    let background = background.trim();
    if background.is_empty() {
        return Err(anyhow!("决策背景不能为空，请写清问题、方案与影响"));
    }
    let raw_options = options
        .as_array()
        .ok_or_else(|| anyhow!("options 必须是选项数组，且至少提供 2 个选项"))?;
    if raw_options.len() < 2 {
        return Err(anyhow!(
            "options 至少需要 2 个选项（当前 {} 个），请补充可选项及其影响后重试",
            raw_options.len()
        ));
    }
    for (idx, option) in raw_options.iter().enumerate() {
        let label = match option {
            Value::String(text) => text.trim(),
            Value::Object(obj) => obj
                .get("label")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or(""),
            _ => "",
        };
        if label.is_empty() {
            return Err(anyhow!(
                "options[{}] 缺少非空的 label，请为每个选项填写清晰名称",
                idx
            ));
        }
    }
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
    if let Some(raw_status) = status.as_deref() {
        if crate::contracts::WorkItemStatus::parse(raw_status.trim()).is_none() {
            return Err(anyhow!(
                "无效的工作项状态：{raw_status}（仅支持 todo / in_progress / blocked / done / cancelled）"
            ));
        }
    }
    let priority = input.get("priority").and_then(|v| v.as_str()).map(|s| s.to_string());
    if let Some(raw_priority) = priority.as_deref() {
        if crate::contracts::WorkItemPriority::parse(raw_priority.trim()).is_none() {
            return Err(anyhow!(
                "无效的工作项优先级：{raw_priority}（仅支持 low / normal / high / urgent）"
            ));
        }
    }
    let note = input.get("note").and_then(|v| v.as_str()).map(|s| s.to_string());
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
        if new_status == "blocked" && new_note.trim().is_empty() {
            return Err(anyhow!(
                "工作项标记为 blocked 时必须在 note 中写明具体阻塞原因"
            ));
        }
        sqlx::query(
            "UPDATE work_items SET title = ?, description = ?, status = ?, owner_member_id = ?, priority = ?, note = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&new_title)
        .bind(&new_desc)
        .bind(&new_status)
        .bind(&new_owner)
        .bind(&new_priority)
        .bind(&new_note)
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
        if new_status == "blocked" && new_note.trim().is_empty() {
            return Err(anyhow!(
                "工作项标记为 blocked 时必须在 note 中写明具体阻塞原因"
            ));
        }
        sqlx::query(
            "INSERT INTO work_items (id, project_id, title, description, status, owner_member_id, priority, note, created_by, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&new_id_val)
        .bind(&project_id)
        .bind(&title)
        .bind(&new_desc)
        .bind(&new_status)
        .bind(&new_owner)
        .bind(&new_priority)
        .bind(&new_note)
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
            "status": item_id.status
        }),
    )
    .await;
    state.broadcast(Some(&project_id), "work_item", json!({"work_item_id": item_id.id}));
    Ok(item_id)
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
        sqlx::query("UPDATE projects SET delivery_submitted = 1, accepted_at = NULL, updated_at = ?, last_activity_at = ? WHERE id = ?")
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
        if let Err(error) = freeze_project_for_delivery(state, &project_id).await {
            tracing::warn!("冻结交付项目后台任务失败: {error:#}");
        }
        state.broadcast(
            Some(&project_id),
            "project",
            json!({"delivery_submitted": true, "accepted_at": null}),
        );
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

/// 交付提交后冻结后台自动工作：
/// - 自动暂停已启用的定时任务（记录 auto_paused，退回修改时可恢复）；
/// - 取消所有尚未执行的内部触发，只保留用户显式消息；
/// - 中止正在执行的纯定时任务轮次，避免交付后继续消耗 Agent。
pub async fn freeze_project_for_delivery(state: &AppState, project_id: &str) -> Result<()> {
    let ts = now();
    sqlx::query(
        "UPDATE schedules SET enabled = 0, auto_paused = 1, updated_at = ? WHERE project_id = ? AND enabled = 1",
    )
    .bind(&ts)
    .bind(project_id)
    .execute(state.db())
    .await?;
    sqlx::query(
        "UPDATE inbox SET status = 'cancelled' WHERE project_id = ? AND status = 'pending' AND trigger_type <> 'user_message'",
    )
    .bind(project_id)
    .execute(state.db())
    .await?;
    // 交付冻结后取消等待中的额度/异常自动续跑（排队事项已按冻结规则处理）。
    state.clear_project_quota_waits(project_id);
    state.clear_project_recovery_waits(project_id);
    let scheduled_members: Vec<(String,)> = sqlx::query_as(
        "SELECT member_id FROM inbox
         WHERE project_id = ? AND status = 'processing'
         GROUP BY member_id
         HAVING SUM(CASE WHEN trigger_type <> 'scheduled' THEN 1 ELSE 0 END) = 0",
    )
    .bind(project_id)
    .fetch_all(state.db())
    .await?;
    let tokens = {
        let cancels = state.inner.cancels.lock();
        scheduled_members
            .iter()
            .filter_map(|(member_id,)| cancels.get(member_id).cloned())
            .collect::<Vec<_>>()
    };
    for token in tokens {
        token.cancel();
    }
    state.broadcast(Some(project_id), "schedule", json!({"changed": "delivery_frozen"}));
    state.broadcast(Some(project_id), "inbox", json!({"changed": "delivery_frozen"}));
    Ok(())
}

/// 退回修改时恢复交付冻结期间自动暂停的定时任务；已过期的一次性任务不补触发。
pub async fn restore_delivery_paused_schedules(state: &AppState, project_id: &str) -> Result<()> {
    let now_utc = chrono::Utc::now();
    let now_ts = crate::schedule::format_ts(now_utc);
    let paused: Vec<(String, String, i64, String, String)> = sqlx::query_as(
        "SELECT id, schedule_type, interval_minutes, daily_time, next_run_at
         FROM schedules WHERE project_id = ? AND auto_paused = 1",
    )
    .bind(project_id)
    .fetch_all(state.db())
    .await?;
    for (id, schedule_type, interval_minutes, daily_time, next_run_at) in paused {
        let restore = if schedule_type == "once" {
            chrono::DateTime::parse_from_rfc3339(&next_run_at)
                .map(|dt| dt.with_timezone(&chrono::Utc) > now_utc)
                .unwrap_or(false)
        } else {
            true
        };
        if restore {
            let next_ts = if schedule_type == "once" {
                next_run_at
            } else {
                crate::schedule::compute_next_run(
                    &schedule_type,
                    interval_minutes,
                    &daily_time,
                    now_utc,
                )
                .map(crate::schedule::format_ts)
                .unwrap_or_else(|_| now_ts.clone())
            };
            sqlx::query(
                "UPDATE schedules SET enabled = 1, auto_paused = 0, next_run_at = ?, updated_at = ? WHERE id = ?",
            )
            .bind(&next_ts)
            .bind(&now_ts)
            .bind(&id)
            .execute(state.db())
            .await?;
        } else {
            sqlx::query("UPDATE schedules SET auto_paused = 0, updated_at = ? WHERE id = ?")
                .bind(&now_ts)
                .bind(&id)
                .execute(state.db())
                .await?;
        }
    }
    state.broadcast(Some(project_id), "schedule", json!({"changed": "delivery_restored"}));
    Ok(())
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
