use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use agent_client_protocol::v1::schema::{
    ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent, ToolCall,
    ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields, ToolKind,
};
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

use super::{command_for, kill_child_tree, TurnOutcome, TurnSpec};
use crate::models::AgentProfile;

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

pub(super) async fn run_codex_turn(spec: TurnSpec, cancel: CancellationToken) -> TurnOutcome {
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

    let cancelled = {
        let state_ref = &mut state;
        let spec_ref = &spec;
        let run = async move {
            if let Some(stdout) = stdout {
                let mut lines = BufReader::new(stdout).lines();
                loop {
                    match lines.next_line().await {
                        Ok(Some(line)) => {
                            if let Some(cb) = &spec_ref.callbacks {
                                if let Some(f) = &cb.on_activity {
                                    f();
                                }
                            }
                            process_codex_line(&line, spec_ref, state_ref);
                        }
                        Ok(None) => break,
                        Err(_) => break,
                    }
                }
            }
        };
        tokio::pin!(run);
        tokio::select! {
            _ = cancel.cancelled() => true,
            _ = &mut run => false,
        }
    };

    if cancelled {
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
    if cancelled {
        outcome.cancelled = true;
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

pub(super) async fn probe_codex(profile: &AgentProfile, cwd: PathBuf) -> Value {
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

