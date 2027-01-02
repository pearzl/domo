//! 产物本地打开能力：在系统文件浏览器/默认应用中打开产物文件或所在文件夹。
//! 仅允许操作项目工作区内的路径，避免越权访问本机任意文件。

use std::path::{Path, PathBuf};
use std::process::Command;

use axum::body::Bytes;
use axum::extract::{Path as AxPath, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::json;

use crate::api::{ok, ApiError, ApiResult, ARTIFACT_MISSING_MESSAGE};
use crate::collab;
use crate::models::Artifact;
use crate::state::AppState;

#[derive(Debug, Default, Deserialize)]
pub struct OpenArtifactInput {
    pub action: Option<String>,
}

fn clean_path(path: &Path) -> String {
    let s = path.to_string_lossy().to_string();
    s.strip_prefix(r"\\?\").map(|v| v.to_string()).unwrap_or(s)
}

fn spawn_detached(mut cmd: Command) -> Result<(), ApiError> {
    cmd.spawn()
        .map(|_| ())
        .map_err(|err| ApiError::bad(format!("无法调用系统文件浏览器：{err}")))
}

#[cfg(windows)]
fn reveal_in_explorer(target: &Path) -> Result<(), ApiError> {
    use std::os::windows::process::CommandExt;
    let mut cmd = Command::new("explorer.exe");
    cmd.raw_arg(format!("/select,\"{}\"", clean_path(target)));
    spawn_detached(cmd)
}

#[cfg(target_os = "macos")]
fn reveal_in_explorer(target: &Path) -> Result<(), ApiError> {
    let mut cmd = Command::new("open");
    cmd.arg("-R").arg(target);
    spawn_detached(cmd)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn reveal_in_explorer(target: &Path) -> Result<(), ApiError> {
    let folder = if target.is_dir() {
        target
    } else {
        target.parent().unwrap_or(target)
    };
    let mut cmd = Command::new("xdg-open");
    cmd.arg(folder);
    spawn_detached(cmd)
}

#[cfg(windows)]
fn open_with_default_app(target: &Path) -> Result<(), ApiError> {
    let mut cmd = Command::new("explorer.exe");
    cmd.arg(target);
    spawn_detached(cmd)
}

#[cfg(target_os = "macos")]
fn open_with_default_app(target: &Path) -> Result<(), ApiError> {
    let mut cmd = Command::new("open");
    cmd.arg(target);
    spawn_detached(cmd)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn open_with_default_app(target: &Path) -> Result<(), ApiError> {
    let mut cmd = Command::new("xdg-open");
    cmd.arg(target);
    spawn_detached(cmd)
}

fn open_folder(folder: &Path) -> Result<(), ApiError> {
    open_with_default_app(folder)
}

fn parse_action(body: &Bytes) -> Result<String, ApiError> {
    if body.is_empty() {
        return Ok("reveal".to_string());
    }
    let input: OpenArtifactInput = serde_json::from_slice(body)
        .map_err(|_| ApiError::bad("请求参数格式错误，应为 JSON，例如 {\"action\":\"reveal\"}"))?;
    let action = input
        .action
        .unwrap_or_else(|| "reveal".to_string())
        .trim()
        .to_ascii_lowercase();
    let action = match action.as_str() {
        "" | "reveal" | "explorer" | "select" => "reveal",
        "open" | "file" => "open",
        "folder" | "parent" => "folder",
        "workspace" | "project" => "workspace",
        _ => {
            return Err(ApiError::bad(
                "不支持的打开方式，可选值：open（打开文件）、reveal（在文件浏览器中定位）、folder（打开所在文件夹）、workspace（打开项目工作区）",
            ))
        }
    };
    Ok(action.to_string())
}

pub async fn open_project_workspace(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> ApiResult {
    let project = collab::get_project(&state, &id)
        .await
        .map_err(|_| ApiError::not_found("项目不存在"))?;
    let workspace_abs = tokio::fs::canonicalize(Path::new(&project.workspace_path))
        .await
        .map_err(|_| ApiError::bad("项目工作区不存在或不可读，无法打开"))?;
    if !workspace_abs.is_dir() {
        return Err(ApiError::bad("项目工作区路径不是文件夹，无法打开"));
    }
    open_folder(&workspace_abs)?;
    ok(json!({
        "ok": true,
        "action": "workspace",
        "path": clean_path(&workspace_abs),
    }))
}

pub async fn open_artifact(
    State(state): State<AppState>,
    AxPath((id, aid)): AxPath<(String, String)>,
    body: Bytes,
) -> ApiResult {
    let action = parse_action(&body)?;
    let project = collab::get_project(&state, &id)
        .await
        .map_err(|_| ApiError::not_found("项目不存在"))?;
    let workspace_abs = tokio::fs::canonicalize(Path::new(&project.workspace_path))
        .await
        .map_err(|_| ApiError::bad("项目工作区不存在或不可读，无法打开"))?;
    if !workspace_abs.is_dir() {
        return Err(ApiError::bad("项目工作区路径不是文件夹，无法打开"));
    }

    if action == "workspace" {
        open_folder(&workspace_abs)?;
        return ok(json!({
            "ok": true,
            "action": "workspace",
            "path": clean_path(&workspace_abs),
        }));
    }

    let artifact = sqlx::query_as::<_, Artifact>(
        "SELECT * FROM artifacts WHERE id = ? AND project_id = ?",
    )
    .bind(&aid)
    .bind(&id)
    .fetch_optional(state.db())
    .await?
    .ok_or_else(|| ApiError::not_found("产物不存在"))?;

    let rel = artifact
        .path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty());
    let Some(rel) = rel else {
        if action == "folder" || action == "reveal" {
            open_folder(&workspace_abs)?;
            return ok(json!({
                "ok": true,
                "action": "workspace",
                "path": clean_path(&workspace_abs),
            }));
        }
        return Err(ApiError::bad(
            "该产物未关联工作区文件，无法直接打开；可以改为打开项目工作区",
        ));
    };
    let clean = collab::sanitize_relative_path(rel).map_err(|_| {
        ApiError {
            status: StatusCode::BAD_REQUEST,
            message: "产物路径非法：仅允许打开项目工作区内的相对路径，拒绝路径穿越或绝对路径".to_string(),
        }
    })?;
    let target = workspace_abs.join(&clean);
    let target_abs: PathBuf = tokio::fs::canonicalize(&target)
        .await
        .map_err(|_| ApiError::not_found(ARTIFACT_MISSING_MESSAGE))?;
    if !target_abs.starts_with(&workspace_abs) {
        return Err(ApiError {
            status: StatusCode::FORBIDDEN,
            message: "拒绝打开项目工作区之外的文件".to_string(),
        });
    }

    match action.as_str() {
        "open" => {
            if target_abs.is_dir() {
                open_folder(&target_abs)?;
            } else {
                open_with_default_app(&target_abs)?;
            }
        }
        "folder" => {
            let folder = if target_abs.is_dir() {
                target_abs.clone()
            } else {
                target_abs
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| workspace_abs.clone())
            };
            open_folder(&folder)?;
        }
        _ => {
            reveal_in_explorer(&target_abs)?;
        }
    }

    ok(json!({
        "ok": true,
        "action": action,
        "path": clean_path(&target_abs),
    }))
}
