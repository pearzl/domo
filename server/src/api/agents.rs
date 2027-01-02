use axum::extract::{Path, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::{ok, ApiError, ApiResult};
use crate::collab;
use crate::models::{model_list, new_id, now, AgentProfile};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct AgentInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub command: Option<String>,
    pub args: Option<Value>,
    pub env: Option<Value>,
    pub default_model: Option<String>,
    pub disabled_models: Option<Value>,
    pub protocol: Option<String>,
}

fn normalize_protocol(value: Option<&str>, fallback: &str) -> String {
    match value.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("codex_exec") | Some("codex") => "codex_exec".to_string(),
        Some("acp") | Some("") => "acp".to_string(),
        Some(other) => other.to_string(),
        None => fallback.to_string(),
    }
}

fn normalize_args(value: &Value) -> Value {
    let mut out: Vec<String> = Vec::new();
    match value {
        Value::Array(items) => {
            for item in items {
                if let Some(s) = item.as_str() {
                    if !s.trim().is_empty() {
                        out.push(s.to_string());
                    }
                } else if !item.is_null() {
                    out.push(item.to_string());
                }
            }
        }
        Value::String(text) => {
            for line in text.lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
            }
        }
        _ => {}
    }
    json!(out)
}

fn normalize_env(value: &Value) -> Value {
    let mut map = Map::new();
    match value {
        Value::Object(obj) => {
            for (k, v) in obj {
                let key = k.trim();
                if key.is_empty() {
                    continue;
                }
                let val = v
                    .as_str()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| v.to_string());
                map.insert(key.to_string(), Value::String(val));
            }
        }
        Value::String(text) => {
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = trimmed.split_once('=') {
                    let key = k.trim();
                    if !key.is_empty() {
                        map.insert(key.to_string(), Value::String(v.trim().to_string()));
                    }
                }
            }
        }
        _ => {}
    }
    Value::Object(map)
}

pub async fn list_agents(State(state): State<AppState>) -> ApiResult {
    let agents = sqlx::query_as::<_, AgentProfile>(
        "SELECT * FROM agent_profiles ORDER BY is_builtin DESC, created_at ASC",
    )
    .fetch_all(state.db())
    .await
    .map_err(ApiError::from)?;
    ok(json!({ "agents": agents }))
}

pub async fn create_agent(
    State(state): State<AppState>,
    Json(input): Json<AgentInput>,
) -> ApiResult {
    let name = input.name.unwrap_or_default().trim().to_string();
    if name.is_empty() {
        return Err(ApiError::bad("Agent 名称不能为空"));
    }
    let command = input.command.unwrap_or_default().trim().to_string();
    if command.is_empty() {
        return Err(ApiError::bad("启动命令不能为空"));
    }
    let id = new_id("agent");
    let ts = now();
    let args = normalize_args(&input.args.unwrap_or_else(|| json!([])));
    let env = normalize_env(&input.env.unwrap_or_else(|| json!({})));
    let default_model = input.default_model.unwrap_or_default().trim().to_string();
    let disabled_models = model_list(&input.disabled_models.unwrap_or_else(|| json!([])));
    let protocol = normalize_protocol(input.protocol.as_deref(), "acp");
    sqlx::query(
        "INSERT INTO agent_profiles (id, name, description, command, args, env, default_model, models, disabled_models, status, status_message, capabilities, last_checked_at, is_builtin, protocol, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, '[]', ?, 'unknown', '尚未检测', '{}', NULL, 0, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&name)
    .bind(input.description.unwrap_or_default())
    .bind(&command)
    .bind(args.to_string())
    .bind(env.to_string())
    .bind(&default_model)
    .bind(json!(disabled_models))
    .bind(&protocol)
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await
    .map_err(ApiError::from)?;
    let agent = fetch_agent(&state, &id).await?;
    ok(json!({ "agent": agent }))
}

async fn fetch_agent(state: &AppState, id: &str) -> Result<AgentProfile, ApiError> {
    sqlx::query_as::<_, AgentProfile>("SELECT * FROM agent_profiles WHERE id = ?")
        .bind(id)
        .fetch_one(state.db())
        .await
        .map_err(|_| ApiError::not_found("Agent 配置不存在"))
}

pub async fn update_agent(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<AgentInput>,
) -> ApiResult {
    let existing = fetch_agent(&state, &id).await?;
    let name = match input.name {
        Some(v) if !v.trim().is_empty() => v.trim().to_string(),
        Some(_) => return Err(ApiError::bad("Agent 名称不能为空")),
        None => existing.name.clone(),
    };
    let command = match input.command {
        Some(v) => {
            let c = v.trim().to_string();
            if c.is_empty() {
                return Err(ApiError::bad("启动命令不能为空"));
            }
            if existing.is_builtin && c != existing.command {
                return Err(ApiError::bad("内置 Agent 的启动命令不可修改"));
            }
            c
        }
        None => existing.command.clone(),
    };
    let args = match input.args {
        Some(v) => normalize_args(&v),
        None => existing.args.clone(),
    };
    let env = match input.env {
        Some(v) => normalize_env(&v),
        None => existing.env.clone(),
    };
    let detected_models = existing.detected_models();
    let mut disabled_models = match input.disabled_models {
        Some(v) => {
            let list = model_list(&v);
            if detected_models.is_empty() {
                list
            } else {
                list.into_iter()
                    .filter(|m| detected_models.iter().any(|d| d == m))
                    .collect()
            }
        }
        None => existing.disabled_models(),
    };
    if !detected_models.is_empty()
        && detected_models
            .iter()
            .all(|m| disabled_models.iter().any(|d| d == m))
    {
        return Err(ApiError::bad("至少保留一个启用的模型"));
    }
    let explicit_default = input.default_model.map(|v| v.trim().to_string());
    let mut default_model = match &explicit_default {
        Some(v) => v.clone(),
        None => existing.default_model.clone(),
    };
    if !default_model.is_empty() && disabled_models.iter().any(|m| m == &default_model) {
        let default_changed = explicit_default
            .as_deref()
            .is_some_and(|v| v != existing.default_model.trim());
        if default_changed {
            return Err(ApiError::bad(format!(
                "模型「{}」已禁用，无法设为默认模型",
                default_model
            )));
        }
        // 当前默认模型被禁用时自动回落到首个启用模型。
        default_model = detected_models
            .iter()
            .find(|m| !disabled_models.iter().any(|d| *d == **m))
            .cloned()
            .unwrap_or_default();
    }
    disabled_models.sort_by_key(|m| {
        detected_models
            .iter()
            .position(|d| d == m)
            .unwrap_or(usize::MAX)
    });
    let description = input.description.unwrap_or(existing.description.clone());
    let protocol = normalize_protocol(input.protocol.as_deref(), &existing.protocol);
    let config_changed = command != existing.command
        || args != existing.args
        || env != existing.env
        || protocol != existing.protocol;
    let status = if config_changed && !existing.is_builtin {
        "unknown".to_string()
    } else {
        existing.status.clone()
    };
    let status_message = if config_changed && !existing.is_builtin {
        "配置已变更，请重新检测".to_string()
    } else {
        existing.status_message.clone()
    };
    let ts = now();
    sqlx::query(
        "UPDATE agent_profiles SET name = ?, description = ?, command = ?, args = ?, env = ?, default_model = ?, disabled_models = ?, protocol = ?, status = ?, status_message = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&name)
    .bind(&description)
    .bind(&command)
    .bind(args.to_string())
    .bind(env.to_string())
    .bind(&default_model)
    .bind(json!(disabled_models))
    .bind(&protocol)
    .bind(&status)
    .bind(&status_message)
    .bind(&ts)
    .bind(&id)
    .execute(state.db())
    .await
    .map_err(ApiError::from)?;
    let agent = fetch_agent(&state, &id).await?;
    state.broadcast(None, "agent", json!({ "agent_id": id }));
    ok(json!({ "agent": agent }))
}

pub async fn delete_agent(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let existing = fetch_agent(&state, &id).await?;
    if existing.is_builtin {
        return Err(ApiError::bad("内置 Agent 不可删除"));
    }
    let quota_refs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM quotas WHERE agent_profile_id = ?")
        .bind(&id)
        .fetch_one(state.db())
        .await
        .unwrap_or(0);
    if quota_refs > 0 {
        return Err(ApiError::bad(format!(
            "该 Agent 仍被 {quota_refs} 条额度配置引用，请先删除相关额度后再删除 Agent"
        )));
    }
    sqlx::query("UPDATE team_roles SET agent_profile_id = NULL WHERE agent_profile_id = ?")
        .bind(&id)
        .execute(state.db())
        .await
        .map_err(ApiError::from)?;
    sqlx::query("UPDATE project_members SET agent_profile_id = NULL WHERE agent_profile_id = ?")
        .bind(&id)
        .execute(state.db())
        .await
        .map_err(ApiError::from)?;
    sqlx::query("DELETE FROM agent_profiles WHERE id = ?")
        .bind(&id)
        .execute(state.db())
        .await
        .map_err(ApiError::from)?;
    state.broadcast(None, "agent", json!({ "agent_id": id, "deleted": true }));
    ok(json!({ "ok": true }))
}

#[derive(Debug, Deserialize, Default)]
pub struct ProbeInput {
    #[serde(default)]
    pub confirm: Option<bool>,
}

fn is_discovered_profile(profile: &AgentProfile) -> bool {
    if profile.is_builtin {
        return true;
    }
    let caps = profile.capabilities.as_object();
    let auto = caps
        .and_then(|c| c.get("auto_discovered"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let preset = caps
        .and_then(|c| c.get("preset_key"))
        .and_then(|v| v.as_str())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    auto || preset
}

pub async fn probe_agent(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ProbeInput>,
) -> ApiResult {
    let existing = fetch_agent(&state, &id).await?;
    if !is_discovered_profile(&existing) && input.confirm != Some(true) {
        return Err(ApiError::bad(
            "该 Agent 为手动配置，探测会执行其启动命令；请在页面点击「检测」确认，或传入 confirm=true 后重试",
        ));
    }
    let cwd = state.inner.data_dir.clone();
    let agent = crate::discovery::probe_and_update(state.db(), &id, &cwd)
        .await
        .map_err(|e| ApiError::bad(format!("检测失败：{e:#}")))?;
    collab::emit_event(
        &state,
        None,
        None,
        "agent.probed",
        &format!("检测 Agent「{}」：{}", agent.name, if agent.status == "ok" { "可用" } else { "失败" }),
        json!({ "agent_id": id, "status": agent.status }),
    )
    .await;
    state.broadcast(None, "agent", json!({ "agent_id": id }));
    ok(json!({ "agent": agent }))
}

#[derive(Debug, Deserialize)]
pub struct ImportDiscoveredInput {
    #[serde(default)]
    pub preset_key: Option<String>,
    #[serde(default)]
    pub preset_keys: Option<Vec<String>>,
    #[serde(default)]
    pub all: Option<bool>,
}

pub async fn discover_agents(State(state): State<AppState>) -> ApiResult {
    let candidates = crate::discovery::discover(state.db())
        .await
        .map_err(|e| ApiError::bad(format!("扫描本机 Agent 失败：{e:#}")))?;

    ok(json!({ "candidates": candidates, "agents": list_agents_inner(&state).await? }))
}

async fn list_agents_inner(state: &AppState) -> Result<Vec<AgentProfile>, ApiError> {
    sqlx::query_as::<_, AgentProfile>(
        "SELECT * FROM agent_profiles ORDER BY created_at ASC, id ASC",
    )
    .fetch_all(state.db())
    .await
    .map_err(ApiError::from)
}

pub async fn import_discovered(
    State(state): State<AppState>,
    Json(input): Json<ImportDiscoveredInput>,
) -> ApiResult {
    let keys: Option<Vec<String>> = if input.all.unwrap_or(false) {
        None
    } else if let Some(list) = input.preset_keys.filter(|l| !l.is_empty()) {
        Some(list)
    } else if let Some(key) = input.preset_key.filter(|k| !k.trim().is_empty()) {
        Some(vec![key])
    } else {
        return Err(ApiError::bad("请指定要添加的 Agent，或选择全部添加"));
    };
    let created = crate::discovery::import_detected(state.db(), keys, None)
        .await
        .map_err(|e| ApiError::bad(format!("添加本机 Agent 失败：{e:#}")))?;
    let ids: Vec<String> = created.iter().map(|a| a.id.clone()).collect();
    if !ids.is_empty() {
        state.broadcast(None, "agent", json!({ "imported": ids.len(), "probing": true }));
        let bg_state = state.clone();
        tokio::spawn(async move {
            crate::discovery::probe_profiles(bg_state, ids).await;
        });
    }
    let agents = list_agents_inner(&state).await?;
    ok(json!({ "created": created, "agents": agents }))
}
