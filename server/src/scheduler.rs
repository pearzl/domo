use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_client_protocol::v1::schema::{SessionNotification, SessionUpdate};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::agents::{self, Callbacks, TurnSpec};
use crate::collab;
use crate::models::{now, AgentProfile, Decision, InboxItem, Member, Project};
use crate::quota_limit;
use crate::state::{AppState, QuotaResumeHint, QuotaWait, RecoveryResumeHint, RecoveryWait};
use crate::trace;
use crate::turn_anomaly;

mod deliver;
mod prompt;
mod recovery;
mod stall;
use deliver::deliver_final_output;
use prompt::{build_instructions, build_prompt, describe_trigger, payload_summary, resolve_member_model};
pub use recovery::recover_orphaned_turns;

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

pub(super) fn env_limit(key: &str, default: usize) -> usize {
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
async fn tick(state: &AppState) -> anyhow::Result<()> {
    if let Err(error) = recover_orphaned_turns(state).await {
        tracing::warn!("recover orphaned turns error: {error:#}");
    }
    if let Err(error) = release_due_quota_waits(state).await {
        tracing::warn!("quota wait release error: {error:#}");
    }
    if let Err(error) = release_due_recovery_waits(state).await {
        tracing::warn!("recovery wait release error: {error:#}");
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
        if let Err(error) = stall::check_project_no_progress(state, &project).await {
            tracing::warn!("project no-progress check error: {error:#}");
        }
        let frozen = project.delivery_submitted || project.accepted_at.is_some();
        if !frozen {
            if let Err(error) = crate::schedule::trigger_due_schedules(state, &project_id).await {
                tracing::warn!("schedule tick error: {error:#}");
            }
        }
        let pending: Vec<InboxItem> = if frozen {
            sqlx::query_as::<_, InboxItem>(
                "SELECT i.* FROM inbox i JOIN project_members m ON m.id = i.member_id
                 WHERE i.project_id = ? AND i.status = 'pending' AND i.trigger_type = 'user_message'
                   AND m.status NOT IN ('paused', 'stopped')
                 ORDER BY i.created_at ASC, i.rowid ASC",
            )
            .bind(&project_id)
            .fetch_all(state.db())
            .await?
        } else {
            sqlx::query_as::<_, InboxItem>(
                "SELECT i.* FROM inbox i JOIN project_members m ON m.id = i.member_id
                 WHERE i.project_id = ? AND i.status = 'pending' AND m.status NOT IN ('paused', 'stopped')
                 ORDER BY i.created_at ASC, i.rowid ASC",
            )
            .bind(&project_id)
            .fetch_all(state.db())
            .await?
        };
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
            // 额度/异常恢复等待中的成员暂缓消费 pending：原有事项与等待期间新到的消息继续排队，到点合并成一轮续跑。
            if state.quota_wait(&member_id).is_some() || state.recovery_wait(&member_id).is_some() {
                continue;
            }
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

fn local_clock_label(iso: &str) -> String {
    DateTime::parse_from_rfc3339(iso)
        .map(|dt| dt.with_timezone(&Local).format("%H:%M").to_string())
        .unwrap_or_else(|_| "重置时间".to_string())
}

/// 处理内存中的额度等待状态：
/// - 项目归档、已提交交付冻结或成员被停止：取消等待状态；
/// - 项目/成员暂停：保留等待，恢复后再判断；
/// - 到达重置时间：清除等待并标记一次续跑说明，让排队中的原事项与新消息合并进下一轮。
async fn release_due_quota_waits(state: &AppState) -> anyhow::Result<()> {
    let waits = state.all_quota_waits();
    if waits.is_empty() {
        return Ok(());
    }
    let now_utc = Utc::now();
    for wait in waits {
        let project = collab::get_project(state, &wait.project_id).await.ok();
        let member = collab::get_member(state, &wait.member_id).await.ok();
        let (Some(project), Some(member)) = (project, member) else {
            state.clear_quota_wait(&wait.member_id);
            state.clear_quota_resume_hint(&wait.member_id);
            continue;
        };
        if project.status == "archived" || member.status == "stopped" {
            if state.clear_quota_wait(&wait.member_id).is_some() {
                state.clear_quota_resume_hint(&wait.member_id);
                state.broadcast(
                    Some(&wait.project_id),
                    "member",
                    json!({ "member_id": wait.member_id, "status": member.status }),
                );
                state.broadcast(
                    Some(&wait.project_id),
                    "project",
                    json!({ "project_id": wait.project_id }),
                );
            }
            continue;
        }
        if project.status != "active" || member.status == "paused" {
            continue;
        }
        let Some(reset_at) = wait.reset_at.as_deref() else {
            // 重置时间未知：保持手动重试等待，不自动重试。
            continue;
        };
        let due = DateTime::parse_from_rfc3339(reset_at)
            .map(|dt| dt.with_timezone(&Utc) <= now_utc)
            .unwrap_or(false);
        if !due {
            continue;
        }
        if state.clear_quota_wait(&wait.member_id).is_none() {
            continue;
        }
        let pending: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM inbox WHERE member_id = ? AND status = 'pending'",
        )
        .bind(&wait.member_id)
        .fetch_one(state.db())
        .await
        .unwrap_or(0);
        if pending > 0 {
            state.set_quota_resume_hint(&wait.member_id, QuotaResumeHint);
        }
        let summary = if pending > 0 {
            format!("{} 的额度限制已恢复，自动继续处理 {} 项排队事项", wait.member_name, pending)
        } else {
            format!("{} 的额度限制已恢复", wait.member_name)
        };
        collab::emit_event(
            state,
            Some(&wait.project_id),
            Some(&wait.member_id),
            "member.quota_resumed",
            &summary,
            json!({
                "member_id": wait.member_id,
                "member_name": wait.member_name,
                "reset_at": reset_at,
                "pending": pending,
            }),
        )
        .await;
        state.broadcast(
            Some(&wait.project_id),
            "member",
            json!({ "member_id": wait.member_id, "status": member.status }),
        );
        state.broadcast(
            Some(&wait.project_id),
            "project",
            json!({ "project_id": wait.project_id }),
        );
    }
    Ok(())
}

fn anomaly_max_attempts() -> i64 {
    std::env::var("DOMO_TURN_ANOMALY_MAX_ATTEMPTS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|v| *v >= 1)
        .unwrap_or(3)
}

fn anomaly_upstream_window_secs() -> u64 {
    std::env::var("DOMO_ANOMALY_UPSTREAM_WINDOW_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(300)
}

fn anomaly_session_backoff_secs(attempts: i64) -> i64 {
    match attempts {
        1 => 5,
        2 => 30,
        _ => 60,
    }
}

fn anomaly_upstream_backoff_secs(attempts: i64) -> i64 {
    attempts.max(1).saturating_mul(30).min(300)
}

fn anomaly_circuit_cooldown_secs() -> i64 {
    std::env::var("DOMO_ANOMALY_CIRCUIT_COOLDOWN_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|v| *v >= 1)
        .unwrap_or(600)
}

fn anomaly_attempts_key(member_id: &str) -> String {
    format!("turn_anomaly_attempts:{member_id}")
}

async fn load_anomaly_attempts(state: &AppState, member_id: &str) -> i64 {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
        .bind(anomaly_attempts_key(member_id))
        .fetch_optional(state.db())
        .await
        .ok()
        .flatten()
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(0)
}

async fn increment_anomaly_attempts(state: &AppState, member_id: &str) -> i64 {
    let attempts = load_anomaly_attempts(state, member_id).await + 1;
    let _ = sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
        .bind(anomaly_attempts_key(member_id))
        .bind(attempts.to_string())
        .execute(state.db())
        .await;
    attempts
}

async fn clear_anomaly_attempts(state: &AppState, member_id: &str) -> i64 {
    let attempts = load_anomaly_attempts(state, member_id).await;
    let _ = sqlx::query("DELETE FROM settings WHERE key = ?")
        .bind(anomaly_attempts_key(member_id))
        .execute(state.db())
        .await;
    attempts
}

/// 释放到期的异常恢复等待：允许成员重新领取 pending 事项，并留下一次续跑提示。
async fn release_due_recovery_waits(state: &AppState) -> anyhow::Result<()> {
    let waits = state.all_recovery_waits();
    if waits.is_empty() {
        return Ok(());
    }
    let now_utc = Utc::now();
    for wait in waits {
        let project = collab::get_project(state, &wait.project_id).await.ok();
        let member = collab::get_member(state, &wait.member_id).await.ok();
        let (Some(project), Some(member)) = (project, member) else {
            state.clear_recovery_wait(&wait.member_id);
            state.clear_recovery_resume_hint(&wait.member_id);
            continue;
        };
        if project.status == "archived" || member.status == "stopped" {
            if state.clear_recovery_wait(&wait.member_id).is_some() {
                state.clear_recovery_resume_hint(&wait.member_id);
                state.broadcast(
                    Some(&wait.project_id),
                    "member",
                    json!({ "member_id": wait.member_id, "status": member.status }),
                );
                state.broadcast(
                    Some(&wait.project_id),
                    "project",
                    json!({ "project_id": wait.project_id }),
                );
            }
            continue;
        }
        if project.status != "active" || member.status == "paused" {
            continue;
        }
        let Some(resume_at) = wait.resume_at.as_deref() else {
            continue;
        };
        let due = DateTime::parse_from_rfc3339(resume_at)
            .map(|dt| dt.with_timezone(&Utc) <= now_utc)
            .unwrap_or(false);
        if !due {
            continue;
        }
        if state.clear_recovery_wait(&wait.member_id).is_none() {
            continue;
        }
        let pending: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM inbox WHERE member_id = ? AND status = 'pending'",
        )
        .bind(&wait.member_id)
        .fetch_one(state.db())
        .await
        .unwrap_or(0);
        if pending > 0 {
            state.set_recovery_resume_hint(
                &wait.member_id,
                RecoveryResumeHint {
                    anomaly_kind: wait.anomaly_kind.clone(),
                    attempts: wait.attempts,
                    session_rotated: wait.session_rotated,
                },
            );
        }
        state.broadcast(
            Some(&wait.project_id),
            "member",
            json!({ "member_id": wait.member_id, "status": member.status }),
        );
        state.broadcast(
            Some(&wait.project_id),
            "project",
            json!({ "project_id": wait.project_id }),
        );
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

pub(super) fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max).collect();
        out.push('…');
        out
    }
}

/// 角色显式选择的模型优先；仅当角色模型留空时才回落到 Agent 默认模型。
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
    // 上一轮助理处理期间暂存的用户消息，现在按顺序写入对话；随后的快照会把它们交给本轮一起处理。
    if member.is_assistant() {
        let _ = collab::release_queued_user_messages(&state, &project_id, &member_id).await;
    }
    let scheduled_only = deliver::is_scheduled_only(&items);
    // 轮次开始本身不算业务进展：只有实际消息/产物/工作项/Agent 输出等才刷新进展计时。
    let depth = items.iter().map(|i| i.depth).max().unwrap_or(0);
    let work_label = items
        .first()
        .map(|i| {
            if i.trigger_type == crate::contracts::TriggerType::Scheduled.as_str() {
                let name = i
                    .payload
                    .get("schedule_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("定时任务");
                let manual = i
                    .payload
                    .get("manual")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                format!(
                    "{}：{}",
                    if manual { "手动定时任务" } else { "定时任务" },
                    truncate(name, 120)
                )
            } else {
                format!(
                    "{}：{}",
                    describe_trigger(&i.trigger_type),
                    truncate(&payload_summary(i), 50)
                )
            }
        })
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

    let recorder = trace::start_turn(
        &state,
        &project_id,
        &member_id,
        &work_label,
        "",
        member.agent_profile_id.as_deref(),
    )
    .await;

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
                    let error = "未配置可用的 Agent（请先在 Agent 接入中添加配置）".to_string();
                    recorder
                        .finish(trace::TURN_STATUS_FAILED, Some(&error))
                        .await;
                    finish_turn(
                        &state,
                        &project,
                        &member,
                        &items,
                        &started_ts,
                        None,
                        Some(error),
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
    let effective_model = resolve_member_model(&member, &profile);
    recorder.set_meta(&effective_model, Some(&profile.id)).await;
    let quota_resume_hint = state.take_quota_resume_hint(&member_id);
    let recovery_resume_hint = state.take_recovery_resume_hint(&member_id);
    let mut instructions = build_instructions(&project, &member, &profile, &items, &context_path.to_string_lossy());
    if quota_resume_hint.is_some() {
        instructions.push_str(
            "\n\n[额度恢复续跑]\n你上一次执行因 Agent 额度用尽被中断。本轮包含上次未完成的事项以及等待期间新到的触发事项；请先检查工作区、工作项与产物现状，从中断处继续，不要重复已经完成的工作。",
        );
    }
    if let Some(hint) = &recovery_resume_hint {
        let session_note = if hint.session_rotated {
            "系统已自动重建一个新的会话继续工作，但项目状态、工作区文件、工作项与产物都已保留。"
        } else {
            "系统保留当前会话并延迟后重试。"
        };
        instructions.push_str(&format!(
            "\n\n[异常恢复续跑]\n你上一次执行因 Agent 异常（{}）被系统中断，此前已连续异常 {} 次。{}请先核对工作区、工作项与产物现状，从中断处继续处理本轮触发事项，不要重复已经完成的工作。",
            hint.anomaly_kind, hint.attempts, session_note
        ));
    }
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
    let prompt = if quota_resume_hint.is_some() {
        format!(
            "{prompt}\n\n[额度恢复续跑] 你上一次执行因 Agent 额度用尽被中断；请先核对工作区、工作项与产物现状，从中断处继续处理本轮触发事项，不要重复已完成的工作。"
        )
    } else {
        prompt
    };
    let prompt = if let Some(hint) = &recovery_resume_hint {
        let session_note = if hint.session_rotated {
            "系统已自动重建会话，项目状态与工作区文件保持不变"
        } else {
            "系统保留会话并延迟重试"
        };
        format!(
            "{prompt}\n\n[异常恢复续跑] 你上一次执行因 Agent 异常（{}）被系统中断（连续异常 {} 次）；{}。请先核对工作区、工作项与产物现状，从中断处继续处理本轮触发事项，不要重复已完成的工作。",
            hint.anomaly_kind, hint.attempts, session_note
        )
    } else {
        prompt
    };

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
    let trace_recorder = recorder.clone();
    let on_activity = if scheduled_only {
        None
    } else {
        let activity_state = state.clone();
        let activity_project = project_id.clone();
        Some(Arc::new(move || {
            activity_state.touch_project_progress(&activity_project);
        }) as Arc<dyn Fn() + Send + Sync>)
    };
    let callbacks = Callbacks {
        on_update: Some(Arc::new(move |notification: SessionNotification| {
            trace_recorder.on_update(&notification.update);
            if let Some(payload) = live_update_payload(&notification.update) {
                let mut payload = payload;
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("member_id".into(), json!(live_member));
                }
                live_state.broadcast(Some(&live_project), "live", payload);
            }
        })),
        on_activity,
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
    let model_name = spec.model.clone();
    let turn_started = Instant::now();
    let outcome = agents::run_turn(spec, cancel.clone()).await;
    let turn_duration_ms = turn_started.elapsed().as_millis() as i64;
    let _ = std::fs::remove_file(&context_path);
    recorder.record_outcome_fallback(&outcome);

    if outcome.cancelled {
        let project_now = collab::get_project(&state, &project_id).await.ok();
        let proj_status = project_now
            .as_ref()
            .map(|p| p.status.clone())
            .unwrap_or_else(|| "archived".to_string());
        let frozen = project_now
            .as_ref()
            .map(|p| p.delivery_submitted || p.accepted_at.is_some())
            .unwrap_or(false);
        let current_member = collab::get_member(&state, &member_id)
            .await
            .unwrap_or_else(|_| member.clone());
        for item in &items {
            let new_status = if proj_status == "archived"
                || current_member.status == "stopped"
                || (frozen && item.trigger_type != "user_message")
            {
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
            json!({
                "project_status": proj_status,
                "member_status": next_status,
                "triggers": items.iter().map(|i| i.trigger_type.clone()).collect::<Vec<_>>()
            }),
        )
        .await;
        recorder
            .finish(trace::TURN_STATUS_CANCELLED, None)
            .await;
        state.broadcast(Some(&project_id), "member", json!({ "member_id": member_id, "status": next_status }));
        state.broadcast(Some(&project_id), "project", json!({ "project_id": project_id }));
        state.notify_scheduler();
        return;
    }

    // 额度/限流提示可能以普通输出文本返回（例如 Antigravity），先统一识别，再决定是否交付/记完成。
    let quota_notice = quota_limit::classify_turn(
        &outcome.output,
        outcome.error.as_deref(),
        Utc::now(),
    );
    let anomaly_notice = if quota_notice.is_none() {
        turn_anomaly::classify_turn(
            &outcome.output,
            outcome.error.as_deref(),
            !outcome.tool_calls.is_empty(),
        )
    } else {
        None
    };

    // 估算口径统一为字符数 / 4（至少 1），历史数据不重算。
    let input_tokens = collab::estimate_usage_tokens(context_text.chars().count());
    let output_tokens = collab::estimate_usage_tokens(
        outcome.output.chars().count() + outcome.thoughts.chars().count(),
    );
    let usage_status = if outcome.error.is_some() || quota_notice.is_some() || anomaly_notice.is_some() {
        "error"
    } else {
        "ok"
    };
    let mut usage_meta = json!({
        "triggers": items.iter().map(|i| i.trigger_type.clone()).collect::<Vec<_>>(),
        "started_at": started_ts,
        "prompt_version": crate::prompts::version(),
    });
    if let Some(anomaly) = &anomaly_notice {
        if let Some(obj) = usage_meta.as_object_mut() {
            obj.insert("anomaly_kind".to_string(), json!(anomaly.kind.as_str()));
        }
    }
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

    if let Some(notice) = quota_notice {
        recorder
            .finish(trace::TURN_STATUS_QUOTA, Some("Agent 额度用尽"))
            .await;
        handle_quota_limit(
            &state,
            &project,
            &member,
            &items,
            outcome.session_id.clone(),
            notice,
        )
        .await;
        return;
    }

    if let Some(anomaly) = &anomaly_notice {
        recorder
            .finish(
                trace::TURN_STATUS_FAILED,
                Some(&format!(
                    "{}：{}",
                    anomaly.kind.label(),
                    truncate(&anomaly.message, 200)
                )),
            )
            .await;
        handle_turn_anomaly(&state, &project, &member, &items, anomaly).await;
        return;
    }

    let trace_status = if outcome.error.is_some() {
        trace::TURN_STATUS_FAILED
    } else {
        trace::TURN_STATUS_COMPLETED
    };
    recorder
        .finish(trace_status, outcome.error.as_deref())
        .await;

    let recovered_anomaly_attempts = if outcome.error.is_none() {
        clear_anomaly_attempts(&state, &member_id).await
    } else {
        0
    };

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

    if recovered_anomaly_attempts > 0 {
        collab::emit_event(
            &state,
            Some(&project_id),
            Some(&member_id),
            "member.turn_recovered",
            &format!("{} 已从轮次异常中自动恢复", member.name),
            json!({
                "member_id": member.id,
                "member_name": member.name,
                "recovered_from": "turn_anomaly",
                "attempts": recovered_anomaly_attempts,
                "triggers": items.iter().map(|i| i.trigger_type.clone()).collect::<Vec<_>>(),
            }),
        )
        .await;
    }

    let output = outcome.output.trim().to_string();
    if !output.is_empty() && outcome.error.is_none() {
        deliver_final_output(&state, &project, &member, &items, &started_ts, &output).await;
    }
    if let Some(error) = &outcome.error {
        collab::emit_event(
            &state,
            Some(&project_id),
            Some(&member_id),
            "member.error",
            &format!("{} 执行失败：{}", member.name, truncate(error, 160)),
            json!({
                "error": error,
                "triggers": items.iter().map(|i| i.trigger_type.clone()).collect::<Vec<_>>()
            }),
        )
        .await;
        if member.kind == "assistant" && output.is_empty() {
            if let Ok(conv) = collab::ensure_conversation(&state, &project_id, "assistant").await {
                let content = format!(
                    "处理消息时遇到问题：{}\n\n请检查 Agent 配置（可在「Agent 接入」中检测可用性）或稍后重试。",
                    truncate(error, 400)
                );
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

/// 额度用尽后的收尾：
/// - 不把额度提示当作成员正常输出交付，也不标记本轮完成；
/// - 原触发事项退回 pending，等待到点自动续跑或用户手动立即重试；
/// - 在内存中记录成员的额度等待状态（不写数据库表）。
async fn handle_quota_limit(
    state: &AppState,
    project: &Project,
    member: &Member,
    items: &[InboxItem],
    session_id: Option<String>,
    notice: quota_limit::QuotaNotice,
) {
    let ts = now();
    let project_now = collab::get_project(state, &project.id)
        .await
        .unwrap_or_else(|_| project.clone());
    let member_now = collab::get_member(state, &member.id)
        .await
        .unwrap_or_else(|_| member.clone());
    let frozen = project_now.delivery_submitted || project_now.accepted_at.is_some();
    let archived = project_now.status == "archived";
    let next_status = if member_now.status == "paused" || member_now.status == "stopped" {
        member_now.status.clone()
    } else {
        "idle".to_string()
    };

    // 保留会话 ID，供额度恢复后继续原会话。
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

    // 原触发事项保留：未归档/未冻结时退回 pending，等待续跑合并处理。
    let mut pending_count = 0usize;
    for item in items {
        let new_status = if archived
            || member_now.status == "stopped"
            || (frozen && item.trigger_type != "user_message")
        {
            "cancelled"
        } else {
            "pending"
        };
        if new_status == "pending" {
            pending_count += 1;
        }
        let _ = sqlx::query("UPDATE inbox SET status = ? WHERE id = ? AND status = 'processing'")
            .bind(new_status)
            .bind(&item.id)
            .execute(state.db())
            .await;
    }

    let can_wait = !archived
        && member_now.status != "stopped"
        && member_now.status != "paused"
        && pending_count > 0;
    if can_wait {
        let now_utc = Utc::now();
        let resume_at = quota_limit::effective_resume_at(&notice, now_utc);
        let reset_at = resume_at.map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
        let detail_message: String = notice.message.trim().chars().take(500).collect();
        let summary = match reset_at.as_deref() {
            Some(at) => format!(
                "{} 额度已用完，预计 {} 自动继续",
                member.name,
                local_clock_label(at)
            ),
            None => format!("{} 额度已用完，恢复时间未知，请手动重试", member.name),
        };
        state.clear_quota_resume_hint(&member.id);
        state.set_quota_wait(QuotaWait {
            project_id: project.id.clone(),
            member_id: member.id.clone(),
            member_name: member.name.clone(),
            message: detail_message.clone(),
            reset_at: reset_at.clone(),
            since: ts.clone(),
        });
        collab::emit_event(
            state,
            Some(&project.id),
            Some(&member.id),
            "member.quota_limited",
            &summary,
            json!({
                "member_id": member.id,
                "member_name": member.name,
                "reset_at": reset_at,
                "auto_resume": reset_at.is_some(),
                "message": detail_message,
                "pending": pending_count,
                "triggers": items.iter().map(|i| i.trigger_type.clone()).collect::<Vec<_>>(),
            }),
        )
        .await;
    }

    state.broadcast(
        Some(&project.id),
        "member",
        json!({ "member_id": member.id, "status": next_status, "quota_wait": state.quota_wait(&member.id) }),
    );
    state.broadcast(Some(&project.id), "project", json!({ "project_id": project.id }));
    state.notify_scheduler();
}

/// 处理轮次异常输出（如 Agent 以普通文本返回“请求超时”）：
/// - 不把异常文案作为正常输出交付，也不把 inbox 记为 done；
/// - 原触发退回 pending，等待恢复后合并重试；
/// - 单成员会话级异常：自动清空 session_id，下一轮新建会话并携带续跑说明；
/// - 同一 Agent Profile 短时间内多成员同时异常：按上游故障退避，不批量换会话；
/// - 连续异常达到上限：熔断进入冷却，通知项目助理做业务重派/决策。
async fn handle_turn_anomaly(
    state: &AppState,
    project: &Project,
    member: &Member,
    items: &[InboxItem],
    anomaly: &turn_anomaly::AnomalyNotice,
) {
    let ts = now();
    let project_now = collab::get_project(state, &project.id)
        .await
        .unwrap_or_else(|_| project.clone());
    let member_now = collab::get_member(state, &member.id)
        .await
        .unwrap_or_else(|_| member.clone());
    let frozen = project_now.delivery_submitted || project_now.accepted_at.is_some();
    let archived = project_now.status == "archived";
    let next_status = if member_now.status == "paused" || member_now.status == "stopped" {
        member_now.status.clone()
    } else {
        "idle".to_string()
    };

    let attempts = increment_anomaly_attempts(state, &member.id).await;
    let max_attempts = anomaly_max_attempts();
    let profile_id = member_now.agent_profile_id.clone().unwrap_or_default();
    let upstream_members = state.record_profile_anomaly(
        &profile_id,
        &member_now.id,
        anomaly_upstream_window_secs(),
    );
    let upstream = upstream_members >= 2;
    let circuit_open = attempts >= max_attempts;
    let rotate = !circuit_open
        && !upstream
        && !archived
        && member_now.status != "paused"
        && member_now.status != "stopped";

    if rotate {
        let _ = sqlx::query(
            "UPDATE project_members SET status = ?, current_work = '', current_depth = 0, last_active_at = ?, session_id = NULL WHERE id = ?",
        )
        .bind(&next_status)
        .bind(&ts)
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

    // 原触发事项退回 pending，等待自动恢复后合并重试；归档/停止/交付冻结时按原规则取消。
    let mut pending_count = 0usize;
    for item in items {
        let new_status = if archived
            || member_now.status == "stopped"
            || (frozen && item.trigger_type != "user_message")
        {
            "cancelled"
        } else {
            "pending"
        };
        if new_status == "pending" {
            pending_count += 1;
        }
        let _ = sqlx::query("UPDATE inbox SET status = ? WHERE id = ? AND status = 'processing'")
            .bind(new_status)
            .bind(&item.id)
            .execute(state.db())
            .await;
    }

    let action = if circuit_open {
        "circuit_open"
    } else if upstream {
        "upstream_wait"
    } else {
        "rotate_session"
    };
    let can_wait = !archived
        && member_now.status != "stopped"
        && member_now.status != "paused"
        && pending_count > 0;
    let mut resume_at: Option<String> = None;
    if can_wait {
        let backoff_secs = if circuit_open {
            anomaly_circuit_cooldown_secs()
        } else if upstream {
            anomaly_upstream_backoff_secs(attempts)
        } else {
            anomaly_session_backoff_secs(attempts)
        };
        let due = (Utc::now() + chrono::Duration::seconds(backoff_secs))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        resume_at = Some(due.clone());
        state.set_recovery_wait(RecoveryWait {
            project_id: project.id.clone(),
            member_id: member.id.clone(),
            member_name: member.name.clone(),
            anomaly_kind: anomaly.kind.as_str().to_string(),
            message: anomaly.message.clone(),
            action: action.to_string(),
            attempts,
            max_attempts,
            session_rotated: rotate,
            upstream,
            resume_at: Some(due),
            since: ts.clone(),
        });
    }

    let label = anomaly.kind.label();
    let summary = match action {
        "circuit_open" => format!(
            "{} 连续 {} 次轮次异常（{}），系统已暂停自动重试并通知项目助理处理",
            member.name, attempts, label
        ),
        "upstream_wait" => format!(
            "{} 本轮异常（{}）；检测到同一 Agent 多成员同时异常，系统暂缓重试，{} 秒后自动探测",
            member.name,
            label,
            resume_at
                .as_deref()
                .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
                .map(|dt| (dt.with_timezone(&Utc) - Utc::now()).num_seconds().max(0))
                .unwrap_or(0)
        ),
        _ => format!(
            "{} 本轮异常（{}），系统已自动重建会话并将在 {} 秒后重试",
            member.name,
            label,
            resume_at
                .as_deref()
                .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
                .map(|dt| (dt.with_timezone(&Utc) - Utc::now()).num_seconds().max(0))
                .unwrap_or(0)
        ),
    };
    let triggers: Vec<String> = items.iter().map(|i| i.trigger_type.clone()).collect();
    collab::emit_event(
        state,
        Some(&project.id),
        Some(&member.id),
        "member.turn_anomaly",
        &summary,
        json!({
            "member_id": member.id,
            "member_name": member.name,
            "member_title": member.title,
            "role_key": member.role_key,
            "anomaly_kind": anomaly.kind.as_str(),
            "message": truncate(&anomaly.message, 500),
            "action": action,
            "attempts": attempts,
            "max_attempts": max_attempts,
            "session_rotated": rotate,
            "upstream": upstream,
            "upstream_members": upstream_members,
            "agent_profile_id": profile_id,
            "pending": pending_count,
            "resume_at": resume_at,
            "triggers": triggers,
        }),
    )
    .await;

    // 首次达到恢复上限时熔断并通知项目助理；后续冷却探测再次失败不重复打扰。
    if circuit_open && attempts == max_attempts && member_now.kind != "assistant" {
        if let Ok(assistant) = collab::assistant_member(state, &project.id).await {
            if assistant.status != "stopped" && assistant.status != "paused" {
                let conv_id = items
                    .iter()
                    .rev()
                    .find_map(|i| i.conversation_id.clone());
                let error_text = format!("{}：{}", label, truncate(&anomaly.message, 200));
                let content = format!(
                    "{} 连续 {} 次出现轮次异常（{}），系统已自动重试并重建会话仍未恢复，已暂停其自动重试进入冷却。请检查其名下工作项与排队事项（当前 {} 项待处理），必要时重新分派或向用户发起业务决策。",
                    member.name, attempts, label, pending_count
                );
                let _ = collab::enqueue_inbox(
                    state,
                    &project.id,
                    &assistant.id,
                    crate::contracts::TriggerType::MemberError.as_str(),
                    None,
                    conv_id.as_deref(),
                    json!({
                        "member_id": member.id,
                        "member_name": member.name,
                        "member_title": member.title,
                        "role_key": member.role_key,
                        "error": error_text,
                        "content": content,
                        "anomaly_kind": anomaly.kind.as_str(),
                        "attempts": attempts,
                        "pending": pending_count,
                    }),
                    1,
                )
                .await;
            }
        }
    }

    state.broadcast(
        Some(&project.id),
        "member",
        json!({
            "member_id": member.id,
            "status": next_status,
            "recovery_wait": state.recovery_wait(&member.id),
        }),
    );
    state.broadcast(
        Some(&project.id),
        "project",
        json!({ "project_id": project.id }),
    );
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
        disabled_models: json!([]),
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
#[cfg(test)]
mod tests {
    use super::deliver::{is_scheduled_idle_output, is_silent_placeholder_output};
    use super::{
        clear_anomaly_attempts, handle_quota_limit, handle_turn_anomaly, increment_anomaly_attempts,
        load_anomaly_attempts, recover_orphaned_turns, release_due_quota_waits,
        release_due_recovery_waits, tick,
    };
    use crate::models::{now, InboxItem};
    use crate::state::AppState;
    use chrono::Utc;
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

    #[tokio::test]
    async fn queues_user_messages_while_assistant_running_until_released() {
        let env = test_env().await;
        insert_project(&env.state, "p1", "active").await;
        insert_member(&env.state, "m_asst", "p1", "working", "", 0).await;
        sqlx::query("UPDATE project_members SET kind = 'assistant', role_key = 'assistant' WHERE id = 'm_asst'")
            .execute(env.state.db())
            .await
            .unwrap();
        env.state
            .inner
            .running_members
            .lock()
            .insert("m_asst".to_string(), "p1".to_string());

        let first = crate::collab::user_send_message(&env.state, "p1", "第一条补充")
            .await
            .unwrap();
        let second = crate::collab::user_send_message(&env.state, "p1", "第二条补充")
            .await
            .unwrap();

        let visible_before: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE project_id = 'p1'")
                .fetch_one(env.state.db())
                .await
                .unwrap();
        assert_eq!(visible_before, 0);
        let queued: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM inbox WHERE project_id = 'p1' AND member_id = 'm_asst' AND trigger_type = 'user_message' AND status = 'pending' AND source_message_id IS NULL",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(queued, 2);

        let released =
            crate::collab::release_queued_user_messages(&env.state, "p1", "m_asst")
                .await
                .unwrap();
        assert_eq!(released, 2);
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT id, content FROM messages WHERE project_id = 'p1' ORDER BY created_at ASC, rowid ASC",
        )
        .fetch_all(env.state.db())
        .await
        .unwrap();
        assert_eq!(
            rows,
            vec![
                (first.id.clone(), "第一条补充".to_string()),
                (second.id.clone(), "第二条补充".to_string())
            ]
        );
        assert_eq!(
            crate::collab::release_queued_user_messages(&env.state, "p1", "m_asst")
                .await
                .unwrap(),
            0
        );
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

    #[tokio::test]
    async fn quota_limit_defers_work_in_memory_and_releases_on_reset() {
        let env = test_env().await;
        insert_project(&env.state, "p1", "active").await;
        insert_member(&env.state, "m1", "p1", "idle", "", 0).await;
        insert_inbox(&env.state, "i1", "p1", "m1", "processing").await;
        insert_inbox(&env.state, "i2", "p1", "m1", "pending").await;
        let project = crate::collab::get_project(&env.state, "p1").await.unwrap();
        let member = crate::collab::get_member(&env.state, "m1").await.unwrap();
        let items: Vec<InboxItem> = sqlx::query_as("SELECT * FROM inbox WHERE id = 'i1'")
            .fetch_all(env.state.db())
            .await
            .unwrap();
        let notice = crate::quota_limit::classify_turn(
            "⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 1h0m0s.",
            None,
            Utc::now(),
        )
        .unwrap();
        handle_quota_limit(&env.state, &project, &member, &items, Some("sid_quota".into()), notice)
            .await;

        let wait = env.state.quota_wait("m1").expect("should enter quota wait");
        assert!(wait.reset_at.is_some());
        let inbox: Vec<(String, String)> =
            sqlx::query_as("SELECT id, status FROM inbox WHERE member_id = 'm1' ORDER BY id")
                .fetch_all(env.state.db())
                .await
                .unwrap();
        assert_eq!(
            inbox,
            vec![
                ("i1".to_string(), "pending".to_string()),
                ("i2".to_string(), "pending".to_string())
            ]
        );
        let session_id: Option<String> =
            sqlx::query_scalar("SELECT session_id FROM project_members WHERE id = 'm1'")
                .fetch_one(env.state.db())
                .await
                .unwrap();
        assert_eq!(session_id.as_deref(), Some("sid_quota"));
        let messages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE project_id = 'p1'")
            .fetch_one(env.state.db())
            .await
            .unwrap();
        assert_eq!(messages, 0);
        let quota_events: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE project_id = 'p1' AND event_type = 'member.quota_limited'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(quota_events, 1);
        let member_errors: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE project_id = 'p1' AND event_type = 'member.error'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(member_errors, 0);

        // tick 期间等待中的成员不会被调度，排队事项保持 pending。
        tick(&env.state).await.unwrap();
        assert!(env.state.inner.running_members.lock().is_empty());
        let i1_status: String = sqlx::query_scalar("SELECT status FROM inbox WHERE id = 'i1'")
            .fetch_one(env.state.db())
            .await
            .unwrap();
        assert_eq!(i1_status, "pending");

        // 到达重置时间后自动清除等待并留下一次性续跑说明，原事项与新消息仍合并为 pending 排队。
        let mut due = env.state.quota_wait("m1").unwrap();
        due.reset_at = Some("2000-01-01T00:00:00.000Z".into());
        env.state.set_quota_wait(due);
        release_due_quota_waits(&env.state).await.unwrap();
        assert!(env.state.quota_wait("m1").is_none());
        assert!(env.state.take_quota_resume_hint("m1").is_some());
        let resumed_events: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE project_id = 'p1' AND event_type = 'member.quota_resumed'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(resumed_events, 1);
        let pending_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM inbox WHERE member_id = 'm1' AND status = 'pending'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(pending_count, 2);
    }

    #[tokio::test]
    async fn quota_without_reset_stays_waiting_until_manual_retry() {
        let env = test_env().await;
        insert_project(&env.state, "p1", "active").await;
        insert_member(&env.state, "m1", "p1", "idle", "", 0).await;
        insert_inbox(&env.state, "i1", "p1", "m1", "processing").await;
        let project = crate::collab::get_project(&env.state, "p1").await.unwrap();
        let member = crate::collab::get_member(&env.state, "m1").await.unwrap();
        let items: Vec<InboxItem> = sqlx::query_as("SELECT * FROM inbox WHERE id = 'i1'")
            .fetch_all(env.state.db())
            .await
            .unwrap();
        let notice = crate::quota_limit::classify_turn(
            "⚠ Individual quota reached. Please upgrade your subscription to increase your limits.",
            None,
            Utc::now(),
        )
        .unwrap();
        handle_quota_limit(&env.state, &project, &member, &items, None, notice).await;
        let wait = env.state.quota_wait("m1").expect("should enter manual wait");
        assert!(wait.reset_at.is_none());
        release_due_quota_waits(&env.state).await.unwrap();
        assert!(env.state.quota_wait("m1").is_some());
    }

    fn timeout_notice() -> crate::turn_anomaly::AnomalyNotice {
        crate::turn_anomaly::classify_turn(
            "⚠ The request timed out waiting for a response from the server. Please try again.",
            None,
            false,
        )
        .expect("timeout warning should classify as anomaly")
    }

    async fn processing_items(state: &AppState, id: &str) -> Vec<InboxItem> {
        sqlx::query("UPDATE inbox SET status = 'processing' WHERE id = ?")
            .bind(id)
            .execute(state.db())
            .await
            .unwrap();
        sqlx::query_as("SELECT * FROM inbox WHERE id = ?")
            .bind(id)
            .fetch_all(state.db())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn timeout_anomaly_requeues_work_and_rotates_session() {
        let env = test_env().await;
        insert_project(&env.state, "p1", "active").await;
        insert_member(&env.state, "m1", "p1", "idle", "", 0).await;
        sqlx::query("UPDATE project_members SET session_id = 'sid_old', agent_profile_id = 'prof1' WHERE id = 'm1'")
            .execute(env.state.db())
            .await
            .unwrap();
        insert_inbox(&env.state, "i1", "p1", "m1", "processing").await;
        insert_inbox(&env.state, "i2", "p1", "m1", "pending").await;
        let project = crate::collab::get_project(&env.state, "p1").await.unwrap();
        let member = crate::collab::get_member(&env.state, "m1").await.unwrap();
        let items = processing_items(&env.state, "i1").await;

        handle_turn_anomaly(&env.state, &project, &member, &items, &timeout_notice()).await;

        let (status, session_id): (String, Option<String>) =
            sqlx::query_as("SELECT status, session_id FROM project_members WHERE id = 'm1'")
                .fetch_one(env.state.db())
                .await
                .unwrap();
        assert_eq!(status, "idle");
        assert_eq!(session_id, None);
        assert_eq!(inbox_status(&env.state, "i1").await, "pending");
        assert_eq!(inbox_status(&env.state, "i2").await, "pending");

        let wait = env.state.recovery_wait("m1").expect("should enter recovery wait");
        assert_eq!(wait.action, "rotate_session");
        assert!(wait.session_rotated);
        assert!(!wait.upstream);
        assert_eq!(wait.attempts, 1);
        assert!(wait.resume_at.is_some());

        let messages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE project_id = 'p1'")
            .fetch_one(env.state.db())
            .await
            .unwrap();
        assert_eq!(messages, 0);
        let anomaly_events: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE project_id = 'p1' AND event_type = 'member.turn_anomaly'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(anomaly_events, 1);
        let turn_done_events: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE project_id = 'p1' AND event_type = 'member.turn_done'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(turn_done_events, 0);

        // 等待期间 tick 不会消费 pending，不产生额外轮次。
        tick(&env.state).await.unwrap();
        assert!(env.state.inner.running_members.lock().is_empty());
        assert_eq!(inbox_status(&env.state, "i1").await, "pending");

        // 到期后清除等待并留下续跑提示，原事项仍合并为 pending 等待下一轮。
        let mut due = env.state.recovery_wait("m1").unwrap();
        due.resume_at = Some("2000-01-01T00:00:00.000Z".into());
        env.state.set_recovery_wait(due);
        release_due_recovery_waits(&env.state).await.unwrap();
        assert!(env.state.recovery_wait("m1").is_none());
        let hint = env.state.take_recovery_resume_hint("m1").expect("resume hint");
        assert!(hint.session_rotated);
        assert_eq!(hint.attempts, 1);
        let pending_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM inbox WHERE member_id = 'm1' AND status = 'pending'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(pending_count, 2);
    }

    #[tokio::test]
    async fn same_profile_parallel_timeouts_are_upstream_and_keep_session() {
        let env = test_env().await;
        insert_project(&env.state, "p1", "active").await;
        insert_member(&env.state, "m1", "p1", "idle", "", 0).await;
        insert_member(&env.state, "m2", "p1", "idle", "", 0).await;
        sqlx::query("UPDATE project_members SET session_id = 'sid_m1', agent_profile_id = 'prof1' WHERE id = 'm1'")
            .execute(env.state.db())
            .await
            .unwrap();
        sqlx::query("UPDATE project_members SET session_id = 'sid_m2', agent_profile_id = 'prof1' WHERE id = 'm2'")
            .execute(env.state.db())
            .await
            .unwrap();
        insert_inbox(&env.state, "i1", "p1", "m1", "processing").await;
        insert_inbox(&env.state, "i2", "p1", "m2", "processing").await;
        let project = crate::collab::get_project(&env.state, "p1").await.unwrap();
        let member1 = crate::collab::get_member(&env.state, "m1").await.unwrap();
        let member2 = crate::collab::get_member(&env.state, "m2").await.unwrap();
        let items1 = processing_items(&env.state, "i1").await;
        let items2 = processing_items(&env.state, "i2").await;

        handle_turn_anomaly(&env.state, &project, &member1, &items1, &timeout_notice()).await;
        let first_wait = env.state.recovery_wait("m1").unwrap();
        assert_eq!(first_wait.action, "rotate_session");
        assert!(first_wait.session_rotated);

        handle_turn_anomaly(&env.state, &project, &member2, &items2, &timeout_notice()).await;
        let second_wait = env.state.recovery_wait("m2").unwrap();
        assert_eq!(second_wait.action, "upstream_wait");
        assert!(second_wait.upstream);
        assert!(!second_wait.session_rotated);

        // 上游故障不退避换会话：m2 原会话保留，便于上游恢复后继续。
        let m2_session: Option<String> =
            sqlx::query_scalar("SELECT session_id FROM project_members WHERE id = 'm2'")
                .fetch_one(env.state.db())
                .await
                .unwrap();
        assert_eq!(m2_session.as_deref(), Some("sid_m2"));
    }

    #[tokio::test]
    async fn repeated_anomaly_circuit_breaks_and_notifies_assistant() {
        let env = test_env().await;
        insert_project(&env.state, "p1", "active").await;
        insert_member(&env.state, "a1", "p1", "idle", "", 0).await;
        sqlx::query("UPDATE project_members SET kind = 'assistant', role_key = 'assistant' WHERE id = 'a1'")
            .execute(env.state.db())
            .await
            .unwrap();
        insert_member(&env.state, "m1", "p1", "idle", "", 0).await;
        sqlx::query("UPDATE project_members SET session_id = 'sid_m1', agent_profile_id = 'prof1' WHERE id = 'm1'")
            .execute(env.state.db())
            .await
            .unwrap();
        insert_inbox(&env.state, "i1", "p1", "m1", "processing").await;
        let project = crate::collab::get_project(&env.state, "p1").await.unwrap();
        let member = crate::collab::get_member(&env.state, "m1").await.unwrap();
        let notice = timeout_notice();

        for _ in 0..3 {
            let items = processing_items(&env.state, "i1").await;
            handle_turn_anomaly(&env.state, &project, &member, &items, &notice).await;
        }

        let wait = env.state.recovery_wait("m1").expect("recovery wait");
        assert_eq!(wait.action, "circuit_open");
        assert_eq!(wait.attempts, 3);
        assert_eq!(wait.max_attempts, 3);
        assert!(!wait.session_rotated);

        let assistant_inbox: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM inbox WHERE member_id = 'a1' AND trigger_type = 'member_error' AND status = 'pending'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(assistant_inbox, 1);
        let anomaly_events: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE project_id = 'p1' AND event_type = 'member.turn_anomaly'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(anomaly_events, 3);
    }

    #[tokio::test]
    async fn anomaly_attempts_are_persisted_and_cleared_after_success() {
        let env = test_env().await;
        insert_project(&env.state, "p1", "active").await;
        insert_member(&env.state, "m1", "p1", "idle", "", 0).await;
        assert_eq!(increment_anomaly_attempts(&env.state, "m1").await, 1);
        assert_eq!(increment_anomaly_attempts(&env.state, "m1").await, 2);
        assert_eq!(load_anomaly_attempts(&env.state, "m1").await, 2);
        assert_eq!(clear_anomaly_attempts(&env.state, "m1").await, 2);
        assert_eq!(load_anomaly_attempts(&env.state, "m1").await, 0);
    }
}
