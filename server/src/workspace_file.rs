//! 项目工作区文件读取：供文档中的相对链接/图片以及网页内直接打开工作区文件使用。
//! 支持图片、音视频、PDF 与文本文件的 inline 直出，并支持 Range 分段请求；
//! 其他类型以附件形式返回，始终限制在项目工作区目录内。

use std::io::SeekFrom;
use std::path::PathBuf;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE,
    RANGE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use crate::api::{ApiError, ARTIFACT_MISSING_MESSAGE};
use crate::collab;
use crate::state::AppState;

const MAX_INLINE_TEXT_BYTES: u64 = 30 * 1024 * 1024;

#[derive(Debug, Deserialize)]
pub struct WorkspaceFileQuery {
    pub path: Option<String>,
}

fn content_type_for(ext: &str) -> Option<(&'static str, bool, bool)> {
    // (mime, inline, add sandbox csp)
    match ext {
        "png" => Some(("image/png", true, false)),
        "jpg" | "jpeg" => Some(("image/jpeg", true, false)),
        "gif" => Some(("image/gif", true, false)),
        "webp" => Some(("image/webp", true, false)),
        "svg" => Some(("image/svg+xml", true, true)),
        "bmp" => Some(("image/bmp", true, false)),
        "avif" => Some(("image/avif", true, false)),
        "ico" => Some(("image/x-icon", true, false)),
        "mp4" | "m4v" => Some(("video/mp4", true, false)),
        "webm" => Some(("video/webm", true, false)),
        "ogv" => Some(("video/ogg", true, false)),
        "ogg" | "oga" => Some(("audio/ogg", true, false)),
        "mov" => Some(("video/quicktime", true, false)),
        "mp3" => Some(("audio/mpeg", true, false)),
        "wav" => Some(("audio/wav", true, false)),
        "m4a" => Some(("audio/mp4", true, false)),
        "aac" => Some(("audio/aac", true, false)),
        "flac" => Some(("audio/flac", true, false)),
        "pdf" => Some(("application/pdf", true, false)),
        "txt" | "md" | "markdown" | "json" | "csv" | "tsv" | "log" | "xml" | "yaml" | "yml"
        | "toml" | "ini" | "cfg" | "conf" | "py" | "js" | "mjs" | "cjs" | "ts" | "tsx"
        | "jsx" | "rs" | "go" | "c" | "h" | "cpp" | "hpp" | "java" | "sh" | "bat" | "ps1"
        | "sql" | "css" | "html" | "htm" => Some(("text/plain; charset=utf-8", true, false)),
        _ => None,
    }
}

fn parse_range(header: &str, size: u64) -> Option<(u64, u64)> {
    if size == 0 {
        return None;
    }
    let spec = header.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start_s, end_s) = spec.split_once('-')?;
    if start_s.trim().is_empty() {
        let suffix: u64 = end_s.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = size.saturating_sub(suffix);
        return Some((start, size - 1));
    }
    let start: u64 = start_s.trim().parse().ok()?;
    if start >= size {
        return None;
    }
    let end = if end_s.trim().is_empty() {
        size - 1
    } else {
        end_s.trim().parse::<u64>().ok()?.min(size - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

pub async fn workspace_file(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<WorkspaceFileQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let project = collab::get_project(&state, &id)
        .await
        .map_err(|_| ApiError::not_found("项目不存在"))?;
    let raw_path = query
        .path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| ApiError::bad("缺少文件路径参数 path"))?;
    let clean = collab::sanitize_relative_path(raw_path).map_err(|_| ApiError {
        status: StatusCode::BAD_REQUEST,
        message: "文件路径非法：仅允许读取项目工作区内的相对路径，拒绝路径穿越或绝对路径".to_string(),
    })?;
    let workspace_abs = tokio::fs::canonicalize(std::path::Path::new(&project.workspace_path))
        .await
        .map_err(|_| ApiError::bad("项目工作区不存在或不可读，无法读取文件"))?;
    let target: PathBuf = workspace_abs.join(&clean);
    let target_abs = tokio::fs::canonicalize(&target)
        .await
        .map_err(|_| ApiError::not_found(ARTIFACT_MISSING_MESSAGE))?;
    if !target_abs.starts_with(&workspace_abs) {
        return Err(ApiError {
            status: StatusCode::FORBIDDEN,
            message: "拒绝读取项目工作区之外的文件".to_string(),
        });
    }
    let meta = tokio::fs::metadata(&target_abs)
        .await
        .map_err(|_| ApiError::not_found(ARTIFACT_MISSING_MESSAGE))?;
    if !meta.is_file() {
        return Err(ApiError::bad("目标路径不是可读取的文件"));
    }
    let ext = target_abs
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let (mime, inline, sandbox) =
        content_type_for(&ext).unwrap_or(("application/octet-stream", false, false));
    if mime.starts_with("text/") && meta.len() > MAX_INLINE_TEXT_BYTES {
        return Err(ApiError {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            message: "文本文件过大（超过 30MB），请使用「在文件浏览器打开」查看".to_string(),
        });
    }
    let size = meta.len();

    let range_header = headers.get(RANGE).and_then(|v| v.to_str().ok());
    let (status, start, end) = match range_header {
        Some(raw) => match parse_range(raw, size) {
            Some((start, end)) => (StatusCode::PARTIAL_CONTENT, start, end),
            None => {
                return Err(ApiError {
                    status: StatusCode::RANGE_NOT_SATISFIABLE,
                    message: format!("请求的文件 Range 无效或超出范围（文件大小 {size} 字节）"),
                })
            }
        },
        None => (StatusCode::OK, 0, size.saturating_sub(1)),
    };
    let body_len = if size == 0 { 0 } else { end - start + 1 };

    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, mime)
        .header(
            CONTENT_DISPOSITION,
            if inline { "inline" } else { "attachment" },
        )
        .header(ACCEPT_RANGES, "bytes")
        .header(CACHE_CONTROL, "no-store")
        .header(X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(CONTENT_LENGTH, body_len.to_string());
    if sandbox {
        builder = builder.header("Content-Security-Policy", "sandbox");
    }
    if status == StatusCode::PARTIAL_CONTENT {
        builder = builder.header(CONTENT_RANGE, format!("bytes {start}-{end}/{size}"));
    }
    if size == 0 {
        return builder
            .body(Body::empty())
            .map_err(|_| ApiError::bad("构建文件响应失败"));
    }

    let mut file = tokio::fs::File::open(&target_abs)
        .await
        .map_err(|_| ApiError::not_found(ARTIFACT_MISSING_MESSAGE))?;
    if start > 0 {
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|_| ApiError::bad("读取文件失败"))?;
    }
    let stream = ReaderStream::new(file.take(body_len));
    builder
        .body(Body::from_stream(stream))
        .map_err(|_| ApiError::bad("构建文件响应失败"))
}
