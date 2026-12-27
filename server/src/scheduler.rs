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
    let scheduled_only = deliver::is_scheduled_only(&items);
    // 非定时任务开始运行即视为项目有新进展，重置无进展计时；纯定时任务轮次不计入。
    if !scheduled_only {
        state.touch_project_progress(&project_id);
    }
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
        "triggers": items.iter().map(|i| i.trigger_type.clone()).collect::<Vec<_>>(),
        "started_at": started_ts,
        "prompt_version": crate::prompts::version(),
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
#[cfg(test)]
mod tests {
    use super::deliver::{is_scheduled_idle_output, is_silent_placeholder_output};
    use super::recover_orphaned_turns;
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
