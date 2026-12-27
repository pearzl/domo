//! Built-in collaboration MCP server over stdio.
//! The server is spawned per ACP session with DOMO_API_URL and DOMO_MEMBER_TOKEN,
//! and proxies tool calls to the DOMO member HTTP API.

use anyhow::Result;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::http_client;

fn tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "domo_list_state",
            "description": "查看项目当前状态的精简索引：项目简报、成员、计划事项摘要、产物索引、决策、记忆以及会话索引/最后消息摘要。默认只返回 active 精炼记忆（受注入预算限制）及 memory_summary；传 include_archived=true 可查看全量/已替代/已归档记忆。需要完整内容时按需传 conversation_id（某会话最近消息）、work_item_id、artifact_id 或 decision_id。开始工作前或需要全局信息时调用。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "conversation_id": {"type": "string", "description": "可选：聚焦查看某个会话的完整最近消息"},
                    "limit": {"type": "integer", "description": "配合 conversation_id 使用：返回的最近消息条数（默认 40，最大 200）"},
                    "include_archived": {"type": "boolean", "description": "可选：true 时返回全量记忆（含 superseded/archived），用于治理与按需查询；默认 false 仅返回 active 精炼记忆"},
                    "work_item_id": {"type": "string", "description": "可选：返回指定工作项的完整详情（work_item_detail）"},
                    "artifact_id": {"type": "string", "description": "可选：返回指定产物的完整内容（artifact_detail）；文件类产物也可直接读取工作区 path"},
                    "decision_id": {"type": "string", "description": "可选：返回指定决策的完整详情（decision_detail）"}
                }
            }
        }),
        json!({
            "name": "domo_send_message",
            "description": "以你的成员身份向团队频道、团队助理对话、某个成员（私聊）或指定会话发送一条自然语言消息。默认发到团队频道。`to` 可以是 channel、assistant、成员姓名/岗位名或会话 ID。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "to": {"type": "string", "description": "目标：channel（默认）、assistant、成员姓名/岗位名/ID 或会话 ID"},
                    "content": {"type": "string", "description": "消息正文"},
                    "title": {"type": "string", "description": "可选标题"},
                    "mentions": {"type": "array", "items": {"type": "string"}, "description": "要提及的成员姓名或 ID 列表"}
                },
                "required": ["content"]
            }
        }),
        json!({
            "name": "domo_start_thread",
            "description": "在团队频道中开启一个新话题（thread），可同时发送第一条消息。适合围绕具体问题展开讨论。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "topic": {"type": "string", "description": "话题标题"},
                    "content": {"type": "string", "description": "第一条消息内容（可选）"},
                    "mentions": {"type": "array", "items": {"type": "string"}, "description": "要提及的成员姓名或 ID 列表"}
                },
                "required": ["topic"]
            }
        }),
        json!({
            "name": "domo_reply",
            "description": "在指定会话（频道、话题、私聊或助理对话）中回复一条消息，可提及成员以唤起对方。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "conversation_id": {"type": "string", "description": "会话 ID"},
                    "content": {"type": "string", "description": "回复正文"},
                    "title": {"type": "string", "description": "可选标题"},
                    "mentions": {"type": "array", "items": {"type": "string"}, "description": "要提及的成员姓名或 ID 列表"}
                },
                "required": ["conversation_id", "content"]
            }
        }),
        json!({
            "name": "domo_dm",
            "description": "与指定成员开启或继续一对一的私聊。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "to": {"type": "string", "description": "成员姓名、岗位名、role_key 或 ID"},
                    "content": {"type": "string", "description": "私聊内容"}
                },
                "required": ["to", "content"]
            }
        }),
        json!({
            "name": "domo_share_artifact",
            "description": "共享一个可验证的产物。如果你同时提供 path 和 content，DOMO 会把 content 写入项目工作区中的该相对路径，并登记/更新产物。默认会在团队频道发布产物卡片，可指定 target。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": "产物标题"},
                    "kind": {"type": "string", "description": "产物类型：doc、html、code、report、link、file 等（可省略，按扩展名推断）"},
                    "path": {"type": "string", "description": "工作区内的相对路径，例如 output/product-spec.md（以当前项目输出目录为准）"},
                    "description": {"type": "string", "description": "简要说明"},
                    "content": {"type": "string", "description": "写入工作区文件的完整内容"},
                    "url": {"type": "string", "description": "外部链接（可选）"},
                    "target": {"type": "string", "description": "发布到哪个会话：channel（默认）、assistant 或会话 ID"}
                },
                "required": ["title"]
            }
        }),
        json!({
            "name": "domo_update_work_item",
            "description": "创建或更新计划中的工作项（不传 id 则新建）。owner 可填成员姓名/岗位名，或用空字符串清空负责人。状态：todo=尚未开始；in_progress=正在推进；blocked=当前卡住（在 note 里写清原因）；done=完成；cancelled=取消。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "已有工作项 ID（更新时传）"},
                    "title": {"type": "string", "description": "标题"},
                    "description": {"type": "string", "description": "说明"},
                    "status": {"type": "string", "enum": ["todo", "in_progress", "blocked", "done", "cancelled"]},
                    "owner": {"type": "string", "description": "负责人姓名/岗位名/ID，或空字符串"},
                    "priority": {"type": "string", "enum": ["low", "normal", "high", "urgent"]},
                    "note": {"type": "string", "description": "备注/进展说明；blocked 时写清具体原因"}
                }
            }
        }),
        json!({
            "name": "domo_schedule_wake",
            "description": "给自己或同事定一个一次性延迟唤醒（像定闹钟）：多少分钟后，通知目标成员处理 note 里的事。适合启动长任务、等待外部结果或需要稍后跟进时使用；到点后会以新的触发进入目标成员的 inbox。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "minutes": {"type": "integer", "description": "多少分钟后唤醒（1 到 43200 分钟）"},
                    "note": {"type": "string", "description": "到点后要做的事，自然语言即可，例如：检查渲染进度，完成后通知后期"},
                    "to": {"type": "string", "description": "可选：唤醒谁，成员姓名/岗位名/ID，或 assistant；默认自己"}
                },
                "required": ["minutes", "note"]
            }
        }),
        json!({
            "name": "domo_request_decision",
            "description": "向用户发起一个需要拍板的决策请求。系统会把它作为决策卡片展示在与助理的对话中，并通知助理。背景里请写清问题、方案与影响，options 为选项数组。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "enum": ["decision", "approval"], "description": "decision=普通决策，approval=需要审批的动作"},
                    "title": {"type": "string", "description": "决策标题"},
                    "background": {"type": "string", "description": "背景与上下文"},
                    "options": {
                        "type": "array",
                        "items": {"type": "object", "properties": {"label": {"type": "string"}, "impact": {"type": "string"}}, "required": ["label"]},
                        "description": "可选项及影响"
                    },
                    "recommendation": {"type": "string", "description": "团队建议"}
                },
                "required": ["title", "background", "options"]
            }
        }),
        json!({
            "name": "domo_request_approval",
            "description": "请求用户审批一个有对外副作用或高风险的行动（例如发布、部署、对外发送、付费等）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": "审批标题"},
                    "background": {"type": "string", "description": "背景与风险说明"},
                    "options": {
                        "type": "array",
                        "items": {"type": "object", "properties": {"label": {"type": "string"}, "impact": {"type": "string"}}, "required": ["label"]}
                    },
                    "recommendation": {"type": "string", "description": "团队建议"}
                },
                "required": ["title", "background", "options"]
            }
        }),
        json!({
            "name": "domo_post_report",
            "description": "向助理提交汇报。kind=progress 是阶段进展，report 是需要助理汇总的汇报，delivery 是交付说明（会标记项目已提交交付）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "enum": ["progress", "report", "delivery"], "description": "汇报类型"},
                    "title": {"type": "string", "description": "标题"},
                    "content": {"type": "string", "description": "汇报正文"},
                    "artifact_ids": {"type": "array", "items": {"type": "string"}, "description": "关联产物 ID 列表"}
                },
                "required": ["content"]
            }
        }),
        json!({
            "name": "domo_update_memory",
            "description": "新增、更新、替代或归档项目/团队/用户记忆（按 id 可更新/归档；status=active|superseded|archived，superseded_by 指向替代它的新记忆）。记忆只保留长期有效的事实/约束/决策/偏好/协作约定/产物索引，单条建议≤200字（硬上限300字）；测试结论/验收通过/commit 哈希/台账状态等审计信息请写到 QA 报告、产物、台账或活动。新增会返回 hints 查重与审计提示（同 scope/category 已有记忆时建议更新/合并）。角色成员只能写 project 记忆，team/user 记忆需由助理或用户确认后写入。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "要更新/归档/替代的记忆 ID；提供时按 id 更新（可只传需修改字段）"},
                    "scope": {"type": "string", "enum": ["project", "team", "user"], "description": "记忆范围，默认 project（仅新增时生效）"},
                    "category": {"type": "string", "description": "分类，例如 事实、约束、决策、偏好"},
                    "content": {"type": "string", "description": "记忆内容（新增必填；单条硬上限 300 字）"},
                    "source": {"type": "string", "description": "来源说明（建议新增时填写）"},
                    "status": {"type": "string", "enum": ["active", "superseded", "archived"], "description": "生命周期状态：active 生效 / superseded 已被替代 / archived 归档"},
                    "superseded_by": {"type": "string", "description": "status=superseded 时指向替代它的新记忆 ID"},
                    "archived_at": {"type": "string", "description": "归档时间（可选，默认当前时间）"},
                    "pinned": {"type": "boolean", "description": "是否置顶/保护不被自动归档（可选）"}
                }
            }
        }),
    ]
}

struct Env {
    base_url: String,
    token: String,
}

impl Env {
    fn from_env() -> Self {
        let base_url = std::env::var("DOMO_API_URL")
            .unwrap_or_default()
            .trim_end_matches('/')
            .to_string();
        let token = std::env::var("DOMO_MEMBER_TOKEN").unwrap_or_default();
        Self { base_url, token }
    }
    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }
}

async fn call_tool(env: &Env, name: &str, args: &Value) -> Result<Value, String> {
    if env.base_url.is_empty() || env.token.is_empty() {
        return Err("DOMO 成员环境变量缺失（DOMO_API_URL / DOMO_MEMBER_TOKEN）".to_string());
    }
    let token = Some(env.token.as_str());
    let args = args.clone();
    let result: Result<(u16, Value), anyhow::Error> = match name {
        "domo_list_state" => {
            let mut path = "/api/member/state".to_string();
            let mut params = Vec::new();
            if let Some(cid) = args.get("conversation_id").and_then(|v| v.as_str()) {
                if !cid.is_empty() {
                    params.push(format!("conversation_id={cid}"));
                }
            }
            for key in ["work_item_id", "artifact_id", "decision_id"] {
                if let Some(value) = args.get(key).and_then(|v| v.as_str()) {
                    let value = value.trim();
                    if !value.is_empty() {
                        params.push(format!("{key}={value}"));
                    }
                }
            }
            if let Some(limit) = args.get("limit").and_then(|v| v.as_i64()) {
                params.push(format!("limit={limit}"));
            }
            if args
                .get("include_archived")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                params.push("include_archived=true".to_string());
            }
            if !params.is_empty() {
                path.push('?');
                path.push_str(&params.join("&"));
            }
            http_client::get_json(&env.url(&path), token).await
        }
        "domo_send_message" => {
            let body = json!({
                "to": args.get("to"),
                "content": args.get("content").and_then(|v| v.as_str()).unwrap_or(""),
                "title": args.get("title"),
                "mentions": args.get("mentions"),
            });
            http_client::post_json(&env.url("/api/member/message"), token, &body).await
        }
        "domo_start_thread" => {
            let body = json!({
                "topic": args.get("topic").and_then(|v| v.as_str()).unwrap_or(""),
                "content": args.get("content"),
                "mentions": args.get("mentions"),
            });
            http_client::post_json(&env.url("/api/member/thread"), token, &body).await
        }
        "domo_reply" => {
            let body = json!({
                "conversation_id": args.get("conversation_id").and_then(|v| v.as_str()).unwrap_or(""),
                "content": args.get("content").and_then(|v| v.as_str()).unwrap_or(""),
                "title": args.get("title"),
                "mentions": args.get("mentions"),
            });
            http_client::post_json(&env.url("/api/member/reply"), token, &body).await
        }
        "domo_dm" => {
            let body = json!({
                "to": args.get("to").and_then(|v| v.as_str()).unwrap_or(""),
                "content": args.get("content").and_then(|v| v.as_str()).unwrap_or(""),
            });
            http_client::post_json(&env.url("/api/member/dm"), token, &body).await
        }
        "domo_share_artifact" => {
            let body = json!({
                "title": args.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                "kind": args.get("kind"),
                "path": args.get("path"),
                "description": args.get("description"),
                "content": args.get("content"),
                "url": args.get("url"),
                "target": args.get("target"),
            });
            http_client::post_json(&env.url("/api/member/artifact"), token, &body).await
        }
        "domo_update_work_item" => {
            http_client::post_json(&env.url("/api/member/work-item"), token, &args).await
        }
        "domo_schedule_wake" => {
            let body = json!({
                "minutes": args.get("minutes"),
                "note": args.get("note"),
                "to": args.get("to"),
            });
            http_client::post_json(&env.url("/api/member/schedule-wake"), token, &body).await
        }
        "domo_request_decision" => {
            http_client::post_json(&env.url("/api/member/decision"), token, &args).await
        }
        "domo_request_approval" => {
            let mut body = args.clone();
            if let Some(obj) = body.as_object_mut() {
                obj.remove("kind");
            }
            http_client::post_json(&env.url("/api/member/approval"), token, &body).await
        }
        "domo_post_report" => {
            let body = json!({
                "kind": args.get("kind"),
                "title": args.get("title"),
                "content": args.get("content").and_then(|v| v.as_str()).unwrap_or(""),
                "artifact_ids": args.get("artifact_ids"),
            });
            http_client::post_json(&env.url("/api/member/report"), token, &body).await
        }
        "domo_update_memory" => {
            let body = json!({
                "id": args.get("id"),
                "scope": args.get("scope"),
                "category": args.get("category"),
                "content": args.get("content"),
                "source": args.get("source"),
                "status": args.get("status"),
                "superseded_by": args.get("superseded_by"),
                "archived_at": args.get("archived_at"),
                "pinned": args.get("pinned"),
            });
            http_client::post_json(&env.url("/api/member/memory"), token, &body).await
        }
        other => return Err(format!("未知工具: {other}")),
    };
    match result {
        Ok((status, value)) if (200..300).contains(&status) => {
            let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
            Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": false }))
        }
        Ok((status, value)) => {
            let message = value
                .get("error")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| value.to_string());
            Ok(json!({
                "content": [{ "type": "text", "text": format!("调用失败（HTTP {status}）：{message}") }],
                "isError": true
            }))
        }
        Err(error) => Ok(json!({
            "content": [{ "type": "text", "text": format!("调用失败：{error:#}") }],
            "isError": true
        })),
    }
}

async fn handle_request(env: &Env, method: &str, params: Value) -> Result<Value, (i64, String)> {
    match method {
        "initialize" => {
            let version = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("2024-11-05");
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "domo-collab", "version": env!("CARGO_PKG_VERSION") }
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_defs() })),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or((-32602, "缺少工具名称".to_string()))?;
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match call_tool(env, name, &args).await {
                Ok(value) => Ok(value),
                Err(message) => Ok(json!({
                    "content": [{ "type": "text", "text": message }],
                    "isError": true
                })),
            }
        }
        "resources/list" => Ok(json!({ "resources": [] })),
        "prompts/list" => Ok(json!({ "prompts": [] })),
        other => Err((-32601, format!("未知方法: {other}"))),
    }
}

pub async fn serve() -> Result<()> {
    let env = Env::from_env();
    let stdin = tokio::io::stdin();
    let mut reader = BufReader::new(stdin);
    let mut stdout = tokio::io::stdout();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let payload = if trimmed.to_ascii_lowercase().starts_with("content-length:") {
            let len: usize = trimmed
                .split(':')
                .nth(1)
                .unwrap_or("0")
                .trim()
                .parse()
                .unwrap_or(0);
            loop {
                let mut header = String::new();
                let hn = reader.read_line(&mut header).await?;
                if hn == 0 || header.trim().is_empty() {
                    break;
                }
            }
            let mut buf = vec![0u8; len];
            reader.read_exact(&mut buf).await?;
            String::from_utf8_lossy(&buf).to_string()
        } else {
            trimmed.to_string()
        };
        let msg: Value = match serde_json::from_str(&payload) {
            Ok(v) => v,
            Err(error) => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("解析错误: {error}") }
                });
                stdout.write_all(resp.to_string().as_bytes()).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
                continue;
            }
        };
        let id = match msg.get("id") {
            Some(v) if !v.is_null() => v.clone(),
            _ => continue,
        };
        let method = msg
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
        let response = match handle_request(&env, &method, params).await {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
            }
        };
        stdout.write_all(response.to_string().as_bytes()).await?;
        stdout.write_all(b"\n").await?;
        stdout.flush().await?;
    }
    Ok(())
}

// ============================ 全局个人助理 Domo 的 MCP 工具集 ============================

fn global_tool_defs() -> Vec<Value> {
    let role_props = json!({
        "kind": {"type": "string", "enum": ["assistant", "role"], "description": "assistant=团队助理（每队必须且只有一位），role=普通角色"},
        "role_key": {"type": "string", "description": "角色标识（英文小写下划线，例如 developer；团队助理固定为 assistant）"},
        "name": {"type": "string", "description": "角色名称，例如 研发工程师"},
        "title": {"type": "string", "description": "岗位头衔，例如 高级前端工程师"},
        "description": {"type": "string", "description": "岗位定位说明"},
        "responsibilities": {"type": "string", "description": "岗位职责"},
        "working_style": {"type": "string", "description": "工作方式"},
        "agent_profile_id": {"type": "string", "description": "绑定的 Agent 配置 ID，可先调用 domo_list_agents 查看"},
        "model": {"type": "string", "description": "使用的模型；留空则跟随 Agent 默认模型"},
        "skills": {"type": "array", "items": {"type": "string"}, "description": "Skills 列表"},
        "mcp": {"type": "array", "items": {"type": "string"}, "description": "MCP 列表"},
        "knowledge": {"type": "string", "description": "岗位知识（交付物约定、专业要求等）"}
    });
    vec![
        json!({
            "name": "domo_list_teams",
            "description": "列出工作空间里的所有团队及角色配置（轮次、角色、Agent、模型、Skills、MCP 等）。",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "domo_get_team",
            "description": "获取某个团队的完整详情与全部角色配置。",
            "inputSchema": {
                "type": "object",
                "properties": { "team_id": { "type": "string", "description": "团队 ID" } },
                "required": ["team_id"]
            }
        }),
        json!({
            "name": "domo_list_agents",
            "description": "列出所有 Agent 接入配置、状态与可用模型。",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "domo_list_projects",
            "description": "列出所有项目及状态。",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "domo_submit_requirement",
            "description": "把用户的新需求/反馈/缺陷/进展追问转交到某个已存在的目标项目：写入该项目工作项（需求记录）并通知项目助理。不会修改团队配置、不会递增团队版本、不会改动项目绑定的团队版本。仅在能唯一确定目标项目时调用。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": { "type": "string", "description": "目标项目 ID（先用 domo_list_projects 确认唯一目标）" },
                    "content": { "type": "string", "description": "用户原始需求/反馈内容，保持原意完整" },
                    "title": { "type": "string", "description": "可选：简短需求标题" },
                    "priority": { "type": "string", "enum": ["low", "normal", "high", "urgent"], "description": "可选优先级，默认 normal" }
                },
                "required": ["project_id", "content"]
            }
        }),
        json!({
            "name": "domo_create_team",
            "description": "创建一个新团队。可以同时提供 roles 数组配置角色（包含 assistant 团队助理）；如果不提供 roles，系统会自动补上默认团队助理。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "团队名称" },
                    "description": { "type": "string", "description": "团队简介" },
                    "conventions": { "type": "string", "description": "团队约定" },
                    "knowledge": { "type": "string", "description": "团队共享知识" },
                    "roles": { "type": "array", "items": { "type": "object", "properties": role_props.clone() }, "description": "可选：角色列表" },
                    "note": { "type": "string", "description": "版本备注" }
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "domo_update_team",
            "description": "更新团队的基本信息（名称、简介、约定、共享知识）；也可以传 roles 整体替换角色列表。只修改角色建议改用 domo_update_team_role。禁止用本工具记录用户的新需求/反馈/缺陷/进展追问（不要写入 knowledge/note，也不要借此递增团队版本）；这些内容请改用 domo_submit_requirement 转交到目标项目。团队配置仅用于角色、职责、长期协作约定等稳定变更。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": { "type": "string", "description": "团队 ID" },
                    "name": { "type": "string", "description": "新名称" },
                    "description": { "type": "string", "description": "新简介" },
                    "conventions": { "type": "string", "description": "团队约定" },
                    "knowledge": { "type": "string", "description": "团队共享知识（仅长期稳定的团队知识；不得写入用户需求/反馈/进展追问/待办，需求请用 domo_submit_requirement）" },
                    "roles": { "type": "array", "items": { "type": "object", "properties": role_props.clone() }, "description": "可选：完整角色列表（会替换现有角色）" },
                    "note": { "type": "string", "description": "版本备注" }
                },
                "required": ["team_id"]
            }
        }),
        json!({
            "name": "domo_add_team_role",
            "description": "向指定团队添加一个角色。新增普通角色 kind 用 role；团队助理已存在时不要重复添加 assistant。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": { "type": "string", "description": "团队 ID" },
                    "kind": { "type": "string", "enum": ["role", "assistant"], "description": "角色类型，默认 role" },
                    "role_key": { "type": "string", "description": "角色标识" },
                    "name": { "type": "string", "description": "角色名称" },
                    "title": { "type": "string", "description": "岗位头衔" },
                    "description": { "type": "string", "description": "岗位定位说明" },
                    "responsibilities": { "type": "string", "description": "岗位职责" },
                    "working_style": { "type": "string", "description": "工作方式" },
                    "agent_profile_id": { "type": "string", "description": "绑定的 Agent 配置 ID" },
                    "model": { "type": "string", "description": "使用的模型" },
                    "skills": { "type": "array", "items": { "type": "string" } },
                    "mcp": { "type": "array", "items": { "type": "string" } },
                    "knowledge": { "type": "string", "description": "岗位知识" },
                    "note": { "type": "string", "description": "版本备注" }
                },
                "required": ["team_id", "name"]
            }
        }),
        json!({
            "name": "domo_update_team_role",
            "description": "修改指定团队中某个现有角色的配置（只更新你传入的字段，其他字段保持不变）。用 role_key（或 role_id）定位角色；建议先用 domo_get_team 查看当前配置。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": { "type": "string", "description": "团队 ID" },
                    "role_key": { "type": "string", "description": "要修改的角色 role_key" },
                    "role_id": { "type": "string", "description": "或角色 ID" },
                    "name": { "type": "string", "description": "新名称" },
                    "title": { "type": "string", "description": "新头衔" },
                    "description": { "type": "string" },
                    "responsibilities": { "type": "string" },
                    "working_style": { "type": "string" },
                    "agent_profile_id": {"type": ["string", "null"], "description": "绑定 Agent ID；传 null 或空字符串清空"},
                    "model": { "type": "string", "description": "使用的模型；可传空字符串跟随 Agent 默认" },
                    "skills": { "type": "array", "items": { "type": "string" } },
                    "mcp": { "type": "array", "items": { "type": "string" } },
                    "knowledge": { "type": "string" },
                    "note": { "type": "string", "description": "版本备注" }
                },
                "required": ["team_id"]
            }
        }),
    ]
}

struct GlobalEnv {
    base_url: String,
    local_token: String,
}

impl GlobalEnv {
    fn from_env() -> Self {
        let base_url = std::env::var("DOMO_API_URL")
            .unwrap_or_default()
            .trim_end_matches('/')
            .to_string();
        let local_token = std::env::var("DOMO_LOCAL_TOKEN").unwrap_or_default();
        Self {
            base_url,
            local_token,
        }
    }
    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }
    fn local(&self) -> Option<&str> {
        if self.local_token.is_empty() {
            None
        } else {
            Some(self.local_token.as_str())
        }
    }
}

fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn api_error_text(status: u16, value: &Value) -> String {
    let message = value
        .get("error")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| value.to_string());
    format!("调用失败（HTTP {status}）：{message}")
}

fn mcp_ok(value: &Value) -> Value {
    let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    json!({ "content": [{ "type": "text", "text": text }], "isError": false })
}

fn mcp_err(message: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": message.into() }],
        "isError": true
    })
}

async fn fetch_team_detail(api: &str, local_token: Option<&str>, team_id: &str) -> Result<Value, String> {
    let (status, value) =
        http_client::get_json_local(&format!("{api}/api/teams/{team_id}"), None, local_token)
            .await
            .map_err(|e| format!("获取团队失败：{e:#}"))?;
    if !(200..300).contains(&status) {
        return Err(api_error_text(status, &value));
    }
    Ok(value)
}

fn parse_patch_response(result: Result<(u16, Value), anyhow::Error>) -> Value {
    match result {
        Ok((status, value)) if (200..300).contains(&status) => mcp_ok(&value),
        Ok((status, value)) => mcp_err(api_error_text(status, &value)),
        Err(error) => mcp_err(format!("调用失败：{error:#}")),
    }
}

fn looks_like_requirement_content(text: &str) -> bool {
    const MARKERS: [&str; 10] = [
        "待处理迭代需求",
        "进展追问",
        "角色调整",
        "用户反馈",
        "用户原话",
        "新需求",
        "需求转交",
        "请团队助理纳入",
        "迭代需求",
        "记录用户反馈",
    ];
    MARKERS.iter().any(|marker| text.contains(marker))
}

async fn call_global_tool(env: &GlobalEnv, name: &str, args: &Value) -> Result<Value, String> {
    if env.base_url.is_empty() {
        return Err("DOMO_API_URL 缺失，无法访问 DOMO 服务".to_string());
    }
    let api = env.base_url.as_str();
    match name {
        "domo_list_teams" => Ok(parse_patch_response(
            http_client::get_json(&env.url("/api/teams"), None).await,
        )),
        "domo_list_agents" => Ok(parse_patch_response(
            http_client::get_json(&env.url("/api/agents"), None).await,
        )),
        "domo_list_projects" => Ok(parse_patch_response(
            http_client::get_json(&env.url("/api/projects"), None).await,
        )),
        "domo_submit_requirement" => {
            let project_id =
                arg_str(args, "project_id").ok_or_else(|| "缺少目标项目 project_id".to_string())?;
            let content =
                arg_str(args, "content").ok_or_else(|| "缺少需求内容 content".to_string())?;
            let mut body = serde_json::Map::new();
            body.insert("content".to_string(), json!(content));
            if let Some(title) = arg_str(args, "title") {
                body.insert("title".to_string(), json!(title));
            }
            if let Some(priority) = arg_str(args, "priority") {
                body.insert("priority".to_string(), json!(priority));
            }
            Ok(parse_patch_response(
                http_client::post_json_local(
                    &env.url(&format!("/api/projects/{project_id}/requirements")),
                    None,
                    env.local(),
                    &Value::Object(body),
                )
                .await,
            ))
        }
        "domo_get_team" => {
            let team_id = arg_str(args, "team_id").ok_or_else(|| "缺少 team_id".to_string())?;
            Ok(parse_patch_response(
                http_client::get_json(&env.url(&format!("/api/teams/{team_id}")), None).await,
            ))
        }
        "domo_create_team" => {
            let name = arg_str(args, "name").ok_or_else(|| "缺少团队名称 name".to_string())?;
            let mut body = serde_json::Map::new();
            body.insert("name".to_string(), json!(name));
            for key in ["description", "conventions", "knowledge", "note"] {
                if let Some(v) = arg_str(args, key) {
                    body.insert(key.to_string(), json!(v));
                }
            }
            if let Some(roles) = args.get("roles").and_then(|v| v.as_array()) {
                body.insert("roles".to_string(), Value::Array(roles.clone()));
            }
            Ok(parse_patch_response(
                http_client::post_json_local(
                    &env.url("/api/teams"),
                    None,
                    env.local(),
                    &Value::Object(body),
                )
                .await,
            ))
        }
        "domo_update_team" => {
            let team_id = arg_str(args, "team_id").ok_or_else(|| "缺少 team_id".to_string())?;
            if let Some(knowledge) = arg_str(args, "knowledge") {
                if looks_like_requirement_content(&knowledge) {
                    return Ok(mcp_err(
                        "团队共享知识仅用于长期稳定的团队知识，不能用 domo_update_team 记录用户需求/反馈/缺陷/进展追问（会无谓递增团队版本）。请改用 domo_submit_requirement 将需求转交到目标项目。",
                    ));
                }
            }
            let mut body = serde_json::Map::new();
            for key in ["name", "description", "conventions", "knowledge", "note"] {
                if let Some(v) = arg_str(args, key) {
                    body.insert(key.to_string(), json!(v));
                }
            }
            if let Some(roles) = args.get("roles").and_then(|v| v.as_array()) {
                body.insert("roles".to_string(), Value::Array(roles.clone()));
            }
            Ok(parse_patch_response(
                http_client::patch_json_local(
                    &env.url(&format!("/api/teams/{team_id}")),
                    None,
                    env.local(),
                    &Value::Object(body),
                )
                .await,
            ))
        }
        "domo_add_team_role" => {
            let team_id = arg_str(args, "team_id").ok_or_else(|| "缺少 team_id".to_string())?;
            let name = arg_str(args, "name").ok_or_else(|| "缺少角色名称 name".to_string())?;
            let detail = match fetch_team_detail(api, env.local(), &team_id).await {
                Ok(v) => v,
                Err(e) => return Ok(mcp_err(e)),
            };
            let mut roles = detail
                .get("roles")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let mut role = serde_json::Map::new();
            role.insert(
                "kind".to_string(),
                json!(arg_str(args, "kind").unwrap_or_else(|| "role".to_string())),
            );
            role.insert("name".to_string(), json!(name));
            for key in [
                "role_key",
                "title",
                "description",
                "responsibilities",
                "working_style",
                "agent_profile_id",
                "model",
                "knowledge",
            ] {
                if let Some(v) = arg_str(args, key) {
                    role.insert(key.to_string(), json!(v));
                }
            }
            for key in ["skills", "mcp"] {
                if let Some(v) = args.get(key).filter(|v| !v.is_null()) {
                    role.insert(key.to_string(), v.clone());
                }
            }
            roles.push(Value::Object(role));
            let mut body = serde_json::Map::new();
            body.insert("roles".to_string(), Value::Array(roles));
            body.insert(
                "note".to_string(),
                json!(arg_str(args, "note").unwrap_or_else(|| format!("Domo 添加角色「{name}」"))),
            );
            Ok(parse_patch_response(
                http_client::patch_json_local(
                    &env.url(&format!("/api/teams/{team_id}")),
                    None,
                    env.local(),
                    &Value::Object(body),
                )
                .await,
            ))
        }
        "domo_update_team_role" => {
            let team_id = arg_str(args, "team_id").ok_or_else(|| "缺少 team_id".to_string())?;
            let role_key = arg_str(args, "role_key");
            let role_id = arg_str(args, "role_id");
            if role_key.is_none() && role_id.is_none() {
                return Err("需要提供 role_key 或 role_id".to_string());
            }
            let detail = match fetch_team_detail(api, env.local(), &team_id).await {
                Ok(v) => v,
                Err(e) => return Ok(mcp_err(e)),
            };
            let mut roles = detail
                .get("roles")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let idx = roles.iter().position(|r| {
                let rk = r.get("role_key").and_then(|v| v.as_str()).unwrap_or("");
                let rid = r.get("id").and_then(|v| v.as_str()).unwrap_or("");
                role_key.as_deref().map(|k| k == rk).unwrap_or(false)
                    || role_id.as_deref().map(|k| k == rid).unwrap_or(false)
            });
            let Some(idx) = idx else {
                let target = role_key.or(role_id).unwrap_or_default();
                return Ok(mcp_err(format!("团队中未找到角色：{target}")));
            };
            if let Some(role) = roles[idx].as_object_mut() {
                for key in [
                    "name",
                    "title",
                    "description",
                    "responsibilities",
                    "working_style",
                    "model",
                    "knowledge",
                ] {
                    if let Some(v) = args.get(key).and_then(|v| v.as_str()) {
                        role.insert(key.to_string(), json!(v));
                    }
                }
                if let Some(v) = args.get("agent_profile_id") {
                    if v.is_null() {
                        role.insert("agent_profile_id".to_string(), Value::Null);
                    } else if let Some(s) = v.as_str() {
                        let trimmed = s.trim();
                        if trimmed.is_empty() {
                            role.insert("agent_profile_id".to_string(), Value::Null);
                        } else {
                            role.insert("agent_profile_id".to_string(), json!(trimmed));
                        }
                    }
                }
                for key in ["skills", "mcp"] {
                    if let Some(v) = args.get(key).filter(|v| !v.is_null()) {
                        role.insert(key.to_string(), v.clone());
                    }
                }
            }
            let mut body = serde_json::Map::new();
            body.insert("roles".to_string(), Value::Array(roles));
            let target = role_key.or(role_id).unwrap_or_default();
            body.insert(
                "note".to_string(),
                json!(arg_str(args, "note").unwrap_or_else(|| format!("Domo 更新角色「{target}」"))),
            );
            Ok(parse_patch_response(
                http_client::patch_json_local(
                    &env.url(&format!("/api/teams/{team_id}")),
                    None,
                    env.local(),
                    &Value::Object(body),
                )
                .await,
            ))
        }
        other => Err(format!("未知工具: {other}")),
    }
}

async fn handle_global_request(
    env: &GlobalEnv,
    method: &str,
    params: Value,
) -> Result<Value, (i64, String)> {
    match method {
        "initialize" => {
            let version = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("2024-11-05");
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "domo-global", "version": env!("CARGO_PKG_VERSION") }
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": global_tool_defs() })),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or((-32602, "缺少工具名称".to_string()))?;
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match call_global_tool(env, name, &args).await {
                Ok(value) => Ok(value),
                Err(message) => Ok(mcp_err(message)),
            }
        }
        "resources/list" => Ok(json!({ "resources": [] })),
        "prompts/list" => Ok(json!({ "prompts": [] })),
        other => Err((-32601, format!("未知方法: {other}"))),
    }
}

pub async fn serve_global() -> Result<()> {
    let env = GlobalEnv::from_env();
    let stdin = tokio::io::stdin();
    let mut reader = BufReader::new(stdin);
    let mut stdout = tokio::io::stdout();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let payload = if trimmed.to_ascii_lowercase().starts_with("content-length:") {
            let len: usize = trimmed
                .split(':')
                .nth(1)
                .unwrap_or("0")
                .trim()
                .parse()
                .unwrap_or(0);
            loop {
                let mut header = String::new();
                let hn = reader.read_line(&mut header).await?;
                if hn == 0 || header.trim().is_empty() {
                    break;
                }
            }
            let mut buf = vec![0u8; len];
            reader.read_exact(&mut buf).await?;
            String::from_utf8_lossy(&buf).to_string()
        } else {
            trimmed.to_string()
        };
        let msg: Value = match serde_json::from_str(&payload) {
            Ok(v) => v,
            Err(error) => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("解析错误: {error}") }
                });
                stdout.write_all(resp.to_string().as_bytes()).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
                continue;
            }
        };
        let id = match msg.get("id") {
            Some(v) if !v.is_null() => v.clone(),
            _ => continue,
        };
        let method = msg
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
        let response = match handle_global_request(&env, &method, params).await {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
            }
        };
        stdout.write_all(response.to_string().as_bytes()).await?;
        stdout.write_all(b"\n").await?;
        stdout.flush().await?;
    }
    Ok(())
}
