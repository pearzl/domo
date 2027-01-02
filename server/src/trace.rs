//! 成员执行轨迹：把 Agent 在单轮中产生的思考、输出与工具调用持久化，并通过 SSE `trace` 事件增量推送。
//!
//! 设计要点：
//! - SQLite 是事实源：`member_turns` + `member_turn_events`；
//! - 回调线程只把归一化后的操作写入内存合并缓冲，由单写任务每 200ms 刷库并在提交后广播；
//! - 文本增量合并（保留首尾并标明截断），工具调用按 `toolCallId` 原地更新，工具开始/结束不丢；
//! - 历史只从启用本版本后开始记录，不回填底层 Agent 的私有会话历史。

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::v1::schema::{ContentBlock, SessionUpdate};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use tokio::sync::{mpsc, oneshot};

use crate::agents::TurnOutcome;
use crate::models::{new_id, now, MemberTurn, MemberTurnEvent};
use crate::state::AppState;

const FLUSH_INTERVAL_MS: u64 = 200;
const TEXT_HEAD_CHARS: usize = 6000;
const TEXT_TAIL_CHARS: usize = 2000;
const SUMMARY_CHARS: usize = 180;
const PAYLOAD_STRING_CHARS: usize = 2000;
const PAYLOAD_ARRAY_ITEMS: usize = 50;
const PAYLOAD_OBJECT_KEYS: usize = 80;
const PAYLOAD_DEPTH_LIMIT: usize = 8;

pub const TURN_STATUS_RUNNING: &str = "running";
pub const TURN_STATUS_COMPLETED: &str = "completed";
pub const TURN_STATUS_FAILED: &str = "failed";
pub const TURN_STATUS_CANCELLED: &str = "cancelled";
pub const TURN_STATUS_QUOTA: &str = "quota";
pub const TURN_STATUS_INTERRUPTED: &str = "interrupted";

const KIND_THOUGHT: &str = "thought";
const KIND_MESSAGE: &str = "message";
const KIND_TOOL: &str = "tool_call";

#[derive(Clone)]
pub struct TraceRecorder {
    inner: Arc<RecorderInner>,
}

struct RecorderInner {
    state: AppState,
    turn_id: String,
    buffer: Arc<Mutex<TraceBuffer>>,
    finish_tx: mpsc::UnboundedSender<FinishCmd>,
}

struct FinishCmd {
    status: String,
    error: Option<String>,
    ack: oneshot::Sender<()>,
}

#[derive(Default)]
struct TraceBuffer {
    ops: VecDeque<TraceOp>,
    next_stream: u64,
    open_text: Option<(&'static str, u64)>,
    seen_thought: bool,
    seen_message: bool,
    seen_tool: bool,
}

enum TraceOp {
    Text {
        stream_id: u64,
        kind: &'static str,
        chunk: String,
    },
    Tool {
        item_id: String,
        payload: Value,
        title: Option<String>,
    },
}

#[derive(Default)]
struct CappedText {
    head: String,
    head_len: usize,
    tail: String,
    tail_len: usize,
    total: usize,
}

impl CappedText {
    fn push_str(&mut self, chunk: &str) {
        for ch in chunk.chars() {
            self.total += 1;
            if self.head_len < TEXT_HEAD_CHARS {
                self.head.push(ch);
                self.head_len += 1;
            } else {
                self.tail.push(ch);
                self.tail_len += 1;
                if self.tail_len > TEXT_TAIL_CHARS + 256 {
                    let drop_chars = self.tail_len.saturating_sub(TEXT_TAIL_CHARS);
                    let cut: usize = self.tail.chars().take(drop_chars).map(|c| c.len_utf8()).sum();
                    if cut > 0 && cut <= self.tail.len() {
                        self.tail.drain(..cut);
                        self.tail_len = self.tail.chars().count();
                    }
                }
            }
        }
    }

    fn render(&self) -> String {
        if self.total <= TEXT_HEAD_CHARS + TEXT_TAIL_CHARS {
            return format!("{}{}", self.head, self.tail);
        }
        let mut tail = self.tail.as_str();
        let drop_chars = self.tail_len.saturating_sub(TEXT_TAIL_CHARS);
        if drop_chars > 0 {
            let cut: usize = tail.chars().take(drop_chars).map(|c| c.len_utf8()).sum();
            tail = &tail[cut.min(tail.len())..];
        }
        format!("{}\n…\n{}", self.head, tail)
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max).collect();
        out.push('…');
        out
    }
}

fn collapse_summary(text: &str, max: usize) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(collapsed.trim(), max)
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "authorization",
        "cookie",
        "credential",
        "private_key",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn sanitize_json(value: &Value, depth: usize) -> Value {
    if depth >= PAYLOAD_DEPTH_LIMIT {
        return json!("…");
    }
    match value {
        Value::String(text) => Value::String(truncate_chars(text, PAYLOAD_STRING_CHARS)),
        Value::Array(items) => {
            let mut out: Vec<Value> = items
                .iter()
                .take(PAYLOAD_ARRAY_ITEMS)
                .map(|item| sanitize_json(item, depth + 1))
                .collect();
            if items.len() > PAYLOAD_ARRAY_ITEMS {
                out.push(json!("…"));
            }
            Value::Array(out)
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (idx, (key, val)) in map.iter().enumerate() {
                if idx >= PAYLOAD_OBJECT_KEYS {
                    out.insert("…".to_string(), json!(format!("还有 {} 项", map.len() - idx)));
                    break;
                }
                if is_sensitive_key(key) && !val.is_null() {
                    out.insert(key.clone(), json!("***"));
                } else {
                    out.insert(key.clone(), sanitize_json(val, depth + 1));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn content_text(content: &ContentBlock) -> Option<String> {
    match content {
        ContentBlock::Text(text) => Some(text.text.clone()),
        _ => None,
    }
}

fn pick<'a>(value: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
    value.get(camel).or_else(|| value.get(snake))
}

fn normalize_tool_update(update: &SessionUpdate) -> (Value, Option<String>) {
    let raw = serde_json::to_value(update).unwrap_or_else(|_| json!({}));
    let mut out = Map::new();
    for (camel, snake, key) in [
        ("toolCallId", "tool_call_id", "tool_call_id"),
        ("title", "title", "title"),
        ("name", "name", "name"),
        ("kind", "kind", "kind"),
        ("status", "status", "status"),
        ("content", "content", "content"),
        ("locations", "locations", "locations"),
        ("rawInput", "raw_input", "raw_input"),
        ("rawOutput", "raw_output", "raw_output"),
    ] {
        if let Some(val) = pick(&raw, camel, snake) {
            if val.is_null() {
                continue;
            }
            if key == "title" {
                if let Some(text) = val.as_str() {
                    if text.trim().is_empty() {
                        continue;
                    }
                }
            }
            out.insert(key.to_string(), sanitize_json(val, 0));
        }
    }
    let title = out
        .get("title")
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    (Value::Object(out), title)
}

fn merge_tool_payload(target: &mut Value, incoming: &Value) {
    let (Some(dst), Some(src)) = (target.as_object_mut(), incoming.as_object()) else {
        *target = incoming.clone();
        return;
    };
    for (key, val) in src {
        if val.is_null() {
            continue;
        }
        if key == "title" {
            if let Some(text) = val.as_str() {
                if text.trim().is_empty() {
                    continue;
                }
            }
        }
        dst.insert(key.clone(), val.clone());
    }
}

fn tool_title(payload: &Value) -> String {
    payload
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| truncate_chars(s.trim(), 240))
        .unwrap_or_else(|| "工具调用".to_string())
}

fn event_json(event: &MemberTurnEvent) -> Value {
    serde_json::to_value(event).unwrap_or_else(|_| json!({}))
}

fn broadcast_event(
    state: &AppState,
    project_id: &str,
    member_id: &str,
    turn_id: &str,
    event: &MemberTurnEvent,
) {
    state.broadcast(
        Some(project_id),
        "trace",
        json!({
            "member_id": member_id,
            "turn_id": turn_id,
            "turn_status": TURN_STATUS_RUNNING,
            "event": event_json(event),
        }),
    );
}

async fn broadcast_turn(state: &AppState, turn: &MemberTurn) {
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

pub async fn start_turn(
    state: &AppState,
    project_id: &str,
    member_id: &str,
    summary: &str,
    model: &str,
    agent_profile_id: Option<&str>,
) -> TraceRecorder {
    let turn_id = new_id("turn");
    let started_at = now();
    // 同一成员若残留 running 轮次，先标记为中断，避免历史出现多个“进行中”。
    let previous: Vec<(String,)> = sqlx::query_as(
        "SELECT id FROM member_turns WHERE member_id = ? AND status = 'running'",
    )
    .bind(member_id)
    .fetch_all(state.db())
    .await
    .unwrap_or_default();
    for (prev_id,) in previous {
        if prev_id == turn_id {
            continue;
        }
        let ts = now();
        let updated = sqlx::query(
            "UPDATE member_turns SET status = ?, ended_at = ?, updated_at = ?, \
             error = CASE WHEN error = '' THEN '轮次异常中断' ELSE error END \
             WHERE id = ? AND status = 'running'",
        )
        .bind(TURN_STATUS_INTERRUPTED)
        .bind(&ts)
        .bind(&ts)
        .bind(&prev_id)
        .execute(state.db())
        .await;
        if let Ok(result) = updated {
            if result.rows_affected() > 0 {
                if let Ok(Some(turn)) =
                    sqlx::query_as::<_, MemberTurn>("SELECT * FROM member_turns WHERE id = ?")
                        .bind(&prev_id)
                        .fetch_optional(state.db())
                        .await
                {
                    broadcast_turn(state, &turn).await;
                }
            }
        }
    }

    if let Err(error) = sqlx::query(
        "INSERT INTO member_turns (id, project_id, member_id, status, summary, model, agent_profile_id, started_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&turn_id)
    .bind(project_id)
    .bind(member_id)
    .bind(TURN_STATUS_RUNNING)
    .bind(truncate_chars(summary, 300))
    .bind(model)
    .bind(agent_profile_id)
    .bind(&started_at)
    .bind(&started_at)
    .execute(state.db())
    .await
    {
        tracing::warn!("创建成员轮次轨迹失败: {error:#}");
    }

    if let Ok(Some(turn)) =
        sqlx::query_as::<_, MemberTurn>("SELECT * FROM member_turns WHERE id = ?")
            .bind(&turn_id)
            .fetch_optional(state.db())
            .await
    {
        broadcast_turn(state, &turn).await;
    }

    let buffer = Arc::new(Mutex::new(TraceBuffer::default()));
    let (finish_tx, finish_rx) = mpsc::unbounded_channel();
    let writer_state = state.clone();
    let writer_turn = turn_id.clone();
    let writer_project = project_id.to_string();
    let writer_member = member_id.to_string();
    let writer_buffer = buffer.clone();
    tokio::spawn(async move {
        writer_loop(
            writer_state,
            writer_turn,
            writer_project,
            writer_member,
            writer_buffer,
            finish_rx,
        )
        .await;
    });

    TraceRecorder {
        inner: Arc::new(RecorderInner {
            state: state.clone(),
            turn_id,
            buffer,
            finish_tx,
        }),
    }
}

impl TraceRecorder {
    pub async fn set_meta(&self, model: &str, agent_profile_id: Option<&str>) {
        if let Err(error) = sqlx::query(
            "UPDATE member_turns SET model = ?, agent_profile_id = ?, updated_at = ? WHERE id = ?",
        )
        .bind(model)
        .bind(agent_profile_id)
        .bind(now())
        .bind(&self.inner.turn_id)
        .execute(self.inner.state.db())
        .await
        {
            tracing::warn!("更新成员轮次轨迹元信息失败: {error:#}");
        }
    }

    pub fn on_update(&self, update: &SessionUpdate) {
        match update {
            SessionUpdate::AgentMessageChunk(chunk) => {
                if let Some(text) = content_text(&chunk.content) {
                    self.push_text(KIND_MESSAGE, &text);
                }
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                if let Some(text) = content_text(&chunk.content) {
                    self.push_text(KIND_THOUGHT, &text);
                }
            }
            SessionUpdate::ToolCall(tool) => {
                let item_id = tool.tool_call_id.to_string();
                let (payload, title) = normalize_tool_update(update);
                self.push_tool(item_id, payload, title);
            }
            SessionUpdate::ToolCallUpdate(tool) => {
                let item_id = tool.tool_call_id.to_string();
                let (payload, title) = normalize_tool_update(update);
                self.push_tool(item_id, payload, title);
            }
            _ => {}
        }
    }

    fn push_text(&self, kind: &'static str, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut buffer = self.inner.buffer.lock();
        if kind == KIND_THOUGHT {
            buffer.seen_thought = true;
        } else if kind == KIND_MESSAGE {
            buffer.seen_message = true;
        }
        let stream_id = match buffer.open_text {
            Some((open_kind, id)) if open_kind == kind => id,
            _ => {
                buffer.next_stream += 1;
                let id = buffer.next_stream;
                buffer.open_text = Some((kind, id));
                id
            }
        };
        buffer.ops.push_back(TraceOp::Text {
            stream_id,
            kind,
            chunk: text.to_string(),
        });
    }

    fn push_tool(&self, item_id: String, payload: Value, title: Option<String>) {
        let mut buffer = self.inner.buffer.lock();
        buffer.seen_tool = true;
        buffer.open_text = None;
        buffer.ops.push_back(TraceOp::Tool {
            item_id,
            payload,
            title,
        });
    }

    /// 某些 Agent 不发送过程通知（或只返回最终结果）时，用 TurnOutcome 兜底补齐缺失的轨迹类型。
    pub fn record_outcome_fallback(&self, outcome: &TurnOutcome) {
        let (seen_thought, seen_message, seen_tool) = {
            let buffer = self.inner.buffer.lock();
            (buffer.seen_thought, buffer.seen_message, buffer.seen_tool)
        };
        if !seen_thought && !outcome.thoughts.trim().is_empty() {
            self.push_text(KIND_THOUGHT, &outcome.thoughts);
        }
        if !seen_message && !outcome.output.trim().is_empty() {
            self.push_text(KIND_MESSAGE, &outcome.output);
        }
        if !seen_tool && !outcome.tool_calls.is_empty() {
            for (idx, tool) in outcome.tool_calls.iter().enumerate() {
                let item_id = tool
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("tool_{idx}"));
                let mut out = Map::new();
                for key in ["title", "name", "status"] {
                    if let Some(val) = tool.get(key) {
                        if !val.is_null() {
                            out.insert(key.to_string(), sanitize_json(val, 0));
                        }
                    }
                }
                if let Some(update) = tool.get("update") {
                    if let Some(obj) = update.as_object() {
                        for key in [
                            "title",
                            "name",
                            "kind",
                            "status",
                            "content",
                            "locations",
                            "rawInput",
                            "rawOutput",
                        ] {
                            if let Some(val) = obj.get(key) {
                                let target = match key {
                                    "rawInput" => "raw_input",
                                    "rawOutput" => "raw_output",
                                    other => other,
                                };
                                if !val.is_null() {
                                    out.insert(target.to_string(), sanitize_json(val, 0));
                                }
                            }
                        }
                    }
                }
                let payload = Value::Object(out);
                let title = payload
                    .get("title")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string());
                self.push_tool(item_id, payload, title);
            }
        }
    }

    pub async fn finish(&self, status: &str, error: Option<&str>) {
        let (ack_tx, ack_rx) = oneshot::channel();
        if self
            .inner
            .finish_tx
            .send(FinishCmd {
                status: status.to_string(),
                error: error.map(|s| truncate_chars(s, 1000)),
                ack: ack_tx,
            })
            .is_err()
        {
            return;
        }
        let _ = ack_rx.await;
    }
}

struct TextRow {
    id: i64,
    seq: i64,
    created_at: String,
    text: CappedText,
}

struct ToolRow {
    id: i64,
    seq: i64,
    created_at: String,
    payload: Value,
    title: String,
}

struct WriterState {
    last_seq: i64,
    event_count: i64,
    text_rows: HashMap<u64, TextRow>,
    tool_rows: HashMap<String, ToolRow>,
}

impl WriterState {
    fn new() -> Self {
        Self {
            last_seq: 0,
            event_count: 0,
            text_rows: HashMap::new(),
            tool_rows: HashMap::new(),
        }
    }
}

async fn writer_loop(
    state: AppState,
    turn_id: String,
    project_id: String,
    member_id: String,
    buffer: Arc<Mutex<TraceBuffer>>,
    mut finish_rx: mpsc::UnboundedReceiver<FinishCmd>,
) {
    let mut writer = WriterState::new();
    // 以库中已有值为起点（正常新轮次为 0；重复启动时避免 seq 冲突）。
    if let Ok(Some((last_seq, event_count))) = sqlx::query_as::<_, (i64, i64)>(
        "SELECT last_seq, event_count FROM member_turns WHERE id = ?",
    )
    .bind(&turn_id)
    .fetch_optional(state.db())
    .await
    {
        writer.last_seq = last_seq;
        writer.event_count = event_count;
    }
    let mut ticker = tokio::time::interval(Duration::from_millis(FLUSH_INTERVAL_MS));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                flush(&state, &turn_id, &project_id, &member_id, &buffer, &mut writer).await;
            }
            cmd = finish_rx.recv() => {
                if let Some(cmd) = cmd {
                    flush(&state, &turn_id, &project_id, &member_id, &buffer, &mut writer).await;
                    finalize_turn(&state, &turn_id, &cmd, &writer).await;
                    let _ = cmd.ack.send(());
                } else {
                    flush(&state, &turn_id, &project_id, &member_id, &buffer, &mut writer).await;
                }
                return;
            }
        }
    }
}

async fn flush(
    state: &AppState,
    turn_id: &str,
    project_id: &str,
    member_id: &str,
    buffer: &Arc<Mutex<TraceBuffer>>,
    writer: &mut WriterState,
) {
    let ops: Vec<TraceOp> = {
        let mut guard = buffer.lock();
        guard.ops.drain(..).collect()
    };
    if ops.is_empty() {
        return;
    }
    // 同一批内相邻的同一文本流合并处理，减少重复写库与广播。
    let mut merged_ops: Vec<TraceOp> = Vec::with_capacity(ops.len());
    for op in ops {
        match (merged_ops.last_mut(), op) {
            (
                Some(TraceOp::Text {
                    stream_id: prev_id,
                    chunk: prev_chunk,
                    ..
                }),
                TraceOp::Text {
                    stream_id,
                    kind,
                    chunk,
                },
            ) if *prev_id == stream_id => {
                let _ = kind;
                prev_chunk.push_str(&chunk);
            }
            (_, op) => merged_ops.push(op),
        }
    }
    let mut last_touched = now();
    for op in merged_ops {
        match op {
            TraceOp::Text {
                stream_id,
                kind,
                chunk,
            } => {
                let ts = now();
                last_touched = ts.clone();
                if let Some(row) = writer.text_rows.get_mut(&stream_id) {
                    row.text.push_str(&chunk);
                    let rendered = row.text.render();
                    let summary = collapse_summary(&rendered, SUMMARY_CHARS);
                    let payload = json!({ "text": rendered });
                    let payload_text = payload.to_string();
                    let id = row.id;
                    let seq = row.seq;
                    let created_at = row.created_at.clone();
                    if let Err(error) = sqlx::query(
                        "UPDATE member_turn_events SET ts = ?, summary = ?, payload = ? WHERE id = ?",
                    )
                    .bind(&ts)
                    .bind(&summary)
                    .bind(&payload_text)
                    .bind(id)
                    .execute(state.db())
                    .await
                    {
                        tracing::warn!("更新成员轨迹文本事件失败: {error:#}");
                        continue;
                    }
                    let event = MemberTurnEvent {
                        id,
                        turn_id: turn_id.to_string(),
                        project_id: project_id.to_string(),
                        member_id: member_id.to_string(),
                        seq,
                        ts,
                        kind: kind.to_string(),
                        item_id: String::new(),
                        summary,
                        payload: payload.clone(),
                        created_at,
                    };
                    broadcast_event(state, project_id, member_id, turn_id, &event);
                } else {
                    let mut acc = CappedText::default();
                    acc.push_str(&chunk);
                    let rendered = acc.render();
                    let summary = collapse_summary(&rendered, SUMMARY_CHARS);
                    let payload = json!({ "text": rendered });
                    let payload_text = payload.to_string();
                    writer.last_seq += 1;
                    let seq = writer.last_seq;
                    let created = ts.clone();
                    let item_id = String::new();
                    let inserted = sqlx::query(
                        "INSERT INTO member_turn_events (turn_id, project_id, member_id, seq, ts, kind, item_id, summary, payload, created_at) \
                         SELECT ?, project_id, member_id, ?, ?, ?, ?, ?, ?, ? FROM member_turns WHERE id = ?",
                    )
                    .bind(turn_id)
                    .bind(seq)
                    .bind(&ts)
                    .bind(kind)
                    .bind(&item_id)
                    .bind(&summary)
                    .bind(&payload_text)
                    .bind(&created)
                    .bind(turn_id)
                    .execute(state.db())
                    .await;
                    match inserted {
                        Ok(result) => {
                            let id = result.last_insert_rowid();
                            writer.text_rows.insert(
                                stream_id,
                                TextRow {
                                    id,
                                    seq,
                                    created_at: created.clone(),
                                    text: acc,
                                },
                            );
                            writer.event_count += 1;
                            let event = MemberTurnEvent {
                                id,
                                turn_id: turn_id.to_string(),
                                project_id: project_id.to_string(),
                                member_id: member_id.to_string(),
                                seq,
                                ts,
                                kind: kind.to_string(),
                                item_id,
                                summary,
                                payload: payload.clone(),
                                created_at: created,
                            };
                            broadcast_event(state, project_id, member_id, turn_id, &event);
                        }
                        Err(error) => {
                            writer.last_seq -= 1;
                            tracing::warn!("写入成员轨迹文本事件失败: {error:#}");
                        }
                    }
                }
            }
            TraceOp::Tool {
                item_id,
                payload,
                title,
            } => {
                let ts = now();
                last_touched = ts.clone();
                if let Some(row) = writer.tool_rows.get_mut(&item_id) {
                    merge_tool_payload(&mut row.payload, &payload);
                    if let Some(new_title) = title {
                        if !new_title.trim().is_empty() {
                            row.title = new_title;
                        }
                    }
                    let summary = truncate_chars(&row.title, 240);
                    let payload_text = row.payload.to_string();
                    let id = row.id;
                    let seq = row.seq;
                    let created_at = row.created_at.clone();
                    let merged_payload = row.payload.clone();
                    if let Err(error) = sqlx::query(
                        "UPDATE member_turn_events SET ts = ?, summary = ?, payload = ? WHERE id = ?",
                    )
                    .bind(&ts)
                    .bind(&summary)
                    .bind(&payload_text)
                    .bind(id)
                    .execute(state.db())
                    .await
                    {
                        tracing::warn!("更新成员轨迹工具事件失败: {error:#}");
                        continue;
                    }
                    let event = MemberTurnEvent {
                        id,
                        turn_id: turn_id.to_string(),
                        project_id: project_id.to_string(),
                        member_id: member_id.to_string(),
                        seq,
                        ts,
                        kind: KIND_TOOL.to_string(),
                        item_id,
                        summary,
                        payload: merged_payload,
                        created_at,
                    };
                    broadcast_event(state, project_id, member_id, turn_id, &event);
                } else {
                    let summary = title
                        .filter(|t| !t.trim().is_empty())
                        .map(|t| truncate_chars(&t, 240))
                        .unwrap_or_else(|| tool_title(&payload));
                    writer.last_seq += 1;
                    let seq = writer.last_seq;
                    let created = ts.clone();
                    let payload_text = payload.to_string();
                    let inserted = sqlx::query(
                        "INSERT INTO member_turn_events (turn_id, project_id, member_id, seq, ts, kind, item_id, summary, payload, created_at) \
                         SELECT ?, project_id, member_id, ?, ?, ?, ?, ?, ?, ? FROM member_turns WHERE id = ?",
                    )
                    .bind(turn_id)
                    .bind(seq)
                    .bind(&ts)
                    .bind(KIND_TOOL)
                    .bind(&item_id)
                    .bind(&summary)
                    .bind(&payload_text)
                    .bind(&created)
                    .bind(turn_id)
                    .execute(state.db())
                    .await;
                    match inserted {
                        Ok(result) => {
                            let id = result.last_insert_rowid();
                            writer.tool_rows.insert(
                                item_id.clone(),
                                ToolRow {
                                    id,
                                    seq,
                                    created_at: created.clone(),
                                    payload: payload.clone(),
                                    title: summary.clone(),
                                },
                            );
                            writer.event_count += 1;
                            let event = MemberTurnEvent {
                                id,
                                turn_id: turn_id.to_string(),
                                project_id: project_id.to_string(),
                                member_id: member_id.to_string(),
                                seq,
                                ts,
                                kind: KIND_TOOL.to_string(),
                                item_id,
                                summary,
                                payload,
                                created_at: created,
                            };
                            broadcast_event(state, project_id, member_id, turn_id, &event);
                        }
                        Err(error) => {
                            writer.last_seq -= 1;
                            tracing::warn!("写入成员轨迹工具事件失败: {error:#}");
                        }
                    }
                }
            }
        }
    }
    if let Err(error) = sqlx::query(
        "UPDATE member_turns SET last_seq = ?, event_count = ?, updated_at = ? WHERE id = ?",
    )
    .bind(writer.last_seq)
    .bind(writer.event_count)
    .bind(&last_touched)
    .bind(turn_id)
    .execute(state.db())
    .await
    {
        tracing::warn!("更新成员轮次轨迹进度失败: {error:#}");
    }
}

async fn finalize_turn(
    state: &AppState,
    turn_id: &str,
    cmd: &FinishCmd,
    writer: &WriterState,
) {
    let ts = now();
    let error = cmd.error.clone().unwrap_or_default();
    if let Err(err) = sqlx::query(
        "UPDATE member_turns SET status = ?, ended_at = ?, updated_at = ?, last_seq = ?, event_count = ?, error = ? WHERE id = ?",
    )
    .bind(&cmd.status)
    .bind(&ts)
    .bind(&ts)
    .bind(writer.last_seq)
    .bind(writer.event_count)
    .bind(&error)
    .bind(turn_id)
    .execute(state.db())
    .await
    {
        tracing::warn!("完成成员轮次轨迹失败: {err:#}");
    }
    if let Ok(Some(turn)) =
        sqlx::query_as::<_, MemberTurn>("SELECT * FROM member_turns WHERE id = ?")
            .bind(turn_id)
            .fetch_optional(state.db())
            .await
    {
        broadcast_turn(state, &turn).await;
    }
}

pub async fn cleanup(state: &AppState) {
    let retention_days: i64 = std::env::var("DOMO_TRACE_RETENTION_DAYS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| *v > 0)
        .unwrap_or(14);
    let max_turns: i64 = std::env::var("DOMO_TRACE_MAX_TURNS_PER_MEMBER")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| *v > 0)
        .unwrap_or(100);
    let cutoff = (chrono::Utc::now() - chrono::Duration::days(retention_days))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let old_ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM member_turns WHERE status <> ? AND started_at < ?",
    )
    .bind(TURN_STATUS_RUNNING)
    .bind(&cutoff)
    .fetch_all(state.db())
    .await
    .unwrap_or_default();
    for id in old_ids {
        delete_turn(state, &id).await;
    }
    let members: Vec<(String, String)> =
        sqlx::query_as("SELECT DISTINCT project_id, member_id FROM member_turns")
            .fetch_all(state.db())
            .await
            .unwrap_or_default();
    for (project_id, member_id) in members {
        let excess: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM member_turns WHERE project_id = ? AND member_id = ? AND status <> ? \
             ORDER BY started_at DESC, id DESC LIMIT -1 OFFSET ?",
        )
        .bind(&project_id)
        .bind(&member_id)
        .bind(TURN_STATUS_RUNNING)
        .bind(max_turns)
        .fetch_all(state.db())
        .await
        .unwrap_or_default();
        for id in excess {
            delete_turn(state, &id).await;
        }
    }
}

async fn delete_turn(state: &AppState, turn_id: &str) {
    let _ = sqlx::query("DELETE FROM member_turn_events WHERE turn_id = ?")
        .bind(turn_id)
        .execute(state.db())
        .await;
    let _ = sqlx::query("DELETE FROM member_turns WHERE id = ?")
        .bind(turn_id)
        .execute(state.db())
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::{
        ContentChunk, TextContent, ToolCall, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields,
    };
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
            "domo_trace_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::init_pool(&dir.join("test.sqlite")).await.unwrap();
        crate::db::migrate(&db).await.unwrap();
        let (tx, _) = tokio::sync::broadcast::channel(64);
        let state = AppState::new(db, dir.clone(), "http://127.0.0.1:0".into(), tx);
        TestEnv { state, dir }
    }

    fn text_chunk(text: &str) -> ContentChunk {
        ContentChunk::new(ContentBlock::Text(TextContent::new(text.to_string())))
    }

    #[tokio::test]
    async fn records_and_merges_turn_trace_events() {
        let env = test_env().await;
        let state = &env.state;
        let recorder = start_turn(state, "p1", "m1", "处理消息：测试", "model-x", None).await;
        recorder.on_update(&SessionUpdate::AgentThoughtChunk(text_chunk("先看")));
        recorder.on_update(&SessionUpdate::AgentThoughtChunk(text_chunk("文件")));
        tokio::time::sleep(Duration::from_millis(300)).await;
        recorder.on_update(&SessionUpdate::AgentThoughtChunk(text_chunk("再改")));
        recorder.on_update(&SessionUpdate::ToolCall(
            ToolCall::new("tc1", "读取文件")
                .name("read")
                .status(ToolCallStatus::InProgress),
        ));
        tokio::time::sleep(Duration::from_millis(300)).await;
        recorder.on_update(&SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "tc1",
            ToolCallUpdateFields::new()
                .status(ToolCallStatus::Completed)
                .title("读取文件（完成）")
                .raw_output(json!({"secret_token": "abc", "ok": true})),
        )));
        recorder.on_update(&SessionUpdate::AgentMessageChunk(text_chunk("最终结果")));
        recorder
            .finish(TURN_STATUS_COMPLETED, None)
            .await;

        let turn: MemberTurn = sqlx::query_as("SELECT * FROM member_turns WHERE id = ?")
            .bind(&recorder.inner.turn_id)
            .fetch_one(state.db())
            .await
            .unwrap();
        assert_eq!(turn.status, TURN_STATUS_COMPLETED);
        assert_eq!(turn.model, "model-x");
        assert!(turn.ended_at.is_some());

        let events: Vec<MemberTurnEvent> = sqlx::query_as(
            "SELECT * FROM member_turn_events WHERE turn_id = ? ORDER BY seq ASC",
        )
        .bind(&recorder.inner.turn_id)
        .fetch_all(state.db())
        .await
        .unwrap();
        let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, vec!["thought", "tool_call", "message"]);
        assert_eq!(events[0].payload["text"], "先看文件再改");
        assert_eq!(events[1].summary, "读取文件（完成）");
        assert_eq!(events[1].payload["status"], "completed");
        assert_eq!(events[1].payload["raw_output"]["ok"], true);
        assert_eq!(events[1].payload["raw_output"]["secret_token"], "***");
        assert_eq!(events[2].payload["text"], "最终结果");
    }

    #[tokio::test]
    async fn interrupts_previous_running_turn_when_new_turn_starts() {
        let env = test_env().await;
        let state = &env.state;
        let first = start_turn(state, "p1", "m1", "第一轮", "", None).await;
        let second = start_turn(state, "p1", "m1", "第二轮", "", None).await;
        let first_status: String =
            sqlx::query_scalar("SELECT status FROM member_turns WHERE id = ?")
                .bind(&first.inner.turn_id)
                .fetch_one(state.db())
                .await
                .unwrap();
        assert_eq!(first_status, TURN_STATUS_INTERRUPTED);
        let running: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM member_turns WHERE member_id = 'm1' AND status = 'running'",
        )
        .fetch_one(state.db())
        .await
        .unwrap();
        assert_eq!(running, 1);
        second.finish(TURN_STATUS_CANCELLED, None).await;
    }
}
