use anyhow::Result;
use serde_json::{json, Value};

use super::memory::{
    memory_full_item, select_memory_injection, MEMORY_INJECT_MAX_CHARS, MEMORY_INJECT_MAX_ITEMS,
};
use super::{get_project, list_members, truncate_chars};
use crate::models::*;
use crate::state::AppState;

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
        "collab_tools_hint": "你有一个名为 domo_collab 的协作 MCP 工具集：domo_list_state, domo_send_message, domo_start_thread, domo_reply, domo_dm, domo_share_artifact, domo_update_work_item, domo_schedule_wake, domo_request_decision, domo_post_report, domo_update_memory, domo_request_approval。请通过这些工具完成协作动作。"
    }))
}

