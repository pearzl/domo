//! 项目报告提交、人工评议与验收处置。

use std::path::PathBuf;

use axum::extract::{Path, State};
use axum::Json;
use serde_json::{json, Value};

use crate::agents;
use crate::continuation::{self, Checkpoint};
use crate::domain::{self, now};
use crate::events::emit;
use crate::models::*;
use crate::paths;
use crate::replan;
use crate::state::AppState;
use crate::transitions::{ProjectAction, Transitions};

use super::helpers::require_project;
use super::ApiError;

pub(super) async fn submit_report(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<ReportRequest>,
) -> Result<Json<Value>, ApiError> {
    let project = require_project(&state, &id).await?;
    if project.status.as_deref() == Some(STATUS_ARCHIVED) {
        return Err(ApiError::bad("项目已归档"));
    }
    let feedback = request
        .feedback
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let event_kind: Option<&'static str>;
    let event_message: String;
    let mut replan_reason: Option<String> = None;
    {
        let transition = Transitions::lock(&state).await;
        let current = transition.project(&id, ProjectAction::Report).await?;
        if current.replan_generation != project.replan_generation
            || current.stage != project.stage
            || current.report != project.report
        {
            return Err(ApiError::conflict("报告所属计划已变化，请刷新后重试"));
        }
        let project = current;
        match request.action.as_str() {
            // 提问：由撰写报告的会话回答，只写答复，不改报告也不改项目状态。
            "comment" => {
                if project.stage != STAGE_SUMMARIZING || project.report.is_none() {
                    return Err(ApiError::bad("当前没有等待验收的项目报告，无法提问"));
                }
                require_opinion(&feedback)?;
                queue_report_question(&state, &project, &feedback).await?;
                record_report_opinion(&state, &id, &feedback).await?;
                event_kind = None;
                event_message = String::new();
            }
            "accept" => {
                if project.stage != STAGE_SUMMARIZING || project.report.is_none() {
                    return Err(ApiError::bad("当前没有等待验收的项目报告"));
                }
                let issues = project
                    .acceptance
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .and_then(|value| value["issues"].as_array().map(Vec::len))
                    .unwrap_or(0);
                if issues > 0 && feedback.is_empty() {
                    return Err(ApiError::bad(
                        "报告带未闭合项，接受时必须填写理由，说明为什么可以带缺口结项",
                    ));
                }
                if !feedback.is_empty() {
                    let round = record_report_opinion(&state, &id, &feedback).await?;
                    event_message = format!("项目报告已通过（附第 {round} 条意见），项目完成");
                } else {
                    event_message = "项目报告已通过，项目完成".into();
                }
                close_report_question(&state, &id).await?;
                let accepted_commit = if project.is_git() {
                    crate::git::commit_of(
                        &std::path::PathBuf::from(&project.repo_path),
                        &project.branch,
                    )
                    .await
                    .ok()
                } else {
                    None
                };
                sqlx::query(
                    "UPDATE projects SET stage = ?, status = NULL, blocked_reason = NULL, \
                     report_feedback = NULL, accept_reason = ?, accepted_commit = ?, updated_at = ? \
                     WHERE id = ?",
                )
                .bind(STAGE_COMPLETED)
                .bind((!feedback.is_empty()).then_some(feedback.as_str()))
                .bind(accepted_commit.as_deref())
                .bind(now())
                .bind(&id)
                .execute(&state.db)
                .await?;
                event_kind = Some("project_completed");
            }
            // 处置一：要求重新撰写（可多轮重复，意见持久化 + 触发重写作业）。
            "reject" => {
                if project.stage != STAGE_SUMMARIZING || project.report.is_none() {
                    return Err(ApiError::bad("当前没有等待验收的项目报告"));
                }
                require_opinion(&feedback)?;
                let round = record_report_opinion(&state, &id, &feedback).await?;
                close_report_question(&state, &id).await?;
                sqlx::query(
                        "UPDATE projects SET stage = ?, status = CASE WHEN status IN ('pausing', 'paused') \
                         THEN status ELSE ? END, report = NULL, \
                         report_feedback = ?, blocked_reason = NULL, updated_at = ? WHERE id = ?",
                    )
                    .bind(STAGE_SUMMARIZING)
                    .bind(STATUS_RUNNING)
                    .bind(&feedback)
                    .bind(now())
                    .bind(&id)
                    .execute(&state.db)
                    .await?;
                event_kind = Some("report_rejected");
                event_message = format!("项目报告被要求重写（第 {round} 条意见）：{feedback}");
            }
            // 处置二：要求重新规划，项目回到项目分析阶段（复用重规划路径）。
            "replan" => {
                if project.stage != STAGE_SUMMARIZING || project.report.is_none() {
                    return Err(ApiError::bad("当前没有等待验收的项目报告"));
                }
                require_opinion(&feedback)?;
                let round = record_report_opinion(&state, &id, &feedback).await?;
                event_kind = None;
                event_message = format!(
                    "项目报告被要求重新规划（第 {round} 条意见），项目回到项目分析阶段：{feedback}"
                );
                close_report_question(&state, &id).await?;
                replan_reason = Some(feedback.clone());
            }
            _ => {
                return Err(ApiError::bad(
                    "action 必须是 accept、reject、replan 或 comment",
                ))
            }
        }
    }
    // replan::request 自己加调度锁并记录重规划请求，方案确认时才作废旧计划，
    // 因此放在锁外调用。
    if let Some(reason) = replan_reason {
        if replan::request_report(&state, &project, &reason)
            .await?
            .is_none()
        {
            return Err(ApiError::conflict("报告所属计划已变化，请刷新后重试"));
        }
        state.notify_scheduler();
        return Ok(Json(json!({"ok": true, "action": "replan"})));
    }
    if let Some(event_kind) = event_kind {
        emit(
            &state.db,
            &state.bus,
            Some(&id),
            None,
            event_kind,
            event_message,
        )
        .await;
    }
    state.notify_scheduler();
    Ok(Json(json!({"ok": true, "action": request.action})))
}

/// Retry verification without recreating implementation work or resetting costs.
pub(super) async fn retry_acceptance(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let transition = Transitions::lock(&state).await;
    let project = transition.project(&id, ProjectAction::Report).await?;
    if project.stage != STAGE_SUMMARIZING
        || project.status.as_deref() != Some(STATUS_BLOCKED)
        || project.report.is_some()
        || project.replan_active != 0
        || project.acceptance.is_none()
    {
        return Err(ApiError::conflict("当前项目没有等待重新验收的结论"));
    }
    let active: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE project_id = ? AND status = 'running'")
            .bind(&id)
            .fetch_one(&state.db)
            .await?;
    if active > 0 {
        return Err(ApiError::conflict("上一轮作业尚未结算"));
    }
    if let Some(reason) = crate::delivery::gate(&state.db, &id, None).await? {
        return Err(ApiError::conflict(reason));
    }
    sqlx::query("UPDATE projects SET acceptance = NULL, acceptance_passed = 0, acceptance_at = NULL, blocked_reason = NULL, status = 'running', updated_at = ? WHERE id = ?")
        .bind(now()).bind(&id).execute(&state.db).await?;
    emit(
        &state.db,
        &state.bus,
        Some(&id),
        None,
        "project_acceptance_retried",
        "用户补齐条件或完成裁决，重新进行项目验收",
    )
    .await;
    state.notify_scheduler();
    Ok(Json(json!({"ok": true})))
}

/// Queue a summary job that resumes the report author's session to answer one
/// question. The pending job carries the question in its own directory and is
/// consumed through `project_continuations`, so only one Q&A can be in flight.
async fn queue_report_question(
    state: &AppState,
    project: &ProjectRow,
    feedback: &str,
) -> Result<(), ApiError> {
    let in_flight: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM project_continuations pc \
         JOIN jobs j ON j.id = pc.job_id WHERE pc.project_id = ? \
         AND j.role = ? AND j.failure_kind = ?) \
         + (SELECT COUNT(*) FROM jobs WHERE project_id = ? AND role = ? \
         AND failure_kind = ?)",
    )
    .bind(&project.id)
    .bind(JOB_ROLE_SUMMARY)
    .bind(REPORT_QUESTION_FAILURE_KIND)
    .bind(&project.id)
    .bind(JOB_ROLE_SUMMARY)
    .bind(REPORT_QUESTION_FAILURE_KIND)
    .fetch_one(&state.db)
    .await
    .map_err(|error| ApiError::internal(anyhow::Error::from(error)))?;
    if in_flight > 0 {
        return Err(ApiError::conflict(
            "已有一个报告问答在进行中，请等待答复后再提问",
        ));
    }
    let author: Option<JobRow> = sqlx::query_as(
        "SELECT * FROM jobs WHERE project_id = ? AND task_id IS NULL \
         AND role IN (?, ?) AND status = ? ORDER BY rowid DESC LIMIT 1",
    )
    .bind(&project.id)
    .bind(JOB_ROLE_SUMMARY)
    .bind(JOB_ROLE_ACCEPTANCE)
    .bind(JOB_STATUS_SUCCEEDED)
    .fetch_optional(&state.db)
    .await
    .map_err(|error| ApiError::internal(anyhow::Error::from(error)))?;
    let author = author
        .ok_or_else(|| ApiError::bad("找不到撰写报告的作业会话，请驳回后重新规划"))?;
    let agent_id = author
        .agent_id
        .as_deref()
        .ok_or_else(|| ApiError::bad("撰写报告的作业没有关联 Agent，无法回答提问"))?;
    let agent = crate::db::load_agent(&state.db, agent_id)
        .await
        .map_err(|error| ApiError::internal(anyhow::anyhow!("{error}")))?
        .ok_or_else(|| ApiError::bad("撰写报告的 Agent 已不存在，无法回答提问"))?;
    // Resume when the author's session is still recoverable; otherwise answer
    // in a fresh session rather than leaving the question unanswered.
    let workspace = PathBuf::from(&project.workspace);
    let author_dir = paths::job_dir(&workspace, &author.id);
    let session = continuation::load(&author_dir)
        .await
        .map(|record| record.session)
        .unwrap_or_default();

    let job_id = domain::new_id("job");
    let dir = paths::job_dir(&workspace, &job_id);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|error| ApiError::internal(anyhow::Error::from(error)))?;
    tokio::fs::write(dir.join("question.md"), feedback)
        .await
        .map_err(|error| ApiError::internal(anyhow::Error::from(error)))?;
    // A resumed job reads its working directory from its own context.json.
    if let Ok(context) = tokio::fs::read(author_dir.join("context.json")).await {
        tokio::fs::write(dir.join("context.json"), context)
            .await
            .map_err(|error| ApiError::internal(anyhow::Error::from(error)))?;
    }
    continuation::save(
        &dir,
        &Checkpoint {
            session,
            agent_kind: agent.kind.clone(),
            turns: 0,
            missing_rounds: 0,
            protocol_rounds: 0,
            eligible: true,
            diagnostic: agents::Diagnosis::stopped(agents::StopReason::ServiceInterrupted),
        },
    )
    .await
    .map_err(|error| ApiError::internal(anyhow::Error::from(error)))?;

    let mut tx = state.db.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query(
        "INSERT INTO jobs (id, project_id, task_id, role, agent_id, status, failure_kind, \
         attempt, prompt, replan_generation, created_at) VALUES (?, ?, NULL, ?, ?, ?, ?, 1, ?, ?, ?)",
    )
    .bind(&job_id)
    .bind(&project.id)
    .bind(JOB_ROLE_SUMMARY)
    .bind(&agent.id)
    .bind(JOB_STATUS_FAILED)
    .bind(REPORT_QUESTION_FAILURE_KIND)
    .bind(feedback)
    .bind(project.replan_generation)
    .bind(now())
    .execute(&mut *tx)
    .await
    .map_err(|error| ApiError::internal(anyhow::Error::from(error)))?;
    sqlx::query(
        "INSERT INTO project_continuations(project_id, job_id) VALUES(?, ?) \
         ON CONFLICT(project_id) DO UPDATE SET job_id = excluded.job_id",
    )
    .bind(&project.id)
    .bind(&job_id)
    .execute(&mut *tx)
    .await
    .map_err(|error| ApiError::internal(anyhow::Error::from(error)))?;
    tx.commit().await.map_err(|error| ApiError::internal(anyhow::Error::from(error)))?;
    Ok(())
}

/// Accept/reject/replan closes an open question: its answer is no longer useful
/// once the report is settled.
pub(super) async fn close_report_question(state: &AppState, project_id: &str) -> Result<(), ApiError> {
    let job_id: Option<String> = sqlx::query_scalar(
        "SELECT job_id FROM project_continuations WHERE project_id = ?",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|error| ApiError::internal(anyhow::Error::from(error)))?;
    if let Some(job_id) = job_id {
        let pending: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM jobs WHERE id = ? AND role = ? AND failure_kind = ? \
             AND status = ?",
        )
        .bind(&job_id)
        .bind(JOB_ROLE_SUMMARY)
        .bind(REPORT_QUESTION_FAILURE_KIND)
        .bind(JOB_STATUS_FAILED)
        .fetch_one(&state.db)
        .await
        .map_err(|error| ApiError::internal(anyhow::Error::from(error)))?;
        if pending > 0 {
            sqlx::query(
                "UPDATE jobs SET status = ?, failure_kind = 'superseded', finished_at = ? WHERE id = ?",
            )
            .bind(JOB_STATUS_CANCELED)
            .bind(now())
            .bind(&job_id)
            .execute(&state.db)
            .await
            .map_err(|error| ApiError::internal(anyhow::Error::from(error)))?;
        }
        sqlx::query("DELETE FROM project_continuations WHERE project_id = ? AND job_id = ?")
            .bind(project_id)
            .bind(&job_id)
            .execute(&state.db)
            .await
            .map_err(|error| ApiError::internal(anyhow::Error::from(error)))?;
    }
    Ok(())
}

/// 意见不能为空：评议记录必须可回溯，空意见不会产生任何处置。
pub(super) fn require_opinion(feedback: &str) -> Result<(), ApiError> {
    if feedback.trim().is_empty() {
        return Err(ApiError::bad("必须填写意见"));
    }
    Ok(())
}

/// 把一条人工意见写入 messages（角色 review），并返回它在评议记录中的序号。
pub(super) async fn record_report_opinion(
    state: &AppState,
    project_id: &str,
    feedback: &str,
) -> Result<i64, ApiError> {
    let existing: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE project_id = ? AND role = ?")
            .bind(project_id)
            .bind(REPORT_MESSAGE_ROLE)
            .fetch_one(&state.db)
            .await?;
    crate::runner::insert_message(&state.db, project_id, REPORT_MESSAGE_ROLE, feedback)
        .await
        .map_err(|error| ApiError::internal(anyhow::Error::from(error)))?;
    emit(
        &state.db,
        &state.bus,
        Some(project_id),
        None,
        "report_opinion",
        format!(
            "人工提交报告意见（第 {} 条）：{}",
            existing + 1,
            preview_opinion(feedback)
        ),
    )
    .await;
    Ok(existing + 1)
}

pub(crate) fn preview_opinion(feedback: &str) -> String {
    let first = feedback.lines().next().unwrap_or(feedback);
    let mut text: String = first.chars().take(80).collect();
    if first.chars().count() > 80 {
        text.push('…');
    }
    text
}
