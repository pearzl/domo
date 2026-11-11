//! 任务交付合入。内容合并与冲突解决由验收者在任务工作树内完成，DOMO 只校验
//! 候选提交并把目标分支快进过去；操作前引用与合入版本写入 `task_merge_operations`。

use std::path::Path;

use anyhow::Result;

use super::worktree::TaskMergeTarget;
use crate::domain::{now, short_id};
use crate::events::emit;
use crate::git;
use crate::models::*;
use crate::paths;
use crate::state::AppState;

#[derive(Debug)]
pub(crate) enum TaskMergeOutcome {
    /// 目标分支已包含本次交付，不推进引用。
    UpToDate,
    /// 已把候选提交快进到目标分支。
    Merged { commit: String },
    /// 里程碑任务：候选提交已登记，等人工验收后再快进。
    Prepared { commit: String },
}

const PHASE_PREPARED: &str = "prepared";
const PHASE_FAST_FORWARDING: &str = "fast_forwarding";
const PHASE_COMPLETED: &str = "completed";
const PHASE_FAILED: &str = "failed";
const PHASE_ROLLED_BACK: &str = "rolled_back";
const PHASE_RECOVERY_REQUIRED: &str = "recovery_required";

/// 验收者构建候选提交时使用的临时分支名；每轮重来都从目标分支重新创建。
///
/// 分支属于仓库而不是项目：同一个仓库上可以同时有多个项目，任务 key 只在项目内
/// 唯一。只按 key 命名会让两个项目的同名任务抢同一条候选分支，后到的验收者
/// `switch -C` 会因“分支已被另一个工作树占用”而失败，交付因此卡在验收阶段。
/// 命名方式与任务分支 `domo-task/<项目短标识>/...` 保持一致。
pub(crate) fn candidate_branch(project_id: &str, task_key: &str) -> String {
    format!("domo-merge/{}/{}", short_id(project_id), task_key)
}

/// 候选分支只在本次合入期间有意义，收口后删除，避免同名分支逐轮累积。
async fn drop_candidate_branch(state: &AppState, project: &ProjectRow, task: &TaskRow) {
    let checkouts = paths::project_checkouts(&state.cfg.worktree_root, &project.id);
    let repo = paths::project_repo(&checkouts);
    let candidate = candidate_branch(&project.id, &task.key);
    if let Err(error) = git::delete_branch(&repo, &candidate).await {
        tracing::debug!(
            task = %task.key,
            error = %format!("{error:#}"),
            "候选分支删除失败，留待下次合入覆盖"
        );
    }
}

/// 校验验收者给出的候选提交：存在、位于目标分支之上、历史线性。
async fn verify_candidate(repo: &Path, target_before: &str, candidate: &str) -> Result<()> {
    if git::commit_of(repo, candidate).await.is_err() {
        return Err(git::GitError::MergeFailed {
            detail: format!("验收者报告的候选提交 {candidate} 不存在"),
        }
        .into());
    }
    if !git::is_ancestor(repo, target_before, candidate).await? {
        // 目标分支在验收期间被其他任务推进时，候选提交基于旧目标，只能重新验收。
        let base = git::merge_base(repo, candidate, target_before)
            .await
            .unwrap_or_default();
        if base != candidate && base != target_before {
            return Err(git::GitError::MergeTargetMoved {
                target: target_before.to_string(),
            }
            .into());
        }
        return Err(git::GitError::MergeFailed {
            detail: "候选提交不在目标分支之上，无法快进".into(),
        }
        .into());
    }
    if git::count_merge_commits(repo, target_before, candidate).await? != 0 {
        return Err(git::GitError::MergeFailed {
            detail: "候选提交包含合并提交，目标分支必须保持线性".into(),
        }
        .into());
    }
    Ok(())
}

/// 验收通过后把候选提交快进到目标分支。调用方持有 Git 锁。
pub(crate) async fn apply_candidate(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
    target: &TaskMergeTarget,
    candidate: &str,
    message: &str,
) -> Result<TaskMergeOutcome> {
    let checkouts = paths::project_checkouts(&state.cfg.worktree_root, &project.id);
    let repo = paths::project_repo(&checkouts);
    reject_unresolved(state, &task.id).await?;
    let target_before = git::commit_of(&repo, &target.branch).await?;
    let reviewed = git::commit_of(&repo, task.branch.as_deref().unwrap_or_default()).await?;
    let operation_id = new_operation_id();
    let record = OperationRecord {
        id: &operation_id,
        task,
        target_branch: &target.branch,
        target_before: &target_before,
        reviewed: &reviewed,
        worktree: task.worktree.as_deref(),
    };

    if git::is_ancestor(&repo, &reviewed, &target_before).await? {
        record.start(state, PHASE_COMPLETED, None).await?;
        return Ok(TaskMergeOutcome::UpToDate);
    }
    if let Err(error) = verify_candidate(&repo, &target_before, candidate).await {
        record
            .finish(state, PHASE_FAILED, None, &format!("{error:#}"))
            .await?;
        return Err(error);
    }
    if candidate == target_before {
        let error = git::GitError::MergeFailed {
            detail: "候选提交与目标分支相同，任务交付未进入候选提交".into(),
        };
        record
            .finish(state, PHASE_FAILED, None, &format!("{error:#}"))
            .await?;
        return Err(error.into());
    }
    record
        .prepare(state, candidate, PHASE_FAST_FORWARDING)
        .await?;
    finish_to(state, project, task, target, &record, candidate, message).await?;
    Ok(TaskMergeOutcome::Merged {
        commit: candidate.to_string(),
    })
}

/// 里程碑任务的人工验收发生在合入之后：候选提交先登记，人工通过再快进。
pub(crate) async fn prepare_candidate(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
    target: &TaskMergeTarget,
    candidate: &str,
) -> Result<TaskMergeOutcome> {
    let checkouts = paths::project_checkouts(&state.cfg.worktree_root, &project.id);
    let repo = paths::project_repo(&checkouts);
    reject_unresolved(state, &task.id).await?;
    let target_before = git::commit_of(&repo, &target.branch).await?;
    let reviewed = git::commit_of(&repo, task.branch.as_deref().unwrap_or_default()).await?;
    let operation_id = new_operation_id();
    let record = OperationRecord {
        id: &operation_id,
        task,
        target_branch: &target.branch,
        target_before: &target_before,
        reviewed: &reviewed,
        worktree: task.worktree.as_deref(),
    };
    if git::is_ancestor(&repo, &reviewed, &target_before).await? {
        record.start(state, PHASE_COMPLETED, None).await?;
        return Ok(TaskMergeOutcome::UpToDate);
    }
    verify_candidate(&repo, &target_before, candidate).await?;
    record.start(state, PHASE_PREPARED, None).await?;
    record.prepare(state, candidate, PHASE_PREPARED).await?;
    Ok(TaskMergeOutcome::Prepared {
        commit: candidate.to_string(),
    })
}

/// 人工通过里程碑：把登记的候选提交快进到目标分支。
pub(crate) async fn finish_prepared(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
    target: &TaskMergeTarget,
) -> Result<TaskMergeOutcome> {
    let checkouts = paths::project_checkouts(&state.cfg.worktree_root, &project.id);
    let repo = paths::project_repo(&checkouts);
    let prepared: Option<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT id, target_branch, target_before, reviewed_commit, merged_commit \
         FROM task_merge_operations WHERE task_id = ? AND phase = ? \
         ORDER BY started_at DESC LIMIT 1",
    )
    .bind(&task.id)
    .bind(PHASE_PREPARED)
    .fetch_optional(&state.db)
    .await?;
    let Some((id, target_branch, target_before, reviewed, candidate)) = prepared else {
        return Err(anyhow::anyhow!(
            "任务 {} 没有待合入的候选提交，需要重新验收",
            task.key
        ));
    };
    let record = OperationRecord {
        id: &id,
        task,
        target_branch: &target_branch,
        target_before: &target_before,
        reviewed: &reviewed,
        worktree: task.worktree.as_deref(),
    };
    let tip = git::commit_of(&repo, &target_branch).await?;
    if tip != target_before {
        // 人工验收期间目标分支前进了：候选提交的基线过期，不能覆盖。
        let error = git::GitError::MergeFailed {
            detail: format!(
                "目标分支 {target_branch} 已从 {} 前进到 {}，候选提交需要重新生成",
                short(&target_before),
                short(&tip)
            ),
        };
        record
            .finish(state, PHASE_ROLLED_BACK, None, &format!("{error:#}"))
            .await?;
        return Err(error.into());
    }
    if let Err(error) = verify_candidate(&repo, &target_before, &candidate).await {
        record
            .finish(state, PHASE_FAILED, None, &format!("{error:#}"))
            .await?;
        return Err(error);
    }
    record
        .prepare(state, &candidate, PHASE_FAST_FORWARDING)
        .await?;
    let message = format!("domo(task-{}): {}", task.key, task.title);
    finish_to(state, project, task, target, &record, &candidate, &message).await?;
    Ok(TaskMergeOutcome::Merged { commit: candidate })
}

/// 人工拒绝里程碑：候选提交作废，目标分支不动。
pub(crate) async fn discard_prepared(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
) -> Result<()> {
    sqlx::query(
        "UPDATE task_merge_operations SET phase = ?, finished_at = ?, error = ? \
         WHERE task_id = ? AND phase = ?",
    )
    .bind(PHASE_ROLLED_BACK)
    .bind(now())
    .bind("人工验收拒绝，候选提交作废")
    .bind(&task.id)
    .bind(PHASE_PREPARED)
    .execute(&state.db)
    .await?;
    drop_candidate_branch(state, project, task).await;
    Ok(())
}

async fn reject_unresolved(state: &AppState, task_id: &str) -> Result<()> {
    let unresolved: Option<Option<String>> = sqlx::query_scalar(
        "SELECT error FROM task_merge_operations WHERE task_id = ? AND phase = 'recovery_required' \
         ORDER BY started_at DESC LIMIT 1",
    )
    .bind(task_id)
    .fetch_optional(&state.db)
    .await?;
    if let Some(error) = unresolved {
        return Err(git::GitError::MergeRecoveryRequired {
            task: task_id.to_string(),
            detail: error.unwrap_or_else(|| "操作记录与仓库现状不符".into()),
        }
        .into());
    }
    Ok(())
}

/// 快进目标分支并收口操作记录；失败时尽量恢复操作前引用。
async fn finish_to(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
    target: &TaskMergeTarget,
    record: &OperationRecord<'_>,
    candidate: &str,
    message: &str,
) -> Result<()> {
    let checkouts = paths::project_checkouts(&state.cfg.worktree_root, &project.id);
    let repo = paths::project_repo(&checkouts);
    let target_before = record.target_before;
    // 目标分支已检出时要求干净：快进不覆盖未提交改动。
    if git::current_branch(&target.worktree).await.ok().as_deref() == Some(target.branch.as_str())
        && !git::status_porcelain(&target.worktree)
            .await?
            .trim()
            .is_empty()
    {
        let error = git::GitError::DirtyMergeTarget {
            path: target.worktree.display().to_string(),
        };
        record
            .finish(state, PHASE_ROLLED_BACK, None, &format!("{error:#}"))
            .await?;
        return Err(error.into());
    }
    let fast_forward = match git::worktree_for_branch(&repo, &target.branch).await? {
        Some(path) => {
            if !git::status_porcelain(&path).await?.trim().is_empty() {
                Err(git::GitError::DirtyMergeTarget {
                    path: path.display().to_string(),
                })
            } else {
                git::merge_ff_only(&path, candidate).await
            }
        }
        None => git::update_branch_ref(&repo, &target.branch, candidate, target_before).await,
    };
    let tip = git::commit_of(&repo, &target.branch).await?;
    if let Err(error) = fast_forward {
        let restored = tip == target_before;
        if !restored {
            if let Some(path) = git::worktree_for_branch(&repo, &target.branch).await? {
                let _ = git::reset_hard_to(&path, target_before).await;
            }
            let _ = git::update_branch_ref(&repo, &target.branch, target_before, &tip).await;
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
        let error = git::GitError::MergeFailed {
            detail: format!(
                "目标分支 {} 未快进到候选提交 {}",
                target.branch,
                short(candidate)
            ),
        };
        record
            .finish(state, PHASE_RECOVERY_REQUIRED, None, &format!("{error:#}"))
            .await?;
        return Err(error.into());
    }
    record.finish(state, PHASE_COMPLETED, None, "").await?;
    drop_candidate_branch(state, project, task).await;
    emit(
        &state.db,
        &state.bus,
        Some(&project.id),
        Some(&task.id),
        "task_delivery_merged",
        format!(
            "任务 {} 交付合入{}，被验收版本 {}，合入版本 {}（{}）",
            task.key,
            target.label,
            short(record.reviewed),
            short(candidate),
            message
        ),
    )
    .await;
    Ok(())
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
    worktree: Option<&'a str>,
}

impl OperationRecord<'_> {
    async fn start(&self, state: &AppState, phase: &str, error: Option<&str>) -> Result<()> {
        sqlx::query(
            "INSERT INTO task_merge_operations(id, project_id, task_id, operation, target_branch, \
             target_before, reviewed_commit, worktree, phase, error, started_at) \
             VALUES(?, ?, ?, 'task', ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(self.id)
        .bind(&self.task.project_id)
        .bind(&self.task.id)
        .bind(self.target_branch)
        .bind(self.target_before)
        .bind(self.reviewed)
        .bind(self.worktree)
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

/// 重启时核对未完成的任务合入：目标分支已包含候选提交则补记成功；目标分支未动
/// 则可判定为回滚；其余情况要求人工检查。
pub(crate) async fn reconcile_task_merges(state: &AppState) -> Result<()> {
    let operations: Vec<PendingMerge> = sqlx::query_as(
        "SELECT id, project_id, target_branch, target_before, reviewed_commit, merged_commit, \
             worktree FROM task_merge_operations \
             WHERE phase NOT IN ('completed', 'rolled_back', 'failed')",
    )
    .fetch_all(&state.db)
    .await?;
    for (id, project_id, target_branch, target_before, reviewed, merged, _) in operations {
        let project = sqlx::query_as::<_, ProjectRow>("SELECT * FROM projects WHERE id = ?")
            .bind(&project_id)
            .fetch_optional(&state.db)
            .await?;
        let Some(project) = project else {
            continue;
        };
        let checkouts = paths::project_checkouts(&state.cfg.worktree_root, &project.id);
        let repo = paths::project_repo(&checkouts);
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
            PHASE_ROLLED_BACK
        } else {
            PHASE_RECOVERY_REQUIRED
        };
        let error = if phase == PHASE_RECOVERY_REQUIRED {
            Some("引用与操作记录不符，需人工检查".to_string())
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

#[cfg(test)]
mod tests {
    use super::candidate_branch;

    /// 同一个仓库上可以同时有多个项目，任务 key 只在项目内唯一。候选分支必须
    /// 带项目作用域，否则两个项目的同名任务会抢同一条分支，后到的验收者
    /// `switch -C` 失败，交付卡在验收阶段。
    #[test]
    fn candidate_branch_is_scoped_by_project() {
        let first = candidate_branch("prj_aaaaaaaa1111", "T1");
        let second = candidate_branch("prj_bbbbbbbb2222", "T1");
        assert_eq!(first, "domo-merge/aaaaaaaa/T1");
        assert_ne!(first, second);
        assert_eq!(candidate_branch("prj_aaaaaaaa1111", "T1"), first);
    }
}
