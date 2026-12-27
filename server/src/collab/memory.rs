use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};

use super::{emit_event, get_project, touch_project};
use crate::models::*;
use crate::state::AppState;

pub const MEMORY_SUGGEST_CHARS: usize = 200;
pub const MEMORY_MAX_CHARS: usize = 300;

pub fn normalize_memory_content(content: &str) -> Result<String> {
    let trimmed = content.trim().to_string();
    if trimmed.is_empty() {
        return Err(anyhow!("记忆内容不能为空"));
    }
    let count = trimmed.chars().count();
    if count > MEMORY_MAX_CHARS {
        return Err(anyhow!(
            "单条记忆不能超过 {MEMORY_MAX_CHARS} 字（当前 {count} 字），请精简或拆分后写入"
        ));
    }
    Ok(trimmed)
}

/// 审计类内容与长度提示（不硬拒审计关键词，仅提示改写到 QA 报告/产物/台账/活动）。
pub fn memory_audit_hints(content: &str) -> Vec<String> {
    let mut hints: Vec<String> = Vec::new();
    let count = content.chars().count();
    if count > MEMORY_SUGGEST_CHARS {
        hints.push(format!(
            "内容超过建议的 {MEMORY_SUGGEST_CHARS} 字（当前 {count} 字，硬上限 {MEMORY_MAX_CHARS} 字），建议一条一事并精炼"
        ));
    }
    let keywords = [
        "回归通过",
        "验收通过",
        "断言",
        "已验证关闭",
        "测试结论",
        "台账 v",
        "台账版本",
        "发布提交",
        "commit 哈希",
        "commit哈希",
        "提交哈希",
    ];
    let mut hit: Vec<&str> = keywords
        .iter()
        .copied()
        .filter(|k| content.contains(k))
        .collect();
    let lower = content.to_ascii_lowercase();
    if lower.contains("commit") || content.contains("哈希") {
        let has_hex_hash = content.split_whitespace().any(|tok| {
            let t = tok.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            (7..=40).contains(&t.len()) && t.chars().all(|c| c.is_ascii_hexdigit())
        });
        if has_hex_hash {
            hit.push("提交哈希");
        }
    }
    if !hit.is_empty() {
        hit.sort_unstable();
        hit.dedup();
        hints.push(format!(
            "内容疑似审计留档（命中：{}），记忆只保留长期有效的事实/约束/决策/偏好；请改写到 QA 报告、产物、台账或活动",
            hit.join("、")
        ));
    }
    hints
}

async fn memory_scope_rows(
    state: &AppState,
    scope: &str,
    project_id: Option<&str>,
    team_id: Option<&str>,
    exclude_id: Option<&str>,
) -> Result<Vec<Memory>> {
    let exclude = exclude_id.unwrap_or("");
    let rows = match scope {
        "project" => {
            sqlx::query_as::<_, Memory>(
                "SELECT * FROM memories WHERE scope = 'project' AND project_id = ? AND status = 'active' AND id != ? ORDER BY updated_at DESC",
            )
            .bind(project_id.unwrap_or(""))
            .bind(exclude)
            .fetch_all(state.db())
            .await?
        }
        "team" => {
            sqlx::query_as::<_, Memory>(
                "SELECT * FROM memories WHERE scope = 'team' AND team_id = ? AND status = 'active' AND id != ? ORDER BY updated_at DESC",
            )
            .bind(team_id.unwrap_or(""))
            .bind(exclude)
            .fetch_all(state.db())
            .await?
        }
        "user" | "domo" => {
            sqlx::query_as::<_, Memory>(
                "SELECT * FROM memories WHERE scope = ? AND status = 'active' AND id != ? ORDER BY updated_at DESC",
            )
            .bind(scope)
            .bind(exclude)
            .fetch_all(state.db())
            .await?
        }
        _ => Vec::new(),
    };
    Ok(rows)
}

/// 同 scope + 目标（项目/团队/用户）内的查重与合并提示（不阻止写入）。
pub async fn memory_target_hints(
    state: &AppState,
    scope: &str,
    project_id: Option<&str>,
    team_id: Option<&str>,
    category: &str,
    content: &str,
    exclude_id: Option<&str>,
) -> Vec<String> {
    let Ok(rows) = memory_scope_rows(state, scope, project_id, team_id, exclude_id).await else {
        return Vec::new();
    };
    let normalized = content.trim();
    let mut hints = Vec::new();
    if let Some(same) = rows.iter().find(|m| m.content.trim() == normalized) {
        hints.push(format!(
            "已存在内容相同的记忆（{}，分类：{}），建议直接更新或复用，避免重复新增",
            same.id, same.category
        ));
    }
    let same_category: Vec<&Memory> = rows
        .iter()
        .filter(|m| m.category == category && m.content.trim() != normalized)
        .take(3)
        .collect();
    if !same_category.is_empty() {
        let ids: Vec<&str> = same_category.iter().map(|m| m.id.as_str()).collect();
        hints.push(format!(
            "同分类「{}」已有记忆（{}），新增前请确认是否应更新/合并原条目",
            category,
            ids.join("、")
        ));
    }
    hints
}

pub async fn get_memory(state: &AppState, id: &str) -> Result<Memory> {
    sqlx::query_as::<_, Memory>("SELECT * FROM memories WHERE id = ?")
        .bind(id)
        .fetch_one(state.db())
        .await
        .context("记忆不存在")
}

pub async fn add_memory_with_hints(
    state: &AppState,
    project_id: Option<&str>,
    scope: &str,
    category: &str,
    content: &str,
    source: &str,
    updated_by: &str,
) -> Result<(Memory, Vec<String>)> {
    let content = normalize_memory_content(content)?;
    let mut team_id: Option<String> = None;
    let resolved_project: Option<String> = match scope {
        "project" => {
            let pid = project_id.ok_or_else(|| anyhow!("项目记忆需要项目"))?;
            let p = get_project(state, pid).await?;
            team_id = Some(p.team_id);
            Some(pid.to_string())
        }
        "team" => {
            if let Some(pid) = project_id {
                let p = get_project(state, pid).await?;
                team_id = Some(p.team_id);
            }
            None
        }
        "user" | "domo" => None,
        _ => return Err(anyhow!("未知的记忆范围")),
    };
    let category = {
        let c = category.trim();
        if c.is_empty() { "事实".to_string() } else { c.to_string() }
    };
    let source = {
        let s = source.trim();
        if s.is_empty() { "对话记录".to_string() } else { s.to_string() }
    };
    let mut hints = memory_audit_hints(&content);
    hints.extend(
        memory_target_hints(
            state,
            scope,
            resolved_project.as_deref(),
            team_id.as_deref(),
            &category,
            &content,
            None,
        )
        .await,
    );
    let id = new_id("mem");
    let ts = now();
    sqlx::query(
        "INSERT INTO memories (id, project_id, team_id, scope, category, content, source, updated_by, status, pinned, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'active', 0, ?, ?)",
    )
    .bind(&id)
    .bind(&resolved_project)
    .bind(&team_id)
    .bind(scope)
    .bind(&category)
    .bind(&content)
    .bind(&source)
    .bind(updated_by)
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await?;
    emit_event(
        state,
        resolved_project.as_deref(),
        None,
        "memory.updated",
        &format!("更新{scope}记忆「{category}」"),
        json!({"memory_id": id, "scope": scope, "status": "active"}),
    )
    .await;
    if let Some(pid) = resolved_project.as_deref() {
        state.broadcast(Some(pid), "memory", json!({"memory_id": id}));
        touch_project(state, pid).await;
    } else {
        state.broadcast(None, "memory", json!({"memory_id": id, "scope": scope}));
    }
    let memory = get_memory(state, &id).await?;
    Ok((memory, hints))
}

pub async fn add_team_memory_with_hints(
    state: &AppState,
    team_id: &str,
    category: &str,
    content: &str,
    source: &str,
    updated_by: &str,
) -> Result<(Memory, Vec<String>)> {
    let content = normalize_memory_content(content)?;
    let category = {
        let c = category.trim();
        if c.is_empty() { "事实".to_string() } else { c.to_string() }
    };
    let source = {
        let s = source.trim();
        if s.is_empty() { "手动添加".to_string() } else { s.to_string() }
    };
    let mut hints = memory_audit_hints(&content);
    hints.extend(
        memory_target_hints(state, "team", None, Some(team_id), &category, &content, None).await,
    );
    let id = new_id("mem");
    let ts = now();
    sqlx::query(
        "INSERT INTO memories (id, team_id, scope, category, content, source, updated_by, status, pinned, created_at, updated_at)
         VALUES (?, ?, 'team', ?, ?, ?, ?, 'active', 0, ?, ?)",
    )
    .bind(&id)
    .bind(team_id)
    .bind(&category)
    .bind(&content)
    .bind(&source)
    .bind(updated_by)
    .bind(&ts)
    .bind(&ts)
    .execute(state.db())
    .await?;
    emit_event(
        state,
        None,
        None,
        "memory.updated",
        &format!("更新团队记忆「{category}」"),
        json!({"memory_id": id, "scope": "team", "team_id": team_id, "status": "active"}),
    )
    .await;
    state.broadcast(None, "memory", json!({"memory_id": id, "scope": "team"}));
    let memory = get_memory(state, &id).await?;
    Ok((memory, hints))
}

#[derive(Debug, Default, Clone)]
pub struct MemoryPatch {
    pub category: Option<String>,
    pub content: Option<String>,
    pub source: Option<String>,
    pub status: Option<String>,
    pub superseded_by: Option<String>,
    pub archived_at: Option<String>,
    pub pinned: Option<bool>,
}

pub async fn update_memory(
    state: &AppState,
    id: &str,
    patch: MemoryPatch,
    updated_by: &str,
) -> Result<(Memory, Vec<String>)> {
    let existing = get_memory(state, id).await?;
    let content_changed = patch.content.is_some();
    let category_changed = patch.category.is_some();
    let category = match patch.category {
        Some(c) => {
            let t = c.trim();
            if t.is_empty() {
                return Err(anyhow!("分类不能为空"));
            }
            t.to_string()
        }
        None => existing.category.clone(),
    };
    let content = match patch.content {
        Some(c) => normalize_memory_content(&c)?,
        None => existing.content.clone(),
    };
    let source = match patch.source {
        Some(s) => {
            let t = s.trim();
            if t.is_empty() {
                return Err(anyhow!("来源不能为空"));
            }
            t.to_string()
        }
        None => existing.source.clone(),
    };
    let status = patch
        .status
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| existing.status.clone());
    if !matches!(status.as_str(), "active" | "superseded" | "archived") {
        return Err(anyhow!(
            "无效的记忆状态：{status}（仅支持 active / superseded / archived）"
        ));
    }
    let superseded_by = match status.as_str() {
        "superseded" => {
            let target = patch
                .superseded_by
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| existing.superseded_by.clone())
                .unwrap_or_default();
            if target.is_empty() {
                return Err(anyhow!(
                    "标记为 superseded 时需要提供 superseded_by 指向替代它的记忆"
                ));
            }
            if target == existing.id {
                return Err(anyhow!("superseded_by 不能指向自身"));
            }
            Some(target)
        }
        "archived" => patch
            .superseded_by
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        _ => None,
    };
    let archived_at = match status.as_str() {
        "archived" => Some(
            patch
                .archived_at
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| existing.archived_at.clone())
                .unwrap_or_else(now),
        ),
        _ => None,
    };
    let pinned = patch.pinned.unwrap_or(existing.pinned);
    let ts = now();
    sqlx::query(
        "UPDATE memories SET category = ?, content = ?, source = ?, status = ?, superseded_by = ?, archived_at = ?, pinned = ?, updated_at = ?, updated_by = ? WHERE id = ?",
    )
    .bind(&category)
    .bind(&content)
    .bind(&source)
    .bind(&status)
    .bind(&superseded_by)
    .bind(&archived_at)
    .bind(pinned)
    .bind(&ts)
    .bind(updated_by)
    .bind(id)
    .execute(state.db())
    .await?;
    let memory = get_memory(state, id).await?;
    let mut hints = memory_audit_hints(&memory.content);
    if content_changed || category_changed {
        hints.extend(
            memory_target_hints(
                state,
                &memory.scope,
                memory.project_id.as_deref(),
                memory.team_id.as_deref(),
                &memory.category,
                &memory.content,
                Some(&memory.id),
            )
            .await,
        );
    }
    emit_event(
        state,
        memory.project_id.as_deref(),
        None,
        "memory.updated",
        &format!("更新{}记忆「{}」", memory.scope, memory.category),
        json!({
            "memory_id": memory.id,
            "scope": memory.scope,
            "status": memory.status,
            "superseded_by": memory.superseded_by,
            "archived_at": memory.archived_at,
            "pinned": memory.pinned,
            "action": "updated"
        }),
    )
    .await;
    if let Some(pid) = memory.project_id.as_deref() {
        state.broadcast(Some(pid), "memory", json!({"memory_id": memory.id}));
        touch_project(state, pid).await;
    } else {
        state
            .broadcast(None, "memory", json!({"memory_id": memory.id, "scope": memory.scope}));
    }
    Ok((memory, hints))
}


pub const MEMORY_INJECT_MAX_ITEMS: usize = 30;
pub const MEMORY_INJECT_MAX_CHARS: usize = 4000;

/// 精炼记忆注入项：只给 id/scope/category/content/source/updated_at，不注入历史版本与审计字段。
pub fn memory_injection_item(memory: &Memory, content_override: Option<&str>) -> Value {
    json!({
        "id": memory.id,
        "scope": memory.scope,
        "category": memory.category,
        "content": content_override.unwrap_or(&memory.content),
        "source": memory.source,
        "updated_at": memory.updated_at,
    })
}

/// 仅选取 active 记忆，并按条数/字数预算截断（保持传入顺序）。
/// 返回 (注入项, 注入字数, 是否截断)。
pub fn select_memory_injection(
    memories: &[Memory],
    max_items: usize,
    max_chars: usize,
) -> (Vec<Value>, usize, bool) {
    let mut out: Vec<Value> = Vec::new();
    let mut used = 0usize;
    let mut truncated = false;
    for memory in memories.iter().filter(|m| m.status == "active") {
        if out.len() >= max_items {
            truncated = true;
            break;
        }
        let chars = memory.content.chars().count();
        if used + chars > max_chars {
            let remaining = max_chars.saturating_sub(used);
            if out.is_empty() && remaining > 0 {
                let clipped: String = memory.content.chars().take(remaining).collect();
                let clipped_len = clipped.chars().count();
                out.push(memory_injection_item(memory, Some(&clipped)));
                used += clipped_len;
            }
            truncated = true;
            break;
        }
        out.push(memory_injection_item(memory, None));
        used += chars;
    }
    (out, used, truncated)
}

pub fn memory_full_item(memory: &Memory) -> Value {
    json!({
        "id": memory.id,
        "project_id": memory.project_id,
        "team_id": memory.team_id,
        "scope": memory.scope,
        "category": memory.category,
        "content": memory.content,
        "source": memory.source,
        "updated_by": memory.updated_by,
        "status": memory.status,
        "superseded_by": memory.superseded_by,
        "archived_at": memory.archived_at,
        "pinned": memory.pinned,
        "created_at": memory.created_at,
        "updated_at": memory.updated_at,
    })
}

