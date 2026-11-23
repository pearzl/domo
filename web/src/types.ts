export type AgentKind = "mock" | "opencode" | "cli" | "codex" | "codebuddy";
export type Role = "planner" | "executor" | "verifier";
export type UsageMetric = "tokens" | "input_tokens" | "output_tokens" | "cost";
export type UsageWindowKind = "day" | "month";

export interface Health {
  ok: boolean;
  version: string;
  git_hash: string;
}

export interface AvailabilitySlot {
  /** 1 = Monday, 7 = Sunday. */
  weekday: number;
  start: string;
  end: string;
}

export interface AgentAvailability {
  enabled: boolean;
  slots: AvailabilitySlot[];
}

export interface AgentUsageLimit {
  enabled: boolean;
  metric: UsageMetric;
  window: UsageWindowKind;
  limit: number;
}

export interface AgentUsageWindow {
  metric: UsageMetric;
  window: UsageWindowKind;
  window_start: string;
  window_end: string;
  used: number;
  limit: number;
  exceeded: boolean;
}

/** 从原始错误派生的可读摘要；原文仍保留在 error/last_error。 */
export interface FailureSummary {
  kind: string;
  message: string;
  status: number | null;
  retry_after_ms: number | null;
  /** 当前 kind 来自哪里：机械规则还是模型判定。 */
  source: "mechanical" | "ai";
  /** 模型判定进度：none / pending / done / failed。 */
  ai_state: "none" | "pending" | "done" | "failed";
  /** 模型给出的原始类别（quota、auth…），便于和机械结果对照。 */
  ai_category: string | null;
  /** 模型判定后保留的机械结论。 */
  mechanical_kind: string | null;
}

export type UsageAggregateMetric =
  | "input_tokens"
  | "output_tokens"
  | "cache_read_tokens"
  | "cache_write_tokens"
  | "reasoning_tokens"
  | "cost";

export interface UsageTotals {
  jobs: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  reasoning_tokens: number;
  cost: number;
  duration_ms: number;
  known_jobs: number;
  unknown_jobs: number;
  known_metrics: Record<UsageAggregateMetric, number>;
}

export interface UsageGroup extends UsageTotals {
  key: string;
  project_id: string | null;
  agent_id: string | null;
  agent_name: string | null;
  role: string | null;
  task_id?: string | null;
  task_key?: string | null;
  model?: string | null;
}

export interface UsageReport {
  group_by: string;
  filters: {
    project_id: string | null;
    agent_id: string | null;
    role: string | null;
    from: string | null;
    to: string | null;
  };
  totals: UsageTotals;
  groups: UsageGroup[];
}

export interface ProjectUsage {
  totals: UsageTotals;
  by_agent: UsageGroup[];
  by_role: UsageGroup[];
}

export interface Agent {
  id: string;
  name: string;
  kind: AgentKind;
  model: string;
  roles: Role[];
  max_concurrency: number;
  /// 并发已满时允许同角色下一优先级 Agent 接手；接口缺失该字段时按 false 处理。
  allow_priority_fallback: boolean;
  enabled: boolean;
  command: string[];
  model_args: string[];
  cooldown_until: string | null;
  last_error: string | null;
  failure_kind: string | null;
  failure_summary: FailureSummary | null;
  transient_failures: number;
  availability: AgentAvailability | null;
  usage_limit: AgentUsageLimit | null;
  usage_window: AgentUsageWindow | null;
  created_at: string;
  updated_at: string;
}

export interface ProjectAgentEntry {
  agent_id: string;
  name: string;
  kind: AgentKind | "missing";
  model: string;
  priority: number;
  enabled: boolean;
  agent_enabled: boolean;
  /** 项目 Agent 池中同一 Agent 在该角色下的启用状态；任务池据此展示项目层屏蔽。 */
  project_enabled: boolean;
  available: boolean;
  unavailable_reason: string | null;
  max_concurrency: number;
  /// 并发已满时允许同角色下一优先级 Agent 接手；接口缺失该字段时按 false 处理。
  allow_priority_fallback: boolean;
  cooldown_until: string | null;
  last_error: string | null;
  failure_kind: string | null;
  failure_summary: FailureSummary | null;
  transient_failures: number;
  availability: AgentAvailability | null;
  availability_reason: string | null;
  usage_limit: AgentUsageLimit | null;
  usage_window: AgentUsageWindow | null;
}

export interface ProjectRolePool {
  role: Role;
  entries: ProjectAgentEntry[];
}

export interface ProjectAgentPool {
  project_id: string;
  roles: ProjectRolePool[];
}

/** 任务专用 Agent 池：roles 与 ProjectAgentPool 相同形态，只有执行者与验收者。 */
export interface TaskAgentPool {
  project_id: string;
  task_id: string;
  roles: ProjectRolePool[];
}

/** 单条验收作业摘要：验收记录接口按所属执行轮返回验收者的解析结论。 */
export interface VerificationRecord {
  next_action?: "execute" | "wait" | "review" | null;
  guidance?: string | null;
  execution_job_id: string | null;
  evidence?: {
    contract_id: number;
    artifact_version: string | null;
    risks: string[];
    human_checks: string[];
    /** Markdown 验收执行记录，供人审阅与审计回溯。 */
    record: string;
  } | null;
  id: string;
  /** 所属执行轮，从 1 开始，0 表示没有可关联的执行作业。 */
  round: number;
  attempt: number;
  status: string;
  passed: boolean | null;
  reason: string | null;
  issues: string[];
  parsed: boolean;
  parse_error: string | null;
  raw_excerpt: string | null;
  agent_id: string | null;
  agent_name: string | null;
  started_at: string | null;
  finished_at: string | null;
  usage_known: boolean;
}

/** 验收记录：按 created_at/id 升序，最多返回 limit 条；truncated 表示更早的记录已省略。 */
export interface VerificationHistory {
  project_id: string;
  task_id: string;
  total: number;
  limit: number;
  truncated: boolean;
  verifications: VerificationRecord[];
}

export type ProjectAttention = "confirm" | "review" | "failed" | "merge" | "blocked";
export type WorkspaceType = "git" | "plain";

export interface ProjectAttentionTask {
  id: string;
  key: string;
  title: string;
}

export interface AttentionAction {
  id: string;
  kind: ProjectAttention;
  task: ProjectAttentionTask | null;
  reason: string | null;
  since: string;
  affected_tasks: number;
  blocks_milestone: boolean;
  blocks_summary: boolean;
  project_advancing: boolean;
}

export interface ProjectSummary {
  attention_items: AttentionAction[];
  id: string;
  name: string;
  goal: string;
  repo_path: string;
  base_branch: string;
  branch: string;
  workspace_type: WorkspaceType;
  stage: string;
  status: string | null;
  blocked_reason: string | null;
  task_total: number;
  task_completed: number;
  replan_reason: string | null;
  replan_source: string | null;
  confirm_mode: "manual" | "auto";
  merged_at: string | null;
  merged_commit: string | null;
  created_at: string;
  updated_at: string;
}

export interface Project {
  acceptance?: string | null;
  acceptance_passed?: number;
  /** 项目验收触发的自动重规划次数。 */
  acceptance_round?: number;
  id: string;
  name: string;
  goal: string;
  repo_path: string;
  base_branch: string;
  branch: string;
  workspace: string;
  workspace_type: WorkspaceType;
  stage: string;
  status: string | null;
  blocked_reason: string | null;
  report: string | null;
  report_feedback: string | null;
  replan_reason: string | null;
  replan_source: string | null;
  replan_requested_at: string | null;
  replan_active?: number;
  confirm_mode: "manual" | "auto";
  confirmed_at: string | null;
  accepted_commit?: string | null;
  accept_reason?: string | null;
  merged_at: string | null;
  merged_commit: string | null;
  merge_rebased?: number;
  merge_agent_resolved?: number;
  merge_conflicts?: string[];
  created_at: string;
  updated_at: string;
}

export interface Task {
  id: string;
  project_id: string;
  seq: number;
  queue_order: number;
  queue_position: number | null;
  key: string;
  title: string;
  description: string;
  acceptance: string[];
  deps: string[];
  milestone: boolean;
  human_gate: string | null;
  forced_agent_id: string | null;
  forced_agent_role: string | null;
  stage: string;
  status: string | null;
  agent_id: string | null;
  last_agent_id: string | null;
  worktree: string | null;
  branch: string | null;
  artifacts_released_at: string | null;
  attempts: number;
  rejections: number;
  last_error: string | null;
  last_failure_kind: string | null;
  /** 从 last_error 派生的可读摘要；原文仍在 last_error。 */
  failure_summary: FailureSummary | null;
  waiting_reason: string | null;
  result_summary: string | null;
  verifier_issues: string[];
  guidance: string;
  created_at: string;
  updated_at: string;
}

export interface DirtyWorktree {
  task_id: string | null;
  key: string | null;
  title: string | null;
  label: string;
  path: string;
}

export interface ArchivePreview {
  dirty: DirtyWorktree[];
}

export interface ArchivedRef {
  branch: string;
  reference: string;
  tip: string;
  recovery: string;
  log_command: string;
}

export interface ArchivedTaskRef extends ArchivedRef {
  task_id: string;
  key: string;
  title: string;
  released_at: string | null;
}

export interface ProjectArchiveRefs {
  project: ArchivedRef | null;
  tasks: ArchivedTaskRef[];
  backup_command: string;
}

export interface JobSummary {
  /** Server-authoritative session continuation qualification. */
  can_continue?: boolean;
  diagnostic?: {
    stop: "completed" | "timeout" | "stalled" | "process_exit" | "service_interrupted" | "user_stopped" | "launch_error";
    kind: "network" | "provider_transient" | "rate_limit" | "authentication" | "quota" | "configuration" | "session_unavailable" | "context_limit" | "cli" | "unknown";
    evidence: "supervisor" | "structured" | "text" | "unknown";
    status: number | null;
    code: string | null;
    retry_after_ms: number | null;
    message: string;
  } | null;
  execution_job_id: string | null;
  id: string;
  project_id: string;
  task_id: string | null;
  role: string;
  agent_id: string | null;
  agent_name: string | null;
  status: string;
  attempt: number;
  /** 任务轮次，由服务端按验收退回次数投影：第 N 轮表示已退回 N-1 次；非任务作业为 0。 */
  round: number;
  error: string | null;
  exit_code: number | null;
  failure_kind: string | null;
  failure_summary: FailureSummary | null;
  input_tokens: number | null;
  output_tokens: number | null;
  cache_read_tokens: number | null;
  cache_write_tokens: number | null;
  reasoning_tokens: number | null;
  cost: number | null;
  duration_ms: number | null;
  usage_known: boolean;
  started_at: string | null;
  finished_at: string | null;
  created_at: string;
}

export interface JobDetail extends JobSummary {
  prompt: string;
  result: string | null;
  stdout: string | null;
  stderr: string | null;
  pid: number | null;
}

/** 继续前的一次执行留档：同一作业被“继续”复用后，上一次的输入、输出与费用归档在这里。 */
export interface JobRunRecord {
  id: number;
  snapshot: {
    prompt: string | null;
    result: string | null;
    stdout: string | null;
    stderr: string | null;
    error: string | null;
    contract_id: number | null;
  } | null;
  cost: number | null;
  finished_at: string | null;
}

/** 会话检查点：继续资格判定时落盘的轮次与上次结束原因。 */
export interface JobCheckpoint {
  session: string;
  agent_kind: string;
  turns: number;
  missing_rounds: number;
  protocol_rounds: number;
  eligible: boolean;
  diagnostic: {
    stop: NonNullable<JobSummary["diagnostic"]>["stop"];
    kind: NonNullable<JobSummary["diagnostic"]>["kind"];
    evidence: NonNullable<JobSummary["diagnostic"]>["evidence"];
    status: number | null;
    code: string | null;
    retry_after_ms: number | null;
    message: string;
  };
}

/** 继续前的历史：按时间升序的执行留档与会话检查点。 */
export interface JobHistory {
  runs: JobRunRecord[];
  diagnostics: JobCheckpoint[];
}

/** 作业活动条目：助手消息、推理（思维链）、工具调用、步骤或纯文本行预览。 */
export interface JobActivityItem {
  kind: "message" | "reasoning" | "tool" | "step" | "line";
  text: string | null;
  tool: string | null;
  target: string | null;
  status: string | null;
  error: string | null;
}

export interface JobActivitySummary {
  messages: number;
  reasoning: number;
  tool_calls: number;
  tool_failures: number;
  steps: number;
  truncated: boolean;
}

export interface JobActivity {
  format: "opencode" | "codex" | "codebuddy" | "text";
  bytes: number;
  items: JobActivityItem[];
  summary: JobActivitySummary;
}

export interface Message {
  id: string;
  project_id: string;
  role: string;
  content: string;
  created_at: string;
}

export interface AuditEvent {
  id: number;
  project_id: string | null;
  task_id: string | null;
  job_id: string | null;
  kind: string;
  message: string;
  message_length: number;
  message_truncated: boolean;
  created_at: string;
}

export interface ProposalTask {
  key: string;
  title: string;
  description: string;
  acceptance: string[];
  deps: string[];
}

export interface ReplanImpact {
  high_impact: boolean;
  canceled_task_keys: string[];
  retained_task_keys: string[];
  added_task_keys: string[];
  acceptance_changed: boolean;
}

export interface AnalysisProposal {
  kind: "plan";
  summary: string;
  goal: string | null;
  assumptions: string[];
  acceptance: string[];
  tasks: ProposalTask[];
  replan_impact?: ReplanImpact | null;
}

export interface ProjectDetail {
  attention_items: AttentionAction[];
  delivery?: {
    replans?: { generation: number; goal: string; draft: AnalysisProposal | null; state: string; reason: string | null }[];
    acceptance?: { contract_id?: number; artifact_version?: string | null; criteria?: { criterion: string; verdict: string; evidence: string[]; gap: string }[]; issues?: string[]; report?: string; result?: string } | null;
    merge_operation?: { phase: string; base_before: string; project_before: string; error: string | null } | null;
    current_contract_id: number | null;
    contracts: { id: number; goal: string; proposal: AnalysisProposal | null; source: string; created_at: string }[];
    limits: { cost_budget: number | null; task_attempt_limit: number | null; replan_limit: number | null };
    known_cost: number;
    unknown_cost_jobs: number;
  };
  project: Project;
  merged_at: string | null;
  merged_commit: string | null;
  merged_into_base: boolean;
  tasks: Task[];
  jobs: JobSummary[];
  messages: Message[];
  events: AuditEvent[];
  agents: Agent[];
  agent_pool: ProjectAgentPool;
  usage: ProjectUsage;
  proposal: AnalysisProposal | null;
}

export interface ArbitrationAgent {
  id: string;
  name: string;
  kind: string;
  enabled: boolean;
  cooldown_until: string | null;
  last_error: string | null;
  failure_summary: FailureSummary | null;
}

export interface ArbitrationJob {
  id: string;
  role: string;
  agent_id: string | null;
  agent_name: string | null;
  status: string;
  attempt: number;
  error: string | null;
  failure_summary: FailureSummary | null;
  exit_code: number | null;
  started_at: string | null;
  finished_at: string | null;
  created_at: string;
}

export interface ArbitrationTask {
  id: string;
  key: string;
  title: string;
  stage: string;
  status: string | null;
  last_error: string | null;
  failure_summary: FailureSummary | null;
  attempts: number;
  rejections: number;
  merge_conflicts?: number;
  milestone: boolean;
  human_gate: string | null;
  forced_agent_id: string | null;
  forced_agent_role: string | null;
}

export interface ArbitrationContext {
  decision_reason?: string | null;
  agent_guidance?: string | null;
  replan_request?: { state: string; reason: string } | null;
  project: {
    id: string;
    name: string;
    stage: string;
    status: string | null;
  blocked_reason: string | null;
  };
  task: ArbitrationTask;
  role: Role;
  agents: ArbitrationAgent[];
  jobs: ArbitrationJob[];
  actions: string[];
}

export interface CreateProjectInput {
  name: string;
  repo_path: string;
  base_branch?: string;
  goal?: string;
  workspace_type?: WorkspaceType;
  confirm_mode?: "manual" | "auto";
}

export interface AgentInput {
  name: string;
  kind: AgentKind;
  model?: string;
  roles?: Role[];
  max_concurrency?: number;
  allow_priority_fallback?: boolean;
  enabled?: boolean;
  /// 创建时同步追加到现有项目和任务 Agent 池；仅创建请求使用。
  add_to_existing_pools?: boolean;
  command?: string[];
  model_args?: string[];
  availability?: AgentAvailability | null;
  usage_limit?: AgentUsageLimit | null;
}

/// 默认团队是系统级 Agent 模板，覆盖全部已注册 Agent；新建项目的项目 Agent 池按它快照初始化。
/// 视图复用项目池形态（project_id 固定为 "default"）。
export type DefaultTeamPool = ProjectAgentPool;
