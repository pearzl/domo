use std::collections::HashSet;
use std::path::PathBuf;

use axum::extract::{Path, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{cancel_member_token, cancel_project_tokens, decorate_project, ok, ApiError, ApiResult};
use crate::api::teams::team_json;
use crate::collab;
use crate::models::{new_id, now, Artifact, Conversation, Decision, Event, Member, Message, Project, Team};
use crate::state::AppState;

fn sval(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn opt_sval(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn list_value(value: Option<&Value>) -> Value {
    match value {
        Some(Value::Array(items)) => {
            json!(items
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect::<Vec<_>>())
        }
        Some(Value::String(text)) => json!(text
            .split([',', '，', '\n'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()),
        _ => json!([]),
    }
}

pub async fn sync_members_from_snapshot(
    state: &AppState,
    project_id: &str,
    snapshot: &Value,
    existing: &[Member],
) -> Result<(), ApiError> {
    let roles = snapshot
        .get("roles")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if roles.is_empty() {
        return Err(ApiError::bad("团队快照缺少角色配置"));
    }
    let has_assistant = roles.iter().any(|r| sval(r, "kind") == "assistant");
    if !has_assistant {
        return Err(ApiError::bad("团队缺少团队助理角色"));
    }
    let mut kept: HashSet<String> = HashSet::new();
    for (idx, role) in roles.iter().enumerate() {
        let mut role_key = sval(role, "role_key");
        if role_key.trim().is_empty() {
            role_key = format!("role_{}", idx + 1);
        }
        let mut kind = sval(role, "kind");
        if kind.trim().is_empty() {
            kind = if role_key == "assistant" { "assistant".into() } else { "role".into() };
        }
        let name = {
            let n = sval(role, "name");
            if n.trim().is_empty() { "成员".to_string() } else { n }
        };
        let title = {
            let t = sval(role, "title");
            if t.trim().is_empty() { name.clone() } else { t }
        };
        let team_role_id = opt_sval(role, "id");
        let agent_profile_id = opt_sval(role, "agent_profile_id");
        let model = sval(role, "model");
        let skills = list_value(role.get("skills"));
        let mcp = list_value(role.get("mcp"));
        let sort_order = role
            .get("sort_order")
            .and_then(|v| v.as_i64())
            .unwrap_or(idx as i64);
        let existing_member = existing.iter().find(|m| {
            m.role_key == role_key || (kind == "assistant" && m.kind == "assistant")
        });
        if let Some(m) = existing_member {
            sqlx::query(
                "UPDATE project_members SET team_role_id = ?, role_key = ?, kind = ?, name = ?, title = ?, description = ?, responsibilities = ?, working_style = ?, agent_profile_id = ?, model = ?, skills = ?, mcp = ?, knowledge = ?, sort_order = ?, session_id = NULL WHERE id = ?",
            )
            .bind(&team_role_id)
            .bind(&role_key)
            .bind(&kind)
            .bind(&name)
            .bind(&title)
            .bind(sval(role, "description"))
            .bind(sval(role, "responsibilities"))
            .bind(sval(role, "working_style"))
            .bind(&agent_profile_id)
            .bind(&model)
            .bind(skills.to_string())
            .bind(mcp.to_string())
            .bind(sval(role, "knowledge"))
            .bind(sort_order)
            .bind(&m.id)
            .execute(state.db())
            .await?;
            kept.insert(m.id.clone());
        } else {
            let new_member_id = new_id("mem");
            let token = new_id("tok");
            sqlx::query(
                "INSERT INTO project_members (id, project_id, team_role_id, role_key, kind, name, title, description, responsibilities, working_style, agent_profile_id, model, skills, mcp, knowledge, status, current_work, session_id, token, sort_order, last_active_at, created_at, current_depth) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'idle', '', NULL, ?, ?, NULL, ?, 0)",
            )
            .bind(&new_member_id)
            .bind(project_id)
            .bind(&team_role_id)
            .bind(&role_key)
            .bind(&kind)
            .bind(&name)
            .bind(&title)
            .bind(sval(role, "description"))
            .bind(sval(role, "responsibilities"))
            .bind(sval(role, "working_style"))
            .bind(&agent_profile_id)
            .bind(&model)
            .bind(skills.to_string())
            .bind(mcp.to_string())
            .bind(sval(role, "knowledge"))
            .bind(&token)
            .bind(sort_order)
            .bind(now())
            .execute(state.db())
            .await?;
            kept.insert(new_member_id);
        }
    }
    for m in existing {
        if !kept.contains(&m.id) {
            cancel_member_token(state, &m.id);
            sqlx::query("UPDATE inbox SET status = 'cancelled' WHERE member_id = ? AND status = 'pending'")
                .bind(&m.id)
                .execute(state.db())
                .await?;
            sqlx::query("DELETE FROM schedules WHERE project_id = ? AND member_id = ?")
                .bind(project_id)
                .bind(&m.id)
                .execute(state.db())
                .await?;
            sqlx::query("DELETE FROM project_members WHERE id = ?")
                .bind(&m.id)
                .execute(state.db())
                .await?;
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct ProjectCreate {
    pub name: Option<String>,
    pub goal: Option<String>,
    pub background: Option<String>,
    pub expected_outcome: Option<String>,
    pub constraints: Option<String>,
    pub team_id: Option<String>,
    pub workspace_path: Option<String>,
    pub guardrails: Option<String>,
    pub budget_limit_usd: Option<f64>,
}

pub async fn list_projects(State(state): State<AppState>) -> ApiResult {
    let projects = sqlx::query_as::<_, Project>(
        "SELECT * FROM projects ORDER BY last_activity_at DESC, created_at DESC",
    )
    .fetch_all(state.db())
    .await?;
    let mut out = Vec::new();
    for project in &projects {
        out.push(decorate_project(&state, project).await);
    }
    ok(json!({ "projects": out }))
}

pub async fn create_project(
    State(state): State<AppState>,
    Json(input): Json<ProjectCreate>,
) -> ApiResult {
    let name = input.name.unwrap_or_default().trim().to_string();
    if name.is_empty() {
        return Err(ApiError::bad("项目名称不能为空"));
    }
    let goal = input.goal.unwrap_or_default().trim().to_string();
    if goal.is_empty() {
        return Err(ApiError::bad("项目目标不能为空"));
    }
    let team_id = input
        .team_id
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| ApiError::bad("请选择执行团队"))?;
    let raw_ws = input.workspace_path.unwrap_or_default().trim().to_string();
    if raw_ws.is_empty() {
        return Err(ApiError::bad("请选择项目工作区文件夹"));
    }
    let team = sqlx::query_as::<_, Team>("SELECT * FROM teams WHERE id = ?")
        .bind(&team_id)
        .fetch_optional(state.db())
        .await?
        .ok_or_else(|| ApiError::not_found("团队不存在"))?;
    let snapshot: Value = match sqlx::query_scalar::<_, String>(
        "SELECT snapshot FROM team_revisions WHERE team_id = ? ORDER BY revision DESC LIMIT 1",
    )
    .bind(&team_id)
    .fetch_optional(state.db())
    .await?
    {
        Some(text) => serde_json::from_str(&text).unwrap_or(json!({})),
        None => team_json(&state, &team).await?,
    };
    if snapshot
        .get("roles")
        .and_then(|r| r.as_array())
        .map(|a| a.is_empty())
        .unwrap_or(true)
    {
        return Err(ApiError::bad("所选团队没有角色配置"));
    }
    let budget = input.budget_limit_usd.unwrap_or(0.0);
    if budget < 0.0 {
        return Err(ApiError::bad("预算不能为负数"));
    }
    let project_id = new_id("proj");
    let workspace = {
        let p = PathBuf::from(&raw_ws);
        if p.is_absolute() {
            p
        } else {
            std::env::current_dir()
                .map_err(|e| ApiError::bad(format!("无法解析工作区路径: {e}")))?
                .join(p)
        }
    };
    if workspace.exists() && !workspace.is_dir() {
        return Err(ApiError::bad("工作区路径不是文件夹，请重新选择"));
    }
    std::fs::create_dir_all(&workspace)
        .map_err(|e| ApiError::bad(format!("创建工作区失败: {e}")))?;
    let canonical = std::fs::canonicalize(&workspace).unwrap_or(workspace);
    let ws_string = canonical.to_string_lossy().to_string();
    let ws_string = ws_string
        .strip_prefix(r"\\?\")
        .map(|s| s.to_string())
        .unwrap_or(ws_string);
    let ts = now();
    let team_snapshot_text = snapshot.to_string();
    sqlx::query(
        "INSERT INTO projects (id, name, goal, background, expected_outcome, constraints, workspace_path, output_dir, status, delivery_submitted, team_id, team_name, team_revision, team_snapshot, guardrails, budget_limit_usd, budget_used_usd, created_at, updated_at, last_activity_at) VALUES (?, ?, ?, ?, ?, ?, ?, 'output', 'active', 0, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?)",
    )
    .bind(&project_id)
    .bind(&name)
    .bind(&goal)
    .bind(input.background.unwrap_or_default())
    .bind(input.expected_outcome.unwrap_or_default())
    .bind(input.constraints.unwrap_or_default())
    .bind(&ws_string)
    .bind(&team_id)
    .bind(&team.name)
    .bind(team.revision)
    .bind(&team_snapshot_text)
    .bind(input.guardrails.unwrap_or_default())
    .bind(budget)
    .bind(&ts)
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await?;

    sync_members_from_snapshot(&state, &project_id, &snapshot, &[]).await?;
    let assistant = collab::assistant_member(&state, &project_id).await?;
    let assistant_conv = collab::ensure_conversation(&state, &project_id, "assistant").await?;
    let _channel = collab::ensure_conversation(&state, &project_id, "channel").await?;

    let project = collab::get_project(&state, &project_id).await?;
    collab::enqueue_inbox(
        &state,
        &project_id,
        &assistant.id,
        "project_created",
        None,
        Some(&assistant_conv.id),
        json!({
            "project_id": project_id,
            "project_name": project.name,
            "goal": project.goal,
            "background": project.background,
            "expected_outcome": project.expected_outcome,
            "constraints": project.constraints,
            "guardrails": project.guardrails,
            "budget_limit_usd": project.budget_limit_usd,
            "workspace_path": project.workspace_path,
            "output_dir": project.output_dir_name()
        }),
        0,
    )
    .await?;
    collab::emit_event(
        &state,
        Some(&project_id),
        None,
        "project.created",
        &format!("创建项目「{}」，使用团队「{}」v{}", project.name, project.team_name, project.team_revision),
        json!({ "project_id": project_id, "team_id": team_id }),
    )
    .await;
    state.broadcast(Some(&project_id), "project", json!({ "project_id": project_id, "created": true }));
    state.notify_scheduler();
    ok(json!({ "project": decorate_project(&state, &project).await }))
}

pub async fn get_project(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let project = collab::get_project(&state, &id).await?;
    ok(json!({ "project": decorate_project(&state, &project).await }))
}

#[derive(Debug, Deserialize)]
pub struct ProjectPatch {
    pub name: Option<String>,
    pub goal: Option<String>,
    pub background: Option<String>,
    pub expected_outcome: Option<String>,
    pub constraints: Option<String>,
    pub guardrails: Option<String>,
    pub budget_limit_usd: Option<f64>,
}

pub async fn update_project(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ProjectPatch>,
) -> ApiResult {
    let existing = collab::get_project(&state, &id).await?;
    let name = match input.name {
        Some(v) if !v.trim().is_empty() => v.trim().to_string(),
        Some(_) => return Err(ApiError::bad("项目名称不能为空")),
        None => existing.name.clone(),
    };
    let goal = match input.goal {
        Some(v) if !v.trim().is_empty() => v.trim().to_string(),
        Some(_) => return Err(ApiError::bad("项目目标不能为空")),
        None => existing.goal.clone(),
    };
    let budget_limit = match input.budget_limit_usd {
        Some(v) if v >= 0.0 => v,
        Some(_) => return Err(ApiError::bad("预算不能为负数")),
        None => existing.budget_limit_usd,
    };
    sqlx::query(
        "UPDATE projects SET name = ?, goal = ?, background = ?, expected_outcome = ?, constraints = ?, guardrails = ?, budget_limit_usd = ?, updated_at = ?, last_activity_at = ? WHERE id = ?",
    )
    .bind(&name)
    .bind(&goal)
    .bind(input.background.unwrap_or(existing.background))
    .bind(input.expected_outcome.unwrap_or(existing.expected_outcome))
    .bind(input.constraints.unwrap_or(existing.constraints))
    .bind(input.guardrails.unwrap_or(existing.guardrails))
    .bind(budget_limit)
    .bind(now())
    .bind(now())
    .bind(&id)
    .execute(state.db())
    .await?;
    state.touch_project_progress(&id);
    let paused_marker: Option<String> = sqlx::query_scalar(
        "SELECT value FROM settings WHERE key = ?",
    )
    .bind(format!("budget_paused:{id}"))
    .fetch_optional(state.db())
    .await?;
    let budget_ok = budget_limit <= 0.0 || existing.budget_used_usd < budget_limit;
    if existing.status == "paused" && paused_marker.is_some() && budget_ok {
        let ts = now();
        sqlx::query("UPDATE projects SET status = 'active', updated_at = ?, last_activity_at = ? WHERE id = ?")
            .bind(&ts)
            .bind(&ts)
            .bind(&id)
            .execute(state.db())
            .await?;
        sqlx::query("DELETE FROM settings WHERE key = ?")
            .bind(format!("budget_paused:{id}"))
            .execute(state.db())
            .await?;
        collab::emit_event(
            &state,
            Some(&id),
            None,
            "budget.resumed",
            &format!(
                "预算上限已调整为 {}，项目自动恢复运行并继续处理等待中的消息",
                if budget_limit <= 0.0 {
                    "不设上限".to_string()
                } else {
                    format!("${:.2}", budget_limit)
                }
            ),
            json!({ "budget_limit_usd": budget_limit, "budget_used_usd": existing.budget_used_usd }),
        )
        .await;
        if let Ok(conv) = collab::ensure_conversation(&state, &id, "assistant").await {
            let _ = collab::post_message(
                &state,
                collab::NewMessage {
                    project_id: id.clone(),
                    conversation_id: conv.id,
                    sender_type: "system".to_string(),
                    sender_member_id: None,
                    sender_name: Some("系统".to_string()),
                    kind: "chat".to_string(),
                    title: Some("预算上限已调整，项目已恢复运行".to_string()),
                    content: "预算上限已调整到高于已用额度（或不设上限），项目已自动恢复运行，等待中的消息会继续处理。".to_string(),
                    mentions: None,
                    refs: None,
                    allow_triggers: false,
                },
            )
            .await;
        }
    }
    let project = collab::get_project(&state, &id).await?;
    state.broadcast(Some(&id), "project", json!({ "project_id": id, "status": project.status }));
    state.notify_scheduler();
    ok(json!({ "project": decorate_project(&state, &project).await }))
}

/// 项目工作台骨架：只带轻量公共状态（成员/会话/决策/产物元数据/用量/链路状态），
/// 消息、工作项、记忆、活动与定时任务分别走独立分页接口按需加载。
pub async fn get_bundle(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let project = collab::get_project(&state, &id).await?;
    let decorated = decorate_project(&state, &project).await;
    let latest_rev = collab::latest_team_revision(&state, &project.team_id).await?;
    let members = collab::list_members(&state, &id).await?;
    let conversations = sqlx::query_as::<_, Conversation>(
        "SELECT * FROM conversations WHERE project_id = ? ORDER BY CASE kind WHEN 'assistant' THEN 0 WHEN 'channel' THEN 1 ELSE 2 END, updated_at DESC",
    )
    .bind(&id)
    .fetch_all(state.db())
    .await?;
    let counts: Vec<(String, i64)> = sqlx::query_as(
        "SELECT conversation_id, COUNT(*) FROM messages WHERE project_id = ? GROUP BY conversation_id",
    )
    .bind(&id)
    .fetch_all(state.db())
    .await?;
    let conversations_json: Vec<Value> = conversations
        .iter()
        .map(|conv| {
            let count = counts
                .iter()
                .find(|(cid, _)| cid == &conv.id)
                .map(|(_, count)| *count)
                .unwrap_or(0);
            let mut value = serde_json::to_value(conv).unwrap_or_else(|_| json!({}));
            if let Some(obj) = value.as_object_mut() {
                obj.insert("message_count".to_string(), json!(count));
            }
            value
        })
        .collect();
    let member_views = collab::member_views_with_work(&state, &id, &members).await?;
    // 列表接口不返回产物正文，预览时再通过 /artifacts/{aid}/content 或 /raw 读取。
    let artifacts = sqlx::query_as::<_, Artifact>(
        "SELECT id, project_id, member_id, title, kind, path, description, NULL AS content, url, version, created_at, updated_at FROM artifacts WHERE project_id = ? ORDER BY updated_at DESC",
    )
    .bind(&id)
    .fetch_all(state.db())
    .await?;
    let decisions = sqlx::query_as::<_, Decision>(
        "SELECT * FROM decisions WHERE project_id = ? ORDER BY CASE status WHEN 'open' THEN 0 ELSE 1 END, created_at DESC",
    )
    .bind(&id)
    .fetch_all(state.db())
    .await?;
    let usage = collab::get_usage_summary(&state, &id).await?;
    let chain_notice = compute_chain_notice(&state, &id).await?;
    let latest_delivery: Option<Message> = sqlx::query_as::<_, Message>(
        "SELECT * FROM messages WHERE project_id = ? AND kind = 'delivery' ORDER BY created_at DESC, rowid DESC LIMIT 1",
    )
    .bind(&id)
    .fetch_optional(state.db())
    .await?;
    ok(json!({
        "project": decorated,
        "latest_team_revision": latest_rev,
        "members": member_views,
        "conversations": conversations_json,
        "artifacts": artifacts,
        "decisions": decisions,
        "usage": usage,
        "chain_notice": chain_notice,
        "latest_delivery": latest_delivery
    }))
}

async fn compute_chain_notice(state: &AppState, project_id: &str) -> Result<Option<Event>, ApiError> {
    let latest: Option<Event> = sqlx::query_as::<_, Event>(
        "SELECT * FROM events WHERE project_id = ? AND event_type IN ('chain.stop', 'chain.limit') ORDER BY id DESC LIMIT 1",
    )
    .bind(project_id)
    .fetch_optional(state.db())
    .await?;
    let Some(event) = latest else {
        return Ok(None);
    };
    let continued: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM messages WHERE project_id = ? AND sender_type = 'user' AND created_at > ?",
    )
    .bind(project_id)
    .bind(&event.created_at)
    .fetch_one(state.db())
    .await
    .unwrap_or(0);
    if continued > 0 {
        Ok(None)
    } else {
        Ok(Some(event))
    }
}

pub async fn pause_project(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let project = collab::get_project(&state, &id).await?;
    if project.status == "archived" {
        return Err(ApiError::bad("项目已归档，无法暂停"));
    }
    sqlx::query("UPDATE projects SET status = 'paused', updated_at = ? WHERE id = ?")
        .bind(now())
        .bind(&id)
        .execute(state.db())
        .await?;
    cancel_project_tokens(&state, &id);
    sqlx::query("UPDATE project_members SET status = 'idle', current_work = '' WHERE project_id = ? AND status = 'working'")
        .bind(&id)
        .execute(state.db())
        .await?;
    collab::emit_event(&state, Some(&id), None, "project.paused", "项目已暂停，正在等待用户恢复", json!({})).await;
    state.broadcast(Some(&id), "project", json!({ "project_id": id, "status": "paused" }));
    state.notify_scheduler();
    let project = collab::get_project(&state, &id).await?;
    ok(json!({ "project": decorate_project(&state, &project).await }))
}

pub async fn resume_project(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let project = collab::get_project(&state, &id).await?;
    if project.status == "archived" {
        return Err(ApiError::bad("项目已归档，无法恢复"));
    }
    if project.budget_limit_usd > 0.0 && project.budget_used_usd >= project.budget_limit_usd {
        return Err(ApiError::bad(
            "项目预算已达到上限，请先调整预算上限（高于已用额度或不设上限）或处理预算审批后再恢复运行",
        ));
    }
    sqlx::query("DELETE FROM settings WHERE key = ?")
        .bind(format!("budget_paused:{id}"))
        .execute(state.db())
        .await?;
    sqlx::query("UPDATE projects SET status = 'active', updated_at = ?, last_activity_at = ? WHERE id = ?")
        .bind(now())
        .bind(now())
        .bind(&id)
        .execute(state.db())
        .await?;
    collab::emit_event(&state, Some(&id), None, "project.resumed", "项目已恢复运行", json!({})).await;
    state.broadcast(Some(&id), "project", json!({ "project_id": id, "status": "active" }));
    state.notify_scheduler();
    let project = collab::get_project(&state, &id).await?;
    ok(json!({ "project": decorate_project(&state, &project).await }))
}

pub async fn archive_project(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let _project = collab::get_project(&state, &id).await?;
    sqlx::query("UPDATE projects SET status = 'archived', updated_at = ? WHERE id = ?")
        .bind(now())
        .bind(&id)
        .execute(state.db())
        .await?;
    cancel_project_tokens(&state, &id);
    sqlx::query("UPDATE project_members SET status = 'idle', current_work = '' WHERE project_id = ? AND status = 'working'")
        .bind(&id)
        .execute(state.db())
        .await?;
    sqlx::query("UPDATE inbox SET status = 'cancelled' WHERE project_id = ? AND status = 'pending'")
        .bind(&id)
        .execute(state.db())
        .await?;
    state.clear_project_quota_waits(&id);
    state.clear_project_recovery_waits(&id);
    collab::emit_event(&state, Some(&id), None, "project.archived", "项目已归档", json!({})).await;
    state.broadcast(Some(&id), "project", json!({ "project_id": id, "status": "archived" }));
    state.notify_scheduler();
    let project = collab::get_project(&state, &id).await?;
    ok(json!({ "project": decorate_project(&state, &project).await }))
}

#[derive(Debug, Deserialize)]
pub struct RejectInput {
    pub feedback: Option<String>,
}

pub async fn accept_project(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let project = collab::get_project(&state, &id).await?;
    if project.status == "archived" {
        return Err(ApiError::bad("项目已归档，无法验收"));
    }
    if !project.delivery_submitted {
        return Err(ApiError::bad("项目当前没有待验收的交付"));
    }
    if project.accepted_at.is_some() {
        return Err(ApiError::bad("项目已完成验收"));
    }
    let ts = now();
    sqlx::query(
        "UPDATE projects SET accepted_at = ?, updated_at = ?, last_activity_at = ? WHERE id = ?",
    )
    .bind(&ts)
    .bind(&ts)
    .bind(&ts)
    .bind(&id)
    .execute(state.db())
    .await?;
    sqlx::query(
        "UPDATE inbox SET status = 'cancelled' WHERE project_id = ? AND status = 'pending' AND trigger_type <> 'user_message'",
    )
    .bind(&id)
    .execute(state.db())
    .await?;
    state.clear_project_quota_waits(&id);
    state.clear_project_recovery_waits(&id);
    state.broadcast(
        Some(&id),
        "project",
        json!({ "project_id": id, "delivery_submitted": true, "accepted_at": ts }),
    );
    state.notify_scheduler();
    let project = collab::get_project(&state, &id).await?;
    ok(json!({ "project": decorate_project(&state, &project).await }))
}

pub async fn reject_project(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<RejectInput>,
) -> ApiResult {
    let project = collab::get_project(&state, &id).await?;
    if project.status == "archived" {
        return Err(ApiError::bad("项目已归档，无法退回"));
    }
    if !project.delivery_submitted {
        return Err(ApiError::bad("项目当前没有待验收的交付"));
    }
    if project.accepted_at.is_some() {
        return Err(ApiError::bad("项目已验收，无法退回"));
    }
    let feedback = input.feedback.unwrap_or_default().trim().to_string();
    if feedback.is_empty() {
        return Err(ApiError::bad("请填写退回修改意见"));
    }
    if feedback.chars().count() > 4000 {
        return Err(ApiError::bad("退回修改意见不能超过 4000 字"));
    }
    let ts = now();
    sqlx::query(
        "UPDATE projects SET delivery_submitted = 0, accepted_at = NULL, updated_at = ?, last_activity_at = ? WHERE id = ?",
    )
    .bind(&ts)
    .bind(&ts)
    .bind(&id)
    .execute(state.db())
    .await?;
    collab::restore_delivery_paused_schedules(&state, &id).await?;
    let message = collab::user_send_message(&state, &id, &format!("【验收退回】{feedback}")).await?;
    state.broadcast(Some(&id), "project", json!({ "project_id": id, "delivery_submitted": false, "accepted_at": null }));
    state.broadcast(Some(&id), "message", json!({ "message_id": message.id, "conversation_id": message.conversation_id }));
    state.notify_scheduler();
    let project = collab::get_project(&state, &id).await?;
    ok(json!({ "project": decorate_project(&state, &project).await, "message": message }))
}

pub async fn update_project_team(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let project = collab::get_project(&state, &id).await?;
    let team = sqlx::query_as::<_, Team>("SELECT * FROM teams WHERE id = ?")
        .bind(&project.team_id)
        .fetch_optional(state.db())
        .await?
        .ok_or_else(|| ApiError::not_found("团队不存在"))?;
    let snapshot_text: Option<String> = sqlx::query_scalar(
        "SELECT snapshot FROM team_revisions WHERE team_id = ? ORDER BY revision DESC LIMIT 1",
    )
    .bind(&project.team_id)
    .fetch_optional(state.db())
    .await?;
    let snapshot: Value = match snapshot_text {
        Some(text) => serde_json::from_str(&text).unwrap_or(json!({})),
        None => team_json(&state, &team).await?,
    };
    let existing = collab::list_members(&state, &id).await?;
    sync_members_from_snapshot(&state, &id, &snapshot, &existing).await?;
    sqlx::query(
        "UPDATE projects SET team_name = ?, team_revision = ?, team_snapshot = ?, updated_at = ?, last_activity_at = ? WHERE id = ?",
    )
    .bind(&team.name)
    .bind(team.revision)
    .bind(snapshot.to_string())
    .bind(now())
    .bind(now())
    .bind(&id)
    .execute(state.db())
    .await?;
    collab::emit_event(
        &state,
        Some(&id),
        None,
        "team.updated",
        &format!("项目已更新到团队「{}」v{}", team.name, team.revision),
        json!({ "team_id": team.id, "revision": team.revision }),
    )
    .await;
    state.broadcast(Some(&id), "project", json!({ "project_id": id, "team_revision": team.revision }));
    state.notify_scheduler();
    let project = collab::get_project(&state, &id).await?;
    ok(json!({ "project": decorate_project(&state, &project).await }))
}
