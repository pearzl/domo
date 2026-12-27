use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;
use serde_json::Value;
use sqlx::SqlitePool;
use tokio::sync::{broadcast, Notify};
use tokio_util::sync::CancellationToken;

/// SSE 事件回放缓冲上限：客户端断线重连时按 Last-Event-ID 补发最近的事件。
pub const EVENT_LOG_CAPACITY: usize = 1024;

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
    /// 项目最近一次真实进展时间（内存计时，服务重启后随轮次恢复重新开始）。
    pub project_progress: Mutex<HashMap<String, Instant>>,
    pub event_seq: AtomicU64,
    pub event_log: Mutex<VecDeque<(u64, String)>>,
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
                project_progress: Mutex::new(HashMap::new()),
                event_seq: AtomicU64::new(0),
                event_log: Mutex::new(VecDeque::with_capacity(EVENT_LOG_CAPACITY)),
            }),
        }
    }

    pub fn db(&self) -> &SqlitePool {
        &self.inner.db
    }

    pub fn broadcast(&self, project_id: Option<&str>, kind: &str, payload: Value) {
        let seq = self.inner.event_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let body = serde_json::json!({
            "seq": seq,
            "kind": kind,
            "project_id": project_id,
            "data": payload,
            "at": crate::models::now(),
        });
        let text = body.to_string();
        {
            let mut log = self.inner.event_log.lock();
            log.push_back((seq, text.clone()));
            while log.len() > EVENT_LOG_CAPACITY {
                log.pop_front();
            }
        }
        let _ = self.inner.events_tx.send(text);
    }

    /// 当前已分配的最大事件序号（用于断线重连判定）。
    pub fn current_event_seq(&self) -> u64 {
        self.inner.event_seq.load(Ordering::SeqCst)
    }

    /// 返回 seq 大于 `after` 的回放事件；`gap` 为 true 表示缓冲区已不足以补齐（需要客户端全量刷新）。
    pub fn replay_events_after(&self, after: u64) -> (Vec<(u64, String)>, bool) {
        let log = self.inner.event_log.lock();
        let current = self.current_event_seq();
        if after > current {
            return (Vec::new(), true);
        }
        let oldest = log.front().map(|(seq, _)| *seq);
        let gap = oldest
            .map(|oldest| after + 1 < oldest)
            .unwrap_or(after < current);
        let events: Vec<(u64, String)> = log
            .iter()
            .filter(|(seq, _)| *seq > after)
            .cloned()
            .collect();
        (events, gap)
    }

    pub fn notify_scheduler(&self) {
        self.inner.wake.notify_waiters();
    }

    /// 记录项目产生了新进展（事件、消息、产物、工作项、计划、记忆或 Agent 输出等）。
    pub fn touch_project_progress(&self, project_id: &str) {
        if project_id.trim().is_empty() {
            return;
        }
        self.inner
            .project_progress
            .lock()
            .insert(project_id.to_string(), Instant::now());
    }

    /// 读取项目最近进展时间；不存在时以当前时间初始化，避免把服务启动前的历史误判为无进展。
    pub fn project_progress_since(&self, project_id: &str) -> Instant {
        let now = Instant::now();
        *self
            .inner
            .project_progress
            .lock()
            .entry(project_id.to_string())
            .or_insert(now)
    }

    /// 将某项目的进展计时重置为当前时间（例如触发无进展检查后重新等待下一周期）。
    pub fn reset_project_progress_clock(&self, project_id: &str) {
        self.touch_project_progress(project_id);
    }
}
