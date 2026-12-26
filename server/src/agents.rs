use std::future::Future;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    AgentCapabilities, ContentBlock, ContentChunk, InitializeRequest, LoadSessionRequest,
    McpServer, McpServerStdio, NewSessionRequest, PermissionOptionKind, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionId, SessionNotification, SessionUpdate,
    SetSessionConfigOptionRequest, TextContent, ToolCall, ToolCallStatus, ToolCallUpdate,
    ToolCallUpdateFields, ToolKind,
};
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::{Agent, ByteStreams, Client};
use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};
use tokio_util::sync::CancellationToken;

use crate::discovery;
use crate::models::AgentProfile;

fn proto_err(msg: String) -> agent_client_protocol::Error {
    agent_client_protocol::Error::internal_error().data(serde_json::json!(msg))
}

#[derive(Clone)]
pub struct TurnSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    pub session_id: Option<String>,
    pub prompt: String,
    pub model: String,
    pub agent_profile_id: String,
    pub protocol: String,
    pub context_file: PathBuf,
    pub mcp_command: PathBuf,
    pub mcp_args: Vec<String>,
    pub mcp_env: Vec<(String, String)>,
    pub callbacks: Option<Callbacks>,
}

/// 构造用于启动 Agent 的 Command：解析 PATH 中的实际可执行文件，Windows 下通过 cmd /C 运行 .cmd/.bat。
pub fn command_for(program: &str, args: &[String]) -> tokio::process::Command {
    let resolved = discovery::resolve_program(program);
    #[cfg(windows)]
    {
        let ext = std::path::Path::new(&resolved)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "cmd" || ext == "bat" {
            let mut cmd = tokio::process::Command::new("cmd");
            cmd.arg("/C").arg(&resolved);
            for arg in args {
                cmd.arg(arg);
            }
            return cmd;
        }
    }
    let mut cmd = tokio::process::Command::new(&resolved);
    cmd.args(args);
    cmd
}

pub fn profile_protocol(profile: &AgentProfile) -> String {
    let p = profile.protocol.trim();
    if p.is_empty() {
        "acp".to_string()
    } else {
        p.to_string()
    }
}

/// 结束 Agent 进程及其子进程（Windows 下 .cmd shim 会派生 node 子进程，需要按进程树结束）。
async fn kill_child_tree(child: &mut tokio::process::Child) {
    #[cfg(windows)]
    {
        if let Some(pid) = child.id() {
            let pid = pid.to_string();
            let _ = tokio::task::spawn_blocking(move || {
                std::process::Command::new("taskkill")
                    .args(["/F", "/T", "/PID", &pid])
                    .output()
            })
            .await;
        }
    }
    let _ = child.kill().await;
}

#[derive(Clone, Default)]
pub struct Callbacks {
    pub on_update: Option<Arc<dyn Fn(SessionNotification) + Send + Sync>>,
}

#[derive(Debug, Clone, Default)]
pub struct TurnOutcome {
    pub session_id: Option<String>,
    pub output: String,
    pub thoughts: String,
    pub tool_calls: Vec<Value>,
    pub error: Option<String>,
    pub cancelled: bool,
    pub timed_out: bool,
}

#[derive(Default)]
struct Collector {
    output: String,
    thoughts: String,
    tool_calls: Vec<Value>,
    session_id: Option<String>,
    reported_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndReason {
    Done,
    IdleTimeout,
    MaxTimeout,
    Cancelled,
}

impl EndReason {
    fn is_timeout(self) -> bool {
        matches!(self, EndReason::IdleTimeout | EndReason::MaxTimeout)
    }
}

/// 轮次超时策略：连续无进展超过 idle 才视为卡死；同时保留最大总时长兜底。
#[derive(Debug, Clone, Copy)]
pub struct TurnTimeouts {
    pub idle: Duration,
    pub max_total: Duration,
}

pub fn env_secs(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}

fn timeout_error_message(reason: EndReason, timeouts: TurnTimeouts) -> Option<String> {
    match reason {
        EndReason::IdleTimeout => Some(format!(
            "Agent 执行超时（连续 {} 秒无新进展）",
            timeouts.idle.as_secs()
        )),
        EndReason::MaxTimeout => Some(format!(
            "Agent 执行超时（超过单轮最大时长 {} 秒）",
            timeouts.max_total.as_secs()
        )),
        _ => None,
    }
}

fn touch_activity(activity: &Arc<Mutex<tokio::time::Instant>>) {
    if let Ok(mut last) = activity.lock() {
        *last = tokio::time::Instant::now();
    }
}

enum WaitOutcome<T> {
    Completed(T),
    IdleTimeout,
    MaxTimeout,
}

/// 等待 Agent 轮次完成：每次有输出/通知时刷新空闲计时，同时受最大总时长约束。
async fn wait_with_timeouts<F: Future>(
    future: F,
    activity: Arc<Mutex<tokio::time::Instant>>,
    timeouts: TurnTimeouts,
) -> WaitOutcome<F::Output> {
    tokio::pin!(future);
    let max_deadline = tokio::time::Instant::now() + timeouts.max_total;
    loop {
        let last = activity
            .lock()
            .map(|t| *t)
            .unwrap_or_else(|_| tokio::time::Instant::now());
        let idle_deadline = last + timeouts.idle;
        let now = tokio::time::Instant::now();
        if now >= max_deadline {
            return WaitOutcome::MaxTimeout;
        }
        if now >= idle_deadline {
            return WaitOutcome::IdleTimeout;
        }
        let next_deadline = std::cmp::min(idle_deadline, max_deadline);
        tokio::select! {
            biased;
            result = &mut future => return WaitOutcome::Completed(result),
            _ = tokio::time::sleep_until(next_deadline) => {}
        }
    }
}

fn content_text(block: &ContentBlock) -> Option<String> {
    match block {
        ContentBlock::Text(t) => Some(t.text.clone()),
        _ => None,
    }
}

pub async fn run_turn(
    spec: TurnSpec,
    cancel: CancellationToken,
    timeouts: TurnTimeouts,
) -> TurnOutcome {
    let protocol = spec.protocol.trim().to_ascii_lowercase();
    if protocol == "codex_exec" || protocol == "codex" {
        return run_codex_turn(spec, cancel, timeouts).await;
    }
    match run_turn_inner(spec, cancel, timeouts).await {
        Ok(outcome) => outcome,
        Err(error) => TurnOutcome {
            error: Some(format!("{error:#}")),
            ..Default::default()
        },
    }
}

async fn run_turn_inner(
    spec: TurnSpec,
    cancel: CancellationToken,
    timeouts: TurnTimeouts,
) -> Result<TurnOutcome> {
    let mut command = command_for(&spec.program, &spec.args);
    command
        .current_dir(&spec.cwd)
        .env("DOMO_MODEL", &spec.model)
        .env("DOMO_AGENT_PROFILE_ID", &spec.agent_profile_id)
        .env("DOMO_API_URL", std::env::var("DOMO_API_URL_INTERNAL").unwrap_or_default())
        .env("DOMO_TURN_CONTEXT_FILE", &spec.context_file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in &spec.env {
        command.env(k, v);
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("启动 ACP Agent 进程失败: {}", spec.program))?;
    let stdin = child.stdin.take().context("ACP Agent 缺少 stdin")?;
    let stdout = child.stdout.take().context("ACP Agent 缺少 stdout")?;
    let stderr = child.stderr.take().context("ACP Agent 缺少 stderr")?;
    let stderr_task = tokio::spawn(async move {
        let mut buf = String::new();
        let mut stderr = stderr;
        let _ = stderr.read_to_string(&mut buf).await;
        buf
    });

    let collector = Arc::new(Mutex::new(Collector::default()));
    let obs_arc = collector.clone();
    let callbacks = spec.callbacks.clone();
    let obs_cb = callbacks.clone();
    // 轮次边界（H1）：load_session 会通过 session/update 回放历史会话消息；
    // 只有本轮 PromptRequest 发出后的通知才属于本轮输出/思考/工具调用。
    let prompt_started = Arc::new(AtomicBool::new(false));
    let prompt_started_notif = prompt_started.clone();
    let activity = Arc::new(Mutex::new(tokio::time::Instant::now()));
    let activity_notif = activity.clone();
    let activity_perm = activity.clone();

    let client = Client
        .v1()
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                touch_activity(&activity_notif);
                if !prompt_started_notif.load(Ordering::SeqCst) {
                    return Ok(());
                }
                {
                    let mut c = obs_arc.lock().unwrap();
                    let sid = notification.session_id.to_string();
                    if !sid.trim().is_empty() {
                        c.session_id = Some(sid);
                    }
                    match &notification.update {
                        SessionUpdate::AgentMessageChunk(ContentChunk { content, .. }) => {
                            if let Some(text) = content_text(content) {
                                c.output.push_str(&text);
                            }
                        }
                        SessionUpdate::AgentThoughtChunk(ContentChunk { content, .. }) => {
                            if let Some(text) = content_text(content) {
                                c.thoughts.push_str(&text);
                            }
                        }
                        SessionUpdate::ToolCall(tc) => {
                            c.tool_calls.push(json!({
                                "id": tc.tool_call_id.to_string(),
                                "title": tc.title,
                                "name": tc.name,
                                "status": serde_json::to_value(tc.status).ok(),
                            }));
                        }
                        SessionUpdate::ToolCallUpdate(tu) => {
                            if let Ok(v) = serde_json::to_value(&tu.fields) {
                                let title = v.get("title").and_then(|t| t.as_str()).unwrap_or("工具调用更新");
                                c.tool_calls.push(json!({
                                    "id": tu.tool_call_id.to_string(),
                                    "title": title,
                                    "update": v,
                                }));
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(cb) = &obs_cb {
                    if let Some(f) = &cb.on_update {
                        f(notification);
                    }
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _cx| {
                touch_activity(&activity_perm);
                let option = request
                    .options
                    .iter()
                    .find(|o| o.kind == PermissionOptionKind::AllowOnce)
                    .or_else(|| {
                        request
                            .options
                            .iter()
                            .find(|o| o.kind == PermissionOptionKind::AllowAlways)
                    })
                    .map(|o| o.option_id.clone());
                let outcome = match option {
                    Some(id) => {
                        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id))
                    }
                    None => RequestPermissionOutcome::Cancelled,
                };
                responder.respond(RequestPermissionResponse::new(outcome))
            },
            agent_client_protocol::on_receive_request!(),
        );

    let mcp_servers = if spec.mcp_command.as_os_str().is_empty() {
        Vec::new()
    } else {
        vec![McpServer::Stdio(
            McpServerStdio::new("domo_collab", &spec.mcp_command)
                .args(spec.mcp_args.clone())
                .env(
                    spec.mcp_env
                        .iter()
                        .map(|(k, v)| agent_client_protocol::v1::schema::EnvVariable::new(k, v))
                        .collect(),
                ),
        )]
    };

    let spec_for_conn = spec.clone();
    let collector_for_conn = collector.clone();
    let connection = client.connect_with(
        ByteStreams::new(stdin.compat_write(), stdout.compat()),
        move |connection: ConnectionTo<Agent>| {
            let spec = spec_for_conn.clone();
            let collector = collector_for_conn.clone();
            let mcp_servers = mcp_servers.clone();
            async move {
                let init = connection
                    .send_request(InitializeRequest::new(ProtocolVersion::V1))
                    .block_task()
                    .await
                    .map_err(|e| proto_err(format!("ACP initialize 失败: {e}")))?;
                {
                    let mut c = collector.lock().unwrap();
                    c.thoughts.push_str("");
                }
                let mut loaded = false;
                let session_id = if let Some(prev) = spec
                    .session_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                {
                    if init.agent_capabilities.load_session {
                        match connection
                            .send_request(
                                LoadSessionRequest::new(prev.to_string(), &spec.cwd)
                                    .mcp_servers(mcp_servers.clone()),
                            )
                            .block_task()
                            .await
                        {
                            Ok(_) => {
                                loaded = true;
                                tracing::info!(
                                    session_id = %prev,
                                    mcp_servers = mcp_servers.len(),
                                    "ACP load_session 恢复成功（已附带 mcp_servers）"
                                );
                                prev.to_string()
                            }
                            Err(error) => {
                                tracing::warn!(
                                    session_id = %prev,
                                    mcp_servers = mcp_servers.len(),
                                    error = %error,
                                    "ACP load_session 恢复失败，回退新建会话并重新注入 mcp_servers"
                                );
                                connection
                                    .send_request(
                                        NewSessionRequest::new(&spec.cwd)
                                            .mcp_servers(mcp_servers.clone()),
                                    )
                                    .block_task()
                                    .await
                                    .map_err(|e| proto_err(format!("ACP 创建会话失败: {e}")))?
                                    .session_id
                                    .to_string()
                            }
                        }
                    } else {
                        connection
                            .send_request(
                                NewSessionRequest::new(&spec.cwd)
                                    .mcp_servers(mcp_servers.clone()),
                            )
                            .block_task()
                            .await
                            .map_err(|e| proto_err(format!("ACP 创建会话失败: {e}")))?
                            .session_id
                            .to_string()
                    }
                } else {
                    connection
                        .send_request(
                            NewSessionRequest::new(&spec.cwd).mcp_servers(mcp_servers.clone()),
                        )
                        .block_task()
                        .await
                        .map_err(|e| proto_err(format!("ACP 创建会话失败: {e}")))?
                        .session_id
                        .to_string()
                };
                {
                    let mut c = collector.lock().unwrap();
                    c.session_id = Some(session_id.clone());
                }
                // 将 DOMO 中配置的模型应用到支持 session/set_config_option 的 ACP Agent（如 OpenCode）。
                let model = spec.model.trim();
                if !model.is_empty() && model != "domo-mock" && model != "default" {
                    let _ = connection
                        .send_request(SetSessionConfigOptionRequest::new(
                            session_id.clone(),
                            "model",
                            model,
                        ))
                        .block_task()
                        .await;
                }
                let _ = loaded;
                // load_session 历史回放完成后再开启本轮收集，并清空回放期可能残留的缓冲。
                {
                    let mut c = collector.lock().unwrap();
                    c.output.clear();
                    c.thoughts.clear();
                    c.tool_calls.clear();
                }
                prompt_started.store(true, Ordering::SeqCst);
                let prompt_text = spec.prompt.clone();
                let prompt_result = connection
                    .send_request(PromptRequest::new(
                        session_id.clone(),
                        vec![ContentBlock::Text(TextContent::new(prompt_text))],
                    ))
                    .block_task()
                    .await;
                if let Err(error) = prompt_result {
                    collector
                        .lock()
                        .unwrap()
                        .reported_error = Some(format!("ACP prompt 失败: {error}"));
                }
                let _ = loaded;
                Ok::<(), agent_client_protocol::Error>(())
            }
        },
    );

    let end_reason = {
        let wait = wait_with_timeouts(connection, activity.clone(), timeouts);
        tokio::pin!(wait);
        tokio::select! {
            _ = cancel.cancelled() => EndReason::Cancelled,
            outcome = &mut wait => match outcome {
                WaitOutcome::Completed(Ok(_)) => EndReason::Done,
                WaitOutcome::Completed(Err(error)) => {
                    collector.lock().unwrap().reported_error =
                        Some(format!("ACP 会话错误: {error}"));
                    EndReason::Done
                }
                WaitOutcome::IdleTimeout => EndReason::IdleTimeout,
                WaitOutcome::MaxTimeout => EndReason::MaxTimeout,
            }
        }
    };

    if end_reason != EndReason::Done {
        kill_child_tree(&mut child).await;
    }
    let status = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
    let stderr_text = match tokio::time::timeout(Duration::from_secs(1), stderr_task).await {
        Ok(Ok(text)) => text,
        _ => String::new(),
    };
    let _ = status;
    let (output, thoughts, tool_calls, session_id, reported_error, _) = {
        let c = collector.lock().unwrap();
        (
            c.output.clone(),
            c.thoughts.clone(),
            c.tool_calls.clone(),
            c.session_id.clone(),
            c.reported_error.clone(),
            c.output.is_empty(),
        )
    };
    let mut error = if end_reason.is_timeout() {
        timeout_error_message(end_reason, timeouts)
    } else if end_reason == EndReason::Cancelled {
        None
    } else {
        reported_error
    };
    if error.is_none() && !stderr_text.trim().is_empty() && output.trim().is_empty() && end_reason == EndReason::Done {
        error = Some(format!("Agent 无输出。stderr: {}", stderr_text.chars().take(500).collect::<String>()));
    }
    Ok(TurnOutcome {
        session_id,
        output,
        thoughts,
        tool_calls,
        error,
        cancelled: end_reason == EndReason::Cancelled,
        timed_out: end_reason.is_timeout(),
    })
}

// ============================ Codex CLI（exec JSON 模式） ============================

#[derive(Default)]
struct CodexState {
    session_id: Option<String>,
    output: String,
    thoughts: String,
    warnings: Vec<String>,
    error: Option<String>,
    seq: u32,
}

fn toml_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\"")))
}

fn codex_config_args(spec: &TurnSpec) -> Vec<String> {
    let mut out: Vec<String> = vec![
        "-c".into(),
        "sandbox_mode=\"workspace-write\"".into(),
        "-c".into(),
        "approval_policy=\"never\"".into(),
    ];
    if !spec.mcp_command.as_os_str().is_empty() {
        let cmd = spec.mcp_command.to_string_lossy().to_string();
        out.push("-c".into());
        out.push(format!("mcp_servers.domo_collab.command={}", toml_string(&cmd)));
        let args_json = serde_json::to_string(&spec.mcp_args).unwrap_or_else(|_| "[]".to_string());
        out.push("-c".into());
        out.push(format!("mcp_servers.domo_collab.args={args_json}"));
        for (k, v) in &spec.mcp_env {
            out.push("-c".into());
            out.push(format!("mcp_servers.domo_collab.env.{k}={}", toml_string(v)));
        }
    }
    out
}

fn codex_exec_args(spec: &TurnSpec) -> Vec<String> {
    let resume = spec
        .session_id
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let mut args: Vec<String> = vec!["--no-daemon".into(), "exec".into()];
    if resume {
        args.push("resume".into());
    }
    args.push("--json".into());
    args.push("--skip-git-repo-check".into());
    if !resume {
        args.push("--sandbox".into());
        args.push("workspace-write".into());
        args.push("-C".into());
        args.push(spec.cwd.to_string_lossy().to_string());
    }
    let model = spec.model.trim();
    if !model.is_empty() && model != "domo-mock" && model != "default" {
        args.push("--model".into());
        args.push(model.to_string());
    }
    args.extend(codex_config_args(spec));
    if resume {
        args.push(spec.session_id.clone().unwrap_or_default());
    }
    args.push("-".into());
    args
}

fn emit_codex_update(spec: &TurnSpec, session_id: &str, update: SessionUpdate) {
    if let Some(cb) = &spec.callbacks {
        if let Some(f) = &cb.on_update {
            f(SessionNotification::new(
                SessionId::new(session_id.to_string()),
                update,
            ));
        }
    }
}

fn codex_item_title(item: &Value) -> (String, ToolKind) {
    let ty = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match ty {
        "command_execution" => {
            let cmd = item.get("command").and_then(|v| v.as_str()).unwrap_or("");
            let short: String = cmd.chars().take(70).collect();
            (format!("执行命令：{short}"), ToolKind::Execute)
        }
        "mcp_tool_call" => {
            let server = item.get("server").and_then(|v| v.as_str()).unwrap_or("mcp");
            let tool = item.get("tool").and_then(|v| v.as_str()).unwrap_or("tool");
            (format!("调用 MCP：{server}.{tool}"), ToolKind::Other)
        }
        "file_change" => {
            let paths: Vec<String> = item
                .get("changes")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|c| c.get("path").and_then(|p| p.as_str()).map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let text = if paths.is_empty() {
                "修改文件".to_string()
            } else {
                format!("修改文件：{}", paths.iter().take(3).cloned().collect::<Vec<_>>().join("、"))
            };
            (text, ToolKind::Edit)
        }
        "web_search" => {
            let q = item.get("query").and_then(|v| v.as_str()).unwrap_or("");
            (format!("网络搜索：{q}"), ToolKind::Search)
        }
        _ => (ty.to_string(), ToolKind::Other),
    }
}

fn process_codex_line(line: &str, spec: &TurnSpec, state: &mut CodexState) {
    let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
        return;
    };
    let ty = value.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let sid = state.session_id.clone().unwrap_or_else(|| "codex".to_string());
    match ty {
        "thread.started" => {
            if let Some(id) = value.get("thread_id").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
                state.session_id = Some(id.to_string());
            }
        }
        "turn.started" => {
            // resume 续跑时把历史回放与本轮输出隔离（H1）。
            state.output.clear();
            state.thoughts.clear();
        }
        "item.started" | "item.updated" | "item.completed" => {
            let Some(item) = value.get("item") else { return };
            let item_ty = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let item_id = item.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let completed = ty == "item.completed";
            match item_ty {
                "agent_message" => {
                    if completed {
                        if let Some(text) = item.get("text").and_then(|v| v.as_str()) {
                            let text = text.trim();
                            if !text.is_empty() {
                                if state.output.is_empty() {
                                    state.output = text.to_string();
                                } else {
                                    state.output.push_str("\n\n");
                                    state.output.push_str(text);
                                }
                            }
                        }
                    }
                }
                "reasoning" => {
                    if completed {
                        if let Some(text) = item.get("text").and_then(|v| v.as_str()) {
                            if !text.trim().is_empty() {
                                state.thoughts.push_str(text);
                                state.thoughts.push('\n');
                                emit_codex_update(
                                    spec,
                                    &sid,
                                    SessionUpdate::AgentThoughtChunk(ContentChunk::new(
                                        ContentBlock::Text(TextContent::new(text.to_string())),
                                    )),
                                );
                            }
                        }
                    }
                }
                "command_execution" | "mcp_tool_call" | "file_change" | "web_search" => {
                    let (title, kind) = codex_item_title(item);
                    if item_id.is_empty() {
                        state.seq += 1;
                    }
                    let tool_call_id = if item_id.is_empty() {
                        format!("codex_{}", state.seq)
                    } else {
                        item_id.clone()
                    };
                    if ty == "item.started" {
                        emit_codex_update(
                            spec,
                            &sid,
                            SessionUpdate::ToolCall(
                                ToolCall::new(tool_call_id, title.clone())
                                    .name(title)
                                    .kind(kind)
                                    .status(ToolCallStatus::InProgress),
                            ),
                        );
                    } else if completed {
                        let failed = item.get("status").and_then(|v| v.as_str()) == Some("failed")
                            || item.get("error").map(|e| !e.is_null()).unwrap_or(false)
                            || item
                                .get("exit_code")
                                .and_then(|v| v.as_i64())
                                .map(|c| c != 0)
                                .unwrap_or(false)
                            || item.get("success").and_then(|v| v.as_bool()) == Some(false);
                        let status = if failed {
                            ToolCallStatus::Failed
                        } else {
                            ToolCallStatus::Completed
                        };
                        let mut full_title = title;
                        if let Some(err) = item.get("error").and_then(|v| v.as_str()) {
                            let short: String = err.chars().take(80).collect();
                            full_title = format!("{full_title} ✗ {short}");
                        } else if !failed && item_ty == "mcp_tool_call" {
                            full_title = format!("{full_title} ✓");
                        }
                        emit_codex_update(
                            spec,
                            &sid,
                            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                                tool_call_id,
                                ToolCallUpdateFields::new().status(status).title(full_title),
                            )),
                        );
                    }
                }
                "error" if completed => {
                    if let Some(msg) = item.get("message").and_then(|v| v.as_str()) {
                        state.warnings.push(msg.to_string());
                    }
                }
                _ => {}
            }
        }
        "turn.failed" => {
            let msg = value
                .pointer("/error/message")
                .and_then(|v| v.as_str())
                .or_else(|| value.get("message").and_then(|v| v.as_str()))
                .unwrap_or("Codex 轮次失败");
            state.error = Some(msg.to_string());
        }
        "error" => {
            if let Some(msg) = value.get("message").and_then(|v| v.as_str()) {
                if !msg.trim().is_empty() {
                    state.warnings.push(msg.to_string());
                }
            }
        }
        _ => {}
    }
}

async fn run_codex_turn(
    spec: TurnSpec,
    cancel: CancellationToken,
    timeouts: TurnTimeouts,
) -> TurnOutcome {
    let args = codex_exec_args(&spec);
    let mut command = command_for(&spec.program, &args);
    command
        .current_dir(&spec.cwd)
        .env("DOMO_MODEL", &spec.model)
        .env("DOMO_AGENT_PROFILE_ID", &spec.agent_profile_id)
        .env("DOMO_API_URL", std::env::var("DOMO_API_URL_INTERNAL").unwrap_or_default())
        .env("DOMO_TURN_CONTEXT_FILE", &spec.context_file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in &spec.env {
        command.env(k, v);
    }
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(error) => {
            return TurnOutcome {
                error: Some(format!("无法启动 Codex CLI（{}）: {error}", spec.program)),
                ..Default::default()
            }
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(spec.prompt.as_bytes()).await;
        let _ = stdin.shutdown().await;
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stderr_task = tokio::spawn(async move {
        let mut buf = String::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_string(&mut buf).await;
        }
        buf
    });

    let mut state = CodexState {
        session_id: spec.session_id.clone().filter(|s| !s.trim().is_empty()),
        ..Default::default()
    };
    let initial_session = state.session_id.clone();
    let activity = Arc::new(Mutex::new(tokio::time::Instant::now()));
    let activity_run = activity.clone();

    let end_reason = {
        let state_ref = &mut state;
        let spec_ref = &spec;
        let run = async move {
            if let Some(stdout) = stdout {
                let mut lines = BufReader::new(stdout).lines();
                loop {
                    match lines.next_line().await {
                        Ok(Some(line)) => {
                            touch_activity(&activity_run);
                            process_codex_line(&line, spec_ref, state_ref);
                        }
                        Ok(None) => break,
                        Err(_) => break,
                    }
                }
            }
        };
        let wait = wait_with_timeouts(run, activity.clone(), timeouts);
        tokio::pin!(wait);
        tokio::select! {
            _ = cancel.cancelled() => EndReason::Cancelled,
            outcome = &mut wait => match outcome {
                WaitOutcome::Completed(()) => EndReason::Done,
                WaitOutcome::IdleTimeout => EndReason::IdleTimeout,
                WaitOutcome::MaxTimeout => EndReason::MaxTimeout,
            }
        }
    };

    if end_reason != EndReason::Done {
        kill_child_tree(&mut child).await;
    }
    let exit_status = tokio::time::timeout(Duration::from_secs(3), child.wait())
        .await
        .ok()
        .and_then(|r| r.ok());
    let stderr_text = tokio::time::timeout(Duration::from_secs(2), stderr_task)
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_default();

    let mut outcome = TurnOutcome {
        output: state.output.trim().to_string(),
        thoughts: state.thoughts.trim().to_string(),
        session_id: state.session_id.clone().or(initial_session),
        ..Default::default()
    };
    if end_reason == EndReason::Cancelled {
        outcome.cancelled = true;
    } else if end_reason.is_timeout() {
        outcome.timed_out = true;
        outcome.error = timeout_error_message(end_reason, timeouts);
    } else if let Some(error) = state.error {
        outcome.error = Some(error);
    } else {
        let success = exit_status.map(|s| s.success()).unwrap_or(false);
        if !success || outcome.output.is_empty() {
            let detail = if !state.warnings.is_empty() {
                state.warnings.join("；")
            } else if !stderr_text.trim().is_empty() {
                stderr_text.trim().chars().take(500).collect::<String>()
            } else {
                format!("Codex 未返回有效消息（退出码: {:?}）", exit_status.and_then(|s| s.code()))
            };
            outcome.error = Some(format!("Codex 执行失败: {detail}"));
        }
    }
    outcome
}

async fn run_probe_command(profile: &AgentProfile, args: &[&str], cwd: &PathBuf, timeout_secs: u64) -> Result<(bool, String)> {
    let args_vec: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut command = command_for(&profile.command, &args_vec);
    command
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(obj) = profile.env.as_object() {
        for (k, v) in obj {
            command.env(k, v.as_str().unwrap_or(""));
        }
    }
    let output = tokio::time::timeout(Duration::from_secs(timeout_secs), command.output())
        .await
        .map_err(|_| anyhow!("命令执行超时"))??;
    let mut text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !err.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&err);
    }
    Ok((output.status.success(), text))
}

fn first_nonempty_line(text: &str) -> String {
    text.lines()
        .map(|l| l.trim())
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .take(160)
        .collect()
}

fn parse_codex_models(text: &str) -> Vec<String> {
    let trimmed = text.trim();
    let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) else {
        return Vec::new();
    };
    if start >= end {
        return Vec::new();
    }
    let Ok(value) = serde_json::from_str::<Value>(&trimmed[start..=end]) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    if let Some(arr) = value.get("models").and_then(|v| v.as_array()) {
        for item in arr {
            if item.get("visibility").and_then(|v| v.as_str()) == Some("hide") {
                continue;
            }
            if let Some(slug) = item.get("slug").and_then(|v| v.as_str()) {
                if slug != "codex-auto-review" && !out.iter().any(|s| s == slug) {
                    out.push(slug.to_string());
                }
            }
        }
    }
    out.truncate(30);
    out
}

async fn probe_codex(profile: &AgentProfile, cwd: PathBuf) -> Value {
    let version = match run_probe_command(profile, &["--version"], &cwd, 10).await {
        Ok((_, text)) => first_nonempty_line(&text),
        Err(error) => {
            return json!({
                "status": "error",
                "status_message": format!("无法运行 Codex CLI: {error:#}"),
                "capabilities": {"protocol": "codex_exec"}
            })
        }
    };
    let version = if version.is_empty() { "未知版本".to_string() } else { version };
    let login = run_probe_command(profile, &["login", "status"], &cwd, 10).await;
    let (login_ok, login_text) = match login {
        Ok((ok, text)) => (ok, first_nonempty_line(&text)),
        Err(_) => (false, String::new()),
    };
    let models = match run_probe_command(profile, &["debug", "models"], &cwd, 12).await {
        Ok((_, text)) => parse_codex_models(&text),
        Err(_) => Vec::new(),
    };
    if !login_ok {
        return json!({
            "status": "error",
            "status_message": format!("检测到 Codex CLI（{version}），但未登录：请在终端运行 codex login{}", if login_text.is_empty() { String::new() } else { format!("（{login_text}）") }),
            "capabilities": {
                "protocol": "codex_exec",
                "agent_info": {"name": "Codex CLI", "version": version},
                "mcp_stdio": true,
                "models": models
            }
        });
    }
    json!({
        "status": "ok",
        "status_message": format!("Codex CLI 就绪（{version}）：通过内置 codex exec 适配器接入，已自动注入 domo_collab MCP 工具"),
        "capabilities": {
            "protocol": "codex_exec",
            "agent_info": {"name": "Codex CLI", "version": version},
            "login": login_text,
            "mcp_stdio": true,
            "models": models
        }
    })
}

pub async fn probe_profile(profile: &AgentProfile, cwd: PathBuf) -> Value {
    let timeout = Duration::from_secs(
        std::env::var("DOMO_PROBE_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(25),
    );
    if profile.protocol == "codex_exec" {
        return match tokio::time::timeout(timeout, probe_codex(profile, cwd)).await {
            Ok(value) => value,
            Err(_) => json!({
                "status": "error",
                "status_message": "探测超时",
                "capabilities": {}
            }),
        };
    }
    let result = tokio::time::timeout(timeout, probe_inner(profile, cwd)).await;
    match result {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => json!({
            "status": "error",
            "status_message": format!("{error:#}"),
            "capabilities": {}
        }),
        Err(_) => json!({
            "status": "error",
            "status_message": "探测超时",
            "capabilities": {}
        }),
    }
}

async fn probe_inner(profile: &AgentProfile, cwd: PathBuf) -> Result<Value> {
    let args: Vec<String> = profile
        .args
        .as_array()
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let mut command = command_for(&profile.command, &args);
    command
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(obj) = profile.env.as_object() {
        for (k, v) in obj {
            command.env(k, v.as_str().unwrap_or(""));
        }
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("无法启动进程: {}", profile.command))?;
    let stdin = child.stdin.take().context("缺少 stdin")?;
    let stdout = child.stdout.take().context("缺少 stdout")?;
    let stderr = child.stderr.take().context("缺少 stderr")?;
    let stderr_task = tokio::spawn(async move {
        let mut buf = String::new();
        let mut stderr = stderr;
        let _ = stderr.read_to_string(&mut buf).await;
        buf
    });

    let client = Client.v1();
    let connection = client.connect_with(
        ByteStreams::new(stdin.compat_write(), stdout.compat()),
        move |connection: ConnectionTo<Agent>| async move {
            let init = connection
                .send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await
                .map_err(|e| proto_err(format!("initialize 失败: {e}")))?;
            let init_value = serde_json::to_value(&init).unwrap_or(Value::Null);
            let mut session_value = Value::Null;
            if let Ok(new_session) = connection
                .send_request(NewSessionRequest::new(&cwd))
                .block_task()
                .await
            {
                session_value =
                    serde_json::to_value(&new_session).unwrap_or(Value::Null);
            }
            let _ = connection;
            let mut out = init_value.clone();
            if let Some(obj) = out.as_object_mut() {
                obj.insert("session_probe".to_string(), session_value);
            }
            Ok::<Value, agent_client_protocol::Error>(out)
        },
    );
    let result = match tokio::time::timeout(Duration::from_secs(20), connection).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(anyhow!("连接失败: {error}")),
        Err(_) => Err(anyhow!("连接超时")),
    };
    kill_child_tree(&mut child).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    let stderr_text = match tokio::time::timeout(Duration::from_secs(1), stderr_task).await {
        Ok(Ok(text)) => text,
        _ => String::new(),
    };
    match result {
        Ok(raw) => {
            let models = extract_models(&raw);
            let agent_info = raw
                .get("agentInfo")
                .cloned()
                .or_else(|| raw.get("agent_info").cloned())
                .unwrap_or(Value::Null);
            let caps = raw
                .get("agentCapabilities")
                .cloned()
                .or_else(|| raw.get("agent_capabilities").cloned())
                .unwrap_or(Value::Null);
            let mcp_stdio = raw
                .pointer("/agentCapabilities/mcpCapabilities/stdio")
                .and_then(|v| v.as_bool())
                .or_else(|| {
                    raw.pointer("/agent_capabilities/mcp_capabilities/stdio")
                        .and_then(|v| v.as_bool())
                });
            Ok(json!({
                "status": "ok",
                "status_message": "握手成功，Agent 可用",
                "capabilities": {
                    "agent_info": agent_info,
                    "capabilities": caps,
                    "protocol_version": raw.get("protocolVersion").cloned().or_else(|| raw.get("protocol_version").cloned()),
                    "session_probe": raw.get("session_probe").cloned().unwrap_or(Value::Null),
                    "mcp_stdio": mcp_stdio.unwrap_or(true),
                    "models": models,
                    "raw": raw,
                }
            }))
        }
        Err(error) => {
            let suffix = if stderr_text.trim().is_empty() {
                String::new()
            } else {
                format!("（stderr: {}）", stderr_text.chars().take(300).collect::<String>())
            };
            Err(anyhow!("{error:#}{suffix}"))
        }
    }
}

fn extract_models(raw: &Value) -> Vec<String> {
    let mut models = Vec::new();
    let mut stack = vec![raw.clone()];
    while let Some(v) = stack.pop() {
        match v {
            Value::Object(map) => {
                let is_model_option = map
                    .get("id")
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_lowercase().contains("model"))
                    .unwrap_or(false)
                    || map
                        .get("category")
                        .and_then(|x| x.as_str())
                        .map(|s| s.to_lowercase() == "model")
                        .unwrap_or(false);
                if is_model_option {
                    if let Some(opts) = map.get("options").and_then(|o| o.as_array()) {
                        for opt in opts {
                            if let Some(value) = opt.get("value").and_then(|x| x.as_str()) {
                                if !models.contains(&value.to_string()) {
                                    models.push(value.to_string());
                                }
                            } else if let Some(inner) = opt.get("options").and_then(|o| o.as_array()) {
                                for sub in inner {
                                    if let Some(value) = sub.get("value").and_then(|x| x.as_str()) {
                                        if !models.contains(&value.to_string()) {
                                            models.push(value.to_string());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                for (_, val) in map {
                    stack.push(val);
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    stack.push(item);
                }
            }
            _ => {}
        }
    }
    // also handle config_options serialized with camelCase choices / groups
    models
}

pub fn _dummy_capabilities() -> AgentCapabilities {
    AgentCapabilities::new()
}
