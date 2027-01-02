use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::sqlite::SqliteRow;
use sqlx::{FromRow, Row};

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn new_id(prefix: &str) -> String {
    format!("{}_{}", prefix, uuid::Uuid::new_v4().simple())
}

pub fn json_text(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

fn j(row: &SqliteRow, col: &str) -> Result<Value, sqlx::Error> {
    let s: String = row.try_get(col)?;
    Ok(serde_json::from_str(&s).unwrap_or(Value::Null))
}

fn opt_j(row: &SqliteRow, col: &str) -> Result<Value, sqlx::Error> {
    let s: Option<String> = row.try_get(col)?;
    Ok(s.and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfile {
    pub id: String,
    pub name: String,
    pub description: String,
    pub command: String,
    pub args: Value,
    pub env: Value,
    pub default_model: String,
    pub models: Value,
    #[serde(default)]
    pub disabled_models: Value,
    pub status: String,
    pub status_message: String,
    /// 仅用于内部自动发现/去重元数据；探测到的能力明细不持久化、不对外返回。
    #[serde(skip_serializing)]
    pub capabilities: Value,
    pub last_checked_at: Option<String>,
    pub is_builtin: bool,
    #[serde(default = "default_protocol")]
    pub protocol: String,
    pub created_at: String,
    pub updated_at: String,
}

fn default_protocol() -> String {
    "acp".to_string()
}

/// 仅保留 Agent 自动发现/去重所需的内部元数据，丢弃探测到的能力明细。
pub fn agent_capabilities_metadata(value: &Value) -> Value {
    let mut out = serde_json::Map::new();
    if let Some(obj) = value.as_object() {
        for key in [
            "preset_key",
            "auto_discovered",
            "detected_version",
            "detected_path",
            "install_hint",
            "protocol",
            "builtin",
        ] {
            if let Some(v) = obj.get(key) {
                out.insert(key.to_string(), v.clone());
            }
        }
    }
    Value::Object(out)
}

/// 解析模型列表（JSON 数组或换行/逗号分隔字符串），去空白、去重并保持原始顺序。
pub fn model_list(value: &Value) -> Vec<String> {
    fn push_unique(out: &mut Vec<String>, raw: &str) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !out.iter().any(|m| m == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    let mut out = Vec::new();
    match value {
        Value::Array(items) => {
            for item in items {
                if let Some(text) = item.as_str() {
                    push_unique(&mut out, text);
                }
            }
        }
        Value::String(text) => {
            for part in text.split(['\n', ',', '，']) {
                push_unique(&mut out, part);
            }
        }
        _ => {}
    }
    out
}

impl AgentProfile {
    /// 探测到的全部模型（含禁用项）。
    pub fn detected_models(&self) -> Vec<String> {
        model_list(&self.models)
    }

    /// 被用户禁用的模型。
    pub fn disabled_models(&self) -> Vec<String> {
        model_list(&self.disabled_models)
    }

    /// 当前启用、允许在角色与 Domo 配置中选择的模型。
    pub fn enabled_models(&self) -> Vec<String> {
        let disabled = self.disabled_models();
        self.detected_models()
            .into_iter()
            .filter(|m| !disabled.iter().any(|d| d == m))
            .collect()
    }

    /// 实际生效的默认模型：显式默认模型可用时优先，否则取首个启用模型；未上报模型时保留原值。
    pub fn effective_default_model(&self) -> String {
        let detected = self.detected_models();
        let enabled = self.enabled_models();
        let dm = self.default_model.trim();
        if detected.is_empty() {
            return dm.to_string();
        }
        if !dm.is_empty() && enabled.iter().any(|m| m == dm) {
            dm.to_string()
        } else {
            enabled.first().cloned().unwrap_or_default()
        }
    }
}

impl FromRow<'_, SqliteRow> for AgentProfile {
    fn from_row(row: &SqliteRow) -> Result<Self, sqlx::Error> {
        let protocol: String = row
            .try_get("protocol")
            .ok()
            .filter(|p: &String| !p.trim().is_empty())
            .unwrap_or_else(|| "acp".to_string());
        Ok(Self {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            description: row.try_get("description")?,
            command: row.try_get("command")?,
            args: j(row, "args")?,
            env: j(row, "env")?,
            default_model: row.try_get("default_model")?,
            models: j(row, "models")?,
            disabled_models: j(row, "disabled_models").unwrap_or_else(|_| serde_json::json!([])),
            status: row.try_get("status")?,
            status_message: row.try_get("status_message")?,
            capabilities: j(row, "capabilities")?,
            last_checked_at: row.try_get("last_checked_at")?,
            is_builtin: row.try_get("is_builtin")?,
            protocol,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Team {
    pub id: String,
    pub name: String,
    pub description: String,
    pub conventions: String,
    pub knowledge: String,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamRole {
    pub id: String,
    pub team_id: String,
    pub role_key: String,
    pub kind: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub responsibilities: String,
    pub working_style: String,
    pub agent_profile_id: Option<String>,
    pub model: String,
    pub skills: Value,
    pub mcp: Value,
    pub knowledge: String,
    pub sort_order: i64,
}

impl FromRow<'_, SqliteRow> for TeamRole {
    fn from_row(row: &SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            team_id: row.try_get("team_id")?,
            role_key: row.try_get("role_key")?,
            kind: row.try_get("kind")?,
            name: row.try_get("name")?,
            title: row.try_get("title")?,
            description: row.try_get("description")?,
            responsibilities: row.try_get("responsibilities")?,
            working_style: row.try_get("working_style")?,
            agent_profile_id: row.try_get("agent_profile_id")?,
            model: row.try_get("model")?,
            skills: j(row, "skills")?,
            mcp: j(row, "mcp")?,
            knowledge: row.try_get("knowledge")?,
            sort_order: row.try_get("sort_order")?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamRevision {
    pub id: String,
    pub team_id: String,
    pub revision: i64,
    pub snapshot: Value,
    pub note: String,
    pub created_at: String,
}

impl FromRow<'_, SqliteRow> for TeamRevision {
    fn from_row(row: &SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            team_id: row.try_get("team_id")?,
            revision: row.try_get("revision")?,
            snapshot: j(row, "snapshot")?,
            note: row.try_get("note")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

pub fn default_output_dir() -> String {
    "output".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub goal: String,
    pub background: String,
    pub expected_outcome: String,
    pub constraints: String,
    pub workspace_path: String,
    #[serde(default = "default_output_dir")]
    pub output_dir: String,
    pub status: String,
    pub delivery_submitted: bool,
    pub accepted_at: Option<String>,
    pub team_id: String,
    pub team_name: String,
    pub team_revision: i64,
    pub team_snapshot: Value,
    pub guardrails: String,
    pub budget_limit_usd: f64,
    pub budget_used_usd: f64,
    pub created_at: String,
    pub updated_at: String,
    pub last_activity_at: String,
}

impl FromRow<'_, SqliteRow> for Project {
    fn from_row(row: &SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            goal: row.try_get("goal")?,
            background: row.try_get("background")?,
            expected_outcome: row.try_get("expected_outcome")?,
            constraints: row.try_get("constraints")?,
            workspace_path: row.try_get("workspace_path")?,
            output_dir: row
                .try_get::<String, _>("output_dir")
                .ok()
                .map(|s| s.trim().trim_matches('/').to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(default_output_dir),
            status: row.try_get("status")?,
            delivery_submitted: row.try_get("delivery_submitted")?,
            accepted_at: row.try_get("accepted_at")?,
            team_id: row.try_get("team_id")?,
            team_name: row.try_get("team_name")?,
            team_revision: row.try_get("team_revision")?,
            team_snapshot: j(row, "team_snapshot")?,
            guardrails: row.try_get("guardrails")?,
            budget_limit_usd: row.try_get("budget_limit_usd")?,
            budget_used_usd: row.try_get("budget_used_usd")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            last_activity_at: row.try_get("last_activity_at")?,
        })
    }
}

impl Member {
    pub fn is_assistant(&self) -> bool {
        self.kind == crate::contracts::RoleKind::Assistant.as_str()
    }
}

impl Project {
    /// 本项目产物相对目录名（相对项目工作区，历史项目可能为 domo-output）。
    pub fn output_dir_name(&self) -> String {
        let name = self.output_dir.trim().trim_matches('/');
        if name.is_empty() {
            default_output_dir()
        } else {
            name.to_string()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Member {
    pub id: String,
    pub project_id: String,
    pub team_role_id: Option<String>,
    pub role_key: String,
    pub kind: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub responsibilities: String,
    pub working_style: String,
    pub agent_profile_id: Option<String>,
    pub model: String,
    pub skills: Value,
    pub mcp: Value,
    pub knowledge: String,
    pub status: String,
    pub current_work: String,
    pub session_id: Option<String>,
    #[serde(skip_serializing)]
    pub token: String,
    pub sort_order: i64,
    pub last_active_at: Option<String>,
    pub created_at: String,
    #[serde(skip_serializing)]
    pub current_depth: i64,
}

impl FromRow<'_, SqliteRow> for Member {
    fn from_row(row: &SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            team_role_id: row.try_get("team_role_id")?,
            role_key: row.try_get("role_key")?,
            kind: row.try_get("kind")?,
            name: row.try_get("name")?,
            title: row.try_get("title")?,
            description: row.try_get("description")?,
            responsibilities: row.try_get("responsibilities")?,
            working_style: row.try_get("working_style")?,
            agent_profile_id: row.try_get("agent_profile_id")?,
            model: row.try_get("model")?,
            skills: j(row, "skills")?,
            mcp: j(row, "mcp")?,
            knowledge: row.try_get("knowledge")?,
            status: row.try_get("status")?,
            current_work: row.try_get("current_work")?,
            session_id: row.try_get("session_id")?,
            token: row.try_get("token")?,
            sort_order: row.try_get("sort_order")?,
            last_active_at: row.try_get("last_active_at")?,
            created_at: row.try_get("created_at")?,
            current_depth: row.try_get("current_depth")?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Conversation {
    pub id: String,
    pub project_id: String,
    pub kind: String,
    pub title: String,
    pub parent_id: Option<String>,
    pub member_a_id: Option<String>,
    pub member_b_id: Option<String>,
    pub created_by: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub project_id: String,
    pub conversation_id: String,
    pub sender_type: String,
    pub sender_member_id: Option<String>,
    pub sender_name: String,
    pub kind: String,
    pub title: Option<String>,
    pub content: String,
    pub refs: Value,
    pub mentions: Value,
    pub created_at: String,
}

impl FromRow<'_, SqliteRow> for Message {
    fn from_row(row: &SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            conversation_id: row.try_get("conversation_id")?,
            sender_type: row.try_get("sender_type")?,
            sender_member_id: row.try_get("sender_member_id")?,
            sender_name: row.try_get("sender_name")?,
            kind: row.try_get("kind")?,
            title: row.try_get("title")?,
            content: row.try_get("content")?,
            refs: opt_j(row, "refs")?,
            mentions: j(row, "mentions")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct WorkItem {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub description: String,
    pub status: String,
    pub owner_member_id: Option<String>,
    pub priority: String,
    pub note: String,
    pub created_by: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Artifact {
    pub id: String,
    pub project_id: String,
    pub member_id: Option<String>,
    pub title: String,
    pub kind: String,
    pub path: Option<String>,
    pub description: String,
    pub content: Option<String>,
    pub url: Option<String>,
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Decision {
    pub id: String,
    pub project_id: String,
    pub created_by_member_id: Option<String>,
    pub created_by_name: String,
    pub kind: String,
    pub title: String,
    pub background: String,
    pub options: Value,
    pub recommendation: String,
    pub status: String,
    pub chosen_option: Option<i64>,
    pub chosen_label: Option<String>,
    pub user_response: Option<String>,
    pub resolved_at: Option<String>,
    pub created_at: String,
}

impl FromRow<'_, SqliteRow> for Decision {
    fn from_row(row: &SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            created_by_member_id: row.try_get("created_by_member_id")?,
            created_by_name: row.try_get("created_by_name")?,
            kind: row.try_get("kind")?,
            title: row.try_get("title")?,
            background: row.try_get("background")?,
            options: j(row, "options")?,
            recommendation: row.try_get("recommendation")?,
            status: row.try_get("status")?,
            chosen_option: row.try_get("chosen_option")?,
            chosen_label: row.try_get("chosen_label")?,
            user_response: row.try_get("user_response")?,
            resolved_at: row.try_get("resolved_at")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Memory {
    pub id: String,
    pub project_id: Option<String>,
    pub team_id: Option<String>,
    pub scope: String,
    pub category: String,
    pub content: String,
    pub source: String,
    pub updated_by: String,
    pub status: String,
    pub superseded_by: Option<String>,
    pub archived_at: Option<String>,
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub id: i64,
    pub project_id: Option<String>,
    pub member_id: Option<String>,
    pub member_name: Option<String>,
    pub event_type: String,
    pub summary: String,
    pub data: Value,
    pub created_at: String,
}

impl FromRow<'_, SqliteRow> for Event {
    fn from_row(row: &SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            member_id: row.try_get("member_id")?,
            member_name: row.try_get("member_name")?,
            event_type: row.try_get("event_type")?,
            summary: row.try_get("summary")?,
            data: opt_j(row, "data")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Usage {
    pub id: String,
    pub project_id: String,
    pub member_id: Option<String>,
    pub member_name: String,
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: f64,
    pub source: String,
    pub agent_profile_id: Option<String>,
    pub agent_name: String,
    pub role_key: String,
    pub project_name_snapshot: String,
    pub input_rate_usd_per_m: Option<f64>,
    pub output_rate_usd_per_m: Option<f64>,
    pub price_version: String,
    pub status: String,
    pub duration_ms: i64,
    pub meta: Value,
    pub created_at: String,
}

impl FromRow<'_, SqliteRow> for Usage {
    fn from_row(row: &SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            member_id: row.try_get("member_id")?,
            member_name: row.try_get("member_name")?,
            model: row.try_get("model")?,
            input_tokens: row.try_get("input_tokens")?,
            output_tokens: row.try_get("output_tokens")?,
            cost_usd: row.try_get("cost_usd")?,
            source: row.try_get("source")?,
            agent_profile_id: row.try_get("agent_profile_id")?,
            agent_name: row.try_get("agent_name")?,
            role_key: row.try_get("role_key")?,
            project_name_snapshot: row.try_get("project_name_snapshot")?,
            input_rate_usd_per_m: row.try_get("input_rate_usd_per_m")?,
            output_rate_usd_per_m: row.try_get("output_rate_usd_per_m")?,
            price_version: row.try_get("price_version")?,
            status: row.try_get("status")?,
            duration_ms: row.try_get("duration_ms")?,
            meta: j(row, "meta")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Quota {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub agent_profile_id: Option<String>,
    pub project_id: Option<String>,
    pub token_limit: i64,
    pub cost_limit_usd: f64,
    pub period_type: String,
    pub reset_day: i64,
    pub period_start: Option<String>,
    pub warning_threshold: i64,
    pub subscription_cost_usd: Option<f64>,
    pub note: String,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct PriceRule {
    pub id: String,
    pub model: String,
    pub input_price_per_m: f64,
    pub output_price_per_m: f64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Schedule {
    pub id: String,
    pub project_id: String,
    pub member_id: String,
    pub name: String,
    pub prompt: String,
    pub schedule_type: String,
    pub interval_minutes: i64,
    pub daily_time: String,
    pub enabled: bool,
    pub next_run_at: String,
    pub last_run_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxItem {
    pub id: String,
    pub project_id: String,
    pub member_id: String,
    pub trigger_type: String,
    pub source_message_id: Option<String>,
    pub conversation_id: Option<String>,
    pub payload: Value,
    pub status: String,
    pub depth: i64,
    pub created_at: String,
}

impl FromRow<'_, SqliteRow> for InboxItem {
    fn from_row(row: &SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            member_id: row.try_get("member_id")?,
            trigger_type: row.try_get("trigger_type")?,
            source_message_id: row.try_get("source_message_id")?,
            conversation_id: row.try_get("conversation_id")?,
            payload: j(row, "payload")?,
            status: row.try_get("status")?,
            depth: row.try_get("depth")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct MemberTurn {
    pub id: String,
    pub project_id: String,
    pub member_id: String,
    pub status: String,
    pub summary: String,
    pub model: String,
    pub agent_profile_id: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub updated_at: String,
    pub last_seq: i64,
    pub event_count: i64,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemberTurnEvent {
    pub id: i64,
    pub turn_id: String,
    pub project_id: String,
    pub member_id: String,
    pub seq: i64,
    pub ts: String,
    pub kind: String,
    pub item_id: String,
    pub summary: String,
    pub payload: Value,
    pub created_at: String,
}

impl FromRow<'_, SqliteRow> for MemberTurnEvent {
    fn from_row(row: &SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            turn_id: row.try_get("turn_id")?,
            project_id: row.try_get("project_id")?,
            member_id: row.try_get("member_id")?,
            seq: row.try_get("seq")?,
            ts: row.try_get("ts")?,
            kind: row.try_get("kind")?,
            item_id: row.try_get("item_id")?,
            summary: row.try_get("summary")?,
            payload: j(row, "payload")?,
            created_at: row.try_get("created_at")?,
        })
    }
}
