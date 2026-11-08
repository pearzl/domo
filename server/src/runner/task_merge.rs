//! 任务交付合入。合入在隔离工作区重放出一个候选提交，操作前引用与合入版本
//! 写入 `task_merge_operations`，目标分支只做快进，不产生合并提交。

use std::path::Path;

use anyhow::Result;

use super::worktree::TaskMergeTarget;
use crate::domain::now;
use crate::events::emit;
use crate::git;
use crate::models::*;
use crate::paths;
use crate::state::AppState;

#[derive(Debug)]
pub(crate) enum TaskMergeOutcome {
    /// 目标分支已包含本次交付，不推进引用。
    UpToDate,
    /// 已生成并落地一个线性候选提交。
    Merged { commit: String },
}

const PHASE_REPLAYING: &str = "replaying";
const PHASE_FAST_FORWARDING: &str = "fast_forwarding";
const PHASE_COMPLETED: &str = "completed";
const PHASE_CONFLICT: &str = "conflict";
const PHASE_FAILED: &str = "failed";
const PHASE_ROLLED_BACK: &str = "rolled_back";
const PHASE_RECOVERY_REQUIRED: &str = "recovery_required";

/// 验收通过后把任务分支合入目标分支。调用方持有 Git 锁。
pub(crate) async fn merge_task_branch(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
    target: &TaskMergeTarget,
    task_branch: &str,
    message: &str,
) -> Result<TaskMergeOutcome> {
    let workspace = std::path::PathBuf::from(&project.workspace);
    let repo = paths::project_repo(&workspace);
    // 恢复失败的任务禁止再次合入：上一次操作可能已部分推进引用，重试会覆盖现场。
    let unresolved: Option<Option<String>> = sqlx::query_scalar(
        "SELECT error FROM task_merge_operations WHERE task_id = ? AND phase = 'recovery_required' \
         ORDER BY started_at DESC LIMIT 1",
    )
    .bind(&task.id)
    .fetch_optional(&state.db)
    .await?;
    if let Some(error) = unresolved {
        return Err(git::GitError::MergeRecoveryRequired {
            task: task.key.clone(),
            detail: error.unwrap_or_else(|| "操作记录与仓库现状不符".into()),
        }
        .into());
    }
    let target_before = git::commit_of(&repo, &target.branch).await?;
    let reviewed = git::commit_of(&repo, task_branch).await?;

    let operation_id = new_operation_id();
    let replay = paths::merge_worktree(&workspace, task.seq);
    let record = OperationRecord {
        id: &operation_id,
        task,
        target_branch: &target.branch,
        target_before: &target_before,
        reviewed: &reviewed,
        replay_worktree: &replay,
    };

    if git::is_ancestor(&repo, &reviewed, &target_before).await? {
        record.start(state, PHASE_COMPLETED, None).await?;
        return Ok(TaskMergeOutcome::UpToDate);
    }
    // 目标分支已检出时要求干净：快进不覆盖未提交改动。
    if git::current_branch(&target.worktree).await.ok().as_deref() == Some(target.branch.as_str())
        && !git::status_porcelain(&target.worktree)
            .await?
            .trim()
            .is_empty()
    {
        return Err(git::GitError::DirtyMergeTarget {
            path: target.worktree.display().to_string(),
        }
        .into());
    }

    record.start(state, PHASE_REPLAYING, None).await?;
    if replay.exists() {
        let _ = git::remove_worktree(&repo, &replay).await;
    }
    if let Err(error) = git::create_verify_worktree(&repo, &target_before, &replay).await {
        record
            .finish(state, PHASE_FAILED, None, &format!("{error:#}"))
            .await?;
        return Err(error.into());
    }
    if let Err(error) = git::squash_replay(&replay, task_branch).await {
        let conflicts = git::run_git(&replay, &["diff", "--name-only", "--diff-filter=U"])
            .await
            .unwrap_or_default();
        let phase = match error {
            git::GitError::SquashFailed { .. } => PHASE_CONFLICT,
            _ => PHASE_FAILED,
        };
        record
            .finish(state, phase, Some(conflicts.trim()), &format!("{error:#}"))
            .await?;
        if phase == PHASE_FAILED {
            let _ = git::remove_worktree(&repo, &replay).await;
        }
        return Err(error.into());
    }

    let candidate = match git::commit_all(&replay, message).await {
        Ok(true) => git::head_of(&replay).await?,
        Ok(false) => {
            // 内容一致：目标分支已等价包含交付，不产生空提交。
            let _ = git::remove_worktree(&repo, &replay).await;
            record
                .finish(state, PHASE_COMPLETED, None, "内容一致，未产生提交")
                .await?;
            return Ok(TaskMergeOutcome::UpToDate);
        }
        Err(error) => {
            record
                .finish(state, PHASE_FAILED, None, &format!("{error:#}"))
                .await?;
            let _ = git::remove_worktree(&repo, &replay).await;
            return Err(error.into());
        }
    };
    if !git::is_ancestor(&repo, &target_before, &candidate).await?
        || git::count_merge_commits(&repo, &target_before, &candidate).await? != 0
    {
        let error = git::GitError::SquashFailed {
            detail: "重放结果不是目标分支之上的线性提交".into(),
        };
        record
            .finish(state, PHASE_FAILED, None, &format!("{error:#}"))
            .await?;
        let _ = git::remove_worktree(&repo, &replay).await;
        return Err(error.into());
    }
    record
        .prepare(state, &candidate, PHASE_FAST_FORWARDING)
        .await?;

    let fast_forward = match git::worktree_for_branch(&repo, &target.branch).await? {
        Some(path) => {
            if !git::status_porcelain(&path).await?.trim().is_empty() {
                Err(git::GitError::DirtyMergeTarget {
                    path: path.display().to_string(),
                })
            } else {
                git::merge_ff_only(&path, &candidate).await
            }
        }
        None => git::update_branch_ref(&repo, &target.branch, &candidate, &target_before).await,
    };
    let tip = git::commit_of(&repo, &target.branch).await?;
    if let Err(error) = fast_forward {
        let restored = tip == target_before;
        if !restored {
            if let Some(path) = git::worktree_for_branch(&repo, &target.branch).await? {
                let _ = git::reset_hard_to(&path, &target_before).await;
            }
            let _ = git::update_branch_ref(&repo, &target.branch, &target_before, &tip).await;
        }
        record
            .finish(
                state,
                if restored || git::commit_of(&repo, &target.branch).await? == target_before {
                    PHASE_ROLLED_BACK
                } else {
                    PHASE_RECOVERY_REQUIRED
                },
                None,
                &format!("{error:#}"),
            )
            .await?;
        return Err(error.into());
    }
    if tip != candidate {
        let error = git::GitError::SquashFailed {
            detail: format!(
                "目标分支 {} 未快进到候选提交 {}",
                target.branch,
                short(&candidate)
            ),
        };
        record
            .finish(state, PHASE_RECOVERY_REQUIRED, None, &format!("{error:#}"))
            .await?;
        return Err(error.into());
    }
    let _ = git::remove_worktree(&repo, &replay).await;
    record.finish(state, PHASE_COMPLETED, None, "").await?;
    emit(
        &state.db,
        &state.bus,
        Some(&project.id),
        Some(&task.id),
        "task_delivery_merged",
        format!(
            "任务 {} 交付合入{}，被验收版本 {}，合入版本 {}",
            task.key,
            target.label,
            short(&reviewed),
            short(&candidate)
        ),
    )
    .await;
    Ok(TaskMergeOutcome::Merged { commit: candidate })
}

type PendingMerge = (
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
);

struct OperationRecord<'a> {
    id: &'a str,
    task: &'a TaskRow,
    target_branch: &'a str,
    target_before: &'a str,
    reviewed: &'a str,
    replay_worktree: &'a Path,
}

impl OperationRecord<'_> {
    async fn start(&self, state: &AppState, phase: &str, error: Option<&str>) -> Result<()> {
        sqlx::query(
            "INSERT INTO task_merge_operations(id, project_id, task_id, operation, target_branch, \
             target_before, reviewed_commit, replay_worktree, phase, error, started_at) \
             VALUES(?, ?, ?, 'task', ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(self.id)
        .bind(&self.task.project_id)
        .bind(&self.task.id)
        .bind(self.target_branch)
        .bind(self.target_before)
        .bind(self.reviewed)
        .bind(self.replay_worktree.to_string_lossy().to_string())
        .bind(phase)
        .bind(error)
        .bind(now())
        .execute(&state.db)
        .await?;
        Ok(())
    }

    async fn prepare(&self, state: &AppState, candidate: &str, phase: &str) -> Result<()> {
        sqlx::query("UPDATE task_merge_operations SET merged_commit = ?, phase = ? WHERE id = ?")
            .bind(candidate)
            .bind(phase)
            .bind(self.id)
            .execute(&state.db)
            .await?;
        Ok(())
    }

    async fn finish(
        &self,
        state: &AppState,
        phase: &str,
        conflicts: Option<&str>,
        error: &str,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE task_merge_operations SET phase = ?, conflicts = ?, error = ?, finished_at = ? \
             WHERE id = ?",
        )
        .bind(phase)
        .bind(conflicts.filter(|value| !value.trim().is_empty()))
        .bind(if error.trim().is_empty() {
            None
        } else {
            Some(error)
        })
        .bind(now())
        .bind(self.id)
        .execute(&state.db)
        .await?;
        Ok(())
    }
}

/// 重启时核对未完成的任务合入：目标分支已包含候选提交则补记成功；能证明未推进
/// 且重放工作区干净则记录回滚；引用意外变化要求人工检查。
pub(crate) async fn reconcile_task_merges(state: &AppState) -> Result<()> {
    let operations: Vec<PendingMerge> = sqlx::query_as(
        "SELECT id, project_id, target_branch, target_before, reviewed_commit, merged_commit, \
             replay_worktree FROM task_merge_operations \
             WHERE phase NOT IN ('completed', 'rolled_back', 'failed', 'conflict')",
    )
    .fetch_all(&state.db)
    .await?;
    for (id, project_id, target_branch, target_before, reviewed, merged, replay) in operations {
        let project = sqlx::query_as::<_, ProjectRow>("SELECT * FROM projects WHERE id = ?")
            .bind(&project_id)
            .fetch_optional(&state.db)
            .await?;
        let Some(project) = project else {
            continue;
        };
        let workspace = std::path::PathBuf::from(&project.workspace);
        let repo = paths::project_repo(&workspace);
        let Ok(tip) = git::commit_of(&repo, &target_branch).await else {
            continue;
        };
        let reached = match merged.as_deref() {
            Some(commit) => git::is_ancestor(&repo, commit, &tip).await.unwrap_or(false),
            None => tip != target_before && git::is_ancestor(&repo, &reviewed, &tip).await?,
        };
        let phase = if reached {
            PHASE_COMPLETED
        } else if tip == target_before {
            let clean = match replay.as_deref() {
                Some(path) => git::status_porcelain(Path::new(path))
                    .await
                    .map(|status| status.trim().is_empty())
                    .unwrap_or(true),
                None => true,
            };
            if clean {
                if let Some(path) = replay.as_deref() {
                    let _ = git::remove_worktree(&repo, Path::new(path)).await;
                }
                PHASE_ROLLED_BACK
            } else {
                PHASE_RECOVERY_REQUIRED
            }
        } else {
            PHASE_RECOVERY_REQUIRED
        };
        let error = if phase == PHASE_RECOVERY_REQUIRED {
            Some("引用或重放工作区与操作记录不符，需人工检查".to_string())
        } else {
            None
        };
        sqlx::query(
            "UPDATE task_merge_operations SET phase = ?, error = ?, finished_at = ? WHERE id = ?",
        )
        .bind(phase)
        .bind(error.as_deref())
        .bind(now())
        .bind(&id)
        .execute(&state.db)
        .await?;
        if phase == PHASE_RECOVERY_REQUIRED {
            emit(
                &state.db,
                &state.bus,
                Some(&project_id),
                None,
                "task_merge_recovery_required",
                format!(
                    "任务合入未恢复：目标分支 {target_branch} 操作前 {target_before}，当前 {tip}"
                ),
            )
            .await;
        }
    }
    Ok(())
}

fn new_operation_id() -> String {
    format!("tmo_{}", uuid::Uuid::new_v4().simple())
}

fn short(commit: &str) -> String {
    commit.chars().take(7).collect()
}
