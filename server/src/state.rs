use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::Value;
use sqlx::SqlitePool;
use tokio::sync::{broadcast, Notify};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct AppState {
    pub inner: Arc<Inner>,
}

pub struct Inner {
    pub db: SqlitePool,
    pub data_dir: PathBuf,
    pub base_url: String,
    pub local_token: String,
    pub events_tx: broadcast::Sender<String>,
    pub wake: Notify,
    pub cancels: Mutex<HashMap<String, CancellationToken>>,
    pub running_members: Mutex<HashMap<String, String>>,
    pub running_projects: Mutex<HashMap<String, usize>>,
}

impl AppState {
    pub fn new(
        db: SqlitePool,
        data_dir: PathBuf,
        base_url: String,
        events_tx: broadcast::Sender<String>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                db,
                data_dir,
                base_url,
                local_token: uuid::Uuid::new_v4().simple().to_string(),
                events_tx,
                wake: Notify::new(),
                cancels: Mutex::new(HashMap::new()),
                running_members: Mutex::new(HashMap::new()),
                running_projects: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn db(&self) -> &SqlitePool {
        &self.inner.db
    }

    pub fn broadcast(&self, project_id: Option<&str>, kind: &str, payload: Value) {
        let body = serde_json::json!({
            "kind": kind,
            "project_id": project_id,
            "data": payload,
            "at": crate::models::now(),
        });
        let _ = self.inner.events_tx.send(body.to_string());
    }

    pub fn notify_scheduler(&self) {
        self.inner.wake.notify_waiters();
    }
}
