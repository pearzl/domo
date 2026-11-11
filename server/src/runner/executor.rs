use anyhow::{Context, Result};

use crate::domain::{self, now, FailureKind};
use crate::events::emit;
use crate::models::*;
use crate::state::AppState;
use crate::transitions::Transitions;

use super::failure::{
    apply_agent_failure, failure_kind_label, has_usable_agent, task_pause_intent,
};

pub(super) async fn handle_executor_success(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
    summary: &str,
    agent: &AgentRow,
) -> Result<()> {
    let transition = Transitions::lock(state).await;
    let Some(current) = transition.task_result(project, task).await? else {
        return Ok(());
    };
    let task = &current;
    let pause = task_pause_intent(state, &task.id).await?;
    sqlx::query(
        "UPDATE tasks SET stage = ?, status = ?, agent_id = ?, last_agent_id = NULL, \
         last_error = NULL, attempts = 0, waiting_reason = NULL, result_summary = ?, updated_at = ? WHERE id = ?",
    )
    .bind(TASK_STAGE_VERIFYING)
    .bind(pause.unwrap_or(STATUS_QUEUED))
    .bind(&agent.id)
    .bind(summary)
    .bind(now())
    .bind(&task.id)
    .execute(&state.db)
    .await?;
    emit(
        &state.db,
        &state.bus,
        Some(&project.id),
        Some(&task.id),
        "task_executed",
        format!(
            "任务 {} 执行完成，{}",
            task.key,
            if pause.is_some() {
                "任务已暂停，等待恢复后验收"
            } else {
                "等待验收"
            }
        ),
    )
    .await;
    Ok(())
}

pub(crate) async fn cleanup_task_artifacts(state: &AppState, project: &ProjectRow, task: &TaskRow) {
    if let Err(error) = crate::artifacts::cleanup_task(state, project, task)
        .await
        .context("清理任务工作区失败")
    {
        tracing::warn!(
            task = %task.id,
            error = %format!("{error:#}"),
            "清理任务工作区失败"
        );
    }
}

pub(super) async fn handle_executor_failure(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
    reason: &str,
    agent: &AgentRow,
    kind: FailureKind,
) -> Result<()> {
    let effect = apply_agent_failure(state, agent, reason, kind).await?;
    let transition = Transitions::lock(state).await;
    let Some(current) = transition.task_result(project, task).await? else {
        return Ok(());
    };
    let task = &current;
    let pause = task_pause_intent(state, &task.id).await?;
    let attempts = domain::task_failure_attempts(task.attempts, kind);
    // Protocol errors have consumed the job's separate correction budget.
    // 连续失败预算用尽后，只有确实无人可换才阻塞；有可用 Agent 时继续换人重试。
    let mut blocked = kind == FailureKind::Protocol;
    if domain::counts_consecutive_failure(kind) && attempts >= 3 {
        blocked = !has_usable_agent(
            state,
            &project.id,
            ROLE_EXECUTOR,
            Some(&agent.id),
            Some(task),
        )
        .await?;
    }
    if kind.is_agent_failure()
        && effect.switch
        && kind == FailureKind::Permanent
        && !has_usable_agent(
            state,
            &project.id,
            ROLE_EXECUTOR,
            Some(&agent.id),
            Some(task),
        )
        .await?
    {
        blocked = true;
    }
    let status = match pause {
        Some(paused) => paused,
        None if blocked => STATUS_BLOCKED,
        None => STATUS_QUEUED,
    };
    sqlx::query(
        "UPDATE tasks SET stage = ?, status = ?, attempts = ?, last_agent_id = ?, \
         last_failure_kind = ?, last_error = ?, agent_id = NULL, waiting_reason = NULL, \
         avoid_agent_id = CASE WHEN ? THEN ? ELSE avoid_agent_id END, \
         avoid_agent_role = CASE WHEN ? THEN ? ELSE avoid_agent_role END, \
         updated_at = ? WHERE id = ?",
    )
    .bind(TASK_STAGE_EXECUTING)
    .bind(status)
    .bind(attempts)
    .bind(if effect.switch {
        Some(agent.id.as_str())
    } else {
        None
    })
    .bind(kind.as_str())
    .bind(reason)
    .bind(effect.switch)
    .bind(if effect.switch {
        Some(agent.id.as_str())
    } else {
        None
    })
    .bind(effect.switch)
    .bind(if effect.switch {
        Some(ROLE_EXECUTOR)
    } else {
        None
    })
    .bind(now())
    .bind(&task.id)
    .execute(&state.db)
    .await?;
    let kind_label = failure_kind_label(kind);
    if status == STATUS_BLOCKED {
        emit(
            &state.db,
            &state.bus,
            Some(&project.id),
            Some(&task.id),
            "task_blocked",
            if kind == FailureKind::Protocol {
                format!("任务 {} 协议失败，已阻塞：{reason}", task.key)
            } else {
                format!(
                    "任务 {} 连续失败或没有可用 Agent，已阻塞（{}）：{reason}",
                    task.key, kind_label
                )
            },
        )
        .await;
    } else {
        emit(
            &state.db,
            &state.bus,
            Some(&project.id),
            Some(&task.id),
            "task_retry",
            format!(
                "任务 {} 执行失败（{}），{}：{reason}",
                task.key,
                kind_label,
                if effect.switch {
                    "已切换 Agent 重试"
                } else {
                    "将在原 Agent 上重试"
                }
            ),
        )
        .await;
    }
    Ok(())
}
