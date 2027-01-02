mod agents;
mod api;
mod artifact_open;
mod artifact_raw;
mod collab;
mod contracts;
mod db;
mod discovery;
mod domo;
mod domo_config;
mod http_client;
mod mcp;
mod models;
mod prompts;
mod quota_limit;
mod requirement_handoff;
mod schedule;
mod scheduler;
mod state;
mod trace;
mod turn_anomaly;
mod workspace_file;

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::Result;
use axum::http::HeaderValue;
use axum::middleware;
use axum::Router;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};

use crate::state::AppState;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,domo_server=info")),
        )
        .init();

    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("mcp-stdio") => return mcp::serve().await,
        Some("global-mcp-stdio") => return mcp::serve_global().await,
        Some("--help") | Some("-h") => {
            println!("DOMO server\n\n  domo-server                    start local server (auto-detects installed agents)\n  domo-server mcp-stdio          built-in collaboration MCP server\n  domo-server global-mcp-stdio   global assistant (Domo) MCP server");
            return Ok(());
        }
        _ => {}
    }

    let data_dir = std::env::var("DOMO_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("data"));
    let data_dir = if data_dir.is_absolute() {
        data_dir
    } else {
        std::env::current_dir()?.join(data_dir)
    };
    std::fs::create_dir_all(&data_dir)?;
    let db_path = data_dir.join("domo.sqlite");
    if let Err(error) = db::validate_schema_path(&db_path).await {
        eprintln!("DOMO 启动失败：{error}");
        std::process::exit(1);
    }
    let db = db::init_pool(&db_path).await?;
    db::migrate(&db).await?;
    // SQLite 执行 ALTER TABLE 后重置连接池，避免旧 schema 缓存导致 sqlx 解码异常。
    db.close().await;
    let db = db::init_pool(&db_path).await?;
    // 启动阶段只做快速数据库清理，不执行任何外部检测命令；发现与探测放在服务监听之后异步进行。
    if let Err(error) = discovery::cleanup_legacy_profiles(&db).await {
        tracing::warn!("清理旧 Agent 配置失败: {error:#}");
    }
    db::seed(&db).await?;

    let addr: SocketAddr = format!(
        "127.0.0.1:{}",
        std::env::var("DOMO_PORT").unwrap_or_else(|_| "4310".to_string())
    )
    .parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let local_addr = listener.local_addr()?;
    let base_url = format!("http://127.0.0.1:{}", local_addr.port());

    let (events_tx, _) = tokio::sync::broadcast::channel::<String>(512);
    let state = AppState::new(db, data_dir.clone(), base_url.clone(), events_tx);
    if let Err(error) = domo::recover_interrupted_turns(&state).await {
        tracing::warn!("恢复中断的 Domo 对话失败: {error:#}");
    }
    if let Err(error) = scheduler::recover_orphaned_turns(&state).await {
        tracing::warn!("恢复中断的成员轮次失败: {error:#}");
    }
    trace::cleanup(&state).await;
    tokio::spawn({
        let state = state.clone();
        async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(6 * 3600));
            interval.tick().await;
            loop {
                interval.tick().await;
                trace::cleanup(&state).await;
            }
        }
    });
    scheduler::start(state.clone());
    // 页面/服务已就绪后再在后台异步扫描并探测本机 Agent，不阻塞启动。
    tokio::spawn({
        let state = state.clone();
        async move {
            discovery::background_initialize(state).await;
        }
    });

    let web_dist = find_web_dist();
    let static_service = ServeDir::new(&web_dist).not_found_service(ServeFile::new(web_dist.join("index.html")));

    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(|origin: &HeaderValue, _| {
            api::is_local_origin(origin.to_str().unwrap_or(""))
        }))
        .allow_methods(Any)
        .allow_headers([
            axum::http::header::ACCEPT,
            axum::http::header::CONTENT_TYPE,
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderName::from_static("x-domo-token"),
        ]);
    let app = Router::new()
        .merge(api::router())
        .with_state(state.clone())
        .layer(middleware::from_fn_with_state(state, api::local_api_guard))
        .layer(cors)
        .fallback_service(static_service);

    tracing::info!("DOMO 已启动: {base_url}  (数据目录: {})", data_dir.display());
    println!("DOMO 已启动: {base_url}");
    axum::serve(listener, app).await?;
    Ok(())
}

fn find_web_dist() -> PathBuf {
    if let Ok(dir) = std::env::var("DOMO_WEB_DIST") {
        return PathBuf::from(dir);
    }
    let candidates = [
        PathBuf::from("web/dist"),
        PathBuf::from("../web/dist"),
    ];
    for candidate in &candidates {
        if candidate.join("index.html").exists() {
            if let Ok(abs) = std::fs::canonicalize(candidate) {
                return abs;
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(|p| p.to_path_buf());
        while let Some(d) = dir {
            let candidate = d.join("web").join("dist");
            if candidate.join("index.html").exists() {
                return candidate;
            }
            dir = d.parent().map(|p| p.to_path_buf());
        }
    }
    std::env::current_dir()
        .map(|d| d.join("web").join("dist"))
        .unwrap_or_else(|_| PathBuf::from("web/dist"))
}
