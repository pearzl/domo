use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use anyhow::Result;
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::SqlitePool;

use crate::models::{new_id, now};

pub async fn init_pool(path: &Path) -> Result<SqlitePool> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(10));
    // 本地单用户应用使用单连接池：避免 SQLite schema 变更后旧连接/预编译语句缓存元数据不一致。
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    Ok(pool)
}

pub async fn migrate(pool: &SqlitePool) -> Result<()> {
    let schema = r#"
CREATE TABLE IF NOT EXISTS agent_profiles (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  command TEXT NOT NULL,
  args TEXT NOT NULL DEFAULT '[]',
  env TEXT NOT NULL DEFAULT '{}',
  default_model TEXT NOT NULL DEFAULT '',
  models TEXT NOT NULL DEFAULT '[]',
  status TEXT NOT NULL DEFAULT 'unknown',
  status_message TEXT NOT NULL DEFAULT '',
  capabilities TEXT NOT NULL DEFAULT '{}',
  last_checked_at TEXT,
  is_builtin INTEGER NOT NULL DEFAULT 0,
  protocol TEXT NOT NULL DEFAULT 'acp',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS teams (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  conventions TEXT NOT NULL DEFAULT '',
  knowledge TEXT NOT NULL DEFAULT '',
  revision INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS team_roles (
  id TEXT PRIMARY KEY,
  team_id TEXT NOT NULL,
  role_key TEXT NOT NULL,
  kind TEXT NOT NULL DEFAULT 'role',
  name TEXT NOT NULL,
  title TEXT NOT NULL DEFAULT '',
  description TEXT NOT NULL DEFAULT '',
  responsibilities TEXT NOT NULL DEFAULT '',
  working_style TEXT NOT NULL DEFAULT '',
  agent_profile_id TEXT,
  model TEXT NOT NULL DEFAULT '',
  skills TEXT NOT NULL DEFAULT '[]',
  mcp TEXT NOT NULL DEFAULT '[]',
  knowledge TEXT NOT NULL DEFAULT '',
  sort_order INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_team_roles_team ON team_roles(team_id);

CREATE TABLE IF NOT EXISTS team_revisions (
  id TEXT PRIMARY KEY,
  team_id TEXT NOT NULL,
  revision INTEGER NOT NULL,
  snapshot TEXT NOT NULL,
  note TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_team_revisions_team ON team_revisions(team_id);

CREATE TABLE IF NOT EXISTS projects (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  goal TEXT NOT NULL DEFAULT '',
  background TEXT NOT NULL DEFAULT '',
  expected_outcome TEXT NOT NULL DEFAULT '',
  constraints TEXT NOT NULL DEFAULT '',
  workspace_path TEXT NOT NULL DEFAULT '',
  baseline_branch TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL DEFAULT 'active',
  delivery_submitted INTEGER NOT NULL DEFAULT 0,
  team_id TEXT NOT NULL,
  team_name TEXT NOT NULL DEFAULT '',
  team_revision INTEGER NOT NULL DEFAULT 1,
  team_snapshot TEXT NOT NULL DEFAULT '{}',
  guardrails TEXT NOT NULL DEFAULT '',
  budget_limit_usd REAL NOT NULL DEFAULT 0,
  budget_used_usd REAL NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  last_activity_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS project_members (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  team_role_id TEXT,
  role_key TEXT NOT NULL,
  kind TEXT NOT NULL DEFAULT 'role',
  name TEXT NOT NULL,
  title TEXT NOT NULL DEFAULT '',
  description TEXT NOT NULL DEFAULT '',
  responsibilities TEXT NOT NULL DEFAULT '',
  working_style TEXT NOT NULL DEFAULT '',
  agent_profile_id TEXT,
  model TEXT NOT NULL DEFAULT '',
  skills TEXT NOT NULL DEFAULT '[]',
  mcp TEXT NOT NULL DEFAULT '[]',
  knowledge TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL DEFAULT 'idle',
  current_work TEXT NOT NULL DEFAULT '',
  session_id TEXT,
  token TEXT NOT NULL,
  sort_order INTEGER NOT NULL DEFAULT 0,
  last_active_at TEXT,
  created_at TEXT NOT NULL,
  current_depth INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_members_project ON project_members(project_id);

CREATE TABLE IF NOT EXISTS conversations (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  title TEXT NOT NULL DEFAULT '',
  parent_id TEXT,
  member_a_id TEXT,
  member_b_id TEXT,
  created_by TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_conversations_project ON conversations(project_id);

CREATE TABLE IF NOT EXISTS messages (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  conversation_id TEXT NOT NULL,
  sender_type TEXT NOT NULL DEFAULT 'member',
  sender_member_id TEXT,
  sender_name TEXT NOT NULL DEFAULT '',
  kind TEXT NOT NULL DEFAULT 'chat',
  title TEXT,
  content TEXT NOT NULL DEFAULT '',
  refs TEXT NOT NULL DEFAULT '{}',
  mentions TEXT NOT NULL DEFAULT '[]',
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_conv ON messages(conversation_id, created_at);
CREATE INDEX IF NOT EXISTS idx_messages_project ON messages(project_id, created_at);

CREATE TABLE IF NOT EXISTS work_items (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  title TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL DEFAULT 'todo',
  owner_member_id TEXT,
  priority TEXT NOT NULL DEFAULT 'normal',
  note TEXT NOT NULL DEFAULT '',
  created_by TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_work_items_project ON work_items(project_id);

CREATE TABLE IF NOT EXISTS artifacts (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  member_id TEXT,
  title TEXT NOT NULL,
  kind TEXT NOT NULL DEFAULT 'doc',
  path TEXT,
  description TEXT NOT NULL DEFAULT '',
  content TEXT,
  url TEXT,
  version INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_artifacts_project ON artifacts(project_id);

CREATE TABLE IF NOT EXISTS decisions (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  created_by_member_id TEXT,
  created_by_name TEXT NOT NULL DEFAULT '',
  kind TEXT NOT NULL DEFAULT 'decision',
  title TEXT NOT NULL,
  background TEXT NOT NULL DEFAULT '',
  options TEXT NOT NULL DEFAULT '[]',
  recommendation TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL DEFAULT 'open',
  chosen_option INTEGER,
  chosen_label TEXT,
  user_response TEXT,
  resolved_at TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_decisions_project ON decisions(project_id);

CREATE TABLE IF NOT EXISTS memories (
  id TEXT PRIMARY KEY,
  project_id TEXT,
  team_id TEXT,
  scope TEXT NOT NULL DEFAULT 'project',
  category TEXT NOT NULL DEFAULT '事实',
  content TEXT NOT NULL,
  source TEXT NOT NULL DEFAULT '',
  updated_by TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_memories_project ON memories(project_id);

CREATE TABLE IF NOT EXISTS events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project_id TEXT,
  member_id TEXT,
  member_name TEXT,
  event_type TEXT NOT NULL,
  summary TEXT NOT NULL DEFAULT '',
  data TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_events_project ON events(project_id, id);

CREATE TABLE IF NOT EXISTS usage (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  member_id TEXT,
  member_name TEXT NOT NULL DEFAULT '',
  model TEXT NOT NULL DEFAULT '',
  input_tokens INTEGER NOT NULL DEFAULT 0,
  output_tokens INTEGER NOT NULL DEFAULT 0,
  cost_usd REAL NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_usage_project ON usage(project_id);

CREATE TABLE IF NOT EXISTS inbox (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  member_id TEXT NOT NULL,
  trigger_type TEXT NOT NULL,
  source_message_id TEXT,
  conversation_id TEXT,
  payload TEXT NOT NULL DEFAULT '{}',
  status TEXT NOT NULL DEFAULT 'pending',
  depth INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_inbox_member ON inbox(member_id, status);

CREATE TABLE IF NOT EXISTS settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS domo_messages (
  id TEXT PRIMARY KEY,
  role TEXT NOT NULL,
  content TEXT NOT NULL DEFAULT '',
  draft TEXT NOT NULL DEFAULT '{}',
  meta TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL
);
"#;
    sqlx::raw_sql(schema).execute(pool).await?;
    // 兼容旧数据库：agent_profiles 早期没有 protocol 列
    let has_protocol: bool = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM pragma_table_info('agent_profiles') WHERE name = 'protocol'",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(0)
        > 0;
    if !has_protocol {
        let _ = sqlx::query("ALTER TABLE agent_profiles ADD COLUMN protocol TEXT NOT NULL DEFAULT 'acp'")
            .execute(pool)
            .await;
    }
    Ok(())
}

fn role_json(role: &Value) -> Value {
    role.clone()
}

pub async fn seed(pool: &SqlitePool) -> Result<()> {
    let profile_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM agent_profiles")
        .fetch_one(pool)
        .await?;
    let _ = profile_count;
    // 团队的默认 Agent：使用已自动发现/已登记的第一个真实 Agent；若本机没有任何 Agent，则为空，稍后由用户在「Agent 接入」中补充。
    let default_profile_id: Option<String> = sqlx::query_scalar::<_, String>(
        "SELECT id FROM agent_profiles ORDER BY rowid ASC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;

    let team_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM teams")
        .fetch_one(pool)
        .await?;
    if team_count == 0 {
        let team_id = new_id("team");
        let ts = now();
        let conventions = "以项目目标、约束与用户的把关规则为准。角色之间直接、简洁地用自然语言沟通，结论和进展同步到团队频道；交付必须引用可验证的真实产物；遇到需要用户拍板或超出授权边界的事项，交给助理发起决策请求。";
        let knowledge = "所有交付物写入项目工作区的 domo-output/ 目录，并在消息中引用路径。回复用户时先给结论，再给关键依据。";
        sqlx::query(
            "INSERT INTO teams (id, name, description, conventions, knowledge, revision, created_at, updated_at) VALUES (?, ?, ?, ?, ?, 1, ?, ?)",
        )
        .bind(&team_id)
        .bind("产品迭代小组")
        .bind("一支小而完整的软件产品团队：产品、设计、研发、测试、运营，以及对用户负责的团队助理。")
        .bind(conventions)
        .bind(knowledge)
        .bind(&ts)
        .bind(&ts)
        .execute(pool)
        .await?;

        let role_defs: Vec<Value> = vec![
            json!({
                "role_key": "assistant", "kind": "assistant", "name": "小助", "title": "团队助理",
                "description": "团队面向用户的唯一接口与项目经理，负责理解用户、维护项目全局、协调团队并汇总汇报。",
                "responsibilities": "与用户沟通澄清目标与验收标准；维护项目简报、计划与进展；把工作分派给合适的角色；追踪未决问题；汇总阶段进展与最终交付；发起需要用户拍板的决策。",
                "working_style": "先给结论，再给关键依据；不倾倒原始日志，不替角色做专业工作；分派任务时说明目标、边界与期望产物。",
                "knowledge": "你是用户与团队之间的接口。用户的每一条消息都要被理解并转化为团队可执行的动作或明确的回应。"
            }),
            json!({
                "role_key": "product", "kind": "role", "name": "产品经理", "title": "产品经理",
                "description": "负责把项目目标转化为清晰的产品方案与验收标准。",
                "responsibilities": "梳理用户场景与核心问题；输出需求说明、范围边界与验收标准；在设计与研发出现分歧时给出产品判断。",
                "working_style": "从用户价值和场景出发，明确取舍；用简洁的自然语言写清要做什么、不做什么、如何验收。",
                "knowledge": "交付物：domo-output/product-spec.md，包含目标、用户场景、范围、功能要点和验收标准。"
            }),
            json!({
                "role_key": "design", "kind": "role", "name": "设计师", "title": "体验设计师",
                "description": "负责交互流程与界面原型，保证方案可用、清晰、一致。",
                "responsibilities": "设计核心流程与关键页面；输出可预览的 HTML 原型；关注信息层级、状态反馈与空态/异常态。",
                "working_style": "先保证核心路径可用，再打磨细节；原型要能直接在浏览器中打开体验。",
                "knowledge": "交付物：domo-output/prototype.html，一个可直接打开的交互原型，并附设计说明。"
            }),
            json!({
                "role_key": "dev", "kind": "role", "name": "研发工程师", "title": "研发工程师",
                "description": "负责技术方案与实现，确保交付物可运行、可维护。",
                "responsibilities": "评估技术可行性与约束；给出实现方案并落地代码或文档；修复测试发现的问题；说明变更范围与验证方式。",
                "working_style": "先给方案与风险，再动手实现；小步提交、说明改动与如何验证；遇到需求歧义主动与产品/测试沟通。",
                "knowledge": "交付物：domo-output/dev-notes.md（技术方案、实现说明与验证步骤），必要时在 domo-output/src/ 下写示例代码。"
            }),
            json!({
                "role_key": "qa", "kind": "role", "name": "测试工程师", "title": "测试工程师",
                "description": "负责验证交付物是否满足目标与验收标准，暴露风险。",
                "responsibilities": "根据目标与方案设计测试场景；检查产物的完整性与可验证性；发现的问题直接反馈给对应角色并跟踪闭环。",
                "working_style": "以事实和可复现步骤说话；问题先分级再反馈；验证通过后给出明确结论。",
                "knowledge": "交付物：domo-output/test-report.md，包含测试范围、用例、结果、遗留风险。"
            }),
            json!({
                "role_key": "ops", "kind": "role", "name": "运营", "title": "运营",
                "description": "负责交付后的上线/推广/运营落地考虑，补齐用户视角。",
                "responsibilities": "梳理发布与运营准备事项；给出推广、反馈收集与迭代建议；识别对外动作并提醒需要用户确认。",
                "working_style": "面向真实使用场景，关注可执行的动作与指标；对外发布类动作必须提请用户确认。",
                "knowledge": "交付物：domo-output/ops-plan.md，包含发布检查清单、推广与反馈收集建议。"
            }),
        ];

        let mut snapshot_roles: Vec<Value> = Vec::new();
        for (idx, def) in role_defs.iter().enumerate() {
            let role_id = new_id("tr");
            let role_key = def["role_key"].as_str().unwrap_or("role");
            let kind = def["kind"].as_str().unwrap_or("role");
            let name = def["name"].as_str().unwrap_or("成员");
            let title = def["title"].as_str().unwrap_or("");
            let description = def["description"].as_str().unwrap_or("");
            let responsibilities = def["responsibilities"].as_str().unwrap_or("");
            let working_style = def["working_style"].as_str().unwrap_or("");
            let knowledge = def["knowledge"].as_str().unwrap_or("");
            let model = "";
            sqlx::query(
                "INSERT INTO team_roles (id, team_id, role_key, kind, name, title, description, responsibilities, working_style, agent_profile_id, model, skills, mcp, knowledge, sort_order)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, '[]', '[]', ?, ?)",
            )
            .bind(&role_id)
            .bind(&team_id)
            .bind(role_key)
            .bind(kind)
            .bind(name)
            .bind(title)
            .bind(description)
            .bind(responsibilities)
            .bind(working_style)
            .bind(&default_profile_id)
            .bind(model)
            .bind(knowledge)
            .bind(idx as i64)
            .execute(pool)
            .await?;
            snapshot_roles.push(json!({
                "id": role_id, "team_id": team_id, "role_key": role_key, "kind": kind, "name": name,
                "title": title, "description": description, "responsibilities": responsibilities,
                "working_style": working_style, "agent_profile_id": default_profile_id.clone(), "model": model,
                "skills": [], "mcp": [], "knowledge": knowledge, "sort_order": idx
            }));
        }
        let snapshot = json!({
            "id": team_id,
            "name": "产品迭代小组",
            "description": "一支小而完整的软件产品团队：产品、设计、研发、测试、运营，以及对用户负责的团队助理。",
            "conventions": conventions,
            "knowledge": knowledge,
            "revision": 1,
            "roles": snapshot_roles
        });
        sqlx::query(
            "INSERT INTO team_revisions (id, team_id, revision, snapshot, note, created_at) VALUES (?, ?, 1, ?, ?, ?)",
        )
        .bind(new_id("rev"))
        .bind(&team_id)
        .bind(snapshot.to_string())
        .bind("初始版本")
        .bind(&ts)
        .execute(pool)
        .await?;
    }

    let mem_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memories WHERE scope = 'user'")
        .fetch_one(pool)
        .await?;
    if mem_count == 0 {
        let ts = now();
        sqlx::query(
            "INSERT INTO memories (id, scope, category, content, source, updated_by, created_at, updated_at) VALUES (?, 'user', ?, ?, ?, ?, ?, ?)",
        )
        .bind(new_id("mem"))
        .bind("沟通偏好")
        .bind("汇报先给结论，再给关键依据；不需要把过程日志原样发给我。")
        .bind("初始默认")
        .bind("系统")
        .bind(&ts)
        .bind(&ts)
        .execute(pool)
        .await?;
    }
    let _ = role_json;
    Ok(())
}
