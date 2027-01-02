//! 全局个人助理 Domo：独立于任何团队，能查看所有团队/角色/Agent/项目并操作它们。
//! 通过真实 Agent 运行时执行，开放全局 MCP 工具（global-mcp-stdio）供 Domo 读写团队配置。

use std::path::PathBuf;
use std::time::Instant;

use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use crate::agents::{self, TurnSpec};
use crate::api::{ok, ApiError, ApiResult};
use crate::collab;
use crate::prompts;
use crate::models::{new_id, now, AgentProfile, Memory, Project, Team, TeamRole};
use crate::state::AppState;

const HISTORY_LIMIT: i64 = 12;

#[derive(Debug, Deserialize)]
pub struct DomoChatInput {
    pub message: Option<String>,
    pub mode: Option<String>,
    pub context: Option<Value>,
}

fn parse_json_text(text: &str, fallback: Value) -> Value {
    serde_json::from_str(text).unwrap_or(fallback)
}

fn messages_from_rows(rows: Vec<(String, String, String, String, String, String)>) -> Vec<Value> {
    rows.into_iter()
        .map(|(id, role, content, draft, meta, created_at)| {
            json!({
                "id": id,
                "role": role,
                "content": content,
                "draft": parse_json_text(&draft, json!({})),
                "meta": parse_json_text(&meta, json!({})),
                "created_at": created_at,
            })
        })
        .collect()
}

pub async fn list_messages(State(state): State<AppState>) -> ApiResult {
    let rows: Vec<(String, String, String, String, String, String)> = sqlx::query_as(
        "SELECT id, role, content, draft, meta, created_at FROM (
             SELECT id, role, content, draft, meta, created_at, rowid AS rid FROM domo_messages ORDER BY rowid DESC LIMIT 300
         ) ORDER BY rid ASC",
    )
    .fetch_all(state.db())
    .await?;
    ok(json!({ "messages": messages_from_rows(rows) }))
}

pub async fn clear_messages(State(state): State<AppState>) -> ApiResult {
    sqlx::query("DELETE FROM domo_messages")
        .execute(state.db())
        .await?;
    state.broadcast(None, "domo", json!({ "phase": "cleared" }));
    ok(json!({ "ok": true }))
}

fn is_pending_meta(meta: &Value) -> bool {
    meta.get("pending")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

async fn abort_pending_turn(state: &AppState, user_id: &str, assistant_id: &str, reason: &str) {
    let _ = sqlx::query("DELETE FROM domo_messages WHERE id IN (?, ?)")
        .bind(user_id)
        .bind(assistant_id)
        .execute(state.db())
        .await;
    state.broadcast(
        None,
        "domo",
        json!({
            "phase": "error",
            "error": reason,
            "user_message_id": user_id,
            "message_id": assistant_id,
        }),
    );
}

async fn has_pending_turn(state: &AppState) -> Result<bool, ApiError> {
    let metas: Vec<String> = sqlx::query_scalar(
        "SELECT meta FROM domo_messages WHERE role = 'assistant' ORDER BY rowid DESC LIMIT 20",
    )
    .fetch_all(state.db())
    .await?;
    Ok(metas
        .iter()
        .any(|raw| is_pending_meta(&parse_json_text(raw, json!({})))))
}

/// 服务启动时收敛上次进程异常退出遗留的 pending 占位回复，避免页面一直显示正在思考。
pub async fn recover_interrupted_turns(state: &AppState) -> Result<(), sqlx::Error> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, meta FROM domo_messages WHERE role = 'assistant'",
    )
    .fetch_all(state.db())
    .await?;
    for (id, raw) in rows {
        let mut meta = parse_json_text(&raw, json!({}));
        if !is_pending_meta(&meta) {
            continue;
        }
        if let Some(obj) = meta.as_object_mut() {
            obj.remove("pending");
            obj.insert("interrupted".to_string(), json!(true));
        }
        sqlx::query("UPDATE domo_messages SET content = ?, meta = ? WHERE id = ?")
            .bind("（本轮回复因服务中断未完成，请重新发送。）")
            .bind(meta.to_string())
            .bind(id)
            .execute(state.db())
            .await?;
    }
    Ok(())
}

async fn build_world(state: &AppState) -> Result<(Vec<Value>, Vec<Value>, Vec<Value>, Vec<Value>), ApiError> {
    let teams = sqlx::query_as::<_, Team>("SELECT * FROM teams ORDER BY created_at ASC")
        .fetch_all(state.db())
        .await?;
    let mut teams_json = Vec::new();
    for team in &teams {
        let roles = sqlx::query_as::<_, TeamRole>(
            "SELECT * FROM team_roles WHERE team_id = ? ORDER BY sort_order ASC, rowid ASC",
        )
        .bind(&team.id)
        .fetch_all(state.db())
        .await?;
        teams_json.push(json!({
            "id": team.id,
            "name": team.name,
            "description": team.description,
            "revision": team.revision,
            "conventions": team.conventions,
            "knowledge": team.knowledge,
            "roles": roles.iter().map(|r| json!({
                "id": r.id,
                "role_key": r.role_key,
                "kind": r.kind,
                "name": r.name,
                "title": r.title,
                "description": r.description,
                "responsibilities": r.responsibilities,
                "working_style": r.working_style,
                "agent_profile_id": r.agent_profile_id,
                "model": r.model,
                "skills": r.skills,
                "mcp": r.mcp,
                "knowledge": r.knowledge,
            })).collect::<Vec<_>>(),
        }));
    }

    let profiles = sqlx::query_as::<_, AgentProfile>(
        "SELECT * FROM agent_profiles ORDER BY rowid ASC",
    )
    .fetch_all(state.db())
    .await?;
    let agents_json: Vec<Value> = profiles
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "description": p.description,
                "status": p.status,
                "status_message": p.status_message,
                "default_model": p.effective_default_model(),
                "models": p.enabled_models(),
                "disabled_models": p.disabled_models(),
                "protocol": p.protocol,
            })
        })
        .collect();

    let projects = sqlx::query_as::<_, Project>(
        "SELECT * FROM projects ORDER BY last_activity_at DESC, rowid DESC",
    )
    .fetch_all(state.db())
    .await?;
    let projects_json: Vec<Value> = projects
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "goal": p.goal,
                "status": p.status,
                "team_id": p.team_id,
                "team_name": p.team_name,
                "workspace_path": p.workspace_path,
                "created_at": p.created_at,
                "last_activity_at": p.last_activity_at,
            })
        })
        .collect();

    // 全局 Domo 只读取跨项目用户偏好与自己私有的 domo 运营记忆；
    // 项目/团队记忆不会进入全局上下文，反之 domo 记忆也不会注入项目团队。
    let memories = sqlx::query_as::<_, Memory>(
        "SELECT * FROM memories WHERE scope IN ('user', 'domo') AND status = 'active' \
         ORDER BY CASE scope WHEN 'domo' THEN 0 ELSE 1 END, pinned DESC, updated_at DESC LIMIT 80",
    )
    .fetch_all(state.db())
    .await?;
    let (memories_json, _, _) = crate::collab::select_memory_injection(&memories, 20, 3600);

    Ok((teams_json, agents_json, projects_json, memories_json))
}

fn find_json_objects(text: &str) -> Vec<Value> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            let mut depth = 0i32;
            let mut in_str = false;
            let mut esc = false;
            let start = i;
            let mut j = start;
            while j < chars.len() {
                let c = chars[j];
                if in_str {
                    if esc {
                        esc = false;
                    } else if c == '\\' {
                        esc = true;
                    } else if c == '"' {
                        in_str = false;
                    }
                } else if c == '"' {
                    in_str = true;
                } else if c == '{' {
                    depth += 1;
                } else if c == '}' {
                    depth -= 1;
                    if depth == 0 {
                        let s: String = chars[start..=j].iter().collect();
                        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&s) {
                            out.push(Value::Object(map));
                            i = j;
                        }
                        break;
                    }
                }
                j += 1;
            }
        }
        i += 1;
    }
    out
}

/// 解析 Domo 的最终输出：优先解析约定的 JSON（含 reply / project_draft），失败时降级为纯文本回复。
fn parse_domo_output(output: &str) -> (String, Option<Value>) {
    let raw = output.trim();
    let mut candidates: Vec<Value> = Vec::new();
    if let Ok(v) = serde_json::from_str::<Value>(raw) {
        candidates.push(v);
    }
    if candidates.is_empty() {
        candidates.extend(find_json_objects(raw));
    }
    for value in &candidates {
        if let Some(obj) = value.as_object() {
            let reply = obj
                .get("reply")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let draft = obj
                .get("project_draft")
                .or_else(|| obj.get("draft"))
                .and_then(|v| v.as_object())
                .cloned();
            if !reply.is_empty() || draft.is_some() {
                let text = if reply.is_empty() {
                    raw.to_string()
                } else {
                    reply
                };
                return (text, draft.map(Value::Object));
            }
        }
    }
    (raw.to_string(), None)
}

fn sanitize_draft(raw: Value, teams: &[Value]) -> Value {
    let Some(obj) = raw.as_object() else {
        return json!({});
    };
    let mut out = Map::new();
    for key in [
        "name",
        "goal",
        "background",
        "expected_outcome",
        "constraints",
        "guardrails",
        "workspace_path",
    ] {
        if let Some(text) = obj.get(key).and_then(|v| v.as_str()) {
            let t = text.trim();
            if t.is_empty() {
                continue;
            }
            if key == "workspace_path" && !std::path::Path::new(t).is_absolute() {
                continue;
            }
            out.insert(key.to_string(), json!(t));
        }
    }
    let budget = match obj.get("budget_limit_usd") {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s
            .trim()
            .trim_start_matches('$')
            .trim_start_matches('¥')
            .trim_start_matches('￥')
            .parse::<f64>()
            .ok(),
        _ => None,
    };
    if let Some(b) = budget {
        if b.is_finite() && b > 0.0 {
            out.insert("budget_limit_usd".to_string(), json!(b));
        }
    }

    let tid = obj
        .get("team_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let tname = obj
        .get("team_name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let mut matched: Option<&Value> = None;
    if let Some(tid) = tid {
        matched = teams
            .iter()
            .find(|t| t.get("id").and_then(|v| v.as_str()) == Some(tid));
    }
    if matched.is_none() {
        if let Some(tname) = tname {
            matched = teams
                .iter()
                .find(|t| t.get("name").and_then(|v| v.as_str()) == Some(tname));
            if matched.is_none() {
                matched = teams.iter().find(|t| {
                    let n = t.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    !n.is_empty() && (n.contains(tname) || tname.contains(n))
                });
            }
        }
    }
    if let Some(team) = matched {
        if let Some(id) = team.get("id").and_then(|v| v.as_str()) {
            out.insert("team_id".to_string(), json!(id));
        }
        if let Some(name) = team.get("name").and_then(|v| v.as_str()) {
            out.insert("team_name".to_string(), json!(name));
        }
    } else if let Some(tname) = tname {
        out.insert("team_name".to_string(), json!(tname));
    }
    Value::Object(out)
}

fn compact_world(teams: &[Value], agents: &[Value], projects: &[Value], memories: &[Value]) -> Value {
    let teams_compact: Vec<Value> = teams
        .iter()
        .map(|t| {
            json!({
                "id": t["id"],
                "name": t["name"],
                "description": t["description"],
                "revision": t["revision"],
                "roles": t["roles"].as_array().map(|roles| roles.iter().map(|r| json!({
                    "role_key": r["role_key"],
                    "kind": r["kind"],
                    "name": r["name"],
                    "title": r["title"],
                    "agent_profile_id": r["agent_profile_id"],
                    "model": r["model"],
                    "skills": r["skills"],
                    "mcp": r["mcp"],
                })).collect::<Vec<_>>()).unwrap_or_default(),
            })
        })
        .collect();
    let agents_compact: Vec<Value> = agents
        .iter()
        .map(|a| {
            json!({
                "id": a["id"],
                "name": a["name"],
                "status": a["status"],
                "default_model": a["default_model"],
                "models": a["models"],
            })
        })
        .collect();
    let projects_compact: Vec<Value> = projects
        .iter()
        .map(|p| {
            json!({
                "id": p["id"],
                "name": p["name"],
                "status": p["status"],
                "team_id": p["team_id"],
                "team_name": p["team_name"],
                "goal": p["goal"],
            })
        })
        .collect();
    let user_memories: Vec<&Value> = memories
        .iter()
        .filter(|m| m.get("scope").and_then(|v| v.as_str()) == Some("user"))
        .collect();
    let domo_memories: Vec<&Value> = memories
        .iter()
        .filter(|m| m.get("scope").and_then(|v| v.as_str()) == Some("domo"))
        .collect();
    json!({
        "teams": teams_compact,
        "agents": agents_compact,
        "projects": projects_compact,
        "user_memories": user_memories,
        "domo_memories": domo_memories,
    })
}

fn build_prompt(
    mode: &str,
    message: &str,
    context: &Value,
    world: &Value,
    history: &[(String, String)],
    context_path: &str,
) -> String {
    let mut history_text = String::new();
    for (role, content) in history {
        let label = if role == "user" { "用户" } else { "Domo" };
        let clipped: String = content.chars().take(1200).collect();
        history_text.push_str(&format!("{label}：{clipped}\n"));
    }
    if history_text.trim().is_empty() {
        history_text.push_str("（暂无历史对话）\n");
    }
    let form_draft = context.get("form").cloned().unwrap_or_else(|| json!({}));
    let page = context.get("page").and_then(|v| v.as_str()).unwrap_or("");
    let world_pretty = serde_json::to_string_pretty(world).unwrap_or_else(|_| world.to_string());
    let world_clipped: String = world_pretty.chars().take(16000).collect();
    let form_text =
        serde_json::to_string_pretty(&form_draft).unwrap_or_else(|_| form_draft.to_string());
    let context_text = serde_json::to_string(context).unwrap_or_else(|_| context.to_string());
    let context_clipped: String = context_text.chars().take(4000).collect();
    let mode_hint = if mode == "project_form" {
        prompts::DOMO_MODE_PROJECT_FORM
    } else {
        prompts::DOMO_MODE_CHAT
    };
    let now_text = now();
    prompts::render(
        prompts::DOMO_SYSTEM,
        &[
            ("mode_hint", mode_hint),
            ("now", &now_text),
            ("page", if page.is_empty() { "（未提供）" } else { page }),
            ("context", &context_clipped),
            ("form", &form_text),
            ("world", &world_clipped),
            ("history", &history_text),
            ("message", message),
            ("context_path", context_path),
        ],
    )
}

pub async fn chat(State(state): State<AppState>, Json(input): Json<DomoChatInput>) -> ApiResult {
    let message = input.message.unwrap_or_default().trim().to_string();
    if message.is_empty() {
        return Err(ApiError::bad("请先输入或说出你的想法"));
    }
    if message.chars().count() > 8000 {
        return Err(ApiError::bad("内容太长了，请精简到 8000 字以内"));
    }
    let mode = input
        .mode
        .unwrap_or_default()
        .trim()
        .to_string();
    let mode = if mode.is_empty() { "chat".to_string() } else { mode };
    let context = input.context.unwrap_or_else(|| json!({}));
    if has_pending_turn(&state).await? {
        return Err(ApiError {
            status: axum::http::StatusCode::CONFLICT,
            message: "Domo 正在思考上一条消息，请稍候再发送".to_string(),
        });
    }

    // 统一走 Domo 专属配置解析（默认首个可用 Agent / 已保存 Agent + 模型），异常时不静默回退。
    let resolved = crate::domo_config::resolve_domo_config(&state).await?;
    let (profile, model) = match (resolved.state.as_str(), resolved.agent.clone()) {
        ("ok", Some(profile)) => (profile, resolved.model.clone()),
        _ => {
            return Err(ApiError {
                status: axum::http::StatusCode::CONFLICT,
                message: resolved.reason.unwrap_or_else(|| {
                    "Domo 当前配置不可用，请到「Domo 助理」页重新配置 Agent 与模型".to_string()
                }),
            })
        }
    };

    let (teams, agents, projects, memories) = build_world(&state).await?;
    let world = compact_world(&teams, &agents, &projects, &memories);

    let history_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT role, content FROM (
             SELECT role, content, rowid AS rid FROM domo_messages ORDER BY rowid DESC LIMIT ?
         ) ORDER BY rid ASC",
    )
    .bind(HISTORY_LIMIT)
    .fetch_all(state.db())
    .await?;

    let domo_dir = state.inner.data_dir.join("domo");
    let turn_dir = domo_dir.join("turns");
    let workspace = domo_dir.join("workspace");
    let _ = std::fs::create_dir_all(&turn_dir);
    let _ = std::fs::create_dir_all(&workspace);
    let context_path = turn_dir.join(format!("domo_{}.json", chrono::Utc::now().timestamp_millis()));
    let context_payload = json!({
        "domo": { "mode": mode, "page_context": context },
        "teams": teams,
        "agents": agents,
        "projects": projects,
        "user_memories": memories.iter().filter(|m| m.get("scope").and_then(|v| v.as_str()) == Some("user")).collect::<Vec<_>>(),
        "domo_memories": memories.iter().filter(|m| m.get("scope").and_then(|v| v.as_str()) == Some("domo")).collect::<Vec<_>>(),
        "history": history_rows.iter().map(|(r, c)| json!({ "role": r, "content": c })).collect::<Vec<_>>(),
        "message": message,
    });
    let _ = std::fs::write(&context_path, context_payload.to_string());

    let prompt = build_prompt(
        &mode,
        &message,
        &context,
        &world,
        &history_rows,
        &context_path.to_string_lossy(),
    );

    let api_url = std::env::var("DOMO_API_URL_INTERNAL").unwrap_or_else(|_| state.inner.base_url.clone());
    let mut spec_env: Vec<(String, String)> = Vec::new();
    if let Some(obj) = profile.env.as_object() {
        for (k, v) in obj {
            spec_env.push((k.clone(), v.as_str().unwrap_or("").to_string()));
        }
    }
    spec_env.push(("DOMO_API_URL".to_string(), api_url.clone()));
    spec_env.push((
        "DOMO_TURN_CONTEXT_FILE".to_string(),
        context_path.to_string_lossy().to_string(),
    ));
    let profile_args: Vec<String> = profile
        .args
        .as_array()
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let mcp_env = vec![
        ("DOMO_API_URL".to_string(), api_url),
        ("DOMO_LOCAL_TOKEN".to_string(), state.inner.local_token.clone()),
    ];
    let spec = TurnSpec {
        program: profile.command.clone(),
        args: profile_args,
        env: spec_env,
        cwd: workspace,
        session_id: None,
        prompt,
        model: model.clone(),
        agent_profile_id: profile.id.clone(),
        protocol: agents::profile_protocol(&profile),
        context_file: context_path.clone(),
        mcp_command: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("domo-server")),
        mcp_args: vec!["global-mcp-stdio".to_string()],
        mcp_env,
        callbacks: None,
    };

    // 先把用户消息与「思考中」占位回复落库，切换页面后重新进入仍能看到本轮对话；
    // 回复完成后再原地更新占位记录，并通过 SSE 通知前端刷新。
    let user_id = new_id("dm");
    let assistant_id = new_id("dm");
    let ts_user = now();
    let pending_meta = json!({
        "mode": mode,
        "agent": profile.name,
        "agent_profile_id": profile.id,
        "model": model,
        "pending": true,
    });
    sqlx::query(
        "INSERT INTO domo_messages (id, role, content, draft, meta, created_at) VALUES (?, 'user', ?, '{}', '{}', ?)",
    )
    .bind(&user_id)
    .bind(&message)
    .bind(&ts_user)
    .execute(state.db())
    .await?;
    if let Err(error) = sqlx::query(
        "INSERT INTO domo_messages (id, role, content, draft, meta, created_at) VALUES (?, 'assistant', '', '{}', ?, ?)",
    )
    .bind(&assistant_id)
    .bind(pending_meta.to_string())
    .bind(&ts_user)
    .execute(state.db())
    .await
    {
        let _ = sqlx::query("DELETE FROM domo_messages WHERE id = ?")
            .bind(&user_id)
            .execute(state.db())
            .await;
        return Err(error.into());
    }
    state.broadcast(
        None,
        "domo",
        json!({
            "phase": "pending",
            "user_message_id": user_id,
            "message_id": assistant_id,
        }),
    );

    let input_tokens = collab::estimate_usage_tokens(context_payload.to_string().chars().count());
    let turn_state = state.clone();
    let turn_user_id = user_id.clone();
    let turn_assistant_id = assistant_id.clone();
    let turn_ts_user = ts_user.clone();
    let handle = tokio::spawn(async move {
        let started = Instant::now();
        let outcome = agents::run_turn(spec, CancellationToken::new()).await;
        let _ = std::fs::remove_file(&context_path);
        let elapsed_ms = started.elapsed().as_millis() as i64;

        // 全局 Domo 对话补计量：source=global_domo、project_id 为空串哨兵、不更新任何项目预算；
        // 无论成功/失败/空输出均在返回前记录已发生的估算消耗。
        let output_tokens = collab::estimate_usage_tokens(
            outcome.output.chars().count() + outcome.thoughts.chars().count(),
        );
        let usage_status = if outcome.error.is_some() || outcome.output.trim().is_empty() {
            "error"
        } else {
            "ok"
        };
        let usage_result = collab::write_usage(
            &turn_state,
            collab::UsageWrite {
                project_id: "",
                member_id: None,
                member_name: "全局 Domo",
                model: &model,
                input_tokens,
                output_tokens,
                source: "global_domo",
                agent_profile_id: Some(&profile.id),
                agent_name: &profile.name,
                role_key: "",
                project_name_snapshot: "",
                status: usage_status,
                duration_ms: elapsed_ms,
                meta: json!({
                    "mode": &mode,
                    "tool_calls": outcome.tool_calls.len(),
                    "prompt_version": prompts::version(),
                }),
            },
        )
        .await;
        let (usage_id, usage_cost_usd) = match usage_result {
            Ok(written) => {
                turn_state.broadcast(
                    None,
                    "usage",
                    json!({
                        "usage_id": written.id,
                        "source": "global_domo",
                        "agent_profile_id": profile.id,
                        "cost_usd": written.cost_usd
                    }),
                );
                (Some(written.id), Some(written.cost_usd))
            }
            Err(error) => {
                tracing::warn!("写入全局 Domo 用量记录失败: {error:#}");
                (None, None)
            }
        };

        let output = outcome.output.trim().to_string();
        if output.is_empty() {
            let reason = outcome
                .error
                .clone()
                .filter(|e| !e.trim().is_empty())
                .unwrap_or_else(|| "Agent 没有返回内容".to_string());
            let reason = format!("Domo 暂时无法回应：{reason}");
            abort_pending_turn(&turn_state, &turn_user_id, &turn_assistant_id, &reason).await;
            return Err(ApiError::bad(reason));
        }

        let (reply_raw, draft_raw) = parse_domo_output(&output);
        let reply = reply_raw.trim().to_string();
        if reply.is_empty() {
            let reason = "Domo 没有给出有效回复，请再试一次".to_string();
            abort_pending_turn(&turn_state, &turn_user_id, &turn_assistant_id, &reason).await;
            return Err(ApiError::bad(reason));
        }
        let draft = draft_raw
            .map(|d| sanitize_draft(d, &teams))
            .unwrap_or_else(|| json!({}));
        let meta = json!({
            "mode": mode,
            "agent": profile.name,
            "agent_profile_id": profile.id,
            "model": model,
            "elapsed_ms": elapsed_ms,
            "tool_calls": outcome.tool_calls.len(),
            "usage_id": usage_id,
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
            "cost_usd": usage_cost_usd,
            "prompt_version": prompts::version(),
        });

        let ts_assistant = now();
        let update = sqlx::query(
            "UPDATE domo_messages SET content = ?, draft = ?, meta = ?, created_at = ? WHERE id = ?",
        )
        .bind(&reply)
        .bind(draft.to_string())
        .bind(meta.to_string())
        .bind(&ts_assistant)
        .bind(&turn_assistant_id)
        .execute(turn_state.db())
        .await;
        if let Err(error) = update {
            let reason = "保存 Domo 回复失败，请重试".to_string();
            abort_pending_turn(&turn_state, &turn_user_id, &turn_assistant_id, &reason).await;
            return Err(error.into());
        }

        turn_state.broadcast(
            None,
            "domo",
            json!({
                "phase": "done",
                "user_message_id": turn_user_id,
                "message_id": turn_assistant_id,
            }),
        );

        ok(json!({
            "reply": reply,
            "project_draft": draft,
            "message": {
                "id": turn_assistant_id,
                "role": "assistant",
                "content": reply,
                "draft": draft,
                "meta": meta,
                "created_at": ts_assistant,
            },
            "user_message": {
                "id": turn_user_id,
                "role": "user",
                "content": message,
                "draft": {},
                "meta": {},
                "created_at": turn_ts_user,
            }
        }))
    });
    match handle.await {
        Ok(result) => result,
        Err(error) => {
            tracing::error!("Domo 对话任务异常终止: {error}");
            let reason = "Domo 处理对话时发生内部错误，请重试".to_string();
            abort_pending_turn(&state, &user_id, &assistant_id, &reason).await;
            Err(ApiError {
                status: axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                message: reason,
            })
        }
    }
}
