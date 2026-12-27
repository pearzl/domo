use serde_json::json;

use super::{env_limit, truncate};
use crate::collab;
use crate::models::{InboxItem, Member, Project};
use crate::state::AppState;

const USER_FACING_TRIGGERS: &[&str] = &[
    "project_created",
    "user_message",
    "channel_message",
    "thread_message",
    "decision_resolved",
];

/// 明确表示“仅内部留档/无需打扰用户”的强占位标记；命中即可抑制自动交付。
const SILENT_PLACEHOLDER_STRONG_MARKERS: &[&str] = &[
    "内部进展已归档",
    "无需向用户",
    "无需再次汇报",
    "无需向用户汇报",
    "无需向用户播报",
    "无需向用户同步",
    "保持静默",
    "仅内部协调",
    "内部超时恢复",
    "本轮无新增",
    "无新增需你",
    "无新增需用户",
    "无新增用户待办",
    "无新增待办",
    "已归档，无需",
];

/// 较弱的占位标记：只有不包含交付/待办/行动信号时才按占位话术处理。
const SILENT_PLACEHOLDER_WEAK_MARKERS: &[&str] = &[
    "无需你操作",
    "无需用户操作",
    "无需操作",
    "无需你处理",
    "无需用户处理",
    "无需你介入",
    "无需介入",
];

const SILENT_PLACEHOLDER_ACTION_HINTS: &[&str] = &[
    "完成",
    "交付",
    "产物",
    "结果",
    "需要你",
    "请你",
    "决策",
    "审批",
    "风险",
    "失败",
    "阻塞",
    "选择",
];

fn has_user_facing_trigger(items: &[InboxItem]) -> bool {
    items
        .iter()
        .any(|i| USER_FACING_TRIGGERS.contains(&i.trigger_type.as_str()))
}

pub(super) fn is_scheduled_only(items: &[InboxItem]) -> bool {
    !items.is_empty()
        && items
            .iter()
            .all(|i| i.trigger_type == crate::contracts::TriggerType::Scheduled.as_str())
}

/// 本轮轮次期间成员实际产生的副作用（状态优先判定静默/重复回复，避免依赖中文措辞）。
#[derive(Debug, Default, Clone, Copy)]
struct TurnEffects {
    messages: i64,
    decisions: i64,
    artifacts: i64,
    work_items: i64,
}

impl TurnEffects {
    fn any(&self) -> bool {
        self.messages > 0 || self.decisions > 0 || self.artifacts > 0 || self.work_items > 0
    }

    fn summary(&self) -> serde_json::Value {
        json!({
            "messages": self.messages,
            "decisions": self.decisions,
            "artifacts": self.artifacts,
            "work_items": self.work_items,
        })
    }
}

async fn turn_effects(
    state: &AppState,
    project_id: &str,
    member_id: &str,
    started_ts: &str,
) -> TurnEffects {
    let messages: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM messages WHERE project_id = ? AND sender_member_id = ? AND created_at >= ?",
    )
    .bind(project_id)
    .bind(member_id)
    .bind(started_ts)
    .fetch_one(state.db())
    .await
    .unwrap_or(0);
    let decisions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM decisions WHERE project_id = ? AND created_by_member_id = ? AND created_at >= ?",
    )
    .bind(project_id)
    .bind(member_id)
    .bind(started_ts)
    .fetch_one(state.db())
    .await
    .unwrap_or(0);
    let artifacts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM artifacts WHERE project_id = ? AND member_id = ? AND updated_at >= ?",
    )
    .bind(project_id)
    .bind(member_id)
    .bind(started_ts)
    .fetch_one(state.db())
    .await
    .unwrap_or(0);
    let work_items: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM events WHERE project_id = ? AND member_id = ? AND event_type = 'work_item.updated' AND created_at >= ?",
    )
    .bind(project_id)
    .bind(member_id)
    .bind(started_ts)
    .fetch_one(state.db())
    .await
    .unwrap_or(0);
    TurnEffects {
        messages,
        decisions,
        artifacts,
        work_items,
    }
}

/// 定时任务轮次中，成员若只输出“无变化 / 一切正常”之类的简短结论，不应发到团队频道。
pub(crate) fn is_scheduled_idle_output(output: &str) -> bool {
    let raw = output.trim();
    if raw.is_empty() || raw.chars().count() > 60 {
        return false;
    }
    let trimmed = raw.trim_matches(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '。' | '，' | ',' | '；' | ';' | '！' | '!' | '：' | ':'
            )
    });
    if trimmed.is_empty() {
        return false;
    }
    const IDLE_PHRASES: &[&str] = &[
        "无变化",
        "无新变化",
        "暂无变化",
        "暂无新变化",
        "没有新变化",
        "没有变化",
        "未发现新变化",
        "未发现新情况",
        "一切正常",
        "无需处理",
        "无新增",
        "暂无新增",
        "没有新增",
        "没有需要处理",
        "无新增需要处理",
        "没有新增需要处理",
    ];
    if IDLE_PHRASES.contains(&trimmed) {
        return true;
    }
    let mut rest = trimmed;
    for prefix in [
        "巡检结果",
        "检查结果",
        "本次巡检",
        "本轮巡检",
        "定时巡检",
        "定时任务",
        "巡检",
    ] {
        if let Some(stripped) = rest.strip_prefix(prefix) {
            rest = stripped.trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, '：' | ':' | ',' | '，' | '—' | '-')
            });
            break;
        }
    }
    fn trim_tail(tail: &str) -> &str {
        tail.trim_matches(|c: char| {
            c.is_whitespace()
                || matches!(c, '。' | '，' | ',' | '；' | ';' | '！' | '!' | '：' | ':')
        })
    }
    for phrase in IDLE_PHRASES {
        if let Some(tail) = rest.strip_prefix(phrase) {
            let tail = trim_tail(tail);
            if tail.is_empty()
                || ((tail.starts_with('（') && tail.ends_with('）'))
                    || (tail.starts_with('(') && tail.ends_with(')')))
            {
                return true;
            }
        }
    }
    false
}

/// 判断助理本轮最终输出是否只是「内部进展已归档 / 本轮无需你操作 / 保持静默」类占位话术。
///
/// 仅在没有用户直接触发的轮次中生效（成员汇报、成员私聊、member_error、阻塞等内部事件），
/// 避免误吞用户明确提问或拍板时的正常回复。
pub(crate) fn is_silent_placeholder_output(items: &[InboxItem], output: &str) -> bool {
    if has_user_facing_trigger(items) {
        return false;
    }
    let text = output.trim();
    if text.is_empty() || text.chars().count() > 160 {
        return false;
    }
    if SILENT_PLACEHOLDER_STRONG_MARKERS
        .iter()
        .any(|marker| text.contains(marker))
    {
        return true;
    }
    SILENT_PLACEHOLDER_WEAK_MARKERS
        .iter()
        .any(|marker| text.contains(marker))
        && !SILENT_PLACEHOLDER_ACTION_HINTS
            .iter()
            .any(|hint| text.contains(hint))
}

pub(super) async fn deliver_final_output(
    state: &AppState,
    project: &Project,
    member: &Member,
    items: &[InboxItem],
    started_ts: &str,
    output: &str,
) {
    if member.kind == "assistant" {
        if is_silent_placeholder_output(items, output) {
            let _ = collab::emit_event(
                state,
                Some(&project.id),
                Some(&member.id),
                "assistant.reply_suppressed",
                "小助本轮无可汇报内容，占位回复已抑制",
                json!({
                    "preview": truncate(output.trim(), 120),
                    "output_chars": output.trim().chars().count(),
                    "triggers": items.iter().map(|i| i.trigger_type.clone()).collect::<Vec<_>>(),
                }),
            )
            .await;
            return;
        }
        if let Ok(conv) = collab::ensure_conversation(state, &project.id, "assistant").await {
            // H3 同轮去重：本轮小助已通过工具向用户会话发过消息，则不再自动追加第二条。
            let posted: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM messages WHERE project_id = ? AND conversation_id = ? AND sender_member_id = ? AND kind = 'chat' AND created_at >= ?",
            )
            .bind(&project.id)
            .bind(&conv.id)
            .bind(&member.id)
            .bind(started_ts)
            .fetch_one(state.db())
            .await
            .unwrap_or(0);
            if posted > 0 {
                let _ = collab::emit_event(
                    state,
                    Some(&project.id),
                    Some(&member.id),
                    "assistant.reply_deduped",
                    "小助本轮已通过工具回复用户，跳过自动交付",
                    json!({ "posted": posted, "output_chars": output.chars().count() }),
                )
                .await;
                return;
            }
            let limit = collab::assistant_reply_limit();
            let (content, refs) =
                collab::gate_reply(state, project, member, output, limit, "assistant.reply_trimmed").await;
            let _ = collab::post_message(
                state,
                collab::NewMessage {
                    project_id: project.id.clone(),
                    conversation_id: conv.id,
                    sender_type: "member".to_string(),
                    sender_member_id: Some(member.id.clone()),
                    sender_name: Some(member.name.clone()),
                    kind: "chat".to_string(),
                    title: None,
                    content,
                    mentions: None,
                    refs: Some(refs),
                    allow_triggers: false,
                },
            )
            .await;
        }
        return;
    }
    if is_scheduled_only(items) {
        let effects = turn_effects(state, &project.id, &member.id, started_ts).await;
        // 状态优先：本轮定时检查没有产生任何实际动作（消息/决策/产物/工作项变更）时直接静默；
        // 文本短语识别 only 作为兜底，用于有动作但输出“无变化”类占位话术的情况。
        let reason = if !effects.any() {
            Some("no_effects")
        } else if is_scheduled_idle_output(output) {
            Some("idle_phrase_fallback")
        } else {
            None
        };
        if let Some(reason) = reason {
            let _ = collab::emit_event(
                state,
                Some(&project.id),
                Some(&member.id),
                "member.scheduled_output_suppressed",
                &format!("{} 本轮定时检查无新变化，回复已抑制", member.name),
                json!({
                    "reason": reason,
                    "effects": effects.summary(),
                    "preview": truncate(output.trim(), 120),
                    "output_chars": output.trim().chars().count(),
                    "triggers": items.iter().map(|i| i.trigger_type.clone()).collect::<Vec<_>>(),
                }),
            )
            .await;
            return;
        }
    }
    let posted: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM messages WHERE project_id = ? AND sender_member_id = ? AND created_at >= ?",
    )
    .bind(&project.id)
    .bind(&member.id)
    .bind(started_ts)
    .fetch_one(state.db())
    .await
    .unwrap_or(0);
    if posted > 0 {
        return;
    }
    let mut target_conv = None;
    for cid in items.iter().rev().filter_map(|i| i.conversation_id.clone()) {
        if let Ok(conv) = collab::get_conversation(state, &cid).await {
            if conv.kind == "dm" || conv.kind == "thread" {
                target_conv = Some(conv);
                break;
            }
        }
    }
    let conv_id = match target_conv {
        Some(conv) => conv.id,
        None => match collab::ensure_conversation(state, &project.id, "channel").await {
            Ok(conv) => conv.id,
            Err(_) => return,
        },
    };
    let limit = env_limit("DOMO_MEMBER_REPLY_MAX_CHARS", 2000);
    let (content, refs) =
        collab::gate_reply(state, project, member, output, limit, "member.reply_trimmed").await;
    let _ = collab::post_message(
        state,
        collab::NewMessage {
            project_id: project.id.clone(),
            conversation_id: conv_id,
            sender_type: "member".to_string(),
            sender_member_id: Some(member.id.clone()),
            sender_name: Some(member.name.clone()),
            kind: "chat".to_string(),
            title: None,
            content,
            mentions: None,
            refs: Some(refs),
            allow_triggers: false,
        },
    )
    .await;
}

