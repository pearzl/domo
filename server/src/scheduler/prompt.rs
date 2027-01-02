//! 成员轮次提示词拼装：模板位于 `server/prompts/scheduler/`，本模块只负责变量填充。

use serde_json::Value;

use super::truncate;
use crate::contracts::TriggerType;
use crate::models::{AgentProfile, InboxItem, Member, Project};
use crate::prompts;

pub(super) fn describe_trigger(trigger_type: &str) -> &'static str {
    match TriggerType::parse(trigger_type) {
        Some(TriggerType::ProjectCreated) => "项目刚刚创建",
        Some(TriggerType::UserMessage) => "用户发来新消息",
        Some(TriggerType::ChannelMessage) => "用户在团队频道发来消息",
        Some(TriggerType::ThreadMessage) => "用户在话题中发来消息",
        Some(TriggerType::Mention) => "有人在消息中提到了你",
        Some(TriggerType::Assigned) => "你被分派了工作项",
        Some(TriggerType::Reply) => "有人在话题中回复了你",
        Some(TriggerType::Dm) => "有人给你发了私聊",
        Some(TriggerType::Decision) => "有新的决策请求已生成卡片等待用户",
        Some(TriggerType::Approval) => "有新的审批请求已生成卡片等待用户",
        Some(TriggerType::DecisionResolved) => "用户已对决策做出选择",
        Some(TriggerType::ReportPosted) => "成员提交了汇报",
        Some(TriggerType::Blocked) => "有工作项被阻塞",
        Some(TriggerType::MemberStopped) => "有成员被停止",
        Some(TriggerType::MemberError) => "有成员执行失败",
        Some(TriggerType::Scheduled) => "定时任务触发",
        Some(TriggerType::StallCheck) => "项目长时间无新进展，请检查当前状态",
        None => "有一个协作触发事项",
    }
}

pub(super) fn payload_summary(item: &InboxItem) -> String {
    let p = &item.payload;
    if item.trigger_type == TriggerType::Scheduled.as_str() {
        let name = p
            .get("schedule_name")
            .and_then(|v| v.as_str())
            .unwrap_or("定时任务");
        let prompt = p.get("prompt").and_then(|v| v.as_str()).unwrap_or("");
        let manual = p
            .get("manual")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let source = if manual { "手动触发" } else { "定时触发" };
        return format!("[scheduled] {}「{}」：{}", source, name, truncate(prompt, 400));
    }
    if item.trigger_type == TriggerType::StallCheck.as_str() {
        let content = p
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("项目长时间没有新的进展");
        return format!("[stall_check] {}", truncate(content, 400));
    }
    let who = p
        .get("sender_name")
        .and_then(|v| v.as_str())
        .or_else(|| p.get("requested_by").and_then(|v| v.as_str()))
        .or_else(|| p.get("assigned_by").and_then(|v| v.as_str()))
        .or_else(|| p.get("member_name").and_then(|v| v.as_str()))
        .unwrap_or("");
    let text = p
        .get("content")
        .and_then(|v| v.as_str())
        .or_else(|| p.get("goal").and_then(|v| v.as_str()))
        .or_else(|| p.get("title").and_then(|v| v.as_str()))
        .or_else(|| p.get("note").and_then(|v| v.as_str()))
        .unwrap_or("");
    let extra = if item.trigger_type == TriggerType::DecisionResolved.as_str() {
        let label = p.get("chosen_label").and_then(|v| v.as_str()).unwrap_or("");
        let title = p.get("title").and_then(|v| v.as_str()).unwrap_or("");
        format!("「{}」→ {}", title, label)
    } else {
        String::new()
    };
    let body = if !extra.is_empty() { extra } else { text.to_string() };
    if who.is_empty() {
        format!("[{}] {}", item.trigger_type, truncate(&body, 400))
    } else {
        format!("[{}] {}：{}", item.trigger_type, who, truncate(&body, 400))
    }
}

/// 角色显式选择的模型优先；若角色模型为空或已被 Agent 禁用，则回落到 Agent 默认模型
/// （默认模型也被禁用时取首个启用模型；Agent 未上报模型列表时保持原行为）。
pub(super) fn resolve_member_model(member: &Member, profile: &AgentProfile) -> String {
    let detected = profile.detected_models();
    let enabled = profile.enabled_models();
    let role_model = member.model.trim();
    if !role_model.is_empty() && (detected.is_empty() || enabled.iter().any(|m| m == role_model)) {
        return role_model.to_string();
    }
    let default_model = profile.default_model.trim();
    if detected.is_empty() {
        return if default_model.is_empty() {
            role_model.to_string()
        } else {
            default_model.to_string()
        };
    }
    if !default_model.is_empty() && enabled.iter().any(|m| m == default_model) {
        return default_model.to_string();
    }
    if !default_model.is_empty() || !role_model.is_empty() {
        return enabled.first().cloned().unwrap_or_default();
    }
    String::new()
}

fn joined_list(value: &Value, fallback: &str) -> String {
    let text = value
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>()
                .join("、")
        })
        .unwrap_or_default();
    if text.is_empty() {
        fallback.to_string()
    } else {
        text
    }
}

pub(super) fn build_instructions(
    project: &Project,
    member: &Member,
    profile: &AgentProfile,
    items: &[InboxItem],
    context_path: &str,
) -> String {
    let is_assistant = member.is_assistant();
    let kind_label = if is_assistant { "团队助理" } else { "团队成员" };
    let conventions = project
        .team_snapshot
        .get("conventions")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let team_knowledge = project
        .team_snapshot
        .get("knowledge")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let guardrails = if project.guardrails.trim().is_empty() {
        "用户未额外声明把关规则。默认安全边界：项目工作区内的常规读写和本地执行由团队自主完成；对外产生副作用的动作（推送远端、合并发布、部署上线、对外发消息、付费、删除工作区外文件等）必须通过 domo_request_approval 或 domo_request_decision 请用户确认；超出预算、改变已确认目标或验收标准的事项必须回到用户。".to_string()
    } else {
        project.guardrails.clone()
    };
    let mut triggers = String::new();
    for item in items {
        triggers.push_str(&format!(
            "- {}：{}\n",
            describe_trigger(&item.trigger_type),
            payload_summary(item)
        ));
    }
    let out_dir = project.output_dir_name();
    let skills_text = joined_list(&member.skills, "未配置");
    let mcp_text = joined_list(&member.mcp, "未配置");
    let is_scheduled = items
        .iter()
        .any(|i| i.trigger_type == TriggerType::Scheduled.as_str());
    let scheduled_guide = if !is_assistant && is_scheduled {
        prompts::SCHEDULED_GUIDE.to_string()
    } else {
        String::new()
    };
    let is_stall_check = items
        .iter()
        .any(|i| i.trigger_type == TriggerType::StallCheck.as_str());
    let stall_check_guide = if is_assistant && is_stall_check {
        prompts::STALL_CHECK_GUIDE.to_string()
    } else {
        String::new()
    };
    let role_guide = if is_assistant {
        prompts::render(prompts::ASSISTANT_GUIDE, &[("out_dir", &out_dir)])
    } else {
        prompts::render(prompts::MEMBER_GUIDE, &[("out_dir", &out_dir)])
    };
    let closing = if is_assistant {
        prompts::CLOSING_ASSISTANT
    } else if is_scheduled {
        prompts::CLOSING_SCHEDULED_MEMBER
    } else {
        prompts::CLOSING_MEMBER
    };
    let model = resolve_member_model(member, profile);
    let budget_used = format!("{:.4}", project.budget_used_usd);
    let budget_limit = format!("{:.4}", project.budget_limit_usd);
    prompts::render(
        prompts::SCHEDULER_INSTRUCTIONS,
        &[
            ("project_name", &project.name),
            ("member_name", &member.name),
            ("member_title", &member.title),
            ("kind_label", kind_label),
            ("role_key", &member.role_key),
            ("agent_name", &profile.name),
            ("model", &model),
            ("description", &member.description),
            ("responsibilities", &member.responsibilities),
            ("working_style", &member.working_style),
            ("knowledge", &member.knowledge),
            ("skills", &skills_text),
            ("mcp", &mcp_text),
            ("conventions", conventions),
            ("team_knowledge", team_knowledge),
            ("project_goal", &project.goal),
            ("project_background", &project.background),
            ("project_expected_outcome", &project.expected_outcome),
            ("project_constraints", &project.constraints),
            ("workspace_path", &project.workspace_path),
            ("out_dir", &out_dir),
            ("guardrails", &guardrails),
            ("budget_used", &budget_used),
            ("budget_limit", &budget_limit),
            ("role_guide", &role_guide),
            ("triggers", &triggers),
            ("scheduled_guide", &scheduled_guide),
            ("stall_check_guide", &stall_check_guide),
            ("context_path", context_path),
            ("closing", closing),
        ],
    )
}

pub(super) fn build_prompt(
    project: &Project,
    member: &Member,
    items: &[InboxItem],
    context_path: &str,
) -> String {
    let mut triggers = String::new();
    for item in items {
        triggers.push_str(&format!("- {}\n", payload_summary(item)));
    }
    let out_dir = project.output_dir_name();
    let is_assistant = member.is_assistant();
    let is_scheduled = items
        .iter()
        .any(|i| i.trigger_type == TriggerType::Scheduled.as_str());
    let closing = if is_assistant {
        prompts::PROMPT_CLOSING_ASSISTANT
    } else if is_scheduled {
        prompts::PROMPT_CLOSING_SCHEDULED
    } else {
        prompts::PROMPT_CLOSING_MEMBER
    };
    prompts::render(
        prompts::SCHEDULER_PROMPT,
        &[
            ("project_name", &project.name),
            ("member_name", &member.name),
            ("member_title", &member.title),
            ("triggers", &triggers),
            ("workspace_path", &project.workspace_path),
            ("out_dir", &out_dir),
            ("context_path", context_path),
            ("closing", closing),
        ],
    )
}
