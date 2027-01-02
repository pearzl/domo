//! 产物原始文件安全读取：仅允许读取项目工作区内的图片/视频/音频/PDF 等可预览文件，
//! 支持媒体与 PDF 直出及 Range 分段请求（便于浏览器播放器/PDF 阅读器拖动和翻页）。

use std::io::SeekFrom;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::extract::{Path as AxPath, State};
use axum::http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE,
    CONTENT_TYPE, RANGE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use crate::api::{ApiError, ARTIFACT_MISSING_MESSAGE};
use crate::collab;
use crate::models::Artifact;
use crate::state::AppState;

/// 单文件原始预览上限 100MB，避免本地服务被过大文件拖垮。
const MAX_RAW_BYTES: u64 = 100 * 1024 * 1024;

fn unsupported_type(ext: &str) -> ApiError {
    ApiError {
        status: StatusCode::UNSUPPORTED_MEDIA_TYPE,
        message: format!(
            "暂不支持直接读取该文件类型（{}）。目前支持图片（png/jpg/jpeg/gif/webp/svg/bmp/avif）、视频（mp4/webm/ogv/mov/m4v）、音频（mp3/wav/ogg/m4a/aac/flac）与 PDF；其他类型请在文件浏览器中打开。",
            if ext.is_empty() { "无扩展名" } else { ext }
        ),
    }
}

fn content_type_for(ext: &str) -> Option<&'static str> {
    match ext {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "svg" => Some("image/svg+xml"),
        "bmp" => Some("image/bmp"),
        "avif" => Some("image/avif"),
        "mp4" | "m4v" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "ogv" => Some("video/ogg"),
        "ogg" | "oga" => Some("audio/ogg"),
        "mov" => Some("video/quicktime"),
        "pdf" => Some("application/pdf"),
        "mp3" => Some("audio/mpeg"),
        "wav" => Some("audio/wav"),
        "m4a" => Some("audio/mp4"),
        "aac" => Some("audio/aac"),
        "flac" => Some("audio/flac"),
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

pub async fn artifact_raw(
    State(state): State<AppState>,
    AxPath((id, aid)): AxPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let project = collab::get_project(&state, &id)
        .await
        .map_err(|_| ApiError::not_found("项目不存在"))?;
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
        .filter(|p| !p.is_empty())
        .ok_or_else(|| ApiError::bad("该产物未关联工作区文件，无法预览原始内容"))?;
    let clean = collab::sanitize_relative_path(rel)
        .map_err(|_| ApiError::bad("产物路径非法：仅允许读取项目工作区内的相对路径，拒绝路径穿越或绝对路径"))?;

    let workspace_abs = tokio::fs::canonicalize(Path::new(&project.workspace_path))
        .await
        .map_err(|_| ApiError::bad("项目工作区不存在或不可读，无法预览文件"))?;
    let target = workspace_abs.join(&clean);
    let target_abs: PathBuf = tokio::fs::canonicalize(&target)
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
        return Err(ApiError::bad("产物路径不是可读取的文件"));
    }
    let ext = target_abs
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let Some(mime) = content_type_for(&ext) else {
        return Err(unsupported_type(&ext));
    };
    let size = meta.len();
    if size > MAX_RAW_BYTES {
        return Err(ApiError {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            message: format!(
                "产物文件过大（约 {:.1} MB，超过 100MB 上限），暂不支持在线预览，请在工作区中打开",
                size as f64 / 1024.0 / 1024.0
            ),
        });
    }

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
        .header(CONTENT_DISPOSITION, "inline")
        .header(ACCEPT_RANGES, "bytes")
        .header(CACHE_CONTROL, "no-store")
        .header(X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(CONTENT_LENGTH, body_len.to_string());
    if status == StatusCode::PARTIAL_CONTENT {
        builder = builder.header(CONTENT_RANGE, format!("bytes {start}-{end}/{size}"));
    }
    if size == 0 {
        return builder
            .body(Body::empty())
            .map_err(|_| ApiError::bad("构建产物预览响应失败"));
    }

    let mut file = tokio::fs::File::open(&target_abs)
        .await
        .map_err(|_| ApiError::not_found(ARTIFACT_MISSING_MESSAGE))?;
    if start > 0 {
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|_| ApiError::bad("读取产物文件失败"))?;
    }
    let stream = ReaderStream::new(file.take(body_len));
    builder
        .body(Body::from_stream(stream))
        .map_err(|_| ApiError::bad("构建产物预览响应失败"))
}
