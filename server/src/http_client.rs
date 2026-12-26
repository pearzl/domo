//! Minimal HTTP/1.1 JSON client used by the mock ACP agent and MCP stdio bridge.
//! Avoids pulling a full HTTP client crate so the server builds offline.

use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn parse_http_url(url: &str) -> Result<(String, String)> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| anyhow!("仅支持 http:// 地址: {url}"))?;
    let (hostport, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if hostport.is_empty() {
        return Err(anyhow!("URL 缺少主机名: {url}"));
    }
    Ok((hostport.to_string(), path.to_string()))
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn decode_chunked(mut body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = body.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = String::from_utf8_lossy(&body[..pos]);
        let size_str = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_str, 16) else {
            break;
        };
        body = &body[pos + 2..];
        if size == 0 {
            break;
        }
        if body.len() < size {
            out.extend_from_slice(body);
            break;
        }
        out.extend_from_slice(&body[..size]);
        body = &body[size..];
        if body.starts_with(b"\r\n") {
            body = &body[2..];
        }
    }
    out
}

pub async fn request_json(
    method: &str,
    url: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> Result<(u16, Value)> {
    request_json_with_local(method, url, token, None, body).await
}

pub async fn request_json_with_local(
    method: &str,
    url: &str,
    token: Option<&str>,
    local_token: Option<&str>,
    body: Option<&Value>,
) -> Result<(u16, Value)> {
    let (hostport, path) = parse_http_url(url)?;
    let body_bytes = body
        .map(|b| serde_json::to_vec(b).unwrap_or_else(|_| b"{}".to_vec()))
        .unwrap_or_default();
    let mut stream = TcpStream::connect(&hostport)
        .await
        .with_context(|| format!("连接 {hostport} 失败"))?;
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {hostport}\r\nAccept: application/json\r\nConnection: close\r\n"
    );
    if let Some(tok) = token {
        head.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    if let Some(local) = local_token.filter(|t| !t.trim().is_empty()) {
        head.push_str(&format!("X-Domo-Token: {local}\r\n"));
    }
    if body.is_some() {
        head.push_str("Content-Type: application/json\r\n");
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n", body_bytes.len()));
    stream.write_all(head.as_bytes()).await?;
    if !body_bytes.is_empty() {
        stream.write_all(&body_bytes).await?;
    }
    stream.flush().await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let header_end = find_header_end(&raw).ok_or_else(|| anyhow!("HTTP 响应格式无效"))?;
    let head_text = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = head_text.lines();
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow!("无法解析 HTTP 状态: {status_line}"))?;
    let chunked = head_text
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    let mut body_raw = raw[header_end + 4..].to_vec();
    if chunked {
        body_raw = decode_chunked(&body_raw);
    }
    let value: Value = if body_raw.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body_raw).unwrap_or_else(|_| {
            Value::String(String::from_utf8_lossy(&body_raw).to_string())
        })
    };
    Ok((status, value))
}

pub async fn get_json(url: &str, token: Option<&str>) -> Result<(u16, Value)> {
    request_json("GET", url, token, None).await
}

pub async fn post_json(url: &str, token: Option<&str>, body: &Value) -> Result<(u16, Value)> {
    request_json("POST", url, token, Some(body)).await
}

pub async fn patch_json(url: &str, token: Option<&str>, body: &Value) -> Result<(u16, Value)> {
    request_json("PATCH", url, token, Some(body)).await
}

pub async fn get_json_local(
    url: &str,
    token: Option<&str>,
    local_token: Option<&str>,
) -> Result<(u16, Value)> {
    request_json_with_local("GET", url, token, local_token, None).await
}

pub async fn post_json_local(
    url: &str,
    token: Option<&str>,
    local_token: Option<&str>,
    body: &Value,
) -> Result<(u16, Value)> {
    request_json_with_local("POST", url, token, local_token, Some(body)).await
}

pub async fn patch_json_local(
    url: &str,
    token: Option<&str>,
    local_token: Option<&str>,
    body: &Value,
) -> Result<(u16, Value)> {
    request_json_with_local("PATCH", url, token, local_token, Some(body)).await
}

/// Helper for callers that expect a successful JSON payload or an error string.
pub async fn expect_ok(result: Result<(u16, Value)>, action: &str) -> Result<Value> {
    match result {
        Ok((status, value)) if (200..300).contains(&status) => Ok(value),
        Ok((status, value)) => {
            let msg = value
                .get("error")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| value.to_string());
            Err(anyhow!("{action} 失败（HTTP {status}）: {msg}"))
        }
        Err(error) => Err(anyhow!("{action} 失败: {error:#}")),
    }
}
