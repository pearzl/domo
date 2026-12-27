//! 项目定时任务：按间隔或每日固定时间唤醒指定成员。
//! 定时只负责生成一次 `scheduled` 触发（进入成员 inbox）；GitHub 等外部操作由成员 Agent 通过其 Skill / MCP 自行完成。

use anyhow::{anyhow, Result};
use chrono::{DateTime, Duration, Local, NaiveTime, TimeZone, Utc};
use serde_json::json;

use crate::collab;
use crate::models::{now, Schedule};
use crate::state::AppState;

pub fn format_ts(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// 解析每日时间 `HH:MM`（小时 0-23，分钟 0-59）。
pub fn parse_daily_time(text: &str) -> Result<(u32, u32)> {
    let raw = text.trim();
    let mut parts = raw.split(':');
    let hour_part = parts.next().ok_or_else(|| anyhow!("每日执行时间格式应为 HH:MM"))?;
    let minute_part = parts.next().ok_or_else(|| anyhow!("每日执行时间格式应为 HH:MM"))?;
    if parts.next().is_some() {
        return Err(anyhow!("每日执行时间格式应为 HH:MM"));
    }
    let hour: u32 = hour_part
        .parse()
        .map_err(|_| anyhow!("每日执行时间的小时无效"))?;
    let minute: u32 = minute_part
        .parse()
        .map_err(|_| anyhow!("每日执行时间的分钟无效"))?;
    if hour > 23 || minute > 59 {
        return Err(anyhow!("每日执行时间超出范围（00:00–23:59）"));
    }
    Ok((hour, minute))
}

fn resolve_local(naive: chrono::NaiveDateTime) -> Option<DateTime<Local>> {
    Local
        .from_local_datetime(&naive)
        .earliest()
        .or_else(|| Local.from_local_datetime(&(naive + Duration::hours(1))).earliest())
}

/// 从 `from_utc` 起计算下一次执行时间：
/// - interval：`from_utc + interval_minutes`；
/// - daily：按本机本地时区的每日 HH:MM，取严格晚于 `from_utc` 的最近一次。
pub fn compute_next_run(
    schedule_type: &str,
    interval_minutes: i64,
    daily_time: &str,
    from_utc: DateTime<Utc>,
) -> Result<DateTime<Utc>> {
    match schedule_type {
        "daily" => {
            let (hour, minute) = parse_daily_time(daily_time)?;
            let local_from = from_utc.with_timezone(&Local);
            let time = NaiveTime::from_hms_opt(hour, minute, 0)
                .ok_or_else(|| anyhow!("每日执行时间无效"))?;
            let mut naive = local_from.date_naive().and_time(time);
            for _ in 0..4 {
                if let Some(candidate) = resolve_local(naive) {
                    if candidate > local_from {
                        return Ok(candidate.with_timezone(&Utc));
                    }
                }
                naive += Duration::days(1);
            }
            Err(anyhow!("无法计算下一次每日执行时间"))
        }
        _ => Ok(from_utc + Duration::minutes(interval_minutes.max(1))),
    }
}

/// 处理某个项目里已到期的定时任务：推进 next_run_at，并向目标成员投递一条 `scheduled` 触发。
/// 只处理 active 项目、未暂停/停止的成员；暂停中的项目或成员保留到期状态，恢复后补触发一次。
pub async fn trigger_due_schedules(state: &AppState, project_id: &str) -> Result<usize> {
    let tick_ts = now();
    let due: Vec<Schedule> = sqlx::query_as::<_, Schedule>(
        "SELECT s.* FROM schedules s
         JOIN projects p ON p.id = s.project_id
         JOIN project_members m ON m.id = s.member_id
         WHERE s.project_id = ? AND s.enabled = 1 AND s.next_run_at <= ?
           AND p.status = 'active' AND p.delivery_submitted = 0 AND p.accepted_at IS NULL
           AND m.status NOT IN ('paused', 'stopped')
         ORDER BY s.next_run_at ASC",
    )
    .bind(project_id)
    .bind(&tick_ts)
    .fetch_all(state.db())
    .await?;

    let mut triggered = 0usize;
    for s in due {
        let scheduled_for = s.next_run_at.clone();
        let now_utc = Utc::now();
        let now_ts = format_ts(now_utc);
        let next_ts = if s.schedule_type == "once" {
            // 一次性提醒触发后自动停用，不重复触发。
            sqlx::query(
                "UPDATE schedules SET enabled = 0, last_run_at = ?, updated_at = ? WHERE id = ?",
            )
            .bind(&now_ts)
            .bind(&now_ts)
            .bind(&s.id)
            .execute(state.db())
            .await?;
            scheduled_for.clone()
        } else {
            let next =
                compute_next_run(&s.schedule_type, s.interval_minutes, &s.daily_time, now_utc)
                    .unwrap_or_else(|_| now_utc + Duration::minutes(60));
            let next_ts = format_ts(next);
            sqlx::query(
                "UPDATE schedules SET next_run_at = ?, last_run_at = ?, updated_at = ? WHERE id = ?",
            )
            .bind(&next_ts)
            .bind(&now_ts)
            .bind(&now_ts)
            .bind(&s.id)
            .execute(state.db())
            .await?;
            next_ts
        };

        let payload = json!({
            "schedule_id": s.id,
            "schedule_name": s.name,
            "prompt": s.prompt,
            "scheduled_for": scheduled_for,
            "manual": false,
        });
        // 以 schedule_id 作为 source_message_id：同一任务已有待处理/执行中的触发时自动去重，不重复堆积。
        let enqueued = collab::enqueue_inbox(
            state,
            project_id,
            &s.member_id,
            "scheduled",
            Some(&s.id),
            None,
            payload,
            0,
        )
        .await?;
        if enqueued {
            triggered += 1;
            collab::emit_event(
                state,
                Some(project_id),
                Some(&s.member_id),
                "schedule.triggered",
                &format!("定时任务「{}」已触发", s.name),
                json!({
                    "schedule_id": s.id,
                    "schedule_name": s.name,
                    "scheduled_for": scheduled_for,
                    "next_run_at": next_ts,
                    "manual": false,
                }),
            )
            .await;
        }
    }
    Ok(triggered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppState;
    use chrono::NaiveDate;
    use std::path::PathBuf;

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
            "domo_sched_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::init_pool(&dir.join("test.sqlite")).await.unwrap();
        crate::db::migrate(&db).await.unwrap();
        let (tx, _) = tokio::sync::broadcast::channel(16);
        let state = AppState::new(db, dir.clone(), "http://127.0.0.1:0".into(), tx);
        TestEnv { state, dir }
    }

    async fn insert_fixture(state: &AppState, project_status: &str, member_status: &str) -> String {
        let ts = now();
        sqlx::query(
            "INSERT INTO projects (id, name, goal, background, expected_outcome, constraints, workspace_path, output_dir, status, delivery_submitted, team_id, team_name, team_revision, team_snapshot, guardrails, budget_limit_usd, budget_used_usd, created_at, updated_at, last_activity_at) VALUES ('p1', '测试项目', '', '', '', '', 'C:/tmp/domo-test-ws', 'output', ?, 0, 't1', '测试团队', 1, '{}', '', 0, 0, ?, ?, ?)",
        )
        .bind(project_status)
        .bind(&ts)
        .bind(&ts)
        .bind(&ts)
        .execute(state.db())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO project_members (id, project_id, team_role_id, role_key, kind, name, title, description, responsibilities, working_style, agent_profile_id, model, skills, mcp, knowledge, status, current_work, session_id, token, sort_order, last_active_at, created_at, current_depth) VALUES ('m1', 'p1', NULL, 'ops', 'role', '运维', '运维', '', '', '', NULL, '', '[]', '[]', '', ?, '', NULL, 'tok1', 1, NULL, ?, 0)",
        )
        .bind(member_status)
        .bind(&ts)
        .execute(state.db())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO schedules (id, project_id, member_id, name, prompt, schedule_type, interval_minutes, daily_time, enabled, next_run_at, last_run_at, created_at, updated_at) VALUES ('s1', 'p1', 'm1', 'GitHub 巡检', '检查新 issue/PR', 'interval', 60, '09:00', 1, '2000-01-01T00:00:00.000Z', NULL, ?, ?)",
        )
        .bind(&ts)
        .bind(&ts)
        .execute(state.db())
        .await
        .unwrap();
        "s1".to_string()
    }

    #[tokio::test]
    async fn due_schedule_enqueues_scheduled_trigger_and_advances_next_run() {
        let env = test_env().await;
        insert_fixture(&env.state, "active", "idle").await;
        let count = trigger_due_schedules(&env.state, "p1").await.unwrap();
        assert_eq!(count, 1);
        let (trigger_type, status, payload): (String, String, String) = sqlx::query_as(
            "SELECT trigger_type, status, payload FROM inbox WHERE project_id = 'p1'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert_eq!(trigger_type, "scheduled");
        assert_eq!(status, "pending");
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(payload["schedule_id"], "s1");
        assert_eq!(payload["prompt"], "检查新 issue/PR");
        let (next_run_at, last_run_at): (String, Option<String>) = sqlx::query_as(
            "SELECT next_run_at, last_run_at FROM schedules WHERE id = 's1'",
        )
        .fetch_one(env.state.db())
        .await
        .unwrap();
        assert!(next_run_at > now());
        assert!(last_run_at.is_some());
        // 再次触发：上一轮 inbox 仍待处理，按 source_message_id 去重，不重复堆积。
        let count = trigger_due_schedules(&env.state, "p1").await.unwrap();
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn paused_project_or_member_does_not_trigger_until_resumed() {
        let env = test_env().await;
        insert_fixture(&env.state, "paused", "idle").await;
        assert_eq!(trigger_due_schedules(&env.state, "p1").await.unwrap(), 0);
        sqlx::query("UPDATE projects SET status = 'active' WHERE id = 'p1'")
            .execute(env.state.db())
            .await
            .unwrap();
        sqlx::query("UPDATE project_members SET status = 'paused' WHERE id = 'm1'")
            .execute(env.state.db())
            .await
            .unwrap();
        assert_eq!(trigger_due_schedules(&env.state, "p1").await.unwrap(), 0);
        sqlx::query("UPDATE project_members SET status = 'idle' WHERE id = 'm1'")
            .execute(env.state.db())
            .await
            .unwrap();
        assert_eq!(trigger_due_schedules(&env.state, "p1").await.unwrap(), 1);
    }

    #[tokio::test]
    async fn disabled_or_future_schedule_does_not_trigger() {
        let env = test_env().await;
        insert_fixture(&env.state, "active", "idle").await;
        sqlx::query("UPDATE schedules SET enabled = 0 WHERE id = 's1'")
            .execute(env.state.db())
            .await
            .unwrap();
        assert_eq!(trigger_due_schedules(&env.state, "p1").await.unwrap(), 0);
        sqlx::query("UPDATE schedules SET enabled = 1, next_run_at = '2999-01-01T00:00:00.000Z' WHERE id = 's1'")
            .execute(env.state.db())
            .await
            .unwrap();
        assert_eq!(trigger_due_schedules(&env.state, "p1").await.unwrap(), 0);
    }

    #[tokio::test]
    async fn delivered_project_does_not_trigger_due_schedule() {
        let env = test_env().await;
        insert_fixture(&env.state, "active", "idle").await;
        sqlx::query("UPDATE projects SET delivery_submitted = 1 WHERE id = 'p1'")
            .execute(env.state.db())
            .await
            .unwrap();
        assert_eq!(trigger_due_schedules(&env.state, "p1").await.unwrap(), 0);
    }

    #[tokio::test]
    async fn delivery_freeze_pauses_schedules_and_restore_skips_expired_once() {
        let env = test_env().await;
        insert_fixture(&env.state, "active", "idle").await;
        // 停用原周期任务，改为「已启用的一次性未来提醒」和「已启用的一次性过期提醒」各一条。
        sqlx::query("UPDATE schedules SET schedule_type = 'once', next_run_at = '2999-01-01T00:00:00.000Z' WHERE id = 's1'")
            .execute(env.state.db())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO schedules (id, project_id, member_id, name, prompt, schedule_type, interval_minutes, daily_time, enabled, next_run_at, last_run_at, created_at, updated_at) VALUES ('s2', 'p1', 'm1', '过期提醒', '检查', 'once', 60, '09:00', 1, '2000-01-01T00:00:00.000Z', NULL, ?, ?)",
        )
        .bind(now())
        .bind(now())
        .execute(env.state.db())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO inbox (id, project_id, member_id, trigger_type, source_message_id, conversation_id, payload, status, depth, created_at) VALUES ('i1', 'p1', 'm1', 'scheduled', 's1', NULL, '{}', 'pending', 0, ?)",
        )
        .bind(now())
        .execute(env.state.db())
        .await
        .unwrap();
        collab::freeze_project_for_delivery(&env.state, "p1").await.unwrap();
        let enabled: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM schedules WHERE project_id = 'p1' AND enabled = 1")
            .fetch_one(env.state.db())
            .await
            .unwrap();
        assert_eq!(enabled, 0);
        let pending: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM inbox WHERE project_id = 'p1' AND status = 'pending'")
            .fetch_one(env.state.db())
            .await
            .unwrap();
        assert_eq!(pending, 0);

        collab::restore_delivery_paused_schedules(&env.state, "p1")
            .await
            .unwrap();
        let s1_enabled: i64 = sqlx::query_scalar("SELECT enabled FROM schedules WHERE id = 's1'")
            .fetch_one(env.state.db())
            .await
            .unwrap();
        let s2_enabled: i64 = sqlx::query_scalar("SELECT enabled FROM schedules WHERE id = 's2'")
            .fetch_one(env.state.db())
            .await
            .unwrap();
        assert_eq!(s1_enabled, 1);
        assert_eq!(s2_enabled, 0);
    }

    #[tokio::test]
    async fn once_schedule_triggers_once_and_disables_itself() {
        let env = test_env().await;
        insert_fixture(&env.state, "active", "idle").await;
        sqlx::query(
            "UPDATE schedules SET schedule_type = 'once', interval_minutes = 60, next_run_at = '2000-01-01T00:00:00.000Z' WHERE id = 's1'",
        )
        .execute(env.state.db())
        .await
        .unwrap();
        assert_eq!(trigger_due_schedules(&env.state, "p1").await.unwrap(), 1);
        let enabled: i64 = sqlx::query_scalar("SELECT enabled FROM schedules WHERE id = 's1'")
            .fetch_one(env.state.db())
            .await
            .unwrap();
        assert_eq!(enabled, 0);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM inbox WHERE project_id = 'p1'")
            .fetch_one(env.state.db())
            .await
            .unwrap();
        assert_eq!(count, 1);
        // 已停用，不会再次触发
        assert_eq!(trigger_due_schedules(&env.state, "p1").await.unwrap(), 0);
    }

    #[test]
    fn interval_adds_minutes() {
        let from = Utc.with_ymd_and_hms(2026, 6, 15, 8, 0, 0).unwrap();
        let next = compute_next_run("interval", 90, "", from).unwrap();
        assert_eq!(next, Utc.with_ymd_and_hms(2026, 6, 15, 9, 30, 0).unwrap());
    }

    #[test]
    fn interval_minimum_one_minute() {
        let from = Utc.with_ymd_and_hms(2026, 6, 15, 8, 0, 0).unwrap();
        let next = compute_next_run("interval", 0, "", from).unwrap();
        assert_eq!(next, Utc.with_ymd_and_hms(2026, 6, 15, 8, 1, 0).unwrap());
    }

    #[test]
    fn daily_rolls_to_next_local_day_when_time_passed() {
        let naive = NaiveDate::from_ymd_opt(2026, 6, 15)
            .unwrap()
            .and_hms_opt(10, 30, 0)
            .unwrap();
        let from = Local.from_local_datetime(&naive).earliest().unwrap().with_timezone(&Utc);
        let next = compute_next_run("daily", 60, "09:00", from).unwrap();
        let local = next.with_timezone(&Local);
        assert_eq!(local.date_naive(), NaiveDate::from_ymd_opt(2026, 6, 16).unwrap());
        assert_eq!(local.time(), NaiveTime::from_hms_opt(9, 0, 0).unwrap());
    }

    #[test]
    fn daily_uses_same_day_when_time_still_ahead() {
        let naive = NaiveDate::from_ymd_opt(2026, 6, 15)
            .unwrap()
            .and_hms_opt(10, 30, 0)
            .unwrap();
        let from = Local.from_local_datetime(&naive).earliest().unwrap().with_timezone(&Utc);
        let next = compute_next_run("daily", 60, "11:15", from).unwrap();
        let local = next.with_timezone(&Local);
        assert_eq!(local.date_naive(), NaiveDate::from_ymd_opt(2026, 6, 15).unwrap());
        assert_eq!(local.time(), NaiveTime::from_hms_opt(11, 15, 0).unwrap());
    }

    #[test]
    fn rejects_invalid_daily_time() {
        assert!(parse_daily_time("24:00").is_err());
        assert!(parse_daily_time("9").is_err());
        assert!(parse_daily_time("12:60").is_err());
        assert_eq!(parse_daily_time("09:05").unwrap(), (9, 5));
    }
}
