//! Domain rules: identifiers, DAG validation, and the JSON protocol used between
//! DOMO and agent jobs.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::Value;

use crate::models::{
    parse_string_list, JOB_ROLE_ACCEPTANCE, JOB_ROLE_ANALYSIS, JOB_ROLE_REPLAN_REVIEW,
    JOB_ROLE_SUMMARY, ROLE_EXECUTOR, ROLE_VERIFIER,
};

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::new_v4().simple())
}

pub fn short_id(id: &str) -> String {
    id.rsplit('_')
        .next()
        .unwrap_or(id)
        .chars()
        .take(8)
        .collect()
}

pub fn slug(input: &str) -> String {
    let mut out = String::new();
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "task".into()
    } else {
        trimmed.chars().take(40).collect()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlanTask {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub acceptance: Vec<String>,
    #[serde(default)]
    pub deps: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct NormalizedTask {
    pub key: String,
    pub title: String,
    pub description: String,
    pub acceptance: Vec<String>,
    pub deps: Vec<String>,
}

pub const MAX_PLAN_TASKS: usize = 50;
pub const MAX_DERIVED_TASKS: usize = 25;
/// Consecutive project-acceptance failures that may trigger automatic
/// replanning before the project waits for a human decision.
pub const MAX_AUTO_ACCEPTANCE_REPLANS: i64 = 10;

#[derive(Debug, Clone)]
pub enum ParsedResult {
    Questions {
        questions: Vec<String>,
        summary: String,
    },
    AnalysisPlan {
        summary: String,
        goal: Option<String>,
        assumptions: Vec<String>,
        acceptance: Vec<String>,
        tasks: Vec<NormalizedTask>,
    },
    ExecutorDone {
        summary: String,
    },
    ExecutorReplan {
        reason: String,
    },
    ReplanReview {
        decision: String,
        reason: String,
        guidance: String,
        resume_stage: Option<String>,
    },
    ExecutorDerive {
        summary: String,
        tasks: Vec<NormalizedTask>,
    },
    Verdict {
        pass: bool,
        reason: String,
        issues: Vec<String>,
        action: AcceptanceAction,
        merge: Option<MergeReport>,
    },
    Report {
        summary: String,
    },
    ReportPlan {
        plan: ProjectPlan,
    },
    ProjectAcceptance {
        summary: String,
        criteria: Vec<AcceptanceCriterion>,
        issues: Vec<String>,
        replan_reason: String,
        action: AcceptanceAction,
        plan: Option<ProjectPlan>,
    },
}

/// A business disposition, separate from whether the evidence meets the criteria.
#[derive(Debug, Clone, Default)]
pub struct AcceptanceAction {
    pub next_action: String,
    pub guidance: String,
    pub report: String,
}

/// 验收者完成的合入：Git 工作区里由验收者在任务工作树内生成线性候选提交，
/// 由 DOMO 只快进目标分支。冲突未解决时 `commit` 为空，`files` 列出冲突文件。
#[derive(Debug, Clone, Default)]
pub struct MergeReport {
    pub commit: String,
    pub conflict: bool,
    pub files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AcceptanceCriterion {
    pub id: String,
    pub source: String,
    pub criterion: String,
    pub verdict: String,
    pub evidence: Vec<String>,
    pub gap: String,
}

impl AcceptanceCriterion {
    /// A criterion blocks the report only when the agent is still responsible
    /// for closing or verifying it. Human-only checks stay in the report as
    /// pending items instead of causing replan loops.
    pub fn blocks_report(&self) -> bool {
        matches!(self.verdict.as_str(), "unmet" | "unverifiable")
    }
}

#[derive(Debug, Clone)]
pub struct ProjectPlan {
    pub message: String,
    pub goal: Option<String>,
    #[allow(dead_code)]
    pub constraints: Vec<String>,
    pub assumptions: Vec<String>,
    pub acceptance: Vec<String>,
    pub tasks: Vec<NormalizedTask>,
}

struct IssueInput {
    title: String,
    detail: String,
}

fn parse_issues(value: &Value) -> Result<Vec<IssueInput>, String> {
    let Some(items) = value.get("issues") else {
        return Ok(Vec::new());
    };
    let Some(items) = items.as_array() else {
        return Err("issues 必须是数组".into());
    };
    let mut out = Vec::new();
    for item in items {
        match item {
            Value::String(text) => {
                let text = text.trim();
                if text.is_empty() {
                    continue;
                }
                check_len(text, 30, "issue")?;
                out.push(IssueInput {
                    title: text.to_string(),
                    detail: String::new(),
                });
            }
            Value::Object(map) => {
                let title = map
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                if title.is_empty() {
                    return Err("issue 缺少非空 title".into());
                }
                check_len(title, 30, "issue title")?;
                let detail = map
                    .get("detail")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string();
                check_len(&detail, 400, "issue detail")?;
                out.push(IssueInput {
                    title: title.to_string(),
                    detail,
                });
            }
            _ => return Err("issues 必须是字符串或对象".into()),
        }
    }
    Ok(out)
}

pub fn extract_json(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return Some(value);
    }
    if let Some(start) = trimmed.rfind("```json") {
        let rest = &trimmed[start + 7..];
        if let Some(end) = rest.find("```") {
            if let Ok(value) = serde_json::from_str::<Value>(rest[..end].trim()) {
                return Some(value);
            }
        }
    }
    if let Some(start) = trimmed.find('{') {
        if let Some(end) = trimmed.rfind('}') {
            if end > start {
                if let Ok(value) = serde_json::from_str::<Value>(&trimmed[start..=end]) {
                    return Some(value);
                }
            }
        }
    }
    None
}

pub fn parse_result(role: &str, raw: &str) -> Result<ParsedResult, String> {
    let value = extract_json(raw).ok_or_else(|| "结果不是合法 JSON".to_string())?;
    match role {
        JOB_ROLE_ANALYSIS => parse_analysis_result(&value),
        ROLE_EXECUTOR => parse_executor_result(&value),
        ROLE_VERIFIER => parse_verifier_result(&value),
        JOB_ROLE_SUMMARY => parse_report_result(&value),
        JOB_ROLE_ACCEPTANCE => parse_acceptance_result(&value),
        JOB_ROLE_REPLAN_REVIEW => parse_replan_review(&value),
        other => Err(format!("未知作业角色: {other}")),
    }
}

fn parse_replan_review(value: &Value) -> Result<ParsedResult, String> {
    if value.get("kind").and_then(Value::as_str) == Some("plan") {
        let parsed = parse_analysis_result(value)?;
        return if matches!(parsed, ParsedResult::AnalysisPlan { .. }) {
            Ok(parsed)
        } else {
            Err("重规划同意结果必须包含完整 tasks 方案，不能只提问".into())
        };
    }
    if value.get("kind").and_then(Value::as_str) != Some("replan_review") {
        return Err("重规划审批结果 kind 必须为 replan_review".into());
    }
    let decision = string_field(value, "decision").unwrap_or_default();
    if !matches!(decision.as_str(), "reject" | "wait") {
        return Err("拒绝重规划时 decision 必须为 reject 或 wait；同意时必须在本作业返回完整 kind=plan 方案".into());
    }
    let reason =
        string_field(value, "reason").ok_or_else(|| "重规划审批缺少非空 reason".to_string())?;
    let guidance = string_field(value, "guidance").unwrap_or_default();
    if guidance.is_empty() {
        return Err("拒绝或等待重规划时必须提供可执行指导或明确的解除条件 guidance".into());
    }
    Ok(ParsedResult::ReplanReview {
        decision,
        reason,
        guidance,
        resume_stage: match string_field(value, "resume_stage") {
            Some(stage) if !matches!(stage.as_str(), "executing" | "verifying") => {
                return Err("resume_stage 必须是 executing 或 verifying".into());
            }
            stage => stage,
        },
    })
}

fn parse_analysis_result(value: &Value) -> Result<ParsedResult, String> {
    if let Some(reason) = parse_project_failure(value) {
        return Err(reason);
    }
    let kind = value
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let summary = string_field(value, "summary").unwrap_or_default();
    let questions = string_array(value.get("questions"));
    let has_tasks = value.get("tasks").is_some();
    if kind == "questions" || (!questions.is_empty() && !has_tasks) {
        if questions.is_empty() {
            return Err("项目分析结果缺少 questions 数组".to_string());
        }
        return Ok(ParsedResult::Questions { questions, summary });
    }
    let goal = string_field(value, "goal");
    if !matches!(kind, "" | "plan") {
        return Err(format!("未知项目分析结果类型: {kind}"));
    }
    let tasks_value = value
        .get("tasks")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "项目分析结果缺少 tasks 数组".to_string())?;
    let mut raw_tasks = Vec::new();
    for item in tasks_value {
        raw_tasks.push(PlanTask {
            key: string_field(item, "key").unwrap_or_default(),
            title: string_field(item, "title").unwrap_or_default(),
            description: string_field(item, "description").unwrap_or_default(),
            acceptance: string_array(item.get("acceptance")),
            deps: string_array(item.get("deps").or_else(|| item.get("depends_on"))),
        });
    }
    let tasks = validate_plan(raw_tasks)?;
    Ok(ParsedResult::AnalysisPlan {
        summary,
        goal,
        assumptions: string_array(value.get("assumptions")),
        acceptance: string_array(value.get("acceptance")),
        tasks,
    })
}

fn parse_executor_result(value: &Value) -> Result<ParsedResult, String> {
    let kind = value.get("kind").and_then(|v| v.as_str());
    let reason = string_field(value, "reason")
        .or_else(|| string_field(value, "summary"))
        .or_else(|| string_field(value, "error"))
        .unwrap_or_default();
    if kind == Some("replan") {
        return Ok(ParsedResult::ExecutorReplan {
            reason: if reason.is_empty() {
                "执行者请求重新规划".into()
            } else {
                reason
            },
        });
    }
    if kind == Some("derive") {
        let tasks_value = value
            .get("tasks")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "派生结果缺少 tasks 数组".to_string())?;
        let mut raw_tasks = Vec::new();
        for item in tasks_value {
            raw_tasks.push(PlanTask {
                key: string_field(item, "key").unwrap_or_default(),
                title: string_field(item, "title").unwrap_or_default(),
                description: string_field(item, "description").unwrap_or_default(),
                acceptance: string_array(item.get("acceptance")),
                deps: string_array(item.get("deps").or_else(|| item.get("depends_on"))),
            });
        }
        let tasks = validate_derive(raw_tasks)?;
        return Ok(ParsedResult::ExecutorDerive {
            summary: if reason.is_empty() {
                "执行者请求派生子任务".into()
            } else {
                reason
            },
            tasks,
        });
    }
    let summary = string_field(value, "summary")
        .or_else(|| string_field(value, "result"))
        .unwrap_or_else(|| "执行完成".into());
    match kind {
        Some("done") => Ok(ParsedResult::ExecutorDone { summary }),
        // 只接受 done、derive、replan；无法完成时由 replan 交上级判断，
        // 其他取值按任务执行失败重新派发，不能静默当作完成。
        other => Err(match (other, reason.trim().is_empty()) {
            (kind, false) => format!(
                "执行结果 kind 必须是 done、derive 或 replan，实际为 {}：{}",
                kind.unwrap_or("缺失"),
                reason.chars().take(200).collect::<String>()
            ),
            (kind, true) => format!(
                "执行结果 kind 必须是 done、derive 或 replan，实际为 {}",
                kind.unwrap_or("缺失")
            ),
        }),
    }
}

fn parse_verifier_result(value: &Value) -> Result<ParsedResult, String> {
    let result = string_field(value, "result")
        .ok_or_else(|| "验收结果缺少 result，必须是 pass、execute 或 request".to_string())?;
    let parsed = parse_issues(value)?;
    let mut issues: Vec<String> = parsed
        .iter()
        .map(|issue| {
            if issue.detail.is_empty() {
                issue.title.clone()
            } else {
                format!("{}：{}", issue.title, issue.detail)
            }
        })
        .collect();
    let merge = parse_merge_report(value);
    match result.as_str() {
        "pass" => {
            if !issues.is_empty() {
                return Err("验收通过时 issues 必须为空".into());
            }
            if let Some(report) = &merge {
                if report.conflict {
                    return Err("验收通过时 merge.conflict 不能为 true".into());
                }
                if report.commit.trim().is_empty() {
                    return Err("验收通过时 merge.commit 必须是合入的候选提交".into());
                }
            }
            Ok(ParsedResult::Verdict {
                pass: true,
                reason: "验收通过".into(),
                issues,
                action: AcceptanceAction::default(),
                merge,
            })
        }
        "execute" | "request" => {
            if let Some(report) = &merge {
                if report.conflict && !report.files.is_empty() && issues.is_empty() {
                    issues.push(format!("合入冲突未解决：{}", report.files.join("、")));
                }
            }
            if issues.is_empty() {
                return Err(format!("{result} 结果必须至少包含一条 issues"));
            }
            let reason = parsed
                .iter()
                .map(|issue| issue.title.clone())
                .collect::<Vec<_>>()
                .join("；");
            let guidance = parsed
                .iter()
                .map(|issue| {
                    if issue.detail.is_empty() {
                        issue.title.clone()
                    } else {
                        issue.detail.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join("；");
            Ok(ParsedResult::Verdict {
                pass: false,
                reason,
                issues,
                action: AcceptanceAction {
                    next_action: if result == "execute" {
                        "execute".into()
                    } else {
                        "review".into()
                    },
                    guidance,
                    report: String::new(),
                },
                merge,
            })
        }
        other => Err(format!(
            "result 必须是 pass、execute 或 request，实际为 {other}"
        )),
    }
}

/// `merge` 是验收者完成合入后的自述：候选提交、是否冲突未解决、冲突文件。
fn parse_merge_report(value: &Value) -> Option<MergeReport> {
    let merge = value.get("merge")?;
    if merge.is_null() {
        return None;
    }
    let files = merge
        .get("files")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(MergeReport {
        commit: merge
            .get("commit")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string(),
        conflict: merge
            .get("conflict")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        files,
    })
}

/// A project failure reason is user-authored task content, not evidence of
/// provider health. Transport failures come from the agent process instead.
fn parse_project_failure(value: &Value) -> Option<String> {
    let reason = value.get("reason").and_then(|v| v.as_str())?;
    (!reason.trim().is_empty()).then(|| reason.trim().to_string())
}

fn parse_report_result(value: &Value) -> Result<ParsedResult, String> {
    if let Some(reason) = parse_project_failure(value) {
        return Err(reason);
    }
    if value.get("kind").and_then(Value::as_str) == Some("plan") {
        return Ok(ParsedResult::ReportPlan {
            plan: parse_plan_value(value)?,
        });
    }
    let summary = string_field(value, "report")
        .or_else(|| string_field(value, "summary"))
        .ok_or_else(|| "总结结果缺少 report 内容".to_string())?;
    Ok(ParsedResult::Report { summary })
}

fn parse_plan_value(plan: &Value) -> Result<ProjectPlan, String> {
    let tasks_value = plan
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or_else(|| "plan 缺少 tasks 数组".to_string())?;
    let mut raw_tasks = Vec::new();
    for item in tasks_value {
        raw_tasks.push(PlanTask {
            key: string_field(item, "key").unwrap_or_default(),
            title: string_field(item, "title").unwrap_or_default(),
            description: string_field(item, "description").unwrap_or_default(),
            acceptance: string_array(item.get("acceptance")),
            deps: string_array(item.get("deps")),
        });
    }
    Ok(ProjectPlan {
        message: string_field(plan, "message").unwrap_or_default(),
        goal: string_field(plan, "goal"),
        constraints: string_array(plan.get("constraints")),
        assumptions: string_array(plan.get("assumptions")),
        acceptance: string_array(plan.get("acceptance")),
        tasks: validate_plan(raw_tasks)?,
    })
}

fn parse_acceptance_result(value: &Value) -> Result<ParsedResult, String> {
    if let Some(reason) = parse_project_failure(value) {
        return Err(reason);
    }
    let result = string_field(value, "result")
        .ok_or_else(|| "项目验收结果缺少 result，必须是 deliver 或 execute".to_string())?;
    let parsed = parse_issues(value)?;
    let issues: Vec<String> = parsed
        .iter()
        .map(|issue| {
            if issue.detail.is_empty() {
                issue.title.clone()
            } else {
                format!("{}：{}", issue.title, issue.detail)
            }
        })
        .collect();
    match result.as_str() {
        "deliver" => {
            let report = string_field(value, "report")
                .ok_or_else(|| "deliver 必须提交非空 report".to_string())?;
            if value.get("plan").is_some() {
                return Err("deliver 不能同时提交 plan".into());
            }
            let summary = report
                .lines()
                .next()
                .unwrap_or("项目验收通过")
                .chars()
                .take(80)
                .collect();
            Ok(ParsedResult::ProjectAcceptance {
                summary,
                criteria: Vec::new(),
                issues,
                replan_reason: String::new(),
                action: AcceptanceAction {
                    next_action: "report".into(),
                    guidance: String::new(),
                    report,
                },
                plan: None,
            })
        }
        "execute" => {
            if issues.is_empty() {
                return Err("execute 必须至少包含一条 issues".into());
            }
            if value.get("report").is_some() {
                return Err("execute 不能同时提交 report".into());
            }
            let plan = value
                .get("plan")
                .ok_or_else(|| "execute 必须提交完整 plan".to_string())?;
            let plan = parse_plan_value(plan)?;
            let gap = issues.join("；");
            Ok(ParsedResult::ProjectAcceptance {
                plan: Some(plan),
                summary: "项目验收需要更多 Agent 工作".into(),
                criteria: vec![AcceptanceCriterion {
                    id: "A1".into(),
                    source: "goal".into(),
                    criterion: "项目验收".into(),
                    verdict: "unmet".into(),
                    evidence: Vec::new(),
                    gap: gap.clone(),
                }],
                issues,
                replan_reason: gap.clone(),
                action: AcceptanceAction {
                    next_action: "replan".into(),
                    guidance: gap,
                    report: String::new(),
                },
            })
        }
        other => Err(format!("result 必须是 deliver 或 execute，实际为 {other}")),
    }
}

fn check_len(text: &str, max: usize, label: &str) -> Result<(), String> {
    if text.chars().count() > max {
        Err(format!("{label} 不能超过 {max} 字"))
    } else {
        Ok(())
    }
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn string_array(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                Value::String(text) => {
                    let text = text.trim();
                    (!text.is_empty()).then(|| text.to_string())
                }
                other => Some(other.to_string()),
            })
            .collect(),
        Some(Value::String(text)) => parse_string_list(text),
        _ => Vec::new(),
    }
}

/// Trims each dependency, drops empties, and keeps the first occurrence of
/// every value so duplicate deps never reach task deps, prompts, or the DAG.
fn normalize_deps(deps: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for item in deps {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        if seen.insert(item.to_string()) {
            result.push(item.to_string());
        }
    }
    result
}

pub fn validate_plan(raw_tasks: Vec<PlanTask>) -> Result<Vec<NormalizedTask>, String> {
    if raw_tasks.is_empty() {
        return Err("规划结果没有任何任务".into());
    }
    if raw_tasks.len() > MAX_PLAN_TASKS {
        return Err(format!("单个计划最多支持 {MAX_PLAN_TASKS} 个任务"));
    }
    let mut tasks = Vec::new();
    let mut used_keys = HashSet::new();
    for (index, raw) in raw_tasks.into_iter().enumerate() {
        let mut key = raw.key.trim().to_string();
        if key.is_empty() {
            key = format!("T{}", index + 1);
        }
        if key.len() > 32 {
            return Err(format!("任务 key 过长: {key}"));
        }
        if !used_keys.insert(key.clone()) {
            return Err(format!("任务 key 重复: {key}"));
        }
        let title = raw.title.trim().to_string();
        if title.is_empty() {
            return Err(format!("任务 {key} 缺少标题"));
        }
        let description = raw.description.trim().to_string();
        if description.is_empty() {
            return Err(format!("任务 {key} 缺少描述"));
        }
        let acceptance: Vec<String> = raw
            .acceptance
            .into_iter()
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect();
        if acceptance.is_empty() {
            return Err(format!("任务 {key} 缺少验收标准"));
        }
        let deps = normalize_deps(raw.deps);
        tasks.push(NormalizedTask {
            key,
            title,
            description,
            acceptance,
            deps,
        });
    }
    let keys: HashSet<String> = tasks.iter().map(|task| task.key.clone()).collect();
    for task in &tasks {
        for dep in &task.deps {
            if dep == &task.key {
                return Err(format!("任务 {} 不能依赖自身", task.key));
            }
            if !keys.contains(dep) {
                return Err(format!("任务 {} 依赖了不存在的任务 {}", task.key, dep));
            }
        }
    }
    detect_cycle(&tasks)?;
    Ok(tasks)
}

/// Assigns globally unique keys to a plan. Keys that do not collide with any
/// existing task in the project are kept; colliding keys move to the next free
/// `T<n>` numbers. Dependency references are rewritten with the same mapping so
/// the DAG stays consistent.
pub fn reserve_plan_keys(
    tasks: Vec<NormalizedTask>,
    taken: &HashSet<String>,
) -> (Vec<NormalizedTask>, HashMap<String, String>) {
    let mut used = taken.clone();
    let mut next = next_task_number(&used);
    let mut mapping = HashMap::new();

    for task in &tasks {
        let key = if used.contains(&task.key) {
            loop {
                let candidate = format!("T{next}");
                next += 1;
                if !used.contains(&candidate) {
                    break candidate;
                }
            }
        } else {
            task.key.clone()
        };
        used.insert(key.clone());
        if key != task.key {
            mapping.insert(task.key.clone(), key);
        }
    }

    let remapped = tasks
        .into_iter()
        .map(|task| NormalizedTask {
            key: mapping
                .get(&task.key)
                .cloned()
                .unwrap_or_else(|| task.key.clone()),
            deps: task
                .deps
                .into_iter()
                .map(|dep| mapping.get(&dep).cloned().unwrap_or(dep))
                .collect(),
            ..task
        })
        .collect();

    (remapped, mapping)
}

fn next_task_number(used: &HashSet<String>) -> u128 {
    used.iter()
        .filter_map(|key| key.strip_prefix('T'))
        .filter_map(|number| number.parse::<u128>().ok())
        .max()
        .map(|max| max + 1)
        .unwrap_or(1)
}

pub fn validate_derive(raw_tasks: Vec<PlanTask>) -> Result<Vec<NormalizedTask>, String> {
    if raw_tasks.is_empty() {
        return Err("派生请求至少需要 1 个子任务".into());
    }
    if raw_tasks.len() > MAX_DERIVED_TASKS {
        return Err(format!("单次派生最多支持 {MAX_DERIVED_TASKS} 个子任务"));
    }
    let mut tasks = Vec::new();
    let mut used_keys = HashSet::new();
    for raw in raw_tasks {
        let key = raw.key.trim().to_string();
        if key.is_empty() {
            return Err("派生任务缺少 key".into());
        }
        if key.len() > 32 {
            return Err(format!("派生任务 key 过长: {key}"));
        }
        if !used_keys.insert(key.clone()) {
            return Err(format!("派生任务 key 重复: {key}"));
        }
        let title = raw.title.trim().to_string();
        if title.is_empty() {
            return Err(format!("派生任务 {key} 缺少标题"));
        }
        let description = raw.description.trim().to_string();
        if description.is_empty() {
            return Err(format!("派生任务 {key} 缺少描述"));
        }
        let acceptance: Vec<String> = raw
            .acceptance
            .into_iter()
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect();
        if acceptance.is_empty() {
            return Err(format!("派生任务 {key} 缺少验收标准"));
        }
        let deps = normalize_deps(raw.deps);
        tasks.push(NormalizedTask {
            key,
            title,
            description,
            acceptance,
            deps,
        });
    }
    validate_derived_dependencies(&tasks)?;
    Ok(tasks)
}

/// A derivation is a closed DAG: references outside this batch (including the
/// parent) would bypass its scope or create a parent/child dependency cycle.
fn validate_derived_dependencies(tasks: &[NormalizedTask]) -> Result<(), String> {
    let keys: HashSet<&str> = tasks.iter().map(|task| task.key.as_str()).collect();
    for task in tasks {
        for dep in &task.deps {
            if dep == &task.key {
                return Err(format!("派生任务 {} 不能依赖自身", task.key));
            }
            if !keys.contains(dep.as_str()) {
                return Err(format!(
                    "派生任务 {} 的 deps 引用了本批次以外的任务 {dep}",
                    task.key
                ));
            }
        }
    }
    detect_cycle(tasks)
}

pub fn validate_derive_scope(
    parent_is_derived: bool,
    active_keys: &HashSet<String>,
    tasks: &[NormalizedTask],
) -> Result<(), String> {
    if parent_is_derived {
        return Err("派生任务不能再次派生".into());
    }
    if tasks.is_empty() {
        return Err("派生请求至少需要 1 个子任务".into());
    }
    if tasks.len() > MAX_DERIVED_TASKS {
        return Err(format!("单次派生最多支持 {MAX_DERIVED_TASKS} 个子任务"));
    }
    let mut seen = HashSet::new();
    for task in tasks {
        if task.description.trim().is_empty() {
            return Err(format!("派生任务 {} 缺少描述", task.key));
        }
        if task.acceptance.is_empty() {
            return Err(format!("派生任务 {} 缺少验收标准", task.key));
        }
        if active_keys.contains(&task.key) {
            return Err(format!("派生任务 key 已存在: {}", task.key));
        }
        if !seen.insert(task.key.clone()) {
            return Err(format!("派生任务 key 重复: {}", task.key));
        }
    }
    validate_derived_dependencies(tasks)
}

fn detect_cycle(tasks: &[NormalizedTask]) -> Result<(), String> {
    let map: HashMap<&str, &NormalizedTask> =
        tasks.iter().map(|task| (task.key.as_str(), task)).collect();
    fn visit<'a>(
        key: &'a str,
        map: &HashMap<&'a str, &'a NormalizedTask>,
        visiting: &mut HashSet<&'a str>,
        done: &mut HashSet<&'a str>,
    ) -> Result<(), String> {
        if done.contains(key) {
            return Ok(());
        }
        if !visiting.insert(key) {
            return Err(format!("任务依赖存在环: {key}"));
        }
        if let Some(task) = map.get(key) {
            for dep in &task.deps {
                visit(dep, map, visiting, done)?;
            }
        }
        visiting.remove(key);
        done.insert(key);
        Ok(())
    }
    let mut visiting = HashSet::new();
    let mut done = HashSet::new();
    for task in tasks {
        visit(&task.key, &map, &mut visiting, &mut done)?;
    }
    Ok(())
}

pub fn deps_complete(deps: &[String], completed: &HashSet<String>) -> bool {
    deps.iter().all(|dep| completed.contains(dep))
}

/// Failure categories drive agent selection: rate limits and exhausted
/// transient retries cool an agent down, permanent errors move to the next
/// agent immediately, protocol failures block after the continuation budget,
/// and task-level failures use the task retry budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    RateLimit,
    Transient,
    Permanent,
    Protocol,
    Task,
}

impl FailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FailureKind::RateLimit => crate::models::FAILURE_RATE_LIMIT,
            FailureKind::Transient => crate::models::FAILURE_TRANSIENT,
            FailureKind::Permanent => crate::models::FAILURE_PERMANENT,
            FailureKind::Protocol => crate::models::FAILURE_PROTOCOL,
            FailureKind::Task => crate::models::FAILURE_TASK,
        }
    }

    pub fn is_agent_failure(self) -> bool {
        matches!(
            self,
            FailureKind::RateLimit | FailureKind::Transient | FailureKind::Permanent
        )
    }

    /// 从持久化的失败分类恢复；未知取值按临时故障处理。
    pub fn parse(value: &str) -> Option<FailureKind> {
        match value {
            crate::models::FAILURE_RATE_LIMIT => Some(FailureKind::RateLimit),
            crate::models::FAILURE_TRANSIENT => Some(FailureKind::Transient),
            crate::models::FAILURE_PERMANENT => Some(FailureKind::Permanent),
            crate::models::FAILURE_PROTOCOL => Some(FailureKind::Protocol),
            crate::models::FAILURE_TASK => Some(FailureKind::Task),
            _ => None,
        }
    }
}

pub fn classify_failure(reason: &str, process_failure: bool) -> FailureKind {
    // A successful process reports task content, not transport evidence. Source
    // references and business terminology must not affect provider backoff.
    if !process_failure {
        // 执行结果只有 done、derive、replan；其他取值说明执行者没有完成交付，
        // 按任务执行失败重新派发，而不是当作协议故障停住。
        if unknown_result_kind_error(reason) {
            return FailureKind::Task;
        }
        return if reason.starts_with("Agent 没有写 result.json")
            || reason.starts_with("结果协议不合法")
            || reason.starts_with("派生请求不合法:")
        {
            FailureKind::Protocol
        } else {
            FailureKind::Task
        };
    }
    let lowered = reason.to_lowercase();
    if contains_status_code(&lowered, "429")
        || contains_any(
            &lowered,
            &[
                "rate limit",
                "rate-limit",
                "ratelimit",
                "rate_limit",
                "too many requests",
                "quota",
                "限流",
                "请求过多",
            ],
        )
    {
        return FailureKind::RateLimit;
    }
    if contains_status_code(&lowered, "401")
        || contains_status_code(&lowered, "403")
        || contains_any(
            &lowered,
            &[
                "永久错误",
                "permanent",
                "unauthorized",
                "forbidden",
                "invalid api key",
                "invalid_request",
                "配置无效",
                "不可恢复",
            ],
        )
    {
        return FailureKind::Permanent;
    }
    if process_failure
        || contains_status_code(&lowered, "502")
        || contains_status_code(&lowered, "503")
        || contains_status_code(&lowered, "504")
        || contains_any(
            &lowered,
            &[
                "timeout",
                "timed out",
                "超时",
                "temporar",
                "unavailable",
                "overloaded",
                "connection",
                "network",
                "broken pipe",
                "provider",
            ],
        )
    {
        return FailureKind::Transient;
    }
    FailureKind::Task
}

/// Valid executor failure results are task outcomes even if their user-authored
/// reason happens to look like a DOMO diagnostic.
pub fn classify_job_failure(
    role: &str,
    raw: Option<&str>,
    reason: &str,
    process_failure: bool,
) -> FailureKind {
    if !process_failure
        && raw.is_some_and(|raw| {
            matches!(
                role,
                crate::models::JOB_ROLE_ANALYSIS
                    | crate::models::JOB_ROLE_ACCEPTANCE
                    | crate::models::JOB_ROLE_SUMMARY
            ) && extract_json(raw).is_some_and(|value| parse_project_failure(&value).is_some())
        })
    {
        FailureKind::Task
    } else {
        classify_failure(reason, process_failure)
    }
}

/// 执行结果只有 done、derive、replan；其他取值属于任务执行失败，不在同一
/// 作业内继续追加纠错提示，直接按新作业重新派发。
pub fn unknown_result_kind_error(error: &str) -> bool {
    error.contains("执行结果 kind 必须是")
}

/// 连续作业失败计入任务预算的范围：没有交付的执行结果与可重试的基础设施失败
/// 都算一次失败；限流与可换人的永久错误只影响选人，不消耗这个预算。
pub fn counts_consecutive_failure(kind: FailureKind) -> bool {
    matches!(kind, FailureKind::Task | FailureKind::Transient)
}

pub fn task_failure_attempts(attempts: i64, kind: FailureKind) -> i64 {
    if counts_consecutive_failure(kind) {
        attempts + 1
    } else {
        attempts
    }
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

/// Matches an HTTP status code as a standalone token so timestamps and file
/// sizes do not become failure signals.
pub(crate) fn contains_status_code(text: &str, code: &str) -> bool {
    text.match_indices(code).any(|(index, _)| {
        let before = text[..index].chars().next_back();
        let after = text[index + code.len()..].chars().next();
        !before.is_some_and(|ch| ch.is_ascii_alphanumeric())
            && !after.is_some_and(|ch| ch.is_ascii_alphanumeric())
    })
}

/// 限流与临时故障的默认冷却集中定义，环境变量可覆盖。
pub const DEFAULT_RATE_LIMIT_COOLDOWN_SECS: i64 = 30 * 60;
pub const DEFAULT_TRANSIENT_COOLDOWN_MINS: i64 = 30;

/// Rate limits may carry their own retry window. The default is 30 minutes.
pub fn rate_limit_cooldown(reason: &str) -> chrono::Duration {
    let default_secs = std::env::var("DOMO_RATE_LIMIT_COOLDOWN_SECS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_RATE_LIMIT_COOLDOWN_SECS);
    let secs = parse_retry_after(reason).unwrap_or(default_secs);
    chrono::Duration::seconds(secs.clamp(1, 24 * 60 * 60))
}

/// 连续临时故障达到阈值后的冷却，与限流默认值共用同一常量来源。
pub fn transient_cooldown() -> chrono::Duration {
    let mins = std::env::var("DOMO_TRANSIENT_COOLDOWN_MINS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_TRANSIENT_COOLDOWN_MINS);
    chrono::Duration::minutes(mins)
}

pub fn transient_retry_limit() -> i64 {
    std::env::var("DOMO_TRANSIENT_RETRY_LIMIT")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(3)
}

fn parse_retry_after(reason: &str) -> Option<i64> {
    let lowered = reason.to_lowercase();
    // 毫秒标记必须先于秒级标记匹配：`retry_after_ms` 含 `retry_after` 前缀，
    // 先按秒解析会把窗口放大 1000 倍。毫秒值只取紧跟标记的数字，不做单位换算。
    for marker in ["retry_after_ms", "retry-after-ms", "retryafterms"] {
        if let Some(position) = lowered.find(marker) {
            if let Some(millis) = parse_millis(&lowered[position + marker.len()..]) {
                return Some((millis + 999) / 1000);
            }
        }
    }
    for marker in [
        "retry after",
        "retry_after",
        "retry-after",
        "reset after",
        "reset_after",
        "reset-after",
    ] {
        if let Some(position) = lowered.find(marker) {
            if let Some(secs) = parse_amount(&lowered[position + marker.len()..]) {
                return Some(secs);
            }
        }
    }
    for marker in ["分钟后", "分钟", "minute", "min ", "hour", "小时"] {
        if let Some(position) = lowered.find(marker) {
            let start = lowered[..position]
                .rfind(|ch: char| !ch.is_ascii_digit())
                .map(|index| index + 1)
                .unwrap_or(0);
            if let Ok(value) = lowered[start..position].trim().parse::<i64>() {
                let multiplier = if marker.contains("小时") || marker.contains("hour") {
                    3600
                } else {
                    60
                };
                return Some(value * multiplier);
            }
        }
    }
    None
}

/// 毫秒字段的值可能紧跟 JSON 的引号、逗号与花括号，只取前导数字。
fn parse_millis(text: &str) -> Option<i64> {
    let digits: String = text
        .trim_start_matches(|ch: char| {
            ch.is_whitespace() || ch == '=' || ch == ':' || ch == '：' || ch == '"'
        })
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect();
    digits.parse::<i64>().ok()
}

fn parse_amount(text: &str) -> Option<i64> {
    let mut chars = text.chars().skip_while(|ch| {
        ch.is_whitespace() || *ch == '=' || *ch == ':' || *ch == '：' || *ch == '后'
    });
    let mut digits = String::new();
    for ch in chars.by_ref() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            break;
        }
    }
    let value = digits.parse::<i64>().ok()?;
    let unit: String = chars
        .by_ref()
        .skip_while(|ch| ch.is_whitespace())
        .take_while(|ch| {
            ch.is_ascii_alphabetic() || *ch == '小' || *ch == '时' || *ch == '分' || *ch == '钟'
        })
        .collect();
    let unit = unit.to_lowercase();
    if unit.starts_with('h') || unit.contains('时') {
        Some(value * 3600)
    } else if unit.starts_with('m') || unit.contains("分") {
        Some(value * 60)
    } else {
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_cycle() {
        let result = validate_plan(vec![task("A", &["B"]), task("B", &["A"])]);
        assert!(result.is_err());
    }

    #[test]
    fn rejects_missing_dependency() {
        let result = validate_plan(vec![task("A", &["Z"])]);
        assert!(result.is_err());
    }

    #[test]
    fn accepts_plan_at_task_limit() {
        let tasks: Vec<PlanTask> = (1..=MAX_PLAN_TASKS)
            .map(|index| task(&format!("T{index}"), &[]))
            .collect();
        assert_eq!(validate_plan(tasks).unwrap().len(), MAX_PLAN_TASKS);
    }

    #[test]
    fn rejects_plan_over_task_limit() {
        let tasks: Vec<PlanTask> = (1..=MAX_PLAN_TASKS + 1)
            .map(|index| task(&format!("T{index}"), &[]))
            .collect();
        assert!(validate_plan(tasks).is_err());
    }

    #[test]
    fn accepts_dag_and_fills_keys() {
        let mut first = task("", &[]);
        first.key.clear();
        let mut second = task("B", &["T1"]);
        second.key.clear();
        let result = validate_plan(vec![first, second]).unwrap();
        assert_eq!(result[0].key, "T1");
        assert_eq!(result[1].key, "T2");
    }

    #[test]
    fn keeps_plan_keys_when_they_do_not_collide() {
        let taken = HashSet::new();
        let (tasks, mapping) = reserve_plan_keys(
            vec![normalized("P1", &[]), normalized("P2", &["P1"])],
            &taken,
        );
        assert_eq!(tasks[0].key, "P1");
        assert_eq!(tasks[1].key, "P2");
        assert_eq!(tasks[1].deps, vec!["P1"]);
        assert!(mapping.is_empty());
    }

    #[test]
    fn renames_colliding_plan_keys_and_rewrites_deps() {
        let taken: HashSet<String> = ["T1", "T2", "T3"]
            .iter()
            .map(|key| key.to_string())
            .collect();
        let (tasks, mapping) = reserve_plan_keys(
            vec![normalized("T1", &[]), normalized("T2", &["T1"])],
            &taken,
        );
        assert_eq!(tasks[0].key, "T4");
        assert_eq!(tasks[1].key, "T5");
        assert_eq!(tasks[1].deps, vec!["T4"]);
        assert_eq!(mapping["T1"], "T4");
        assert_eq!(mapping["T2"], "T5");
    }

    #[test]
    fn renames_keys_reserved_by_earlier_tasks_in_the_same_plan() {
        let taken: HashSet<String> = ["T1"].iter().map(|key| key.to_string()).collect();
        let (tasks, mapping) =
            reserve_plan_keys(vec![normalized("T1", &[]), normalized("T2", &[])], &taken);
        assert_eq!(tasks[0].key, "T2");
        assert_eq!(tasks[1].key, "T3");
        assert_eq!(mapping["T1"], "T2");
        assert_eq!(mapping["T2"], "T3");
    }

    #[test]
    fn renames_non_numeric_collisions_to_the_next_t_number() {
        let taken: HashSet<String> = ["setup"].iter().map(|key| key.to_string()).collect();
        let (tasks, _) = reserve_plan_keys(vec![normalized("setup", &[])], &taken);
        assert_eq!(tasks[0].key, "T1");
    }

    #[test]
    fn parses_analysis_plan_from_fence() {
        let raw = r#"done
```json
{"kind":"plan","summary":"s","goal":"g","assumptions":["a"],"acceptance":["b"],"tasks":[{"key":"T1","title":"a","description":"b","acceptance":["c"],"deps":[]}],"skip_confirmation":true}
```"#;
        match parse_result(JOB_ROLE_ANALYSIS, raw).unwrap() {
            ParsedResult::AnalysisPlan {
                goal,
                assumptions,
                acceptance,
                tasks,
                ..
            } => {
                assert_eq!(goal.as_deref(), Some("g"));
                assert_eq!(assumptions, vec!["a"]);
                assert_eq!(acceptance, vec!["b"]);
                assert_eq!(tasks.len(), 1);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn parses_questions() {
        let raw = r#"{"kind":"questions","questions":["what?"]}"#;
        match parse_result(JOB_ROLE_ANALYSIS, raw).unwrap() {
            ParsedResult::Questions { questions, .. } => assert_eq!(questions, vec!["what?"]),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn rejects_empty_analysis_plan() {
        let raw = r#"{"kind":"plan","tasks":[]}"#;
        assert!(parse_result(JOB_ROLE_ANALYSIS, raw).is_err());
    }

    #[test]
    fn parses_executor_replan_request() {
        let raw = r#"{"kind":"replan","reason":"原计划与仓库现状冲突"}"#;
        match parse_result(ROLE_EXECUTOR, raw).unwrap() {
            ParsedResult::ExecutorReplan { reason } => {
                assert_eq!(reason, "原计划与仓库现状冲突")
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn replan_decision_requires_guidance_or_a_complete_plan() {
        for decision in ["reject", "wait"] {
            assert!(parse_result(
                JOB_ROLE_REPLAN_REVIEW,
                &format!(r#"{{"kind":"replan_review","decision":"{decision}","reason":"依据"}}"#)
            )
            .is_err());
            assert!(matches!(parse_result(JOB_ROLE_REPLAN_REVIEW, &format!(r#"{{"kind":"replan_review","decision":"{decision}","reason":"依据","guidance":"可执行指导"}}"#)).unwrap(), ParsedResult::ReplanReview { .. }));
        }
        assert!(parse_result(
            JOB_ROLE_REPLAN_REVIEW,
            r#"{"kind":"replan_review","decision":"approve","reason":"需要重规划"}"#
        )
        .is_err());
        assert!(parse_result(JOB_ROLE_REPLAN_REVIEW, r#"{"kind":"plan","tasks":[]}"#).is_err());
        assert!(matches!(parse_result(JOB_ROLE_REPLAN_REVIEW, r#"{"kind":"plan","tasks":[{"key":"T1","title":"替代任务","description":"明确范围","acceptance":["产物存在"]}]}"#).unwrap(), ParsedResult::AnalysisPlan { .. }));
    }

    fn task(key: &str, deps: &[&str]) -> PlanTask {
        PlanTask {
            key: key.into(),
            title: format!("任务 {key}"),
            description: "完成测试任务".into(),
            acceptance: vec!["产物存在".into()],
            deps: deps.iter().map(|v| v.to_string()).collect(),
        }
    }

    fn derive_task(key: &str, deps: &[&str]) -> PlanTask {
        PlanTask {
            key: key.into(),
            title: format!("派生 {key}"),
            description: "完成派生子任务".into(),
            acceptance: vec!["产物存在".into()],
            deps: deps.iter().map(|v| v.to_string()).collect(),
        }
    }

    fn normalized(key: &str, deps: &[&str]) -> NormalizedTask {
        NormalizedTask {
            key: key.into(),
            title: format!("派生 {key}"),
            description: "完成派生子任务".into(),
            acceptance: vec!["产物存在".into()],
            deps: deps.iter().map(|v| v.to_string()).collect(),
        }
    }

    #[test]
    fn parses_executor_derive_request() {
        let raw = r#"{"kind":"derive","summary":"拆分","tasks":[
            {"key":"T1.1","title":"a","description":"b","acceptance":["c"],"deps":[]},
            {"key":"T1.2","title":"d","description":"e","acceptance":["f"],"deps":[" T1.1 ","T1.1",""]}
        ]}"#;
        match parse_result(ROLE_EXECUTOR, raw).unwrap() {
            ParsedResult::ExecutorDerive { summary, tasks } => {
                assert_eq!(summary, "拆分");
                assert_eq!(tasks.len(), 2);
                assert!(tasks[0].deps.is_empty());
                assert_eq!(tasks[1].deps, vec!["T1.1"]);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn rejects_derive_with_external_dependencies() {
        let raw = r#"{"kind":"derive","summary":"拆分","tasks":[
            {"key":"T1.1","title":"a","description":"b","acceptance":["c"],"deps":["T1"]}
        ]}"#;
        assert!(parse_result(ROLE_EXECUTOR, raw).is_err());
    }

    #[test]
    fn derivation_rejects_self_dependency_cycles_and_external_references() {
        let active = HashSet::from(["T1".to_string(), "T2".to_string()]);
        for tasks in [
            vec![derive_task("T1.1", &["T1.1"])],
            vec![
                derive_task("T1.1", &["T1.2"]),
                derive_task("T1.2", &["T1.1"]),
            ],
            vec![derive_task("T1.1", &["T2"])],
            vec![derive_task("T1.1", &["T1"])],
            vec![derive_task("T1.1", &["missing"])],
        ] {
            let normalized: Vec<_> = tasks
                .iter()
                .map(|task| NormalizedTask {
                    key: task.key.clone(),
                    title: task.title.clone(),
                    description: task.description.clone(),
                    acceptance: task.acceptance.clone(),
                    deps: task.deps.clone(),
                })
                .collect();
            assert!(validate_derive_scope(false, &active, &normalized).is_err());
            assert!(validate_derive(tasks).is_err());
        }
        let tasks = validate_derive(vec![
            derive_task("T1.3", &["T1.1", "T1.2"]),
            derive_task("T1.2", &["T1.1"]),
            derive_task("T1.1", &[]),
        ])
        .unwrap();
        assert!(validate_derive_scope(false, &active, &tasks).is_ok());
    }

    #[test]
    fn rejects_derive_over_limit() {
        let tasks: Vec<PlanTask> = (1..=MAX_DERIVED_TASKS + 1)
            .map(|index| derive_task(&format!("T1.{index}"), &[]))
            .collect();
        assert!(validate_derive(tasks).is_err());
    }

    #[test]
    fn rejects_derive_duplicate_keys() {
        let tasks = vec![derive_task("T1.1", &[]), derive_task("T1.1", &[])];
        assert!(validate_derive(tasks).is_err());
    }

    #[test]
    fn rejects_derive_missing_fields() {
        let mut missing_description = derive_task("T1.1", &[]);
        missing_description.description.clear();
        assert!(validate_derive(vec![missing_description]).is_err());

        let mut missing_acceptance = derive_task("T1.2", &[]);
        missing_acceptance.acceptance.clear();
        assert!(validate_derive(vec![missing_acceptance]).is_err());

        let mut missing_key = derive_task("", &[]);
        missing_key.key.clear();
        assert!(validate_derive(vec![missing_key]).is_err());
    }

    #[test]
    fn rejects_derive_from_derived_task() {
        let active: HashSet<String> = HashSet::new();
        let error = validate_derive_scope(true, &active, &[normalized("T1.1", &[])]);
        assert!(error.is_err());
    }

    #[test]
    fn rejects_derive_key_collision_with_active_task() {
        let active: HashSet<String> = ["T2".to_string()].into_iter().collect();
        let error = validate_derive_scope(false, &active, &[normalized("T2", &[])]);
        assert!(error.is_err());
    }

    #[test]
    fn accepts_parallel_sibling_derivation() {
        let active: HashSet<String> = ["T1".to_string()].into_iter().collect();
        let result = validate_derive_scope(
            false,
            &active,
            &[normalized("T1.1", &[]), normalized("T1.2", &[])],
        );
        assert!(result.is_ok());
    }

    #[test]
    fn deps_complete_checks_all() {
        let completed: HashSet<String> = ["A".to_string()].into_iter().collect();
        assert!(deps_complete(&["A".into()], &completed));
        assert!(!deps_complete(&["A".into(), "B".into()], &completed));
    }

    #[test]
    fn plan_collapses_duplicate_dependencies() {
        let result = validate_plan(vec![
            task("A", &[]),
            task("B", &[]),
            task("C", &["B", "A", "B"]),
        ])
        .unwrap();
        assert_eq!(result[2].deps, vec!["B".to_string(), "A".to_string()]);
    }

    #[test]
    fn slug_is_stable() {
        assert_eq!(slug("Hello World!"), "hello-world");
        assert_eq!(slug("***"), "task");
    }

    #[test]
    fn classifies_rate_limit_transient_and_permanent() {
        assert_eq!(
            classify_failure("HTTP 429 too many requests", true),
            FailureKind::RateLimit
        );
        assert_eq!(
            classify_failure("provider temporarily unavailable", true),
            FailureKind::Transient
        );
        assert_eq!(
            classify_failure("Agent 作业超时", true),
            FailureKind::Transient
        );
        assert_eq!(
            classify_failure("Request timed out after 30s", true),
            FailureKind::Transient
        );
        assert_eq!(
            classify_failure("Request timed out after 30s", false),
            FailureKind::Task
        );
        assert_eq!(
            classify_failure("Agent 作业卡死：连续 60 秒无输出或进度", true),
            FailureKind::Transient
        );
        assert_eq!(
            classify_failure("永久错误：Agent 配置无效", true),
            FailureKind::Permanent
        );
        assert_eq!(
            classify_failure("Agent 没有写 result.json", false),
            FailureKind::Protocol
        );
        assert_eq!(
            classify_failure("结果协议不合法: 缺少 done", false),
            FailureKind::Protocol
        );
        assert_eq!(
            classify_failure("mock 首次执行失败", false),
            FailureKind::Task
        );
    }

    #[test]
    fn ignores_status_codes_embedded_in_numbers() {
        let reason = "Agent 进程退出码 Some(1): {\"timestamp\":1793430854011,\"size\":2403}";
        assert_eq!(classify_failure(reason, true), FailureKind::Transient);
        assert_eq!(
            classify_failure("request id 14290", false),
            FailureKind::Task
        );
    }

    #[test]
    fn classifies_standalone_provider_status_codes() {
        assert_eq!(
            classify_failure(r#"{"status":429}"#, true),
            FailureKind::RateLimit
        );
        assert_eq!(classify_failure("HTTP 401", true), FailureKind::Permanent);
        assert_eq!(classify_failure("HTTP 403", true), FailureKind::Permanent);
        assert_eq!(classify_failure("HTTP 503", true), FailureKind::Transient);
    }

    #[test]
    fn parses_rate_limit_cooldown_from_message() {
        assert_eq!(
            rate_limit_cooldown("HTTP 429; retry after 900 seconds").num_seconds(),
            900
        );
        assert_eq!(
            rate_limit_cooldown("429 retry_after=120").num_seconds(),
            120
        );
        assert!(rate_limit_cooldown("429 rate limit").num_seconds() >= 60);
    }

    #[test]
    fn parses_rate_limit_cooldown_from_millis_field() {
        let reason = r#"{"type":"error","error":{"type":"provider.free-limit","status":429,"retryAfterMs":32933000}}"#;
        assert_eq!(rate_limit_cooldown(reason).num_seconds(), 32933);
        assert_eq!(
            rate_limit_cooldown(r#""retry_after_ms":"120000""#).num_seconds(),
            120
        );
    }
}
