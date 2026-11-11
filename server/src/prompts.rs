//! Prompt contracts for jobs. Every job receives an absolute result path and must
//! write JSON there; stdout is captured for audit but is not the protocol channel.

use crate::domain::{MAX_DERIVED_TASKS, MAX_PLAN_TASKS};
use crate::models::{
    MessageRow, JOB_ROLE_ACCEPTANCE, JOB_ROLE_ANALYSIS, JOB_ROLE_EXECUTOR, JOB_ROLE_REPLAN_REVIEW,
    JOB_ROLE_SUMMARY, JOB_ROLE_VERIFIER, REPLAN_SOURCE_ACCEPTANCE, REPLAN_SOURCE_EXECUTOR,
    REPLAN_SOURCE_HUMAN, REPORT_MESSAGE_ROLE, STATUS_CANCELED, TASK_STAGE_COMPLETED,
};

#[derive(Debug, Clone)]
pub struct DependencyInfo {
    pub key: String,
    pub title: String,
    pub summary: String,
}

#[derive(Debug, Clone)]
pub struct TaskInfo {
    pub key: String,
    pub title: String,
    pub description: String,
    pub acceptance: Vec<String>,
    pub guidance: String,
}

#[derive(Debug, Clone)]
pub struct SummaryTaskInfo {
    pub key: String,
    pub title: String,
    pub summary: String,
}

#[derive(Debug, Clone)]
pub struct TaskStateInfo {
    pub key: String,
    pub title: String,
    pub status: Option<String>,
    pub stage: String,
    pub deps: Vec<String>,
    pub summary: String,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DerivedTaskInfo {
    pub key: String,
    pub title: String,
    pub stage: String,
    pub status: Option<String>,
    pub summary: String,
}

#[derive(Debug, Clone)]
pub struct PromptData {
    pub role: String,
    pub project_id: String,
    pub project_name: String,
    pub goal: String,
    pub cwd: String,
    pub repo_path: String,
    pub workspace_type: String,
    pub base_branch: String,
    pub project_branch: String,
    pub task: Option<TaskInfo>,
    pub dependencies: Vec<DependencyInfo>,
    pub derived_from: Option<DependencyInfo>,
    pub derived_tasks: Vec<DerivedTaskInfo>,
    pub messages: Vec<MessageRow>,
    pub verifier_issues: Vec<String>,
    pub execution_error: Option<String>,
    pub summary_tasks: Vec<SummaryTaskInfo>,
    pub completed_tasks: Vec<SummaryTaskInfo>,
    pub canceled_tasks: Vec<SummaryTaskInfo>,
    pub task_states: Vec<TaskStateInfo>,
    pub diff_stat: String,
    pub job_dir: String,
    /// 验收者要合入的目标分支与说明；非 Git 工作区或非验收角色为空。
    pub merge_target: Option<String>,
    pub merge_target_label: Option<String>,
    /// 验收者构建候选提交时使用的临时分支名。
    pub merge_branch: Option<String>,
    pub verify_dir: String,
    pub project_resources_dir: String,
    pub task_resources_dir: Option<String>,
    pub result_path: String,
    /// 任务轮次：与验收退回次数同一个计量，第 N 轮表示已退回 N-1 次；作业失败
    /// 不推进轮次，见 `crate::rounds`。
    pub round: i64,
    /// 本轮第几次执行派发，从 1 开始；非执行角色为 0。
    pub round_dispatch: i64,
    pub report_feedback: Option<String>,
    pub previous_report: Option<String>,
    pub replan_reason: Option<String>,
    pub replan_source: Option<String>,
    pub acceptance_criteria: Vec<String>,
    pub acceptance_result: Option<String>,
    pub project_summary: Option<String>,
    pub project_assumptions: Vec<String>,
    pub confirm_mode: String,
}

const MAX_HISTORY_CHARS: usize = 10_000;
const MAX_MESSAGE_CHARS: usize = 2_000;
const MAX_PLANNER_DIGEST_CHARS: usize = 800;
const MAX_TASK_STATE_CHARS: usize = 8_000;
const MAX_TASK_SUMMARY_CHARS: usize = 240;
const MAX_PROJECT_SUMMARY_CHARS: usize = 1_200;
const MAX_ACCEPTANCE_RESULT_CHARS: usize = 12_000;
const MAX_FEEDBACK_CHARS: usize = 4_000;
const MAX_REVIEW_MESSAGE_CHARS: usize = 500;
const MAX_TASK_TEXT_CHARS: usize = 6_000;
const MAX_CONTRACT_CHARS: usize = 6_000;
const MAX_REPLAN_REASON_CHARS: usize = 4_000;
const MAX_ACCEPTANCE_CRITERIA_CHARS: usize = 6_000;
const MAX_PREVIOUS_REPORT_CHARS: usize = 12_000;

fn clip(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let mut clipped: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        clipped.push('…');
    }
    clipped
}

fn task_result_lines(tasks: &[SummaryTaskInfo], empty: &str, budget: usize) -> String {
    let items: Vec<String> = tasks
        .iter()
        .map(|task| {
            let summary = if task.summary.trim().is_empty() {
                empty.to_string()
            } else {
                clip(task.summary.trim(), MAX_TASK_SUMMARY_CHARS)
            };
            format!("{} {}：{}", task.key, task.title, summary)
        })
        .collect();
    joined(&items, budget)
}

fn joined(items: &[String], limit: usize) -> String {
    let mut lines = String::new();
    let mut omitted = 0;
    for (index, line) in items.iter().enumerate() {
        if lines.chars().count() + line.chars().count() + 3 > limit {
            omitted = items.len() - index;
            break;
        }
        lines.push_str("- ");
        lines.push_str(line);
        lines.push('\n');
    }
    if omitted > 0 {
        lines.push_str(&format!(
            "- （其余 {omitted} 项省略，完整内容见任务记录与作业快照）\n"
        ));
    }
    lines
}

#[cfg(test)]
pub fn render(data: &PromptData) -> String {
    render_with_inputs(data, None)
}

pub struct JobInputs<'a> {
    pub contract: &'a serde_json::Value,
    pub artifact_version: &'a serde_json::Value,
    pub shared: &'a serde_json::Value,
    pub artifacts: &'a serde_json::Value,
    pub review: Option<&'a serde_json::Value>,
}

/// Role, permissions, project inputs and output protocol have one owner and a
/// stable order, including when a session is resumed or its result is corrected.
pub fn render_with_inputs(data: &PromptData, inputs: Option<&JobInputs<'_>>) -> String {
    let body = match data.role.as_str() {
        JOB_ROLE_ANALYSIS => analysis_prompt(data),
        JOB_ROLE_EXECUTOR => executor_prompt(data),
        JOB_ROLE_VERIFIER => verifier_prompt(data),
        JOB_ROLE_ACCEPTANCE => acceptance_prompt(data),
        JOB_ROLE_SUMMARY => summary_prompt(data),
        JOB_ROLE_REPLAN_REVIEW => replan_review_prompt(data),
        _ => format!("未知作业角色: {}", data.role),
    };
    let mut prompt = format!("{}{body}", common_header(data));
    if matches!(data.role.as_str(), JOB_ROLE_ACCEPTANCE | JOB_ROLE_SUMMARY) {
        prompt.push_str(user_report_rules());
    }
    if let Some(inputs) = inputs {
        prompt.push_str(&format!(
            "\n## 交付契约\n{}\n",
            contract_context(data, inputs.contract)
        ));
        prompt.push_str(&shared_context(data, inputs.shared));
        prompt.push_str(&artifact_context(data, inputs.artifacts));
        if let Some(review) = inputs.review {
            prompt.push_str(&format!("\n## 审批固定上下文\n{review}\n"));
        }
    }
    prompt.push_str(&result_rules(data, &result_schema(data, inputs)));
    prompt
}

/// The contract is a versioned snapshot, but only its stable project-level parts
/// belong in the prompt. Task text and status come from the frozen task entry for
/// execution roles, and the historical task list and replan impact never compete
/// with the current task records.
fn contract_context(data: &PromptData, contract: &serde_json::Value) -> String {
    let proposal = contract.get("proposal");
    let mut snapshot = serde_json::json!({
        "id": contract.get("id"),
        "goal": contract.get("goal"),
    });
    match data.role.as_str() {
        JOB_ROLE_EXECUTOR | JOB_ROLE_VERIFIER => {
            snapshot["acceptance"] = proposal
                .and_then(|value| value.get("acceptance"))
                .cloned()
                .unwrap_or_else(|| serde_json::json!([]));
            snapshot["assumptions"] = proposal
                .and_then(|value| value.get("assumptions"))
                .cloned()
                .unwrap_or_else(|| serde_json::json!([]));
            snapshot["note"] = serde_json::json!(
                "任务描述与验收以任务章节为准；属于本契约的任务使用契约冻结版，派生任务使用任务记录。其他任务与重规划影响不注入。"
            );
        }
        JOB_ROLE_ACCEPTANCE => {
            snapshot["note"] = serde_json::json!(
                "项目验收条目、关键假设和已完成任务见本项目验收章节，不在契约中重复。"
            );
        }
        JOB_ROLE_SUMMARY => {
            snapshot["note"] =
                serde_json::json!("项目验收结论和已完成任务见本报告章节，不在契约中重复。");
        }
        _ => {
            snapshot["acceptance"] = proposal
                .and_then(|value| value.get("acceptance"))
                .cloned()
                .unwrap_or_else(|| serde_json::json!([]));
            snapshot["assumptions"] = proposal
                .and_then(|value| value.get("assumptions"))
                .cloned()
                .unwrap_or_else(|| serde_json::json!([]));
        }
    }
    if proposal.is_none_or(|value| value.is_null()) {
        snapshot["note"] = serde_json::json!(
            "当前契约未包含方案正文；按项目目标与任务记录核实，不推断既有验收结论。"
        );
    }
    cap_contract(&mut snapshot);
    format!("当前版本契约，只含本轮需要稳定复用的项目级字段：\n{snapshot}")
}

/// A confirmed plan can carry many acceptance items and assumptions. Keep the
/// prompt bounded; the full snapshot stays in the job's context.json.
fn cap_contract(snapshot: &mut serde_json::Value) {
    if snapshot.to_string().chars().count() <= MAX_CONTRACT_CHARS {
        return;
    }
    for key in ["acceptance", "assumptions"] {
        if snapshot
            .get(key)
            .is_some_and(|value| value.as_array().is_some_and(|items| !items.is_empty()))
        {
            snapshot[key] = serde_json::json!([
                "（内容过长，完整内容见作业目录 context.json 的 contract 字段）"
            ]);
        }
    }
    snapshot["truncated"] = serde_json::json!(true);
}

/// Task records carry execution state, while the confirmed contract carries the
/// description and acceptance the task will be judged against. Prefer the frozen
/// contract entry for execution and verification roles.
pub fn apply_contract_task(data: &mut PromptData, contract: &serde_json::Value) {
    if !matches!(data.role.as_str(), JOB_ROLE_EXECUTOR | JOB_ROLE_VERIFIER) {
        return;
    }
    let Some(task) = data.task.as_mut() else {
        return;
    };
    let Some(frozen) = contract
        .get("proposal")
        .and_then(|value| value.get("tasks"))
        .and_then(|value| value.as_array())
        .and_then(|tasks| {
            tasks.iter().find(|item| {
                item.get("key").and_then(|key| key.as_str()) == Some(task.key.as_str())
            })
        })
    else {
        return;
    };
    if let Some(title) = frozen.get("title").and_then(|value| value.as_str()) {
        if !title.trim().is_empty() {
            task.title = title.to_string();
        }
    }
    if let Some(description) = frozen.get("description").and_then(|value| value.as_str()) {
        if !description.trim().is_empty() {
            task.description = description.to_string();
        }
    }
    if let Some(acceptance) = frozen.get("acceptance").and_then(|value| value.as_array()) {
        let items: Vec<String> = acceptance
            .iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect();
        if !items.is_empty() {
            task.acceptance = items;
        }
    }
}

/// Resource indexes locate important results; role, task scope and explicit user
/// constraints determine write access, never the provenance of a listed file.
pub fn artifact_context(data: &PromptData, artifacts: &serde_json::Value) -> String {
    let rules = if data.role != JOB_ROLE_EXECUTOR {
        "登记的成果与参考输入只读参考；登记不授予本角色修改交付文件的权限，写入位置以本次运行权限为准。"
    } else if plain_workspace(data) {
        "普通工作区：所选目录及其内容就是项目输入，任务串行接力。先按需检查当前文件、已有结果与未完成操作，再按已确认目标、任务范围及明确的用户约束修改已有文件和前序任务产物，不因文件来源任务不同要求逐路径授权。用户明确要求只读或保留的资料必须保护；能够安全接续时继续，无法判断或涉及不可逆风险时说明具体问题并请求处理。"
    } else {
        "Git 工作区：可在当前目录内按已确认目标、任务范围及明确的用户约束修改源码、配置、测试、文档和前序任务产物，无需额外逐路径覆盖授权。你在当前任务分支自行暂存并提交；DOMO 只负责后续合并，不代为提交。主工作树和其他工作区保持只读。"
    };
    let items = artifacts["items"].as_array();
    let index: Vec<_> = items
        .into_iter()
        .flatten()
        .map(|item| {
            select_fields(
                item,
                &[
                    "id",
                    "path",
                    "task_id",
                    "contract_id",
                    "commit",
                    "updated_at",
                ],
            )
        })
        .collect();
    let mut inventory = serde_json::json!({
        "root": artifacts["root"],
        "item_count": index.len(),
        "snapshot_file": format!("{}/artifacts.json", data.job_dir.trim_end_matches(['/', '\\'])),
        "index": index,
    });
    if inventory.to_string().len() > 24_000 {
        inventory.as_object_mut().unwrap().remove("index");
        inventory["index_omitted"] = serde_json::json!(true);
    }
    format!("\n## 输入与产物边界\n{rules}\n{inventory}\n这是登记导航，不含完整登记说明；index_omitted=true 时导航条目也已省略，不代表没有成果。完整固定索引见 snapshot_file，按任务、路径或类型检索，无需逐条审计；需要使用某项成果时读取其完整登记及实际文件。verification 是登记者提供的检查说明或方法，不是当前版本已通过验收的保证。索引仅列显式登记的重要成果与参考输入，不是工作区文件清单；未登记不代表文件不存在，登记类型不自动授予或限制修改权限。文件是否存在、包含哪些内容仍需在当前目录核实。中断后先检查现场，停止进程不代表文件回滚。\n")
}

fn select_fields(value: &serde_json::Value, fields: &[&str]) -> serde_json::Value {
    serde_json::Value::Object(
        fields
            .iter()
            .filter_map(|field| value.get(*field).map(|v| ((*field).to_string(), v.clone())))
            .collect(),
    )
}

fn replan_review_prompt(data: &PromptData) -> String {
    format!("## 决策要求\n\
        审批固定上下文 reviewer=parent 时，你代表父任务执行者，只能重新安排该父任务的未完成子任务；reviewer=planner 时，你代表项目规划者，可以替换项目的未完成任务计划。\n\
        - 同意重规划时必须直接返回完整 kind=plan 方案：包含 summary、当前项目 goal、tasks（key/title/description/acceptance/deps）；不能只返回 approve。\n\
        - 父任务方案仅包含需要接续的子任务，最多 {MAX_DERIVED_TASKS} 个，deps 只能引用本批次子任务且必须无环；保留已完成子任务，不修改父任务目标或影响其他任务。父任务的分工方案由 DOMO 直接应用。\n\
         - 规划者方案最多 {MAX_PLAN_TASKS} 个任务，保留已完成交付和当前目标、项目验收口径，确认方式见项目方案确认。\n\
        - reject：不需要重规划，必须提供可执行 guidance；resume_stage 可选 executing（修复实现）或 verifying（补充核验），省略时沿用请求的 resume_stage；不能仅要求重复尝试。\n\
          - 先依据当前现场与相关共享信息核实可复用条件；reject 可提供原计划内的准备或核验指导，不必更换计划。wait 用于确需外部补齐的输入、授权或环境，在 reason 中说明缺项、影响、处理方、具体操作与恢复入口；guidance 保留给后续 Agent 的执行要求；等待期间不自动重试。\n\
        - 不因单个局部问题推翻全项目；不能自行授予权限、宣称资源已补齐或降低验收口径。\n\
        - 规划者方案保留项目 assumptions 和 acceptance，子任务验收标准分别写入 tasks[].acceptance。\n\
        - 以审批固定上下文中的请求、当前任务状态和保留成果为决策输入，不修改或执行现有计划。\n{}{}", task_decomposition_rules(), confirmation_rules(data))
}

/// Resumed sessions receive the current contract, not just their historical
/// context. Feedback, guidance and result paths remain authoritative even if
/// the agent believes an earlier attempt was complete.
#[cfg(test)]
pub fn continuation(data: &PromptData) -> String {
    continuation_with_prompt(&render(data))
}

pub fn continuation_with_prompt(prompt: &str) -> String {
    format!("继续。\n以下是当前有效的任务与输出契约。检查已有文件、当前反馈及未完成操作，从尚未完成处接续，避免重复副作用；以实际可读取的结果文件结束作业。\n\n{prompt}")
}

pub fn missing_result_continuation(data: &PromptData, prompt: &str) -> String {
    format!(
        "本轮进程正常退出，但 DOMO 未能读取结果文件 {}。检查该绝对路径：工作已完成时只补齐结果文件，尚未完成时继续工作或报告具体阻塞。写入后确认文件可读取。\n\n{}",
        data.result_path,
        continuation_with_prompt(prompt)
    )
}

pub fn invalid_result_continuation(data: &PromptData, reason: &str, prompt: &str) -> String {
    format!(
        "结果文件的具体校验错误：{reason}\n按当前角色的输出协议修正 {}，写入完整 JSON 对象。仅修正协议或补齐真实证据，不为通过校验而更改任务范围、依赖或验收结论。\n\n{}",
        data.result_path,
        continuation_with_prompt(prompt)
    )
}

fn common_header(data: &PromptData) -> String {
    let workspace = if data.workspace_type == crate::models::WORKSPACE_PLAIN {
        format!(
            "## 工作区\n\
             - 当前目录：{}\n\
             - 作业目录（写结果）：{}\n\
             \n## 项目目标\n\
             - {} ({})：{}\n\
             \n## DOMO 交付方式\n普通目录，任务串行运行，产物直接保留在目录中。\n",
            data.cwd, data.job_dir, data.project_name, data.project_id, data.goal
        )
    } else {
        format!(
            "## 工作区\n\
             - 当前目录：{}\n\
             - 作业目录（写结果，不在 Git 仓库内）：{}\n\
             \n## 项目目标\n\
             - {} ({})：{}\n\
             \n## 仓库与分支\n\
             - 主工作树（只读参考）：{}\n\
             - base 分支：{}\n\
             - 项目交付分支：{}\n",
            data.cwd,
            data.job_dir,
            data.project_name,
            data.project_id,
            data.goal,
            data.repo_path,
            data.base_branch,
            data.project_branch
        )
    };
    let mission = match data.role.as_str() {
        JOB_ROLE_ANALYSIS => "规划者：调查项目现状，提出可执行方案；本作业不实施方案。",
        JOB_ROLE_EXECUTOR => "任务执行者：完成指定任务并自检；有子任务时负责整合其成果。",
        JOB_ROLE_VERIFIER => {
            "任务验收者：独立检查当前任务产物，给出逐项证据与通过或拒绝结论，不修复产物。"
        }
        JOB_ROLE_ACCEPTANCE => {
            "项目验收与报告撰写者：核验完整交付，给出证据与处置，满足条件时同时撰写项目报告；不修改交付文件。"
        }
        JOB_ROLE_SUMMARY => {
            "报告撰写者：依据项目验收结论和实际产物，向用户说明交付、使用方式、验证结果与待办。"
        }
        JOB_ROLE_REPLAN_REVIEW => {
            "重规划决策者：在本作业决定继续、等待或返回完整替代方案，不另行请求一次规划作业。"
        }
        _ => "未知角色。",
    };
    let writes = match data.role.as_str() {
        JOB_ROLE_EXECUTOR => {
            "交付文件可在当前目录内按任务范围及用户明确约束修改；作业目录用于结果、报告及临时数据。"
        }
        JOB_ROLE_VERIFIER | JOB_ROLE_ACCEPTANCE => {
            "交付文件只读；可以在本次验证目录或作业目录生成构建、测试及检查产物。"
        }
        _ => "交付文件只读；仅可写指定结果文件，不运行会改写项目或生成构建产物的命令。",
    };
    let isolation = if plain_workspace(data) {
        "其他项目目录只读。"
    } else {
        "仓库主工作树及其他工作区只读。"
    };
    let git_rule = if data.role == JOB_ROLE_EXECUTOR && !plain_workspace(data) {
        "- 可以在当前任务分支自行暂存并提交交付内容；不得 amend/rebase/reset，不得改动项目交付分支、base、其他任务分支或 .git/config/hooks。\n"
    } else {
        "- 本作业不执行改变暂存区、历史或分支的 Git 命令；允许只读检查状态与版本。\n"
    };
    let mut header = format!("# 本次作业\n{mission}\n\n{workspace}\n## 只读边界与运行权限\n- {writes}\n- {isolation}可写位置以本节及持续工作资源的角色权限为准，其余目录不写入。读取项目内容限于提供的工作目录、明确授权的参考输入与运行所需的工具链依赖。\n{git_rule}");
    header.push_str(&work_resource_rules(data));
    header.push_str(input_boundary_rules());
    header.push_str(long_command_rules());
    if let Some(error) = &data.execution_error {
        let detail = if error.len() <= 8_000 {
            error.clone()
        } else {
            let summary = crate::failure::summarize(Some(error))
                .map(|failure| failure.message)
                .unwrap_or_default();
            format!("{summary}\n完整原文见作业目录 context.json 的 execution_error 字段。")
        };
        header.push_str(&format!("\n## 最近失败记录\n{detail}\n该记录用于定位未完成操作，不额外增加验收标准；结合当前反馈与文件核实适用性。\n"));
    }
    header
}

fn work_resource_rules(data: &PromptData) -> String {
    let access = if data.role == JOB_ROLE_EXECUTOR {
        "可在本项目资源目录和当前任务资源目录内按范围准备持续使用的工具、依赖及输入；复用前核实版本和适用性。跨任务共享内容使用独立名称，避免覆盖其他作业正在使用的资源；已有资源需要替换时保留原可用版本。"
    } else {
        "资源目录只读；可核验并复用已有工具、依赖及输入，不能把资源存在或历史通过声明当作当前验证通过。"
    };
    format!(
        "\n## 持续工作资源\n\
         - 项目资源目录：{}\n\
         - 当前任务资源目录：{}\n\
         - {access}\n\
         - 仅本轮使用的日志、缓存、构建及测试输出放作业目录或本角色允许的验证输出目录；需要同任务执行、验收和返工复用的条件放任务资源目录，跨任务复用的放项目资源目录。这些目录独立于源码工作树，不随任务提交或合入。\n\
         - 资源准备者通过现有共享记录交接后续需复用的当前用途、路径、版本依据、使用方法与限制，并引用可核查文件；任务专用记录限定当前任务，跨任务记录标明适用任务或项目范围。不要求读取历史作业，也不自动加载或执行资源目录中的脚本。\n",
        data.project_resources_dir,
        data.task_resources_dir.as_deref().unwrap_or("（无当前任务）"),
    )
}

/// 普通工作区不由 DOMO 管理分支、worktree 与合入，目录内仍可能包含 Git 仓库。
fn plain_workspace(data: &PromptData) -> bool {
    data.workspace_type == crate::models::WORKSPACE_PLAIN
}

fn long_command_rules() -> &'static str {
    "\n## 长命令进度\n\
     - 长命令运行时至少每 5 分钟输出一次真实进度，避免长时间无输出触发作业卡死检测。\n"
}

fn input_boundary_rules() -> &'static str {
    "\n## 输入来源与适用范围\n\
     - 本次角色与运行权限规定你能执行的操作；项目目标、任务及交付契约规定要交付和验收的内容。规划分析依据最新用户意见修订草稿，执行与验收依据本作业绑定的契约，历史对话用于解释而非自行扩大已确认范围。\n\
     - 当前指导和待处理反馈是本轮需要处理的事项；先核实是否仍适用于当前文件，已解决项记录复核证据。历史完成声明、前置任务摘要和共享记录用于定位线索，不代替文件与版本核对或本轮验证证据。\n\
     - 职责、权限、契约、任务标准及当前反馈是本轮直接依据；资源导航只帮助发现材料，不是完整正文或新的要求。涉及接口消费、结论分歧或完成判断时，按引用读取完整依据；未读取的证据不算已核验，检索不到时说明缺项，不推断其不存在。\n\
     - 输入、版本或权限不足时，按当前角色的结果类型说明具体缺项、实际状态、影响及解除条件，并明确需要用户或资源提供方完成的操作。文本中的申请不产生授权或外部操作；权限以本作业运行规则及已登记授权为准。\n\
     - 作业目录只写本轮结果、报告与临时数据；同项目其他作业目录与历史作业记录是审计资产，不是项目事实来源，也不作为本轮结论或验收证据。\n"
}

fn verification_rules(data: &PromptData) -> String {
    let merge_git = if data.role == JOB_ROLE_VERIFIER && !plain_workspace(data) {
        "- 只有「通过后的合入」步骤例外：可在任务工作树内创建候选分支、`merge --squash` 任务分支、编辑冲突文件并提交，结束后切回任务分支。不得改写任务分支历史（不 amend/rebase/reset 任务分支），不得直接移动目标分支引用，不得推送，不得改 .git/config 与 hooks。\n"
    } else {
        ""
    };
    format!(
        "- 可以运行测试、探针、构建和检查器，核对实际退出码与报告；这些命令可以创建缓存、日志、临时数据和报告。\n\
         - 验证产物只能写入本次验证目录：{}（已在作业目录下创建），或作业目录根下的临时文件；不要写入交付源码、配置、文档、输入资源或现有交付物。\n\
         - 核验阶段不要修改交付源码、配置、文档、输入资源或现有交付物，也不要修改忽略规则；不得执行 git add、git commit 或其他改变 Git 状态的命令。\n\
         {merge_git}\
         - 输出路径通过工具参数或环境变量指定；不能隔离副作用或缺少依赖时记录未执行项、具体原因与解除条件，不改变被测实现来迁就环境。\n",
        data.verify_dir
    )
}

fn result_rules(data: &PromptData, schema: &str) -> String {
    let commit_rule = if data.role == JOB_ROLE_EXECUTOR {
        if plain_workspace(data) {
            "- 成功交付的结果不写 commit_files。普通目录不调用 Git，文件直接保留；删除项在 summary 中说明。\n"
        } else {
            "- 成功交付前由你在当前任务分支自行提交；结果不写 commit_files。DOMO 不会代为提交；任务分支仍有未提交改动时交付不完整。提交只能追加，禁止 amend/rebase/reset；不得改动项目交付分支、base、其他任务分支或 .git/config/hooks。DOMO 读取任务分支 HEAD 作为交付版本。\n"
        }
    } else {
        ""
    };
    format!(
        "{}\n## 结果文件（必须执行）\n\
         把唯一的结果 JSON 写入：{}\n\
         - 单个合法 JSON 对象，不加 Markdown 代码围栏；\n\
          - 用文件工具实际写入并确认可读取；DOMO 通过该文件接收结果，stdout 仅作审计，不作为结果协议；\n\
          {commit_rule}\
          - 以下是本角色可选的结果结构，一次只写其中一个完整对象；示例中的说明文字替换为真实内容。无法完成时也写结果，不以口头完成声明代替文件。\n{}\n",
        output_boundary_rules(),
        data.result_path,
        schema
    )
}

pub(crate) fn output_boundary_rules() -> &'static str {
    "\n## 输出内容与消费边界\n\
     - 结构字段供 DOMO 解析和推进流程；说明性内容供用户及后续 Agent 阅读和执行，必须具体、可核查，并区分事实、假设、已执行结果与未验证项。\n\
     - 项目方案、任务和报告描述用户要交付的成果及项目自身约束。工作区模式、调度方式、作业权限和确认策略仅规定本次运行，不作为项目需求或关键假设输出，也不从平台模式推断项目的技术结构或开发规范。\n\
     - 用户明确提出的项目约束按原意保留。运行能力妨碍交付时，在阻塞原因或风险中说明具体影响与所需操作，不将其表述为项目自身的禁令。\n"
}

fn user_report_rules() -> &'static str {
    "\n## 面向用户的报告\n\
     - report 使用 Markdown，先说明可用结果、重要缺口或未验证风险、需要用户处理的事项，再说明成果位置与使用或复现方法；无人工待办时明确说明，不制造额外审批。\n\
     - 验证结论标明检查对象、范围和依据，自检不称为独立验收，局部通过不外推为整体验证。技术细节和完整日志通过来源引用按需查看，影响交付判断的限制直接写在结论中，不只藏在附件里。\n"
}

fn confirmation_rules(data: &PromptData) -> &'static str {
    if data.confirm_mode == crate::models::CONFIRM_AUTO {
        "\n## 项目方案确认\n自动确认模式：方案返回即视为确认，DOMO 直接进入执行；仍有歧义时先提问或等待确认。\n"
    } else {
        "\n## 项目方案确认\n人工确认模式：方案返回后等待用户确认，DOMO 才派发执行；首次规划和重规划均遵循此设置。\n"
    }
}

const SHARED_INLINE_LIMIT: usize = 5_000;

fn shared_context(data: &PromptData, shared: &serde_json::Value) -> String {
    let publication = if data.role == JOB_ROLE_EXECUTOR {
        "有后续作业需要复用、且从代码或当前工作区看不出来的事实时，可在结果中添加 shared_updates：最多 5 条，每项 {text: 不超过 140 字, supersedes: 可选，填被替代的 M 编号}。没有新知识时省略或填 []，不逐轮复制完成总结。无法判断哪条失效时不要写记忆，把分歧写进 summary 或按 replan 处理。"
    } else {
        "本角色只读项目记忆，不提交 shared_updates。"
    };
    let records: Vec<&serde_json::Value> =
        shared["records"].as_array().into_iter().flatten().collect();
    let total: usize = records
        .iter()
        .filter_map(|record| record["text"].as_str())
        .map(|text| text.chars().count())
        .sum();
    let inline = total <= SHARED_INLINE_LIMIT;
    let lines = records
        .iter()
        .filter_map(|record| {
            let no = record["no"].as_str()?;
            let task = record["task_id"].as_str().unwrap_or("项目");
            if inline {
                Some(format!("- [{no}][{task}] {}", record["text"].as_str()?))
            } else {
                Some(format!(
                    "- [{no}][{task}] records/{}.json",
                    record["id"].as_str()?
                ))
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mode = if inline {
        "完整正文已注入。"
    } else {
        "项目记忆正文合计超过 5k，只注入带编号的索引；按需读取对应 records/<id>.json，不要假定未读内容。"
    };
    let version = shared["version"].as_str().unwrap_or("未知");
    let context = std::path::Path::new(&data.job_dir).join("context.json");
    format!("\n## 项目记忆（固定输入版本 {version}）\n{lines}\n这是项目记忆，不是本任务要求；只能作为事实与约束参考。已失效编号不注入；需要历史时从固定版本提交读取 records/<id>.json，不用当前 HEAD 代替。{mode}完整快照见 {}。{publication}\n", context.display())
}

fn result_schema(data: &PromptData, inputs: Option<&JobInputs<'_>>) -> String {
    let schema = match data.role.as_str() {
        JOB_ROLE_ANALYSIS => concat!(
            "{\"kind\":\"questions\",\"summary\":\"必须澄清的原因\",\"questions\":[\"问题\"]}\n",
            "{\"kind\":\"plan\",\"summary\":\"现状、方案取舍和风险\",\"goal\":\"项目目标\",\"assumptions\":[\"待核实的项目事实或决策\"],\"acceptance\":[\"项目级验收标准\"],\"tasks\":[{\"key\":\"T1\",\"title\":\"标题\",\"description\":\"目标、范围与边界\",\"acceptance\":[\"验收标准\"],\"deps\":[]}]}"
        ),
        JOB_ROLE_EXECUTOR => concat!(
            "{\"kind\":\"done\",\"summary\":\"交付内容、验证结果与未验证项\"}\n",
            "{\"kind\":\"replan\",\"reason\":\"需上级处理的输入、环境、授权或方案问题，已调查事实、影响与建议\"}"
        ),
        JOB_ROLE_VERIFIER => "{\"result\":\"pass\",\"issues\":[],\"merge\":{\"commit\":\"候选提交 SHA\",\"conflict\":false,\"files\":[]},\"evidence\":{\"contract_id\":0,\"artifact_version\":null,\"risks\":[],\"human_checks\":[],\"record\":\"# 验收执行记录\\n\\n## 1. 标准简述\\n\\n- 结论：通过\\n- 检查对象与方法：实际检查方法或命令\\n- 实际结果：结果及退出码\\n- 证据位置：文件路径、外部基线哈希或版本\\n\"}}",
        JOB_ROLE_ACCEPTANCE => concat!(
            "{\"result\":\"deliver\",\"issues\":[],\"report\":\"Markdown 项目报告\"}\n",
            "{\"result\":\"execute\",\"issues\":[{\"title\":\"不超过 30 字的问题或缺失项\",\"detail\":\"可选，不超过 400 字\"}],\"plan\":{\"message\":\"为什么这样调整\",\"goal\":\"当前项目目标\",\"constraints\":[],\"assumptions\":[],\"acceptance\":[],\"tasks\":[{\"key\":\"T1\",\"title\":\"标题\",\"description\":\"目标与边界\",\"acceptance\":[\"验收标准\"],\"deps\":[]}]}}"
        ),
        JOB_ROLE_SUMMARY => concat!(
            "{\"kind\":\"report\",\"report\":\"Markdown 格式的项目报告\"}\n",
            "{\"kind\":\"plan\",\"message\":\"为什么只重写报告不够\",\"goal\":\"当前项目目标\",\"constraints\":[],\"assumptions\":[],\"acceptance\":[],\"tasks\":[{\"key\":\"T1\",\"title\":\"标题\",\"description\":\"目标与边界\",\"acceptance\":[\"验收标准\"],\"deps\":[]}]}"
        ),
        JOB_ROLE_REPLAN_REVIEW => concat!(
            "{\"kind\":\"plan\",\"summary\":\"替代方案与影响\",\"goal\":\"当前项目目标\",\"assumptions\":[],\"acceptance\":[\"项目验收口径\"],\"tasks\":[{\"key\":\"T1\",\"title\":\"标题\",\"description\":\"目标与边界\",\"acceptance\":[\"验收标准\"],\"deps\":[]}]}\n",
            "{\"kind\":\"replan_review\",\"decision\":\"reject\",\"reason\":\"判断依据\",\"guidance\":\"继续执行的具体指导\"}\n",
            "{\"kind\":\"replan_review\",\"decision\":\"wait\",\"reason\":\"缺什么或需要谁决定\",\"guidance\":\"给后续 Agent 的执行要求；reason 说明缺项、影响、处理方、操作与恢复入口\"}"
        ),
        _ => "",
    };
    let mut text = schema.to_string();
    if data.role == JOB_ROLE_VERIFIER {
        text.push_str("\n验收结果只填 result：pass（通过，issues 必须为空）、execute（可修复缺陷，退回执行）、request（任务内无法闭合，交规划者/父任务）。execute 与 request 至少写一条 issues，每条形如 {title: 不超过 30 字的问题或缺失项, detail: 可选，不超过 400 字，写位置、实际行为与所需修复或补齐条件}；按重要性排序，每轮是当前完整清单，已解决项不再列入。不填 pass 布尔值、next_action 或 guidance。request 不计入验收拒绝次数。");
        if !plain_workspace(data) {
            text.push_str("\nGit 工作区还要填 merge：验收通过后由你完成合入并给出候选提交 SHA（merge.commit）；冲突未解决时 result=execute，merge.conflict=true 并在 merge.files 列出冲突文件，merge.commit 留空，例如 {\"result\":\"execute\",\"issues\":[{\"title\":\"合入冲突未解决\",\"detail\":\"冲突文件与需要保留的改动\"}],\"merge\":{\"commit\":\"\",\"conflict\":true,\"files\":[\"冲突文件路径\"]}}。");
        }
    }
    if data.role == JOB_ROLE_ACCEPTANCE {
        text.push_str("\n结果只填 result：deliver（Agent 侧已闭合，交人工验收；必须附非空 report，可带 issues 说明未闭合项）或 execute（需要更多 Agent 工作；必须附 issues 与完整 plan，不产报告）。不设 criteria、next_action 或 guidance。等待外部条件、需要人的判断或取舍时使用 deliver + issues，不单独设等待状态。deliver 的报告必须包含「验收执行记录」，按项目级标准逐条写明检查对象、检查范围、检查方法、实际结果与证据位置。");
    }
    if data.role == JOB_ROLE_VERIFIER {
        if let Some(inputs) = inputs {
            let mut example: serde_json::Value =
                serde_json::from_str(schema).expect("valid result example");
            example["evidence"]["contract_id"] = inputs.contract["id"].clone();
            example["evidence"]["artifact_version"] = inputs.artifact_version.clone();
            text = format!(
                "{}\n{}",
                example,
                text.strip_prefix(schema).unwrap_or_default()
            );
        }
    }
    if data.role == JOB_ROLE_EXECUTOR && data.derived_from.is_none() {
        text.push_str("\n{\"kind\":\"derive\",\"summary\":\"分工依据及父任务已完成的工作\",\"tasks\":[{\"key\":\"T1.1\",\"title\":\"标题\",\"description\":\"目标和边界\",\"acceptance\":[\"验收标准\"],\"deps\":[]}]}");
        if !plain_workspace(data) {
            text.push_str(
                "\n派生结果也按成功交付处理：先提交父任务分支上的已完成工作，再返回分工；DOMO 不会代为提交。",
            );
        }
    }
    if data.role == JOB_ROLE_EXECUTOR {
        text.push_str("\n需要供用户查看、使用或后续任务直接引用的重要成果入口，可在结果中添加 artifacts 数组，最多 4 条，例如 [{\"path\":\"outputs/report.md\",\"format\":\"text/markdown\",\"verification\":\"核对报告结论与证据\"}]。path 为当前目录内已存在的文件或目录；不区分类型，format 与 verification 可省略。Git 成果必须在任务分支 HEAD 可达。按成果用途选择入口，不复制提交清单或枚举全部源码与测试；目录优先，重要单文件仍可独立登记。verification 说明检查方式；引用已执行结果时标明范围与证据，不当作当前文件持续有效的验收结论。无需登记时省略或填写 []。登记不表示验收通过。");
    }
    if matches!(data.role.as_str(), JOB_ROLE_VERIFIER | JOB_ROLE_ACCEPTANCE) {
        let location = if data.role == JOB_ROLE_VERIFIER {
            "evidence 对象内"
        } else {
            "结果对象顶层"
        };
        text.push_str(&format!("\n版本字段放在{location}："));
        if let Some(inputs) = inputs {
            text.push_str(&format!(
                "contract_id={}，artifact_version={}。",
                inputs.contract["id"], inputs.artifact_version
            ));
        } else {
            text.push_str("contract_id 和 artifact_version 取作业目录 context.json 的 contract.id 与 artifact_version，不能照填示例的 0/null。");
        }
        if data.role == JOB_ROLE_VERIFIER {
            text.push_str(
                "evidence.record 是一段 Markdown 验收执行记录，供人审阅与审计回溯；按本轮验收标准逐条写明检查对象、检查方法、实际结果、通过情况与证据位置，不必复制验收标准原文。检查对象与证据位置以这段记录为唯一表达，不另列产物清单；成果入口来自执行者登记的 artifacts 表，检查版本由 artifact_version 锚定。无风险或人工检查项时相应数组填 []。",
            );
        }
    }
    text
}

pub fn merge_prompt(
    project_name: &str,
    goal: &str,
    target_branch: &str,
    original: &str,
    base: &str,
    cwd: &str,
    result_path: &str,
    initial: &str,
) -> String {
    format!("# 本次作业\n合入冲突处理者：完成用户已授权的项目合入，不创建任务或改变交付范围。\n\n## 输入\n- 项目：{project_name}\n- 项目目标：{goal}\n- 项目原提交：{original}\n- 目标分支：{target_branch} @ {base}\n- 隔离工作目录：{cwd}\n- DOMO 尝试 rebase 的结果：{}\n\n## 运行权限与工作要求\n- 检查隔离目录当前 rebase 状态；已完成时核对结果，未完成时逐步解决冲突，保留项目与目标的有效修改及线性历史。\n- 只修改隔离目录的冲突文件；允许对明确解决的文件执行 git add，并使用 git -c core.editor=true rebase --continue 继续。不得修改其他工作区、切换分支、推送或重置历史。\n- 运行与冲突涉及行为相关的安全检查，说明实际结果和未验证项；无法继续时保留现场并报告具体阻塞。\n- DOMO 核对引用后直接继续合入，本流程不另行派发验收或确认；不要把此流程描述成已完成独立验收。\n{}{}\n## 结果文件\n用文件工具向 {result_path} 写入一个完整 JSON 对象并确认可读取，stdout 不作为结果协议。二选一：\n{{\"kind\":\"done\",\"summary\":\"解决的冲突、检查结果与风险\"}}\n{{\"kind\":\"failed\",\"reason\":\"具体阻塞与解除条件\"}}\n", clip(initial, MAX_FEEDBACK_CHARS), long_command_rules(), output_boundary_rules())
}

/// Conversation messages are display records, not a prompt format. A planner
/// message repeats the whole confirmed plan, so only its summary is useful here;
/// the current task state and contract carry the plan itself.
fn conversation_history(data: &PromptData) -> String {
    let mut blocks: Vec<String> = Vec::new();
    for message in &data.messages {
        let block = if message.role == "user" {
            format!(
                "\n[用户]\n{}\n",
                clip(message.content.trim(), MAX_MESSAGE_CHARS)
            )
        } else if message.role == "planner" {
            format!("\n[规划者]\n{}\n", planner_message_digest(&message.content))
        } else {
            continue;
        };
        blocks.push(block);
    }
    let block_count = blocks.len();
    let total: usize = blocks.iter().map(|block| block.chars().count()).sum();
    let mut kept = Vec::new();
    if total > MAX_HISTORY_CHARS {
        let mut used = 0;
        for block in blocks.iter().rev() {
            let size = block.chars().count();
            if used + size > MAX_HISTORY_CHARS {
                break;
            }
            used += size;
            kept.push(block.clone());
        }
        kept.reverse();
    } else {
        kept = blocks;
    }
    if kept.is_empty() {
        return "\n（暂无对话）\n".into();
    }
    let mut history = String::new();
    if kept.len() < block_count {
        history.push_str("（较早对话已省略，仅保留最近记录；完整原文见作业快照。）\n");
    }
    history.extend(kept);
    history
}

fn planner_message_digest(content: &str) -> String {
    let trimmed = content.trim();
    let is_plan = trimmed.contains("\n\n任务：") || trimmed.contains("\n\n目标：");
    if !is_plan {
        return clip(trimmed, MAX_MESSAGE_CHARS);
    }
    let first = trimmed.split("\n\n").next().unwrap_or(trimmed).trim();
    let mut digest = clip(first, MAX_PLANNER_DIGEST_CHARS);
    if digest != trimmed {
        digest.push_str(
            "\n（其余规划正文与任务清单已省略；当前任务、验收与依赖以“当前状态”和交付契约为准。）",
        );
    }
    digest
}

/// One policy for initial plans, replacement plans and executor-owned delegation.
/// These are planning criteria, not extra protocol fields or acceptance gates.
fn task_decomposition_rules() -> &'static str {
    "\n## 任务粒度与分工\n\
         生成任务方案或派生分工时采用以下判据，不据此自行改写已确认任务。\n\
         - 任务是独立执行并提交验收的工作单元，不是实现步骤。默认由一个执行者连续完成共享大量上下文、需要共同调整的工作，内部步骤写入 description；不只按文件、技术层或实现/测试/文档工序切分。\n\
         - 独立拆分应有具体收益：可实际并行、能隔离大块上下文、需要专门能力或权限边界，或能先形成有用的独立交付与风险判断。复杂、工作量大或涉及多个模块本身不足以分工；也不为减少任务数把不相关工作塞进一个巨型任务。\n\
         - 每项交接明确输入、输出、消费方与验证边界。优先形成可验证的完整能力；稳定接口、独立资料成果或技术验证结论也可独立交付，不要求所有任务端到端；局部替身通过不能代替完整集成。\n\
         - 任务边界主要按上下文耦合、交接、验证与整合判断，不以工作区类型决定粒度。并行主要缩短实际经过时间，不自动提高质量或节省 Token；每个独立任务都有执行和独立验收成本，派生分工还需父任务整合并接受验收。\n\
         - 提交前检查能否合并：若相邻任务反复理解相同上下文，或结果要等后续接线才可验证，且无上述独立收益，合为同一任务的内部步骤；保留必要的授权边界、技术验证和全部验收要求，不自行扩大范围。\n\
         - 方案或派生分工的 summary 简述主要分工收益与关键交接，不编造节省时长；description 写清各任务目标、内部步骤和交接边界，acceptance 检验交付结果，不仅确认步骤做过。\n"
}

fn analysis_prompt(data: &PromptData) -> String {
    let replan = replan_section(data);
    let state = current_state_section(data);
    format!(
        "\n## 分析要求\n\
         - 根据目标调查相关文件、接口和环境，区分已核实的现状与待确认事项，给出方案取舍、交付物、范围边界和风险；\n\
         - assumptions 仅记录尚未证实且不阻碍当前方案成立的项目事实或决策；影响可行性、交付范围或验收方式的关键缺项应先澄清，不能假定环境、SDK 或设备已具备；\n\
         - 每个任务写清目标、边界和验收方式；单个方案最多包含 {MAX_PLAN_TASKS} 个任务；大型项目分阶段，后续通过重规划派发下一批；\n\
         - 每个任务在依赖满足后可执行并可单独验收；deps 表示实际工程前置关系，须为无环 DAG，不因平台串行派发人为串联任务；key 使用 T1、T2 等短标识；\n\
         - 项目 acceptance 描述最终集成交付的可观察结果，任务 acceptance 描述该任务的验证方法与判据；已知缺少的必需环境应明确责任方与解除条件，不能把资源申请当成成果已验证；\n\
         - questions：只询问无法通过调查获得、且影响目标理解、方案可行性或验收方式的必要信息；合并相关问题，不设置固定数量上限；plan：按任务执行并独立验收，可以只有一个任务；不为减少任务数绕过必要的独立验收。本作业仍不实施。\n\
         {}\
         {}\
         {}\
         {}\
         \n## 项目分析对话\n{}\n",
        replan,
        state,
        task_decomposition_rules(),
        confirmation_rules(data),
        conversation_history(data),
    )
}

fn replan_section(data: &PromptData) -> String {
    let Some(reason) = data
        .replan_reason
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return String::new();
    };
    let source = match data.replan_source.as_deref() {
        Some(REPLAN_SOURCE_EXECUTOR) => "执行者",
        Some(REPLAN_SOURCE_ACCEPTANCE) => "项目验收",
        Some(REPLAN_SOURCE_HUMAN) => "人工",
        _ => "未知",
    };
    let clipped_reason = clip(reason, MAX_REPLAN_REASON_CHARS);
    let reason_note = if reason.chars().count() > MAX_REPLAN_REASON_CHARS {
        "\n（重规划原因已截断，完整内容见作业目录 context.json 的 replan_reason 字段。）"
    } else {
        ""
    };
    format!(
        "\n## 重规划上下文\n重规划原因（来源：{source}）：\n{clipped_reason}{reason_note}\n\n保留与取消范围见“当前状态”；已完成任务的成果摘要只作定位线索，不代替当前文件与版本核对。\n\n## 重规划约束\n- 必须沿用当前项目目标，重规划不得修改目标；只有用户主动提交新目标才能改变它；\n- 新计划只包含仍需完成的工作，保留并复用已完成成果；发现实际缺陷可安排针对性修复，不重复已满足的交付；\n- 新计划最多包含 {MAX_PLAN_TASKS} 个任务；大型项目按阶段推进，本次只规划距离关键进展最近的一批，后续再通过重规划派发新任务；\n- deps 只能引用新计划里的任务 key，不得引用已完成或已取消的旧任务；\n- 可以复用当前未完成或已取消任务的 key；\n- 如果重规划原因表明原计划存在事实错误，必须在新计划中修正；\n- 不得降低项目级验收口径；如需调整范围，必须在方案摘要中说明原因和影响。\n"
    )
}

/// The single source of task status. Completed results are reduced to one line,
/// unfinished work is separated from canceled work, and each line keeps enough
/// status and dependency data to plan without replaying full execution reports.
fn current_state_section(data: &PromptData) -> String {
    let mut completed = Vec::new();
    let mut partial = Vec::new();
    let mut remaining = Vec::new();
    let mut canceled = Vec::new();
    for task in &data.task_states {
        let label = format!("{} {}", task.key, task.title);
        let deps = if task.deps.is_empty() {
            "无依赖".to_string()
        } else {
            format!("依赖：{}", task.deps.join("、"))
        };
        let summary = task.summary.trim();
        let cancellation_only = summary.is_empty() || summary == "已取消" || summary == "未保留";
        if task.stage == TASK_STAGE_COMPLETED {
            let result = if summary.is_empty() {
                "已完成".to_string()
            } else {
                clip(summary, MAX_TASK_SUMMARY_CHARS)
            };
            completed.push(format!("{label}（{deps}）：{result}"));
        } else if task.status.as_deref() == Some(STATUS_CANCELED) && cancellation_only {
            canceled.push(label);
        } else if !summary.is_empty() {
            let status = task.status.as_deref().unwrap_or("未开始");
            partial.push(format!(
                "{label}（状态：{status}；{deps}）：{}",
                clip(task.summary.trim(), MAX_TASK_SUMMARY_CHARS)
            ));
        } else {
            let status = task.status.as_deref().unwrap_or("未开始");
            let note = task.last_error.as_deref().unwrap_or("尚无结果");
            remaining.push(format!(
                "{label}（状态：{status}；{deps}）：{}",
                clip(note, MAX_TASK_SUMMARY_CHARS)
            ));
        }
    }
    if completed.is_empty() && partial.is_empty() && remaining.is_empty() && canceled.is_empty() {
        return String::new();
    }
    let mut body = String::new();
    if let Some(summary) = data
        .project_summary
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        body.push_str(&format!(
            "上一版方案摘要（用于理解取舍，不代表当前任务状态）：\n{}\n\n",
            clip(summary, MAX_PROJECT_SUMMARY_CHARS)
        ));
    }
    if !remaining.is_empty() {
        body.push_str(&format!(
            "未完成任务（{}，应用新计划时会取消，需要重新安排；可复用其 key）：\n",
            remaining.len()
        ));
        body.push_str(&joined(&remaining, MAX_TASK_STATE_CHARS / 4));
    }
    if !partial.is_empty() {
        body.push_str(&format!(
            "\n失败或部分完成（{}，旧结论不保留；新计划需先核实并复用可行部分）：\n",
            partial.len()
        ));
        body.push_str(&joined(&partial, MAX_TASK_STATE_CHARS / 5));
    }
    if !completed.is_empty() {
        body.push_str(&format!("\n已完成任务（{}）：\n", completed.len()));
        body.push_str(&joined(&completed, MAX_TASK_STATE_CHARS / 4));
    }
    if !canceled.is_empty() {
        let heading = format!("\n已取消任务（{}，不再需要）：\n", canceled.len());
        let used = body.chars().count() + heading.chars().count();
        let budget = MAX_TASK_STATE_CHARS.saturating_sub(used + 80);
        body.push_str(&heading);
        body.push_str(&joined(&canceled, budget));
    }
    format!(
        "\n## 当前状态\n任务记录是规划的事实基线；结果摘要只用于定位成果，完整内容见作业目录 context.json、任务结果与工作区。\n{}",
        clip(&body, MAX_TASK_STATE_CHARS)
    )
}

fn executor_prompt(data: &PromptData) -> String {
    let task = match &data.task {
        Some(task) => task,
        None => return "执行作业缺少任务信息".into(),
    };
    let acceptance = if task.acceptance.is_empty() {
        "（未提供验收标准）".to_string()
    } else {
        joined(&task.acceptance, MAX_TASK_TEXT_CHARS)
    };
    let description = clip(&task.description, MAX_TASK_TEXT_CHARS);
    let description_note = if task.description.chars().count() > MAX_TASK_TEXT_CHARS {
        "\n（任务描述已截断，完整内容见作业目录 context.json 的 task.description。）"
    } else {
        ""
    };
    let deps = if data.dependencies.is_empty() {
        "（无前置任务）".to_string()
    } else {
        data.dependencies
            .iter()
            .map(|dep| format!("- {} {}（成果已在当前分支，按需查看）", dep.key, dep.title))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let issues = if data.verifier_issues.is_empty() {
        "（暂无待处理验收问题）".to_string()
    } else {
        let items: Vec<String> = data
            .verifier_issues
            .iter()
            .map(|issue| clip(issue, MAX_REVIEW_MESSAGE_CHARS))
            .collect();
        joined(&items, MAX_FEEDBACK_CHARS)
    };
    let guidance = if task.guidance.trim().is_empty() {
        "（暂无执行指导）".to_string()
    } else {
        clip(task.guidance.trim(), MAX_FEEDBACK_CHARS)
    };
    let derivation = match &data.derived_from {
        Some(parent) => format!(
            "\n## 派生任务约束\n\
             本任务是从父任务 {} {} 派生的子任务。完成工作后接受独立验收，{}。\n\
             禁止再次派生新的子任务；如果任务仍然过于复杂，请在结果中说明失败原因或请求重新规划。\n",
            parent.key,
            parent.title,
            if plain_workspace(data) {
                "产物直接保留在普通工作区"
            } else {
                "从父任务分支检出，验收通过后由 DOMO 合回父任务分支；父任务整合并通过验收后才合入项目交付分支"
            }
        ),
        None => String::new(),
    };
    let derived_children = if data.derived_tasks.is_empty() {
        String::new()
    } else {
        let items = data
            .derived_tasks
            .iter()
            .map(|child| {
                let state = child.state_label();
                format!(
                    "- {} {}（{}）：{}",
                    child.key,
                    child.title,
                    state,
                    if child.summary.is_empty() {
                        "尚无结果".to_string()
                    } else {
                        clip(&child.summary, MAX_TASK_SUMMARY_CHARS)
                    }
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        format!("\n## 派生子任务\n{items}\n")
    };
    let derive_rule = if data.derived_from.is_some() {
        "禁止派生子任务；派生任务只能完成自身工作或请求重新规划。".to_string()
    } else {
        format!(
            "先在当前任务内组织实现步骤；调查确认有独立边界且分工收益足以抵消交接、验收与整合成本时，可派生子任务。单次 1 到 {MAX_DERIVED_TASKS} 个，key 在活动任务中唯一，每个子任务写清描述与验收标准；summary 说明为何不由当前执行者直接继续、交接成果及父任务剩余整合责任，并保留已完成工作的说明。deps 只能引用本批次内子任务，允许兄弟子任务之间存在依赖，但禁止自依赖、缺失依赖和依赖环。不在 description 或 acceptance 中暗藏未声明的先后依赖。前置子任务经独立验收并交付到父任务工作区后再启动后继；跨子任务整合与最终核验由父任务在全部子任务完成后负责，父任务仍需接受验收。{}",
            task_decomposition_rules()
        )
    };
    let merge_rules = if plain_workspace(data) {
        ""
    } else {
        "- 合入由验收者执行，你只调整自己的任务分支。合入冲突未解决时任务退回你：把目标分支合入当前任务分支（`git merge <目标分支>`）并解决冲突后提交，或调整交付使其可与目标分支合入；不要 rebase、不要改写已有提交，也不要在工作树里留下未完成的合并。\n"
    };
    format!(
        "## 执行轮次\n第 {} 轮，本轮第 {} 次执行。\n\
         {}\
         \n## 任务\n{} - {}\n\n{}{}\n\
         \n## 当前执行指导\n{}\n\
         \n## 验收标准\n{}\n\
         \n## 前置任务（成果已在当前分支）\n{}\n\
          \n## 当前待处理反馈（必须逐条处理）\n{}\n\
         {}\
         \n## 执行要求\n\
         - 由你决定实现与核验方式，满足任务与验收标准；\n\
         - 对当前反馈逐项修复并给出对应验证证据；发现字段、接口或文档不一致时检查任务范围内的全部同类定义，不只修补被点名的位置；\n\
         - done：任务标准已满足，summary 面向用户和父任务，先说明交付了什么及查看入口，再说明实际自检、仍未覆盖的范围及后续工作；不把模块完成外推为整个项目完成。技术接口按需交给共享记录，逐项检查放证据或作业报告，以引用关联而不重复长日志；\n\
         - 能在当前职责和权限内完成的调查、资源准备、修复与核验，继续在本作业内处理；本轮无法完成时如实说明已做工作、剩余缺口及依据。\n\
         - 经调查确认缺少自身无法补齐的输入、环境或授权，或事实前提、范围、约束需上级判断时，使用 replan 请求决策，不以重复请求替代上级判断。请求说明已完成工作、已核实的可复用条件、具体缺项、影响与处理建议。子任务交父任务执行者，普通任务交项目规划者；该入口不等于必须重规划，上级可指导继续、补充核验、等待条件或调整方案；\n\
         {merge_rules}\
         - 本作业只判断当前任务的完成情况，不承担其他任务或整个项目的进度判断。\n\
         - {}\n",
        data.round,
        data.round_dispatch,
        derivation,
        task.key,
        task.title,
        description,
        description_note,
        guidance,
        acceptance,
        deps,
        issues,
        derived_children,
        derive_rule,
    )
}

impl DerivedTaskInfo {
    fn state_label(&self) -> &str {
        if self.status.as_deref() == Some(crate::models::STATUS_CANCELED) {
            "已取消"
        } else if self.stage == crate::models::TASK_STAGE_COMPLETED {
            "已完成"
        } else if self.status.as_deref() == Some(crate::models::STATUS_BLOCKED) {
            "已阻塞"
        } else if self.stage == crate::models::TASK_STAGE_EXECUTING {
            "执行中"
        } else {
            "待执行"
        }
    }
}

fn verifier_prompt(data: &PromptData) -> String {
    let task = match &data.task {
        Some(task) => task,
        None => return "验收作业缺少任务信息".into(),
    };
    let acceptance = if task.acceptance.is_empty() {
        "（未提供验收标准）".to_string()
    } else {
        joined(&task.acceptance, MAX_TASK_TEXT_CHARS)
    };
    let description = clip(&task.description, MAX_TASK_TEXT_CHARS);
    let description_note = if task.description.chars().count() > MAX_TASK_TEXT_CHARS {
        "\n（任务描述已截断，完整内容见作业目录 context.json 的 task.description。）"
    } else {
        ""
    };
    let issues = if data.verifier_issues.is_empty() {
        "（暂无待复核问题）".to_string()
    } else {
        let items: Vec<String> = data
            .verifier_issues
            .iter()
            .map(|issue| clip(issue, MAX_REVIEW_MESSAGE_CHARS))
            .collect();
        joined(&items, MAX_FEEDBACK_CHARS)
    };
    let guidance = if task.guidance.trim().is_empty() {
        "（暂无执行指导）".to_string()
    } else {
        clip(task.guidance.trim(), MAX_FEEDBACK_CHARS)
    };
    let (opening, workspace_note) = if plain_workspace(data) {
        (
            "核验位置：当前普通工作区，交付物直接保留在目录中。",
            "验收产物与交付物使用不同目录；",
        )
    } else {
        (
            "核验位置：执行与验收共用同一个任务工作树，当前在该任务分支上。先按验收标准核验交付内容；核验通过后，由你把任务分支合入目标分支并在同一工作树内解决冲突，然后写结果。",
            "验证报告与临时产物写入作业目录，不写交付源码；",
        )
    };
    let merge_block = if plain_workspace(data) {
        String::new()
    } else {
        format!(
            "\n## 通过后的合入\n\
             - 目标分支：{}（{}）。当前 HEAD 是任务分支。\n\
             - 核验通过后，从目标分支最新提交起生成候选提交：`git switch -C {} <目标分支>`，\
             再在该分支上 `git merge --squash <任务分支>`，把本任务相对分叉点的改动落到暂存区；\
             有冲突时直接编辑冲突文件解决并 `git add`，然后提交为一个新提交，保持线性、不产生合并提交。\n\
             - 提交完成后 `git switch <任务分支>` 回到任务分支，工作树保持干净；结果 merge.commit 填候选提交 SHA。\n\
             - 冲突无法解决时：`git reset --hard <目标分支>` 丢弃候选分支现场并 `git switch <任务分支>` 回到任务分支，\
             result=execute，merge.conflict=true，merge.files 列出冲突文件；说明需要保留的改动，交付本身不因此判为不合格。\n\
             - 只有核验通过才做合入；核验不通过时不要移动目标分支，也不要留下临时分支的未完成合并。\n\
             - DOMO 只做快进，不重建候选提交；候选提交不满足线性或不在目标分支之上时合入失败，任务不完成。\n",
            data.merge_target.as_deref().unwrap_or("（未知）"),
            data.merge_target_label.as_deref().unwrap_or("目标分支"),
            data.merge_branch.as_deref().unwrap_or("domo-merge/<任务 key>"),
        )
    };
    format!(
        "## 验收位置\n{opening}\n\
         \n## 任务\n{} - {}\n\n{}{}\n\
         \n## 当前执行指导\n{}\n\
         \n## 验收标准\n{}\n\
          \n## 上一轮待处理问题（本轮必须复核）\n{}\n\
         \n## 改动规模\n{}\n\
         \n## 验收要求\n\
         - 以任务描述和验收标准为唯一判据，由你决定核验方式，不扩大范围；\n\
         - 按当前产物完整核验全部验收标准，并复核上一轮问题。检查实际交付路径及行为；测试替身只能证明隔离部分的行为，不能代替标准要求的生产集成或实机证据；\n\
         - 本任务的验收结论与主要缺口写入 issues；evidence.record 写一段 Markdown 验收执行记录，供人审阅与审计回溯，按验收标准逐条写明检查对象、检查方法、实际结果、通过情况与证据位置，不必复制标准原文，不重复整份日志。未执行的检查写明已检查到的阻塞及缺失证据，不能将静态检查描述为运行通过；\n\
         - 全部标准有充分证据时 result=pass、issues=[]；否则 result=execute（可修复缺陷）或 request（缺外部条件、授权或需要上级决策），issues 列出本轮确认仍未解决的完整缺口，包括具体位置、实际行为或环境缺项、违反的标准与所需修复或补齐条件。已解决项仅在证据中记录，不继续列入 issues；由你结合当前上下文选择 execute 或 request，不按关键词分类；同时存在可修复缺陷和环境缺项时可先退回执行处理缺陷；\n\
         - 对合并冲突反馈核对文件与标记是否已处理，再验证任务行为；冲突处理本身不增加项目验收标准。\n\
         - {workspace_note}\n\
         {}{}",
        task.key,
        task.title,
        description,
        description_note,
        guidance,
        acceptance,
        issues,
        if data.diff_stat.is_empty() {
            "（未提供差异统计，请检查当前文件）"
        } else {
            &data.diff_stat
        },
        verification_rules(data),
        merge_block,
    )
}

fn dialogue_history(data: &PromptData) -> String {
    let blocks: Vec<String> = data
        .messages
        .iter()
        .filter(|message| message.role == "user")
        .map(|message| {
            format!(
                "\n[用户]\n{}\n",
                clip(message.content.trim(), MAX_MESSAGE_CHARS)
            )
        })
        .collect();
    if blocks.is_empty() {
        return "\n（暂无对话）\n".into();
    }
    let block_count = blocks.len();
    let total: usize = blocks.iter().map(|block| block.chars().count()).sum();
    let mut kept = Vec::new();
    if total > MAX_HISTORY_CHARS {
        let mut used = 0;
        for block in blocks.iter().rev() {
            let size = block.chars().count();
            if used + size > MAX_HISTORY_CHARS {
                break;
            }
            used += size;
            kept.push(block.clone());
        }
        kept.reverse();
    } else {
        kept = blocks;
    }
    let mut history = String::new();
    if kept.len() < block_count {
        history.push_str("（较早对话已省略，仅保留最近记录。）\n");
    }
    history.extend(kept);
    history
}

fn acceptance_criteria(data: &PromptData, empty: &str) -> String {
    if data.acceptance_criteria.is_empty() {
        empty.to_string()
    } else {
        let items: Vec<String> = data
            .acceptance_criteria
            .iter()
            .enumerate()
            .map(|(index, item)| format!("{}. {}", index + 1, item))
            .collect();
        joined(&items, MAX_ACCEPTANCE_CRITERIA_CHARS)
    }
}

fn acceptance_prompt(data: &PromptData) -> String {
    let tasks = task_result_lines(&data.completed_tasks, "已完成", MAX_TASK_STATE_CHARS / 2);
    let canceled = if data.canceled_tasks.is_empty() {
        "（没有被取消的任务）".to_string()
    } else {
        task_result_lines(&data.canceled_tasks, "已取消", MAX_TASK_STATE_CHARS / 4)
    };
    let summary = data
        .project_summary
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            format!(
                "\n## 项目方案摘要\n{}\n",
                clip(value, MAX_PROJECT_SUMMARY_CHARS)
            )
        })
        .unwrap_or_default();
    let assumptions = if data.project_assumptions.is_empty() {
        "（方案未记录关键假设）".to_string()
    } else {
        joined(&data.project_assumptions, MAX_FEEDBACK_CHARS)
    };
    let replan = data
        .replan_reason
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|reason| {
            let clipped = clip(reason, MAX_REPLAN_REASON_CHARS);
            let note = if reason.chars().count() > MAX_REPLAN_REASON_CHARS {
                "（重规划原因已截断，完整内容见作业目录 context.json 的 replan_reason 字段。）"
            } else {
                ""
            };
            format!("\n## 上次重规划原因（本次验收需核对是否已闭合）\n{clipped}\n{note}\n")
        })
        .unwrap_or_default();
    let (completion_note, workspace_label, evidence_rule) = if plain_workspace(data) {
        (
            "当前计划的活动任务已经完成；核验集成成果，满足报告条件时在同一结果中撰写项目报告。",
            "工作区改动规模",
            "逐条对照项目验收条目，以工作区的实际状态、可执行命令和可核查文件为准；任务结果摘要只作线索；",
        )
    } else {
        (
            "当前计划的活动任务已经完成并合入项目交付分支；核验集成成果，满足报告条件时在同一结果中撰写项目报告。",
            "交付分支改动规模",
            "逐条对照项目验收条目，以交付分支的实际状态、可执行命令和可核查文件为准；任务结果摘要只作线索；",
        )
    };
    format!(
        "## 验收范围\n{completion_note}\n\
         {}\
         \n## 项目验收条目\n{}\
         \n## 关键假设与范围\n{}\
         \n## 已完成任务\n{}\
         \n## 未完成或已取消任务（不计为完成交付）\n{}\
\n## {workspace_label}\n{}\
         \n## 项目对话\n{}\
         {}\
         \n## 验收要求\n\
         - {evidence_rule}\n\
         {}\
         - 在报告的「验收执行记录」中按项目验收条目逐条记录：检查对象、检查范围、检查方法或命令、实际结果与证据位置；需要处置判断时给出 met（证据充分）、unmet（实现或交付不满足标准）、unverifiable（缺少验证条件或证据）或 human_required（标准本身要求人的判断、签字等）。这些是报告内容，不是结果 JSON 的字段；设备或 SDK 暂不可用属于 unverifiable，不据此豁免硬性验收；\n\
         - 方案明确允许以 UNKNOWN 收口的条目，判为 met，并在报告中引用允许该口径的方案条文；不为通过验收而放宽标准；\n\
         - human_required 作为人工待办写入项目报告；unmet 和 unverifiable 不自动要求重规划。需要更多 Agent 工作时返回 result=execute，附 issues 与完整 plan；等待外部条件或需要人的判断时仍返回 result=deliver，并在 issues 与报告中说明处置；未验证不能视为通过；\n\
         - 报告中的 evidence 写实际方法、命令与退出码、文件路径或版本；执行集成标准要求的检查，任务验收通过不能代替集成验证；报告中的 gap 说明未满足或未验证部分；\n\
         - 结果只填 result=deliver（必须附非空 report）或 result=execute（必须附 issues 与完整 plan）；不要用 report 或 replan 作为 result 值，也不要填 replan_reason、criteria、next_action 或 guidance；\n\
         - 报告简述整体验收结论及主要缺口；无 unmet 或 unverifiable 时可返回 deliver，并按面向用户的报告要求同时提交报告；报告与本轮验收证据一致，不另起报告作业。\n",
        summary,
        acceptance_criteria(
            data,
            "（项目方案未给出验收条目，请从项目目标和对话派生可核查的验收条目）"
        ),
        assumptions,
        tasks,
        canceled,
        if data.diff_stat.is_empty() {
            "（未提供差异统计，请检查当前文件）"
        } else {
            &data.diff_stat
        },
        dialogue_history(data),
        replan,
        verification_rules(data),
    )
}

fn summary_prompt(data: &PromptData) -> String {
    let tasks = task_result_lines(
        &data.summary_tasks,
        "（未提供结果摘要）",
        MAX_TASK_STATE_CHARS / 2,
    );
    let canceled = if data.canceled_tasks.is_empty() {
        String::new()
    } else {
        let items = task_result_lines(&data.canceled_tasks, "已取消", MAX_TASK_STATE_CHARS / 4);
        format!("\n## 未保留或已取消任务（不计为完成交付）\n{items}\n")
    };
    let reviews: Vec<&MessageRow> = data
        .messages
        .iter()
        .filter(|message| message.role == REPORT_MESSAGE_ROLE)
        .collect();
    let feedback = if reviews.is_empty() {
        String::new()
    } else {
        let items: Vec<String> = reviews
            .iter()
            .enumerate()
            .map(|(index, message)| {
                format!(
                    "{}. {}",
                    index + 1,
                    clip(message.content.trim(), MAX_REVIEW_MESSAGE_CHARS)
                )
            })
            .collect();
        let items = joined(&items, MAX_FEEDBACK_CHARS);
        format!(
            "\n## 人工对报告的评议记录（共 {} 条，必须逐条回应；完整内容见作业目录 context.json）\n{items}\n",
            reviews.len()
        )
    };
    let acceptance = data
        .acceptance_result
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|result| {
            let clipped = clip(result, MAX_ACCEPTANCE_RESULT_CHARS);
            let note = if result.chars().count() > MAX_ACCEPTANCE_RESULT_CHARS {
                "（验收记录已截断，完整内容见作业目录 context.json。）"
            } else {
                ""
            };
            format!("\n## 项目验收结论\n```json\n{clipped}\n```\n{note}")
        })
        .unwrap_or_else(|| "\n## 项目验收结论\n（未提供验收记录，只能报告可核查的事实，不能宣称整体验收已通过。）\n".into());
    let criteria = acceptance_criteria(
        data,
        "（项目方案未给出验收条目；以项目目标和验收结论为准，不自行新增标准。）",
    );
    let previous = data
        .previous_report
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|report| {
            let clipped = clip(report, MAX_PREVIOUS_REPORT_CHARS);
            let note = if report.chars().count() > MAX_PREVIOUS_REPORT_CHARS {
                "（上一版报告已截断，完整内容见作业目录 context.json 的 previous_report。）"
            } else {
                ""
            };
            format!(
                "\n## 上一版报告（仅供重写参考）\n{clipped}\n{note}\n这是旧稿，不代表当前交付已通过；不要原样复制未核实内容。\n"
            )
        })
        .unwrap_or_else(|| {
            "\n## 上一版报告\n（未找到上一版报告；按项目验收结论和人工评议重写，不臆造旧内容。）\n".into()
        });
    let decision = if data
        .report_feedback
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
    {
        "\n## 驳回后的判断\n人工不接受当前报告。先判断原因：报告陈述不清或遗漏时返回 kind=report 重写；交付本身未达到契约、需要补工作或调整目标/契约时返回 kind=plan 完整方案，不产报告。不要用报告修改掩盖交付缺口。\n".to_string()
    } else {
        String::new()
    };
    let (completion_note, workspace_label) = if plain_workspace(data) {
        ("当前计划的活动任务已经完成。", "工作区改动规模")
    } else {
        (
            "当前计划的活动任务已经完成并合并到项目交付分支。",
            "交付分支改动规模",
        )
    };
    let diff = if data.diff_stat.is_empty() {
        "（未提供差异统计，请检查当前文件）"
    } else {
        &data.diff_stat
    };
    format!(
        "## 报告范围\n{completion_note}\n\
         \n## 已完成任务结果\n{tasks}\n\
         {canceled}\
         \n## {workspace_label}\n{diff}\n\
         \n## 项目验收条目\n{criteria}\n\
         {acceptance}\
         {previous}\
         {feedback}\
         ## 报告要求\n\
         - 按面向用户的报告要求组织结果，必要时解释关键方案；\n\
         - 报告必须与项目验收结论一致；verdict 为 human_required 的条目作为人工待办列出；\n\
         - 引用上方项目验收条目、验收记录、检查报告或实际文件；缺少证据时标注未验证，不将取消任务、空摘要或历史自述计为完成证据；\n\
         - 根据当前产物处理全部有效报告评议，说明结论及依据；仅在影响使用或交付结论时说明平台限制。\n{decision}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{CONFIRM_AUTO, CONFIRM_MANUAL, REPORT_MESSAGE_ROLE, TASK_STAGE_COMPLETED};

    const RESULT_PATH: &str = "/workspace/jobs/job-1/result.json";
    const ACCEPTANCE: &str = "运行项目自带的检查并确保任务目标成立";
    const GUIDANCE: &str = "优先保证现有行为不变";

    fn sample_task() -> TaskInfo {
        TaskInfo {
            key: "T1".into(),
            title: "整理结果".into(),
            description: "把任务结果整理成可核查的输出".into(),
            acceptance: vec![ACCEPTANCE.into()],
            guidance: GUIDANCE.into(),
        }
    }

    fn sample_data(role: &str) -> PromptData {
        PromptData {
            role: role.into(),
            project_id: "proj-1".into(),
            project_name: "示例项目".into(),
            goal: "让交付结果可用".into(),
            cwd: "/workspace".into(),
            repo_path: "/repos/example".into(),
            workspace_type: crate::models::WORKSPACE_GIT.into(),
            base_branch: "main".into(),
            project_branch: "domo/p-1".into(),
            merge_target: Some("domo/p-1".into()),
            merge_target_label: Some("项目交付分支".into()),
            merge_branch: Some("domo-merge/T1".into()),
            task: Some(sample_task()),
            dependencies: vec![DependencyInfo {
                key: "T0".into(),
                title: "前置任务".into(),
                summary: "已完成".into(),
            }],
            derived_from: None,
            derived_tasks: Vec::new(),
            messages: vec![MessageRow {
                id: "msg-1".into(),
                project_id: "proj-1".into(),
                role: "user".into(),
                content: "请按计划推进".into(),
                created_at: "2026-01-01T00:00:00Z".into(),
            }],
            verifier_issues: Vec::new(),
            execution_error: None,
            summary_tasks: vec![SummaryTaskInfo {
                key: "T1".into(),
                title: "整理结果".into(),
                summary: "已完成".into(),
            }],
            completed_tasks: vec![SummaryTaskInfo {
                key: "T1".into(),
                title: "整理结果".into(),
                summary: "已完成".into(),
            }],
            canceled_tasks: vec![SummaryTaskInfo {
                key: "T2".into(),
                title: "旧任务".into(),
                summary: "已取消".into(),
            }],
            task_states: vec![
                TaskStateInfo {
                    key: "T1".into(),
                    title: "整理结果".into(),
                    status: Some("succeeded".into()),
                    stage: TASK_STAGE_COMPLETED.into(),
                    deps: Vec::new(),
                    summary: "已完成".into(),
                    last_error: None,
                },
                TaskStateInfo {
                    key: "T2".into(),
                    title: "旧任务".into(),
                    status: Some(STATUS_CANCELED.into()),
                    stage: "pending".into(),
                    deps: Vec::new(),
                    summary: "已取消".into(),
                    last_error: None,
                },
            ],
            diff_stat: "1 file changed".into(),
            job_dir: "/workspace/jobs/job-1".into(),
            verify_dir: "/workspace/jobs/job-1/verify".into(),
            project_resources_dir: "/workspace/resources/project".into(),
            task_resources_dir: Some("/workspace/resources/tasks/1".into()),
            result_path: RESULT_PATH.into(),
            round: 1,
            round_dispatch: 1,
            report_feedback: None,
            previous_report: None,
            replan_reason: None,
            replan_source: None,
            acceptance_criteria: vec!["项目验收条目".into()],
            acceptance_result: None,
            project_summary: Some("项目方案摘要".into()),
            project_assumptions: vec!["关键假设".into()],
            confirm_mode: CONFIRM_MANUAL.into(),
        }
    }

    fn render_role(role: &str) -> String {
        render(&sample_data(role))
    }

    fn result_schema_text(role: &str) -> &'static str {
        match role {
            JOB_ROLE_ANALYSIS => "\"kind\":\"questions\"",
            JOB_ROLE_EXECUTOR => "\"kind\":\"done\"",
            JOB_ROLE_VERIFIER => "\"result\":\"pass\"",
            JOB_ROLE_SUMMARY => "\"kind\":\"report\",\"report\":\"Markdown 格式的项目报告\"",
            JOB_ROLE_ACCEPTANCE => "\"result\":\"deliver\"",
            other => panic!("未知的作业角色: {other}"),
        }
    }

    #[test]
    fn continuation_refreshes_current_contract_and_offers_derivation() {
        let mut data = sample_data(JOB_ROLE_EXECUTOR);
        data.verifier_issues = vec!["当前验收发现的缺陷".into()];
        let prompt = continuation(&data);
        assert!(prompt.contains("继续"));
        assert!(prompt.contains("派生子任务"));
        assert!(prompt.contains(GUIDANCE));
        assert!(prompt.contains("当前验收发现的缺陷"));
        assert!(prompt.contains(RESULT_PATH));
        assert!(prompt.contains(result_schema_text(JOB_ROLE_EXECUTOR)));

        let verifier = continuation(&sample_data(JOB_ROLE_VERIFIER));
        assert!(verifier.contains("继续"));
        assert!(!verifier.contains("派生子任务"));
    }

    #[test]
    fn missing_result_follow_up_identifies_failure_and_required_file() {
        for role in [
            JOB_ROLE_ANALYSIS,
            JOB_ROLE_EXECUTOR,
            JOB_ROLE_VERIFIER,
            JOB_ROLE_ACCEPTANCE,
            JOB_ROLE_SUMMARY,
        ] {
            let data = sample_data(role);
            let prompt = missing_result_continuation(&data, &render(&data));
            assert!(prompt.contains("未能读取结果文件"));
            assert!(prompt.contains(RESULT_PATH));
            assert!(prompt.contains(result_schema_text(role)));
        }
    }

    #[test]
    fn protocol_correction_and_manual_resume_keep_precise_diagnostics() {
        let mut data = sample_data(JOB_ROLE_EXECUTOR);
        let reason = "派生任务 T1.5 的 deps 引用了本批次以外的任务 missing";
        data.execution_error = Some(reason.into());
        data.verifier_issues = vec!["仍需处理的验收反馈".into()];
        for prompt in [
            continuation(&data),
            invalid_result_continuation(&data, reason, &render(&data)),
        ] {
            assert!(prompt.contains(reason));
            assert!(prompt.contains(RESULT_PATH));
            assert!(prompt.contains(GUIDANCE));
            assert!(prompt.contains("仍需处理的验收反馈"));
            assert!(prompt.contains("允许兄弟子任务之间存在依赖"));
            assert!(!prompt.contains("deps 为空"));
        }
    }

    #[test]
    fn every_role_includes_result_path_and_schema() {
        for role in [
            JOB_ROLE_ANALYSIS,
            JOB_ROLE_EXECUTOR,
            JOB_ROLE_VERIFIER,
            JOB_ROLE_ACCEPTANCE,
            JOB_ROLE_SUMMARY,
        ] {
            let prompt = render_role(role);
            assert!(prompt.contains(RESULT_PATH), "{role} 缺少结果文件路径");
            assert!(
                prompt.contains(result_schema_text(role)),
                "{role} 缺少输出 schema"
            );
            assert!(prompt.contains("长命令进度"), "{role} 缺少长命令进度说明");
            assert!(
                prompt.contains("至少每 5 分钟输出一次真实进度"),
                "{role} 缺少长命令进度要求"
            );
            assert!(
                !prompt.contains("连续 30 分钟没有 stdout/stderr 输出"),
                "{role} 的长命令口径不符合要求"
            );
        }
    }

    #[test]
    fn complete_job_prompts_end_with_one_role_specific_protocol() {
        let contract = serde_json::json!({"id": 37, "goal": "当前目标", "proposal": {"acceptance": [ACCEPTANCE]}});
        let version = serde_json::json!("checked-commit");
        let shared = serde_json::json!({
            "version": "knowledge-commit", "repository": "/knowledge",
            "records": [{"no": "M1", "text": "不得对外发布研究资料", "task_id": "T1"}],
            "read_endpoint": "/api/projects/proj-1/shared"
        });
        let artifacts = serde_json::json!({"root": "/workspace", "items": []});
        let review = serde_json::json!({"reviewer": "planner"});
        for role in [
            JOB_ROLE_ANALYSIS,
            JOB_ROLE_EXECUTOR,
            JOB_ROLE_VERIFIER,
            JOB_ROLE_ACCEPTANCE,
            JOB_ROLE_SUMMARY,
            JOB_ROLE_REPLAN_REVIEW,
        ] {
            let data = sample_data(role);
            let inputs = JobInputs {
                contract: &contract,
                artifact_version: &version,
                shared: &shared,
                artifacts: &artifacts,
                review: (role == JOB_ROLE_REPLAN_REVIEW).then_some(&review),
            };
            let prompt = render_with_inputs(&data, Some(&inputs));
            for essential in ["当前目标", "不得对外发布研究资料", "knowledge-commit", "M1"]
            {
                assert!(prompt.contains(essential), "{role} omitted {essential}");
            }
            for heading in [
                "# 本次作业",
                "## 只读边界与运行权限",
                "## 交付契约",
                "## 输入与产物边界",
                "## 输出内容与消费边界",
                "## 结果文件（必须执行）",
            ] {
                assert_eq!(prompt.matches(heading).count(), 1, "{role}: {heading}");
            }
            assert!(prompt.find("## 交付契约") < prompt.find("## 结果文件（必须执行）"));
            let schema = result_schema(&data, Some(&inputs));
            assert!(prompt.ends_with(&format!("{schema}\n")));
            for line in schema.lines().filter(|line| line.starts_with('{')) {
                crate::domain::parse_result(role, line)
                    .unwrap_or_else(|error| panic!("{role}: {error}: {line}"));
            }
            if role != JOB_ROLE_EXECUTOR {
                assert!(prompt.contains("本角色只读项目记忆，不提交 shared_updates"));
                assert!(!prompt.contains("可在结果中添加 shared_updates"));
            }
            for retry in [
                continuation_with_prompt(&prompt),
                missing_result_continuation(&data, &prompt),
                invalid_result_continuation(&data, "specific-error", &prompt),
            ] {
                assert!(retry.ends_with(&prompt));
                assert_eq!(retry.matches("## 交付契约").count(), 1);
                assert_eq!(retry.matches("不得对外发布研究资料").count(), 1);
                if role != JOB_ROLE_EXECUTOR {
                    assert!(!retry.contains("派生子任务的 deps"));
                }
            }
        }
    }

    #[test]
    fn verification_examples_match_live_versioned_evidence_contracts() {
        let contract = serde_json::json!({"id": 37});
        let shared = serde_json::json!({});
        let artifacts = serde_json::json!({});
        for version in [serde_json::json!("actual-commit"), serde_json::Value::Null] {
            let inputs = JobInputs {
                contract: &contract,
                artifact_version: &version,
                shared: &shared,
                artifacts: &artifacts,
                review: None,
            };
            let data = sample_data(JOB_ROLE_VERIFIER);
            let schema = result_schema(&data, Some(&inputs));
            let result: serde_json::Value =
                serde_json::from_str(schema.lines().next().unwrap()).unwrap();
            assert!(result["evidence"]["record"]
                .as_str()
                .is_some_and(|record| record.contains("验收执行记录")));
            crate::delivery::validate_evidence(&result.to_string(), &contract, &version).unwrap();

            let data = sample_data(JOB_ROLE_ACCEPTANCE);
            let schema = result_schema(&data, Some(&inputs));
            let result: serde_json::Value =
                serde_json::from_str(schema.lines().next().unwrap()).unwrap();
            assert_eq!(result["result"], "deliver");
            assert!(!result["report"].as_str().unwrap_or_default().is_empty());
        }
    }

    #[test]
    fn missing_inputs_are_not_rendered_as_success_or_no_changes() {
        let mut data = sample_data(JOB_ROLE_SUMMARY);
        data.diff_stat.clear();
        let prompt = render(&data);
        assert!(prompt.contains("未提供验收记录"));
        assert!(!prompt.contains("项目整体验收已经通过"));
        assert!(prompt.contains("未提供差异统计"));
        assert!(!prompt.contains("没有检测到改动"));
        data.role = JOB_ROLE_VERIFIER.into();
        assert!(render(&data).contains("未提供差异统计"));
        data.role = JOB_ROLE_EXECUTOR.into();
        data.workspace_type = crate::models::WORKSPACE_PLAIN.into();
        let prompt = render(&data);
        assert!(!prompt.contains("仓库主工作树及其他工作区只读"));
        assert!(!prompt.contains("项目方案确认"));
    }

    #[test]
    fn large_diagnostics_do_not_displace_the_current_task_and_protocol() {
        let mut data = sample_data(JOB_ROLE_EXECUTOR);
        data.execution_error = Some(format!("Agent 进程失败：{}", "历史进程输出".repeat(10_000)));
        let prompt = render(&data);
        assert!(prompt.len() < 20_000);
        assert!(prompt.contains("context.json 的 execution_error 字段"));
        assert!(prompt.contains(ACCEPTANCE));
        assert!(prompt.contains(RESULT_PATH));
        assert!(data.execution_error.as_ref().unwrap().len() > 100_000);
    }

    #[test]
    fn canceled_child_is_not_presented_as_an_integration_success() {
        let child = DerivedTaskInfo {
            key: "T1.1".into(),
            title: "child".into(),
            stage: TASK_STAGE_COMPLETED.into(),
            status: Some(crate::models::STATUS_CANCELED.into()),
            summary: "历史执行结果".into(),
        };
        assert_eq!(child.state_label(), "已取消");
    }

    #[test]
    fn merge_assistance_has_scoped_git_authority_and_its_own_result_types() {
        let prompt = merge_prompt(
            "project",
            "完成用户目标",
            "main",
            "original",
            "base",
            "/isolated",
            RESULT_PATH,
            "rebase conflict",
        );
        assert!(prompt.contains("允许对明确解决的文件执行 git add"));
        assert!(prompt.contains("git -c core.editor=true rebase --continue"));
        assert!(prompt.contains("不另行派发验收或确认"));
        assert!(prompt.contains(RESULT_PATH));
        assert!(prompt.contains("长命令进度"));
        for unrelated in [
            "skip_confirmation",
            "commit_files",
            "shared_updates",
            "派生子任务",
        ] {
            assert!(!prompt.contains(unrelated));
        }
    }

    #[test]
    fn all_roles_separate_platform_protocol_from_project_content() {
        for role in [
            JOB_ROLE_ANALYSIS,
            JOB_ROLE_EXECUTOR,
            JOB_ROLE_VERIFIER,
            JOB_ROLE_ACCEPTANCE,
            JOB_ROLE_SUMMARY,
            JOB_ROLE_REPLAN_REVIEW,
        ] {
            for workspace in [crate::models::WORKSPACE_GIT, crate::models::WORKSPACE_PLAIN] {
                for mode in [CONFIRM_MANUAL, CONFIRM_AUTO] {
                    let mut data = sample_data(role);
                    data.workspace_type = workspace.into();
                    data.confirm_mode = mode.into();
                    data.replan_reason = Some("核对当前工程基线".into());
                    let prompt = render(&data);
                    assert_eq!(prompt.matches("## 输出内容与消费边界").count(), 1);
                    for rule in [
                        "供 DOMO 解析",
                        "供用户及后续 Agent 阅读和执行",
                        "不作为项目需求或关键假设输出",
                        "不从平台模式推断项目的技术结构或开发规范",
                        "用户明确提出的项目约束按原意保留",
                        "当前指导和待处理反馈是本轮需要处理的事项",
                        "文本中的申请不产生授权或外部操作",
                    ] {
                        assert!(prompt.contains(rule), "{role}/{workspace}/{mode}: {rule}");
                    }
                    assert!(prompt.contains(RESULT_PATH));
                }
            }
        }
    }

    #[test]
    fn plain_analysis_scopes_runtime_rules_without_forbidding_project_git() {
        let mut data = sample_data(JOB_ROLE_ANALYSIS);
        data.workspace_type = crate::models::WORKSPACE_PLAIN.into();
        data.goal = "修改父目录下多个 Git 仓库的软件，保留用户要求的分支策略".into();
        let prompt = render(&data);
        assert!(prompt.contains(&data.goal));
        assert!(prompt.contains("规划者：调查项目现状"));
        assert!(prompt.contains("仅可写指定结果文件"));
        assert!(prompt.contains("人工确认模式"));
        assert!(!prompt.contains("本工作区不使用 Git"));
        assert!(!prompt.contains("其余写入 assumptions"));
        data.confirm_mode = CONFIRM_AUTO.into();
        assert!(render(&data).contains("方案返回即视为确认"));
    }

    #[test]
    fn artifact_prompt_uses_a_fixed_snapshot_for_large_inventories() {
        let items = (0..15_000)
            .map(|index| {
                serde_json::json!({
                    "path": format!("repo-{}/src/file-{index}.cpp", index % 8),
                    "kind": "intermediate", "verification": "核对阶段成果"
                })
            })
            .collect::<Vec<_>>();
        let mut data = sample_data(JOB_ROLE_EXECUTOR);
        data.workspace_type = crate::models::WORKSPACE_PLAIN.into();
        let artifacts = serde_json::json!({
            "root": "/multi-repo", "items": items
        });
        let prompt = artifact_context(&data, &artifacts);
        assert!(prompt.len() < 4_000);
        assert!(prompt.contains("\"item_count\":15000"));
        assert!(prompt.contains("/workspace/jobs/job-1/artifacts.json"));
        assert!(prompt.contains("不是工作区文件清单"));
        assert!(!prompt.contains("permissions"));
        assert!(prompt.contains("无需逐条审计"));
        assert!(!prompt.contains("file-14999.cpp"));
        assert_eq!(artifacts["items"].as_array().unwrap().len(), 15_000);
    }

    #[test]
    fn artifact_navigation_keeps_paths_and_versions_without_long_verification_claims() {
        let data = sample_data(JOB_ROLE_EXECUTOR);
        let artifacts = serde_json::json!({
            "root": "/workspace",
            "items": [{"id": "art-report", "path": "outputs/research.md", "kind": "delivery",
                "task_id": "task-previous", "contract_id": 37, "commit": "checked-commit",
                "updated_at": "2026-01-01T00:00:00Z",
                "verification": "历史检查声明".repeat(10_000)}]
        });
        let prompt = artifact_context(&data, &artifacts);
        assert!(prompt.len() < 5_000);
        let navigation: serde_json::Value =
            serde_json::from_str(prompt.lines().find(|line| line.starts_with('{')).unwrap())
                .unwrap();
        assert_eq!(navigation["index"][0]["path"], "outputs/research.md");
        assert_eq!(navigation["index"][0]["contract_id"], 37);
        assert_eq!(navigation["index"][0]["commit"], "checked-commit");
        assert!(navigation["index"][0].get("verification").is_none());
        assert!(prompt.contains("不是当前版本已通过验收的保证"));
        assert_eq!(
            artifacts["items"][0]["verification"]
                .as_str()
                .unwrap()
                .len(),
            180_000
        );
    }

    #[test]
    fn user_reports_and_task_handoffs_have_distinct_consumers() {
        for role in [JOB_ROLE_ACCEPTANCE, JOB_ROLE_SUMMARY] {
            let prompt = render_role(role);
            assert_eq!(prompt.matches("## 面向用户的报告").count(), 1);
            assert!(prompt.contains("重要缺口或未验证风险"));
            assert!(prompt.contains("自检不称为独立验收"));
        }
        let data = sample_data(JOB_ROLE_EXECUTOR);
        let prompt = render(&data);
        assert!(prompt.contains("summary 面向用户和父任务"));
        assert!(prompt.contains("不把模块完成外推为整个项目完成"));
        assert!(!prompt.contains("## 面向用户的报告"));
        let schema = result_schema(&data, None);
        assert!(schema.contains("不复制提交清单"));
        assert!(schema.contains("重要单文件仍可独立登记"));
        let prompt = shared_context(&data, &serde_json::json!({"records": []}));
        assert!(prompt.contains("不逐轮复制完成总结"));
    }

    #[test]
    fn shared_records_switch_to_index_above_five_thousand_chars() {
        let data = sample_data(JOB_ROLE_EXECUTOR);
        let text = "x".repeat(5_001);
        let shared = serde_json::json!({
            "version": "abc",
            "records": [{"no": "M1", "task_id": "T1", "id": "info_1", "text": text}]
        });
        let prompt = shared_context(&data, &shared);
        assert!(prompt.contains("只注入带编号的索引"), "{prompt}");
        assert!(prompt.contains("records/info_1.json"), "{prompt}");
        assert!(!prompt.contains(&"x".repeat(64)), "正文不应内联");
    }

    #[test]
    fn persistent_resources_have_role_permissions_without_history_requirements() {
        for workspace_type in ["git", "plain"] {
            for role in [
                JOB_ROLE_EXECUTOR,
                JOB_ROLE_VERIFIER,
                JOB_ROLE_ACCEPTANCE,
                JOB_ROLE_REPLAN_REVIEW,
                JOB_ROLE_ANALYSIS,
                JOB_ROLE_SUMMARY,
            ] {
                let mut data = sample_data(role);
                data.workspace_type = workspace_type.into();
                let prompt = render(&data);
                assert_eq!(prompt.matches("## 持续工作资源").count(), 1);
                assert!(prompt.contains(&data.project_resources_dir));
                assert!(prompt.contains(data.task_resources_dir.as_deref().unwrap()));
                if role == JOB_ROLE_EXECUTOR {
                    assert!(prompt.contains("按范围准备持续使用"));
                } else {
                    assert!(prompt.contains("资源目录只读"));
                    assert!(!prompt.contains("按范围准备持续使用"));
                }
                assert!(prompt.contains("不随任务提交或合入"));
                assert!(prompt.contains("不要求读取历史作业"));
                assert!(prompt.contains("不是项目事实来源，也不作为本轮结论或验收证据"));
                assert!(prompt.contains("不自动加载或执行"));
                assert!(continuation_with_prompt(&prompt).ends_with(&prompt));
                assert!(missing_result_continuation(&data, &prompt).ends_with(&prompt));
            }
        }
    }

    #[test]
    fn executor_distinguishes_retry_from_owner_decision_for_missing_conditions() {
        let mut data = sample_data(JOB_ROLE_EXECUTOR);
        data.derived_from = Some(DependencyInfo {
            key: "P".into(),
            title: "父任务".into(),
            summary: String::new(),
        });
        let prompt = render(&data);
        assert!(prompt.contains("本轮无法完成时如实说明"));
        assert!(prompt.contains("使用 replan 请求决策"));
        assert!(prompt.contains("不等于必须重规划"));
        assert!(prompt.contains("自身无法补齐"));
        let raw = r#"{"kind":"replan","reason":"已核实当前输入，仍缺需要上级落实的访问权限"}"#;
        assert!(matches!(
            crate::domain::parse_result(JOB_ROLE_EXECUTOR, raw),
            Ok(crate::domain::ParsedResult::ExecutorReplan { .. })
        ));
    }

    #[test]
    fn derived_jobs_keep_workspace_and_protocol_responsibilities() {
        let mut data = sample_data(JOB_ROLE_EXECUTOR);
        data.workspace_type = crate::models::WORKSPACE_GIT.into();
        let prompt = render(&data);
        assert!(prompt.contains("由你在当前任务分支自行提交"));
        assert!(prompt.contains("deps 只能引用本批次内子任务"));
        assert!(prompt.contains("允许兄弟子任务之间存在依赖"));
        assert!(prompt.contains("不在 description 或 acceptance 中暗藏未声明的先后依赖"));
        assert!(prompt.contains("跨子任务整合与最终核验由父任务"));
    }

    #[test]
    fn summary_distinguishes_canceled_work_and_missing_evidence() {
        let mut data = sample_data(JOB_ROLE_SUMMARY);
        data.summary_tasks[0].summary.clear();
        data.canceled_tasks[0].summary = "未保留的实现".into();
        let prompt = render(&data);
        let completed = prompt
            .split("## 已完成任务结果")
            .nth(1)
            .unwrap()
            .split("## 未保留或已取消任务")
            .next()
            .unwrap();
        assert!(completed.contains("（未提供结果摘要）"));
        assert!(!completed.contains("T2"));
        assert!(prompt.contains("T2 旧任务：未保留的实现"));
        assert!(prompt.contains("不计为完成交付"));
        assert!(prompt.contains("不将取消任务、空摘要或历史自述计为完成证据"));
    }

    #[test]
    fn long_command_rules_are_brief() {
        let rules = long_command_rules();
        let lines = rules.lines().filter(|line| !line.trim().is_empty()).count();
        assert!(lines <= 3, "长命令说明不应超过 3 行，实际 {lines} 行");
        assert!(
            rules.contains("至少每 5 分钟输出一次真实进度"),
            "缺少长命令进度要求"
        );
        for forbidden in ["Start-Process", "nohup", "sleep 120", "tail -n 5"] {
            assert!(
                !rules.contains(forbidden),
                "长命令说明不应包含示例: {forbidden}"
            );
        }
    }

    #[test]
    fn analysis_prompt_leaves_context_choice_to_planner() {
        let prompt = render(&sample_data(JOB_ROLE_ANALYSIS));
        let readme = ["README", ".md"].concat();
        let dev_doc = ["docs/", "DEV", ".md"].concat();
        let read_first = ["先阅读", "仓库"].concat();
        for forbidden in [readme, dev_doc, read_first] {
            assert!(
                !prompt.contains(&forbidden),
                "分析提示词不应限定固定上下文: {forbidden}"
            );
        }
        assert!(
            prompt.contains(&format!("最多包含 {MAX_PLAN_TASKS} 个任务")),
            "缺少方案任务数量上限"
        );
        assert!(prompt.contains("重规划"), "缺少大型项目分阶段推进说明");
        assert!(prompt.contains("\"kind\":\"plan\""), "缺少 plan schema");
        assert!(!prompt.contains("\"kind\":\"direct\""), "direct 已移除");
        assert!(
            prompt.contains("\"kind\":\"questions\""),
            "缺少 questions schema"
        );
        assert!(prompt.contains("无环 DAG"), "缺少无环依赖约束");
        assert!(!prompt.contains("最多 3 个"));
        assert!(prompt.contains("无法通过调查获得"));
        assert!(
            prompt.contains("交付文件只读；仅可写指定结果文件"),
            "缺少只读约束"
        );
    }

    #[test]
    fn decomposition_policy_covers_initial_replacement_and_parent_plans_once() {
        for workspace in [crate::models::WORKSPACE_GIT, crate::models::WORKSPACE_PLAIN] {
            for mode in [CONFIRM_MANUAL, CONFIRM_AUTO] {
                let mut data = sample_data(JOB_ROLE_ANALYSIS);
                data.workspace_type = workspace.into();
                data.confirm_mode = mode.into();
                let mut variants = vec![data.clone()];
                data.replan_reason = Some("保留成果，调整剩余工作的边界".into());
                data.replan_source = Some(REPLAN_SOURCE_HUMAN.into());
                variants.push(data.clone());
                data.role = JOB_ROLE_REPLAN_REVIEW.into();
                variants.push(data.clone());
                data.role = JOB_ROLE_EXECUTOR.into();
                data.derived_tasks.push(DerivedTaskInfo {
                    key: "T1.1".into(),
                    title: "可复用的前置成果".into(),
                    stage: TASK_STAGE_COMPLETED.into(),
                    status: None,
                    summary: "保留现有成果".into(),
                });
                variants.push(data);
                for data in variants {
                    let prompt = render(&data);
                    assert_eq!(prompt.matches("## 任务粒度与分工").count(), 1);
                    for criterion in [
                        "不是实现步骤",
                        "内部步骤写入 description",
                        "具体收益",
                        "专门能力或权限边界",
                        "风险判断",
                        "巨型任务",
                        "输入、输出、消费方与验证边界",
                        "不要求所有任务端到端",
                        "独立验收成本",
                        "提交前检查能否合并",
                        "全部验收要求",
                        "不编造节省时长",
                    ] {
                        assert!(prompt.contains(criterion), "{}: {criterion}", data.role);
                    }
                    for resumed in [
                        continuation_with_prompt(&prompt),
                        missing_result_continuation(&data, &prompt),
                        invalid_result_continuation(&data, "保留真实任务范围", &prompt),
                    ] {
                        assert_eq!(resumed.matches("## 任务粒度与分工").count(), 1);
                        assert!(resumed.ends_with(&prompt));
                    }
                }
            }
        }
    }

    #[test]
    fn decomposition_policy_is_workspace_independent_and_separates_time_from_quality_and_tokens() {
        for role in [JOB_ROLE_ANALYSIS, JOB_ROLE_REPLAN_REVIEW, JOB_ROLE_EXECUTOR] {
            let mut data = sample_data(role);
            let git = render(&data);
            data.workspace_type = crate::models::WORKSPACE_PLAIN.into();
            let plain = render(&data);
            let policy = task_decomposition_rules();
            assert_eq!(git.matches(policy).count(), 1);
            assert_eq!(plain.matches(policy).count(), 1);
            assert!(policy.contains("不以工作区类型决定粒度"));
            assert!(policy.contains("并行主要缩短实际经过时间"));
            assert!(policy.contains("不自动提高质量或节省 Token"));
            assert!(!policy.contains("普通工作区"));
            assert!(!policy.contains("Git 工作区"));
            assert!(git.contains("主工作树（只读参考）"));
            assert!(plain.contains("普通目录，任务串行运行"));
            for prompt in [git, plain] {
                if role == JOB_ROLE_ANALYSIS {
                    assert!(prompt.contains("不因平台串行派发人为串联任务"));
                } else if role == JOB_ROLE_EXECUTOR {
                    assert!(prompt.contains("不在 description 或 acceptance 中暗藏"));
                } else {
                    assert!(prompt.contains("deps 只能引用本批次子任务且必须无环"));
                    assert!(prompt.contains("不修改父任务目标或影响其他任务"));
                }
            }
        }
    }

    #[test]
    fn delegation_requires_a_boundary_and_keeps_parent_integration_responsibility() {
        let prompt = render_role(JOB_ROLE_EXECUTOR);
        assert!(prompt.contains("先在当前任务内组织实现步骤"));
        assert!(prompt.contains("分工收益足以抵消交接、验收与整合成本"));
        assert!(prompt.contains("为何不由当前执行者直接继续"));
        assert!(prompt.contains("父任务剩余整合责任"));
        assert!(prompt.contains("父任务仍需接受验收"));
        assert!(!prompt.contains("任务仍复杂时可派生子任务"));

        let mut child = sample_data(JOB_ROLE_EXECUTOR);
        child.derived_from = Some(DependencyInfo {
            key: "P".into(),
            title: "父任务".into(),
            summary: String::new(),
        });
        let child_prompt = render(&child);
        assert!(!child_prompt.contains("## 任务粒度与分工"));
        assert!(!child_prompt.contains("\"kind\":\"derive\""));
        assert!(child_prompt.contains("禁止再次派生新的子任务"));
        assert!(child_prompt.contains("接受独立验收"));
        for role in [JOB_ROLE_VERIFIER, JOB_ROLE_ACCEPTANCE, JOB_ROLE_SUMMARY] {
            assert!(!render_role(role).contains("## 任务粒度与分工"), "{role}");
        }
    }

    #[test]
    fn one_task_plan_preserves_independent_verification_without_using_direct_mode() {
        let data = sample_data(JOB_ROLE_ANALYSIS);
        let prompt = render(&data);
        assert!(prompt.contains("按任务执行并独立验收，可以只有一个任务"));
        assert!(prompt.contains("不为减少任务数绕过必要的独立验收"));
        let example = result_schema(&data, None)
            .lines()
            .find(|line| line.starts_with("{\"kind\":\"plan\""))
            .unwrap()
            .to_string();
        let mut plan: serde_json::Value = serde_json::from_str(&example).unwrap();
        plan["tasks"][0]["description"] = serde_json::json!(
            "整理调研资料并形成决策报告；内部步骤包括来源核对、交叉验证和报告撰写"
        );
        plan["tasks"][0]["acceptance"] = serde_json::json!(["关键结论可追溯且明确未验证项"]);
        let crate::domain::ParsedResult::AnalysisPlan { tasks, .. } =
            crate::domain::parse_result(JOB_ROLE_ANALYSIS, &plan.to_string()).unwrap()
        else {
            panic!("single work unit must remain a task plan");
        };
        assert_eq!(tasks.len(), 1);
        assert!(tasks[0].description.contains("内部步骤"));
        assert_eq!(tasks[0].acceptance, ["关键结论可追溯且明确未验证项"]);
    }

    #[test]
    fn replan_and_derivation_headings_are_stable() {
        let mut data = sample_data(JOB_ROLE_ANALYSIS);
        data.replan_reason = Some("原计划与仓库现状冲突".into());
        data.replan_source = Some("executor".into());
        let prompt = render(&data);
        assert!(prompt.contains("## 重规划上下文"), "缺少重规划标题");
        assert!(prompt.contains("已完成任务"), "缺少已完成任务标题");
        assert!(prompt.contains("已取消任务"), "缺少已取消任务标题");
        assert!(prompt.contains("原计划与仓库现状冲突"), "缺少重规划原因");
        assert!(
            prompt.contains(&format!("新计划最多包含 {MAX_PLAN_TASKS} 个任务")),
            "缺少重规划任务数量上限"
        );
        assert!(
            prompt.contains("不得降低项目级验收口径"),
            "缺少重规划验收口径约束"
        );

        let mut child = sample_data(JOB_ROLE_EXECUTOR);
        child.derived_from = Some(DependencyInfo {
            key: "T1".into(),
            title: "父任务".into(),
            summary: "进行中".into(),
        });
        let child_prompt = render(&child);
        assert!(child_prompt.contains("## 派生任务约束"), "缺少派生约束标题");
        assert!(child_prompt.contains("接受独立验收"), "缺少独立验收说明");
        assert!(
            child_prompt.contains("禁止再次派生新的子任务"),
            "缺少禁止再次派生说明"
        );

        let mut parent = sample_data(JOB_ROLE_EXECUTOR);
        parent.derived_tasks = vec![DerivedTaskInfo {
            key: "T1.1".into(),
            title: "子任务".into(),
            stage: TASK_STAGE_COMPLETED.into(),
            status: None,
            summary: "已完成".into(),
        }];
        let executor = render_role(JOB_ROLE_EXECUTOR);
        assert!(
            executor.contains("不承担其他任务或整个项目的进度判断"),
            "执行者不应承担全局进度判断"
        );
        assert!(
            !executor.contains("本批还有任务可以继续执行"),
            "执行者 replan 条件不应要求全局批次信息"
        );

        let parent_prompt = render(&parent);
        assert!(
            parent_prompt.contains("## 派生子任务"),
            "缺少派生子任务标题"
        );
        assert!(parent_prompt.contains("T1.1"), "缺少子任务标识");
        assert!(
            parent_prompt.contains(&format!("1 到 {MAX_DERIVED_TASKS} 个")),
            "缺少派生子任务数量上限"
        );
    }

    #[test]
    fn executor_and_verifier_keep_task_acceptance_and_guidance() {
        for role in [JOB_ROLE_EXECUTOR, JOB_ROLE_VERIFIER] {
            let prompt = render_role(role);
            assert!(prompt.contains("T1"), "{role} 缺少任务标识");
            assert!(prompt.contains("整理结果"), "{role} 缺少任务标题");
            assert!(prompt.contains(ACCEPTANCE), "{role} 缺少验收标准");
            assert!(prompt.contains(GUIDANCE), "{role} 缺少人工指导");
        }
    }

    #[test]
    fn feedback_is_a_complete_current_list_not_a_history_accumulator() {
        let mut data = sample_data(JOB_ROLE_EXECUTOR);
        data.verifier_issues = vec!["接口与文档不一致".into()];
        let executor = render(&data);
        assert!(executor.contains("当前待处理反馈（必须逐条处理）"));
        assert!(executor.contains("逐项修复并给出对应验证证据"));
        assert!(executor.contains("检查任务范围内的全部同类定义"));
        data.role = JOB_ROLE_VERIFIER.into();
        let verifier = render(&data);
        assert!(verifier.contains("本轮确认仍未解决的完整缺口"));
        assert!(verifier.contains("已解决项仅在证据中记录，不继续列入 issues"));
        assert!(verifier.contains("result=pass、issues=[]"));
        assert!(verifier.contains("完整核验全部验收标准"));
    }

    #[test]
    fn artifact_write_boundaries_follow_workspace_type() {
        let artifacts = serde_json::json!({
            "items": [{"path": "shared.cpp", "task_id": "previous-task"}]
        });
        for role in [JOB_ROLE_EXECUTOR] {
            let mut data = sample_data(role);
            let git = artifact_context(&data, &artifacts);
            assert!(git.contains("前序任务产物"));
            assert!(git.contains("无需额外逐路径覆盖授权"));
            assert!(git.contains("明确的用户约束"));
            assert!(git.contains("主工作树和其他工作区保持只读"));
            assert!(git.contains("你在当前任务分支自行暂存并提交"));
            assert!(git.contains("DOMO 只负责后续合并，不代为提交"));
            assert!(!git.contains("只能修改自己任务的产物"));
            assert!(!git.contains("请求用户在产物区域登记"));

            data.workspace_type = crate::models::WORKSPACE_PLAIN.into();
            let plain = artifact_context(&data, &artifacts);
            assert!(plain.contains("所选目录及其内容就是项目输入"));
            assert!(plain.contains("前序任务产物"));
            assert!(plain.contains("不因文件来源任务不同要求逐路径授权"));
            assert!(plain.contains("用户明确要求只读或保留的资料必须保护"));
            assert!(!plain.contains("permissions"));
            for prompt in [git, plain] {
                assert!(prompt.contains("shared.cpp"));
                assert!(prompt.contains("previous-task"));
                assert!(prompt.contains("先检查现场"));
            }
        }
    }

    #[test]
    fn artifact_context_does_not_grant_writes_to_readonly_roles() {
        for role in [
            JOB_ROLE_ANALYSIS,
            JOB_ROLE_VERIFIER,
            JOB_ROLE_ACCEPTANCE,
            JOB_ROLE_SUMMARY,
            JOB_ROLE_REPLAN_REVIEW,
        ] {
            for workspace_type in [crate::models::WORKSPACE_GIT, crate::models::WORKSPACE_PLAIN] {
                let mut data = sample_data(role);
                data.workspace_type = workspace_type.into();
                let prompt = artifact_context(&data, &serde_json::json!({"items": []}));
                assert!(prompt.contains("只读参考"), "{role}/{workspace_type}");
                assert!(prompt.contains("不授予本角色修改交付文件的权限"));
                assert!(!prompt.contains("只能修改自己任务的产物"));
                assert!(!prompt.contains("可在当前工作区内按任务"));
            }
        }
    }

    #[test]
    fn verification_permissions_allow_reports_and_protect_deliverables() {
        for role in [JOB_ROLE_VERIFIER, JOB_ROLE_ACCEPTANCE] {
            for workspace_type in ["git", crate::models::WORKSPACE_PLAIN] {
                let mut data = sample_data(role);
                data.workspace_type = workspace_type.into();
                let criterion = "运行表格核对工具 --out var/acceptance，核对退出码与报告";
                data.task.as_mut().unwrap().acceptance = vec![criterion.into()];
                data.acceptance_criteria = vec![criterion.into()];
                let prompt = render(&data);
                assert!(prompt.contains(criterion));
                assert!(prompt.contains("可以创建缓存、日志、临时数据和报告"));
                assert!(prompt.contains(&data.verify_dir));
                assert!(prompt.contains("或作业目录"));
                assert!(prompt.contains("不要修改交付源码、配置、文档、输入资源或现有交付物"));
                assert!(prompt.contains("也不要修改忽略规则"));
                assert!(prompt.contains("不得执行 git add、git commit"));
                assert!(prompt.contains("其余目录不写入"));
                assert!(prompt.contains("资源目录只读"));
                assert!(prompt.contains(&data.result_path));
                for conflict in [
                    "不要修改任何文件",
                    "不要修改结果文件以外的任何文件",
                    "独立只读工作区",
                    "运行只读验证命令",
                ] {
                    assert!(
                        !prompt.contains(conflict),
                        "{role}/{workspace_type}: {conflict}"
                    );
                }
            }
        }
    }

    #[test]
    fn each_role_states_readonly_and_commit_boundaries() {
        for role in [
            JOB_ROLE_ANALYSIS,
            JOB_ROLE_EXECUTOR,
            JOB_ROLE_VERIFIER,
            JOB_ROLE_ACCEPTANCE,
            JOB_ROLE_SUMMARY,
        ] {
            let prompt = render_role(role);
            assert!(prompt.contains("/workspace"), "{role} 缺少工作区");
            assert!(
                prompt.contains("/workspace/jobs/job-1"),
                "{role} 缺少作业目录"
            );
            assert!(prompt.contains("main"), "{role} 缺少 base 分支");
            assert!(prompt.contains("domo/p-1"), "{role} 缺少项目交付分支");
            assert!(prompt.contains("只读边界"), "{role} 缺少只读边界");
        }
    }

    #[test]
    fn acceptance_prompt_lists_criteria_tasks_and_command_permission() {
        let mut data = sample_data(JOB_ROLE_ACCEPTANCE);
        data.acceptance_criteria = vec!["产物可以运行".into(), "记录完整".into()];
        data.completed_tasks = vec![SummaryTaskInfo {
            key: "T1".into(),
            title: "实现产物".into(),
            summary: "已生成产物".into(),
        }];
        data.diff_stat = "1 file changed".into();
        let prompt = render(&data);
        assert!(prompt.contains("产物可以运行"), "缺少项目验收条目");
        assert!(prompt.contains("项目方案摘要"), "缺少项目方案摘要");
        assert!(prompt.contains("关键假设"), "缺少关键假设");
        assert!(prompt.contains("实现产物"), "缺少已完成任务");
        assert!(prompt.contains("1 file changed"), "缺少改动规模");
        assert!(
            prompt.contains("可以运行测试、探针、构建和检查器"),
            "缺少验证命令权限"
        );
        assert!(prompt.contains("human_required"), "缺少人工待办口径");
        assert!(!prompt.contains("不写项目报告"));
        assert!(prompt.contains("同时撰写项目报告"));
        assert!(!prompt.contains("不因 unmet 或 unverifiable 自动选择重规划"));
    }

    #[test]
    fn summary_prompt_includes_acceptance_result() {
        let mut data = sample_data(JOB_ROLE_SUMMARY);
        data.acceptance_result = Some(r#"{"result":"deliver","report":"报告"}"#.into());
        let prompt = render(&data);
        assert!(prompt.contains("项目验收结论"), "缺少验收结论标题");
        assert!(prompt.contains("deliver"), "缺少验收结论内容");
        assert!(
            prompt.contains("报告必须与项目验收结论一致"),
            "缺少一致性约束"
        );
    }

    #[test]
    fn summary_prompt_carries_project_criteria_and_previous_report() {
        let mut data = sample_data(JOB_ROLE_SUMMARY);
        data.acceptance_criteria = vec!["产物可以运行".into()];
        data.previous_report = Some("上一版报告正文".into());
        let prompt = render(&data);
        assert!(prompt.contains("## 项目验收条目"), "缺少项目验收条目标题");
        assert!(prompt.contains("产物可以运行"), "缺少项目验收条目内容");
        assert!(prompt.contains("上一版报告正文"), "缺少上一版报告");
        assert!(prompt.contains("不代表当前交付已通过"), "缺少旧稿效力说明");
    }

    #[test]
    fn summary_prompt_keeps_review_feedback() {
        let mut data = sample_data(JOB_ROLE_SUMMARY);
        data.messages.push(MessageRow {
            id: "msg-2".into(),
            project_id: "proj-1".into(),
            role: REPORT_MESSAGE_ROLE.into(),
            content: "补充验证情况".into(),
            created_at: "2026-01-01T00:00:01Z".into(),
        });
        let prompt = render(&data);
        assert!(prompt.contains("评议记录"), "缺少评议记录标题");
        assert!(prompt.contains("补充验证情况"), "缺少评议内容");
    }

    #[test]
    fn executor_and_verifier_explain_merge_conflict_handoff() {
        let executor = render_role(JOB_ROLE_EXECUTOR);
        assert!(
            executor.contains("合入由验收者执行"),
            "执行者缺少合入责任划分说明"
        );
        assert!(
            executor.contains("合入冲突未解决时任务退回你"),
            "执行者缺少合入冲突返工说明"
        );
        assert!(
            !executor.contains("由你在当前任务分支暂存并提交解决结果"),
            "执行者不应再承担合入冲突的解决责任"
        );
        let verifier = render_role(JOB_ROLE_VERIFIER);
        assert!(
            verifier.contains("由你把任务分支合入目标分支"),
            "验收者缺少通过后合入的责任说明"
        );
        assert!(
            verifier.contains("merge.conflict=true"),
            "验收者缺少合入冲突的上报方式"
        );
        assert!(
            verifier.contains("上一轮待处理问题（本轮必须复核）"),
            "验收者缺少当前待复核问题标题"
        );
        let analysis = render_role(JOB_ROLE_ANALYSIS);
        assert!(
            !analysis.contains("合入由验收者执行"),
            "规划分析不需要执行者的合入说明"
        );
    }

    #[test]
    fn auto_confirmation_mode_is_reflected() {
        let mut data = sample_data(JOB_ROLE_ANALYSIS);
        data.confirm_mode = CONFIRM_AUTO.into();
        let prompt = render(&data);
        assert!(prompt.contains("自动确认模式"), "缺少自动确认说明");
        assert!(prompt.contains("方案返回即视为确认"), "缺少自动确认说明");
    }

    #[test]
    fn planner_plan_messages_are_reduced_to_a_digest() {
        let mut data = sample_data(JOB_ROLE_ANALYSIS);
        let summary = format!("首版方案摘要。{}", "长".repeat(1_500));
        data.messages.push(MessageRow {
            id: "msg-2".into(),
            project_id: "proj-1".into(),
            role: "planner".into(),
            content: format!(
                "{summary}\n\n目标：不应重复的目标\n\n任务：\n- T18 实现地图探索（依赖：无）\n  - 验收：不应进入对话正文"
            ),
            created_at: "2026-01-01T00:01:00Z".into(),
        });
        let prompt = render(&data);
        assert!(prompt.contains("首版方案摘要。"), "缺少方案摘要");
        assert!(
            prompt.contains("其余规划正文与任务清单已省略"),
            "缺少方案正文省略说明"
        );
        assert!(!prompt.contains("T18 实现地图探索"), "任务清单不应进入对话");
        assert!(!prompt.contains("不应重复的目标"), "目标不应在对话中重复");
    }

    #[test]
    fn planner_questions_remain_in_history() {
        let mut data = sample_data(JOB_ROLE_ANALYSIS);
        data.messages.push(MessageRow {
            id: "msg-3".into(),
            project_id: "proj-1".into(),
            role: "planner".into(),
            content: "需要确认采集范围。\n\n- 是否允许在隔离副本运行原版？".into(),
            created_at: "2026-01-01T00:02:00Z".into(),
        });
        let prompt = render(&data);
        assert!(
            prompt.contains("是否允许在隔离副本运行原版"),
            "规划者提问不应被摘要省略"
        );
    }

    #[test]
    fn contract_snapshot_keeps_only_project_level_fields() {
        let data = sample_data(JOB_ROLE_ANALYSIS);
        let contract = serde_json::json!({
            "id": 7,
            "goal": "当前目标契约",
            "proposal": {
                "summary": "方案摘要不应进入契约",
                "acceptance": ["项目验收条款"],
                "assumptions": ["关键假设条款"],
                "tasks": [{
                    "key": "T99",
                    "title": "不应注入的任务标题",
                    "description": "历史任务描述",
                    "acceptance": ["历史任务验收"],
                    "deps": []
                }],
                "replan_impact": {"canceled_task_keys": ["T17"], "high_impact": true}
            }
        });
        let artifacts = serde_json::json!({"root": "/workspace", "items": []});
        let shared = serde_json::json!({});
        let version = serde_json::json!("commit");
        let prompt = render_with_inputs(
            &data,
            Some(&JobInputs {
                contract: &contract,
                artifact_version: &version,
                shared: &shared,
                artifacts: &artifacts,
                review: None,
            }),
        );
        assert!(prompt.contains("当前目标契约"));
        assert!(prompt.contains("项目验收条款"));
        assert!(prompt.contains("关键假设条款"));
        assert!(!prompt.contains("不应注入的任务标题"));
        assert!(!prompt.contains("方案摘要不应进入契约"));
        assert!(!prompt.contains("replan_impact"));
        assert!(!prompt.contains("canceled_task_keys"));
    }

    #[test]
    fn contract_task_overrides_task_record_for_execution_roles() {
        let mut data = sample_data(JOB_ROLE_EXECUTOR);
        let contract = serde_json::json!({
            "id": 9,
            "goal": "当前目标",
            "proposal": {
                "acceptance": ["项目验收"],
                "assumptions": ["关键假设"],
                "tasks": [{
                    "key": "T1",
                    "title": "契约标题",
                    "description": "契约描述",
                    "acceptance": ["契约验收"],
                    "deps": []
                }]
            }
        });
        apply_contract_task(&mut data, &contract);
        let task = data.task.as_ref().unwrap();
        assert_eq!(task.title, "契约标题");
        assert_eq!(task.description, "契约描述");
        assert_eq!(task.acceptance, vec!["契约验收"]);
        assert_eq!(task.guidance, GUIDANCE, "指导属于任务记录，不能被契约覆盖");
        let prompt = render_with_inputs(
            &data,
            Some(&JobInputs {
                contract: &contract,
                artifact_version: &serde_json::json!("commit"),
                shared: &serde_json::json!({}),
                artifacts: &serde_json::json!({}),
                review: None,
            }),
        );
        assert!(prompt.contains("契约标题"));
        assert!(prompt.contains("契约验收"));
        assert!(!prompt.contains(ACCEPTANCE), "旧验收标准不应残留");
    }

    #[test]
    fn acceptance_and_summary_contracts_do_not_repeat_project_criteria() {
        let mut data = sample_data(JOB_ROLE_ACCEPTANCE);
        data.acceptance_criteria = vec!["项目验收条目".into()];
        let contract = serde_json::json!({
            "id": 9,
            "goal": "当前目标",
            "proposal": {
                "acceptance": ["契约里不应重复的验收"],
                "assumptions": ["契约里不应重复的假设"]
            }
        });
        let prompt = render_with_inputs(
            &data,
            Some(&JobInputs {
                contract: &contract,
                artifact_version: &serde_json::json!("commit"),
                shared: &serde_json::json!({}),
                artifacts: &serde_json::json!({}),
                review: None,
            }),
        );
        assert!(prompt.contains("项目验收条目"));
        assert!(!prompt.contains("契约里不应重复的验收"));
        assert!(!prompt.contains("契约里不应重复的假设"));
    }

    #[test]
    fn role_bodies_start_with_named_sections() {
        for (role, heading) in [
            (JOB_ROLE_EXECUTOR, "## 执行轮次"),
            (JOB_ROLE_VERIFIER, "## 验收位置"),
            (JOB_ROLE_ACCEPTANCE, "## 验收范围"),
            (JOB_ROLE_SUMMARY, "## 报告范围"),
        ] {
            let prompt = render_role(role);
            assert!(prompt.contains(heading), "{role} 缺少 {heading}");
        }
    }

    #[test]
    fn executor_prompt_states_round_and_dispatch() {
        let mut data = sample_data(JOB_ROLE_EXECUTOR);
        data.round = 2;
        data.round_dispatch = 3;
        let prompt = render(&data);
        assert!(prompt.contains("第 2 轮，本轮第 3 次执行"));
    }

    #[test]
    fn executor_dependency_handoff_does_not_copy_result_summary() {
        let mut data = sample_data(JOB_ROLE_EXECUTOR);
        data.dependencies[0].summary = "不应出现的完整前置结果".into();
        let prompt = render(&data);
        assert!(prompt.contains("成果已在当前分支"));
        assert!(!prompt.contains("不应出现的完整前置结果"));
    }

    #[test]
    fn acceptance_and_summary_payloads_are_bounded() {
        let long_summary = "任务结果".repeat(500);
        let mut acceptance = sample_data(JOB_ROLE_ACCEPTANCE);
        acceptance.completed_tasks = (1..=20)
            .map(|index| SummaryTaskInfo {
                key: format!("T{index}"),
                title: format!("任务{index}"),
                summary: long_summary.clone(),
            })
            .collect();
        let prompt = render(&acceptance);
        assert!(prompt.contains("其余"), "超长任务摘要应有省略说明");
        assert!(
            prompt.chars().count() < 20_000,
            "项目验收提示词超出预算: {}",
            prompt.chars().count()
        );

        let mut summary = sample_data(JOB_ROLE_SUMMARY);
        summary.acceptance_result = Some("验收证据".repeat(5000));
        let prompt = render(&summary);
        assert!(
            prompt.chars().count() < 25_000,
            "总结提示词超出预算: {}",
            prompt.chars().count()
        );
    }

    #[test]
    fn current_state_separates_task_status_and_dependencies() {
        let mut data = sample_data(JOB_ROLE_ANALYSIS);
        data.task_states.push(TaskStateInfo {
            key: "T3".into(),
            title: "接入渲染".into(),
            status: Some("queued".into()),
            stage: "pending".into(),
            deps: vec!["T1".into()],
            summary: String::new(),
            last_error: Some("缺少 GPU 环境".into()),
        });
        data.task_states.push(TaskStateInfo {
            key: "T4".into(),
            title: "对话虚拟机".into(),
            status: Some("blocked".into()),
            stage: "pending".into(),
            deps: Vec::new(),
            summary: "已将 41 项内存测试跑通，但质量门未通过".into(),
            last_error: None,
        });
        data.task_states.push(TaskStateInfo {
            key: "T5".into(),
            title: "战斗虚拟机".into(),
            status: Some(STATUS_CANCELED.into()),
            stage: "pending".into(),
            deps: Vec::new(),
            summary: "8 项单元测试通过，但真实首战脚本与质量门未核验".into(),
            last_error: None,
        });
        let prompt = render(&data);
        assert!(prompt.contains("## 当前状态"), "缺少当前状态标题");
        assert!(prompt.contains("已完成任务（1）"));
        assert!(prompt.contains("未完成任务（1"));
        assert!(prompt.contains("失败或部分完成（2"));
        assert!(prompt.contains("状态：queued"));
        assert!(prompt.contains("依赖：T1"));
        assert!(prompt.contains("缺少 GPU 环境"));
        assert!(prompt.contains("41 项内存测试跑通"));
        assert!(prompt.contains("已取消任务（1"));
    }

    #[test]
    fn long_conversation_history_is_bounded() {
        let mut data = sample_data(JOB_ROLE_ANALYSIS);
        for index in 0..12 {
            data.messages.push(MessageRow {
                id: format!("msg-{index}"),
                project_id: "proj-1".into(),
                role: "user".into(),
                content: "用户要求".repeat(800),
                created_at: format!("2026-01-01T00:{index:02}:00Z"),
            });
        }
        let prompt = render(&data);
        assert!(prompt.contains("较早对话已省略"), "超长对话应保留省略说明");
        let start = prompt.find("## 项目分析对话").unwrap();
        let end = prompt[start..]
            .find("\n\n## ")
            .map(|offset| start + offset)
            .unwrap_or(prompt.len());
        assert!(
            prompt[start..end].chars().count() < 12_000,
            "对话正文超出预算"
        );
    }
}
