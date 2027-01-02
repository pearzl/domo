use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    AgentCapabilities, AuthMethod, AuthMethodId, AuthenticateRequest, ContentBlock, ContentChunk,
    InitializeRequest, LoadSessionRequest, McpServer, McpServerStdio, NewSessionRequest,
    PermissionOptionKind, PromptRequest, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionNotification, SessionUpdate,
    SetSessionConfigOptionRequest, TextContent,
};
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::{Agent, ByteStreams, Client, ErrorCode};
use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};
use tokio_util::sync::CancellationToken;

use crate::discovery;
use crate::models::AgentProfile;

mod codex;
use codex::{probe_codex, run_codex_turn};

fn proto_err(msg: String) -> agent_client_protocol::Error {
    agent_client_protocol::Error::internal_error().data(serde_json::json!(msg))
}

fn is_auth_error(error: &agent_client_protocol::Error) -> bool {
    if error.code == ErrorCode::AUTH_REQUIRED {
        return true;
    }
    let text = format!(
        "{} {}",
        error.message,
        error
            .data
            .as_ref()
            .map(|value| value.to_string())
            .unwrap_or_default()
    )
    .to_lowercase();
    [
        "authentication required",
        "authorization required",
        "provider authorization",
        "unauthenticated",
        "unauthorized",
        "not logged in",
        "not logged into",
        "需要登录",
        "需要授权",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

fn is_antigravity_program(program: &str) -> bool {
    let name = Path::new(program)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(program)
        .to_ascii_lowercase();
    name == "agy" || name.contains("antigravity")
}

fn auth_method_ids(methods: &[AuthMethod]) -> Vec<String> {
    methods
        .iter()
        .filter_map(|method| match method {
            AuthMethod::Agent(agent) => Some(agent.id.0.to_string()),
            _ => None,
        })
        .collect()
}

fn preferred_auth_method(methods: &[String], program: &str) -> Option<String> {
    if is_antigravity_program(program) {
        if let Some(method) = methods.iter().find(|m| m.as_str() == "oauth-personal") {
            return Some(method.clone());
        }
    }
    if std::env::var("GEMINI_API_KEY")
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
    {
        if let Some(method) = methods.iter().find(|m| m.as_str() == "gemini-api-key") {
            return Some(method.clone());
        }
    }
    methods
        .iter()
        .find(|m| matches!(m.as_str(), "oauth-personal" | "oauth" | "google"))
        .or_else(|| methods.first())
        .cloned()
}

fn auth_error_hint(program: &str) -> &'static str {
    if is_antigravity_program(program) {
        "（请在终端运行 agy login 或 agy acp --login 完成登录，并确认与 DOMO 使用同一系统用户后重试）"
    } else {
        ""
    }
}

async fn authenticate_agent(
    connection: &ConnectionTo<Agent>,
    method: &str,
) -> Result<(), String> {
    let request = AuthenticateRequest::new(AuthMethodId::new(method.to_string()));
    match tokio::time::timeout(
        Duration::from_secs(20),
        connection.send_request(request).block_task(),
    )
    .await
    {
        Ok(Ok(_)) => {
            tracing::info!(auth_method = method, "ACP authenticate 成功");
            Ok(())
        }
        Ok(Err(error)) => Err(format!("{error}")),
        Err(_) => Err("超时".to_string()),
    }
}

async fn create_acp_session(
    connection: &ConnectionTo<Agent>,
    cwd: &Path,
    mcp_servers: &[McpServer],
    auth_methods: &[String],
    program: &str,
    auth_attempted: &mut bool,
) -> Result<String, agent_client_protocol::Error> {
    let new_session = || {
        NewSessionRequest::new(cwd).mcp_servers(mcp_servers.to_vec())
    };
    match connection
        .send_request(new_session())
        .block_task()
        .await
    {
        Ok(response) => Ok(response.session_id.to_string()),
        Err(error) if !*auth_attempted && is_auth_error(&error) => {
            *auth_attempted = true;
            let Some(method) = preferred_auth_method(auth_methods, program) else {
                return Err(error);
            };
            match authenticate_agent(connection, &method).await {
                Ok(()) => connection
                    .send_request(new_session())
                    .block_task()
                    .await
                    .map(|response| response.session_id.to_string()),
                Err(auth_error) => {
                    tracing::warn!(
                        auth_method = method.as_str(),
                        error = %auth_error,
                        "ACP authenticate 失败，保留原始会话错误"
                    );
                    Err(error)
                }
            }
        }
        Err(error) => Err(error),
    }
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
pub(super) async fn kill_child_tree(child: &mut tokio::process::Child) {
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
    /// Agent 产生新的消息/思考/工具/交互输出时回调（用于项目级无进展计时）。
    pub on_activity: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(Debug, Clone, Default)]
pub struct TurnOutcome {
    pub session_id: Option<String>,
    pub output: String,
    pub thoughts: String,
    pub tool_calls: Vec<Value>,
    pub error: Option<String>,
    pub cancelled: bool,
}

#[derive(Default)]
struct Collector {
    output: String,
    thoughts: String,
    tool_calls: Vec<Value>,
    session_id: Option<String>,
    reported_error: Option<String>,
}

fn content_text(block: &ContentBlock) -> Option<String> {
    match block {
        ContentBlock::Text(t) => Some(t.text.clone()),
        _ => None,
    }
}

pub async fn run_turn(spec: TurnSpec, cancel: CancellationToken) -> TurnOutcome {
    let protocol = spec.protocol.trim().to_ascii_lowercase();
    if protocol == "codex_exec" || protocol == "codex" {
        return run_codex_turn(spec, cancel).await;
    }
    match run_turn_inner(spec, cancel).await {
        Ok(outcome) => outcome,
        Err(error) => TurnOutcome {
            error: Some(format!("{error:#}")),
            ..Default::default()
        },
    }
}

async fn run_turn_inner(spec: TurnSpec, cancel: CancellationToken) -> Result<TurnOutcome> {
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
    let notif_cb = callbacks.clone();
    let perm_cb = callbacks.clone();
    // 轮次边界（H1）：load_session 会通过 session/update 回放历史会话消息；
    // 只有本轮 PromptRequest 发出后的通知才属于本轮输出/思考/工具调用。
    let prompt_started = Arc::new(AtomicBool::new(false));
    let prompt_started_notif = prompt_started.clone();

    let client = Client
        .v1()
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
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
                if let Some(cb) = &notif_cb {
                    if let Some(f) = &cb.on_activity {
                        f();
                    }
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
                if let Some(cb) = &perm_cb {
                    if let Some(f) = &cb.on_activity {
                        f();
                    }
                }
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
                let can_load_session = init.agent_capabilities.load_session;
                let auth_methods = auth_method_ids(&init.auth_methods);
                let mut auth_attempted = false;
                let mut loaded = false;
                let mut session_id = if let Some(prev) = spec
                    .session_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                {
                    if can_load_session {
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
                                create_acp_session(
                                    &connection,
                                    &spec.cwd,
                                    &mcp_servers,
                                    &auth_methods,
                                    &spec.program,
                                    &mut auth_attempted,
                                )
                                .await
                                .map_err(|e| {
                                    proto_err(format!(
                                        "ACP 创建会话失败: {e}{}",
                                        if is_auth_error(&e) {
                                            auth_error_hint(&spec.program)
                                        } else {
                                            ""
                                        }
                                    ))
                                })?
                            }
                        }
                    } else {
                        create_acp_session(
                            &connection,
                            &spec.cwd,
                            &mcp_servers,
                            &auth_methods,
                            &spec.program,
                            &mut auth_attempted,
                        )
                        .await
                        .map_err(|e| {
                            proto_err(format!(
                                "ACP 创建会话失败: {e}{}",
                                if is_auth_error(&e) {
                                    auth_error_hint(&spec.program)
                                } else {
                                    ""
                                }
                            ))
                        })?
                    }
                } else {
                    create_acp_session(
                        &connection,
                        &spec.cwd,
                        &mcp_servers,
                        &auth_methods,
                        &spec.program,
                        &mut auth_attempted,
                    )
                    .await
                    .map_err(|e| {
                        proto_err(format!(
                            "ACP 创建会话失败: {e}{}",
                            if is_auth_error(&e) {
                                auth_error_hint(&spec.program)
                            } else {
                                ""
                            }
                        ))
                    })?
                };
                {
                    let mut c = collector.lock().unwrap();
                    c.session_id = Some(session_id.clone());
                }
                // 将 DOMO 中配置的模型应用到支持 session/set_config_option 的 ACP Agent（如 OpenCode）。
                let model = spec.model.trim();
                let apply_model = |session: &str| {
                    SetSessionConfigOptionRequest::new(session.to_string(), "model", model)
                };
                if !model.is_empty() && model != "domo-mock" && model != "default" {
                    let _ = connection
                        .send_request(apply_model(&session_id))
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
                let send_prompt = |session: &str| {
                    connection.send_request(PromptRequest::new(
                        session.to_string(),
                        vec![ContentBlock::Text(TextContent::new(prompt_text.clone()))],
                    ))
                };
                let mut prompt_result = send_prompt(&session_id).block_task().await;
                if let Err(error) = &prompt_result {
                    if is_auth_error(error) && !auth_attempted {
                        auth_attempted = true;
                        if let Some(method) =
                            preferred_auth_method(&auth_methods, &spec.program)
                        {
                            match authenticate_agent(&connection, &method).await {
                                Ok(()) => {
                                    // 鉴权成功后在新会话上重试，避免沿用鉴权前创建的会话状态。
                                    match create_acp_session(
                                        &connection,
                                        &spec.cwd,
                                        &mcp_servers,
                                        &auth_methods,
                                        &spec.program,
                                        &mut auth_attempted,
                                    )
                                    .await
                                    {
                                        Ok(new_session) => {
                                            session_id = new_session;
                                            collector.lock().unwrap().session_id =
                                                Some(session_id.clone());
                                            if !model.is_empty()
                                                && model != "domo-mock"
                                                && model != "default"
                                            {
                                                let _ = connection
                                                    .send_request(apply_model(&session_id))
                                                    .block_task()
                                                    .await;
                                            }
                                            {
                                                let mut c = collector.lock().unwrap();
                                                c.output.clear();
                                                c.thoughts.clear();
                                                c.tool_calls.clear();
                                            }
                                            prompt_result =
                                                send_prompt(&session_id).block_task().await;
                                        }
                                        Err(create_error) => {
                                            tracing::warn!(
                                                error = %create_error,
                                                "ACP 鉴权后重建会话失败，尝试原会话重试"
                                            );
                                            prompt_result =
                                                send_prompt(&session_id).block_task().await;
                                        }
                                    }
                                }
                                Err(auth_error) => {
                                    tracing::warn!(
                                        auth_method = method.as_str(),
                                        error = %auth_error,
                                        "ACP prompt 鉴权失败后 authenticate 未成功"
                                    );
                                }
                            }
                        }
                    }
                }
                if let Err(error) = prompt_result {
                    let hint = if is_auth_error(&error) {
                        auth_error_hint(&spec.program)
                    } else {
                        ""
                    };
                    collector.lock().unwrap().reported_error =
                        Some(format!("ACP prompt 失败: {error}{hint}"));
                }
                let _ = loaded;
                Ok::<(), agent_client_protocol::Error>(())
            }
        },
    );

    tokio::pin!(connection);
    let cancelled = tokio::select! {
        _ = cancel.cancelled() => true,
        result = &mut connection => {
            if let Err(error) = result {
                collector.lock().unwrap().reported_error =
                    Some(format!("ACP 会话错误: {error}"));
            }
            false
        }
    };

    if cancelled {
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
    let mut error = if cancelled { None } else { reported_error };
    if error.is_none() && !stderr_text.trim().is_empty() && output.trim().is_empty() && !cancelled {
        error = Some(format!("Agent 无输出。stderr: {}", stderr_text.chars().take(500).collect::<String>()));
    }
    Ok(TurnOutcome {
        session_id,
        output,
        thoughts,
        tool_calls,
        error,
        cancelled,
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
                "models": []
            }),
        };
    }
    let result = tokio::time::timeout(timeout, probe_inner(profile, cwd)).await;
    match result {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => json!({
            "status": "error",
            "status_message": format!("{error:#}"),
            "models": []
        }),
        Err(_) => json!({
            "status": "error",
            "status_message": "探测超时",
            "models": []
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
            Ok(json!({
                "status": "ok",
                "status_message": "握手成功，Agent 可用",
                "models": models,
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
