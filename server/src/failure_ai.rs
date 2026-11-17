//! 失败分类作业。
//!
//! 作业模型里一次 Agent 调用就是一条作业，分类调用也不例外：它在 `jobs` 里
//! 落一行 `role = failure_classify`，自带 Agent、提示词、输出、耗时、费用、
//! 错误与结论。`execution_job_id` 指向被判定作业，审计时能直接对上。
//!
//! 判定只补机械规则定不下来的部分（[`Diagnosis::needs_model_judgement`]），
//! 不改写被判定作业的机械分类，只在视图摘要上标注来源。状态影响有两点：
//! 按模型给出的恢复时间刷新失败 Agent 的冷却；机械诊断没能给出结构化恢复
//! 时间而任务已交回人工时，若 AI 判出明确的限流窗口，补写自动续期请求把
//! 任务拉回冷却等待（仍停在阻塞态或人已裁决过的不动）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use crate::agents::{self, AgentRun, AgentSpec, JobProgress};
use crate::domain::{new_id, now};
use crate::events::{emit, emit_job};
use crate::failure::{
    self, FailureSummary, AI_DONE, AI_FAILED, AI_PENDING, SOURCE_AI, SOURCE_MECHANICAL,
};
use crate::models::*;
use crate::paths;
use crate::state::AppState;

/// 一次判定是有界的：超时、失败都按“没有判定”处理，不重试。
const CLASSIFY_TIMEOUT: Duration = Duration::from_secs(90);
/// 提示词里的证据上限：错误文本加作业输出末尾。
const EXCERPT_CHARS: usize = 4_000;
/// 建议重试时间上限：超过一天按一天冷却，避免长期挂起。
const MAX_RETRY_AFTER_MS: i64 = 24 * 60 * 60 * 1000;
/// 额度耗尽且没有恢复时间时，按长期不可用冷却一天。
const QUOTA_EXHAUSTED_COOLDOWN_MS: i64 = 24 * 60 * 60 * 1000;
/// 进程在判定中途退出（服务重启）留下的运行中作业，超过这个时间不再采信。
const PENDING_STALE_MINUTES: i64 = 30;

const CATEGORIES: &[&str] = &[
    "quota",
    "rate_limit",
    "auth",
    "config",
    "context_limit",
    "content",
    "network",
    "unknown",
];

/// 一次失败结算后交给分类作业的输入。
#[derive(Debug, Clone)]
pub struct FailureEvent {
    pub project_id: String,
    pub task_id: Option<String>,
    pub job_id: Option<String>,
    pub agent_id: Option<String>,
    pub mechanical_kind: String,
    pub error: String,
    /// 机械规则自己定不下来（适配层给出），才值得再问一次模型。
    pub needs_judgement: bool,
}

/// 只有基础设施类失败值得再问一次模型：协议与任务失败有确定的处置路径，
/// 模型判定不会改变它。
fn worth_classifying(event: &FailureEvent) -> bool {
    if std::env::var("DOMO_FAILURE_CLASSIFY").is_ok_and(|value| value == "0") {
        return false;
    }
    if !event.needs_judgement || event.error.trim().is_empty() {
        return false;
    }
    matches!(
        event.mechanical_kind.as_str(),
        FAILURE_RATE_LIMIT | FAILURE_TRANSIENT | FAILURE_PERMANENT
    )
}

/// 结算完成后调用。分类本身就是一条作业：先落库再后台执行，结算不等它。
pub fn schedule(state: &AppState, event: FailureEvent) {
    if !worth_classifying(&event) {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = classify(state, event).await {
            tracing::warn!(error = %error, "失败分类作业未完成");
        }
    });
}

async fn classify(state: AppState, event: FailureEvent) -> Result<()> {
    if state.is_shutting_down() {
        return Ok(());
    }
    let Some(project) = crate::replan::load_project(&state.db, &event.project_id).await? else {
        return Ok(());
    };
    if project.status.as_deref() == Some(STATUS_ARCHIVED) {
        return Ok(());
    }
    let source = match event.job_id.as_deref() {
        Some(job_id) => crate::runner::load_job(&state.db, job_id).await?,
        None => None,
    };
    let excluded = event.agent_id.clone().into_iter().collect::<Vec<_>>();
    let Some(agent) = pick_agent(&state, &project.id, &excluded).await? else {
        return Ok(());
    };

    let job_id = new_id("job");
    let job_dir = paths::job_dir(&PathBuf::from(&project.workspace), &job_id);
    let control = paths::control_dir(
        &paths::project_checkouts(&state.cfg.worktree_root, &project.id),
        &job_id,
    );
    tokio::fs::create_dir_all(&job_dir).await?;
    tokio::fs::create_dir_all(&control).await?;
    // 控制目录是空目录、默认不可写；判定文件放在被显式授权的作业目录里。
    let verdict_path = job_dir.join("verdict.json");
    let _ = tokio::fs::remove_file(&verdict_path).await;
    let prompt = prompt(&event, source.as_ref(), &verdict_path);

    open_job(
        &state.db,
        &job_id,
        &project.id,
        &agent.id,
        &prompt,
        event.job_id.as_deref(),
        &now(),
    )
    .await?;
    emit_job(
        &state.db,
        &state.bus,
        Some(&project.id),
        event.task_id.as_deref(),
        Some(&job_id),
        "job_queued",
        format!(
            "失败分类作业已派发给 {}（机械判定 {}）",
            agent.name,
            kind_label(&event.mechanical_kind)
        ),
    )
    .await;

    let spec = AgentSpec {
        job_id: job_id.clone(),
        role: JOB_ROLE_FAILURE_CLASSIFY.to_string(),
        cwd: control,
        job_dir: job_dir.clone(),
        writable_dirs: vec![job_dir.clone()],
        prompt: prompt.clone(),
        original_prompt: prompt,
        session_id: None,
        continuation: false,
        progress: JobProgress::new(),
    };
    state.register_job(job_dir.clone());
    let run = agents::execute(&agent, &spec, CLASSIFY_TIMEOUT).await;
    state.unregister_job(&job_dir);
    let run = match run {
        Ok(run) => run,
        Err(error) => {
            let reason = format!("调用 {} 失败：{error}", agent.name);
            settle(
                &state,
                &job_id,
                &project.id,
                event.task_id.as_deref(),
                &agent,
                &reason,
            )
            .await?;
            return Ok(());
        }
    };
    // 与普通作业同一条用量结算：费用必须记在这条作业上，账目才对得上。
    let usage = agents::finish_job(agents::FinishContext {
        agent: &agent,
        job_id: &job_id,
        session_id: run.session_id.as_deref(),
        process_failed: run.process_failure(),
        shutting_down: state.is_shutting_down(),
    })
    .await;
    let mut run = run;
    run.usage = agents::apply_usage(run.usage, usage);
    let _ = tokio::fs::write(job_dir.join("stdout.log"), &run.stdout).await;
    let _ = tokio::fs::write(job_dir.join("stderr.log"), &run.stderr).await;

    if run.process_failure() {
        let reason = format!(
            "分类进程退出码 {:?}：{}",
            run.exit_code,
            agents::failure_text(&agent, &run)
        );
        fail_with_run(
            &state,
            &job_id,
            &project.id,
            event.task_id.as_deref(),
            &run,
            &reason,
        )
        .await?;
        return Ok(());
    }
    if let Some(reported) = run.reported_error.as_deref() {
        let reason = format!("分类进程报告失败：{reported}");
        fail_with_run(
            &state,
            &job_id,
            &project.id,
            event.task_id.as_deref(),
            &run,
            &reason,
        )
        .await?;
        return Ok(());
    }

    let raw = match read_verdict(&job_dir, &run).await {
        Ok(raw) => raw,
        Err(error) => {
            let reason = format!("{error:#}");
            fail_with_run(
                &state,
                &job_id,
                &project.id,
                event.task_id.as_deref(),
                &run,
                &reason,
            )
            .await?;
            return Ok(());
        }
    };
    let verdict = match parse_verdict(&raw) {
        Ok(verdict) => verdict.verified(),
        Err(error) => {
            let reason = format!("判定不可用：{error}");
            fail_with_run(
                &state,
                &job_id,
                &project.id,
                event.task_id.as_deref(),
                &run,
                &reason,
            )
            .await?;
            return Ok(());
        }
    };

    let result = json!({
        "category": verdict.category,
        "retry_after_seconds": verdict.retry_after_ms.map(|ms| ms / 1000),
        "mechanical_kind": event.mechanical_kind,
        "source_job": event.job_id,
    })
    .to_string();
    crate::runner::record_outcome(
        &state,
        &job_id,
        JOB_STATUS_SUCCEEDED,
        Some(&result),
        &run,
        None,
        Some(verdict.kind),
    )
    .await?;
    apply_effects(
        &state,
        &event,
        &verdict.category,
        verdict.retry_after_ms,
        &job_id,
    )
    .await?;
    // AI 判出明确恢复时间时，补机械结算时缺席的自动等待：把仍阻塞的任务拉回
    // 队列冷却，等原 Agent 恢复后继续原会话。
    try_auto_resume(&state, &event, source.as_ref(), &verdict, &job_id).await?;
    emit_job(
        &state.db,
        &state.bus,
        Some(&project.id),
        event.task_id.as_deref(),
        Some(&job_id),
        "job_finished",
        format!(
            "失败分类作业完成：{}（机械判定 {}）",
            category_label(&verdict.category),
            kind_label(&event.mechanical_kind)
        ),
    )
    .await;
    Ok(())
}

/// 落一条分类作业。字段与普通作业一致：Agent、提示词、开始时间，以及被判定
/// 作业的标识；状态从 `running` 开始，由结算写最终结果。
async fn open_job(
    pool: &sqlx::SqlitePool,
    job_id: &str,
    project_id: &str,
    agent_id: &str,
    prompt: &str,
    source_job_id: Option<&str>,
    at: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO jobs (id, project_id, task_id, role, agent_id, status, attempt, prompt, \
         started_at, execution_job_id, created_at) \
         VALUES (?, ?, NULL, ?, ?, ?, 1, ?, ?, ?, ?)",
    )
    .bind(job_id)
    .bind(project_id)
    .bind(JOB_ROLE_FAILURE_CLASSIFY)
    .bind(agent_id)
    .bind(JOB_STATUS_RUNNING)
    .bind(prompt)
    .bind(at)
    .bind(source_job_id)
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

/// 分类调用没有产出判定时把作业结算为失败，原因写进作业本身。
async fn settle(
    state: &AppState,
    job_id: &str,
    project_id: &str,
    task_id: Option<&str>,
    agent: &AgentRow,
    reason: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE jobs SET status = ?, error = ?, finished_at = ? WHERE id = ? AND status = ?",
    )
    .bind(JOB_STATUS_FAILED)
    .bind(reason)
    .bind(now())
    .bind(job_id)
    .bind(JOB_STATUS_RUNNING)
    .execute(&state.db)
    .await?;
    emit_job(
        &state.db,
        &state.bus,
        Some(project_id),
        task_id,
        Some(job_id),
        "job_finished",
        format!(
            "失败分类作业失败（{}）：{}",
            agent.name,
            failure::one_line(reason, 120)
        ),
    )
    .await;
    Ok(())
}

/// 有运行现场时的失败结算：输出、退出码、耗时、费用与普通作业一样入库。
async fn fail_with_run(
    state: &AppState,
    job_id: &str,
    project_id: &str,
    task_id: Option<&str>,
    run: &AgentRun,
    reason: &str,
) -> Result<()> {
    crate::runner::record_outcome(
        state,
        job_id,
        JOB_STATUS_FAILED,
        None,
        run,
        Some(reason),
        None,
    )
    .await?;
    emit_job(
        &state.db,
        &state.bus,
        Some(project_id),
        task_id,
        Some(job_id),
        "job_finished",
        format!("失败分类作业失败：{}", failure::one_line(reason, 120)),
    )
    .await;
    Ok(())
}

async fn read_verdict(job_dir: &std::path::Path, run: &AgentRun) -> Result<String> {
    for name in ["verdict.json", "result.json"] {
        if let Ok(raw) = tokio::fs::read_to_string(job_dir.join(name)).await {
            return Ok(raw);
        }
    }
    // 有些适配器不落文件，把模型回复留在输出流里。
    verdict_from_stream(&run.stdout).ok_or_else(|| anyhow!("分类没有写出 verdict.json"))
}

/// 判定结果只产生一个实际后果：按恢复时间更新失败 Agent 的冷却。被判定作业
/// 与任务的机械分类保持原样，供界面标注来源与对照。
async fn apply_effects(
    state: &AppState,
    event: &FailureEvent,
    category: &str,
    retry_after_ms: Option<i64>,
    classify_job_id: &str,
) -> Result<()> {
    if let Some(agent_id) = &event.agent_id {
        let cooldown = match (category, retry_after_ms) {
            ("quota", Some(ms)) | ("rate_limit", Some(ms)) => Some(ms),
            // 额度耗尽且没有恢复时间：按长期不可用冷却，避免再次派给同一 Agent。
            ("quota", None) => Some(QUOTA_EXHAUSTED_COOLDOWN_MS),
            _ => None,
        };
        if let Some(ms) = cooldown.filter(|ms| *ms > 0) {
            let until = (Utc::now() + chrono::Duration::milliseconds(ms)).to_rfc3339();
            sqlx::query(
                "UPDATE agents SET cooldown_until = CASE WHEN cooldown_until IS NULL OR \
                 cooldown_until < ? THEN ? ELSE cooldown_until END, updated_at = ? WHERE id = ?",
            )
            .bind(&until)
            .bind(&until)
            .bind(now())
            .bind(agent_id)
            .execute(&state.db)
            .await?;
        }
    }
    let label = match event.task_id.as_deref() {
        Some(task_id) => sqlx::query_scalar::<_, String>("SELECT key FROM tasks WHERE id = ?")
            .bind(task_id)
            .fetch_optional(&state.db)
            .await?
            .unwrap_or_else(|| "任务".into()),
        None => "项目作业".into(),
    };
    emit(
        &state.db,
        &state.bus,
        Some(&event.project_id),
        event.task_id.as_deref(),
        "failure_classified",
        format!(
            "{label}失败分类：{}（分类作业 {}，机械判定 {}）",
            category_label(category),
            classify_job_id,
            kind_label(&event.mechanical_kind)
        ),
    )
    .await;
    Ok(())
}

/// AI 补判要触发自动等待，需与机械闸门同宽：限流档、明确恢复时间、会话仍可
/// 继续且未用完续期额度。额度类没有恢复时间的补判属于长期不可用，仍交人工。
fn ai_auto_resume_eligible(
    kind: &str,
    retry_after_ms: Option<i64>,
    record: &crate::continuation::Checkpoint,
) -> bool {
    kind == FAILURE_RATE_LIMIT
        && retry_after_ms.is_some_and(|ms| ms > 0)
        && record.eligible
        && record.turns < crate::continuation::MAX_CONTINUES
        && !record.diagnostic.session_unavailable()
}

/// 机械诊断没拿到结构化恢复时间时，任务可能已经被 `block_interrupted` 交回人工。
/// AI 补判若给出明确恢复时间，这里补写与机械路径相同的续期请求，把任务从阻塞
/// 拉回冷却等待，由原 Agent 冷却到期后续原会话。人已经继续/换人/新会话，或
/// 原作业不再可续时，一律不覆盖。
async fn try_auto_resume(
    state: &AppState,
    event: &FailureEvent,
    source: Option<&JobRow>,
    verdict: &Verified,
    classify_job_id: &str,
) -> Result<()> {
    let Some(source) = source else {
        return Ok(());
    };
    if source.status != JOB_STATUS_FAILED
        || source.agent_id.is_none()
        || matches!(source.role.as_str(), JOB_ROLE_REPLAN_REVIEW | "merge_conflict")
    {
        return Ok(());
    }
    let workspace: String = sqlx::query_scalar("SELECT workspace FROM projects WHERE id = ?")
        .bind(&source.project_id)
        .fetch_optional(&state.db)
        .await?
        .unwrap_or_default();
    let dir = paths::job_dir(&PathBuf::from(workspace), &source.id);
    let Ok(record) = crate::continuation::load(&dir).await else {
        return Ok(());
    };
    if !ai_auto_resume_eligible(&verdict.kind, verdict.retry_after_ms, &record) {
        return Ok(());
    }

    // 与机械结算用同一把锁；锁内复查作业与人是否动过，避免覆盖人工裁决。
    let _guard = state.schedule_lock.lock().await;
    let Some(current) = crate::runner::load_job(&state.db, &source.id).await? else {
        return Ok(());
    };
    if current.status != JOB_STATUS_FAILED || current.agent_id.is_none() {
        return Ok(());
    }
    if let Some(task_id) = source.task_id.as_deref() {
        let status: Option<String> = sqlx::query_scalar("SELECT status FROM tasks WHERE id = ?")
            .bind(task_id)
            .fetch_optional(&state.db)
            .await?;
        if status.as_deref() != Some(STATUS_BLOCKED) {
            return Ok(());
        }
        let existing: Option<String> =
            sqlx::query_scalar("SELECT job_id FROM retry_requests WHERE task_id = ?")
                .bind(task_id)
                .fetch_optional(&state.db)
                .await?;
        if existing.is_some() {
            return Ok(());
        }
    } else {
        let status: Option<String> = sqlx::query_scalar("SELECT status FROM projects WHERE id = ?")
            .bind(&source.project_id)
            .fetch_optional(&state.db)
            .await?;
        if status.as_deref() != Some(STATUS_BLOCKED) {
            return Ok(());
        }
        let existing: Option<String> =
            sqlx::query_scalar("SELECT job_id FROM project_continuations WHERE project_id = ?")
                .bind(&source.project_id)
                .fetch_optional(&state.db)
                .await?;
        if existing.is_some() {
            return Ok(());
        }
    }

    let until = verdict
        .retry_after_ms
        .map(|delay| {
            chrono::Duration::try_milliseconds(delay)
                .and_then(|duration| chrono::Utc::now().checked_add_signed(duration))
                .unwrap_or(chrono::DateTime::<chrono::Utc>::MAX_UTC)
                .to_rfc3339()
        });
    let Some(until) = until else {
        return Ok(());
    };
    let reason = format!(
        "失败分类 {} 判定存在明确恢复时间：{}；自动等待冷却后继续原会话",
        classify_job_id,
        failure::one_line(&event.error, 140)
    );
    if let Err(error) = crate::continuation::queue_auto_resume(
        state,
        &current,
        crate::domain::FailureKind::RateLimit,
        &until,
        &reason,
    )
    .await
    {
        tracing::warn!(job = %source.id, error = %error, "AI 分类自动等待写入失败，保持人工选择");
    }
    Ok(())
}

fn category_label(category: &str) -> &'static str {
    match category {
        "quota" => "额度耗尽",
        "rate_limit" => "限流",
        "auth" => "认证失败",
        "config" => "配置错误",
        "context_limit" => "上下文超限",
        "content" => "内容不合规",
        "network" => "网络波动",
        _ => "无法判定",
    }
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        FAILURE_RATE_LIMIT => "限流",
        FAILURE_TRANSIENT => "供应商波动",
        FAILURE_PERMANENT => "永久错误",
        FAILURE_PROTOCOL => "协议失败",
        FAILURE_TASK => "任务失败",
        _ => "未分类",
    }
}

/// 判定结果落到机械分类的档位：程序只需要知道是否换人、冷却多久。
fn map_category(category: &str, retry_after_ms: Option<i64>) -> (&'static str, Option<i64>) {
    match category {
        // 额度耗尽只有给出恢复时间才值得等；否则视为长期不可用，直接换人。
        "quota" => match retry_after_ms.filter(|ms| *ms > 0) {
            Some(ms) => (FAILURE_RATE_LIMIT, Some(ms)),
            None => (FAILURE_PERMANENT, None),
        },
        "rate_limit" => (FAILURE_RATE_LIMIT, retry_after_ms.filter(|ms| *ms > 0)),
        "auth" | "config" | "context_limit" => (FAILURE_PERMANENT, None),
        "content" => (FAILURE_TASK, None),
        _ => (FAILURE_TRANSIENT, None),
    }
}

struct Verdict {
    category: String,
    retry_after_seconds: Option<i64>,
}

struct Verified {
    category: String,
    kind: &'static str,
    retry_after_ms: Option<i64>,
}

impl Verdict {
    fn verified(self) -> Verified {
        let category = if CATEGORIES.contains(&self.category.as_str()) {
            self.category
        } else {
            "unknown".to_string()
        };
        let retry_after_ms = self
            .retry_after_seconds
            .map(|seconds| seconds.clamp(0, MAX_RETRY_AFTER_MS / 1000) * 1000)
            .filter(|ms| *ms > 0);
        let (kind, retry_after_ms) = map_category(&category, retry_after_ms);
        Verified {
            category,
            kind,
            retry_after_ms,
        }
    }
}

/// 选人：项目池里按 规划者 → 执行者 → 验收者 的顺序，同一角色按优先级；
/// 都不可用时用整个已启用池兜底。刚失败的 Agent 先跳过，没有别人时再考虑。
async fn pick_agent(
    state: &AppState,
    project_id: &str,
    excluded: &[String],
) -> Result<Option<AgentRow>> {
    crate::db::ensure_project_agents(&state.db, project_id).await?;
    let members = sqlx::query_as::<_, ProjectAgentRow>(
        "SELECT * FROM project_agents WHERE project_id = ? AND enabled = 1 \
         ORDER BY priority ASC, agent_id ASC",
    )
    .bind(project_id)
    .fetch_all(&state.db)
    .await?;
    let agents = sqlx::query_as::<_, AgentRow>("SELECT * FROM agents")
        .fetch_all(&state.db)
        .await?;
    let busy = busy_counts(&state.db).await?;

    let pinned = std::env::var("DOMO_FAILURE_CLASSIFY_AGENT").ok();
    let mut order: Vec<&AgentRow> = Vec::new();
    if let Some(name) = pinned.as_deref() {
        order.extend(agents.iter().filter(|agent| agent.name == name));
    }
    for role in [ROLE_PLANNER, ROLE_EXECUTOR, ROLE_VERIFIER] {
        for member in members.iter().filter(|member| member.role == role) {
            if let Some(agent) = agents.iter().find(|agent| agent.id == member.agent_id) {
                order.push(agent);
            }
        }
    }
    // 兜底：任何已启用、具备任一调度角色的 Agent。
    for agent in &agents {
        if agent.enabled != 0
            && parse_string_list(&agent.roles)
                .iter()
                .any(|role| matches!(role.as_str(), ROLE_PLANNER | ROLE_EXECUTOR | ROLE_VERIFIER))
        {
            order.push(agent);
        }
    }
    // 第一轮只看并发，不看冷却：判定是一次只读的小调用，别的 Agent 的冷却
    // 多半是历史残留，不该挡住“这次失败到底该怎么处置”。刚失败的那个仍然
    // 跳过——它很可能就是额度用尽的那一个，再问一遍只会再撞一次。
    for (allow_excluded, enforce_cooldown) in [(false, false), (true, true)] {
        for agent in &order {
            if agent.enabled == 0 || !available(agent, &busy, enforce_cooldown) {
                continue;
            }
            if !allow_excluded && excluded.contains(&agent.id) {
                continue;
            }
            return Ok(Some((*agent).clone()));
        }
    }
    Ok(None)
}

async fn busy_counts(pool: &sqlx::SqlitePool) -> Result<HashMap<String, i64>> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT agent_id, COUNT(*) FROM jobs WHERE status = 'running' AND agent_id IS NOT NULL \
         GROUP BY agent_id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

fn available(agent: &AgentRow, busy: &HashMap<String, i64>, enforce_cooldown: bool) -> bool {
    if enforce_cooldown {
        if let Some(until) = agent.cooldown_until.as_deref() {
            if let Ok(until) = DateTime::parse_from_rfc3339(until) {
                if until.with_timezone(&Utc) > Utc::now() {
                    return false;
                }
            }
        }
    }
    busy.get(&agent.id).copied().unwrap_or(0) < agent.max_concurrency.max(1)
}

fn parse_verdict(raw: &str) -> Result<Verdict> {
    let value = crate::domain::extract_json(raw).ok_or_else(|| anyhow!("判定不是合法 JSON"))?;
    let category = value
        .get("category")
        .and_then(Value::as_str)
        .map(|category| category.trim().to_lowercase())
        .filter(|category| !category.is_empty())
        .ok_or_else(|| anyhow!("判定缺少 category"))?;
    let retry_after_seconds = value
        .get("retry_after_seconds")
        .and_then(Value::as_i64)
        .or_else(|| {
            value
                .get("retry_after_seconds")
                .and_then(Value::as_f64)
                .map(|value| value.round() as i64)
        })
        .or_else(|| {
            value
                .get("retry_after_seconds")
                .and_then(Value::as_str)
                .and_then(|value| value.trim().parse::<i64>().ok())
        });
    Ok(Verdict {
        category,
        retry_after_seconds,
    })
}

/// 兜底：有些适配器不落文件，把模型回复留在输出流里。最后一条带 category
/// 的对象就是判定。
fn verdict_from_stream(stdout: &str) -> Option<String> {
    stdout.lines().rev().find_map(|line| {
        let start = line.find('{')?;
        let value: Value = serde_json::from_str(line[start..].trim()).ok()?;
        let verdict = find_verdict(&value)?;
        serde_json::to_string(&verdict).ok()
    })
}

fn find_verdict(value: &Value) -> Option<Value> {
    match value {
        Value::Object(map) => {
            if map.get("category").and_then(Value::as_str).is_some() {
                return Some(value.clone());
            }
            map.values().find_map(find_verdict)
        }
        Value::Array(items) => items.iter().find_map(find_verdict),
        Value::String(text) => serde_json::from_str::<Value>(text.trim())
            .ok()
            .and_then(|value| find_verdict(&value)),
        _ => None,
    }
}

fn prompt(event: &FailureEvent, source: Option<&JobRow>, verdict_path: &std::path::Path) -> String {
    let mut excerpt: String = event.error.chars().take(EXCERPT_CHARS).collect();
    // 存库文本只有一句话；碰到“跑起来了但没认出错误事件”的情况，把作业输出
    // 的末尾一并给模型，避免只凭一句“没有可上报的错误”猜。
    let thin = excerpt.trim().is_empty() || excerpt.contains(agents::NO_DETAIL_TEXT);
    if thin {
        if let Some(source) = source {
            let tail = format!(
                "{}\n{}",
                source.stderr.as_deref().unwrap_or_default(),
                source.stdout.as_deref().unwrap_or_default()
            );
            let tail: String = tail
                .chars()
                .rev()
                .take(EXCERPT_CHARS)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            if !tail.trim().is_empty() {
                excerpt = format!("{excerpt}\n\n## 作业输出末尾\n```\n{tail}\n```");
            }
        }
    }
    format!(
        "你是 DOMO 的失败分类器。判断下面这次 Agent 失败会如何影响自动重试，只回答类别和建议重试时间。\n\n\
         ## 机械判定（供参考）\n{kind}\n\n\
         ## 当前时间（UTC）\n{now}\n\n\
         ## 错误原文\n```\n{excerpt}\n```\n\n\
         ## 输出要求\n\
         把结果写入文件：{path}\n\
         只写这一个文件，不修改其他文件，不运行其他命令，不解释。\n\
         文件内容是一个 JSON 对象：\n\
         {{\"category\": \"quota|rate_limit|auth|config|context_limit|content|network|unknown\", \
         \"retry_after_seconds\": 整数或 null}}\n\n\
         category 定义：\n\
         - quota：账号或套餐额度耗尽（5 小时 / 日 / 月额度）。\n\
         - rate_limit：短时频率限制（RPM / TPM / 并发）。\n\
         - auth：认证或授权失败（401 / 403、无效密钥）。\n\
         - config：配置错误（模型名不存在、参数非法、命令模板错误）。\n\
         - context_limit：上下文长度超限。\n\
         - content：模型拒绝或内容过滤。\n\
         - network：网络、DNS、连接中断或服务端 5xx 抖动。\n\
         - unknown：无法判断。\n\n\
         ## retry_after_seconds 怎么填\n\
         它唯一的用途是告诉调度器这个 Agent 最早多久后可以再用。给一个上界远比填 null 有用：\
         填 null 会让这个 Agent 被冷却一整天，给上界只冷却到恢复时间。\n\
         因此只要原文提到周期或时间，就给出秒数，不要因为不知道窗口起点就填 null：\n\
         - \"5-hour limit\" / \"5 小时额度\" / \"5 小时窗口\" → 18000\n\
         - \"daily limit\" / \"24 小时\" / \"每日额度\" → 86400\n\
         - \"weekly\" / \"monthly\" / \"每周\" / \"每月\" → 86400（上限是一天，按 86400 封顶）\n\
         - \"retry after 30\" / \"请 30 秒后重试\" / \"Retry-After: 120\" → 30 / 120\n\
         - 原文给出恢复时刻（如 \"resets at 18:00\"）→ 用该时刻减去上面的当前时间；算不出就按同类周期的整窗\n\
         窗口起点未知时按整窗计：5 小时额度耗尽最坏等 5 小时，不是长期不可用。\n\
         只有原文完全没有任何时间或周期线索（例如只有一条 429 状态码）时才填 null。\n\n\
         retry_after_seconds 取 0 到 86400 的整数。判断只依据上面的证据，允许按上述规则推算上界。\n",
        kind = kind_label(&event.mechanical_kind),
        now = Utc::now().to_rfc3339(),
        path = verdict_path.display()
    )
}

/// 一次失败在 `jobs` 里对应的分类作业（`role = failure_classify`）。
pub struct Judgement {
    pub state: String,
    pub kind: Option<String>,
    pub category: Option<String>,
    pub retry_after_ms: Option<i64>,
    pub mechanical_kind: Option<String>,
}

impl Judgement {
    fn from_row(row: &JobRow) -> Self {
        let payload: Option<Value> = row.result.as_deref().and_then(crate::domain::extract_json);
        let state = match row.status.as_str() {
            JOB_STATUS_RUNNING if stale(row) => AI_FAILED,
            JOB_STATUS_RUNNING => AI_PENDING,
            JOB_STATUS_SUCCEEDED => AI_DONE,
            _ => AI_FAILED,
        };
        let mechanical = payload
            .as_ref()
            .and_then(|value| value.get("mechanical_kind"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let retry_after_ms = payload
            .as_ref()
            .and_then(|value| value.get("retry_after_seconds"))
            .and_then(Value::as_i64)
            .map(|seconds| seconds * 1000);
        Self {
            state: state.to_string(),
            kind: row.failure_kind.clone(),
            category: payload
                .as_ref()
                .and_then(|value| value.get("category"))
                .and_then(Value::as_str)
                .map(str::to_string),
            retry_after_ms,
            mechanical_kind: mechanical,
        }
    }
}

fn stale(row: &JobRow) -> bool {
    let started = row.started_at.as_deref().unwrap_or(&row.created_at);
    DateTime::parse_from_rfc3339(started)
        .map(|at| {
            at.with_timezone(&Utc) < Utc::now() - chrono::Duration::minutes(PENDING_STALE_MINUTES)
        })
        .unwrap_or(true)
}

/// 把分类作业的结论叠加到视图摘要上。机械结论保留在 mechanical_kind，界面据此
/// 标注来源；判定进行中或失败时仍展示机械结论。
pub fn apply_summary(slot: &mut Option<FailureSummary>, judgement: Option<&Judgement>) {
    let Some(judgement) = judgement else {
        return;
    };
    let Some(summary) = slot.as_mut() else {
        return;
    };
    summary.mechanical_kind = Some(
        judgement
            .mechanical_kind
            .clone()
            .unwrap_or_else(|| summary.kind.clone()),
    );
    summary.ai_state = judgement.state.clone();
    if judgement.state == AI_DONE {
        summary.source = SOURCE_AI.to_string();
        if let Some(kind) = judgement.kind.as_deref() {
            summary.kind = kind.to_string();
        }
        summary.ai_category = judgement.category.clone();
        if judgement.retry_after_ms.is_some() {
            summary.retry_after_ms = judgement.retry_after_ms;
        }
    } else {
        summary.source = SOURCE_MECHANICAL.to_string();
    }
}

const CLASSIFY_SELECT: &str = "SELECT * FROM jobs WHERE role = 'failure_classify'";

pub async fn attach_tasks(
    pool: &sqlx::SqlitePool,
    project_id: &str,
    tasks: &mut [TaskView],
) -> Result<()> {
    let jobs = sqlx::query_as::<_, JobRow>(&format!(
        "{CLASSIFY_SELECT} AND project_id = ? ORDER BY rowid DESC"
    ))
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    if jobs.is_empty() {
        return Ok(());
    }
    let owners: HashMap<String, Option<String>> = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT id, task_id FROM jobs WHERE project_id = ?",
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();
    let mut latest: HashMap<&str, Judgement> = HashMap::new();
    for job in &jobs {
        let Some(owner) = job.execution_job_id.as_deref() else {
            continue;
        };
        let Some(Some(task_id)) = owners.get(owner) else {
            continue;
        };
        latest
            .entry(task_id.as_str())
            .or_insert_with(|| Judgement::from_row(job));
    }
    for task in tasks.iter_mut() {
        apply_summary(&mut task.failure_summary, latest.get(task.id.as_str()));
    }
    Ok(())
}

pub async fn attach_jobs(
    pool: &sqlx::SqlitePool,
    project_id: &str,
    jobs: &mut [JobSummary],
) -> Result<()> {
    let rows = sqlx::query_as::<_, JobRow>(&format!(
        "{CLASSIFY_SELECT} AND project_id = ? ORDER BY rowid DESC"
    ))
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut latest: HashMap<&str, Judgement> = HashMap::new();
    for row in &rows {
        if let Some(owner) = row.execution_job_id.as_deref() {
            latest
                .entry(owner)
                .or_insert_with(|| Judgement::from_row(row));
        }
    }
    for job in jobs.iter_mut() {
        apply_summary(&mut job.failure_summary, latest.get(job.id.as_str()));
    }
    Ok(())
}

pub async fn attach_task(pool: &sqlx::SqlitePool, task: &mut TaskView) -> Result<()> {
    let judgement = latest_for_task(pool, &task.id).await?;
    apply_summary(&mut task.failure_summary, judgement.as_ref());
    Ok(())
}

pub async fn task_summary(pool: &sqlx::SqlitePool, task: &TaskRow) -> Option<FailureSummary> {
    let mut summary = failure::summarize_classified(
        task.last_error.as_deref(),
        task.last_failure_kind.as_deref(),
    );
    let judgement = latest_for_task(pool, &task.id).await.ok().flatten();
    apply_summary(&mut summary, judgement.as_ref());
    summary
}

pub async fn job_summary(pool: &sqlx::SqlitePool, job: &JobRow) -> Option<FailureSummary> {
    let mut summary =
        failure::summarize_classified(job.error.as_deref(), job.failure_kind.as_deref());
    let judgement = latest_for_job(pool, &job.id).await.ok().flatten();
    apply_summary(&mut summary, judgement.as_ref());
    summary
}

async fn latest_for_task(pool: &sqlx::SqlitePool, task_id: &str) -> Result<Option<Judgement>> {
    let row = sqlx::query_as::<_, JobRow>(&format!(
        "{CLASSIFY_SELECT} AND execution_job_id IN (SELECT id FROM jobs WHERE task_id = ?) \
         ORDER BY rowid DESC LIMIT 1"
    ))
    .bind(task_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(Judgement::from_row))
}

async fn latest_for_job(pool: &sqlx::SqlitePool, job_id: &str) -> Result<Option<Judgement>> {
    let row = sqlx::query_as::<_, JobRow>(&format!(
        "{CLASSIFY_SELECT} AND execution_job_id = ? ORDER BY rowid DESC LIMIT 1"
    ))
    .bind(job_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(Judgement::from_row))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(error: &str) -> FailureEvent {
        FailureEvent {
            project_id: "prj".into(),
            task_id: Some("tsk".into()),
            job_id: Some("job".into()),
            agent_id: Some("agt".into()),
            mechanical_kind: FAILURE_RATE_LIMIT.into(),
            error: error.into(),
            needs_judgement: true,
        }
    }

    fn classify_job(status: &str, result: Option<Value>) -> JobRow {
        JobRow {
            execution_job_id: Some("job_source".into()),
            contract_id: None,
            id: "job_classify".into(),
            project_id: "prj".into(),
            task_id: None,
            role: JOB_ROLE_FAILURE_CLASSIFY.into(),
            agent_id: Some("agt".into()),
            status: status.into(),
            attempt: 1,
            prompt: String::new(),
            result: result.map(|value| value.to_string()),
            stdout: None,
            stderr: None,
            error: None,
            exit_code: Some(0),
            failure_kind: None,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            cost: None,
            duration_ms: None,
            usage_known: 0,
            started_at: Some(now()),
            finished_at: None,
            resume: 0,
            replan_generation: 0,
            created_at: now(),
        }
    }

    /// 分类作业就是一条普通作业行：落库、按被判定作业回查、随状态变化成为
    /// “分析中 / 已判定 / 失败”。
    #[tokio::test]
    async fn classify_job_is_a_regular_job_row() {
        let root = std::env::temp_dir().join(format!("domo-classify-{}", new_id("t")));
        let pool = crate::db::connect(&root.join("domo.db")).await.unwrap();
        let at = now();
        sqlx::query(
            "INSERT INTO projects (id, name, goal, repo_path, base_branch, branch, workspace, \
             workspace_type, stage, created_at, updated_at) \
             VALUES ('prj', 'p', 'g', '', 'main', 'main', '/tmp/ws', 'plain', 'executing', ?, ?)",
        )
        .bind(&at)
        .bind(&at)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO jobs (id, project_id, task_id, role, status, attempt, prompt, created_at) \
             VALUES ('job_source', 'prj', NULL, 'executor', 'failed', 1, '', ?)",
        )
        .bind(&at)
        .execute(&pool)
        .await
        .unwrap();

        open_job(
            &pool,
            "job_classify",
            "prj",
            "agt_1",
            "判定提示词",
            Some("job_source"),
            &at,
        )
        .await
        .unwrap();
        let job = crate::runner::load_job(&pool, "job_classify")
            .await
            .unwrap()
            .expect("作业已落库");
        assert_eq!(job.role, JOB_ROLE_FAILURE_CLASSIFY);
        assert_eq!(job.status, JOB_STATUS_RUNNING);
        assert_eq!(job.agent_id.as_deref(), Some("agt_1"));
        assert_eq!(job.execution_job_id.as_deref(), Some("job_source"));
        assert_eq!(job.prompt, "判定提示词");
        assert!(job.task_id.is_none(), "分类作业不挂任务");
        assert_eq!(
            latest_for_job(&pool, "job_source")
                .await
                .unwrap()
                .expect("能按被判定作业回查")
                .state,
            AI_PENDING
        );

        sqlx::query("UPDATE jobs SET status = 'succeeded', failure_kind = ?, result = ? WHERE id = 'job_classify'")
            .bind(FAILURE_RATE_LIMIT)
            .bind(json!({"category": "quota", "retry_after_seconds": 10800}).to_string())
            .execute(&pool)
            .await
            .unwrap();
        let judgement = latest_for_job(&pool, "job_source").await.unwrap().unwrap();
        assert_eq!(judgement.state, AI_DONE);
        assert_eq!(judgement.category.as_deref(), Some("quota"));
        assert_eq!(judgement.retry_after_ms, Some(10_800_000));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn quota_with_a_window_is_rate_limited() {
        let verdict = Verdict {
            category: "quota".into(),
            retry_after_seconds: Some(3 * 3600),
        }
        .verified();
        assert_eq!(verdict.kind, FAILURE_RATE_LIMIT);
        assert_eq!(verdict.retry_after_ms, Some(3 * 3600 * 1000));
    }

    #[test]
    fn quota_without_a_window_is_permanent() {
        let verdict = Verdict {
            category: "quota".into(),
            retry_after_seconds: None,
        }
        .verified();
        assert_eq!(verdict.kind, FAILURE_PERMANENT);
        assert_eq!(verdict.retry_after_ms, None);
    }

    #[test]
    fn retry_after_is_clamped_to_one_day() {
        let verdict = Verdict {
            category: "rate_limit".into(),
            retry_after_seconds: Some(90 * 24 * 3600),
        }
        .verified();
        assert_eq!(verdict.retry_after_ms, Some(MAX_RETRY_AFTER_MS));
        let verdict = Verdict {
            category: "rate_limit".into(),
            retry_after_seconds: Some(-5),
        }
        .verified();
        assert_eq!(verdict.retry_after_ms, None);
    }

    #[test]
    fn unknown_categories_fall_back_to_transient() {
        for category in ["marketing", ""] {
            let verdict = Verdict {
                category: category.into(),
                retry_after_seconds: Some(60),
            }
            .verified();
            assert_eq!(verdict.category, "unknown");
            assert_eq!(verdict.kind, FAILURE_TRANSIENT);
            assert_eq!(verdict.retry_after_ms, None);
        }
    }

    #[test]
    fn verdict_parsing_accepts_null_and_strings() {
        let verdict = parse_verdict(r#"{"category":"quota","retry_after_seconds":null}"#).unwrap();
        assert_eq!(verdict.category, "quota");
        assert_eq!(verdict.retry_after_seconds, None);
        let verdict =
            parse_verdict(r#"说明 {"category":"Quota","retry_after_seconds":"120"}"#).unwrap();
        assert_eq!(verdict.category, "quota");
        assert_eq!(verdict.retry_after_seconds, Some(120));
        assert!(parse_verdict(r#"{"retry_after_seconds":10}"#).is_err());
    }

    #[test]
    fn only_undetermined_failures_are_classified() {
        assert!(worth_classifying(&event("boom")));
        let mut protocol = event("结果协议不合法");
        protocol.mechanical_kind = FAILURE_PROTOCOL.into();
        assert!(!worth_classifying(&protocol));
        let mut settled = event("boom");
        settled.needs_judgement = false;
        assert!(!worth_classifying(&settled));
        assert!(!worth_classifying(&event("  ")));
    }

    #[test]
    fn summary_marks_the_source_of_the_kind() {
        let row = classify_job(
            JOB_STATUS_SUCCEEDED,
            Some(json!({
                "category": "quota",
                "retry_after_seconds": 10800,
                "mechanical_kind": FAILURE_RATE_LIMIT,
            })),
        );
        let mut row = row;
        row.failure_kind = Some(FAILURE_PERMANENT.into());
        let judgement = Judgement::from_row(&row);
        assert_eq!(judgement.state, AI_DONE);
        assert_eq!(judgement.retry_after_ms, Some(10800 * 1000));

        let mut summary = failure::summarize(Some("boom"));
        apply_summary(&mut summary, Some(&judgement));
        let summary = summary.unwrap();
        assert_eq!(summary.kind, FAILURE_PERMANENT);
        assert_eq!(summary.source, SOURCE_AI);
        assert_eq!(summary.ai_category.as_deref(), Some("quota"));
        assert_eq!(summary.mechanical_kind.as_deref(), Some(FAILURE_RATE_LIMIT));
    }

    #[test]
    fn running_and_failed_jobs_keep_the_mechanical_kind() {
        for (status, expected) in [
            (JOB_STATUS_RUNNING, AI_PENDING),
            (JOB_STATUS_FAILED, AI_FAILED),
        ] {
            let judgement = Judgement::from_row(&classify_job(status, None));
            let mut summary = failure::summarize(Some("boom"));
            apply_summary(&mut summary, Some(&judgement));
            let summary = summary.unwrap();
            assert_eq!(summary.source, SOURCE_MECHANICAL);
            assert_eq!(summary.ai_state, expected);
        }
    }

    #[test]
    fn ai_auto_resume_needs_a_resumable_rate_limit_window() {
        let checkpoint = |eligible: bool, turns: u64| crate::continuation::Checkpoint {
            session: "sess-1".into(),
            agent_kind: "opencode".into(),
            turns,
            missing_rounds: 0,
            protocol_rounds: 0,
            eligible,
            diagnostic: agents::Diagnosis::stopped(agents::StopReason::ProcessExit),
        };
        assert!(ai_auto_resume_eligible(
            FAILURE_RATE_LIMIT,
            Some(1800_000),
            &checkpoint(true, 0)
        ));
        assert!(!ai_auto_resume_eligible(
            FAILURE_RATE_LIMIT,
            None,
            &checkpoint(true, 0)
        ));
        assert!(!ai_auto_resume_eligible(
            FAILURE_PERMANENT,
            Some(1800_000),
            &checkpoint(true, 0)
        ));
        assert!(!ai_auto_resume_eligible(
            FAILURE_RATE_LIMIT,
            Some(1800_000),
            &checkpoint(true, crate::continuation::MAX_CONTINUES)
        ));
        assert!(!ai_auto_resume_eligible(
            FAILURE_RATE_LIMIT,
            Some(1800_000),
            &checkpoint(false, 0)
        ));
    }

    #[tokio::test]
    async fn ai_retry_after_unblocks_the_task_into_automatic_cooldown() {
        let root = std::env::temp_dir().join(format!("domo-ai-resume-{}", new_id("t")));
        let workspace = root.join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let pool = crate::db::connect(&root.join("domo.db")).await.unwrap();
        let at = now();
        sqlx::query(
            "INSERT INTO projects (id, name, goal, repo_path, base_branch, branch, workspace, \
             workspace_type, stage, status, created_at, updated_at) \
             VALUES ('prj', 'p', 'g', '', 'main', 'main', ?, 'plain', 'executing', 'blocked', ?, ?)",
        )
        .bind(workspace.to_string_lossy().as_ref())
        .bind(&at)
        .bind(&at)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO tasks (id, project_id, seq, key, title, description, acceptance, \
             deps, stage, status, waiting_reason, created_at, updated_at) \
             VALUES ('tsk', 'prj', 1, 'T1', '', '', '[]', '[]', ?, 'blocked', \
             '等待人工选择继续或新会话执行', ?, ?)",
        )
        .bind(TASK_STAGE_PENDING)
        .bind(&at)
        .bind(&at)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO agents (id, name, kind, model, roles, created_at, updated_at) \
             VALUES ('agt_src', 'a', 'opencode', '', '[\"executor\"]', ?, ?)",
        )
        .bind(&at)
        .bind(&at)
        .execute(&pool)
        .await
        .unwrap();
        let source = sqlx::query_as::<_, JobRow>(
            "INSERT INTO jobs (id, project_id, task_id, role, agent_id, status, attempt, prompt, created_at) \
             VALUES ('job_src', 'prj', 'tsk', 'executor', 'agt_src', 'failed', 1, '', ?) RETURNING *",
        )
        .bind(&at)
        .fetch_one(&pool)
        .await
        .unwrap();
        let job_dir = paths::job_dir(&workspace, "job_src");
        std::fs::create_dir_all(&job_dir).unwrap();
        crate::continuation::save(
            &job_dir,
            &crate::continuation::Checkpoint {
                session: "sess-1".into(),
                agent_kind: "opencode".into(),
                turns: 0,
                missing_rounds: 0,
                protocol_rounds: 0,
                eligible: true,
                diagnostic: agents::Diagnosis::stopped(agents::StopReason::ProcessExit),
            },
        )
        .await
        .unwrap();

        let cfg = crate::config::Config {
            data_root: root.join("data"),
            workspace_root: root.join("workspace"),
            worktree_root: root.join("worktrees"),
            log_root: root.join("log"),
            web_dist: root.join("web"),
            bind: "127.0.0.1".into(),
            port: 0,
            port_explicit: false,
            job_timeout: std::time::Duration::ZERO,
            stall_timeout: std::time::Duration::ZERO,
        };
        let (notify, _rx) = tokio::sync::mpsc::channel(8);
        let state = AppState::new(pool.clone(), cfg, crate::events::EventBus::new(), notify);
        let verdict = Verdict {
            category: "quota".into(),
            retry_after_seconds: Some(18000),
        }
        .verified();

        try_auto_resume(&state, &event("429 quota"), Some(&source), &verdict, "job_ai")
            .await
            .unwrap();

        let status: String = sqlx::query_scalar("SELECT status FROM tasks WHERE id = 'tsk'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(status, STATUS_QUEUED);
        let reason: String = sqlx::query_scalar("SELECT waiting_reason FROM tasks WHERE id = 'tsk'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(reason.contains("限流冷却至"), "{reason}");
        let job: Option<String> =
            sqlx::query_scalar("SELECT job_id FROM retry_requests WHERE task_id = 'tsk'")
                .fetch_optional(&pool)
                .await
                .unwrap();
        assert_eq!(job.as_deref(), Some("job_src"));
        let project_status: String =
            sqlx::query_scalar("SELECT status FROM projects WHERE id = 'prj'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(project_status, STATUS_RUNNING);

        // 人已裁决（存在别的续期请求）时，补判不得覆盖。
        sqlx::query(
            "INSERT INTO jobs (id, project_id, task_id, role, agent_id, status, attempt, prompt, created_at) \
             VALUES ('job_human', 'prj', 'tsk', 'executor', 'agt_src', 'failed', 1, '', ?)",
        )
        .bind(&at)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE retry_requests SET job_id = 'job_human' WHERE task_id = 'tsk'")
            .execute(&pool)
            .await
            .unwrap();
        drop(state);
        let (notify2, _rx2) = tokio::sync::mpsc::channel(8);
        let state = AppState::new(
            pool.clone(),
            crate::config::Config {
                data_root: root.join("data"),
                workspace_root: root.join("workspace"),
                worktree_root: root.join("worktrees"),
                log_root: root.join("log"),
                web_dist: root.join("web"),
                bind: "127.0.0.1".into(),
                port: 0,
                port_explicit: false,
                job_timeout: std::time::Duration::ZERO,
                stall_timeout: std::time::Duration::ZERO,
            },
            crate::events::EventBus::new(),
            notify2,
        );
        try_auto_resume(&state, &event("429 quota"), Some(&source), &verdict, "job_ai_2")
            .await
            .unwrap();
        let job: String = sqlx::query_scalar("SELECT job_id FROM retry_requests WHERE task_id = 'tsk'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(job, "job_human", "补判不得覆盖人工决定");
        let _ = std::fs::remove_dir_all(root);
    }

    /// 补判历史的失败：按新流程真实调用一次 Agent，结果写进正式库，与“当时
    /// 就在跑新代码”的效果一致。需要真实 CLI 与网络，不进 CI。
    ///
    /// ```text
    /// DOMO_CLASSIFY_JOBS=job_a,job_b DOMO_FAILURE_CLASSIFY_AGENT=qiniu-ai/conatus-free \
    ///   cargo test --quiet classify_recorded_failures -- --ignored --nocapture
    /// ```
    #[tokio::test]
    #[ignore = "需要真实 Agent CLI 与网络，仅用于手工补判历史失败"]
    async fn classify_recorded_failures() {
        let ids = std::env::var("DOMO_CLASSIFY_JOBS").expect("需要 DOMO_CLASSIFY_JOBS");
        let cfg = crate::config::Config::from_env().expect("读取配置");
        let pool = crate::db::connect(&cfg.db_path())
            .await
            .expect("打开数据库");
        let (notify, _rx) = tokio::sync::mpsc::channel(8);
        let state = AppState::new(pool.clone(), cfg, crate::events::EventBus::new(), notify);
        for job_id in ids.split(',').map(str::trim).filter(|id| !id.is_empty()) {
            let job = crate::runner::load_job(&pool, job_id)
                .await
                .expect("查询作业")
                .expect("作业存在");
            let event = FailureEvent {
                project_id: job.project_id.clone(),
                task_id: job.task_id.clone(),
                job_id: Some(job.id.clone()),
                agent_id: job.agent_id.clone(),
                mechanical_kind: job.failure_kind.clone().unwrap_or_default(),
                error: job.error.clone().unwrap_or_default(),
                // 机械规则给出了“限流”却没给出恢复时间，正是要补判的形态。
                needs_judgement: true,
            };
            println!("\n== {job_id}：机械判定 {} ==", event.mechanical_kind);
            classify(state.clone(), event).await.expect("分类执行");
            match latest_for_job(&pool, job_id).await.expect("回查分类作业") {
                Some(judgement) => println!(
                    "分类结果：state={} kind={:?} category={:?} retry_after_ms={:?}",
                    judgement.state, judgement.kind, judgement.category, judgement.retry_after_ms
                ),
                None => println!("分类结果：没有写入分类作业"),
            }
            println!("任务摘要：{:#?}", job_summary(&pool, &job).await);
        }
    }
}
