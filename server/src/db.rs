use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::SqlitePool;

use crate::models::{new_id, now};

/// 当前数据库 schema 版本；通过 SQLite `PRAGMA user_version` 记录。
pub const SCHEMA_VERSION: i64 = 11;

/// 旧版 v0.1 数据库的特征表；出现任意一个即视为不兼容旧库。
const LEGACY_TABLES: &[&str] = &[
    "agents",
    "project_agents",
    "task_agents",
    "default_team",
    "tasks",
    "jobs",
    "replan_cleanup",
];

/// 当前版本全部表及其必需字段（agent_profiles.protocol 为可增量迁移字段）。
const REQUIRED_SCHEMA: &[(&str, &[&str])] = &[
    (
        "agent_profiles",
        &[
            "id", "name", "description", "command", "args", "env", "default_model", "models",
            "disabled_models", "status", "status_message", "capabilities", "last_checked_at",
            "is_builtin", "protocol", "created_at", "updated_at",
        ],
    ),
    (
        "teams",
        &[
            "id", "name", "description", "conventions", "knowledge", "revision", "created_at",
            "updated_at",
        ],
    ),
    (
        "team_roles",
        &[
            "id", "team_id", "role_key", "kind", "name", "title", "description",
            "responsibilities", "working_style", "agent_profile_id", "model", "skills", "mcp",
            "knowledge", "sort_order",
        ],
    ),
    (
        "team_revisions",
        &["id", "team_id", "revision", "snapshot", "note", "created_at"],
    ),
    (
        "projects",
        &[
            "id", "name", "goal", "background", "expected_outcome", "constraints",
            "workspace_path", "output_dir", "status", "delivery_submitted", "accepted_at",
            "team_id", "team_name", "team_revision", "team_snapshot", "guardrails",
            "budget_limit_usd", "budget_used_usd", "created_at", "updated_at",
            "last_activity_at",
        ],
    ),
    (
        "project_members",
        &[
            "id", "project_id", "team_role_id", "role_key", "kind", "name", "title",
            "description", "responsibilities", "working_style", "agent_profile_id", "model",
            "skills", "mcp", "knowledge", "status", "current_work", "session_id", "token",
            "sort_order", "last_active_at", "created_at", "current_depth",
        ],
    ),
    (
        "conversations",
        &[
            "id", "project_id", "kind", "title", "parent_id", "member_a_id", "member_b_id",
            "created_by", "created_at", "updated_at",
        ],
    ),
    (
        "messages",
        &[
            "id", "project_id", "conversation_id", "sender_type", "sender_member_id",
            "sender_name", "kind", "title", "content", "refs", "mentions", "created_at",
        ],
    ),
    (
        "work_items",
        &[
            "id", "project_id", "title", "description", "status", "owner_member_id", "priority",
            "note", "waiting_on", "created_by", "created_at", "updated_at",
        ],
    ),
    (
        "artifacts",
        &[
            "id", "project_id", "member_id", "title", "kind", "path", "description", "content",
            "url", "version", "created_at", "updated_at",
        ],
    ),
    (
        "decisions",
        &[
            "id", "project_id", "created_by_member_id", "created_by_name", "kind", "title",
            "background", "options", "recommendation", "status", "chosen_option",
            "chosen_label", "user_response", "resolved_at", "created_at",
        ],
    ),
    (
        "memories",
        &[
            "id", "project_id", "team_id", "scope", "category", "content", "source",
            "updated_by", "created_at", "updated_at", "status", "superseded_by",
            "archived_at", "pinned",
        ],
    ),
    (
        "events",
        &[
            "id", "project_id", "member_id", "member_name", "event_type", "summary", "data",
            "created_at",
        ],
    ),
    (
        "usage",
        &[
            "id", "project_id", "member_id", "member_name", "model", "input_tokens",
            "output_tokens", "cost_usd", "source", "agent_profile_id", "agent_name",
            "role_key", "project_name_snapshot", "input_rate_usd_per_m",
            "output_rate_usd_per_m", "price_version", "status", "duration_ms", "meta",
            "created_at",
        ],
    ),
    (
        "quotas",
        &[
            "id", "kind", "name", "agent_profile_id", "project_id", "token_limit",
            "cost_limit_usd", "period_type", "reset_day", "period_start",
            "warning_threshold", "subscription_cost_usd", "note", "enabled", "created_at",
            "updated_at",
        ],
    ),
    (
        "price_rules",
        &[
            "id", "model", "input_price_per_m", "output_price_per_m", "created_at",
            "updated_at",
        ],
    ),
    (
        "inbox",
        &[
            "id", "project_id", "member_id", "trigger_type", "source_message_id",
            "conversation_id", "payload", "status", "depth", "created_at",
        ],
    ),
    ("settings", &["key", "value"]),
    (
        "domo_messages",
        &["id", "role", "content", "draft", "meta", "created_at"],
    ),
    (
        "schedules",
        &[
            "id", "project_id", "member_id", "name", "prompt", "schedule_type",
            "interval_minutes", "daily_time", "enabled", "auto_paused", "next_run_at",
            "last_run_at", "created_at", "updated_at",
        ],
    ),
    (
        "member_turns",
        &[
            "id", "project_id", "member_id", "status", "summary", "model",
            "agent_profile_id", "started_at", "ended_at", "updated_at", "last_seq",
            "event_count", "error",
        ],
    ),
    (
        "member_turn_events",
        &[
            "id", "turn_id", "project_id", "member_id", "seq", "ts", "kind",
            "item_id", "summary", "payload", "created_at",
        ],
    ),
];

/// 在打开/写入任何数据前，以只读方式校验既有数据库是否与当前版本兼容。
/// - 全新的空库（或不存在的文件）直接通过；
/// - 旧版 v0.1 库、表/字段不完整、或版本高于当前程序时，返回中文错误并保持原库不做任何修改。
pub async fn validate_schema_path(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .map_err(|e| {
            anyhow!(
                "无法读取现有数据库：{}\n原因：{e}\n请确认数据库文件未被其他程序占用，或使用新的 DOMO_DATA_DIR（例如设置 DOMO_DATA_DIR=./data-v02）重新启动。",
                path.display()
            )
        })?;
    let checked: Result<()> = async {
        let existing: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        )
        .fetch_all(&pool)
        .await?;
        if existing.is_empty() {
            return Ok(());
        }
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&pool)
            .await
            .unwrap_or(0);
        if version > SCHEMA_VERSION {
            return Err(anyhow!(
                "数据库版本较新（schema v{version}），当前程序仅支持 v{SCHEMA_VERSION}，为避免损坏数据已停止启动。\n请升级 DOMO 程序，或备份后使用新的 DOMO_DATA_DIR。\n数据库路径：{}",
                path.display()
            ));
        }
        let legacy: Vec<&str> = LEGACY_TABLES
            .iter()
            .copied()
            .filter(|t| existing.iter().any(|name| name == t))
            .collect();
        if !legacy.is_empty() {
            return Err(anyhow!(
                "检测到旧版（v0.1）数据库结构（特征表：{}）。\n当前版本使用全新的数据库表结构，无法直接复用该数据目录；为避免破坏旧数据，DOMO 已停止启动且未修改该数据库。\n请先备份旧数据目录，然后使用新的 DOMO_DATA_DIR（例如设置 DOMO_DATA_DIR=./data-v02）重新启动。\n数据库路径：{}",
                legacy.join("、"),
                path.display()
            ));
        }
        let existing_set: HashSet<&str> = existing.iter().map(String::as_str).collect();
        // 旧版本允许缺少后续版本新增、并由 migrate 自动创建的表。
        let missing_tables: Vec<&str> = REQUIRED_SCHEMA
            .iter()
            .map(|(table, _)| *table)
            .filter(|table| !existing_set.contains(table))
            .filter(|table| {
                let migratable = (version < 4 && matches!(*table, "quotas" | "price_rules"))
                    || (version < 8 && *table == "schedules")
                    || (version < 11 && matches!(*table, "member_turns" | "member_turn_events"));
                !migratable
            })
            .collect();
        if !missing_tables.is_empty() {
            return Err(anyhow!(
                "现有数据库结构与当前版本不兼容：缺少数据表（{}）。\n为避免破坏旧数据，DOMO 已停止启动且未修改该数据库。\n请先备份旧数据目录，然后使用新的 DOMO_DATA_DIR（例如设置 DOMO_DATA_DIR=./data-v02）重新启动。\n数据库路径：{}",
                missing_tables.join("、"),
                path.display()
            ));
        }
        for (table, required) in REQUIRED_SCHEMA {
            // v0.2/v0.3 旧库允许缺少 v4 新增表（quotas/price_rules），由 migrate 创建。
            if !existing_set.contains(*table) {
                continue;
            }
            let columns: Vec<String> = sqlx::query_scalar(&format!(
                "SELECT name FROM pragma_table_info('{table}')"
            ))
            .fetch_all(&pool)
            .await?;
            let have: HashSet<&str> = columns.iter().map(String::as_str).collect();
            let mut missing: Vec<&str> = required
                .iter()
                .copied()
                .filter(|column| !have.contains(column))
                .collect();
            if *table == "agent_profiles" {
                // protocol 列由 migrate 增量补齐，属于可兼容旧 v0.2 库的字段。
                missing.retain(|column| *column != "protocol");
                if version < 10 {
                    // v9 → v10 增量迁移会补齐可用模型禁用名单字段。
                    missing.retain(|column| *column != "disabled_models");
                }
            }
            if *table == "memories" && version < 3 {
                // v0.2 → v0.3 增量迁移会补齐记忆治理新列，旧库校验阶段不视为不兼容。
                missing.retain(|column| {
                    !matches!(*column, "status" | "superseded_by" | "archived_at" | "pinned")
                });
            }
            if *table == "projects" && version < 5 {
                // v0.4 → v0.5 增量迁移会补齐项目级产物目录字段。
                missing.retain(|column| *column != "output_dir");
            }
            if *table == "projects" && version < 9 {
                // v8 → v9 增量迁移会补齐验收记录字段。
                missing.retain(|column| *column != "accepted_at");
            }
            if *table == "schedules" && version < 9 {
                // v8 → v9 增量迁移会补齐交付时自动暂停标记。
                missing.retain(|column| *column != "auto_paused");
            }
            if *table == "work_items" && version < 7 {
                // v0.6 → v0.7 增量迁移会补齐任务等待/阻塞对象字段。
                missing.retain(|column| *column != "waiting_on");
            }
            if *table == "usage" && version < 4 {
                // v0.3 → v0.4 增量迁移会补齐用量快照/来源/价格字段，旧库校验阶段不视为不兼容。
                missing.retain(|column| {
                    !matches!(
                        *column,
                        "source"
                            | "agent_profile_id"
                            | "agent_name"
                            | "role_key"
                            | "project_name_snapshot"
                            | "input_rate_usd_per_m"
                            | "output_rate_usd_per_m"
                            | "price_version"
                            | "status"
                            | "duration_ms"
                            | "meta"
                    )
                });
            }
            if !missing.is_empty() {
                return Err(anyhow!(
                    "现有数据库结构与当前版本不兼容：表 {table} 缺少字段（{}）。\n为避免破坏旧数据，DOMO 已停止启动且未修改该数据库。\n请先备份旧数据目录，然后使用新的 DOMO_DATA_DIR（例如设置 DOMO_DATA_DIR=./data-v02）重新启动。\n数据库路径：{}",
                    missing.join("、"),
                    path.display()
                ));
            }
        }
        Ok(())
    }
    .await;
    pool.close().await;
    checked
}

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
    let old_version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(pool)
        .await
        .unwrap_or(0);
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
  disabled_models TEXT NOT NULL DEFAULT '[]',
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
  output_dir TEXT NOT NULL DEFAULT 'output',
  status TEXT NOT NULL DEFAULT 'active',
  delivery_submitted INTEGER NOT NULL DEFAULT 0,
  accepted_at TEXT,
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
  waiting_on TEXT NOT NULL DEFAULT '',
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
  status TEXT NOT NULL DEFAULT 'active',
  superseded_by TEXT,
  archived_at TEXT,
  pinned INTEGER NOT NULL DEFAULT 0,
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
  source TEXT NOT NULL DEFAULT 'project',
  agent_profile_id TEXT,
  agent_name TEXT NOT NULL DEFAULT '',
  role_key TEXT NOT NULL DEFAULT '',
  project_name_snapshot TEXT NOT NULL DEFAULT '',
  input_rate_usd_per_m REAL,
  output_rate_usd_per_m REAL,
  price_version TEXT NOT NULL DEFAULT 'legacy_fixed_3_15',
  status TEXT NOT NULL DEFAULT 'ok',
  duration_ms INTEGER NOT NULL DEFAULT 0,
  meta TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_usage_project ON usage(project_id);

CREATE TABLE IF NOT EXISTS quotas (
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  name TEXT NOT NULL DEFAULT '',
  agent_profile_id TEXT,
  project_id TEXT,
  token_limit INTEGER NOT NULL DEFAULT 0,
  cost_limit_usd REAL NOT NULL DEFAULT 0,
  period_type TEXT NOT NULL DEFAULT 'monthly',
  reset_day INTEGER NOT NULL DEFAULT 1,
  period_start TEXT,
  warning_threshold INTEGER NOT NULL DEFAULT 80,
  subscription_cost_usd REAL,
  note TEXT NOT NULL DEFAULT '',
  enabled INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_quotas_kind ON quotas(kind, enabled);
CREATE UNIQUE INDEX IF NOT EXISTS idx_quotas_active_scope
  ON quotas(kind, COALESCE(agent_profile_id, ''), COALESCE(project_id, ''))
  WHERE enabled = 1;

CREATE TABLE IF NOT EXISTS price_rules (
  id TEXT PRIMARY KEY,
  model TEXT NOT NULL DEFAULT '',
  input_price_per_m REAL NOT NULL,
  output_price_per_m REAL NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_price_rules_model ON price_rules(model);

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

CREATE TABLE IF NOT EXISTS schedules (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  member_id TEXT NOT NULL,
  name TEXT NOT NULL,
  prompt TEXT NOT NULL DEFAULT '',
  schedule_type TEXT NOT NULL DEFAULT 'interval',
  interval_minutes INTEGER NOT NULL DEFAULT 60,
  daily_time TEXT NOT NULL DEFAULT '09:00',
  enabled INTEGER NOT NULL DEFAULT 1,
  auto_paused INTEGER NOT NULL DEFAULT 0,
  next_run_at TEXT NOT NULL,
  last_run_at TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_schedules_due ON schedules(enabled, next_run_at);
CREATE INDEX IF NOT EXISTS idx_schedules_project ON schedules(project_id);

CREATE TABLE IF NOT EXISTS member_turns (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  member_id TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'running',
  summary TEXT NOT NULL DEFAULT '',
  model TEXT NOT NULL DEFAULT '',
  agent_profile_id TEXT,
  started_at TEXT NOT NULL,
  ended_at TEXT,
  updated_at TEXT NOT NULL,
  last_seq INTEGER NOT NULL DEFAULT 0,
  event_count INTEGER NOT NULL DEFAULT 0,
  error TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_member_turns_member ON member_turns(project_id, member_id, started_at DESC);
CREATE INDEX IF NOT EXISTS idx_member_turns_status ON member_turns(status);

CREATE TABLE IF NOT EXISTS member_turn_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  turn_id TEXT NOT NULL,
  project_id TEXT NOT NULL,
  member_id TEXT NOT NULL,
  seq INTEGER NOT NULL,
  ts TEXT NOT NULL,
  kind TEXT NOT NULL,
  item_id TEXT NOT NULL DEFAULT '',
  summary TEXT NOT NULL DEFAULT '',
  payload TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL,
  UNIQUE(turn_id, seq)
);
CREATE INDEX IF NOT EXISTS idx_member_turn_events_turn ON member_turn_events(turn_id, seq);
CREATE INDEX IF NOT EXISTS idx_member_turn_events_member ON member_turn_events(member_id, id);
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
        sqlx::query("ALTER TABLE agent_profiles ADD COLUMN protocol TEXT NOT NULL DEFAULT 'acp'")
            .execute(pool)
            .await?;
    }
    // v9 → v10：Agent 可用模型禁用名单（不改变已探测模型列表本身）。
    let has_disabled_models: bool = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM pragma_table_info('agent_profiles') WHERE name = 'disabled_models'",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(0)
        > 0;
    if !has_disabled_models {
        sqlx::query("ALTER TABLE agent_profiles ADD COLUMN disabled_models TEXT NOT NULL DEFAULT '[]'")
            .execute(pool)
            .await?;
    }
    // v0.2 → v0.3 兼容旧数据库：memories 增量补齐记忆治理字段，旧数据默认 active。
    let memory_columns: [(&str, &str); 4] = [
        ("status", "TEXT NOT NULL DEFAULT 'active'"),
        ("superseded_by", "TEXT"),
        ("archived_at", "TEXT"),
        ("pinned", "INTEGER NOT NULL DEFAULT 0"),
    ];
    for (column, ddl) in memory_columns {
        let exists: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info('memories') WHERE name = ?",
        )
        .bind(column)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
        if exists == 0 {
            sqlx::query(&format!("ALTER TABLE memories ADD COLUMN {column} {ddl}"))
                .execute(pool)
                .await?;
        }
    }
    sqlx::raw_sql(
        "UPDATE memories SET status = 'active', pinned = 0 WHERE status IS NULL OR trim(status) = '' OR pinned IS NULL;
         CREATE INDEX IF NOT EXISTS idx_memories_scope_status ON memories(scope, status);",
    )
    .execute(pool)
    .await?;
    // v0.3 → v0.4 兼容旧数据库：usage 增量补齐来源/Agent 快照/费率快照/状态/耗时/meta 字段。
    // 旧记录不重写 tokens/cost/时间，仅通过列默认值归为 source='project'、price_version='legacy_fixed_3_15'。
    let usage_columns: [(&str, &str); 11] = [
        ("source", "TEXT NOT NULL DEFAULT 'project'"),
        ("agent_profile_id", "TEXT"),
        ("agent_name", "TEXT NOT NULL DEFAULT ''"),
        ("role_key", "TEXT NOT NULL DEFAULT ''"),
        ("project_name_snapshot", "TEXT NOT NULL DEFAULT ''"),
        ("input_rate_usd_per_m", "REAL"),
        ("output_rate_usd_per_m", "REAL"),
        ("price_version", "TEXT NOT NULL DEFAULT 'legacy_fixed_3_15'"),
        ("status", "TEXT NOT NULL DEFAULT 'ok'"),
        ("duration_ms", "INTEGER NOT NULL DEFAULT 0"),
        ("meta", "TEXT NOT NULL DEFAULT '{}'"),
    ];
    for (column, ddl) in usage_columns {
        let exists: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info('usage') WHERE name = ?",
        )
        .bind(column)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
        if exists == 0 {
            sqlx::query(&format!("ALTER TABLE usage ADD COLUMN {column} {ddl}"))
                .execute(pool)
                .await?;
        }
    }
    sqlx::raw_sql(
        "CREATE INDEX IF NOT EXISTS idx_usage_created_at ON usage(created_at);
         CREATE INDEX IF NOT EXISTS idx_usage_project_created ON usage(project_id, created_at);
         CREATE INDEX IF NOT EXISTS idx_usage_agent_created ON usage(agent_profile_id, created_at);
         CREATE INDEX IF NOT EXISTS idx_usage_source_created ON usage(source, created_at);",
    )
    .execute(pool)
    .await?;
    // v0.4 → v0.5：项目产物目录可配置。历史项目保留旧目录 domo-output，避免已有产物路径失效。
    let has_output_dir: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pragma_table_info('projects') WHERE name = 'output_dir'",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    if has_output_dir == 0 {
        sqlx::query(
            "ALTER TABLE projects ADD COLUMN output_dir TEXT NOT NULL DEFAULT 'domo-output'",
        )
        .execute(pool)
        .await?;
    }
    // v8 → v9：交付验收状态 + 定时任务交付自动暂停标记。
    let has_accepted_at: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pragma_table_info('projects') WHERE name = 'accepted_at'",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    if has_accepted_at == 0 {
        sqlx::query("ALTER TABLE projects ADD COLUMN accepted_at TEXT")
            .execute(pool)
            .await?;
    }
    let has_auto_paused: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pragma_table_info('schedules') WHERE name = 'auto_paused'",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    if has_auto_paused == 0 {
        sqlx::query("ALTER TABLE schedules ADD COLUMN auto_paused INTEGER NOT NULL DEFAULT 0")
            .execute(pool)
            .await?;
    }
    if old_version < 9 {
        let ts = now();
        sqlx::query(
            "UPDATE schedules SET enabled = 0, auto_paused = 1, updated_at = ? \
             WHERE enabled = 1 AND project_id IN (SELECT id FROM projects WHERE delivery_submitted = 1 OR accepted_at IS NOT NULL)",
        )
        .bind(&ts)
        .execute(pool)
        .await?;
        sqlx::query(
            "UPDATE inbox SET status = 'cancelled' \
             WHERE status = 'pending' AND trigger_type <> 'user_message' \
               AND project_id IN (SELECT id FROM projects WHERE delivery_submitted = 1 OR accepted_at IS NOT NULL)",
        )
        .execute(pool)
        .await?;
    }
    // v0.6 → v0.7：工作项增加 waiting_on，区分“需要用户处理”和“团队内部依赖等待”。
    let has_waiting_on: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pragma_table_info('work_items') WHERE name = 'waiting_on'",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    if has_waiting_on == 0 {
        sqlx::query("ALTER TABLE work_items ADD COLUMN waiting_on TEXT NOT NULL DEFAULT ''")
            .execute(pool)
            .await?;
    }
    if old_version < 7 {
        sqlx::raw_sql(
            "UPDATE work_items SET waiting_on = 'user'
               WHERE waiting_on = '' AND status IN ('in_progress', 'blocked')
                 AND (title LIKE '用户拍板%'
                      OR note LIKE '%等待用户%' OR note LIKE '%待用户%'
                      OR note LIKE '%等待你%' OR note LIKE '%用户拍板%'
                      OR note LIKE '%用户确认%' OR note LIKE '%用户回复%'
                      OR note LIKE '%请用户%');
             UPDATE work_items SET status = 'blocked'
               WHERE status = 'in_progress' AND waiting_on = 'user';
             UPDATE work_items SET waiting_on = 'team'
               WHERE waiting_on = '' AND status = 'blocked'
                 AND (note LIKE '%依赖%' OR note LIKE '%等待%'
                      OR note LIKE '%内部%' OR note LIKE '%待%');",
        )
        .execute(pool)
        .await?;
    }
    // v0.5 → v0.6：清理本应由产品内置能力承担、却曾被写成记忆的条目。
    // 产品规范（简洁汇报、记忆精炼、Domo 项目归属判断）已内化到内置提示词，不再向用户展示为记忆。
    if old_version < 6 {
        sqlx::raw_sql(
            "UPDATE memories SET scope = 'domo'
               WHERE scope = 'user' AND source LIKE 'Domo%';
             DELETE FROM memories
              WHERE source = '初始默认'
                 OR source LIKE 'Domo%'
                 OR content LIKE '项目记忆应精炼%'
                 OR content LIKE '团队助理汇报要极简%'
                 OR content LIKE '小助汇报要极简%'
                 OR content LIKE '%默认视为当前迭代项目的需求%';",
        )
        .execute(pool)
        .await?;
    }
    // 清理历史探测到的能力明细，仅保留自动发现/去重所需的内部元数据。
    let caps_rows: Vec<(String, String)> =
        sqlx::query_as("SELECT id, capabilities FROM agent_profiles")
            .fetch_all(pool)
            .await?;
    for (id, raw) in caps_rows {
        let parsed: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
        let cleaned = crate::models::agent_capabilities_metadata(&parsed).to_string();
        if cleaned != raw {
            sqlx::query("UPDATE agent_profiles SET capabilities = ? WHERE id = ?")
                .bind(cleaned)
                .bind(id)
                .execute(pool)
                .await?;
        }
    }
    let ts = now();
    sqlx::query(
        "INSERT OR IGNORE INTO price_rules (id, model, input_price_per_m, output_price_per_m, created_at, updated_at) VALUES ('price_default', '', 3.0, 15.0, ?, ?)",
    )
    .bind(&ts)
    .bind(&ts)
    .execute(pool)
    .await?;
    sqlx::raw_sql(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))
        .execute(pool)
        .await?;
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
    // 团队的默认 Agent：使用已手动接入的第一个真实 Agent；若尚未接入任何 Agent，则为空，稍后由用户在「Agent 接入」中补充。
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
        let knowledge = "所有交付物写入项目工作区的 output/ 目录，并在消息中引用路径。回复用户时先给结论，再给关键依据。";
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
                "knowledge": "交付物：output/product-spec.md，包含目标、用户场景、范围、功能要点和验收标准。"
            }),
            json!({
                "role_key": "design", "kind": "role", "name": "设计师", "title": "体验设计师",
                "description": "负责交互流程与界面原型，保证方案可用、清晰、一致。",
                "responsibilities": "设计核心流程与关键页面；输出可预览的 HTML 原型；关注信息层级、状态反馈与空态/异常态。",
                "working_style": "先保证核心路径可用，再打磨细节；原型要能直接在浏览器中打开体验。",
                "knowledge": "交付物：output/prototype.html，一个可直接打开的交互原型，并附设计说明。"
            }),
            json!({
                "role_key": "dev", "kind": "role", "name": "研发工程师", "title": "研发工程师",
                "description": "负责技术方案与实现，确保交付物可运行、可维护。",
                "responsibilities": "评估技术可行性与约束；给出实现方案并落地代码或文档；修复测试发现的问题；说明变更范围与验证方式。",
                "working_style": "先给方案与风险，再动手实现；小步提交、说明改动与如何验证；遇到需求歧义主动与产品/测试沟通。",
                "knowledge": "交付物：output/dev-notes.md（技术方案、实现说明与验证步骤），必要时在 output/src/ 下写示例代码。"
            }),
            json!({
                "role_key": "qa", "kind": "role", "name": "测试工程师", "title": "测试工程师",
                "description": "负责验证交付物是否满足目标与验收标准，暴露风险。",
                "responsibilities": "根据目标与方案设计测试场景；检查产物的完整性与可验证性；发现的问题直接反馈给对应角色并跟踪闭环。",
                "working_style": "以事实和可复现步骤说话；问题先分级再反馈；验证通过后给出明确结论。",
                "knowledge": "交付物：output/test-report.md，包含测试范围、用例、结果、遗留风险。"
            }),
            json!({
                "role_key": "ops", "kind": "role", "name": "运营", "title": "运营",
                "description": "负责交付后的上线/推广/运营落地考虑，补齐用户视角。",
                "responsibilities": "梳理发布与运营准备事项；给出推广、反馈收集与迭代建议；识别对外动作并提醒需要用户确认。",
                "working_style": "面向真实使用场景，关注可执行的动作与指标；对外发布类动作必须提请用户确认。",
                "knowledge": "交付物：output/ops-plan.md，包含发布检查清单、推广与反馈收集建议。"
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

    // 不再预置“初始默认”用户记忆：汇报克制、先结论后依据、记忆精炼等属于产品内置提示词能力。
    let _ = role_json;
    Ok(())
}
