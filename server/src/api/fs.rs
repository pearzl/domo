use std::path::{Path, PathBuf};

use axum::extract::Query;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{ok, ApiError, ApiResult};

fn clean_path(path: &Path) -> String {
    let s = path.to_string_lossy().to_string();
    s.strip_prefix(r"\\?\").map(|v| v.to_string()).unwrap_or(s)
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn system_roots() -> Vec<Value> {
    let mut out = Vec::new();
    #[cfg(windows)]
    {
        for letter in b'A'..=b'Z' {
            let root = format!("{}:\\", letter as char);
            if Path::new(&root).exists() {
                out.push(json!({ "name": format!("{}:", letter as char), "path": root }));
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = &mut out;
        out.push(json!({ "name": "/", "path": "/" }));
    }
    let home = home_dir();
    if home.exists() {
        out.push(json!({ "name": "主目录", "path": clean_path(&home) }));
    }
    out
}

#[derive(Debug, Deserialize)]
pub struct FsListQuery {
    pub path: Option<String>,
}

pub async fn list_dir(Query(query): Query<FsListQuery>) -> ApiResult {
    let raw = query.path.unwrap_or_default().trim().to_string();
    let base = if raw.is_empty() {
        home_dir()
    } else {
        PathBuf::from(&raw)
    };
    if !base.exists() {
        return Err(ApiError::not_found(format!("目录不存在：{}", clean_path(&base))));
    }
    if !base.is_dir() {
        return Err(ApiError::bad(format!("不是文件夹：{}", clean_path(&base))));
    }
    let canonical = std::fs::canonicalize(&base).unwrap_or(base);
    let mut entries: Vec<(String, String)> = Vec::new();
    let read = std::fs::read_dir(&canonical)
        .map_err(|e| ApiError::bad(format!("无法读取目录：{e}")))?;
    for item in read.flatten() {
        let path = item.path();
        let name = item.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let is_dir = item.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if !is_dir {
            continue;
        }
        entries.push((name, clean_path(&path)));
    }
    entries.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    let entries_json: Vec<Value> = entries
        .into_iter()
        .map(|(name, path)| json!({ "name": name, "path": path }))
        .collect();
    let parent = canonical
        .parent()
        .filter(|p| !clean_path(p).is_empty())
        .map(clean_path);
    let separator = if cfg!(windows) { "\\" } else { "/" };
    ok(json!({
        "path": clean_path(&canonical),
        "parent": parent,
        "entries": entries_json,
        "roots": system_roots(),
        "home": clean_path(&home_dir()),
        "separator": separator
    }))
}

#[derive(Debug, Deserialize)]
pub struct MkdirInput {
    pub path: Option<String>,
    pub parent: Option<String>,
    pub name: Option<String>,
}

fn validate_folder_name(name: &str) -> Result<String, ApiError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad("文件夹名称不能为空"));
    }
    if trimmed == "." || trimmed == ".." {
        return Err(ApiError::bad("文件夹名称无效"));
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains(':') {
        return Err(ApiError::bad("文件夹名称不能包含路径分隔符或冒号"));
    }
    Ok(trimmed.to_string())
}

pub async fn mkdir(Json(input): Json<MkdirInput>) -> ApiResult {
    let target: PathBuf = if let Some(path) = input.path.filter(|p| !p.trim().is_empty()) {
        let p = PathBuf::from(path.trim());
        if !p.is_absolute() {
            return Err(ApiError::bad("目录路径必须是绝对路径"));
        }
        p
    } else {
        let parent = input.parent.unwrap_or_default();
        let parent = parent.trim();
        if parent.is_empty() {
            return Err(ApiError::bad("缺少父目录"));
        }
        let name = validate_folder_name(input.name.as_deref().unwrap_or(""))?;
        PathBuf::from(parent).join(name)
    };
    std::fs::create_dir_all(&target)
        .map_err(|e| ApiError::bad(format!("创建文件夹失败：{e}")))?;
    let canonical = std::fs::canonicalize(&target).unwrap_or(target);
    ok(json!({ "path": clean_path(&canonical) }))
}
