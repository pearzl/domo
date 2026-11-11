use anyhow::{anyhow, Result};

use crate::domain::{self, now, FailureKind};
use crate::events::emit;
use crate::models::*;
use crate::state::AppState;
use crate::transitions::Transitions;

use super::common::models_list_json;
use super::executor::cleanup_task_artifacts;
use super::failure::{
    apply_agent_failure, failure_kind_label, has_usable_agent, task_pause_intent,
};
use super::worktree::task_merge_target;

pub(super) async fn handle_verdict(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
    job: &JobRow,
    verdict: &domain::ParsedResult,
    agent: &AgentRow,
) -> Result<()> {
    let domain::ParsedResult::Verdict {
        pass,
        reason,
        issues,
        action,
        merge,
    } = verdict
    else {
        anyhow::bail!("缺少验收结论")
    };
    let transition = Transitions::lock(state).await;
    let Some(current) = transition.task_result(project, task).await? else {
        return Ok(());
    };
    let job_running: bool = sqlx::query_scalar("SELECT status = 'running' FROM jobs WHERE id = ?")
        .bind(&job.id)
        .fetch_one(&state.db)
        .await?;
    if !job_running {
        return Ok(());
    }
    let task = &current;
    if *pass {
        if !project.is_git() {
            if current.milestone != 0 {
                return wait_for_milestone(state, project, task, reason, agent).await;
            }
            complete_verified_task(
                state,
                project,
                task,
                agent,
                format!("任务 {} 验收通过，普通工作区交付完成", task.key),
            )
            .await?;
            return Ok(());
        }
        let candidate = merge
            .as_ref()
            .map(|report| report.commit.trim().to_string())
            .unwrap_or_default();
        if candidate.is_empty() {
            let issue = format!(
                "任务 {} 验收通过但未报告合入提交：Git 工作区需要验收者在任务工作树内完成合入，\
                 并在结果中给出 merge.commit",
                task.key
            );
            block_task_after_merge_failure(state, project, task, &issue).await?;
            return Ok(());
        }
        let target = task_merge_target(state, project, task).await?;
        if current.milestone != 0 {
            let prepared = {
                let _guard = state.git_lock.lock().await;
                super::task_merge::prepare_candidate(state, project, task, &target, &candidate)
                    .await
            };
            if let Err(error) = prepared {
                let issue = format!("验收通过但合入登记失败：{error:#}");
                block_task_after_merge_failure(state, project, task, &issue).await?;
                return Ok(());
            }
            return wait_for_milestone(state, project, task, reason, agent).await;
        }
        let message = format!("domo(task-{}): {}", task.key, task.title);
        let applied = {
            let _guard = state.git_lock.lock().await;
            super::task_merge::apply_candidate(state, project, task, &target, &candidate, &message)
                .await
        };
        match applied {
            Ok(super::task_merge::TaskMergeOutcome::Merged { commit })
            | Ok(super::task_merge::TaskMergeOutcome::Prepared { commit }) => {
                let message = format!(
                    "任务 {} 验收通过并合并到{}，合入版本 {}",
                    task.key,
                    target.label,
                    commit.chars().take(7).collect::<String>()
                );
                complete_verified_task(state, project, task, agent, message).await?;
            }
            Ok(super::task_merge::TaskMergeOutcome::UpToDate) => {
                let message = format!("任务 {} 验收通过，{}已是最新", task.key, target.label);
                complete_verified_task(state, project, task, agent, message).await?;
            }
            Err(error)
                if matches!(
                    error.downcast_ref::<crate::git::GitError>(),
                    Some(crate::git::GitError::MergeTargetMoved { .. })
                ) =>
            {
                retry_verification_after_target_moved(
                    state,
                    project,
                    task,
                    &format!("{error:#}"),
                )
                .await?;
            }
            Err(error) => {
                let reason = format!("验收通过但合入失败：{error:#}");
                block_task_after_merge_failure(state, project, task, &reason).await?;
                emit(
                    &state.db,
                    &state.bus,
                    Some(&project.id),
                    Some(&task.id),
                    "task_merge_failed",
                    format!("任务 {} 合入失败，已阻塞并保留现场：{reason}", task.key),
                )
                .await;
            }
        }
    } else if merge.as_ref().is_some_and(|report| report.conflict) {
        let files = merge
            .as_ref()
            .map(|report| report.files.clone())
            .unwrap_or_default();
        handoff_merge_conflict_unlocked(state, project, task, &files, Some(&agent.id), Some(job))
            .await?;
    } else {
        let execute = action.next_action == "execute";
        let rejections = task.rejections + i64::from(execute);
        let limit = crate::delivery::limits(&state.db, &project.id)
            .await?
            .task_attempt_limit;
        // The user limit and the escalation threshold read the same count.
        // Whichever is reached first decides: a reached limit goes straight to
        // human decision instead of another round through the parent planner.
        let limit_reached = execute && limit.is_some_and(|limit| rejections >= limit);
        let threshold = execute && !limit_reached && rejections >= 3;
        let reviewed: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM replan_requests WHERE task_id = ? AND origin = 'rejections'",
        )
        .bind(&task.id)
        .fetch_one(&state.db)
        .await?;
        let review = action.next_action == "review" || (threshold && reviewed == 0);
        let blocked = action.next_action != "execute" || threshold || limit_reached;
        let pause = task_pause_intent(state, &task.id).await?;
        let status = match pause {
            Some(paused) => paused,
            None if blocked => STATUS_BLOCKED,
            None => STATUS_QUEUED,
        };
        // Each verdict is a complete current list; old verdicts remain on jobs.
        let current_issues = if issues.is_empty() {
            vec![reason.to_string()]
        } else {
            issues.clone()
        };
        let current_issues = models_list_json(&current_issues);
        let last_error = if limit_reached {
            format!(
                "{reason}\n已达到任务执行尝试上限 {}：请提高限制后继续",
                limit.unwrap_or_default()
            )
        } else {
            format!("{reason}\n处理指导：{}", action.guidance)
        };
        sqlx::query(
            "UPDATE tasks SET stage = ?, status = ?, attempts = 0, rejections = ?, verifier_issues = ?, \
              last_error = ?, last_failure_kind = CASE WHEN ? THEN 'limit' ELSE NULL END, \
              agent_id = ?, waiting_reason = ?, updated_at = ? WHERE id = ?",
        )
        .bind(if execute { TASK_STAGE_EXECUTING } else { TASK_STAGE_VERIFYING })
        .bind(status)
        .bind(rejections)
        .bind(&current_issues)
        .bind(last_error)
        .bind(limit_reached)
        .bind(&agent.id)
        .bind((!execute).then_some(reason.as_str()))
        .bind(now())
        .bind(&task.id)
        .execute(&state.db)
        .await?;
        emit(
            &state.db,
            &state.bus,
            Some(&project.id),
            Some(&task.id),
            if !execute {
                if review {
                    "task_decision_requested"
                } else {
                    "task_verification_waiting"
                }
            } else if threshold {
                "task_blocked"
            } else {
                "task_rejected"
            },
            if !execute || threshold || limit_reached {
                format!(
                    "任务 {} 验收未闭合（{}）：{reason}；{}",
                    task.key,
                    if review {
                        "等待上级决策"
                    } else if execute {
                        "等待人工裁决"
                    } else {
                        "等待验证条件"
                    },
                    action.guidance
                )
            } else {
                format!("任务 {} 验收未通过，退回执行：{reason}", task.key)
            },
        )
        .await;
        if review {
            crate::replan_review::submit_locked(
                state,
                job,
                &format!(
                    "{reason}\n{}\n当前问题：{}",
                    action.guidance,
                    issues.join("；")
                ),
                if threshold { "rejections" } else { "verifier" },
                if execute {
                    TASK_STAGE_EXECUTING
                } else {
                    TASK_STAGE_VERIFYING
                },
            )
            .await?;
        }
    }
    Ok(())
}

/// Marks a task complete after its acceptance requirements are met, emits the
/// audit event and releases task artifacts when the workspace owns any.
async fn complete_verified_task(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
    agent: &AgentRow,
    message: String,
) -> Result<()> {
    publish_task_memory(state, project, task).await?;
    sqlx::query(
        "UPDATE tasks SET stage = ?, status = NULL, agent_id = ?, last_error = NULL, attempts = 0, \
          human_gate = NULL, verifier_issues = '[]', forced_agent_id = NULL, forced_agent_role = NULL, \
         updated_at = ? WHERE id = ?",
    )
    .bind(TASK_STAGE_COMPLETED)
    .bind(&agent.id)
    .bind(now())
    .bind(&task.id)
    .execute(&state.db)
    .await?;
    emit(
        &state.db,
        &state.bus,
        Some(&project.id),
        Some(&task.id),
        "task_completed",
        message,
    )
    .await;
    cleanup_task_artifacts(state, project, task).await;
    Ok(())
}

/// 里程碑任务验收通过后等待人工二次验收：候选提交已登记，人工通过时才快进。
async fn wait_for_milestone(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
    reason: &str,
    agent: &AgentRow,
) -> Result<()> {
    let verdict = if reason.trim().is_empty() {
        "验收通过".to_string()
    } else {
        reason.trim().to_string()
    };
    let blocked_reason = format!("任务 {} 验收通过，等待人工验收：{verdict}", task.key);
    sqlx::query(
        "UPDATE tasks SET stage = ?, status = ?, agent_id = ?, human_gate = ?, \
          last_error = ?, verifier_issues = '[]', waiting_reason = NULL, \
          forced_agent_id = NULL, forced_agent_role = NULL, updated_at = ? \
         WHERE id = ?",
    )
    .bind(TASK_STAGE_VERIFYING)
    .bind(STATUS_BLOCKED)
    .bind(&agent.id)
    .bind(HUMAN_GATE_MILESTONE)
    .bind(&blocked_reason)
    .bind(now())
    .bind(&task.id)
    .execute(&state.db)
    .await?;
    // 里程碑 gate 只阻塞当前任务；项目可推进性由调度器统一计算。
    emit(
        &state.db,
        &state.bus,
        Some(&project.id),
        Some(&task.id),
        "milestone_acceptance_required",
        format!(
            "任务 {} 是里程碑任务，验收通过后等待人工确认：{verdict}",
            task.key
        ),
    )
    .await;
    Ok(())
}

/// Publishes the executor's memory candidates only after the task has passed
/// acceptance. Rejected work never reaches the project knowledge base.
pub(crate) async fn publish_task_memory(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
) -> Result<()> {
    let job: Option<(String, String)> = sqlx::query_as(
        "SELECT id, result FROM jobs WHERE task_id = ? AND role = ? AND status = 'succeeded' \
         AND result IS NOT NULL ORDER BY rowid DESC LIMIT 1",
    )
    .bind(&task.id)
    .bind(ROLE_EXECUTOR)
    .fetch_optional(&state.db)
    .await?;
    let Some((job_id, raw)) = job else {
        return Ok(());
    };
    let Some(value) = domain::extract_json(&raw).and_then(|v| v.get("shared_updates").cloned())
    else {
        return Ok(());
    };
    let records: Vec<crate::resources::SharedInput> = serde_json::from_value(value)
        .map_err(|error| anyhow!("shared_updates 格式错误：{error}"))?;
    crate::resources::publish(state, project, Some(&task.id), Some(&job_id), &records).await
}

/// 验收者报告合入冲突且无法解决时，任务退回执行者调整任务分支，重新验收；
/// 冲突单独计额度，不计验收退回次数。
/// Caller holds the scheduler lock through the task transition.
pub(crate) async fn handoff_merge_conflict_unlocked(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
    files: &[String],
    agent_id: Option<&str>,
    job: Option<&JobRow>,
) -> Result<()> {
    let target = task_merge_target(state, project, task).await?;
    let files = if files.is_empty() {
        "（验收者未列出具体文件）".to_string()
    } else {
        files.join("、")
    };
    let reason = format!("合入{}时存在未解决的冲突：{files}", target.label);
    // 冲突额度只统计确认可复现的冲突：非冲突失败由调用方直接阻塞。
    if task.merge_conflicts >= 3 {
        let reason = format!(
            "合入冲突已达 3 次，停止自动重试；请规划者/父任务判断是否调整任务或交付范围。最近一次：{reason}"
        );
        if let Some(job) = job {
            crate::replan_review::submit_locked(
                state,
                job,
                &reason,
                "merge_conflict",
                TASK_STAGE_EXECUTING,
            )
            .await?;
        } else {
            sqlx::query(
                "UPDATE tasks SET stage = ?, status = ?, merge_conflicts = ?, human_gate = NULL, \
                 waiting_reason = ?, last_error = ?, verifier_issues = ?, updated_at = ? WHERE id = ?",
            )
            .bind(TASK_STAGE_EXECUTING)
            .bind(STATUS_BLOCKED)
            .bind(task.merge_conflicts)
            .bind(&reason)
            .bind(&reason)
            .bind(models_list_json(std::slice::from_ref(&reason)))
            .bind(now())
            .bind(&task.id)
            .execute(&state.db)
            .await?;
        }
        emit(
            &state.db,
            &state.bus,
            Some(&project.id),
            Some(&task.id),
            "merge_conflict_limit",
            format!("任务 {} 合入冲突已达 3 次，已交给上级判断", task.key),
        )
        .await;
        return Ok(());
    }
    let issue = format!(
        "验收者合并到{}时遇到冲突且未能解决，冲突文件：{}。请在任务分支上调整交付使其可与\
         目标分支合入（合入动作由验收者在下次验收中执行）；验收者会在本轮产出中说明需要保留的改动。",
        target.label, files
    );
    let pause = task_pause_intent(state, &task.id).await?;
    let merge_conflicts = task.merge_conflicts + 1;
    let issues = models_list_json(std::slice::from_ref(&issue));
    sqlx::query(
        "UPDATE tasks SET stage = ?, status = ?, merge_conflicts = ?, verifier_issues = ?, \
          last_error = ?, agent_id = ?, human_gate = NULL, waiting_reason = NULL, updated_at = ? \
          WHERE id = ?",
    )
    .bind(TASK_STAGE_EXECUTING)
    .bind(pause.unwrap_or(STATUS_QUEUED))
    .bind(merge_conflicts)
    .bind(&issues)
    .bind(&issue)
    .bind(agent_id)
    .bind(now())
    .bind(&task.id)
    .execute(&state.db)
    .await?;
    emit(
        &state.db,
        &state.bus,
        Some(&project.id),
        Some(&task.id),
        "merge_conflict",
        format!(
            "任务 {} 合并冲突：合入{}失败，已退回执行者调整，之后重新验收：{}",
            task.key, target.label, files
        ),
    )
    .await;
    Ok(())
}

async fn block_task_after_merge_failure(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
    reason: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE tasks SET stage = ?, status = ?, human_gate = NULL, last_error = ?, verifier_issues = ?, updated_at = ? WHERE id = ?",
    )
    .bind(TASK_STAGE_VERIFYING)
    .bind(STATUS_BLOCKED)
    .bind(reason)
    .bind(models_list_json(&[reason.to_string()]))
    .bind(now())
    .bind(&task.id)
    .execute(&state.db)
    .await?;
    emit(
        &state.db,
        &state.bus,
        Some(&project.id),
        Some(&task.id),
        "merge_conflict",
        format!("任务 {} 合并冲突：{reason}", task.key),
    )
    .await;
    Ok(())
}

/// 目标分支在验收期间被其他任务推进：交付本身已经通过验收，只需基于新目标重新验收。
async fn retry_verification_after_target_moved(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
    reason: &str,
) -> Result<()> {
    let pause = task_pause_intent(state, &task.id).await?;
    sqlx::query(
        "UPDATE tasks SET stage = ?, status = ?, human_gate = NULL, last_error = NULL, \
         verifier_issues = '[]', updated_at = ? WHERE id = ?",
    )
    .bind(TASK_STAGE_VERIFYING)
    .bind(pause.unwrap_or(STATUS_QUEUED))
    .bind(now())
    .bind(&task.id)
    .execute(&state.db)
    .await?;
    emit(
        &state.db,
        &state.bus,
        Some(&project.id),
        Some(&task.id),
        "task_merge_retry",
        format!("任务 {} 重新验收：{reason}", task.key),
    )
    .await;
    state.notify_scheduler();
    Ok(())
}

pub(super) async fn handle_verifier_failure(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
    reason: &str,
    agent: &AgentRow,
    process_failure: bool,
) -> Result<()> {
    let kind = domain::classify_failure(reason, process_failure);
    let effect = apply_agent_failure(state, agent, reason, kind).await?;
    let transition = Transitions::lock(state).await;
    let Some(current) = transition.task_result(project, task).await? else {
        return Ok(());
    };
    let task = &current;
    let pause = task_pause_intent(state, &task.id).await?;
    let attempts = domain::task_failure_attempts(task.attempts, kind);
    let mut blocked = kind == FailureKind::Protocol;
    if domain::counts_consecutive_failure(kind) && attempts >= 3 {
        blocked = !has_usable_agent(
            state,
            &project.id,
            ROLE_VERIFIER,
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
            ROLE_VERIFIER,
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
        "UPDATE tasks SET attempts = ?, status = ?, last_agent_id = ?, last_failure_kind = ?, \
         last_error = ?, agent_id = NULL, waiting_reason = NULL, \
         avoid_agent_id = CASE WHEN ? THEN ? ELSE avoid_agent_id END, \
         avoid_agent_role = CASE WHEN ? THEN ? ELSE avoid_agent_role END, \
         updated_at = ? WHERE id = ?",
    )
    .bind(attempts)
    .bind(status)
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
        Some(ROLE_VERIFIER)
    } else {
        None
    })
    .bind(now())
    .bind(&task.id)
    .execute(&state.db)
    .await?;
    emit(
        &state.db,
        &state.bus,
        Some(&project.id),
        Some(&task.id),
        if status == STATUS_BLOCKED {
            "task_blocked"
        } else {
            "task_retry"
        },
        format!(
            "任务 {} 验收作业失败（{}）：{reason}",
            task.key,
            failure_kind_label(kind)
        ),
    )
    .await;
    Ok(())
}
