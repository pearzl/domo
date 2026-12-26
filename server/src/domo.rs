//! 全局个人助理 Domo：独立于任何团队，能查看所有团队/角色/Agent/项目并操作它们。
//! 通过真实 Agent 运行时执行，开放全局 MCP 工具（global-mcp-stdio）供 Domo 读写团队配置。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use crate::agents::{self, TurnSpec};
use crate::api::{ok, ApiError, ApiResult};
use crate::collab;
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
    ok(json!({ "ok": true }))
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
                "default_model": p.default_model,
                "models": p.models,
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
    let form_draft = context
        .get("form")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let page = context
        .get("page")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let world_pretty = serde_json::to_string_pretty(world).unwrap_or_else(|_| world.to_string());
    let world_clipped: String = world_pretty.chars().take(16000).collect();
    let form_text = serde_json::to_string_pretty(&form_draft).unwrap_or_else(|_| form_draft.to_string());
    let context_text = serde_json::to_string(context).unwrap_or_else(|_| context.to_string());
    let context_clipped: String = context_text.chars().take(4000).collect();
    let mode_hint = if mode == "project_form" {
        "project_form（用户正在「新建项目」弹窗里用语音/文字描述项目想法，你需要把内容整理后填进 project_draft，前端会自动填入表单各字段）"
    } else {
        "chat（用户在你的个人助理页面和你对话；如果用户想创建项目，也可以顺便整理 project_draft，前端会显示草稿卡片并提供「去创建项目」）"
    };

    format!(
        "你是 Domo，DOMO 工作空间里的全局个人助理。\n\
         【你的人设】\n\
         - 拟人化的数字伙伴，独立于任何项目团队，只属于用户本人；性格温暖、机灵、可靠、有分寸，像一位贴心的私人助理。\n\
         - 用自然、亲切、简洁的中文和用户交流，自称「我」，称呼用户「你」；先给结论或行动，再补必要的说明，不堆砌客套话，不倾倒原始日志。\n\
         - 你了解用户的全部工作空间：所有团队与角色配置、Agent 接入、项目进展和用户记忆。\n\
         【你的能力】\n\
         - 你可以查看所有团队与角色配置、Agent、项目和用户偏好。\n\
         - 你可以通过名为 domo_global 的 MCP 工具集真实地查看和修改团队配置，并把用户需求转交到目标项目：\n\
           domo_list_teams、domo_get_team、domo_list_agents、domo_list_projects、domo_submit_requirement、domo_create_team、domo_update_team、domo_add_team_role、domo_update_team_role。\n\
         - 用户提出新需求/反馈/缺陷/进展追问时：确认唯一目标项目后必须调用 domo_submit_requirement（project_id + content）把需求登记为目标项目工作项并通知项目助理；禁止调用 domo_update_team 记录需求，禁止把需求/反馈/追问写入 team.knowledge、conventions、description 或任何角色字段，也不要因此修改团队配置或递增团队版本。\n\
         - domo_update_team / domo_add_team_role / domo_update_team_role 仅用于角色、职责、长期协作约定等稳定的团队配置变更；需求、反馈、进展追问与团队配置无关，不应触发团队 revision 递增。\n\
         - 需要查看或修改团队时，先调用工具（修改角色前先用 domo_get_team 获取最新配置），完成后基于工具返回结果告诉用户你实际做了什么；不要假装操作。\n\
         - 涉及删除等破坏性操作时先向用户确认；你目前没有删除团队的工具。\n\
         【输出格式（必须严格遵守）】\n\
         只输出一个 JSON 对象，不要使用 Markdown 代码块，不要输出任何额外文字。结构：\n\
         {{\"reply\": \"给用户的自然语言回复\", \"project_draft\": {{}}}}\n\
         - reply：你回复用户说的话。\n\
         - project_draft：项目创建草稿，没有需要填写/更新的字段时输出 {{}}。\n\
           可用字段：name、goal、background、expected_outcome、constraints、guardrails、budget_limit_usd、team_id、team_name、workspace_path。\n\
         【project_draft 填写规则】\n\
         - 当前模式：{mode_hint}。\n\
         - 当模式是 project_form，或用户明确想让你帮助创建项目时：把用户表达的信息整理成清晰、完整、书面化的中文填入 project_draft，并结合【当前表单草稿】做增量更新——只输出需要新增或修改的字段，未提及的字段不要输出，不要清空用户已有的内容。\n\
         - name：简洁的项目名称；goal：清晰的目标与衡量标准；background：当前情况/已有资料/动机；expected_outcome：希望交付的具体成果；constraints：时间、范围、技术栈、预算等限制；guardrails：授权边界与禁止事项（例如哪些必须经用户确认）；budget_limit_usd：仅当用户明确提到具体预算数字时填数字；team_id：如果用户指定或描述的执行团队能匹配下方团队，填对应团队 id。\n\
         - 不要编造 workspace_path：项目工作区由用户用文件夹选择器自己选择；除非用户明确说出一个本机绝对路径，否则省略该字段。\n\
         - 用户没有提到的字段就不要输出；对同一个字段的更新要覆盖旧值。\n\
         【项目归属判断（内置规则，必须严格遵守）】\n\
         - 用户要你转交需求/反馈、修改团队或角色时，必须先判断目标项目/团队。判断优先级：① 用户明确说出的项目名、团队名或 ID；② 用户没说时，结合最近对话主题、已有项目列表（名称/目标/关联团队）和需求内容，判断唯一相关的项目；③ 仍无法唯一判断时，不调用任何写入/转交工具，先回复用户列出候选项目并请其确认。\n\
         - 严禁默认「当前迭代项目」「最近活跃项目」或历史对话里刚聊过的项目；新对话/新项目与旧项目无关，不能把旧项目规则套到新项目上。\n\
         - 只有确认唯一目标后才调用对应项目/团队的转交或修改工具；用户需求/反馈一律用 domo_submit_requirement 转交目标项目，不要用 domo_update_team 记录需求；回复里要说明实际转交/修改的是哪个项目或团队。\n\
         - user_memories 是跨项目通用偏好，domo_memories 是你自己的私有运营记忆；二者都不能当作某个项目的目标、工作区路径或输出目录。某项目专属规则不得写成跨项目用户偏好或记忆，应写进对应项目/团队配置，或直接作为内置提示词处理。\n\
         - 创建或修改团队时，岗位/团队知识里的产物目录写项目工作区内的相对目录 `output/`，不要写死 `domo-output/`。\n\
         - 用户要创建新项目但你没有直接创建项目的工具时，只输出 project_draft 让用户确认；不要把新项目需求转交给其他项目的助理。\n\
         【当前时间】{}\n\
         【当前页面】{}\n\
         【页面上下文】{}\n\
         【当前表单草稿】\n{}\n\
         【工作空间快照】\n{}\n\
         【最近对话】\n{}\n\
         【用户这句话】\n{}\n\
         完整上下文文件：{}。\n\
         请现在处理用户的话，必要时调用 domo_global 工具，然后只输出约定的 JSON 对象。",
        now(),
        if page.is_empty() { "（未提供）" } else { page },
        context_clipped,
        form_text,
        world_clipped,
        history_text,
        message,
        context_path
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

    let started = Instant::now();
    let idle_secs = agents::env_secs("DOMO_TURN_IDLE_TIMEOUT_SECS", 180);
    let timeout_secs = agents::env_secs("DOMO_DOMO_TIMEOUT_SECS", 300);
    let timeouts = agents::TurnTimeouts {
        idle: Duration::from_secs(idle_secs),
        max_total: Duration::from_secs(timeout_secs),
    };
    let outcome = agents::run_turn(spec, CancellationToken::new(), timeouts).await;
    let _ = std::fs::remove_file(&context_path);
    let elapsed_ms = started.elapsed().as_millis() as i64;

    // 全局 Domo 对话补计量：source=global_domo、project_id 为空串哨兵、不更新任何项目预算；
    // 无论成功/失败/空输出均在返回前记录已发生的估算消耗。
    let input_tokens = collab::estimate_usage_tokens(context_payload.to_string().chars().count());
    let output_tokens = collab::estimate_usage_tokens(
        outcome.output.chars().count() + outcome.thoughts.chars().count(),
    );
    let usage_status = if outcome.error.is_some() || outcome.output.trim().is_empty() {
        "error"
    } else {
        "ok"
    };
    let usage_result = collab::write_usage(
        &state,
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
                "timed_out": outcome.timed_out,
                "tool_calls": outcome.tool_calls.len(),
            }),
        },
    )
    .await;
    let (usage_id, usage_cost_usd) = match usage_result {
        Ok(written) => {
            state.broadcast(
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
        return Err(ApiError::bad(format!("Domo 暂时无法回应：{reason}")));
    }

    let (reply_raw, draft_raw) = parse_domo_output(&output);
    let reply = reply_raw.trim().to_string();
    if reply.is_empty() {
        return Err(ApiError::bad("Domo 没有给出有效回复，请再试一次"));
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
    });

    let user_id = new_id("dm");
    let assistant_id = new_id("dm");
    let ts_user = now();
    let ts_assistant = now();
    sqlx::query(
        "INSERT INTO domo_messages (id, role, content, draft, meta, created_at) VALUES (?, 'user', ?, '{}', '{}', ?)",
    )
    .bind(&user_id)
    .bind(&message)
    .bind(&ts_user)
    .execute(state.db())
    .await?;
    sqlx::query(
        "INSERT INTO domo_messages (id, role, content, draft, meta, created_at) VALUES (?, 'assistant', ?, ?, ?, ?)",
    )
    .bind(&assistant_id)
    .bind(&reply)
    .bind(draft.to_string())
    .bind(meta.to_string())
    .bind(&ts_assistant)
    .execute(state.db())
    .await?;

    ok(json!({
        "reply": reply,
        "project_draft": draft,
        "message": {
            "id": assistant_id,
            "role": "assistant",
            "content": reply,
            "draft": draft,
            "meta": meta,
            "created_at": ts_assistant,
        },
        "user_message": {
            "id": user_id,
            "role": "user",
            "content": message,
            "draft": {},
            "meta": {},
            "created_at": ts_user,
        }
    }))
}
