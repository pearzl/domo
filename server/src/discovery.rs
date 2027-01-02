//! 本机 Agent 自动发现。
//!
//! 内置常见 ACP / CLI 编程 Agent 的启动配置（OpenCode、Codex、Google Antigravity、Pi/Pai、
//! Claude Code、CodeBuddy、Gemini CLI、Qwen Code、Cursor、Copilot、Cline、Kilo、Goose 等），
//! 在 PATH 与常见安装目录中检测可执行文件；同时扫描任意 `*-acp` 适配器，并支持
//! 通过 `DOMO_EXTRA_AGENTS` 注入自定义 Agent 预设（JSON 数组或 JSON 文件路径）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::Result;
use serde_json::{json, Value};
use sqlx::SqlitePool;

use crate::models::{new_id, now, AgentProfile};

struct PresetSpec {
    key: &'static str,
    name: &'static str,
    description: &'static str,
    install_hint: &'static str,
}

const PRESETS: &[PresetSpec] = &[
    PresetSpec {
        key: "opencode",
        name: "OpenCode",
        description: "开源终端编程 Agent，原生支持 ACP 协议（opencode acp）。",
        install_hint: "安装 OpenCode CLI 并完成登录（opencode auth login）；可执行文件需在 PATH 中：https://opencode.ai",
    },
    PresetSpec {
        key: "codex",
        name: "Codex",
        description: "OpenAI Codex CLI，DOMO 通过内置 Codex exec 适配器接入（自动注入 domo_collab MCP 工具）。",
        install_hint: "安装 OpenAI Codex CLI 并运行 codex login；若已安装 codex-acp 适配器则优先走 ACP",
    },
    PresetSpec {
        key: "antigravity",
        name: "Google Antigravity",
        description: "Google Antigravity CLI（agy），原生 ACP 服务器（agy acp），支持 MCP 工具与模型选择。",
        install_hint: "安装 Antigravity CLI（https://antigravity.google/cli）并登录（agy login 或 agy acp --login），确保 agy 在 PATH 中；需要 1.5.0 及以上版本",
    },
    PresetSpec {
        key: "codebuddy",
        name: "CodeBuddy",
        description: "CodeBuddy CLI，原生支持 ACP 协议（codebuddy --acp）。",
        install_hint: "安装 CodeBuddy CLI 并完成登录，确保 codebuddy 在 PATH 中",
    },
    PresetSpec {
        key: "pi",
        name: "Pi / Pai",
        description: "Pi（Pai）编程 Agent，通过 pi-acp 适配器以 ACP 协议接入。",
        install_hint: "安装 Pi Coding Agent 与适配器：npm install -g pi-acp（或 pai-acp）",
    },
    PresetSpec {
        key: "claude",
        name: "Claude Code",
        description: "Anthropic Claude Code，通过官方 ACP 适配器接入。",
        install_hint: "安装适配器：npm install -g @agentclientprotocol/claude-agent-acp（旧包名 @zed-industries/claude-code-acp）",
    },
    PresetSpec {
        key: "gemini",
        name: "Gemini CLI",
        description: "Google Gemini CLI，原生 ACP 支持（gemini --acp / --experimental-acp）。",
        install_hint: "安装 Gemini CLI 并完成登录，确保 gemini 在 PATH 中",
    },
    PresetSpec {
        key: "qwen",
        name: "Qwen Code",
        description: "Qwen Code CLI（通义千问代码 Agent），支持 ACP 模式。",
        install_hint: "安装 Qwen Code CLI 并完成登录，确保 qwen 在 PATH 中",
    },
    PresetSpec {
        key: "cursor",
        name: "Cursor Agent",
        description: "Cursor CLI 编程 Agent，原生支持 ACP（cursor-agent acp）。",
        install_hint: "安装 Cursor CLI，确保 cursor-agent 在 PATH 中",
    },
    PresetSpec {
        key: "copilot",
        name: "GitHub Copilot CLI",
        description: "GitHub Copilot CLI，原生支持 ACP（copilot --acp）。",
        install_hint: "安装 GitHub Copilot CLI（npm install -g @github/copilot），确保 copilot 在 PATH 中",
    },
    PresetSpec {
        key: "cline",
        name: "Cline",
        description: "Cline CLI，原生支持 ACP（cline --acp）。",
        install_hint: "安装 Cline CLI（npm install -g cline），确保 cline 在 PATH 中",
    },
    PresetSpec {
        key: "kilo",
        name: "Kilo Code",
        description: "Kilo Code CLI，原生支持 ACP（kilo acp）。",
        install_hint: "安装 Kilo CLI（npm install -g @kilocode/cli），确保 kilo 在 PATH 中",
    },
    PresetSpec {
        key: "goose",
        name: "Goose",
        description: "Block Goose，原生支持 ACP（goose acp）。",
        install_hint: "安装 Goose CLI，确保 goose 在 PATH 中",
    },
];

/// 自定义预设：DOMO_EXTRA_AGENTS 环境变量（JSON 数组，或 JSON 文件路径）。
fn extra_presets() -> Vec<Value> {
    let raw = std::env::var("DOMO_EXTRA_AGENTS").unwrap_or_default();
    let text = raw.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let content = if text.starts_with('[') || text.starts_with('{') {
        text.to_string()
    } else {
        std::fs::read_to_string(text).unwrap_or_default()
    };
    match serde_json::from_str::<Value>(&content) {
        Ok(Value::Array(items)) => items.into_iter().filter(|v| v.is_object()).collect(),
        Ok(obj @ Value::Object(_)) => {
            if let Some(arr) = obj.get("agents").and_then(|v| v.as_array()) {
                arr.clone()
            } else {
                vec![obj]
            }
        }
        _ => Vec::new(),
    }
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).filter(|p| !p.as_os_str().is_empty())
}

fn search_dirs() -> Vec<PathBuf> {
    static CACHE: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    CACHE.get_or_init(search_dirs_uncached).clone()
}

fn search_dirs_uncached() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    if let Some(extra) = std::env::var_os("DOMO_AGENT_SEARCH_PATHS") {
        dirs.extend(std::env::split_paths(&extra));
    }
    if let Some(home) = env_dir("HOME").or_else(|| env_dir("USERPROFILE")) {
        for sub in [
            ".local/bin",
            ".opencode/bin",
            ".bun/bin",
            ".cargo/bin",
            ".volta/bin",
            ".pi/bin",
            ".npm-global/bin",
        ] {
            dirs.push(home.join(sub));
        }
    }
    if cfg!(windows) {
        if let Some(appdata) = env_dir("APPDATA") {
            dirs.push(appdata.join("npm"));
            let fnm = appdata.join("fnm");
            if let Ok(alias) = fnm.join("aliases").join("default").join("bin").into_os_string().into_string() {
                dirs.push(PathBuf::from(alias));
            }
            if let Ok(entries) = std::fs::read_dir(fnm.join("node-versions")) {
                for e in entries.flatten() {
                    dirs.push(e.path().join("installation"));
                }
            }
        }
        if let Some(local) = env_dir("LOCALAPPDATA") {
            for sub in [
                "pnpm",
                "pnpm/bin",
                "Programs/OpenAI/Codex/bin",
                "Programs/cursor/resources/app/bin",
                "agy/bin",
            ] {
                dirs.push(local.join(sub));
            }
            if let Ok(entries) = std::fs::read_dir(local.join("fnm_multishells")) {
                // fnm 会累积数万个临时 shell 目录，只取名称最新的少数几个兜底。
                let mut shells: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect();
                shells.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
                dirs.extend(shells.into_iter().take(6));
            }
        }
    } else {
        for d in ["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin", "/snap/bin"] {
            dirs.push(PathBuf::from(d));
        }
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for d in dirs {
        if d.as_os_str().is_empty() {
            continue;
        }
        let key = if cfg!(windows) {
            d.to_string_lossy().to_lowercase()
        } else {
            d.to_string_lossy().to_string()
        };
        if seen.insert(key) {
            out.push(d);
        }
    }
    out
}

fn is_executable_file(p: &Path) -> bool {
    if !p.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = p.metadata() {
            if meta.permissions().mode() & 0o111 == 0 {
                return false;
            }
        }
    }
    true
}

fn try_dirs(program: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let path = Path::new(program);
    if program.contains('/') || program.contains('\\') || path.is_absolute() {
        return if is_executable_file(path) { Some(path.to_path_buf()) } else { None };
    }
    for dir in dirs {
        #[cfg(windows)]
        {
            let has_ext = path.extension().is_some();
            let exts: Vec<&str> = if has_ext { vec![""] } else { vec![".exe", ".cmd", ".bat", ".com", ""] };
            for ext in exts {
                let cand = if ext.is_empty() {
                    dir.join(program)
                } else {
                    dir.join(format!("{program}{ext}"))
                };
                if is_executable_file(&cand) {
                    // 跳过 Windows 上无扩展名的 shell 脚本（如 npm 生成的 bash shim），优先 .exe/.cmd
                    if ext.is_empty() {
                        let name = cand.file_name().and_then(|n| n.to_str()).unwrap_or("");
                        if !name.to_lowercase().ends_with(".exe") {
                            if let Ok(bytes) = std::fs::read(&cand) {
                                if bytes.starts_with(b"#!/") {
                                    continue;
                                }
                            }
                        }
                    }
                    return Some(cand);
                }
            }
        }
        #[cfg(not(windows))]
        {
            let cand = dir.join(program);
            if is_executable_file(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

/// 在 PATH 与常见安装目录中查找命令；返回完整路径。
pub fn find_command(program: &str) -> Option<PathBuf> {
    let program = program.trim();
    if program.is_empty() {
        return None;
    }
    try_dirs(program, &search_dirs())
}

/// 供调度/探测使用：尽量解析为可执行文件完整路径；找不到时原样返回。
pub fn resolve_program(program: &str) -> String {
    let program = program.trim();
    match find_command(program) {
        Some(p) => p.to_string_lossy().to_string(),
        None => program.to_string(),
    }
}

fn prettify(stem: &str) -> String {
    let base = stem.trim_end_matches("-acp").trim_end_matches("_acp");
    let mut out = String::new();
    for (i, part) in base.split(['-', '_']).filter(|s| !s.is_empty()).enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    if out.is_empty() {
        stem.to_string()
    } else {
        out
    }
}

fn first_line(text: &str) -> String {
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let cleaned: String = t.chars().take(120).collect();
        return cleaned;
    }
    String::new()
}

/// 运行 `--version` / `--help` 等短命令并捕获输出（超时kill）。
async fn capture(program: &str, args: &[&str], timeout_secs: u64) -> Option<(bool, String)> {
    let args_vec: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut cmd = crate::agents::command_for(program, &args_vec);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output()).await;
    match out {
        Ok(Ok(output)) => {
            let mut text = String::from_utf8_lossy(&output.stdout).to_string();
            if text.trim().is_empty() {
                text = String::from_utf8_lossy(&output.stderr).to_string();
            }
            Some((output.status.success(), text))
        }
        _ => None,
    }
}

async fn detect_version(program: &str) -> Option<String> {
    let (_ok, text) = capture(program, &["--version"], 4).await?;
    let line = first_line(&text);
    if line.is_empty() { None } else { Some(line) }
}

struct Detection {
    command: String,
    resolved: Option<String>,
    args: Vec<String>,
    env: Value,
    protocol: String,
    installed: bool,
    usable: bool,
    version: Option<String>,
    note: String,
    install_hint: String,
    name: String,
    description: String,
    preset_key: String,
    check_version: bool,
}

fn detect_acp(
    preset_key: &str,
    name: &str,
    description: &str,
    install_hint: &str,
    candidates: &[&str],
    args: &[&str],
) -> Detection {
    for cand in candidates {
        if let Some(found) = find_command(cand) {
            return Detection {
                command: cand.to_string(),
                resolved: Some(found.to_string_lossy().to_string()),
                args: args.iter().map(|s| s.to_string()).collect(),
                env: json!({}),
                protocol: "acp".to_string(),
                installed: true,
                usable: true,
                version: None,
                note: String::new(),
                install_hint: install_hint.to_string(),
                name: name.to_string(),
                description: description.to_string(),
                preset_key: preset_key.to_string(),
                check_version: true,
            };
        }
    }
    Detection {
        command: candidates.first().copied().unwrap_or("").to_string(),
        resolved: None,
        args: args.iter().map(|s| s.to_string()).collect(),
        env: json!({}),
        protocol: "acp".to_string(),
        installed: false,
        usable: false,
        version: None,
        note: String::new(),
        install_hint: install_hint.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        preset_key: preset_key.to_string(),
        check_version: false,
    }
}

async fn detect_preset(spec: &PresetSpec) -> Detection {
    match spec.key {
        "opencode" => {
            detect_acp(
                spec.key,
                spec.name,
                spec.description,
                spec.install_hint,
                &["opencode", "opencode2"],
                &["acp"],
            )
        }
        "codex" => {
            // 如果已安装 codex-acp 适配器，优先走 ACP；否则使用内置 Codex CLI 适配。
            if let Some(found) = find_command("codex-acp") {
                return Detection {
                    command: "codex-acp".to_string(),
                    resolved: Some(found.to_string_lossy().to_string()),
                    args: vec![],
                    env: json!({}),
                    protocol: "acp".to_string(),
                    installed: true,
                    usable: true,
                    version: None,
                    note: "检测到 codex-acp 适配器，将通过 ACP 协议接入 Codex".to_string(),
                    install_hint: spec.install_hint.to_string(),
                    name: spec.name.to_string(),
                    description: "OpenAI Codex CLI（通过 codex-acp 适配器以 ACP 协议接入）。".to_string(),
                    preset_key: spec.key.to_string(),
                    check_version: false,
                };
            }
            if let Some(found) = find_command("codex") {
                return Detection {
                    command: "codex".to_string(),
                    resolved: Some(found.to_string_lossy().to_string()),
                    args: vec![],
                    env: json!({}),
                    protocol: "codex_exec".to_string(),
                    installed: true,
                    usable: true,
                    version: None,
                    note: "通过 Codex CLI 的 exec JSON 模式接入；请确保已在终端完成 codex login，且默认模型可用（或在配置中填写模型）".to_string(),
                    install_hint: spec.install_hint.to_string(),
                    name: spec.name.to_string(),
                    description: spec.description.to_string(),
                    preset_key: spec.key.to_string(),
                    check_version: true,
                };
            }
            detect_acp(spec.key, spec.name, spec.description, spec.install_hint, &["codex"], &[])
        }
        "antigravity" => {
            // Antigravity CLI 1.5.0+ 提供原生 ACP 服务器：agy acp。
            // 若本机安装的是较旧版本（不支持 acp 子命令），保留已检测提示。
            let d = detect_acp(
                spec.key,
                spec.name,
                spec.description,
                spec.install_hint,
                &["agy", "antigravity-cli"],
                &["acp"],
            );
            if d.installed {
                let help = capture(&d.command, &["acp", "--help"], 5)
                    .await
                    .map(|(_, t)| t)
                    .unwrap_or_default();
                let looks_like_acp = help.contains("Agent Client Protocol")
                    || help.contains("--add-dir")
                    || help.contains("--stdio");
                if !looks_like_acp {
                    return Detection {
                        installed: false,
                        usable: false,
                        note: format!(
                            "检测到 Antigravity CLI（{}），但其版本可能不支持 ACP；请运行 agy update 升级到 1.5.0 及以上",
                            d.resolved.clone().unwrap_or_else(|| d.command.clone())
                        ),
                        ..d
                    };
                }
            }
            d
        }
        "codebuddy" => detect_acp(
            spec.key,
            spec.name,
            spec.description,
            spec.install_hint,
            &["codebuddy", "codebuddy-code"],
            &["--acp"],
        ),
        "pi" => {
            let d = detect_acp(
                spec.key,
                spec.name,
                spec.description,
                spec.install_hint,
                &["pi-acp", "pai-acp"],
                &[],
            );
            if d.installed {
                return Detection { check_version: false, ..d };
            }
            if let Some(rel) = ["pi", "pai"].iter().find_map(|b| find_command(b).map(|p| (*b, p))) {
                return Detection {
                    command: "pi-acp".to_string(),
                    resolved: None,
                    args: vec![],
                    env: json!({}),
                    protocol: "acp".to_string(),
                    installed: false,
                    usable: false,
                    version: None,
                    note: format!(
                        "检测到本机已安装 {}（{}），但缺少 ACP 适配器 pi-acp",
                        rel.0,
                        rel.1.to_string_lossy()
                    ),
                    install_hint: "npm install -g pi-acp（安装后重新扫描）".to_string(),
                    name: spec.name.to_string(),
                    description: spec.description.to_string(),
                    preset_key: spec.key.to_string(),
                    check_version: false,
                };
            }
            detect_acp(spec.key, spec.name, spec.description, spec.install_hint, &["pi-acp"], &[])
        }
        "claude" => {
            let d = detect_acp(
                spec.key,
                spec.name,
                spec.description,
                spec.install_hint,
                &["claude-agent-acp", "claude-code-acp"],
                &[],
            );
            if d.installed {
                return Detection { check_version: false, ..d };
            }
            if let Some(found) = find_command("claude") {
                return Detection {
                    command: "claude-agent-acp".to_string(),
                    resolved: None,
                    args: vec![],
                    env: json!({}),
                    protocol: "acp".to_string(),
                    installed: false,
                    usable: false,
                    version: None,
                    note: format!("检测到本机已安装 claude CLI（{}），但缺少 ACP 适配器", found.to_string_lossy()),
                    install_hint: "npm install -g @agentclientprotocol/claude-agent-acp（安装后重新扫描）".to_string(),
                    name: spec.name.to_string(),
                    description: spec.description.to_string(),
                    preset_key: spec.key.to_string(),
                    check_version: false,
                };
            }
            detect_acp(spec.key, spec.name, spec.description, spec.install_hint, &["claude-agent-acp"], &[])
        }
        "gemini" => {
            let d = detect_acp(spec.key, spec.name, spec.description, spec.install_hint, &["gemini"], &["--acp"]);
            if d.installed {
                let help = capture("gemini", &["--help"], 4).await.map(|(_, t)| t).unwrap_or_default();
                let args = if help.contains("--experimental-acp")
                    && !help.contains("--acp")
                    && !help.contains("--acp ")
                {
                    vec!["--experimental-acp".to_string()]
                } else {
                    vec!["--acp".to_string()]
                };
                return Detection { args, ..d };
            }
            d
        }
        "qwen" => {
            let d = detect_acp(spec.key, spec.name, spec.description, spec.install_hint, &["qwen"], &["--experimental-acp"]);
            if d.installed {
                let help = capture("qwen", &["--help"], 4).await.map(|(_, t)| t).unwrap_or_default();
                let args = if help.contains("--experimental-acp") {
                    vec!["--experimental-acp".to_string()]
                } else if help.contains("--acp") {
                    vec!["--acp".to_string()]
                } else {
                    vec!["--experimental-acp".to_string()]
                };
                return Detection { args, ..d };
            }
            d
        }
        "cursor" => detect_acp(spec.key, spec.name, spec.description, spec.install_hint, &["cursor-agent"], &["acp"]),
        "copilot" => detect_acp(spec.key, spec.name, spec.description, spec.install_hint, &["copilot"], &["--acp"]),
        "cline" => detect_acp(spec.key, spec.name, spec.description, spec.install_hint, &["cline"], &["--acp"]),
        "kilo" => detect_acp(spec.key, spec.name, spec.description, spec.install_hint, &["kilo"], &["acp"]),
        "goose" => detect_acp(spec.key, spec.name, spec.description, spec.install_hint, &["goose"], &["acp"]),
        _ => detect_acp(spec.key, spec.name, spec.description, spec.install_hint, &[], &[]),
    }
}

async fn build_candidates(profiles: &[AgentProfile]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut seen_stems: HashSet<String> = HashSet::new();
    for spec in PRESETS {
        let mut d = detect_preset(spec).await;
        if d.installed && d.check_version {
            d.version = detect_version(&d.command).await;
            // 某些占位/引导式 shim 会输出 "not found" 之类的提示，不能当作已安装
            if let Some(v) = &d.version {
                let lower = v.to_lowercase();
                if lower.contains("not found") || lower.contains("not installed") || lower.contains("not recognized") {
                    d.note = v.clone();
                    d.version = None;
                    d.installed = false;
                    d.usable = false;
                }
            }
        }
        if d.command.contains("-acp") {
            seen_stems.insert(
                Path::new(&d.command)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_lowercase(),
            );
        }
        out.push(candidate_json(&d, profiles));
    }

    // 通用机制 1：DOMO_EXTRA_AGENTS 自定义预设
    for extra in extra_presets() {
        let key = extra
            .get("key")
            .or_else(|| extra.get("preset_key"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("extra_{}", out.len() + 1));
        let command = extra.get("command").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if command.is_empty() {
            continue;
        }
        let args: Vec<String> = extra
            .get("args")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|a| a.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        let found = find_command(&command);
        let protocol = extra
            .get("protocol")
            .and_then(|v| v.as_str())
            .filter(|p| !p.trim().is_empty())
            .unwrap_or("acp")
            .to_string();
        let d = Detection {
            command: command.clone(),
            resolved: found.as_ref().map(|p| p.to_string_lossy().to_string()),
            args,
            env: extra.get("env").cloned().unwrap_or_else(|| json!({})),
            protocol,
            installed: found.is_some(),
            usable: found.is_some(),
            version: None,
            note: extra.get("note").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            install_hint: extra.get("install_hint").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            name: extra.get("name").and_then(|v| v.as_str()).unwrap_or(&command).to_string(),
            description: extra
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("通过 DOMO_EXTRA_AGENTS 自定义的 Agent 预设")
                .to_string(),
            preset_key: key,
            check_version: false,
        };
        out.push(candidate_json(&d, profiles));
    }

    // 通用机制 2：扫描 PATH 与常见目录中的 *-acp 适配器可执行文件
    let mut discovered: Vec<(String, PathBuf)> = Vec::new();
    for dir in search_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if !is_executable_file(&path) {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().to_lowercase();
            if cfg!(windows) && file_name.ends_with(".ps1") {
                continue;
            }
            let stem = Path::new(&file_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            if !stem.ends_with("-acp") || stem.len() <= 4 {
                continue;
            }
            if stem.contains("domo") || seen_stems.contains(&stem) {
                continue;
            }
            if discovered.iter().any(|(s, _)| s == &stem) {
                continue;
            }
            discovered.push((stem, path));
        }
    }
    discovered.sort_by(|a, b| a.0.cmp(&b.0));
    for (stem, path) in discovered {
        let name = format!("{}（自动发现的 ACP 适配器）", prettify(&stem));
        let d = Detection {
            command: path.to_string_lossy().to_string(),
            resolved: Some(path.to_string_lossy().to_string()),
            args: vec![],
            env: json!({}),
            protocol: "acp".to_string(),
            installed: true,
            usable: true,
            version: None,
            note: format!("从 {} 自动发现", path.parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()),
            install_hint: String::new(),
            name,
            description: format!("自动发现的本机 ACP 适配器：{}", stem),
            preset_key: format!("acp:{stem}"),
            check_version: false,
        };
        out.push(candidate_json(&d, profiles));
    }
    out
}

fn candidate_json(d: &Detection, profiles: &[AgentProfile]) -> Value {
    let existing = profiles.iter().find(|p| {
        let key_match = p
            .capabilities
            .get("preset_key")
            .and_then(|v| v.as_str())
            .map(|k| k == d.preset_key)
            .unwrap_or(false);
        let cmd_match = p.command == d.command
            && p.protocol == d.protocol
            && p.args
                .as_array()
                .map(|a| {
                    let pa: Vec<&str> = a.iter().filter_map(|v| v.as_str()).collect();
                    let da: Vec<&str> = d.args.iter().map(|s| s.as_str()).collect();
                    pa == da
                })
                .unwrap_or(d.args.is_empty());
        key_match || cmd_match
    });
    let display_command = if d.args.is_empty() {
        d.command.clone()
    } else {
        format!("{} {}", d.command, d.args.join(" "))
    };
    json!({
        "preset_key": d.preset_key,
        "name": d.name,
        "description": d.description,
        "command": d.command,
        "command_display": display_command,
        "resolved_path": d.resolved,
        "args": d.args,
        "env": d.env,
        "protocol": d.protocol,
        "installed": d.installed,
        "usable": d.usable,
        "version": d.version,
        "note": d.note,
        "install_hint": d.install_hint,
        "already_added": existing.is_some(),
        "profile_id": existing.map(|p| p.id.clone()),
    })
}

async fn fetch_profiles(pool: &SqlitePool) -> Result<Vec<AgentProfile>> {
    Ok(sqlx::query_as::<_, AgentProfile>("SELECT * FROM agent_profiles ORDER BY rowid ASC")
        .fetch_all(pool)
        .await?)
}

fn profile_preset_key(p: &AgentProfile) -> Option<String> {
    p.capabilities
        .get("preset_key")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

async fn insert_candidate(pool: &SqlitePool, c: &Value) -> Result<Option<AgentProfile>> {
    let preset_key = c.get("preset_key").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let command = c.get("command").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if command.is_empty() {
        return Ok(None);
    }
    let args = c.get("args").cloned().unwrap_or_else(|| json!([]));
    let env = c.get("env").cloned().unwrap_or_else(|| json!({}));
    let protocol = c.get("protocol").and_then(|v| v.as_str()).unwrap_or("acp").to_string();
    let profiles = fetch_profiles(pool).await?;
    // 已存在：同 preset_key，或同命令/参数/协议
    let exists = profiles.iter().any(|p| {
        profile_preset_key(p).as_deref() == Some(preset_key.as_str())
            || (p.command == command && p.protocol == protocol && p.args == args)
    });
    if exists {
        return Ok(None);
    }
    let id = new_id("agent");
    let ts = now();
    let name = c.get("name").and_then(|v| v.as_str()).unwrap_or("Agent").to_string();
    let description = c.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let version = c.get("version").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let install_hint = c.get("install_hint").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let resolved = c.get("resolved_path").and_then(|v| v.as_str()).unwrap_or("");
    let caps = json!({
        "preset_key": preset_key,
        "auto_discovered": true,
        "protocol": protocol,
        "detected_version": if version.is_empty() { Value::Null } else { json!(version) },
        "detected_path": if resolved.is_empty() { Value::Null } else { json!(resolved) },
        "install_hint": install_hint,
    });
    let status_message = if version.is_empty() {
        "已检测到本机安装，尚未执行握手检测".to_string()
    } else {
        format!("已检测到本机安装（{version}），尚未执行握手检测")
    };
    sqlx::query(
        "INSERT INTO agent_profiles (id, name, description, command, args, env, default_model, models, status, status_message, capabilities, last_checked_at, is_builtin, protocol, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, '', '[]', 'unknown', ?, ?, NULL, 0, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&name)
    .bind(&description)
    .bind(&command)
    .bind(args.to_string())
    .bind(env.to_string())
    .bind(&status_message)
    .bind(caps.to_string())
    .bind(&protocol)
    .bind(&ts)
    .bind(&ts)
    .execute(pool)
    .await?;
    Ok(sqlx::query_as::<_, AgentProfile>("SELECT * FROM agent_profiles WHERE id = ?")
        .bind(&id)
        .fetch_optional(pool)
        .await?)
}

/// 扫描本机可用的 Agent 预设与已登记配置，返回候选列表。
pub async fn discover(pool: &SqlitePool) -> Result<Vec<Value>> {
    let profiles = fetch_profiles(pool).await?;
    Ok(build_candidates(&profiles).await)
}

/// 将本机已安装且可用的 Agent 导入为配置，并立即握手探测。`keys` 为 None 表示导入全部尚未添加的可用 Agent。
pub async fn import_detected(
    pool: &SqlitePool,
    keys: Option<Vec<String>>,
    probe_cwd: Option<&Path>,
) -> Result<Vec<AgentProfile>> {
    let candidates = discover(pool).await?;
    let mut created = Vec::new();
    for c in &candidates {
        let installed = c.get("installed").and_then(|v| v.as_bool()).unwrap_or(false);
        let usable = c.get("usable").and_then(|v| v.as_bool()).unwrap_or(false);
        let already = c.get("already_added").and_then(|v| v.as_bool()).unwrap_or(false);
        if !installed || !usable || already {
            continue;
        }
        if let Some(ref wanted) = keys {
            if !wanted.is_empty() {
                let key = c.get("preset_key").and_then(|v| v.as_str()).unwrap_or("");
                if !wanted.iter().any(|k| k == key) {
                    continue;
                }
            }
        }
        if let Some(profile) = insert_candidate(pool, c).await? {
            created.push(profile);
        }
    }
    let result: Vec<AgentProfile> = match probe_cwd {
        Some(cwd) => {
            // 并发握手，缩短首次启动/批量导入的等待时间。
            let futs: Vec<_> = created
                .into_iter()
                .map(|profile| async move {
                    match probe_and_update(pool, &profile.id, cwd).await {
                        Ok(updated) => updated,
                        Err(_) => profile,
                    }
                })
                .collect();
            futures::future::join_all(futs).await
        }
        None => created,
    };
    if !result.is_empty() {
        rebind_profiles(pool, &[]).await?;
    }
    Ok(result)
}

/// 探测一个 Agent 配置并回写状态、能力与模型列表（保留自动发现元数据）。
pub async fn probe_and_update(pool: &SqlitePool, profile_id: &str, cwd: &Path) -> Result<AgentProfile> {
    let profile = sqlx::query_as::<_, AgentProfile>("SELECT * FROM agent_profiles WHERE id = ?")
        .bind(profile_id)
        .fetch_one(pool)
        .await?;
    let result = crate::agents::probe_profile(&profile, cwd.to_path_buf()).await;
    let status = result
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("error")
        .to_string();
    let status_message = result
        .get("status_message")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // 仅保留自动发现/去重所需的内部元数据；探测到的能力明细不保存。
    let capabilities = crate::models::agent_capabilities_metadata(&profile.capabilities);
    let models: Vec<String> = result
        .get("models")
        .map(crate::models::model_list)
        .unwrap_or_default();
    let mut disabled_models = profile.disabled_models();
    if status == "ok" && !models.is_empty() {
        disabled_models.retain(|m| models.iter().any(|d| d == m));
    }
    let mut default_model = profile.default_model.clone();
    if status == "ok" && !models.is_empty() {
        let current = default_model.trim().to_string();
        if !current.is_empty() && disabled_models.iter().any(|m| m == &current) {
            default_model = models
                .iter()
                .find(|m| !disabled_models.iter().any(|d| *d == **m))
                .cloned()
                .unwrap_or_default();
        }
        // OpenCode 的默认模型可能来自用户全局配置且认证不可用；首次探测时若未指定模型，选用首个启用的模型。
        if default_model.trim().is_empty() {
            let is_opencode = profile.name.to_lowercase().contains("opencode")
                || profile
                    .capabilities
                    .get("preset_key")
                    .and_then(|v| v.as_str())
                    == Some("opencode");
            if is_opencode {
                if let Some(first) = models
                    .iter()
                    .find(|m| !disabled_models.iter().any(|d| *d == **m))
                {
                    default_model = first.clone();
                }
            }
        }
    }
    let ts = now();
    sqlx::query(
        "UPDATE agent_profiles SET default_model = ?, disabled_models = ?, status = ?, status_message = ?, capabilities = ?, models = ?, last_checked_at = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&default_model)
    .bind(json!(disabled_models).to_string())
    .bind(&status)
    .bind(&status_message)
    .bind(capabilities.to_string())
    .bind(json!(models).to_string())
    .bind(&ts)
    .bind(&ts)
    .bind(profile_id)
    .execute(pool)
    .await?;
    Ok(sqlx::query_as::<_, AgentProfile>("SELECT * FROM agent_profiles WHERE id = ?")
        .bind(profile_id)
        .fetch_one(pool)
        .await?)
}

/// 修复团队角色、项目成员与历史快照中无效或指向旧内置 mock 的 Agent 引用。
pub async fn rebind_profiles(pool: &SqlitePool, removed_ids: &[String]) -> Result<()> {
    let valid: Vec<String> = sqlx::query_scalar("SELECT id FROM agent_profiles ORDER BY rowid ASC")
        .fetch_all(pool)
        .await?;
    let valid_set: HashSet<String> = valid.iter().cloned().collect();
    let default_id: Option<String> = valid.first().cloned();
    let is_invalid = |raw: &str| -> bool {
        let raw = raw.trim();
        raw.is_empty() || !valid_set.contains(raw) || removed_ids.iter().any(|r| r == raw)
    };

    let mut mock_removed: HashSet<String> = removed_ids.iter().cloned().collect();
    // 清理团队角色与项目成员引用
    let role_rows: Vec<(String, Option<String>, String)> =
        sqlx::query_as("SELECT id, agent_profile_id, model FROM team_roles")
            .fetch_all(pool)
            .await?;
    for (id, pid, model) in role_rows {
        let mut new_pid = pid.clone();
        let mut new_model = model.clone();
        let invalid = pid.as_deref().map(is_invalid).unwrap_or(true);
        if invalid {
            new_pid = default_id.clone();
        }
        if new_model == "domo-mock" {
            new_model = String::new();
        }
        if new_pid != pid || new_model != model {
            sqlx::query("UPDATE team_roles SET agent_profile_id = ?, model = ? WHERE id = ?")
                .bind(&new_pid)
                .bind(&new_model)
                .bind(&id)
                .execute(pool)
                .await?;
        }
    }
    let member_rows: Vec<(String, Option<String>, String)> =
        sqlx::query_as("SELECT id, agent_profile_id, model FROM project_members")
            .fetch_all(pool)
            .await?;
    for (id, pid, model) in member_rows {
        let mut new_pid = pid.clone();
        let mut new_model = model.clone();
        let invalid = pid.as_deref().map(is_invalid).unwrap_or(true);
        if invalid {
            new_pid = default_id.clone();
        }
        if new_model == "domo-mock" {
            new_model = String::new();
        }
        if new_pid != pid || new_model != model {
            sqlx::query("UPDATE project_members SET agent_profile_id = ?, model = ? WHERE id = ?")
                .bind(&new_pid)
                .bind(&new_model)
                .bind(&id)
                .execute(pool)
                .await?;
        }
    }

    // 修复团队快照（team_revisions.snapshot）与项目快照（projects.team_snapshot）
    let fix_snapshot = |snapshot: &mut Value, changed: &mut bool| {
        let Some(roles) = snapshot.get_mut("roles").and_then(|r| r.as_array_mut()) else {
            return;
        };
        for role in roles.iter_mut() {
            if let Some(obj) = role.as_object_mut() {
                let current_pid = obj.get("agent_profile_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if is_invalid(&current_pid) {
                    obj.insert(
                        "agent_profile_id".into(),
                        match &default_id {
                            Some(d) => json!(d),
                            None => Value::Null,
                        },
                    );
                    *changed = true;
                }
                if obj.get("model").and_then(|v| v.as_str()) == Some("domo-mock") {
                    obj.insert("model".into(), json!(""));
                    *changed = true;
                }
            }
        }
    };

    let rev_rows: Vec<(String, String)> = sqlx::query_as("SELECT id, snapshot FROM team_revisions")
        .fetch_all(pool)
        .await?;
    for (id, snapshot_text) in rev_rows {
        let Ok(mut snapshot) = serde_json::from_str::<Value>(&snapshot_text) else { continue };
        let mut changed = false;
        fix_snapshot(&mut snapshot, &mut changed);
        if changed {
            sqlx::query("UPDATE team_revisions SET snapshot = ? WHERE id = ?")
                .bind(snapshot.to_string())
                .bind(&id)
                .execute(pool)
                .await?;
        }
    }
    let proj_rows: Vec<(String, String)> = sqlx::query_as("SELECT id, team_snapshot FROM projects")
        .fetch_all(pool)
        .await?;
    for (id, snapshot_text) in proj_rows {
        let Ok(mut snapshot) = serde_json::from_str::<Value>(&snapshot_text) else { continue };
        let mut changed = false;
        fix_snapshot(&mut snapshot, &mut changed);
        if changed {
            sqlx::query("UPDATE projects SET team_snapshot = ? WHERE id = ?")
                .bind(snapshot.to_string())
                .bind(&id)
                .execute(pool)
                .await?;
        }
    }
    let _ = mock_removed.drain();
    Ok(())
}

/// 启动阶段只做纯数据库清理：移除旧的内置 mock Agent 配置并修复失效引用，不执行任何外部检测命令。
pub async fn cleanup_legacy_profiles(pool: &SqlitePool) -> Result<()> {
    let profiles = fetch_profiles(pool).await?;
    let mut mock_ids: Vec<String> = Vec::new();
    for p in &profiles {
        let args_has_mock = p
            .args
            .as_array()
            .map(|arr| arr.iter().any(|a| a.as_str() == Some("acp-mock")))
            .unwrap_or(false);
        let caps_builtin = p
            .capabilities
            .get("builtin")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let name_is_mock = p.name.contains("演示 Agent") || p.name.to_lowercase().contains("mock");
        if p.is_builtin || args_has_mock || caps_builtin || name_is_mock {
            mock_ids.push(p.id.clone());
        }
    }
    if mock_ids.is_empty() {
        return Ok(());
    }
    for id in &mock_ids {
        let _ = sqlx::query("DELETE FROM agent_profiles WHERE id = ?")
            .bind(id)
            .execute(pool)
            .await;
    }
    rebind_profiles(pool, &mock_ids).await?;
    Ok(())
}

fn is_opencode_profile(profile: &AgentProfile) -> bool {
    profile.name == "OpenCode"
        || profile.name == "OpenCode 2"
        || profile
            .capabilities
            .get("preset_key")
            .and_then(|v| v.as_str())
            .map(|k| k.starts_with("opencode"))
            .unwrap_or(false)
}

fn is_discovered_profile(profile: &AgentProfile) -> bool {
    if profile.is_builtin {
        return true;
    }
    let caps = profile.capabilities.as_object();
    let auto = caps
        .and_then(|c| c.get("auto_discovered"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let preset = caps
        .and_then(|c| c.get("preset_key"))
        .and_then(|v| v.as_str())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    auto || preset
}

fn needs_probe(profile: &AgentProfile) -> bool {
    // 手动添加的自定义 Agent 不在启动时自动执行探测命令，避免未确认即运行任意命令。
    if !is_discovered_profile(profile) {
        return false;
    }
    let models_empty = profile
        .models
        .as_array()
        .map(|a| a.is_empty())
        .unwrap_or(true);
    profile.status != "ok"
        || profile.last_checked_at.is_none()
        || (models_empty && profile.default_model.trim().is_empty())
        || (is_opencode_profile(profile) && profile.default_model.trim().is_empty())
}

/// 并发探测指定 Agent 配置并更新状态，完成后通过 SSE 通知页面刷新。
pub async fn probe_profiles(state: crate::state::AppState, ids: Vec<String>) {
    let pool = state.db().clone();
    let cwd = state.inner.data_dir.clone();
    let futs = ids.into_iter().map(|id| {
        let pool = pool.clone();
        let cwd = cwd.clone();
        let state = state.clone();
        async move {
            match probe_and_update(&pool, &id, &cwd).await {
                Ok(updated) => {
                    state.broadcast(
                        None,
                        "agent",
                        json!({ "agent_id": id, "status": updated.status, "probed": true }),
                    );
                }
                Err(error) => {
                    tracing::warn!("探测 Agent 失败（{id}）: {error:#}");
                    state.broadcast(None, "agent", json!({ "agent_id": id, "probed": true }));
                }
            }
        }
    });
    futures::future::join_all(futs).await;
}

/// 页面起来后由后台任务执行：仅并发探测已手动接入的 Agent 并补齐模型。
/// 自动发现结果只在「Agent 接入」页作为候选项展示，不会自动导入或启用。
pub async fn background_initialize(state: crate::state::AppState) {
    let pool = state.db().clone();
    let profiles = fetch_profiles(&pool).await.unwrap_or_default();
    let pending: Vec<String> = profiles
        .into_iter()
        .filter(needs_probe)
        .map(|p| p.id)
        .collect();
    if pending.is_empty() {
        return;
    }
    state.broadcast(None, "agent", json!({ "probing": true, "count": pending.len() }));
    probe_profiles(state.clone(), pending).await;
    state.broadcast(None, "agent", json!({ "discovering": false, "probing": false }));
}
