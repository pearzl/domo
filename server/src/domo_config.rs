//! 全局个人助理 Domo 的 Agent / 模型配置：持久化、统一生效解析与 API。
//!
//! 配置保存在 `settings` 表的 `domo.agent_config` 键（单条全局配置，JSON）：
//! `{"agent_profile_id":"agent_xxx","model":"","updated_at":"..."}`
//! `model` 为空字符串表示「跟随 Agent 默认」。
//! 所有读取入口（GET /api/domo/config、/api/domo/chat）都走 `resolve_domo_config`，
//! 保证默认回退、Agent 不可用、模型失效、无可用 Agent 等状态口径一致且不静默切换。

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::api::{ok, ApiError, ApiResult};
use crate::models::{now, AgentProfile};
use crate::state::AppState;

pub const SETTINGS_KEY: &str = "domo.agent_config";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedDomoConfig {
    pub agent_profile_id: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct ResolvedDomoConfig {
    /// ok | agent_unavailable | model_unavailable | no_agent
    pub state: String,
    /// default | saved
    pub source: String,
    pub agent: Option<AgentProfile>,
    /// 实际传给 Agent 的模型（空字符串表示沿用 Agent 自身默认 / 未上报模型）
    pub model: String,
    /// default | explicit | unreported | unavailable
    pub model_mode: String,
    pub model_unreported: bool,
    /// Agent 默认模型（default_model，空则 models[0]；可能为空字符串）
    pub default_model: String,
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DomoConfigInput {
    pub agent_profile_id: Option<String>,
    pub model: Option<String>,
}

fn conflict(message: impl Into<String>) -> ApiError {
    ApiError {
        status: StatusCode::CONFLICT,
        message: message.into(),
    }
}

fn normalize_models(profile: &AgentProfile) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(arr) = profile.models.as_array() {
        for value in arr {
            let Some(raw) = value.as_str() else { continue };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !out.iter().any(|m| m == trimmed) {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

fn default_model_for(profile: &AgentProfile, models: &[String]) -> String {
    let dm = profile.default_model.trim();
    if !dm.is_empty() {
        dm.to_string()
    } else {
        models.first().cloned().unwrap_or_default()
    }
}

async fn read_saved(state: &AppState) -> Result<Option<SavedDomoConfig>, ApiError> {
    let raw: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
        .bind(SETTINGS_KEY)
        .fetch_optional(state.db())
        .await?;
    let Some(raw) = raw else { return Ok(None) };
    match serde_json::from_str::<SavedDomoConfig>(&raw) {
        Ok(mut saved) => {
            saved.agent_profile_id = saved.agent_profile_id.trim().to_string();
            saved.model = saved.model.trim().to_string();
            if saved.agent_profile_id.is_empty() {
                Ok(None)
            } else {
                Ok(Some(saved))
            }
        }
        Err(error) => {
            tracing::warn!("忽略无法解析的 Domo 配置（{SETTINGS_KEY}）: {error}");
            Ok(None)
        }
    }
}

async fn write_saved(state: &AppState, saved: &SavedDomoConfig) -> Result<(), ApiError> {
    let value = serde_json::to_string(saved)
        .map_err(|error| ApiError::bad(format!("保存 Domo 配置失败: {error}")))?;
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES (?, ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(SETTINGS_KEY)
    .bind(value)
    .execute(state.db())
    .await?;
    Ok(())
}

async fn clear_saved(state: &AppState) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM settings WHERE key = ?")
        .bind(SETTINGS_KEY)
        .execute(state.db())
        .await?;
    Ok(())
}

async fn load_agents(state: &AppState) -> Result<Vec<AgentProfile>, ApiError> {
    let agents = sqlx::query_as::<_, AgentProfile>(
        "SELECT * FROM agent_profiles ORDER BY rowid ASC",
    )
    .fetch_all(state.db())
    .await?;
    Ok(agents)
}

fn resolve_with(
    saved: Option<SavedDomoConfig>,
    agents: &[AgentProfile],
) -> ResolvedDomoConfig {
    match saved {
        Some(saved_cfg) => {
            let source = "saved".to_string();
            let found = agents
                .iter()
                .find(|a| a.id == saved_cfg.agent_profile_id)
                .cloned();
            let Some(agent) = found else {
                return ResolvedDomoConfig {
                    state: "agent_unavailable".to_string(),
                    source,
                    agent: None,
                    model: String::new(),
                    model_mode: "unavailable".to_string(),
                    model_unreported: false,
                    default_model: String::new(),
                    reason: Some(format!(
                        "Domo 绑定的 Agent（{id}）当前不可用：Agent 不存在或已被删除。请切换 Agent 后重试",
                        id = saved_cfg.agent_profile_id
                    )),
                };
            };
            let models = normalize_models(&agent);
            let default_model = default_model_for(&agent, &models);
            if agent.status != "ok" {
                let detail = if agent.status_message.trim().is_empty() {
                    "检测异常或尚未就绪".to_string()
                } else {
                    agent.status_message.trim().to_string()
                };
                return ResolvedDomoConfig {
                    state: "agent_unavailable".to_string(),
                    source,
                    agent: Some(agent.clone()),
                    model: String::new(),
                    model_mode: "unavailable".to_string(),
                    model_unreported: models.is_empty(),
                    default_model,
                    reason: Some(format!(
                        "Domo 绑定的 Agent「{}」当前不可用：{}。请切换 Agent 后重试",
                        agent.name, detail
                    )),
                };
            }
            let saved_model = saved_cfg.model.trim().to_string();
            if saved_model.is_empty() {
                // 跟随 Agent 默认：default_model 为空则取 models[0]，再为空则未上报模型。
                let model = default_model.clone();
                let model_mode = if model.is_empty() && models.is_empty() {
                    "unreported"
                } else {
                    "default"
                };
                return ResolvedDomoConfig {
                    state: "ok".to_string(),
                    source,
                    agent: Some(agent),
                    model,
                    model_mode: model_mode.to_string(),
                    model_unreported: models.is_empty(),
                    default_model,
                    reason: None,
                };
            }
            if !models.is_empty() && !models.iter().any(|m| m == &saved_model) {
                return ResolvedDomoConfig {
                    state: "model_unavailable".to_string(),
                    source,
                    agent: Some(agent.clone()),
                    model: String::new(),
                    model_mode: "unavailable".to_string(),
                    model_unreported: false,
                    default_model,
                    reason: Some(format!(
                        "Domo 配置的模型「{}」在 Agent「{}」当前不可用，请重新选择模型",
                        saved_model, agent.name
                    )),
                };
            }
            // 非空模型且 models 为空：无法校验清单，按配置值使用（兼容历史数据）。
            ResolvedDomoConfig {
                state: "ok".to_string(),
                source,
                agent: Some(agent),
                model: saved_model,
                model_mode: "explicit".to_string(),
                model_unreported: models.is_empty(),
                default_model,
                reason: None,
            }
        }
        None => {
            let source = "default".to_string();
            let default_agent = agents.iter().find(|a| a.status == "ok").cloned();
            let Some(agent) = default_agent else {
                return ResolvedDomoConfig {
                    state: "no_agent".to_string(),
                    source,
                    agent: None,
                    model: String::new(),
                    model_mode: "unavailable".to_string(),
                    model_unreported: true,
                    default_model: String::new(),
                    reason: Some(
                        "还没有可用的 Agent。请先到「Agent 接入」完成检测，或选择已接入的 Agent"
                            .to_string(),
                    ),
                };
            };
            let models = normalize_models(&agent);
            let default_model = default_model_for(&agent, &models);
            let model_mode = if default_model.is_empty() && models.is_empty() {
                "unreported"
            } else {
                "default"
            };
            ResolvedDomoConfig {
                state: "ok".to_string(),
                source,
                agent: Some(agent),
                model: default_model.clone(),
                model_mode: model_mode.to_string(),
                model_unreported: models.is_empty(),
                default_model,
                reason: None,
            }
        }
    }
}

/// 统一生效解析：无配置→默认首个可用 Agent；已配置校验 Agent/模型，不静默回退。
pub async fn resolve_domo_config(state: &AppState) -> Result<ResolvedDomoConfig, ApiError> {
    let saved = read_saved(state).await?;
    let agents = load_agents(state).await?;
    Ok(resolve_with(saved, &agents))
}

fn agent_json(profile: &AgentProfile) -> Value {
    json!({
        "id": profile.id,
        "name": profile.name,
        "description": profile.description,
        "status": profile.status,
        "status_message": profile.status_message,
        "default_model": profile.default_model,
        "models": normalize_models(profile),
        "protocol": profile.protocol,
        "last_checked_at": profile.last_checked_at,
        "is_builtin": profile.is_builtin,
        "created_at": profile.created_at,
        "updated_at": profile.updated_at,
    })
}

fn config_json(saved: &Option<SavedDomoConfig>, agents: &[AgentProfile], resolved: &ResolvedDomoConfig) -> Value {
    let agent = resolved.agent.as_ref().map(agent_json);
    let agent_id = resolved.agent.as_ref().map(|a| a.id.clone());
    let agent_name = resolved.agent.as_ref().map(|a| a.name.clone());
    let saved_json = saved.as_ref().map(|s| {
        json!({
            "agent_profile_id": s.agent_profile_id,
            "model": s.model,
            "updated_at": s.updated_at,
        })
    });
    json!({
        "saved": saved_json,
        "effective": {
            "state": resolved.state,
            "source": resolved.source,
            "agent": agent,
            "agent_profile_id": agent_id,
            "agent_name": agent_name,
            "model": resolved.model,
            "model_mode": resolved.model_mode,
            "model_unreported": resolved.model_unreported,
            "default_model": resolved.default_model,
            "reason": resolved.reason,
            "saved_agent_profile_id": saved.as_ref().map(|s| s.agent_profile_id.clone()),
            "saved_model": saved.as_ref().map(|s| s.model.clone()),
        },
        "state": resolved.state,
        "source": resolved.source,
        "agent": agent,
        "agent_profile_id": agent_id,
        "agent_name": agent_name,
        "model": resolved.model,
        "model_mode": resolved.model_mode,
        "model_unreported": resolved.model_unreported,
        "default_model": resolved.default_model,
        "reason": resolved.reason,
        "agents": agents.iter().map(agent_json).collect::<Vec<_>>(),
    })
}

pub async fn get_config(State(state): State<AppState>) -> ApiResult {
    let saved = read_saved(&state).await?;
    let agents = load_agents(&state).await?;
    let resolved = resolve_with(saved.clone(), &agents);
    ok(config_json(&saved, &agents, &resolved))
}

pub async fn put_config(
    State(state): State<AppState>,
    Json(input): Json<DomoConfigInput>,
) -> ApiResult {
    let agent_id = input.agent_profile_id.unwrap_or_default().trim().to_string();
    if agent_id.is_empty() {
        return Err(ApiError::bad("请选择驱动 Agent（agent_profile_id 不能为空）"));
    }
    let model = input.model.unwrap_or_default().trim().to_string();
    let agents = load_agents(&state).await?;
    let Some(agent) = agents.iter().find(|a| a.id == agent_id).cloned() else {
        return Err(conflict(format!(
            "所选 Agent（{agent_id}）不存在或已被删除，请刷新后重新选择"
        )));
    };
    if agent.status != "ok" {
        let detail = if agent.status_message.trim().is_empty() {
            "检测异常或尚未就绪".to_string()
        } else {
            agent.status_message.trim().to_string()
        };
        return Err(conflict(format!(
            "所选 Agent「{}」当前不可用：{}。请选择状态可用的 Agent 后重试",
            agent.name, detail
        )));
    }
    let models = normalize_models(&agent);
    if !model.is_empty() {
        if models.is_empty() {
            return Err(ApiError::bad(format!(
                "Agent「{}」未上报可用模型列表，请选择「跟随 Agent 默认」后保存",
                agent.name
            )));
        }
        if !models.iter().any(|m| m == &model) {
            return Err(ApiError::bad(format!(
                "模型「{}」不在 Agent「{}」当前可用模型列表中，请重新选择模型",
                model, agent.name
            )));
        }
    }
    let saved = SavedDomoConfig {
        agent_profile_id: agent_id,
        model,
        updated_at: now(),
    };
    write_saved(&state, &saved).await?;
    let resolved = resolve_with(Some(saved.clone()), &agents);
    ok(config_json(&Some(saved), &agents, &resolved))
}

pub async fn delete_config(State(state): State<AppState>) -> ApiResult {
    clear_saved(&state).await?;
    let agents = load_agents(&state).await?;
    let resolved = resolve_with(None, &agents);
    let mut value = config_json(&None, &agents, &resolved);
    if let Some(obj) = value.as_object_mut() {
        obj.insert("deleted".to_string(), json!(true));
    }
    ok(value)
}
