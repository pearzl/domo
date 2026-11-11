use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use tokio::fs;

use crate::domain::{now, short_id, slug};
use crate::git;
use crate::models::*;
use crate::paths;
use crate::state::AppState;

pub(crate) struct TaskMergeTarget {
    pub worktree: PathBuf,
    pub branch: String,
    pub label: &'static str,
}

/// Children integrate into their parent's checkout; only root tasks publish to
/// the project delivery branch. Recreating a checkout reuses its saved branch.
pub(crate) async fn task_merge_target(
    state: &AppState,
    project: &ProjectRow,
    task: &TaskRow,
) -> Result<TaskMergeTarget> {
    if let Some(parent_id) = &task.parent_id {
        let parent =
            sqlx::query_as::<_, TaskRow>("SELECT * FROM tasks WHERE id = ? AND project_id = ?")
                .bind(parent_id)
                .bind(&project.id)
                .fetch_one(&state.db)
                .await?;
        if parent.stage == TASK_STAGE_COMPLETED || parent.status.as_deref() == Some(STATUS_CANCELED)
        {
            return Err(anyhow!("父任务已完成或取消，不能接收子任务成果"));
        }
        let branch = parent
            .branch
            .clone()
            .ok_or_else(|| anyhow!("父任务缺少执行分支"))?;
        let worktree = prepare_task_worktree(state, project, Some(&parent)).await?;
        Ok(TaskMergeTarget {
            worktree,
            branch,
            label: "父任务分支",
        })
    } else {
        Ok(TaskMergeTarget {
            worktree: paths::project_repo(&paths::project_checkouts(
                &state.cfg.worktree_root,
                &project.id,
            )),
            branch: project.branch.clone(),
            label: "项目交付分支",
        })
    }
}

/// Every Git job runs in a dedicated worktree root; a mismatch means the agent
/// would read or write another checkout, so the job is rejected before spawn.
/// 普通工作区直接在所选目录中运行，只校验目录存在。
pub(super) async fn ensure_worktree_root(cwd: &Path, is_git: bool) -> Result<()> {
    if !is_git {
        if fs::metadata(cwd).await.map(|meta| meta.is_dir())? {
            return Ok(());
        }
        return Err(anyhow!("工作目录不存在: {}", cwd.display()));
    }
    let expected = fs::canonicalize(cwd).await?;
    let root = fs::canonicalize(git::repo_root(cwd).await?).await?;
    if root != expected {
        return Err(anyhow!(
            "工作目录 {} 不是独立 Git 工作树根目录（实际根目录 {}）",
            expected.display(),
            root.display()
        ));
    }
    Ok(())
}

pub(super) async fn prepare_task_worktree(
    state: &AppState,
    project: &ProjectRow,
    task: Option<&TaskRow>,
) -> Result<PathBuf> {
    let task = task.ok_or_else(|| anyhow!("执行作业缺少任务"))?;
    if !project.is_git() {
        let path = PathBuf::from(&project.repo_path);
        fs::create_dir_all(&path).await?;
        return Ok(path);
    }
    if let Some(worktree) = &task.worktree {
        let path = PathBuf::from(worktree);
        if path.join(".git").exists() {
            return Ok(path);
        }
    }
    let checkouts = paths::project_checkouts(&state.cfg.worktree_root, &project.id);
    let repo = paths::project_repo(&checkouts);
    let path = paths::task_worktree(&checkouts, task.seq);
    let branch = format!(
        "domo-task/{}/{}-{}",
        short_id(&project.id),
        task.seq,
        slug(&task.key)
    );
    let base_branch = if let Some(parent_id) = &task.parent_id {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT branch FROM tasks WHERE id = ? AND project_id = ?",
        )
        .bind(parent_id)
        .bind(&project.id)
        .fetch_one(&state.db)
        .await?
        .ok_or_else(|| anyhow!("父任务缺少执行分支，无法创建子任务工作区"))?
    } else {
        project.branch.clone()
    };
    {
        let _guard = state.git_lock.lock().await;
        if path.exists() {
            let _ = git::remove_worktree(&repo, &path).await;
            if path.exists() {
                let _ = crate::platform::remove_dir_all(&path).await;
            }
        }
        // A crash can leave the worktree registered while its directory is
        // gone. Prune that metadata before adding the path again.
        git::prune_worktrees(&repo).await?;
        git::create_task_worktree(&repo, &base_branch, &path, &branch).await?;
    }
    sqlx::query(
        "UPDATE tasks SET worktree = ?, branch = ?, artifacts_released_at = NULL, updated_at = ? \
         WHERE id = ?",
    )
    .bind(path.to_string_lossy().to_string())
    .bind(&branch)
    .bind(now())
    .bind(&task.id)
    .execute(&state.db)
    .await?;
    Ok(path)
}

/// 验收与执行共用同一个任务工作树：交接前把工作树恢复到任务分支 HEAD，丢弃执行
/// 留下的未提交内容与临时合并分支现场（未提交内容不属于交付）。
pub(super) async fn prepare_verification_worktree(
    state: &AppState,
    project: &ProjectRow,
    task: Option<&TaskRow>,
) -> Result<PathBuf> {
    let task = task.ok_or_else(|| anyhow!("验收作业缺少任务"))?;
    let path = prepare_task_worktree(state, project, Some(task)).await?;
    if !project.is_git() {
        return Ok(path);
    }
    let branch = task
        .branch
        .clone()
        .ok_or_else(|| anyhow!("任务没有执行分支，无法验收"))?;
    {
        let _guard = state.git_lock.lock().await;
        git::checkout_forced(&path, &branch).await?;
    }
    Ok(path)
}
