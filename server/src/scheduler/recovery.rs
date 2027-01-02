use std::collections::{HashMap, HashSet};

use serde_json::json;

use crate::collab;
use crate::models::{now, MemberTurn};
use crate::state::AppState;

type ProcessingInboxRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    bool,
    Option<String>,
);

pub async fn recover_orphaned_turns(state: &AppState) -> anyhow::Result<()> {
    let running: HashSet<String> = state.inner.running_members.lock().keys().cloned().collect();
    let working: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT id, project_id, name FROM project_members WHERE status = 'working'",
    )
    .fetch_all(state.db())
    .await?;
    let stale_members: Vec<(String, String, String)> = working
        .into_iter()
        .filter(|(id, _, _)| !running.contains(id))
        .collect();

    let processing: Vec<ProcessingInboxRow> = sqlx::query_as(
        "SELECT i.id, i.member_id, i.project_id, p.status, COALESCE(m.status, ''), \
                i.trigger_type, p.delivery_submitted, p.accepted_at \
         FROM inbox i JOIN projects p ON p.id = i.project_id \
         LEFT JOIN project_members m ON m.id = i.member_id \
         WHERE i.status = 'processing'",
    )
    .fetch_all(state.db())
    .await?;
    let orphan_inbox: Vec<ProcessingInboxRow> = processing
        .into_iter()
        .filter(|(_, mid, _, _, _, _, _, _)| !running.contains(mid))
        .collect();

    // 对账成员执行轨迹：进程重启或异常退出后仍在 running 的轮次标记为 interrupted，保留已记录的过程。
    let running_turns: Vec<(String, String)> =
        sqlx::query_as("SELECT id, member_id FROM member_turns WHERE status = 'running'")
            .fetch_all(state.db())
            .await?;
    let ts = now();
    for (turn_id, member_id) in running_turns {
        if running.contains(&member_id) {
            continue;
        }
        let updated = sqlx::query(
            "UPDATE member_turns SET status = 'interrupted', ended_at = ?, updated_at = ?, \
             error = CASE WHEN error = '' THEN '服务重启或轮次异常退出，执行轨迹已中断' ELSE error END \
             WHERE id = ? AND status = 'running'",
        )
        .bind(&ts)
        .bind(&ts)
        .bind(&turn_id)
        .execute(state.db())
        .await?;
        if updated.rows_affected() > 0 {
            if let Ok(Some(turn)) =
                sqlx::query_as::<_, MemberTurn>("SELECT * FROM member_turns WHERE id = ?")
                    .bind(&turn_id)
                    .fetch_optional(state.db())
                    .await
            {
                state.broadcast(
                    Some(&turn.project_id),
                    "trace",
                    json!({
                        "member_id": turn.member_id,
                        "turn_id": turn.id,
                        "turn": turn,
                    }),
                );
            }
        }
    }

    if stale_members.is_empty() && orphan_inbox.is_empty() {
        return Ok(());
    }

    let mut recovered_by_member: HashMap<String, usize> = HashMap::new();
    for (
        inbox_id,
        member_id,
        _project_id,
        project_status,
        member_status,
        trigger_type,
        delivery_submitted,
        accepted_at,
    ) in orphan_inbox
    {
        let frozen = delivery_submitted || accepted_at.is_some();
        let next_status = if project_status == "archived"
            || member_status == "stopped"
            || (frozen && trigger_type != "user_message")
        {
            "cancelled"
        } else {
            "pending"
        };
        let result = sqlx::query("UPDATE inbox SET status = ? WHERE id = ? AND status = 'processing'")
            .bind(next_status)
            .bind(&inbox_id)
            .execute(state.db())
            .await?;
        if result.rows_affected() > 0 {
            *recovered_by_member.entry(member_id).or_insert(0) += 1;
        }
    }

    for (member_id, project_id, name) in stale_members {
        let result = sqlx::query(
            "UPDATE project_members SET status = 'idle', current_work = '', current_depth = 0 \
             WHERE id = ? AND status = 'working'",
        )
        .bind(&member_id)
        .execute(state.db())
        .await?;
        if result.rows_affected() == 0 {
            continue;
        }
        let requeued = recovered_by_member.get(&member_id).copied().unwrap_or(0);
        let summary = if requeued > 0 {
            format!(
                "{} 的上一轮执行被中断，已恢复为待命并重新排队 {} 项触发",
                name, requeued
            )
        } else {
            format!("{} 的上一轮执行被中断，已恢复为待命", name)
        };
        collab::emit_event(
            state,
            Some(&project_id),
            Some(&member_id),
            "member.turn_recovered",
            &summary,
            json!({ "member_id": member_id, "recovered_inbox": requeued }),
        )
        .await;
        state.broadcast(
            Some(&project_id),
            "member",
            json!({ "member_id": member_id, "status": "idle" }),
        );
        state.broadcast(Some(&project_id), "project", json!({ "project_id": project_id }));
    }
    state.notify_scheduler();
    Ok(())
}

