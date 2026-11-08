//! Audit events are persisted and broadcast to connected browsers.

use tokio::sync::broadcast;

use crate::domain::now;
use crate::models::EventRow;

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<EventRow>,
}

impl EventBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(512);
        Self { tx }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EventRow> {
        self.tx.subscribe()
    }

    pub fn publish(&self, event: &EventRow) {
        let _ = self.tx.send(event.clone());
    }
}

pub async fn emit(
    pool: &sqlx::SqlitePool,
    bus: &EventBus,
    project_id: Option<&str>,
    task_id: Option<&str>,
    kind: &str,
    message: impl Into<String>,
) {
    emit_job(pool, bus, project_id, task_id, None, kind, message).await;
}

#[allow(clippy::too_many_arguments)]
pub async fn emit_job(
    pool: &sqlx::SqlitePool,
    bus: &EventBus,
    project_id: Option<&str>,
    task_id: Option<&str>,
    job_id: Option<&str>,
    kind: &str,
    message: impl Into<String>,
) {
    emit_job_payload(
        pool,
        bus,
        project_id,
        task_id,
        job_id,
        kind,
        message,
        None,
    )
    .await;
}

/// 带附加字段的审计事件。人工指定这类操作除了事件正文，还需要把操作者选择、
/// 风险确认与目标 Agent 持久化在 payload 中供事后审计。
#[allow(clippy::too_many_arguments)]
pub async fn emit_job_payload(
    pool: &sqlx::SqlitePool,
    bus: &EventBus,
    project_id: Option<&str>,
    task_id: Option<&str>,
    job_id: Option<&str>,
    kind: &str,
    message: impl Into<String>,
    extra: Option<serde_json::Value>,
) {
    let created_at = now();
    let message = message.into();
    let mut payload = serde_json::json!({"version": 1, "kind": kind, "project_id": project_id,
        "task_id": task_id, "job_id": job_id, "message": message});
    if let (Some(serde_json::Value::Object(extra)), Some(map)) = (extra, payload.as_object_mut()) {
        for (key, value) in extra {
            map.insert(key, value);
        }
    }
    let payload = payload.to_string();
    let result = sqlx::query(
        "INSERT INTO events (project_id, task_id, job_id, kind, message, payload, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(project_id)
    .bind(task_id)
    .bind(job_id)
    .bind(kind)
    .bind(&message)
    .bind(&payload)
    .bind(&created_at)
    .execute(pool)
    .await;
    if let Ok(result) = result {
        let event = EventRow {
            id: result.last_insert_rowid(),
            project_id: project_id.map(|v| v.to_string()),
            task_id: task_id.map(|v| v.to_string()),
            job_id: job_id.map(|v| v.to_string()),
            kind: kind.to_string(),
            message,
            payload,
            created_at,
        };
        bus.publish(&event);
    } else if let Err(error) = result {
        tracing::error!(kind, error = %error, "审计事件写入失败");
    }
}
