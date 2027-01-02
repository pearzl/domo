use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::SqlitePool;
use tokio::sync::{broadcast, Notify};
use tokio_util::sync::CancellationToken;

/// SSE 事件回放缓冲上限：客户端断线重连时按 Last-Event-ID 补发最近的事件。
pub const EVENT_LOG_CAPACITY: usize = 1024;

/// 成员因 Agent 额度用尽进入的等待状态（仅内存；服务重启后按新提示重新判断）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaWait {
    pub project_id: String,
    pub member_id: String,
    pub member_name: String,
    /// Agent 返回的额度提示摘要（仅用于提示/排查）。
    pub message: String,
    /// 自动续跑时间（UTC ISO8601，已包含重置缓冲）；为空表示重置时间未知，需手动立即重试。
    pub reset_at: Option<String>,
    pub since: String,
}

/// 一次性续跑标记：额度恢复放行后，下一次轮次会携带续跑说明并消费掉。
#[derive(Debug, Clone)]
pub struct QuotaResumeHint;

/// 轮次异常后的自动恢复等待状态（仅内存；重试次数持久化在 settings 中）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryWait {
    pub project_id: String,
    pub member_id: String,
    pub member_name: String,
    pub anomaly_kind: String,
    /// Agent 返回的异常提示摘要（仅用于提示/排查）。
    pub message: String,
    /// rotate_session / upstream_wait / circuit_open
    pub action: String,
    pub attempts: i64,
    pub max_attempts: i64,
    pub session_rotated: bool,
    pub upstream: bool,
    /// 下一次自动重试时间（UTC ISO8601）；熔断时使用较长的冷却时间做半开探测。
    pub resume_at: Option<String>,
    pub since: String,
}

/// 一次性异常恢复续跑标记：等待结束后下一轮携带续跑说明。
#[derive(Debug, Clone)]
pub struct RecoveryResumeHint {
    pub anomaly_kind: String,
    /// 此前已经连续失败的异常轮次数。
    pub attempts: i64,
    pub session_rotated: bool,
}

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
    /// 额度等待状态：按成员保存，不在数据库持久化。
    pub quota_waits: Mutex<HashMap<String, QuotaWait>>,
    /// 额度恢复后待注入的续跑说明：按成员保存，仅在下一轮消费一次。
    pub quota_resume_hints: Mutex<HashMap<String, QuotaResumeHint>>,
    /// 轮次异常后的自动恢复等待状态：按成员保存，不在数据库持久化。
    pub recovery_waits: Mutex<HashMap<String, RecoveryWait>>,
    /// 异常恢复后待注入的续跑说明：按成员保存，仅在下一轮消费一次。
    pub recovery_resume_hints: Mutex<HashMap<String, RecoveryResumeHint>>,
    /// 同一 Agent Profile 最近发生的异常记录（用于判断是否上游整体故障）。
    pub profile_anomalies: Mutex<HashMap<String, VecDeque<(Instant, String)>>>,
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
                quota_waits: Mutex::new(HashMap::new()),
                quota_resume_hints: Mutex::new(HashMap::new()),
                recovery_waits: Mutex::new(HashMap::new()),
                recovery_resume_hints: Mutex::new(HashMap::new()),
                profile_anomalies: Mutex::new(HashMap::new()),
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

    pub fn set_quota_wait(&self, wait: QuotaWait) {
        self.inner
            .quota_waits
            .lock()
            .insert(wait.member_id.clone(), wait);
    }

    pub fn clear_quota_wait(&self, member_id: &str) -> Option<QuotaWait> {
        self.inner.quota_waits.lock().remove(member_id)
    }

    pub fn quota_wait(&self, member_id: &str) -> Option<QuotaWait> {
        self.inner.quota_waits.lock().get(member_id).cloned()
    }

    pub fn all_quota_waits(&self) -> Vec<QuotaWait> {
        self.inner.quota_waits.lock().values().cloned().collect()
    }

    pub fn clear_project_quota_waits(&self, project_id: &str) {
        let mut waits = self.inner.quota_waits.lock();
        let member_ids: Vec<String> = waits
            .iter()
            .filter(|(_, wait)| wait.project_id == project_id)
            .map(|(member_id, _)| member_id.clone())
            .collect();
        for member_id in &member_ids {
            waits.remove(member_id);
        }
        drop(waits);
        let mut hints = self.inner.quota_resume_hints.lock();
        for member_id in member_ids {
            hints.remove(&member_id);
        }
    }

    pub fn set_quota_resume_hint(&self, member_id: &str, hint: QuotaResumeHint) {
        self.inner
            .quota_resume_hints
            .lock()
            .insert(member_id.to_string(), hint);
    }

    pub fn take_quota_resume_hint(&self, member_id: &str) -> Option<QuotaResumeHint> {
        self.inner.quota_resume_hints.lock().remove(member_id)
    }

    pub fn clear_quota_resume_hint(&self, member_id: &str) {
        self.inner.quota_resume_hints.lock().remove(member_id);
    }

    pub fn set_recovery_wait(&self, wait: RecoveryWait) {
        self.inner
            .recovery_waits
            .lock()
            .insert(wait.member_id.clone(), wait);
    }

    pub fn clear_recovery_wait(&self, member_id: &str) -> Option<RecoveryWait> {
        self.inner.recovery_waits.lock().remove(member_id)
    }

    pub fn recovery_wait(&self, member_id: &str) -> Option<RecoveryWait> {
        self.inner.recovery_waits.lock().get(member_id).cloned()
    }

    pub fn all_recovery_waits(&self) -> Vec<RecoveryWait> {
        self.inner.recovery_waits.lock().values().cloned().collect()
    }

    pub fn clear_project_recovery_waits(&self, project_id: &str) {
        let mut waits = self.inner.recovery_waits.lock();
        let member_ids: Vec<String> = waits
            .iter()
            .filter(|(_, wait)| wait.project_id == project_id)
            .map(|(member_id, _)| member_id.clone())
            .collect();
        for member_id in &member_ids {
            waits.remove(member_id);
        }
        drop(waits);
        let mut hints = self.inner.recovery_resume_hints.lock();
        for member_id in member_ids {
            hints.remove(&member_id);
        }
    }

    pub fn set_recovery_resume_hint(&self, member_id: &str, hint: RecoveryResumeHint) {
        self.inner
            .recovery_resume_hints
            .lock()
            .insert(member_id.to_string(), hint);
    }

    pub fn take_recovery_resume_hint(&self, member_id: &str) -> Option<RecoveryResumeHint> {
        self.inner.recovery_resume_hints.lock().remove(member_id)
    }

    pub fn clear_recovery_resume_hint(&self, member_id: &str) {
        self.inner.recovery_resume_hints.lock().remove(member_id);
    }

    /// 记录某 Agent Profile 的一次异常，返回窗口内出现异常的不同成员数。
    pub fn record_profile_anomaly(
        &self,
        profile_id: &str,
        member_id: &str,
        window_secs: u64,
    ) -> usize {
        let profile_id = profile_id.trim();
        if profile_id.is_empty() {
            return 0;
        }
        let now = Instant::now();
        let window = std::time::Duration::from_secs(window_secs.max(1));
        let mut map = self.inner.profile_anomalies.lock();
        let entries = map.entry(profile_id.to_string()).or_default();
        while let Some((at, _)) = entries.front() {
            if now.duration_since(*at) > window {
                entries.pop_front();
            } else {
                break;
            }
        }
        entries.push_back((now, member_id.to_string()));
        let distinct: HashSet<&str> = entries.iter().map(|(_, id)| id.as_str()).collect();
        distinct.len()
    }
}
