use std::collections::{HashMap, HashSet};

use axum::extract::{Path, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{ok, ApiError, ApiResult};
use crate::models::{new_id, now, AgentProfile, Team, TeamRevision, TeamRole};
use crate::state::AppState;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RoleInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub role_key: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub responsibilities: String,
    #[serde(default)]
    pub working_style: String,
    #[serde(default)]
    pub agent_profile_id: Option<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub skills: Value,
    #[serde(default)]
    pub mcp: Value,
    #[serde(default)]
    pub knowledge: String,
    #[serde(default)]
    pub sort_order: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct PreparedRole {
    pub id: String,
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

fn normalize_string_list(value: &Value) -> Value {
    let mut out: Vec<String> = Vec::new();
    match value {
        Value::Array(items) => {
            for item in items {
                if let Some(s) = item.as_str() {
                    let t = s.trim();
                    if !t.is_empty() {
                        out.push(t.to_string());
                    }
                }
            }
        }
        Value::String(text) => {
            for part in text.split([',', '，', '\n', ';', '；']) {
                let t = part.trim();
                if !t.is_empty() {
                    out.push(t.to_string());
                }
            }
        }
        _ => {}
    }
    json!(out)
}

fn normalize_role_key(raw: &str, idx: usize) -> String {
    let mut out = String::new();
    for ch in raw.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if (ch == '-' || ch == '_' || ch.is_whitespace())
            && !out.ends_with('_')
            && !out.is_empty()
        {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        format!("role_{}", idx + 1)
    } else {
        trimmed
    }
}

pub fn default_assistant_role() -> RoleInput {
    RoleInput {
        id: None,
        role_key: "assistant".into(),
        kind: "assistant".into(),
        name: "小助".into(),
        title: "团队助理".into(),
        description: "团队面向用户的唯一接口与项目经理，负责理解用户、维护项目全局、协调团队并汇总汇报。".into(),
        responsibilities: "与用户沟通澄清目标与验收标准；维护项目简报、计划与进展；把工作分派给合适的角色；追踪未决问题；汇总阶段进展与最终交付；发起需要用户拍板的决策。".into(),
        working_style: "先给结论，再给关键依据；不倾倒原始日志，不替角色做专业工作；分派任务时说明目标、边界与期望产物。".into(),
        agent_profile_id: None,
        model: String::new(),
        skills: json!([]),
        mcp: json!([]),
        knowledge: "你是用户与团队之间的接口。用户的每一条消息都要被理解并转化为团队可执行的动作或明确的回应。".into(),
        sort_order: Some(0),
    }
}

async fn agent_profiles(state: &AppState) -> Vec<AgentProfile> {
    sqlx::query_as::<_, AgentProfile>(
        "SELECT * FROM agent_profiles ORDER BY is_builtin DESC, created_at ASC",
    )
    .fetch_all(state.db())
    .await
    .unwrap_or_default()
}

pub async fn prepare_roles(
    state: &AppState,
    existing: &[TeamRole],
    mut inputs: Vec<RoleInput>,
) -> Result<Vec<PreparedRole>, ApiError> {
    let has_assistant = inputs.iter().any(|r| {
        r.kind.eq_ignore_ascii_case("assistant") || r.role_key.trim() == "assistant"
    });
    if !has_assistant {
        if let Some(a) = existing.iter().find(|r| r.kind == "assistant") {
            inputs.insert(
                0,
                RoleInput {
                    id: Some(a.id.clone()),
                    role_key: a.role_key.clone(),
                    kind: "assistant".into(),
                    name: a.name.clone(),
                    title: a.title.clone(),
                    description: a.description.clone(),
                    responsibilities: a.responsibilities.clone(),
                    working_style: a.working_style.clone(),
                    agent_profile_id: a.agent_profile_id.clone(),
                    model: a.model.clone(),
                    skills: a.skills.clone(),
                    mcp: a.mcp.clone(),
                    knowledge: a.knowledge.clone(),
                    sort_order: Some(0),
                },
            );
        } else {
            inputs.insert(0, default_assistant_role());
        }
    }

    let profiles = agent_profiles(state).await;
    let default_agent = profiles.first().cloned();
    let model_for = |agent_id: &str| -> String {
        profiles
            .iter()
            .find(|a| a.id == agent_id)
            .map(|a| a.default_model.trim().to_string())
            .unwrap_or_default()
    };

    let existing_map: HashMap<&str, &TeamRole> =
        existing.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut used_keys: HashSet<String> = HashSet::new();
    let mut assistant_assigned = false;
    let mut out: Vec<PreparedRole> = Vec::new();

    for (idx, r) in inputs.into_iter().enumerate() {
        let existing_role = r.id.as_deref().and_then(|id| existing_map.get(id).copied());
        let raw_key = if let Some(er) = existing_role {
            er.role_key.clone()
        } else if !r.role_key.trim().is_empty() {
            r.role_key.trim().to_string()
        } else if r.kind.eq_ignore_ascii_case("assistant") || r.name.contains("助理") {
            "assistant".into()
        } else {
            normalize_role_key(&r.name, idx)
        };
        let wants_assistant = existing_role
            .map(|er| er.kind == "assistant")
            .unwrap_or(false)
            || r.kind.eq_ignore_ascii_case("assistant")
            || raw_key == "assistant";
        let is_assistant = wants_assistant && !assistant_assigned;
        if is_assistant {
            assistant_assigned = true;
        }
        let mut base_key = if is_assistant {
            "assistant".to_string()
        } else {
            let k = normalize_role_key(&raw_key, idx);
            if k == "assistant" {
                format!("assistant_{}", idx + 1)
            } else {
                k
            }
        };
        let mut n = 2;
        while used_keys.contains(&base_key) {
            base_key = format!("{}_{}", base_key, n);
            n += 1;
        }
        used_keys.insert(base_key.clone());

        let name = {
            let trimmed = r.name.trim().to_string();
            if !trimmed.is_empty() {
                trimmed
            } else if is_assistant {
                "小助".to_string()
            } else {
                format!("角色{}", idx + 1)
            }
        };
        let title = {
            let trimmed = r.title.trim().to_string();
            if trimmed.is_empty() {
                name.clone()
            } else {
                trimmed
            }
        };
        let agent_id = r
            .agent_profile_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter(|s| profiles.iter().any(|a| a.id == *s))
            .map(|s| s.to_string())
            .or_else(|| default_agent.as_ref().map(|a| a.id.clone()));
        let mut model = r.model.trim().to_string();
        if model.is_empty() {
            if let Some(aid) = agent_id.as_deref() {
                model = model_for(aid);
            }
            if model.is_empty() {
                if let Some(agent) = &default_agent {
                    model = agent.default_model.trim().to_string();
                }
            }
        }
        if !model.is_empty() {
            if let Some(agent) = agent_id
                .as_deref()
                .and_then(|aid| profiles.iter().find(|a| a.id == aid))
            {
                if agent.disabled_models().iter().any(|m| m == &model) {
                    return Err(ApiError::bad(format!(
                        "角色「{}」所选模型「{}」已在 Agent「{}」中被禁用，请重新选择模型",
                        name, model, agent.name
                    )));
                }
            }
        }
        out.push(PreparedRole {
            id: existing_role
                .map(|e| e.id.clone())
                .unwrap_or_else(|| new_id("tr")),
            role_key: base_key,
            kind: if is_assistant { "assistant".into() } else { "role".into() },
            name,
            title,
            description: r.description,
            responsibilities: r.responsibilities,
            working_style: r.working_style,
            agent_profile_id: agent_id,
            model,
            skills: normalize_string_list(&r.skills),
            mcp: normalize_string_list(&r.mcp),
            knowledge: r.knowledge,
            sort_order: r.sort_order.unwrap_or(idx as i64),
        });
    }
    Ok(out)
}

pub async fn load_roles(state: &AppState, team_id: &str) -> Result<Vec<TeamRole>, ApiError> {
    let roles = sqlx::query_as::<_, TeamRole>(
        "SELECT * FROM team_roles WHERE team_id = ? ORDER BY sort_order ASC, rowid ASC",
    )
    .bind(team_id)
    .fetch_all(state.db())
    .await
    .map_err(ApiError::from)?;
    Ok(roles)
}

async fn save_roles(
    state: &AppState,
    team_id: &str,
    prepared: &[PreparedRole],
    existing: &[TeamRole],
) -> Result<(), ApiError> {
    let existing_ids: HashSet<&str> = existing.iter().map(|r| r.id.as_str()).collect();
    for r in prepared {
        let skills = r.skills.to_string();
        let mcp = r.mcp.to_string();
        if existing_ids.contains(r.id.as_str()) {
            sqlx::query(
                "UPDATE team_roles SET team_id = ?, role_key = ?, kind = ?, name = ?, title = ?, description = ?, responsibilities = ?, working_style = ?, agent_profile_id = ?, model = ?, skills = ?, mcp = ?, knowledge = ?, sort_order = ? WHERE id = ?",
            )
            .bind(team_id)
            .bind(&r.role_key)
            .bind(&r.kind)
            .bind(&r.name)
            .bind(&r.title)
            .bind(&r.description)
            .bind(&r.responsibilities)
            .bind(&r.working_style)
            .bind(&r.agent_profile_id)
            .bind(&r.model)
            .bind(&skills)
            .bind(&mcp)
            .bind(&r.knowledge)
            .bind(r.sort_order)
            .bind(&r.id)
            .execute(state.db())
            .await
            .map_err(ApiError::from)?;
        } else {
            sqlx::query(
                "INSERT INTO team_roles (id, team_id, role_key, kind, name, title, description, responsibilities, working_style, agent_profile_id, model, skills, mcp, knowledge, sort_order) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&r.id)
            .bind(team_id)
            .bind(&r.role_key)
            .bind(&r.kind)
            .bind(&r.name)
            .bind(&r.title)
            .bind(&r.description)
            .bind(&r.responsibilities)
            .bind(&r.working_style)
            .bind(&r.agent_profile_id)
            .bind(&r.model)
            .bind(&skills)
            .bind(&mcp)
            .bind(&r.knowledge)
            .bind(r.sort_order)
            .execute(state.db())
            .await
            .map_err(ApiError::from)?;
        }
    }
    let kept: HashSet<&str> = prepared.iter().map(|r| r.id.as_str()).collect();
    for ex in existing {
        if !kept.contains(ex.id.as_str()) {
            sqlx::query("DELETE FROM team_roles WHERE id = ?")
                .bind(&ex.id)
                .execute(state.db())
                .await
                .map_err(ApiError::from)?;
        }
    }
    Ok(())
}

async fn fetch_team(state: &AppState, id: &str) -> Result<Team, ApiError> {
    sqlx::query_as::<_, Team>("SELECT * FROM teams WHERE id = ?")
        .bind(id)
        .fetch_one(state.db())
        .await
        .map_err(|_| ApiError::not_found("团队不存在"))
}

pub async fn team_json(state: &AppState, team: &Team) -> Result<Value, ApiError> {
    let roles = load_roles(state, &team.id).await?;
    let project_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM projects WHERE team_id = ?")
        .bind(&team.id)
        .fetch_one(state.db())
        .await
        .unwrap_or(0);
    let mut value = serde_json::to_value(team).unwrap_or_else(|_| json!({}));
    if let Some(obj) = value.as_object_mut() {
        obj.insert("roles".into(), json!(roles));
        obj.insert("project_count".into(), json!(project_count));
    }
    Ok(value)
}

async fn insert_revision(
    state: &AppState,
    team: &Team,
    note: &str,
) -> Result<Value, ApiError> {
    let roles = load_roles(state, &team.id).await?;
    let mut snapshot = serde_json::to_value(team).unwrap_or_else(|_| json!({}));
    if let Some(obj) = snapshot.as_object_mut() {
        obj.insert("roles".into(), json!(roles));
    }
    sqlx::query(
        "INSERT INTO team_revisions (id, team_id, revision, snapshot, note, created_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(new_id("rev"))
    .bind(&team.id)
    .bind(team.revision)
    .bind(snapshot.to_string())
    .bind(note)
    .bind(now())
    .execute(state.db())
    .await
    .map_err(ApiError::from)?;
    Ok(snapshot)
}

#[derive(Debug, Deserialize)]
pub struct TeamInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub conventions: Option<String>,
    pub knowledge: Option<String>,
    #[serde(default)]
    pub roles: Option<Vec<RoleInput>>,
    pub note: Option<String>,
}

pub async fn list_teams(State(state): State<AppState>) -> ApiResult {
    let teams = sqlx::query_as::<_, Team>("SELECT * FROM teams ORDER BY created_at ASC")
        .fetch_all(state.db())
        .await
        .map_err(ApiError::from)?;
    let mut out = Vec::new();
    for team in &teams {
        out.push(team_json(&state, team).await?);
    }
    ok(json!({ "teams": out }))
}

pub async fn create_team(State(state): State<AppState>, Json(input): Json<TeamInput>) -> ApiResult {
    let name = input.name.unwrap_or_default().trim().to_string();
    if name.is_empty() {
        return Err(ApiError::bad("团队名称不能为空"));
    }
    let id = new_id("team");
    let ts = now();
    sqlx::query(
        "INSERT INTO teams (id, name, description, conventions, knowledge, revision, created_at, updated_at) VALUES (?, ?, ?, ?, ?, 1, ?, ?)",
    )
    .bind(&id)
    .bind(&name)
    .bind(input.description.unwrap_or_default())
    .bind(input.conventions.unwrap_or_default())
    .bind(input.knowledge.unwrap_or_default())
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await
    .map_err(ApiError::from)?;
    let prepared = prepare_roles(&state, &[], input.roles.unwrap_or_default()).await?;
    save_roles(&state, &id, &prepared, &[]).await?;
    let team = fetch_team(&state, &id).await?;
    let note = input.note.unwrap_or_else(|| "初始版本".to_string());
    insert_revision(&state, &team, &note).await?;
    state.broadcast(None, "team", json!({ "team_id": id }));
    ok(json!({ "team": team_json(&state, &team).await? }))
}

pub async fn get_team(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let team = fetch_team(&state, &id).await?;
    let revisions: Vec<(String, i64, String, String)> = sqlx::query_as(
        "SELECT id, revision, note, created_at FROM team_revisions WHERE team_id = ? ORDER BY revision DESC",
    )
    .bind(&id)
    .fetch_all(state.db())
    .await
    .map_err(ApiError::from)?;
    let rev_json: Vec<Value> = revisions
        .into_iter()
        .map(|(id, revision, note, created_at)| {
            json!({ "id": id, "revision": revision, "note": note, "created_at": created_at })
        })
        .collect();
    ok(json!({
        "team": team_json(&state, &team).await?,
        "roles": load_roles(&state, &id).await?,
        "revisions": rev_json
    }))
}

pub async fn update_team(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<TeamInput>,
) -> ApiResult {
    let existing = fetch_team(&state, &id).await?;
    let name = match input.name {
        Some(v) if !v.trim().is_empty() => v.trim().to_string(),
        Some(_) => return Err(ApiError::bad("团队名称不能为空")),
        None => existing.name.clone(),
    };
    let description = input.description.unwrap_or(existing.description.clone());
    let conventions = input.conventions.unwrap_or(existing.conventions.clone());
    let knowledge = input.knowledge.unwrap_or(existing.knowledge.clone());
    let new_revision = existing.revision + 1;
    let ts = now();
    sqlx::query(
        "UPDATE teams SET name = ?, description = ?, conventions = ?, knowledge = ?, revision = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&name)
    .bind(&description)
    .bind(&conventions)
    .bind(&knowledge)
    .bind(new_revision)
    .bind(&ts)
    .bind(&id)
    .execute(state.db())
    .await
    .map_err(ApiError::from)?;
    if let Some(role_inputs) = input.roles {
        let existing_roles = load_roles(&state, &id).await?;
        let prepared = prepare_roles(&state, &existing_roles, role_inputs).await?;
        save_roles(&state, &id, &prepared, &existing_roles).await?;
    }
    let team = fetch_team(&state, &id).await?;
    let note = input
        .note
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| format!("更新团队配置到 v{}", new_revision));
    insert_revision(&state, &team, &note).await?;
    state.broadcast(None, "team", json!({ "team_id": id, "revision": new_revision }));
    ok(json!({ "team": team_json(&state, &team).await? }))
}

pub async fn duplicate_team(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let source = fetch_team(&state, &id).await?;
    let source_roles = load_roles(&state, &id).await?;
    let new_team_id = new_id("team");
    let ts = now();
    let new_name = format!("{} 副本", source.name);
    sqlx::query(
        "INSERT INTO teams (id, name, description, conventions, knowledge, revision, created_at, updated_at) VALUES (?, ?, ?, ?, ?, 1, ?, ?)",
    )
    .bind(&new_team_id)
    .bind(&new_name)
    .bind(&source.description)
    .bind(&source.conventions)
    .bind(&source.knowledge)
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await
    .map_err(ApiError::from)?;
    let prepared: Vec<PreparedRole> = source_roles
        .iter()
        .map(|r| PreparedRole {
            id: new_id("tr"),
            role_key: r.role_key.clone(),
            kind: r.kind.clone(),
            name: r.name.clone(),
            title: r.title.clone(),
            description: r.description.clone(),
            responsibilities: r.responsibilities.clone(),
            working_style: r.working_style.clone(),
            agent_profile_id: r.agent_profile_id.clone(),
            model: r.model.clone(),
            skills: r.skills.clone(),
            mcp: r.mcp.clone(),
            knowledge: r.knowledge.clone(),
            sort_order: r.sort_order,
        })
        .collect();
    save_roles(&state, &new_team_id, &prepared, &[]).await?;
    let team = fetch_team(&state, &new_team_id).await?;
    insert_revision(&state, &team, &format!("复制自「{}」", source.name)).await?;
    state.broadcast(None, "team", json!({ "team_id": new_team_id }));
    ok(json!({ "team": team_json(&state, &team).await? }))
}

pub async fn delete_team(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let _team = fetch_team(&state, &id).await?;
    let project_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM projects WHERE team_id = ?")
        .bind(&id)
        .fetch_one(state.db())
        .await
        .unwrap_or(0);
    if project_count > 0 {
        return Err(ApiError::bad(format!(
            "该团队正被 {} 个项目使用，请先删除或归档这些项目（归档项目仍会引用该团队）",
            project_count
        )));
    }
    sqlx::query("DELETE FROM team_roles WHERE team_id = ?")
        .bind(&id)
        .execute(state.db())
        .await
        .map_err(ApiError::from)?;
    sqlx::query("DELETE FROM team_revisions WHERE team_id = ?")
        .bind(&id)
        .execute(state.db())
        .await
        .map_err(ApiError::from)?;
    sqlx::query("DELETE FROM teams WHERE id = ?")
        .bind(&id)
        .execute(state.db())
        .await
        .map_err(ApiError::from)?;
    state.broadcast(None, "team", json!({ "team_id": id, "deleted": true }));
    ok(json!({ "ok": true }))
}

pub async fn list_revisions(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let _team = fetch_team(&state, &id).await?;
    let revisions = sqlx::query_as::<_, TeamRevision>(
        "SELECT * FROM team_revisions WHERE team_id = ? ORDER BY revision DESC",
    )
    .bind(&id)
    .fetch_all(state.db())
    .await
    .map_err(ApiError::from)?;
    ok(json!({ "revisions": revisions }))
}

fn sval(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

#[derive(Debug, Deserialize)]
pub struct RollbackInput {
    pub revision: i64,
}

pub async fn rollback_team(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<RollbackInput>,
) -> ApiResult {
    rollback_inner(state, format!("{}:{}", id, input.revision)).await
}

async fn rollback_inner(state: AppState, combined: String) -> ApiResult {
    let (team_id, target_rev) = match combined.rsplit_once(':') {
        Some((id, rev)) => (
            id.to_string(),
            rev.parse::<i64>()
                .map_err(|_| ApiError::bad("无效的版本号"))?,
        ),
        None => return Err(ApiError::bad("缺少版本号")),
    };
    let existing = fetch_team(&state, &team_id).await?;
    let target = sqlx::query_as::<_, TeamRevision>(
        "SELECT * FROM team_revisions WHERE team_id = ? AND revision = ?",
    )
    .bind(&team_id)
    .bind(target_rev)
    .fetch_optional(state.db())
    .await
    .map_err(ApiError::from)?
    .ok_or_else(|| ApiError::not_found("目标版本不存在"))?;
    let snapshot = target.snapshot;
    let name = {
        let n = sval(&snapshot, "name");
        if n.trim().is_empty() { existing.name.clone() } else { n }
    };
    let new_rev = existing.revision + 1;
    let ts = now();
    sqlx::query(
        "UPDATE teams SET name = ?, description = ?, conventions = ?, knowledge = ?, revision = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&name)
    .bind(sval(&snapshot, "description"))
    .bind(sval(&snapshot, "conventions"))
    .bind(sval(&snapshot, "knowledge"))
    .bind(new_rev)
    .bind(&ts)
    .bind(&team_id)
    .execute(state.db())
    .await
    .map_err(ApiError::from)?;
    sqlx::query("DELETE FROM team_roles WHERE team_id = ?")
        .bind(&team_id)
        .execute(state.db())
        .await
        .map_err(ApiError::from)?;
    let roles = snapshot
        .get("roles")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    for (idx, role) in roles.iter().enumerate() {
        let id = {
            let v = sval(role, "id");
            if v.is_empty() { new_id("tr") } else { v }
        };
        let kind = {
            let v = sval(role, "kind");
            if v.is_empty() { "role".to_string() } else { v }
        };
        let role_key = {
            let v = sval(role, "role_key");
            if v.is_empty() { format!("role_{}", idx + 1) } else { v }
        };
        let name = sval(role, "name");
        sqlx::query(
            "INSERT INTO team_roles (id, team_id, role_key, kind, name, title, description, responsibilities, working_style, agent_profile_id, model, skills, mcp, knowledge, sort_order) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&team_id)
        .bind(&role_key)
        .bind(&kind)
        .bind(&name)
        .bind(sval(role, "title"))
        .bind(sval(role, "description"))
        .bind(sval(role, "responsibilities"))
        .bind(sval(role, "working_style"))
        .bind(role.get("agent_profile_id").and_then(|v| v.as_str()).map(|s| s.to_string()))
        .bind(sval(role, "model"))
        .bind(normalize_string_list(role.get("skills").unwrap_or(&Value::Null)).to_string())
        .bind(normalize_string_list(role.get("mcp").unwrap_or(&Value::Null)).to_string())
        .bind(sval(role, "knowledge"))
        .bind(idx as i64)
        .execute(state.db())
        .await
        .map_err(ApiError::from)?;
    }
    let team = fetch_team(&state, &team_id).await?;
    insert_revision(&state, &team, &format!("回滚到 v{}", target_rev)).await?;
    state.broadcast(None, "team", json!({ "team_id": team_id, "revision": new_rev }));
    ok(json!({ "team": team_json(&state, &team).await? }))
}

#[derive(Debug, Deserialize)]
pub struct SuggestInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub goal: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn role_suggestion(
    role_key: &str,
    kind: &str,
    name: &str,
    title: &str,
    description: &str,
    responsibilities: &str,
    working_style: &str,
    knowledge: &str,
    agent_id: Option<&str>,
    model: &str,
    sort_order: i64,
) -> Value {
    json!({
        "role_key": role_key,
        "kind": kind,
        "name": name,
        "title": title,
        "description": description,
        "responsibilities": responsibilities,
        "working_style": working_style,
        "agent_profile_id": agent_id,
        "model": model,
        "skills": [],
        "mcp": [],
        "knowledge": knowledge,
        "sort_order": sort_order
    })
}

pub async fn suggest_team(
    State(state): State<AppState>,
    Json(input): Json<SuggestInput>,
) -> ApiResult {
    let name = input.name.unwrap_or_default().trim().to_string();
    let goal = input
        .goal
        .filter(|g| !g.trim().is_empty())
        .or_else(|| input.description.clone().filter(|d| !d.trim().is_empty()))
        .unwrap_or_else(|| "完成一个软件产品迭代".to_string());
    let snippet: String = goal.chars().take(80).collect();
    let team_name = if name.is_empty() {
        "建议团队".to_string()
    } else {
        name.clone()
    };
    let profiles = agent_profiles(&state).await;
    let agent_id = profiles.first().map(|p| p.id.clone());
    let model = profiles
        .first()
        .map(|p| p.default_model.clone())
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| "domo-mock".to_string());
    let aid = agent_id.as_deref();

    let mut roles = vec![
        role_suggestion(
            "assistant",
            "assistant",
            "小助",
            "团队助理",
            "团队面向用户的唯一接口与项目经理，负责理解用户、维护项目全局、协调团队并汇总汇报。",
            "与用户澄清目标、范围与验收标准；维护计划与进展；把工作分派给合适角色；追踪未决问题；汇总汇报；发起需要用户拍板的决策。",
            "先给结论，再给关键依据；不倾倒原始日志；分派任务时说明目标、边界与期望产物。",
            "你是用户与团队之间的接口，对项目整体节奏与交付质量负责。",
            aid,
            &model,
            0,
        ),
        role_suggestion(
            "product",
            "role",
            "产品经理",
            "产品经理",
            "负责把项目目标转化为清晰的产品方案与验收标准。",
            "梳理用户场景与核心问题；输出需求说明、范围边界与验收标准；在分歧时给出产品判断。",
            "从用户价值和场景出发，明确取舍；写清要做什么、不做什么、如何验收。",
            &format!("交付物：output/product-spec.md，围绕「{}」说明目标、场景、范围、功能要点和验收标准。", snippet),
            aid,
            &model,
            1,
        ),
        role_suggestion(
            "design",
            "role",
            "设计师",
            "体验设计师",
            "负责交互流程与界面原型，保证方案可用、清晰、一致。",
            "设计核心流程与关键页面；输出可预览的 HTML 原型；关注信息层级、状态反馈与异常态。",
            "先保证核心路径可用，再打磨细节；原型要能直接在浏览器中打开体验。",
            "交付物：output/prototype.html，一个可直接打开的交互原型，并附设计说明。",
            aid,
            &model,
            2,
        ),
        role_suggestion(
            "dev",
            "role",
            "研发工程师",
            "研发工程师",
            "负责技术方案与实现，确保交付物可运行、可维护。",
            "评估技术可行性与约束；给出实现方案并落地代码或文档；修复测试发现的问题；说明验证方式。",
            "先给方案与风险，再动手实现；小步提交并说明如何验证。",
            "交付物：output/dev-notes.md（技术方案、实现说明与验证步骤），必要时在 output/src/ 下写示例代码。",
            aid,
            &model,
            3,
        ),
        role_suggestion(
            "qa",
            "role",
            "测试工程师",
            "测试工程师",
            "负责验证交付物是否满足目标与验收标准，暴露风险。",
            "根据目标与方案设计测试场景；检查产物的完整性与可验证性；发现问题直接反馈并跟踪闭环。",
            "以事实和可复现步骤说话；问题先分级再反馈；验证通过后给出明确结论。",
            "交付物：output/test-report.md，包含测试范围、用例、结果、遗留风险。",
            aid,
            &model,
            4,
        ),
        role_suggestion(
            "ops",
            "role",
            "运营",
            "运营",
            "负责交付后的上线、推广与运营落地考虑，补齐用户视角。",
            "梳理发布与运营准备事项；给出推广、反馈收集与迭代建议；识别需要用户确认的对外动作。",
            "面向真实使用场景，关注可执行动作与指标；对外发布必须提请用户确认。",
            "交付物：output/ops-plan.md，包含发布检查清单、推广与反馈收集建议。",
            aid,
            &model,
            5,
        ),
    ];

    let goal_lower = goal.to_lowercase();
    if goal_lower.contains("调研") || goal_lower.contains("研究") || goal_lower.contains("分析") {
        roles.push(role_suggestion(
            "research",
            "role",
            "行业研究员",
            "行业研究员",
            "负责资料调研、竞品分析与关键假设验证。",
            "收集并整理可靠信息；对比竞品与替代方案；输出结构化调研结论与证据来源。",
            "区分事实与推断，标注来源；结论服务于决策。",
            "交付物：output/research.md，包含调研范围、关键发现、竞品对比与建议。",
            aid,
            &model,
            6,
        ));
    }
    if goal_lower.contains("数据") || goal_lower.contains("报表") || goal_lower.contains("指标") {
        roles.push(role_suggestion(
            "data",
            "role",
            "数据分析师",
            "数据分析师",
            "负责指标定义、数据口径与验证。",
            "明确核心指标与计算口径；设计数据验证方法；输出分析结论与看板建议。",
            "口径先行，数字可复核；结论附带数据和假设。",
            "交付物：output/data-notes.md，包含指标定义、口径、验证方法与结论。",
            aid,
            &model,
            6,
        ));
    }

    let suggestion = json!({
        "description": format!("为「{}」组建的一支小而完整的团队，覆盖产品、设计、研发、测试与运营，由团队助理对用户负责。", team_name),
        "conventions": "以项目目标、约束与用户的把关规则为准。角色之间直接、简洁地用自然语言沟通，结论和进展同步到团队频道；交付必须引用可验证的真实产物；遇到需要用户拍板或超出授权边界的事项，交给助理发起决策请求。",
        "knowledge": format!("当前建议面向的项目目标：{}。所有交付物写入项目工作区的 output/ 目录，并在消息中引用路径。回复用户时先给结论，再给关键依据。", snippet),
        "roles": roles
    });
    ok(json!({ "suggestion": suggestion }))
}
