//! Project layout: the managed tree and the Git checkouts live under two
//! different roots. A job runs with a checkout as cwd, so no managed directory
//! may be an ancestor of it. Directory names use a bounded prefix of an entity
//! id to stay within platform path limits.

use std::path::{Path, PathBuf};

/// 64 bits of an entity id. Large enough to avoid collisions between personal
/// workspaces while keeping every generated path much shorter than the id.
const DIR_KEY_LEN: usize = 16;

/// Managed tree (`jobs/`, `resources/`, `shared/`), separate from checkouts.
pub fn project_workspace(root: &Path, project_id: &str) -> PathBuf {
    root.join(prefixed_key(project_id))
}

/// Git checkouts of one project: the task worktree, the project reference
/// checkout, and the scratch checkouts of conflict resolution and read-only
/// control jobs. Not derived from the managed tree, so walking up from a job's
/// cwd reaches other checkouts only.
pub fn project_checkouts(root: &Path, project_id: &str) -> PathBuf {
    root.join(prefixed_key(project_id))
}

pub fn project_repo(checkouts: &Path) -> PathBuf {
    checkouts.join("repo")
}

/// Job directories hold only flat run files, so they keep the full job id and
/// stay addressable without a lookup table.
pub fn job_dir(workspace: &Path, job_id: &str) -> PathBuf {
    workspace.join("jobs").join(job_id)
}

/// Reusable runtime inputs live outside delivery worktrees and job outputs.
pub fn project_resources(workspace: &Path) -> PathBuf {
    workspace.join("resources").join("project")
}

pub fn task_resources(workspace: &Path, task_seq: i64) -> PathBuf {
    workspace
        .join("resources")
        .join("tasks")
        .join(task_seq.to_string())
}

pub fn task_worktree(checkouts: &Path, task_seq: i64) -> PathBuf {
    checkouts.join("tasks").join(task_seq.to_string())
}

/// 合入冲突处理作业的隔离检出：同样是检出根的子树，不在管理根内。
pub fn resolution_dir(checkouts: &Path, job_id: &str) -> PathBuf {
    checkouts.join("resolution").join(dir_key(job_id))
}

/// 只读控制作业（报告评议）的 cwd：空目录，避免把管理根当作工作目录。
pub fn control_dir(checkouts: &Path, job_id: &str) -> PathBuf {
    checkouts.join("control").join(dir_key(job_id))
}

fn dir_key(id: &str) -> String {
    let key = id.rsplit_once('_').map(|(_, suffix)| suffix).unwrap_or(id);
    key.chars().take(DIR_KEY_LEN).collect()
}

fn prefixed_key(id: &str) -> String {
    match id.rsplit_once('_') {
        Some((prefix, suffix)) => format!(
            "{prefix}_{}",
            suffix.chars().take(DIR_KEY_LEN).collect::<String>()
        ),
        None => dir_key(id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_keep_the_project_prefix_and_bound_the_length() {
        assert_eq!(
            prefixed_key("prj_0123456789abcdef0123456789abcdef"),
            "prj_0123456789abcdef"
        );
        assert_eq!(
            dir_key("job_0123456789abcdef0123456789abcdef"),
            "0123456789abcdef"
        );
        assert_eq!(prefixed_key("short"), "short");
    }

    #[test]
    fn worktree_paths_use_short_directory_names() {
        let id = "prj_0123456789abcdef0123456789abcdef";
        let workspace = project_workspace(Path::new("/home/domo/.domo/workspace"), id);
        let checkouts = project_checkouts(Path::new("/home/domo/.domo/worktrees"), id);
        assert_eq!(
            workspace,
            Path::new("/home/domo/.domo/workspace/prj_0123456789abcdef")
        );
        assert_eq!(
            checkouts,
            Path::new("/home/domo/.domo/worktrees/prj_0123456789abcdef")
        );
        assert_eq!(task_worktree(&checkouts, 128), checkouts.join("tasks/128"));
        assert_eq!(project_repo(&checkouts), checkouts.join("repo"));
        assert_eq!(
            resolution_dir(&checkouts, "job_0123456789abcdef"),
            checkouts.join("resolution/0123456789abcdef")
        );
        assert_eq!(
            control_dir(&checkouts, "job_0123456789abcdef"),
            checkouts.join("control/0123456789abcdef")
        );
        assert_eq!(
            project_resources(&workspace),
            workspace.join("resources/project")
        );
        assert_eq!(
            task_resources(&workspace, 128),
            workspace.join("resources/tasks/128")
        );
    }

    /// 作业以检出目录为 cwd：管理面不得出现在其祖先链上。
    #[test]
    fn managed_dirs_are_not_ancestors_of_a_checkout() {
        let id = "prj_0123456789abcdef";
        let workspace = project_workspace(Path::new("/home/domo/.domo/workspace"), id);
        let checkouts = project_checkouts(Path::new("/home/domo/.domo/worktrees"), id);
        let cwd = task_worktree(&checkouts, 7);
        assert!(!cwd.starts_with(&workspace), "检出不能落在管理根内");
        for dir in [
            job_dir(&workspace, "job_0123456789abcdef"),
            project_resources(&workspace),
            workspace.join("shared"),
        ] {
            assert!(
                !cwd.starts_with(&dir),
                "{} 不应是检出目录 {} 的祖先",
                dir.display(),
                cwd.display()
            );
        }
    }
}
