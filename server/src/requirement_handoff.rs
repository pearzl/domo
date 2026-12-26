//! 项目级需求转交（全局 Domo → 目标项目）：
//! 写入目标项目工作项（需求记录）并向项目助理会话发通知，不修改团队配置、不递增团队 revision、
//! 也不改动项目当前绑定的团队版本。

use axum::extract::{Path, State};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use crate::api::{ok, ApiError, ApiResult};
use crate::collab;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct RequirementInput {
    pub content: Option<String>,
    pub title: Option<String>,
    pub priority: Option<String>,
    pub source: Option<String>,
}

fn clean_priority(raw: Option<String>) -> String {
    match raw.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "low" => "low".to_string(),
        "high" => "high".to_string(),
        "urgent" => "urgent".to_string(),
        _ => "normal".to_string(),
    }
}

pub async fn submit_requirement(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<RequirementInput>,
) -> ApiResult {
    let content = input.content.unwrap_or_default().trim().to_string();
    if content.is_empty() {
        return Err(ApiError::bad("需求内容不能为空"));
    }
    if content.chars().count() > 8000 {
        return Err(ApiError::bad("需求内容太长了，请精简到 8000 字以内"));
    }
    let project = collab::get_project(&state, &id)
        .await
        .map_err(|_| ApiError::not_found("目标项目不存在，请确认项目 ID"))?;
    if project.status == "archived" {
        return Err(ApiError::bad("目标项目已归档，无法转交需求"));
    }

    let team_revision_before: Option<i64> =
        sqlx::query_scalar("SELECT revision FROM teams WHERE id = ?")
            .bind(&project.team_id)
            .fetch_optional(state.db())
            .await?;
    let project_team_revision_before = project.team_revision;

    let title = input.title.unwrap_or_default().trim().to_string();
    let title = if title.is_empty() {
        let first_line = content
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("")
            .chars()
            .take(40)
            .collect::<String>();
        if first_line.is_empty() {
            "用户需求转交".to_string()
        } else {
            format!("【用户需求】{first_line}")
        }
    } else {
        title
    };
    let priority = clean_priority(input.priority);
    let source = input
        .source
        .unwrap_or_default()
        .trim()
        .to_string();
    let source = if source.is_empty() {
        "全局 Domo 对话".to_string()
    } else {
        source
    };

    let item = collab::work_item_upsert(
        &state,
        None,
        Some("Domo 转交"),
        Some(&id),
        &json!({
            "title": title,
            "description": content,
            "status": "todo",
            "owner": "小助",
            "priority": priority,
            "note": format!("由全局 Domo 转交的需求记录（来源：{source}）；仅记录需求，不改动团队配置、不递增团队版本。"),
        }),
    )
    .await?;

    let conv = collab::ensure_conversation(&state, &id, "assistant").await?;
    let notice = format!(
        "【Domo 转交需求】{title}\n{content}\n\n（已登记为目标项目工作项 {}，不改动团队配置；请团队助理确认并纳入项目计划。）",
        item.id
    );
    let message = collab::post_message(
        &state,
        collab::NewMessage {
            project_id: id.clone(),
            conversation_id: conv.id.clone(),
            sender_type: "member".to_string(),
            sender_member_id: None,
            sender_name: Some("Domo".to_string()),
            kind: "chat".to_string(),
            title: Some("Domo 转交需求".to_string()),
            content: notice,
            mentions: Some(vec!["小助".to_string()]),
            refs: Some(json!({ "requirement_handoff": true, "work_item_id": item.id })),
            allow_triggers: true,
        },
    )
    .await?;

    state.notify_scheduler();
    state.broadcast(
        Some(&id),
        "work_item",
        json!({ "work_item_id": item.id, "requirement_handoff": true }),
    );

    let team_revision_after: Option<i64> =
        sqlx::query_scalar("SELECT revision FROM teams WHERE id = ?")
            .bind(&project.team_id)
            .fetch_optional(state.db())
            .await?;
    let project_after = collab::get_project(&state, &id).await?;

    ok(json!({
        "project_id": id,
        "project_name": project.name,
        "work_item": item,
        "message": message,
        "team_id": project.team_id,
        "team_revision_before": team_revision_before,
        "team_revision_after": team_revision_after,
        "project_team_revision_before": project_team_revision_before,
        "project_team_revision_after": project_after.team_revision,
        "team_config_changed": false,
    }))
}
