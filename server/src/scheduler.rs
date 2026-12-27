use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_client_protocol::v1::schema::{SessionNotification, SessionUpdate};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::agents::{self, Callbacks, TurnSpec};
use crate::collab;
use crate::models::{now, AgentProfile, Decision, InboxItem, Member, Project};
use crate::state::AppState;

pub fn start(state: AppState) {
    tokio::spawn(async move {
        run_loop(state).await;
    });
}

async fn run_loop(state: AppState) {
    loop {
        let _ = tokio::time::timeout(Duration::from_millis(700), state.inner.wake.notified()).await;
        if let Err(error) = tick(&state).await {
            tracing::warn!("scheduler tick error: {error:#}");
        }
    }
}

fn env_limit(key: &str, default: usize) -> usize {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}

struct RunningGuard {
    state: AppState,
    member_id: String,
    project_id: String,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        {
            let mut rm = self.state.inner.running_members.lock();
            rm.remove(&self.member_id);
        }
        {
            let mut rp = self.state.inner.running_projects.lock();
            if let Some(count) = rp.get_mut(&self.project_id) {
                if *count > 0 {
                    *count -= 1;
                }
                if *count == 0 {
                    rp.remove(&self.project_id);
                }
            }
        }
        self.state.inner.cancels.lock().remove(&self.member_id);
    }
}

/// 恢复被中断的轮次状态（服务重启、进程崩溃或后台轮次异常退出遗留）。
///
/// 进程重启后内存中的 running_members 为空，但数据库里可能还残留：
/// - `project_members.status = 'working'`（界面一直显示「工作中」）；
/// - `inbox.status = 'processing'`（调度器只领取 pending，这些触发会永久卡住）。
///
/// 以当前进程真实的 running_members 为准做对账：未在运行的成员重置为 idle 并清空
/// current_work/current_depth；未在运行的 processing 触发按正常取消语义归还
/// （归档项目或已停止成员标记 cancelled，其余退回 pending 等待重新调度）。
/// 幂等，既在启动时调用，也在每次调度 tick 前兜底。
pub async fn recover_orphaned_turns(state: &AppState) -> anyhow::Result<()> {
    let running: HashSet<String> = state.inner.running_members.lock().keys().cloned().collect();
    let working: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT id, project_id, name FROM project_members WHERE status = 'working'",
    )
    .fetch_all(state.db())
    .await?;
    let stale_members: Vec<(String, String, String)> = working
        .into_iter()
        .filter(|(id, _, _)| !running.contains(id))
        .collect();

    let processing: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT i.id, i.member_id, i.project_id, p.status, COALESCE(m.status, '') \
         FROM inbox i JOIN projects p ON p.id = i.project_id \
         LEFT JOIN project_members m ON m.id = i.member_id \
         WHERE i.status = 'processing'",
    )
    .fetch_all(state.db())
    .await?;
    let orphan_inbox: Vec<(String, String, String, String, String)> = processing
        .into_iter()
        .filter(|(_, mid, _, _, _)| !running.contains(mid))
        .collect();
    if stale_members.is_empty() && orphan_inbox.is_empty() {
        return Ok(());
    }

    let mut recovered_by_member: HashMap<String, usize> = HashMap::new();
    for (inbox_id, member_id, _project_id, project_status, member_status) in orphan_inbox {
        let next_status = if project_status == "archived" || member_status == "stopped" {
            "cancelled"
        } else {
            "pending"
        };
        let result = sqlx::query("UPDATE inbox SET status = ? WHERE id = ? AND status = 'processing'")
            .bind(next_status)
            .bind(&inbox_id)
            .execute(state.db())
            .await?;
        if result.rows_affected() > 0 {
            *recovered_by_member.entry(member_id).or_insert(0) += 1;
        }
    }

    for (member_id, project_id, name) in stale_members {
        let result = sqlx::query(
            "UPDATE project_members SET status = 'idle', current_work = '', current_depth = 0 \
             WHERE id = ? AND status = 'working'",
        )
        .bind(&member_id)
        .execute(state.db())
        .await?;
        if result.rows_affected() == 0 {
            continue;
        }
        let requeued = recovered_by_member.get(&member_id).copied().unwrap_or(0);
        let summary = if requeued > 0 {
            format!(
                "{} 的上一轮执行被中断，已恢复为待命并重新排队 {} 项触发",
                name, requeued
            )
        } else {
            format!("{} 的上一轮执行被中断，已恢复为待命", name)
        };
        collab::emit_event(
            state,
            Some(&project_id),
            Some(&member_id),
            "member.turn_recovered",
            &summary,
            json!({ "member_id": member_id, "recovered_inbox": requeued }),
        )
        .await;
        state.broadcast(
            Some(&project_id),
            "member",
            json!({ "member_id": member_id, "status": "idle" }),
        );
        state.broadcast(Some(&project_id), "project", json!({ "project_id": project_id }));
    }
    state.notify_scheduler();
    Ok(())
}

async fn tick(state: &AppState) -> anyhow::Result<()> {
    if let Err(error) = recover_orphaned_turns(state).await {
        tracing::warn!("recover orphaned turns error: {error:#}");
    }
    let global_limit = env_limit("DOMO_MAX_CONCURRENT_TURNS", 4);
    let project_limit = env_limit("DOMO_MAX_PROJECT_TURNS", 3);
    let projects: Vec<(String,)> =
        sqlx::query_as("SELECT id FROM projects WHERE status = 'active' ORDER BY last_activity_at DESC")
            .fetch_all(state.db())
            .await?;
    for (project_id,) in projects {
        let project = match collab::get_project(state, &project_id).await {
            Ok(p) => p,
            Err(_) => continue,
        };
        let can_run = match check_budget(state, &project).await {
            Ok(v) => v,
            Err(error) => {
                tracing::warn!("budget check error: {error:#}");
                false
            }
        };
        if !can_run {
            continue;
        }
        if let Err(error) = crate::schedule::trigger_due_schedules(state, &project_id).await {
            tracing::warn!("schedule tick error: {error:#}");
        }
        let pending: Vec<InboxItem> = sqlx::query_as::<_, InboxItem>(
            "SELECT i.* FROM inbox i JOIN project_members m ON m.id = i.member_id
             WHERE i.project_id = ? AND i.status = 'pending' AND m.status NOT IN ('paused', 'stopped')
             ORDER BY i.created_at ASC, i.rowid ASC",
        )
        .bind(&project_id)
        .fetch_all(state.db())
        .await?;
        if pending.is_empty() {
            continue;
        }
        let mut groups: Vec<(String, Vec<InboxItem>)> = Vec::new();
        for item in pending {
            if let Some(group) = groups.iter_mut().find(|(mid, _)| *mid == item.member_id) {
                group.1.push(item);
            } else {
                groups.push((item.member_id.clone(), vec![item]));
            }
        }
        for (member_id, items) in groups {
            let running_global = state.inner.running_members.lock().len();
            if running_global >= global_limit {
                return Ok(());
            }
            let running_project = state
                .inner
                .running_projects
                .lock()
                .get(&project_id)
                .copied()
                .unwrap_or(0);
            if running_project >= project_limit {
                break;
            }
            let already = state
                .inner
                .running_members
                .lock()
                .contains_key(&member_id);
            if already {
                continue;
            }
            let token = CancellationToken::new();
            {
                let mut rm = state.inner.running_members.lock();
                rm.insert(member_id.clone(), project_id.clone());
            }
            {
                let mut rp = state.inner.running_projects.lock();
                *rp.entry(project_id.clone()).or_insert(0) += 1;
            }
            {
                let mut cancels = state.inner.cancels.lock();
                cancels.insert(member_id.clone(), token.clone());
            }
            let state_clone = state.clone();
            let pid = project_id.clone();
            let mid = member_id.clone();
            tokio::spawn(async move {
                process_member_turn(state_clone, pid, mid, items, token).await;
            });
        }
    }
    Ok(())
}

async fn pause_project_for_budget(
    state: &AppState,
    project: &Project,
    decision: &Decision,
) -> anyhow::Result<()> {
    let ts = now();
    let updated = sqlx::query(
        "UPDATE projects SET status = 'paused', updated_at = ?, last_activity_at = ? WHERE id = ? AND status = 'active'",
    )
    .bind(&ts)
    .bind(&ts)
    .bind(&project.id)
    .execute(state.db())
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(());
    }
    sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
        .bind(format!("budget_paused:{}", project.id))
        .bind(&decision.id)
        .execute(state.db())
        .await?;
    collab::emit_event(
        state,
        Some(&project.id),
        None,
        "budget.paused",
        "预算已达到上限，项目已暂停等待；调整预算上限后将自动恢复并继续处理等待中的消息",
        json!({ "decision_id": decision.id, "budget_used_usd": project.budget_used_usd, "budget_limit_usd": project.budget_limit_usd }),
    )
    .await;
    if let Ok(conv) = collab::ensure_conversation(state, &project.id, "assistant").await {
        let _ = collab::post_message(
            state,
            collab::NewMessage {
                project_id: project.id.clone(),
                conversation_id: conv.id,
                sender_type: "system".to_string(),
                sender_member_id: None,
                sender_name: Some("系统".to_string()),
                kind: "chat".to_string(),
                title: Some("预算已达到上限，项目已暂停等待".to_string()),
                content: "你选择了「暂停并等待」。项目已暂停，不再开始新的成员轮次，也不会重复弹出预算审批卡片；等待中的消息已保留。请在项目设置中调整预算上限（高于已用额度）或点击「继续」并补充预算后运行，项目会自动恢复并继续处理等待中的消息。".to_string(),
                mentions: None,
                refs: None,
                allow_triggers: false,
            },
        )
        .await;
    }
    state.broadcast(
        Some(&project.id),
        "project",
        json!({ "project_id": project.id, "status": "paused", "reason": "budget" }),
    );
    Ok(())
}

async fn check_budget(state: &AppState, project: &Project) -> anyhow::Result<bool> {
    if project.budget_limit_usd <= 0.0 || project.budget_used_usd < project.budget_limit_usd {
        return Ok(true);
    }

    // 同项目任意 open 预算审批都视为预算阻塞，避免重复创建审批卡片。
    let open_budget_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM decisions WHERE project_id = ? AND kind = 'approval' AND title LIKE '预算%' AND status = 'open'",
    )
    .bind(&project.id)
    .fetch_one(state.db())
    .await?;
    if open_budget_count > 0 {
        return Ok(false);
    }

    let latest: Option<Decision> = sqlx::query_as::<_, Decision>(
        "SELECT * FROM decisions WHERE project_id = ? AND kind = 'approval' AND title LIKE '预算%' ORDER BY created_at DESC, rowid DESC LIMIT 1",
    )
    .bind(&project.id)
    .fetch_optional(state.db())
    .await?;

    if let Some(decision) = latest {
        let key = format!("budget_applied:{}", decision.id);
        let applied: Option<String> =
            sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
                .bind(&key)
                .fetch_optional(state.db())
                .await?;
        if applied.is_none() {
            sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, '1')")
                .bind(&key)
                .execute(state.db())
                .await?;
            if decision.chosen_option == Some(0) {
                let new_limit = (project.budget_limit_usd * 2.0)
                    .max(project.budget_used_usd + 1.0);
                let ts = now();
                sqlx::query("UPDATE projects SET budget_limit_usd = ?, updated_at = ?, last_activity_at = ? WHERE id = ?")
                    .bind(new_limit)
                    .bind(&ts)
                    .bind(&ts)
                    .bind(&project.id)
                    .execute(state.db())
                    .await?;
                sqlx::query("DELETE FROM settings WHERE key = ?")
                    .bind(format!("budget_paused:{}", project.id))
                    .execute(state.db())
                    .await?;
                collab::emit_event(
                    state,
                    Some(&project.id),
                    None,
                    "budget.extended",
                    &format!("用户批准追加预算，预算上限提高到 ${:.2}", new_limit),
                    json!({ "decision_id": decision.id, "new_limit_usd": new_limit }),
                )
                .await;
                state.broadcast(Some(&project.id), "project", json!({ "budget_limit_usd": new_limit }));
                return Ok(true);
            }
            pause_project_for_budget(state, project, &decision).await?;
            return Ok(false);
        }
        if decision.chosen_option != Some(0) {
            // 已处理的拒绝/暂停审批直接保持预算暂停态，不重复创建审批卡片。
            pause_project_for_budget(state, project, &decision).await?;
            return Ok(false);
        }
        // 最近一次预算审批是已应用的「追加预算并继续」，但预算再次超过上限：
        // 继续落到下方发起一张新的预算审批（同项目 open 审批已在上方去重拦截）。
    }

    let assistant = match collab::assistant_member(state, &project.id).await {
        Ok(a) => a,
        Err(_) => return Ok(false),
    };
    let background = format!(
        "项目「{}」已消耗预算 ${:.4}，达到上限 ${:.4}。继续运行需要你的批准。",
        project.name, project.budget_used_usd, project.budget_limit_usd
    );
    let options = json!([
        { "label": "追加预算并继续", "impact": "将预算上限翻倍（至少增加到当前已用额度 + $1），团队继续推进剩余工作" },
        { "label": "暂停并等待", "impact": "项目进入预算暂停状态并保留等待中的消息，不再自动重复弹出审批卡片；调整预算上限后自动恢复运行" }
    ]);
    if let Err(error) = collab::request_decision(
        state,
        &assistant.id,
        "approval",
        "预算已达到上限",
        &background,
        options,
        "建议先查看当前进展与产物，再决定是否追加预算。",
    )
    .await
    {
        tracing::warn!("创建预算审批失败: {error:#}");
    }
    Ok(false)
}

pub fn describe_trigger(trigger_type: &str) -> &'static str {
    match trigger_type {
        "project_created" => "项目刚刚创建",
        "user_message" => "用户发来新消息",
        "channel_message" => "用户在团队频道发来消息",
        "thread_message" => "用户在话题中发来消息",
        "mention" => "有人在消息中提到了你",
        "assigned" => "你被分派了工作项",
        "reply" => "有人在话题中回复了你",
        "dm" => "有人给你发了私聊",
        "decision" => "有新的决策请求已生成卡片等待用户",
        "approval" => "有新的审批请求已生成卡片等待用户",
        "decision_resolved" => "用户已对决策做出选择",
        "report_posted" => "成员提交了汇报",
        "blocked" => "有工作项被阻塞",
        "member_stopped" => "有成员被停止",
        "member_error" => "有成员执行失败",
        "scheduled" => "定时任务触发",
        _ => "有一个协作触发事项",
    }
}

fn payload_summary(item: &InboxItem) -> String {
    let p = &item.payload;
    if item.trigger_type == "scheduled" {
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
        return format!(
            "[scheduled] {}「{}」：{}",
            source,
            name,
            truncate(prompt, 400)
        );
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
    let extra = if item.trigger_type == "decision_resolved" {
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

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max).collect();
        out.push('…');
        out
    }
}

/// 角色显式选择的模型优先；仅当角色模型留空时才回落到 Agent 默认模型。
fn resolve_member_model<'a>(member: &'a Member, profile: &'a AgentProfile) -> &'a str {
    let role_model = member.model.trim();
    if role_model.is_empty() {
        profile.default_model.trim()
    } else {
        role_model
    }
}

fn build_instructions(
    project: &Project,
    member: &Member,
    profile: &AgentProfile,
    items: &[InboxItem],
    context_path: &str,
) -> String {
    let kind_label = if member.kind == "assistant" { "团队助理" } else { "团队成员" };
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
    let skills_text = member
        .skills
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>()
                .join("、")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "未配置".to_string());
    let mcp_text = member
        .mcp
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>()
                .join("、")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "未配置".to_string());
    let scheduled_guide = if member.kind != "assistant"
        && items.iter().any(|i| i.trigger_type == "scheduled")
    {
        "本次由定时任务触发：请按岗位职责与岗位知识（含已配置的 Skills / MCP 及 Agent 自带工具）完成这次检查与处理。若检查后没有发现需要处理或汇报的新变化，不要向频道或用户发送消息、不要调用汇报工具，直接结束且最终回复留空（服务端不会展示空输出）。如有变化，按职责处理；涉及对外副作用或需要用户拍板的事项，按把关规则发起决策/审批或汇报给团队助理。"
    } else {
        ""
    };
    let role_guide = if member.kind == "assistant" {
        format!(
        "你的最终回复会被直接展示在用户与团队助理的对话中。请遵循「团队助理默认克制汇报」规范（产品内置要求，不依赖记忆）：\
         1) 只在 L1 需要用户行动（需要用户拍板/审批、交付验收/重要里程碑、阻塞/失败需用户处理、费用/安全/数据风险）或 L2 里程碑/阶段汇总时主动向用户汇报；用户明确提问/要求时按问题回答，保持先结论。\
         2) L3 过程进展（日常 bug 修复、回归通过、测试结论、台账/状态更新、成员完成）与 L4 技术细节（commit 哈希、断言数、日志、内部编号、实现细节）不主动播报，留在产物/台账/活动；成员汇报原文不整段转发用户会话。\
         3) 同一轮多个待处理触发（含成员汇报/提及）合并为一条回复，不逐条播报；非紧急不重复；无新变化/无可行动内容时保持静默：最终回复必须为空字符串，不要输出任何文字、括号说明或「收到/已记录/无需操作/保持静默/内部进展已归档」等占位话术，只做内部工具记录或直接结束（空输出不会展示给用户，服务端也会丢弃占位话术）。\
         4) 默认 ≤300 字 / ≤5 条，单条 ≤2 行；先结论或需要用户做什么，再 1–3 条关键依据；只给可行动信息（需要用户决定什么 + 选项/影响 + 下一步）；超长折叠或指向真实产物路径（{out_dir}/...）；不贴原始日志/长表格/英文 event_type/commit 哈希（用户问再给）。\
         5) 只写本轮结论，不得复述或拼接历史回复/历史汇报；需要详情时写入文档/产物或折叠区，不要在正文倾倒完整方案。系统会对自动交付正文做 300 字硬上限裁剪并记录，超出部分会转为详情/文档。\
         6) 你仍负责理解用户、维护计划与记忆、把工作分派给合适的角色（用 domo_update_work_item 设置 owner 为成员姓名会自动通知对方）、在团队频道同步进展、汇总成员汇报并把需要用户拍板的事项做成决策/审批卡片；需要留档的过程信息写产物/台账/活动，不代表要汇报用户。不要替角色编写专业产物；分派任务时写清目标、边界与期望产物。"
        )
    } else {
        format!(
        "你只负责自己的岗位工作。优先使用 domo_share_artifact 把真实产物写入项目工作区的 {out_dir}/ 目录并共享（同时传 path 与完整 content），用 domo_update_work_item 更新你负责的事项状态与备注，完成后向助理提交 domo_post_report（阶段进展用 progress；全部完成或需要汇总时用 report；由团队最后确认交付时可用 delivery）。如果你本轮没有通过工具发送任何消息，你的最终文字回复会自动发到相关会话；请给出简洁结论、产物路径与后续建议。不要编造没有实际写入的文件。"
        )
    };
    format!(
        "你是「{}」项目中的 {}（{}，{}，role_key={}）。\n\
         使用的 Agent 配置：{}，模型：{}。\n\n\
         [岗位职责]\n{}\n{}\n工作方式：{}\n岗位知识：{}\n[能力配置] Skills：{}；MCP：{}\n\n\
         [团队约定]\n{}\n团队共享知识：{}\n\n\
         [项目简报]\n名称：{}\n目标：{}\n背景：{}\n期望成果：{}\n约束：{}\n工作区路径：{}\n产物输出目录：{}/（相对项目工作区；所有交付物必须写入此目录。若团队/岗位知识里写了 `domo-output/` 或其他旧目录名，一律只视为旧名，按本项目的输出目录替换，不要写到其他项目或目录。）\n[记忆隔离] 用户记忆是跨项目通用偏好，不包含当前项目的目标、路径或历史；本项目事实只以本简报、当前项目状态快照和本项目/本团队记忆为准。\n\n\
         [用户的把关规则]\n{}\n\n\
         [记忆规范（产品内置）]\n记忆只保留长期有效的事实/约束/决策/偏好/协作约定：一条一事、≤200 字、带来源；优先更新合并旧条而不是追加；测试结论、验收通过、commit 哈希、台账状态等审计留档信息写到 QA 报告、产物、台账或活动，不进记忆。不要把产品内置规范或一次性任务进度写进记忆。\n\n\
         [计划状态规范（产品内置）]\n- todo=尚未开始；in_progress=团队正在推进中，必须有明确负责人；\n- blocked=当前无法继续，必须用 waiting_on 和 note 写清等待对象与具体原因：waiting_on=user 表示等待用户拍板/确认/提供信息（需要用户处理，同时用 domo_request_decision/approval 或消息明确告知用户）；team 表示等待团队内部依赖/其他成员完成（通常可自行解除，不需用户干预）；external 表示等待外部条件；\n- 不要把“等待用户”的事项标成 in_progress；也不要只标 blocked 而不写原因。进展变化时及时更新状态，用户处理后恢复为 in_progress。\n\n\
         [预算] 已用 ${:.4} / 上限 ${:.4}（0 表示未设置）\n\n\
         [协作工具与要求]\n你有一个名为 domo_collab 的 MCP 工具集：domo_list_state, domo_send_message, domo_start_thread, domo_reply, domo_dm, domo_share_artifact, domo_update_work_item, domo_request_decision, domo_request_approval, domo_post_report, domo_update_memory。协作动作必须通过这些工具完成，工具会真实写入项目空间与工作区。domo_list_state 默认返回精简索引，可按 conversation_id / work_item_id / artifact_id / decision_id 查询完整详情。\n{}\n\n\
         [本次触发事项]\n{}\n\
         {}\n\
         精简状态索引保存在文件：{}（会话仅保留当前聚焦会话最近消息，其余为索引/摘要）。需要完整内容时按需调用 domo_list_state，工作区文件直接按 path 读取。\n{}",
        project.name,
        member.name,
        member.title,
        kind_label,
        member.role_key,
        profile.name,
        resolve_member_model(member, profile),
        member.description,
        member.responsibilities,
        member.working_style,
        member.knowledge,
        skills_text,
        mcp_text,
        conventions,
        team_knowledge,
        project.name,
        project.goal,
        project.background,
        project.expected_outcome,
        project.constraints,
        project.workspace_path,
        out_dir,
        guardrails,
        project.budget_used_usd,
        project.budget_limit_usd,
        role_guide,
        triggers,
        scheduled_guide,
        context_path,
        if member.kind == "assistant" {
            "请现在开始工作；只有出现需要向用户汇报或需要用户行动的内容时，才给出简洁自然语言的最终回复，否则直接结束且不要输出任何文字。"
        } else if items.iter().any(|i| i.trigger_type == "scheduled") {
            "请现在开始工作。本次由定时任务触发：若没有发现需要处理或汇报的新变化，直接结束且不要输出任何文字；如有变化，按岗位职责处理并按把关规则汇报或发起决策/审批。"
        } else {
            "请现在开始工作，完成后给出简洁自然语言的最终回复。"
        }
    )
}

fn build_prompt(project: &Project, member: &Member, items: &[InboxItem], context_path: &str) -> String {
    let mut triggers = String::new();
    for item in items {
        triggers.push_str(&format!("- {}\n", payload_summary(item)));
    }
    let out_dir = project.output_dir_name();
    let closing = if member.kind == "assistant" {
        "请完成本轮该做的事；只有出现需要向用户汇报或需要用户行动的内容时，才给出简洁自然语言的最终回复，否则直接结束且不要输出任何文字（空输出不会展示给用户）。"
    } else if items.iter().any(|i| i.trigger_type == "scheduled") {
        "本次由定时任务触发：请完成检查与处理；若没有发现需要处理或汇报的新变化，直接结束且不要输出任何文字（不要向频道或用户发送消息）；如有变化，按岗位职责处理并按把关规则汇报或发起决策/审批。"
    } else {
        "请完成本轮该做的事，最后给出简洁自然语言的结论或回复（你最后的文字会同步给用户/相关会话）。"
    };
    format!(
        "你是「{}」项目中的{}（{}）。请处理以下触发事项：\n{}\n项目工作区：{}\n产物输出目录：{}/\n\n开始前请先读取精简上下文文件：{}\n（其中包含你的岗位职责、团队约定、项目简报、用户把关规则、工作项/产物/决策摘要索引与本次触发详情；完整内容请用 domo_list_state 按 work_item_id / artifact_id / decision_id / conversation_id 按需查询，工作区文件直接读取 path，不要一次性展开全部历史。）\n\n你有一个名为 `domo_collab` 的 MCP 工具集，协作动作必须通过它真实调用完成（不要只在回复里声称已完成）：domo_list_state / domo_send_message / domo_start_thread / domo_reply / domo_dm / domo_share_artifact / domo_update_work_item / domo_request_decision / domo_request_approval / domo_post_report / domo_update_memory。\n{}",
        project.name, member.name, member.title, triggers, project.workspace_path, out_dir, context_path, closing
    )
}

fn live_update_payload(update: &SessionUpdate) -> Option<Value> {
    let value = serde_json::to_value(update).ok()?;
    let kind = value
        .get("sessionUpdate")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !kind.to_lowercase().contains("tool") {
        return None;
    }
    let text = value
        .get("title")
        .and_then(|v| v.as_str())
        .or_else(|| {
            value
                .get("fields")
                .and_then(|f| f.get("title"))
                .and_then(|v| v.as_str())
        })
        .unwrap_or("")
        .to_string();
    Some(json!({
        "update_type": kind,
        "text": truncate(&text, 200)
    }))
}

async fn process_member_turn(
    state: AppState,
    project_id: String,
    member_id: String,
    items: Vec<InboxItem>,
    cancel: CancellationToken,
) {
    let _guard = RunningGuard {
        state: state.clone(),
        member_id: member_id.clone(),
        project_id: project_id.clone(),
    };
    let started_ts = now();
    let member = match collab::get_member(&state, &member_id).await {
        Ok(m) => m,
        Err(_) => return,
    };
    let project = match collab::get_project(&state, &project_id).await {
        Ok(p) => p,
        Err(_) => return,
    };
    let depth = items.iter().map(|i| i.depth).max().unwrap_or(0);
    let work_label = items
        .first()
        .map(|i| format!("{}：{}", describe_trigger(&i.trigger_type), truncate(&payload_summary(i), 50)))
        .unwrap_or_else(|| "处理消息".to_string());
    let _ = sqlx::query(
        "UPDATE project_members SET status = 'working', current_work = ?, last_active_at = ?, current_depth = ? WHERE id = ?",
    )
    .bind(&work_label)
    .bind(&started_ts)
    .bind(depth)
    .bind(&member_id)
    .execute(state.db())
    .await;
    for item in &items {
        let _ = sqlx::query("UPDATE inbox SET status = 'processing' WHERE id = ? AND status = 'pending'")
            .bind(&item.id)
            .execute(state.db())
            .await;
    }
    state.broadcast(Some(&project_id), "member", json!({ "member_id": member_id, "status": "working" }));
    state.broadcast(Some(&project_id), "project", json!({ "project_id": project_id }));

    let profile: Option<AgentProfile> = match member.agent_profile_id.as_deref() {
        Some(pid) => sqlx::query_as::<_, AgentProfile>("SELECT * FROM agent_profiles WHERE id = ?")
            .bind(pid)
            .fetch_optional(state.db())
            .await
            .ok()
            .flatten(),
        None => None,
    };
    let profile = match profile {
        Some(p) => p,
        None => {
            match sqlx::query_as::<_, AgentProfile>(
                "SELECT * FROM agent_profiles ORDER BY rowid ASC LIMIT 1",
            )
            .fetch_optional(state.db())
            .await
            .ok()
            .flatten()
            {
                Some(p) => p,
                None => {
                    finish_turn(
                        &state,
                        &project,
                        &member,
                        &items,
                        &started_ts,
                        None,
                        Some("未配置可用的 Agent（请先在 Agent 接入中添加配置）".to_string()),
                        &profile_placeholder(),
                    )
                    .await;
                    return;
                }
            }
        }
    };

    let focus_conversation = items
        .iter()
        .rev()
        .find_map(|i| i.conversation_id.clone());
    let snapshot = collab::build_state_snapshot(
        &state,
        &project_id,
        Some(&member_id),
        focus_conversation.as_deref(),
        Some(60),
        false,
    )
    .await
    .unwrap_or_else(|_| json!({}));
    // 把本轮上下文放进项目工作区内的 .domo/turns，便于受沙箱限制的真实 Agent 读取；轮次结束后删除。
    let workspace_turn_dir = PathBuf::from(&project.workspace_path)
        .join(".domo")
        .join("turns");
    let turn_dir = if std::fs::create_dir_all(&workspace_turn_dir).is_ok() {
        workspace_turn_dir
    } else {
        let fallback = state.inner.data_dir.join("turns");
        let _ = std::fs::create_dir_all(&fallback);
        fallback
    };
    let context_path = turn_dir.join(format!(
        "{}_{}.json",
        member_id,
        chrono::Utc::now().timestamp_millis()
    ));
    let effective_model = resolve_member_model(&member, &profile).to_string();
    let instructions = build_instructions(&project, &member, &profile, &items, &context_path.to_string_lossy());
    let triggers: Vec<Value> = items
        .iter()
        .map(|i| {
            json!({
                "id": i.id,
                "trigger_type": i.trigger_type,
                "payload": i.payload,
                "depth": i.depth,
                "conversation_id": i.conversation_id,
                "created_at": i.created_at
            })
        })
        .collect();
    let context = json!({
        "turn": {
            "member_id": member.id,
            "member_name": member.name,
            "member_title": member.title,
            "member_kind": member.kind,
            "role_key": member.role_key,
            "project_id": project.id,
            "project_name": project.name,
            "workspace_path": project.workspace_path,
            "output_dir": project.output_dir_name(),
            "model": effective_model,
            "agent_profile_id": profile.id,
            "turn_started_at": started_ts
        },
        "instructions": instructions,
        "triggers": triggers,
        "snapshot": snapshot
    });
    let context_text = context.to_string();
    let _ = std::fs::write(&context_path, &context_text);
    let prompt = build_prompt(&project, &member, &items, &context_path.to_string_lossy());

    let mut spec_env: Vec<(String, String)> = Vec::new();
    if let Some(obj) = profile.env.as_object() {
        for (k, v) in obj {
            spec_env.push((k.clone(), v.as_str().unwrap_or("").to_string()));
        }
    }
    let api_url = std::env::var("DOMO_API_URL_INTERNAL").unwrap_or_else(|_| state.inner.base_url.clone());
    spec_env.push(("DOMO_API_URL".to_string(), api_url.clone()));
    spec_env.push(("DOMO_MEMBER_TOKEN".to_string(), member.token.clone()));
    spec_env.push(("DOMO_PROJECT_ID".to_string(), project_id.clone()));
    spec_env.push(("DOMO_MEMBER_ID".to_string(), member_id.clone()));
    spec_env.push(("DOMO_TURN_CONTEXT_FILE".to_string(), context_path.to_string_lossy().to_string()));
    let profile_args: Vec<String> = profile
        .args
        .as_array()
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let mcp_command = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("domo-server"));
    let mcp_env = vec![
        ("DOMO_API_URL".to_string(), api_url.clone()),
        ("DOMO_MEMBER_TOKEN".to_string(), member.token.clone()),
        ("DOMO_PROJECT_ID".to_string(), project_id.clone()),
        ("DOMO_MEMBER_ID".to_string(), member_id.clone()),
    ];
    let live_state = state.clone();
    let live_project = project_id.clone();
    let live_member = member_id.clone();
    let callbacks = Callbacks {
        on_update: Some(Arc::new(move |notification: SessionNotification| {
            if let Some(payload) = live_update_payload(&notification.update) {
                let mut payload = payload;
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("member_id".into(), json!(live_member));
                }
                live_state.broadcast(Some(&live_project), "live", payload);
            }
        })),
    };
    let spec = TurnSpec {
        program: profile.command.clone(),
        args: profile_args,
        env: spec_env,
        cwd: PathBuf::from(&project.workspace_path),
        session_id: member.session_id.clone(),
        prompt,
        model: effective_model,
        agent_profile_id: profile.id.clone(),
        context_file: context_path.clone(),
        mcp_command,
        mcp_args: vec!["mcp-stdio".to_string()],
        mcp_env,
        callbacks: Some(callbacks),
        protocol: agents::profile_protocol(&profile),
    };
    let idle_secs = agents::env_secs("DOMO_TURN_IDLE_TIMEOUT_SECS", 180);
    let max_secs = agents::env_secs("DOMO_TURN_TIMEOUT_SECS", 1800);
    let timeouts = agents::TurnTimeouts {
        idle: Duration::from_secs(idle_secs),
        max_total: Duration::from_secs(max_secs),
    };
    let model_name = spec.model.clone();
    let turn_started = Instant::now();
    let outcome = agents::run_turn(spec, cancel.clone(), timeouts).await;
    let turn_duration_ms = turn_started.elapsed().as_millis() as i64;
    let _ = std::fs::remove_file(&context_path);

    if outcome.cancelled {
        let proj_status = collab::get_project(&state, &project_id)
            .await
            .map(|p| p.status)
            .unwrap_or_else(|_| "archived".to_string());
        let current_member = collab::get_member(&state, &member_id)
            .await
            .unwrap_or_else(|_| member.clone());
        for item in &items {
            let new_status = if proj_status == "archived" || current_member.status == "stopped" {
                "cancelled"
            } else {
                "pending"
            };
            let _ = sqlx::query("UPDATE inbox SET status = ? WHERE id = ? AND status = 'processing'")
                .bind(new_status)
                .bind(&item.id)
                .execute(state.db())
                .await;
        }
        let next_status = if current_member.status == "paused" || current_member.status == "stopped" {
            current_member.status.clone()
        } else {
            "idle".to_string()
        };
        let _ = sqlx::query(
            "UPDATE project_members SET status = ?, current_work = '', current_depth = 0, last_active_at = ? WHERE id = ?",
        )
        .bind(&next_status)
        .bind(now())
        .bind(&member_id)
        .execute(state.db())
        .await;
        collab::emit_event(
            &state,
            Some(&project_id),
            Some(&member_id),
            "member.cancelled",
            &format!("{} 的本次执行已取消", member.name),
            json!({ "project_status": proj_status, "member_status": next_status }),
        )
        .await;
        state.broadcast(Some(&project_id), "member", json!({ "member_id": member_id, "status": next_status }));
        state.broadcast(Some(&project_id), "project", json!({ "project_id": project_id }));
        state.notify_scheduler();
        return;
    }

    // 估算口径统一为字符数 / 4（至少 1），历史数据不重算。
    let input_tokens = collab::estimate_usage_tokens(context_text.chars().count());
    let output_tokens = collab::estimate_usage_tokens(
        outcome.output.chars().count() + outcome.thoughts.chars().count(),
    );
    let usage_status = if outcome.error.is_some() { "error" } else { "ok" };
    let usage_meta = json!({
        "timed_out": outcome.timed_out,
        "triggers": items.iter().map(|i| i.trigger_type.clone()).collect::<Vec<_>>(),
        "started_at": started_ts,
    });
    let usage_write = collab::write_usage(
        &state,
        collab::UsageWrite {
            project_id: &project_id,
            member_id: Some(&member_id),
            member_name: &member.name,
            model: &model_name,
            input_tokens,
            output_tokens,
            source: "project",
            agent_profile_id: Some(&profile.id),
            agent_name: &profile.name,
            role_key: &member.role_key,
            project_name_snapshot: &project.name,
            status: usage_status,
            duration_ms: turn_duration_ms,
            meta: usage_meta,
        },
    )
    .await;
    match usage_write {
        Ok(written) => {
            let ts = now();
            let _ = sqlx::query(
                "UPDATE projects SET budget_used_usd = budget_used_usd + ?, last_activity_at = ? WHERE id = ?",
            )
            .bind(written.cost_usd)
            .bind(&ts)
            .bind(&project_id)
            .execute(state.db())
            .await;
            state.broadcast(
                Some(&project_id),
                "usage",
                json!({
                    "usage_id": written.id,
                    "member_id": member_id,
                    "source": "project",
                    "agent_profile_id": profile.id,
                    "cost_usd": written.cost_usd
                }),
            );
        }
        Err(error) => {
            tracing::warn!("写入项目成员用量记录失败: {error:#}");
        }
    }

    finish_turn(
        &state,
        &project,
        &member,
        &items,
        &started_ts,
        outcome.session_id.clone(),
        outcome.error.clone(),
        &profile,
    )
    .await;

    let output = outcome.output.trim().to_string();
    if !output.is_empty() && (outcome.error.is_none() || outcome.timed_out) {
        let deliver_text = if outcome.timed_out {
            format!("（本轮执行超时，以下为已产生的部分输出，进度已保留）\n\n{output}")
        } else {
            output.clone()
        };
        deliver_final_output(&state, &project, &member, &items, &started_ts, &deliver_text).await;
    }
    if let Some(error) = &outcome.error {
        collab::emit_event(
            &state,
            Some(&project_id),
            Some(&member_id),
            "member.error",
            &format!("{} 执行失败：{}", member.name, truncate(error, 160)),
            json!({ "error": error, "timed_out": outcome.timed_out }),
        )
        .await;
        if member.kind == "assistant" && output.is_empty() {
            if let Ok(conv) = collab::ensure_conversation(&state, &project_id, "assistant").await {
                let content = if outcome.timed_out {
                    format!(
                        "处理消息时遇到问题：{}\n\n本轮为执行超时（不是 Agent 配置不可用），已产生的进度会保留；可继续推进，或把任务拆小后重试。",
                        truncate(error, 400)
                    )
                } else {
                    format!(
                        "处理消息时遇到问题：{}\n\n请检查 Agent 配置（可在「Agent 接入」中检测可用性）或稍后重试。",
                        truncate(error, 400)
                    )
                };
                let _ = collab::post_message(
                    &state,
                    collab::NewMessage {
                        project_id: project_id.clone(),
                        conversation_id: conv.id,
                        sender_type: "member".to_string(),
                        sender_member_id: Some(member_id.clone()),
                        sender_name: Some(member.name.clone()),
                        kind: "chat".to_string(),
                        title: None,
                        content,
                        mentions: None,
                        refs: None,
                        allow_triggers: false,
                    },
                )
                .await;
            }
        } else if member.kind != "assistant" {
            if let Ok(assistant) = collab::assistant_member(&state, &project_id).await {
                if assistant.status != "stopped" && assistant.status != "paused" {
                    let _ = collab::enqueue_inbox(
                        &state,
                        &project_id,
                        &assistant.id,
                        "member_error",
                        None,
                        Some(items.iter().rev().find_map(|i| i.conversation_id.clone()).unwrap_or_default().as_str()).filter(|s| !s.is_empty()),
                        json!({
                            "member_id": member_id,
                            "member_name": member.name,
                            "error": truncate(error, 300),
                            "triggers": items.iter().map(|i| i.trigger_type.clone()).collect::<Vec<_>>()
                        }),
                        1,
                    )
                    .await;
                }
            }
        }
    }
    state.notify_scheduler();
}

fn profile_placeholder() -> AgentProfile {
    AgentProfile {
        id: String::new(),
        name: "未配置".into(),
        description: String::new(),
        command: String::new(),
        args: json!([]),
        env: json!({}),
        default_model: String::new(),
        models: json!([]),
        status: "error".into(),
        status_message: String::new(),
        capabilities: json!({}),
        last_checked_at: None,
        is_builtin: false,
        protocol: "acp".into(),
        created_at: String::new(),
        updated_at: String::new(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn finish_turn(
    state: &AppState,
    project: &Project,
    member: &Member,
    items: &[InboxItem],
    started_ts: &str,
    session_id: Option<String>,
    error: Option<String>,
    _profile: &AgentProfile,
) {
    let inbox_status = if error.is_some() { "failed" } else { "done" };
    for item in items {
        let _ = sqlx::query("UPDATE inbox SET status = ? WHERE id = ? AND status = 'processing'")
            .bind(inbox_status)
            .bind(&item.id)
            .execute(state.db())
            .await;
    }
    let current = collab::get_member(state, &member.id)
        .await
        .unwrap_or_else(|_| member.clone());
    let next_status = if current.status == "paused" || current.status == "stopped" {
        current.status.clone()
    } else {
        "idle".to_string()
    };
    let ts = now();
    if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
        let _ = sqlx::query(
            "UPDATE project_members SET status = ?, current_work = '', current_depth = 0, last_active_at = ?, session_id = ? WHERE id = ?",
        )
        .bind(&next_status)
        .bind(&ts)
        .bind(&sid)
        .bind(&member.id)
        .execute(state.db())
        .await;
    } else {
        let _ = sqlx::query(
            "UPDATE project_members SET status = ?, current_work = '', current_depth = 0, last_active_at = ? WHERE id = ?",
        )
        .bind(&next_status)
        .bind(&ts)
        .bind(&member.id)
        .execute(state.db())
        .await;
    }
    let triggers: Vec<String> = items.iter().map(|i| i.trigger_type.clone()).collect();
    let event_type = if error.is_some() { "member.turn_failed" } else { "member.turn_done" };
    let summary = if error.is_some() {
        format!("{} 处理完毕（有错误）", member.name)
    } else {
        format!("{} 完成一次处理", member.name)
    };
    collab::emit_event(
        state,
        Some(&project.id),
        Some(&member.id),
        event_type,
        &summary,
        json!({ "triggers": triggers, "started_at": started_ts, "error": error }),
    )
    .await;
    state.broadcast(Some(&project.id), "member", json!({ "member_id": member.id, "status": next_status }));
    state.broadcast(Some(&project.id), "project", json!({ "project_id": project.id }));
}

/// 直接由用户行为触发的 inbox 类型：这些轮次的最终回复是给用户的正常回答，不做占位话术抑制。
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

fn is_scheduled_only(items: &[InboxItem]) -> bool {
    !items.is_empty()
        && items
            .iter()
            .all(|i| i.trigger_type == "scheduled")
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

async fn deliver_final_output(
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
    if is_scheduled_only(items)
        && (is_silent_placeholder_output(items, output) || is_scheduled_idle_output(output))
    {
        let _ = collab::emit_event(
            state,
            Some(&project.id),
            Some(&member.id),
            "member.scheduled_output_suppressed",
            &format!("{} 本轮定时检查无新变化，回复已抑制", member.name),
            json!({
                "preview": truncate(output.trim(), 120),
                "output_chars": output.trim().chars().count(),
                "triggers": items.iter().map(|i| i.trigger_type.clone()).collect::<Vec<_>>(),
            }),
        )
        .await;
        return;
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

#[cfg(test)]
mod tests {
    use super::{
        is_scheduled_idle_output, is_silent_placeholder_output, recover_orphaned_turns,
    };
    use crate::models::{now, InboxItem};
    use crate::state::AppState;
    use serde_json::json;
    use std::path::PathBuf;

    struct TestEnv {
        state: AppState,
        dir: PathBuf,
    }

    impl Drop for TestEnv {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    async fn test_env() -> TestEnv {
        let dir = std::env::temp_dir().join(format!(
            "domo_scheduler_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::init_pool(&dir.join("test.sqlite")).await.unwrap();
        crate::db::migrate(&db).await.unwrap();
        let (tx, _) = tokio::sync::broadcast::channel(16);
        let state = AppState::new(db, dir.clone(), "http://127.0.0.1:0".into(), tx);
        TestEnv { state, dir }
    }

    async fn insert_project(state: &AppState, id: &str, status: &str) {
        let ts = now();
        sqlx::query(
            "INSERT INTO projects (id, name, goal, background, expected_outcome, constraints, workspace_path, output_dir, status, delivery_submitted, team_id, team_name, team_revision, team_snapshot, guardrails, budget_limit_usd, budget_used_usd, created_at, updated_at, last_activity_at) VALUES (?, ?, '', '', '', '', 'C:/tmp/domo-test-ws', 'output', ?, 0, 't1', '测试团队', 1, '{}', '', 0, 0, ?, ?, ?)",
        )
        .bind(id)
        .bind(id)
        .bind(status)
        .bind(&ts)
        .bind(&ts)
        .bind(&ts)
        .execute(state.db())
        .await
        .unwrap();
    }

    async fn insert_member(
        state: &AppState,
        id: &str,
        project_id: &str,
        status: &str,
        current_work: &str,
        depth: i64,
    ) {
        let ts = now();
        sqlx::query(
            "INSERT INTO project_members (id, project_id, team_role_id, role_key, kind, name, title, description, responsibilities, working_style, agent_profile_id, model, skills, mcp, knowledge, status, current_work, session_id, token, sort_order, last_active_at, created_at, current_depth) VALUES (?, ?, NULL, 'role', 'role', ?, '角色', '', '', '', NULL, '', '[]', '[]', '', ?, ?, NULL, ?, 1, ?, ?, ?)",
        )
        .bind(id)
        .bind(project_id)
        .bind(id)
        .bind(status)
        .bind(current_work)
        .bind(format!("tok_{id}"))
        .bind(&ts)
        .bind(&ts)
        .bind(depth)
        .execute(state.db())
        .await
        .unwrap();
    }

    async fn insert_inbox(state: &AppState, id: &str, project_id: &str, member_id: &str, status: &str) {
        sqlx::query(
            "INSERT INTO inbox (id, project_id, member_id, trigger_type, payload, status, depth, created_at) VALUES (?, ?, ?, 'mention', '{}', ?, 1, ?)",
        )
        .bind(id)
        .bind(project_id)
        .bind(member_id)
        .bind(status)
        .bind(now())
        .execute(state.db())
        .await
        .unwrap();
    }

    async fn inbox_status(state: &AppState, id: &str) -> String {
        sqlx::query_scalar("SELECT status FROM inbox WHERE id = ?")
            .bind(id)
            .fetch_one(state.db())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn recovers_orphaned_working_members_and_processing_inbox() {
        let env = test_env().await;
        insert_project(&env.state, "p1", "active").await;
        insert_project(&env.state, "p2", "archived").await;
        insert_member(&env.state, "m1", "p1", "working", "触发摘要", 3).await;
        insert_member(&env.state, "m2", "p1", "stopped", "", 0).await;
        insert_member(&env.state, "m3", "p1", "paused", "", 0).await;
        insert_member(&env.state, "m4", "p2", "working", "触发摘要", 2).await;

        insert_inbox(&env.state, "i1", "p1", "m1", "processing").await;
        insert_inbox(&env.state, "i2", "p1", "m2", "processing").await;
        insert_inbox(&env.state, "i3", "p1", "m3", "processing").await;
        insert_inbox(&env.state, "i4", "p2", "m4", "processing").await;
        insert_inbox(&env.state, "i5", "p1", "m1", "pending").await;

        recover_orphaned_turns(&env.state).await.unwrap();

        let m1: (String, String, i64) = sqlx::query_as(
            "SELECT status, current_work, current_depth FROM project_members WHERE id = 'm1'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(m1, ("idle".to_string(), String::new(), 0));
        let m2_status: String =
            sqlx::query_scalar("SELECT status FROM project_members WHERE id = 'm2'")
                .fetch_one(env.state.db())
                .await
                .unwrap();
        assert_eq!(m2_status, "stopped");
        let m3_status: String =
            sqlx::query_scalar("SELECT status FROM project_members WHERE id = 'm3'")
                .fetch_one(env.state.db())
                .await
                .unwrap();
        assert_eq!(m3_status, "paused");
        let m4_status: String =
            sqlx::query_scalar("SELECT status FROM project_members WHERE id = 'm4'")
                .fetch_one(env.state.db())
                .await
                .unwrap();
        assert_eq!(m4_status, "idle");

        assert_eq!(inbox_status(&env.state, "i1").await, "pending");
        assert_eq!(inbox_status(&env.state, "i2").await, "cancelled");
        assert_eq!(inbox_status(&env.state, "i3").await, "pending");
        assert_eq!(inbox_status(&env.state, "i4").await, "cancelled");
        assert_eq!(inbox_status(&env.state, "i5").await, "pending");

        let recovered_event: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE member_id = 'm1' AND event_type = 'member.turn_recovered'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(recovered_event, 1);

        // 幂等：再次调用不会重复写入恢复事件。
        recover_orphaned_turns(&env.state).await.unwrap();
        let recovered_event: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE member_id = 'm1' AND event_type = 'member.turn_recovered'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(recovered_event, 1);
    }

    #[tokio::test]
    async fn keeps_live_running_member_untouched() {
        let env = test_env().await;
        insert_project(&env.state, "p1", "active").await;
        insert_member(&env.state, "m1", "p1", "working", "正在执行", 1).await;
        insert_inbox(&env.state, "i1", "p1", "m1", "processing").await;
        env.state
            .inner
            .running_members
            .lock()
            .insert("m1".to_string(), "p1".to_string());

        recover_orphaned_turns(&env.state).await.unwrap();
        let status: String =
            sqlx::query_scalar("SELECT status FROM project_members WHERE id = 'm1'")
                .fetch_one(env.state.db())
                .await
                .unwrap();
        assert_eq!(status, "working");
        assert_eq!(inbox_status(&env.state, "i1").await, "processing");

        env.state.inner.running_members.lock().remove("m1");
        recover_orphaned_turns(&env.state).await.unwrap();
        let status: String =
            sqlx::query_scalar("SELECT status FROM project_members WHERE id = 'm1'")
                .fetch_one(env.state.db())
                .await
                .unwrap();
        assert_eq!(status, "idle");
        assert_eq!(inbox_status(&env.state, "i1").await, "pending");
    }

    fn item(trigger_type: &str) -> InboxItem {
        InboxItem {
            id: "i1".to_string(),
            project_id: "p1".to_string(),
            member_id: "m1".to_string(),
            trigger_type: trigger_type.to_string(),
            source_message_id: None,
            conversation_id: None,
            payload: json!({}),
            status: "processing".to_string(),
            depth: 0,
            created_at: "2026-12-26T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn suppresses_internal_placeholder_notices() {
        let triggers = vec![item("report_posted"), item("member_error")];
        for text in [
            "（内部进展已归档，无需你操作。）",
            "（内部进展已归档，本轮无需你操作；三套样片完成后会第一时间请你对比选主风格。）",
            "（本轮无新增需你处理的事项，保持静默；完成后会第一时间把三风格样片对比板发给你。）",
            "无需向用户同步新事项。",
            "（仅内部协调，无需向用户播报。）",
            "（收口结果已归档，无新增用户待办。）",
            "（冒烟测试结果已归档，相关事项均已关闭，无需再次汇报。）",
            "无需你操作。",
        ] {
            assert!(is_silent_placeholder_output(&triggers, text), "应抑制: {text}");
        }
    }

    #[test]
    fn keeps_actionable_or_deliverable_outputs() {
        let triggers = vec![item("report_posted")];
        for text in [
            "三套样片已生成，请确认主风格。",
            "已完成交付，无需你操作。",
            "需要你拍板：预算是否扩展到 $5？",
            "工作项 wi_1234 已完成，产物 output/director/ep01.mp4。",
        ] {
            assert!(!is_silent_placeholder_output(&triggers, text), "不应抑制: {text}");
        }
    }

    #[test]
    fn never_suppresses_user_triggered_replies() {
        for trigger in ["user_message", "channel_message", "thread_message", "decision_resolved", "project_created"] {
            let items = vec![item(trigger)];
            assert!(
                !is_silent_placeholder_output(&items, "（内部进展已归档，本轮无需你操作。）"),
                "用户触发轮次不应抑制: {trigger}"
            );
        }
    }

    #[test]
    fn detects_scheduled_idle_outputs() {
        for text in [
            "无变化",
            "本轮巡检无变化。",
            "巡检结果：暂无新变化",
            "检查结果：一切正常（无新 issue/PR）",
            "无新增需要处理",
            "无需处理。",
        ] {
            assert!(is_scheduled_idle_output(text), "应视为无变化: {text}");
        }
    }

    #[test]
    fn keeps_scheduled_actionable_outputs() {
        for text in [
            "发现新 issue #12：登录页崩溃，已请求研发处理。",
            "本轮巡检：无变化，但发现一个高优先级安全风险需要你确认。",
            "需要你拍板：是否在 issue #8 下回复并关闭？",
        ] {
            assert!(!is_scheduled_idle_output(text), "不应视为无变化: {text}");
        }
    }
}
