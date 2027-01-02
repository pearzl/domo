# DOMO · 本地 AI 团队工作空间

DOMO 是一个在本机运行的 AI 团队协作工作空间：你只面对一位**团队助理**，由它理解目标、维护计划与记忆、把工作分派给团队中的各个角色（产品、设计、研发、测试、运营……），角色们通过真实编程 Agent 执行任务、在项目工作区里产出真实文件，并通过协作频道、话题、私聊和决策卡片与你保持同步。

- **服务端**：Rust（axum + sqlx/SQLite WAL + tokio），单可执行文件，内置协作 MCP stdio 服务与 Codex CLI 适配器。
- **前端**：React + Vite + TypeScript（`web/`），构建为纯静态文件由服务端托管。
- **持久化**：SQLite（`data/domo.sqlite`）+ 项目工作区文件（新建项目时通过文件夹选择器指定的本机目录）。

## 快速开始

要求：Node.js 18+，Rust 工具链，以及至少一个本机已安装并登录的真实 Agent（如 OpenCode、Codex、Google Antigravity、CodeBuddy）。

```powershell
node run.mjs
```

脚本会自动完成：构建前端（若缺少 `web/dist`）→ 构建服务端（若缺少或过期）→ 启动 `http://127.0.0.1:4310` 并打开浏览器。

也可以分别启动：

```powershell
cd server
cargo run --release

cd web
npm install
npm run build
```

服务端启动后访问 <http://127.0.0.1:4310>。启动阶段不会等待外部检测，页面会立即出现；随后服务在后台异步探测已手动接入的 Agent 并补齐模型，完成后页面自动刷新。自动发现扫描到的本机 Agent 只会作为候选项展示，不会自动接入或启用，需要你在「Agent 接入」页手动点击「添加并检测」。示例团队「产品迭代小组」的角色会绑定到已接入的可用 Agent（通常是 OpenCode）。

## 开发与提交检查

仓库自带 Git pre-commit Hook（`.githooks/pre-commit`），提交前强制运行：

- `cargo check --all-targets`（`RUSTFLAGS=-D warnings`，禁止 rustc warning）
- `cargo clippy --all-targets -- -D warnings`（禁止 clippy warning）

新克隆仓库后执行一次即可启用：

```powershell
git config core.hooksPath .githooks
```

## 真实 Agent 接入与自动发现

打开「Agent 接入」页面即可看到「本机 Agent 自动发现」面板：DOMO 会扫描 PATH 与常见安装目录，列出检测到的 Agent（版本、启动命令、协议类型），点「添加并检测」会执行一次真实握手探测（ACP `initialize` + `session/new`，或 Codex CLI 登录状态检查）。

内置支持的常见 Agent：

| Agent | 接入方式 | 启动命令 / 说明 |
| --- | --- | --- |
| OpenCode | 原生 ACP | `opencode acp`（或 `opencode2 acp`） |
| Codex | 内置 Codex CLI 适配器 | 直接调用 `codex --no-daemon exec --json` 流程，自动注入 `domo_collab` MCP 工具并支持会话续跑；若本机装了 `codex-acp` 适配器则优先走 ACP |
| Google Antigravity | 原生 ACP | `agy acp`（需 Antigravity CLI 1.5.0+，先完成 `agy login` 或 `agy acp --login`；自动探测 `~/.local/bin/agy` 与 `%LOCALAPPDATA%\agy\bin`） |
| CodeBuddy | 原生 ACP | `codebuddy --acp` |
| Pi / Pai | ACP 适配器 | 自动发现 `pi-acp` / `pai-acp`，并提示安装适配器 |
| Claude Code | ACP 适配器 | 自动发现 `claude-agent-acp` / `claude-code-acp` |
| Gemini CLI、Qwen Code | 原生 ACP | 自动探测 `--acp` / `--experimental-acp` |
| Cursor Agent、GitHub Copilot CLI、Cline、Kilo Code、Goose | 原生 ACP | 各自对应的 ACP 启动参数 |
| 任意 `*-acp` 适配器 | 通用自动发现 | 扫描 PATH 与常见目录中的 `*-acp` 可执行文件，直接添加 |

检测通过后，Agent 配置与团队角色里的「模型」都会变成下拉选框：模型列表来自实际探测（OpenCode 的 configOptions、Codex 的可用模型目录等），直接选择即可，无需手写模型名。Agent 卡片上的模型标签也可以直接点击设为默认模型；点击「管理模型」可以在检测到的模型列表中启用或禁用模型（至少保留一个启用模型），被禁用的模型不会出现在团队角色与 Domo 的模型选择中，也不会用于执行。DOMO 会通过 ACP `session/set_config_option` 或 Codex `-m` 把所选模型传给 Agent。

### 扩展自定义 Agent

1. **通用 `*-acp` 适配器**：只要可执行文件名以 `-acp` 结尾并在 PATH/常见安装目录中，就会被自动发现（如 `amp-acp`、`pi-acp`、`codex-acp`）。
2. **`DOMO_EXTRA_AGENTS`**：通过环境变量提供 JSON 数组（或 JSON 文件路径），每个预设可指定 `key` / `name` / `description` / `command` / `args` / `protocol`（`acp` 或 `codex_exec`）/ `env` / `install_hint`：

```json
[
  {
    "key": "my-agent",
    "name": "My Agent",
    "description": "内部 ACP Agent",
    "command": "my-agent-acp",
    "args": ["--stdio"],
    "protocol": "acp"
  }
]
```

3. 手动添加：在「Agent 接入」点击「添加 Agent」，填写命令、参数、环境变量、默认模型与协议（ACP 或 Codex CLI）。

> 协作 MCP 注入：ACP Agent 通过 `session/new` 的 `mcpServers` 获得 `domo_collab` 工具集；Codex CLI 通过 `-c mcp_servers.domo_collab.*` 获得同一套工具。所有 Agent 都能读取本轮上下文文件（`<工作区>/.domo/turns/*.json`）并通过 `domo_list_state` 等工具读写项目状态。

## 全局个人助理 Domo 与语音输入

侧边栏第一项「Domo 助理」是你的**全局个人助理**：它独立于任何团队，只属于你本人，通过第一个可用的真实 Agent 驱动，并持久化保存与你的对话（`domo_messages` 表）。

- **语音/文字对话**：在 Domo 页面点击麦克风直接说话（浏览器原生 Web Speech API，中文识别；文字输入始终可用），Domo 会理解你的意图并回复；也支持把口述的项目想法整理成项目草稿。
- **可查看并操作所有团队配置**：Domo 通过 `domo-server global-mcp-stdio` 提供的全局 MCP 工具集真实读写团队：`domo_list_teams`、`domo_get_team`、`domo_list_agents`、`domo_list_projects`、`domo_create_team`、`domo_update_team`、`domo_add_team_role`、`domo_update_team_role`。例如可以对它说“在「产品迭代小组」里新增一个数据分析师角色”或“把产品经理角色的岗位知识补上一句…”。Domo 页面右侧实时展示它能看到的团队/角色配置、Agent 与项目。
- **语音填写新建项目**：「新建项目」弹窗顶部内置 Domo 语音填写区：点击麦克风说出项目想法（名称、目标、团队、预算、约束、把关规则……），停止说话后 Domo 会自动整理并填入下方对应的输入框，并在字段旁标注「Domo 已填」。Domo 在对话里整理出的项目草稿也可以点「去创建项目」直接带入表单。
- **工作区必选 + 文件夹选择器**：新建项目不再需要手填工作区路径，点击「选择文件夹…」会调用本机目录 API（`GET /api/fs/list`、`POST /api/fs/mkdir`）弹出目录选择器，可浏览磁盘/主目录、上一级、新建文件夹并选择；服务端也会拒绝没有工作区的项目创建。原有的「基线分支」字段已移除。

## 体验流程

1. 打开「项目」→「新建项目」：可以直接用语音/文字让 Domo 填写，也可以逐项补充目标、背景、期望成果、约束、把关规则、工作区（必选，通过文件夹选择器选择）、团队与预算上限。
2. 创建后团队助理的真实 Agent 自动拆解首版计划并把工作项分派给各角色；角色并行执行，把真实产物写入项目工作区 `domo-output/` 并共享到产物页与团队频道。
3. 在「团队」页可暂停 / 恢复 / 停止单个成员，或暂停 / 恢复 / 归档整个项目。
4. 需要你拍板的事项会以决策卡片出现在助理对话与「决策」页。选择/填写回复后，相关角色会自动更新产物版本。
5. 在助理对话里直接提修改意见，助理会记录约束/偏好并安排对应角色迭代；「计划」页可手动增改工作项；「讨论」页可发起话题、@成员或私聊沟通。
6. 全部工作项完成后提交交付汇总（含产物清单、测试情况、待确认事项、预算）。

## 定时任务

在项目工作台的「定时」页可以为任意成员（如运维 / 运营角色，或团队助理）配置定时触发：

- 支持「按间隔重复」（如每 60 分钟）、「每日固定时间」（按本机时区，如每天 09:00）与「仅一次」；支持启用/停用、编辑、删除与「立即执行」。成员也可以通过 `domo_schedule_wake` 给自己或同事设定一次性延迟唤醒（如长任务后的检查提醒）。
- 到点后 scheduler 会向目标成员投递一条 `scheduled` 触发；成员按自己的岗位职责、岗位知识、配置的 Skills / MCP 以及 Agent 自带工具完成检查与处理。GitHub issue/PR 等外部操作不内置于 DOMO，由成员的 Skill / MCP / Agent 能力完成。
- 定时轮次默认要求「无新变化则保持静默」：没有需要处理或汇报的内容时，成员不发送消息、最终回复留空（服务端也会抑制“无变化/一切正常”类简短占位输出）；需要用户拍板或涉及对外副作用时仍按项目把关规则发起决策/审批。
- 项目暂停/归档或成员暂停/停止时，到期任务不会触发；恢复后会补触发一次。定时功能依赖本机 DOMO 服务保持运行。
- 接口：`GET/POST /api/projects/{id}/schedules`、`PATCH/DELETE /api/projects/{id}/schedules/{sid}`、`POST /api/projects/{id}/schedules/{sid}/run`；成员工具接口 `POST /api/member/schedule-wake`。

## 功能一览

- **Agent 接入**：内置常见 Agent 自动发现与握手检测、ACP 协议适配、Codex CLI 适配器、协议/模型配置、检测模型的启用/禁用管理、自定义 `*-acp` 与 `DOMO_EXTRA_AGENTS` 扩展。
- **团队与角色**：配置助理与角色（职责、工作方式、知识、技能、MCP、Agent 与模型），每次修改生成版本快照，支持查看历史、回滚、复制团队、按目标生成团队建议。
- **项目**：创建时绑定团队快照，支持更新到最新团队版本、暂停/恢复/归档、预算上限与用量、约束/把关规则、工作区路径查看。
- **助理对话**：用户的统一入口；消息、进展、决策/审批卡片、交付汇总都在这里汇总。
- **协作**：团队频道、话题（thread）、成员私聊、@提及与触发链；每个成员有独立的 inbox 与暂停/停止状态。
- **协作 MCP 工具集 `domo_collab`**：`domo_list_state`、`domo_send_message`、`domo_start_thread`、`domo_reply`、`domo_dm`、`domo_share_artifact`、`domo_update_work_item`、`domo_schedule_wake`、`domo_request_decision`、`domo_request_approval`、`domo_post_report`、`domo_update_memory`。
- **计划 / 产物 / 决策 / 记忆 / 活动**：工作项由用户和 Agent 共同维护；产物带版本与内容预览，可写入真实工作区文件；决策与审批卡片支持选项与自定义回复；记忆分为项目 / 团队 / 用户范围；活动流展示事件、成员轮次与文件变更。
- **定时任务**：按间隔、每日固定时间或一次性时间自动触发指定成员执行检查/处理（如运维角色定期巡检 GitHub issue/PR，或成员为长任务设定稍后提醒），支持立即执行、启停与编辑；无变化时保持静默，外部操作交由成员的 Skills / MCP / Agent 完成。
- **无进展检查**：项目有非定时任务在运行时，若连续 1800 秒没有新的更新、产出或 Agent 输出，系统会记录活动事件并通知团队助理检查当前状态；阈值可用 `DOMO_PROJECT_NO_PROGRESS_SECS` 调整，纯定时任务活动不计入进展。
- **成员执行轨迹**：点击「团队」页成员卡片可打开只读轨迹抽屉，实时查看该成员当前轮与历史轮的思考、输出与工具调用（含状态、参数/结果摘要）；团队卡片同时展示最新活动。轨迹存入 SQLite（`member_turns` / `member_turn_events`），通过 SSE `trace` 事件增量推送，不触发额外 Agent 调用；仅从本版本启用后开始记录，不回填更早的底层 Agent 会话历史。
- **实时与用量**：SSE 推送实时刷新；记录 token 估算与费用；预算达到上限时自动生成审批卡片（追加预算并继续 / 暂停等待）。
- **内置 MCP stdio 服务**：`domo-server mcp-stdio`（协作工具集，供项目成员调用成员内部 API）与 `domo-server global-mcp-stdio`（全局工具集，供 Domo 查看/操作团队配置）。
- **Domo 全局助理**：拟人化个人助理，独立于团队；支持语音/文字对话、查看全部团队角色配置并通过真实工具修改、整理项目草稿并带入新建项目表单、语音填写新建项目。

## 环境变量

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `DOMO_PORT` | `4310` | HTTP 服务端口（仅监听 127.0.0.1） |
| `DOMO_DATA_DIR` | `./data` | 数据目录（SQLite、工作区、轮次上下文） |
| `DOMO_WEB_DIST` | 自动查找 `web/dist` | 前端静态文件目录 |
| `DOMO_MAX_CHAIN_DEPTH` | `10` | 成员消息触发链最大深度 |
| `DOMO_MAX_CONCURRENT_TURNS` | `4` | 全局并发执行的成员轮次上限 |
| `DOMO_MAX_PROJECT_TURNS` | `3` | 单个项目并发轮次上限 |
| `DOMO_PROJECT_NO_PROGRESS_SECS` | `1800` | 项目有非定时任务在运行但连续无新进展/产出/Agent 输出时，通知团队助理检查状态的阈值（秒） |
| `DOMO_TRACE_RETENTION_DAYS` | `14` | 成员执行轨迹保留天数，超期已结束轮次会被清理 |
| `DOMO_TRACE_MAX_TURNS_PER_MEMBER` | `100` | 每个成员最多保留的已结束轮次数（超出按时间清理最旧轮次） |
| `DOMO_PROBE_TIMEOUT_SECS` | `25` | Agent 探测超时（秒） |
| `DOMO_EXTRA_AGENTS` | 未设置 | 自定义 Agent 预设 JSON 数组或 JSON 文件路径 |
| `DOMO_AGENT_SEARCH_PATHS` | 未设置 | 额外扫描可执行文件的目录（PATH 风格，用 `;`/`:` 分隔） |
| `DOMO_NO_OPEN` | 未设置 | 设为 `1` 时 `run.mjs` 不自动打开浏览器 |

## 目录结构

```
.
├─ run.mjs                # 一键构建并启动
├─ docs/design-v2.md      # 产品设计文档
├─ server/                # Rust 服务端
│  └─ src/
│     ├─ main.rs          # 入口：domo-server / mcp-stdio / global-mcp-stdio
│     ├─ domo.rs          # 全局个人助理 Domo：对话历史、提示词、项目草稿
│     ├─ api/             # 公共 HTTP API（含 fs 目录选择、domo 对话）与成员内部 API
│     ├─ discovery.rs     # 本机 Agent 自动发现（预设 / *-acp / DOMO_EXTRA_AGENTS）
│     ├─ collab.rs        # 协作服务：消息、触发、产物、决策、报告、状态快照
│     ├─ scheduler.rs     # 成员 inbox 调度、轮次上下文、Agent 执行、用量与预算
│     ├─ agents.rs        # ACP 客户端、Codex CLI 适配器与 Agent 探测
│     ├─ mcp.rs           # 协作 MCP stdio 服务
│     ├─ db.rs            # SQLite 表结构、迁移与种子数据
│     └─ http_client.rs   # 轻量 HTTP JSON 客户端
└─ web/                   # React + Vite + TypeScript 前端
   └─ src/
      ├─ pages/           # Domo 助理、项目、团队编辑、团队列表、Agent 接入、偏好
      ├─ hooks/           # useSpeech：浏览器语音识别封装
      └─ components/      # Domo 头像、文件夹选择器、助理对话、计划、产物预览、讨论、决策卡片、记忆、活动等
```

## 说明与已知边界

- 当前为单机单人使用设计：服务仅监听 `127.0.0.1`，无登录鉴权；CORS 仅允许本机页面来源；公共写接口需携带启动时随机生成、通过 `GET /api/session` 获取的 `X-Domo-Token`；成员内部 API 使用随机会员令牌（不对外暴露）。手动添加的自定义 Agent 仅在用户显式确认后才会执行检测命令。
- 旧版本地数据目录中的内置演示 Agent（mock）配置在启动时会被自动清理，其引用会迁移到本机检测到的真实 Agent。
- OpenCode 等 Agent 的模型认证状态由各自 CLI 管理；若默认模型不可用，请先在对应 CLI 完成登录，或在 DOMO 的 Agent/角色配置中指定可用模型。
- 发布、部署、对外推送等副作用动作在提示词层面要求通过决策/审批卡片获得确认；DOMO 不会自动执行这些外部动作。
- 语音输入依赖浏览器原生 Web Speech API（推荐 Chrome / Edge，需要麦克风权限；部分环境需要网络）；不支持时页面会给出提示，可直接改用文字输入。
- DoMo 不内置 Git 能力：不初始化 Git 仓库、不查询/展示 Git 分支或提交状态；是否使用 Git 由项目里的 AI 自行决定，DoMo 只关注最终交付产物。已有工作区的 `.git` 不会被 DoMo 修改或删除。
- 项目工作区默认为用户在文件夹选择器中指定的本机目录；旧数据中的项目仍保留原有工作区路径。
