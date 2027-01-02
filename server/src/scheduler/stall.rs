//! 项目级无进展检查：有非定时任务在运行时，若整个项目连续一段时间没有新进展、
//! 新产出或 Agent 输出，就通知团队助理检查当前状态。

use std::collections::HashSet;
use std::time::Duration;

use serde_json::json;

use crate::collab;
use crate::contracts::{EventType, TriggerType};
use crate::models::Project;
use crate::state::AppState;

pub(super) const DEFAULT_NO_PROGRESS_TIMEOUT_SECS: u64 = 1800;

pub(super) fn no_progress_timeout_secs() -> u64 {
    std::env::var("DOMO_PROJECT_NO_PROGRESS_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_NO_PROGRESS_TIMEOUT_SECS)
}

pub(super) async fn check_project_no_progress(
    state: &AppState,
    project: &Project,
) -> anyhow::Result<()> {
    check_project_no_progress_with_timeout(state, project, no_progress_timeout_secs()).await
}

pub(super) async fn check_project_no_progress_with_timeout(
    state: &AppState,
    project: &Project,
    timeout_secs: u64,
) -> anyhow::Result<()> {
    if project.status != "active" {
        return Ok(());
    }

    let running_ids: Vec<String> = {
        let running = state.inner.running_members.lock();
        running
            .iter()
            .filter(|(_, pid)| pid.as_str() == project.id.as_str())
            .map(|(mid, _)| mid.clone())
            .collect()
    };
    if running_ids.is_empty() {
        return Ok(());
    }

    // 纯 scheduled 任务运行不算“有任务在运行”，避免定时任务干扰无进展判断。
    let processing: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT member_id, trigger_type FROM inbox
         WHERE project_id = ? AND status = 'processing'",
    )
    .bind(&project.id)
    .fetch_all(state.db())
    .await?;
    let non_scheduled: HashSet<&str> = processing
        .iter()
        .filter(|(_, trigger)| trigger != TriggerType::Scheduled.as_str())
        .map(|(mid, _)| mid.as_str())
        .collect();
    let stalled_ids: Vec<String> = running_ids
        .into_iter()
        .filter(|mid| non_scheduled.contains(mid.as_str()))
        .collect();
    if stalled_ids.is_empty() {
        return Ok(());
    }

    let since = state.project_progress_since(&project.id);
    let elapsed = since.elapsed();
    if elapsed < Duration::from_secs(timeout_secs) {
        return Ok(());
    }

    // 先重置计时，避免本轮通知失败或助理不可用时每个 tick 重复触发。
    state.reset_project_progress_clock(&project.id);

    let mut running_members = Vec::new();
    let mut names = Vec::new();
    for mid in &stalled_ids {
        if let Ok(member) = collab::get_member(state, mid).await {
            names.push(member.name.clone());
            running_members.push(json!({
                "id": member.id,
                "name": member.name,
                "title": member.title,
                "current_work": member.current_work,
                "status": member.status,
                "last_active_at": member.last_active_at,
            }));
        }
    }

    let assistant = match collab::assistant_member(state, &project.id).await {
        Ok(assistant) => assistant,
        Err(error) => {
            tracing::warn!(
                project_id = %project.id,
                error = %error,
                "无进展检查找不到团队助理，跳过本次通知"
            );
            return Ok(());
        }
    };
    if assistant.status == "paused" || assistant.status == "stopped" {
        tracing::info!(
            project_id = %project.id,
            assistant_status = %assistant.status,
            "团队助理当前暂停/停止，跳过无进展检查通知"
        );
        return Ok(());
    }

    let existing: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM inbox
         WHERE project_id = ? AND member_id = ? AND trigger_type = ?
           AND status IN ('pending', 'processing')",
    )
    .bind(&project.id)
    .bind(&assistant.id)
    .bind(TriggerType::StallCheck.as_str())
    .fetch_one(state.db())
    .await
    .unwrap_or(0);
    if existing > 0 {
        return Ok(());
    }

    let elapsed_secs = elapsed.as_secs();
    let who = if names.is_empty() {
        "未知成员".to_string()
    } else {
        names.join("、")
    };
    let content = format!(
        "项目已连续 {} 秒没有新的更新、产出或 Agent 输出；当前仍在运行的任务：{}。请检查当前状态，判断是正常长任务还是需要介入处理。",
        elapsed_secs, who
    );
    let payload = json!({
        "timeout_secs": timeout_secs,
        "elapsed_secs": elapsed_secs,
        "running_members": running_members,
        "content": content,
    });
    let enqueued = collab::enqueue_inbox(
        state,
        &project.id,
        &assistant.id,
        TriggerType::StallCheck.as_str(),
        None,
        None,
        payload.clone(),
        0,
    )
    .await?;
    if enqueued {
        collab::emit_event(
            state,
            Some(&project.id),
            Some(&assistant.id),
            EventType::ProjectNoProgress.as_str(),
            &format!("项目连续 {} 秒无新进展，已通知{}检查当前状态", elapsed_secs, assistant.name),
            json!({
                "timeout_secs": timeout_secs,
                "elapsed_secs": elapsed_secs,
                "running_members": payload.get("running_members").cloned().unwrap_or(json!([])),
                "triggers": [TriggerType::StallCheck.as_str()],
            }),
        )
        .await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;
    use crate::models::now;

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
            "domo_stall_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::init_pool(&dir.join("test.sqlite")).await.unwrap();
        crate::db::migrate(&db).await.unwrap();
        let (tx, _) = tokio::sync::broadcast::channel(16);
        let state = AppState::new(db, dir.clone(), "http://127.0.0.1:0".into(), tx);
        TestEnv { state, dir }
    }

    async fn insert_project(state: &AppState, id: &str) -> Project {
        let ts = now();
        sqlx::query(
            "INSERT INTO projects (id, name, goal, background, expected_outcome, constraints, workspace_path, output_dir, status, delivery_submitted, team_id, team_name, team_revision, team_snapshot, guardrails, budget_limit_usd, budget_used_usd, created_at, updated_at, last_activity_at) VALUES (?, ?, '', '', '', '', 'C:/tmp/domo-test-ws', 'output', 'active', 0, 't1', '测试团队', 1, '{}', '', 0, 0, ?, ?, ?)",
        )
        .bind(id)
        .bind(id)
        .bind(&ts)
        .bind(&ts)
        .bind(&ts)
        .execute(state.db())
        .await
        .unwrap();
        sqlx::query_as::<_, Project>("SELECT * FROM projects WHERE id = ?")
            .bind(id)
            .fetch_one(state.db())
            .await
            .unwrap()
    }

    async fn insert_member(
        state: &AppState,
        id: &str,
        project_id: &str,
        kind: &str,
        status: &str,
        current_work: &str,
    ) {
        let ts = now();
        sqlx::query(
            "INSERT INTO project_members (id, project_id, team_role_id, role_key, kind, name, title, description, responsibilities, working_style, agent_profile_id, model, skills, mcp, knowledge, status, current_work, session_id, token, sort_order, last_active_at, created_at, current_depth) VALUES (?, ?, NULL, ?, ?, ?, '角色', '', '', '', NULL, '', '[]', '[]', '', ?, ?, NULL, ?, 1, ?, ?, 0)",
        )
        .bind(id)
        .bind(project_id)
        .bind(if kind == "assistant" { "assistant" } else { "dev" })
        .bind(kind)
        .bind(id)
        .bind(status)
        .bind(current_work)
        .bind(format!("tok_{id}"))
        .bind(&ts)
        .bind(&ts)
        .execute(state.db())
        .await
        .unwrap();
    }

    async fn insert_inbox(
        state: &AppState,
        id: &str,
        project_id: &str,
        member_id: &str,
        trigger_type: &str,
        status: &str,
    ) {
        sqlx::query(
            "INSERT INTO inbox (id, project_id, member_id, trigger_type, payload, status, depth, created_at) VALUES (?, ?, ?, ?, '{}', ?, 1, ?)",
        )
        .bind(id)
        .bind(project_id)
        .bind(member_id)
        .bind(trigger_type)
        .bind(status)
        .bind(now())
        .execute(state.db())
        .await
        .unwrap();
    }

    async fn mark_running(state: &AppState, project_id: &str, member_id: &str) {
        state
            .inner
            .running_members
            .lock()
            .insert(member_id.to_string(), project_id.to_string());
    }

    async fn set_progress_old(state: &AppState, project_id: &str, secs: u64) {
        let old = std::time::Instant::now() - Duration::from_secs(secs);
        state
            .inner
            .project_progress
            .lock()
            .insert(project_id.to_string(), old);
    }

    #[tokio::test]
    async fn enqueues_assistant_check_when_project_has_running_task_without_progress() {
        let env = test_env().await;
        let project = insert_project(&env.state, "p1").await;
        insert_member(&env.state, "a1", "p1", "assistant", "idle", "").await;
        insert_member(&env.state, "m1", "p1", "role", "working", "研发中").await;
        insert_inbox(&env.state, "i1", "p1", "m1", "user_message", "processing").await;
        mark_running(&env.state, "p1", "m1").await;
        set_progress_old(&env.state, "p1", 1801).await;

        check_project_no_progress_with_timeout(&env.state, &project, 1800)
            .await
            .unwrap();

        let trigger: String = sqlx::query_scalar(
            "SELECT trigger_type FROM inbox WHERE member_id = 'a1' AND status = 'pending'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(trigger, "stall_check");
        let event_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE project_id = 'p1' AND event_type = 'project.no_progress'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(event_count, 1);

        // 计时已重置，且已有待处理检查，不会重复触发。
        check_project_no_progress_with_timeout(&env.state, &project, 1800)
            .await
            .unwrap();
        let inbox_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM inbox WHERE member_id = 'a1' AND trigger_type = 'stall_check'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(inbox_count, 1);
    }

    #[tokio::test]
    async fn ignores_scheduled_only_running_tasks() {
        let env = test_env().await;
        let project = insert_project(&env.state, "p1").await;
        insert_member(&env.state, "a1", "p1", "assistant", "idle", "").await;
        insert_member(&env.state, "m1", "p1", "role", "working", "").await;
        insert_inbox(&env.state, "i1", "p1", "m1", "scheduled", "processing").await;
        mark_running(&env.state, "p1", "m1").await;
        set_progress_old(&env.state, "p1", 1801).await;

        check_project_no_progress_with_timeout(&env.state, &project, 1800)
            .await
            .unwrap();

        let inbox_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM inbox WHERE member_id = 'a1' AND trigger_type = 'stall_check'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(inbox_count, 0);
        let event_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE project_id = 'p1' AND event_type = 'project.no_progress'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(event_count, 0);
    }

    #[tokio::test]
    async fn does_not_trigger_before_timeout() {
        let env = test_env().await;
        let project = insert_project(&env.state, "p1").await;
        insert_member(&env.state, "a1", "p1", "assistant", "idle", "").await;
        insert_member(&env.state, "m1", "p1", "role", "working", "").await;
        insert_inbox(&env.state, "i1", "p1", "m1", "mention", "processing").await;
        mark_running(&env.state, "p1", "m1").await;
        set_progress_old(&env.state, "p1", 10).await;

        check_project_no_progress_with_timeout(&env.state, &project, 1800)
            .await
            .unwrap();

        let inbox_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM inbox WHERE member_id = 'a1' AND trigger_type = 'stall_check'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(inbox_count, 0);
    }

    #[tokio::test]
    async fn anomaly_events_do_not_refresh_progress() {
        let env = test_env().await;
        insert_project(&env.state, "p1").await;
        let old = std::time::Instant::now() - Duration::from_secs(120);
        env.state
            .inner
            .project_progress
            .lock()
            .insert("p1".to_string(), old);

        collab::emit_event(
            &env.state,
            Some("p1"),
            Some("m1"),
            "member.turn_anomaly",
            "成员本轮异常，系统正在自动恢复",
            json!({ "action": "rotate_session" }),
        )
        .await;
        let after = *env.state.inner.project_progress.lock().get("p1").unwrap();
        assert_eq!(after, old);
    }

    #[tokio::test]
    async fn scheduled_noise_events_do_not_refresh_progress() {
        let env = test_env().await;
        insert_project(&env.state, "p1").await;
        let old = std::time::Instant::now() - Duration::from_secs(120);
        env.state
            .inner
            .project_progress
            .lock()
            .insert("p1".to_string(), old);

        collab::emit_event(
            &env.state,
            Some("p1"),
            Some("m1"),
            "schedule.triggered",
            "定时任务触发",
            json!({ "schedule_id": "s1" }),
        )
        .await;
        collab::emit_event(
            &env.state,
            Some("p1"),
            Some("m1"),
            "member.turn_done",
            "完成一次处理",
            json!({ "triggers": ["scheduled"] }),
        )
        .await;
        let after_noise = *env.state.inner.project_progress.lock().get("p1").unwrap();
        assert_eq!(after_noise, old);

        collab::emit_event(
            &env.state,
            Some("p1"),
            Some("m1"),
            "member.turn_done",
            "完成一次处理",
            json!({ "triggers": ["user_message"] }),
        )
        .await;
        let after_real = *env.state.inner.project_progress.lock().get("p1").unwrap();
        assert!(after_real > old);
    }
}
