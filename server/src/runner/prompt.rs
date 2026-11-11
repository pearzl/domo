use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::json;

use crate::git;
use crate::models::*;
use crate::paths;
use crate::prompts::{
    DependencyInfo, DerivedTaskInfo, PromptData, SummaryTaskInfo, TaskInfo, TaskStateInfo,
};
use crate::state::AppState;

use super::common::{load_task, parse_json_list};

pub(super) async fn build_prompt_data(
    state: &AppState,
    project: &ProjectRow,
    task: Option<&TaskRow>,
    job: &JobRow,
    cwd: &Path,
) -> Result<PromptData> {
    let mut dependencies = Vec::new();
    let mut task_info = None;
    let mut verifier_issues = Vec::new();
    let mut derived_from = None;
    let mut derived_tasks = Vec::new();
    if let Some(task) = task {
        let deps = parse_json_list(&task.deps);
        verifier_issues = parse_json_list(&task.verifier_issues);
        for dep in &deps {
            if let Some(row) = sqlx::query_as::<_, TaskRow>(
                "SELECT * FROM tasks WHERE project_id = ? AND key = ? \
                 AND COALESCE(status, '') != ? ORDER BY seq DESC LIMIT 1",
            )
            .bind(&project.id)
            .bind(dep)
            .bind(STATUS_CANCELED)
            .fetch_optional(&state.db)
            .await?
            {
                dependencies.push(DependencyInfo {
                    key: row.key.clone(),
                    title: row.title.clone(),
                    summary: row.result_summary.unwrap_or_default(),
                });
            }
        }
        if let Some(parent_id) = &task.parent_id {
            if let Some(row) = load_task(&state.db, parent_id).await? {
                derived_from = Some(DependencyInfo {
                    key: row.key.clone(),
                    title: row.title.clone(),
                    summary: row.result_summary.unwrap_or_default(),
                });
            }
        }
        let children = sqlx::query_as::<_, TaskRow>(
            "SELECT * FROM tasks WHERE project_id = ? AND parent_id = ? ORDER BY seq ASC",
        )
        .bind(&project.id)
        .bind(&task.id)
        .fetch_all(&state.db)
        .await?;
        for row in children {
            derived_tasks.push(DerivedTaskInfo {
                key: row.key,
                title: row.title,
                stage: row.stage,
                status: row.status,
                summary: row.result_summary.unwrap_or_default(),
            });
        }
        let verification_result: Option<String> = sqlx::query_scalar(
            "SELECT result FROM jobs WHERE task_id = ? AND role = 'verifier' AND status = 'succeeded' ORDER BY rowid DESC LIMIT 1")
            .bind(&task.id).fetch_optional(&state.db).await?.flatten();
        let verification_guidance = verification_result
            .as_deref()
            .and_then(crate::domain::extract_json)
            .filter(|result| result["pass"] == false)
            .and_then(|result| result["guidance"].as_str().map(str::to_string));
        let guidance = match verification_guidance {
            Some(guidance) => format!("{}\n验收处置指导：{guidance}", task.guidance),
            None => task.guidance.clone(),
        };
        task_info = Some(TaskInfo {
            key: task.key.clone(),
            title: task.title.clone(),
            description: task.description.clone(),
            acceptance: parse_json_list(&task.acceptance),
            guidance,
        });
    }
    let messages = sqlx::query_as::<_, MessageRow>(
        "SELECT * FROM messages WHERE project_id = ? ORDER BY created_at ASC",
    )
    .bind(&project.id)
    .fetch_all(&state.db)
    .await?;
    let mut messages = messages;
    if job.role == JOB_ROLE_ANALYSIS {
        // 报告评议由只读报告重写作业处理，不改变分析与实施输入。
        messages.retain(|message| message.role != REPORT_MESSAGE_ROLE);
    }
    let mut summary_tasks = Vec::new();
    let mut completed_tasks = Vec::new();
    let mut canceled_tasks = Vec::new();
    let rows =
        sqlx::query_as::<_, TaskRow>("SELECT * FROM tasks WHERE project_id = ? ORDER BY seq ASC")
            .bind(&project.id)
            .fetch_all(&state.db)
            .await?;
    let task_states: Vec<TaskStateInfo> = rows
        .iter()
        .map(|row| TaskStateInfo {
            key: row.key.clone(),
            title: row.title.clone(),
            status: row.status.clone(),
            stage: row.stage.clone(),
            deps: parse_json_list(&row.deps),
            summary: row.result_summary.clone().unwrap_or_default(),
            last_error: row.last_error.clone(),
        })
        .collect();
    // 已取消任务不参与重规划分区，报告与验收仍要知道哪些范围被放弃。
    let canceled: Vec<SummaryTaskInfo> = rows
        .iter()
        .filter(|row| row.status.as_deref() == Some(STATUS_CANCELED))
        .map(|row| SummaryTaskInfo {
            key: row.key.clone(),
            title: row.title.clone(),
            summary: row
                .result_summary
                .clone()
                .or_else(|| row.last_error.clone())
                .unwrap_or_default(),
        })
        .collect();
    let partition = crate::replan::partition_tasks(rows);
    for row in &partition.retained {
        summary_tasks.push(SummaryTaskInfo {
            key: row.key.clone(),
            title: row.title.clone(),
            summary: row.result_summary.clone().unwrap_or_default(),
        });
    }
    for row in partition.retained {
        completed_tasks.push(SummaryTaskInfo {
            key: row.key,
            title: row.title,
            summary: row.result_summary.unwrap_or_default(),
        });
    }
    canceled_tasks.extend(canceled);
    let workspace = PathBuf::from(&project.workspace);
    let checkouts = paths::project_checkouts(&state.cfg.worktree_root, &project.id);
    let diff_stat = if project.is_git() {
        match job.role.as_str() {
            JOB_ROLE_VERIFIER => {
                let branch = task.and_then(|task| task.branch.clone());
                if let Some(branch) = branch {
                    let from = verifier_base_branch(state, project, task).await;
                    git::diff_summary_between(&paths::project_repo(&checkouts), &from, &branch, 20)
                        .await
                        .unwrap_or_default()
                } else {
                    String::new()
                }
            }
            JOB_ROLE_SUMMARY | JOB_ROLE_ACCEPTANCE => git::diff_summary_between(
                &paths::project_repo(&checkouts),
                &project.base_branch,
                &project.branch,
                20,
            )
            .await
            .unwrap_or_default(),
            _ => String::new(),
        }
    } else {
        String::new()
    };
    let job_dir = paths::job_dir(&workspace, &job.id);
    let proposal = project
        .proposal
        .as_deref()
        .and_then(|raw| serde_json::from_str::<AnalysisProposal>(raw).ok());
    let acceptance_criteria = proposal
        .as_ref()
        .map(|value| value.acceptance.clone())
        .unwrap_or_default();
    let project_summary = proposal.as_ref().map(|value| value.summary.clone());
    let project_assumptions = proposal
        .as_ref()
        .map(|value| value.assumptions.clone())
        .unwrap_or_default();
    // A rejected report is cleared from the project, so the rewrite job reads
    // the last successfully produced report from the audit trail.
    let previous_report = if job.role == JOB_ROLE_SUMMARY {
        let rows: Vec<Option<String>> = sqlx::query_scalar(
            "SELECT result FROM jobs WHERE project_id = ? AND id != ? \
             AND role IN (?, ?) AND status = 'succeeded' AND result IS NOT NULL \
             AND contract_id = (SELECT contract_id FROM jobs WHERE id = ?) \
             ORDER BY rowid DESC LIMIT 10",
        )
        .bind(&project.id)
        .bind(&job.id)
        .bind(JOB_ROLE_ACCEPTANCE)
        .bind(JOB_ROLE_SUMMARY)
        .bind(&job.id)
        .fetch_all(&state.db)
        .await?;
        rows.into_iter().flatten().find_map(|raw| {
            let value = crate::domain::extract_json(&raw)?;
            value
                .get("report")
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        })
    } else {
        None
    };
    // 验收者负责合入、执行者可能在冲突返工时合入目标分支，两者都要知道目标分支；
    // 候选分支只在验收者构建候选提交时使用。父任务分支由任务结构决定。
    let merge_roles = job.role == JOB_ROLE_VERIFIER || job.role == JOB_ROLE_EXECUTOR;
    let (merge_target, merge_target_label, merge_branch) = if merge_roles && project.is_git() {
        match task {
            Some(task) => match super::worktree::task_merge_target(state, project, task).await {
                Ok(target) => (
                    Some(target.branch.clone()),
                    Some(target.label.to_string()),
                    (job.role == JOB_ROLE_VERIFIER)
                        .then(|| super::task_merge::candidate_branch(task)),
                ),
                Err(_) => (None, None, None),
            },
            None => (None, None, None),
        }
    } else {
        (None, None, None)
    };
    // 轮次只对执行作业有意义：轮次与验收退回次数同一个计量，作业失败不推进轮次。
    let (round, round_dispatch) = match (job.role.as_str(), job.task_id.as_deref()) {
        (JOB_ROLE_EXECUTOR, Some(task_id)) => task_round_position(state, task_id, &job.id)
            .await
            .unwrap_or((1, job.attempt.max(1))),
        _ => (0, 0),
    };
    Ok(PromptData {
        role: job.role.clone(),
        project_id: project.id.clone(),
        project_name: project.name.clone(),
        goal: project.goal.clone(),
        cwd: cwd.to_string_lossy().to_string(),
        repo_path: project.repo_path.clone(),
        workspace_type: project.workspace_type.clone(),
        base_branch: project.base_branch.clone(),
        project_branch: project.branch.clone(),
        task: task_info,
        dependencies,
        derived_from,
        derived_tasks,
        messages,
        verifier_issues,
        execution_error: job
            .error
            .clone()
            .or_else(|| task.and_then(|task| task.last_error.clone())),
        summary_tasks,
        completed_tasks,
        canceled_tasks,
        task_states,
        diff_stat,
        job_dir: job_dir.to_string_lossy().to_string(),
        merge_target,
        merge_target_label,
        merge_branch,
        verify_dir: job_dir.join("verify").to_string_lossy().to_string(),
        project_resources_dir: paths::project_resources(&workspace)
            .to_string_lossy()
            .to_string(),
        task_resources_dir: task.map(|task| {
            paths::task_resources(&workspace, task.seq)
                .to_string_lossy()
                .to_string()
        }),
        result_path: job_dir.join("result.json").to_string_lossy().to_string(),
        round,
        round_dispatch,
        report_feedback: project.report_feedback.clone(),
        previous_report,
        replan_reason: project.replan_reason.clone(),
        replan_source: project.replan_source.clone(),
        acceptance_criteria,
        acceptance_result: project.acceptance.clone(),
        project_summary,
        project_assumptions,
        confirm_mode: project.confirm_mode.clone(),
    })
}

/// 按任务轮次投影读取当前作业的轮次与轮内派发序号；查询失败时由调用方回退。
async fn task_round_position(state: &AppState, task_id: &str, job_id: &str) -> Option<(i64, i64)> {
    let rows = sqlx::query_as::<_, (String, String, String, Option<String>, Option<String>, String)>(
        "SELECT id, role, status, execution_job_id, result, created_at FROM jobs WHERE task_id = ? \
         ORDER BY created_at ASC, id ASC",
    )
    .bind(task_id)
    .fetch_all(&state.db)
    .await
    .ok()?;
    let jobs: Vec<crate::rounds::RoundJob<'_>> = rows
        .iter()
        .map(
            |(id, role, status, execution_job_id, result, created_at)| crate::rounds::RoundJob {
                id,
                role,
                status,
                execution_job_id: execution_job_id.as_deref(),
                result: result.as_deref(),
                created_at,
            },
        )
        .collect();
    crate::rounds::project(&jobs)
        .get(job_id)
        .map(|position| (position.round, position.dispatch))
}

/// Verifier diffs must start from the branch the task was cut from, not the
/// project base. Otherwise the prompt carries every earlier project commit.
async fn verifier_base_branch(
    state: &AppState,
    project: &ProjectRow,
    task: Option<&TaskRow>,
) -> String {
    if let Some(parent_id) = task.and_then(|task| task.parent_id.as_deref()) {
        let parent_branch: Option<String> =
            sqlx::query_scalar("SELECT branch FROM tasks WHERE id = ? AND project_id = ?")
                .bind(parent_id)
                .bind(&project.id)
                .fetch_one(&state.db)
                .await
                .ok()
                .flatten();
        if let Some(branch) = parent_branch {
            return branch;
        }
    }
    project.branch.clone()
}

pub(super) fn build_context(
    project: &ProjectRow,
    task: Option<&TaskRow>,
    job: &JobRow,
    cwd: &Path,
    job_dir: &Path,
    data: &PromptData,
    agent: &AgentRow,
) -> serde_json::Value {
    json!({
        "job_id": job.id,
        "role": job.role,
        "agent": {
            "id": agent.id,
            "name": agent.name,
            "kind": agent.kind,
            "model": agent.model,
        },
        "cwd": cwd.to_string_lossy(),
        "job_dir": job_dir.to_string_lossy(),
        "work_resources": {
            "project": data.project_resources_dir,
            "task": data.task_resources_dir,
            "verify": data.verify_dir,
        },
        "project": {
            "id": project.id,
            "name": project.name,
            "goal": project.goal,
            "repo_path": project.repo_path,
            "workspace_type": project.workspace_type,
            "base_branch": project.base_branch,
            "branch": project.branch,
            "replan_reason": project.replan_reason,
            "replan_source": project.replan_source,
            "confirm_mode": project.confirm_mode,
            "confirmed_at": project.confirmed_at,
            "acceptance_at": project.acceptance_at,
        },
        "merge_target": data.merge_target.as_ref().map(|branch| json!({
            "branch": branch,
            "label": data.merge_target_label,
            "candidate_branch": data.merge_branch,
        })),
        "task": task.map(|task| json!({
            "id": task.id,
            "branch": task.branch,
            "key": task.key,
            "title": task.title,
            "description": task.description,
            "acceptance": parse_json_list(&task.acceptance),
            "deps": parse_json_list(&task.deps),
            "parent_id": task.parent_id,
            "stage": task.stage,
            "attempts": task.attempts,
            "rejections": task.rejections,
            "guidance": data.task.as_ref().map(|info| info.guidance.as_str()).unwrap_or(&task.guidance),
        })),
        "parent_task": data.derived_from.as_ref().map(|parent| json!({
            "key": parent.key, "title": parent.title, "summary": parent.summary,
        })),
        "derived_tasks": data.derived_tasks.iter().map(|task| json!({
            "key": task.key, "title": task.title, "stage": task.stage,
            "status": task.status, "summary": task.summary,
        })).collect::<Vec<_>>(),
        "dependencies": data.dependencies.iter().map(|dep| json!({
            "key": dep.key, "title": dep.title, "summary": dep.summary,
        })).collect::<Vec<_>>(),
        "messages": data.messages.iter().map(|message| json!({
            "role": message.role, "content": message.content,
        })).collect::<Vec<_>>(),
        "verifier_issues": data.verifier_issues,
        "execution_error": data.execution_error,
        "summary_tasks": data.summary_tasks.iter().map(|task| json!({
            "key": task.key, "title": task.title, "summary": task.summary,
        })).collect::<Vec<_>>(),
        "completed_tasks": data.completed_tasks.iter().map(|task| json!({
            "key": task.key, "title": task.title, "summary": task.summary,
        })).collect::<Vec<_>>(),
        "canceled_tasks": data.canceled_tasks.iter().map(|task| json!({
            "key": task.key, "title": task.title, "summary": task.summary,
        })).collect::<Vec<_>>(),
        "task_states": data.task_states.iter().map(|task| json!({
            "key": task.key, "title": task.title, "status": task.status,
            "stage": task.stage, "deps": task.deps, "summary": task.summary,
            "last_error": task.last_error,
        })).collect::<Vec<_>>(),
        "diff_stat": data.diff_stat,
        "acceptance_criteria": data.acceptance_criteria,
        "acceptance_result": data.acceptance_result,
        "report_feedback": data.report_feedback,
        "previous_report": data.previous_report,
        "project_summary": data.project_summary,
        "project_assumptions": data.project_assumptions,
    })
}
