import type { ReactNode } from "react";
import type { FailureSummary } from "./types";

/** 小型线性图标只作视觉定位，含义由旁边的文字提供。 */
export function Icon({ name }: { name: "projects" | "attention" | "agents" | "usage" | "search" | "plus" | "arrow" }) {
  const paths: Record<typeof name, ReactNode> = {
    projects: <><rect x="3" y="3" width="7" height="7" rx="1.5" /><rect x="14" y="3" width="7" height="7" rx="1.5" /><rect x="3" y="14" width="7" height="7" rx="1.5" /><rect x="14" y="14" width="7" height="7" rx="1.5" /></>,
    attention: <><path d="M9 4H5v17h14V4h-4" /><rect x="9" y="2" width="6" height="4" rx="1" /><path d="m8 13 3 3 5-6" /></>,
    agents: <><circle cx="9" cy="8" r="3" /><path d="M3 21v-3a6 6 0 0 1 12 0v3M16 5a3 3 0 0 1 0 6m3 10v-3a6 6 0 0 0-2-4" /></>,
    usage: <><path d="M4 3v17h17M9 16v-5m5 5V7m5 9V4" /></>,
    search: <><circle cx="10.5" cy="10.5" r="6.5" /><path d="m16 16 5 5" /></>,
    plus: <path d="M12 5v14M5 12h14" />,
    arrow: <path d="M4 12h16m-6-6 6 6-6 6" />,
  };
  return <svg className="ui-icon" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{paths[name]}</svg>;
}

/** 使用说明按需展开，页面首屏留给状态和操作。 */
export function PageGuide({ children }: { children: ReactNode }) {
  return <details className="page-guide"><summary>使用说明</summary><div>{children}</div></details>;
}

export function PageHeader({ icon, eyebrow, title, description, guide, actions }: {
  icon: Parameters<typeof Icon>[0]["name"];
  eyebrow: string;
  title: string;
  description: string;
  guide?: ReactNode;
  actions?: ReactNode;
}) {
  return (
    <header className="page-header">
      <div>
        <div className="page-eyebrow"><Icon name={icon} /><span>{eyebrow}</span></div>
        <h1>{title}</h1>
        <p className="subtitle">{description}</p>
        {guide ? <PageGuide>{guide}</PageGuide> : null}
      </div>
      {actions ? <div className="page-header-actions">{actions}</div> : null}
    </header>
  );
}

export const STAGE_LABELS: Record<string, string> = {
  analysis: "项目分析",
  executing: "执行中",
  summarizing: "总结中",
  completed: "已完成",
};

export const STATUS_LABELS: Record<string, string> = {
  running: "运行中",
  blocked: "阻塞中",
  queued: "队列中",
  pausing: "暂停中",
  paused: "已暂停",
  archived: "已归档",
};

/// 项目阶段、项目状态、任务阶段、任务状态与作业状态的唯一文案来源；
/// 表现层与组件都从这里取中文标签，保证同一状态在概览、列表、抽屉和时间线里用同一个词。
/// 任务阶段描述任务在项目内的位置，作业状态描述一次 Agent 调用的结果，两者不混用。
export const TASK_STAGE_LABELS: Record<string, string> = {
  pending: "待启动",
  executing: "执行",
  verifying: "验收",
  completed: "完成",
};

export const TASK_STAGE_ORDER: readonly string[] = [
  "pending",
  "executing",
  "verifying",
  "completed",
];

/// 任务状态叠加在阶段之上：取消、阻塞、运行、暂停与排队优先于阶段展示。
export const TASK_STATUS_LABELS: Record<string, string> = {
  running: "运行中",
  blocked: "阻塞",
  queued: "队列中",
  paused: "已暂停",
  pausing: "暂停中",
  canceled: "已取消",
};

export const PROJECT_STAGE_ORDER: readonly string[] = [
  "analysis",
  "executing",
  "summarizing",
  "completed",
];

export const PROJECT_STATUS_ORDER: readonly string[] = [
  "running",
  "blocked",
  "queued",
  "pausing",
  "paused",
  "archived",
];

export const JOB_STATUS_ORDER: readonly string[] = [
  "running",
  "succeeded",
  "failed",
  "canceled",
];

export const ROLE_LABELS: Record<string, string> = {
  analysis: "项目分析",
  direct: "直接完成",
  planner: "规划",
  executor: "执行",
  verifier: "验收",
  project_acceptance: "项目验收",
  summary: "总结",
  replan_review: "重规划审批",
  failure_classify: "失败分类",
};

export const JOB_STATUS_LABELS: Record<string, string> = {
  running: "运行中",
  succeeded: "成功",
  failed: "失败",
  canceled: "已取消",
};

export function stageLabel(stage: string | null | undefined): string {
  if (!stage) return "—";
  return STAGE_LABELS[stage] ?? stage;
}

export function projectStatusLabel(status: string | null | undefined): string | null {
  if (!status) return null;
  return STATUS_LABELS[status] ?? status;
}

export function taskStageLabel(stage: string | null | undefined): string {
  if (!stage) return "—";
  return TASK_STAGE_LABELS[stage] ?? stage;
}

export function taskStatusLabel(status: string | null | undefined): string | null {
  if (!status) return null;
  return TASK_STATUS_LABELS[status] ?? status;
}

export function jobStatusLabel(status: string | null | undefined): string {
  if (!status) return "—";
  return JOB_STATUS_LABELS[status] ?? status;
}

/// 任务状态文案：取消、阻塞、运行与暂停优先于阶段，其余按阶段展示。
export function taskStateLabel(stage: string, status?: string | null): string {
  if (status === "canceled") return TASK_STATUS_LABELS.canceled;
  if (status === "blocked") return TASK_STATUS_LABELS.blocked;
  if (status === "running") return TASK_STATUS_LABELS.running;
  if (stage === "completed") return TASK_STAGE_LABELS.completed;
  if (status === "paused") return TASK_STATUS_LABELS.paused;
  if (status === "queued") return TASK_STATUS_LABELS.queued;
  return taskStageLabel(stage);
}

export const FAILURE_KIND_LABELS: Record<string, string> = {
  rate_limit: "限流",
  transient: "供应商波动",
  permanent: "永久错误",
  protocol: "协议失败",
  task: "任务失败",
};

export const FAILURE_SUMMARY_LABELS: Record<string, string> = {
  rate_limit: "限流",
  timeout: "超时",
  stalled: "卡死",
  process_exit: "进程退出",
  protocol: "结果异常",
  task: "任务失败",
  permanent: "配置错误",
  provider_error: "供应商错误",
  unknown: "失败",
};

/** 模型类别比机械档位具体：额度耗尽不能显示成「配置错误」。 */
export const FAILURE_AI_CATEGORY_LABELS: Record<string, string> = {
  quota: "额度耗尽",
  rate_limit: "限流",
  auth: "认证失败",
  config: "配置错误",
  context_limit: "上下文超限",
  content: "内容被拒",
  network: "网络波动",
  unknown: "无法判定",
};

/**
 * 失败文案。模型给出类别时以它为准（`ai_category` 只在判定完成后才有值），
 * 否则退回机械档位的通用说法。
 */
export function failureSummaryLabel(
  kind?: string | null,
  aiCategory?: string | null,
): string {
  if (aiCategory && FAILURE_AI_CATEGORY_LABELS[aiCategory]) {
    return FAILURE_AI_CATEGORY_LABELS[aiCategory];
  }
  if (!kind) return "失败";
  return FAILURE_SUMMARY_LABELS[kind] ?? kind;
}

/** 分类来源：机械规则、模型判定，或模型仍在判定。 */
export function failureSourceLabel(summary?: {
  source: string;
  ai_state: string;
} | null): string {
  if (!summary) return "";
  if (summary.ai_state === "pending") return "AI 分析中";
  return summary.source === "ai" ? "AI" : "机械";
}

/** 摘要标题：`限流（AI）`，判定进行中时说明还在分析。 */
export function failureSummaryTitle(summary?: {
  kind: string;
  source: string;
  ai_state: string;
  ai_category?: string | null;
} | null): string {
  if (!summary) return "失败";
  const label = failureSummaryLabel(summary.kind, summary.ai_category);
  return `${label}（${failureSourceLabel(summary)}）`;
}

/** 失败摘要说明：来源、HTTP 状态、建议重试时间，以及和机械结论的差异。 */
export function FailureSummaryNote({
  summary,
  showMessage = false,
}: {
  summary: FailureSummary;
  showMessage?: boolean;
}) {
  const retryMinutes = summary.retry_after_ms
    ? Math.max(1, Math.round(summary.retry_after_ms / 60000))
    : null;
  return (
    <div className="failure-summary-note">
      <p className="muted">
        {failureSummaryTitle(summary)}
        {summary.status ? ` · HTTP ${summary.status}` : ""}
        {retryMinutes ? ` · 建议约 ${retryMinutes} 分钟后重试` : ""}
        {summary.ai_state === "pending" ? " · 模型正在判定，先按机械结论处理" : ""}
      </p>
      {showMessage ? <p className="muted">{summary.message}</p> : null}
      {summary.source === "ai" &&
      summary.mechanical_kind &&
      summary.mechanical_kind !== summary.kind ? (
        <p className="muted">
          机械分类原判 {failureSummaryLabel(summary.mechanical_kind)}
          ，模型判定为 {failureSummaryLabel(summary.kind, summary.ai_category)}。
        </p>
      ) : null}
    </div>
  );
}

/** 行内只放摘要，避免长文本撑开列表。 */
export function shortText(value: string | null | undefined, max = 80): string {
  const collapsed = (value ?? "").split(/\s+/).filter(Boolean).join(" ");
  const chars = Array.from(collapsed);
  if (chars.length <= max) return collapsed;
  return `${chars.slice(0, max - 1).join("")}…`;
}

export function formatTime(value?: string | null): string {
  if (!value) return "—";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString("zh-CN", { hour12: false });
}

export function formatDuration(start?: string | null, end?: string | null): string {
  if (!start) return "—";
  const from = new Date(start).getTime();
  const to = end ? new Date(end).getTime() : Date.now();
  if (Number.isNaN(from) || Number.isNaN(to) || to < from) return "—";
  const seconds = Math.round((to - from) / 1000);
  if (seconds < 60) return `${seconds} 秒`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes} 分 ${seconds % 60} 秒`;
  return `${Math.floor(minutes / 60)} 时 ${minutes % 60} 分`;
}

export function formatTokens(value: number | null | undefined): string {
  if (value === null || value === undefined) return "未知";
  return new Intl.NumberFormat("zh-CN").format(Math.round(value));
}

export function formatCost(value: number | null | undefined): string {
  if (value === null || value === undefined) return "未知";
  if (!value) return "0";
  if (value < 0.0001) return "<0.0001";
  return value < 1 ? value.toFixed(4) : value.toFixed(2);
}

/** 按计量维度格式化用量：费用走 formatCost，其余 token 指标走 formatTokens。 */
export function formatUsageAmount(value: number | null | undefined, metric: string): string {
  if (metric === "cost") return formatCost(value);
  return formatTokens(value);
}

export function formatMillis(value: number | null | undefined): string {
  if (value === null || value === undefined || value <= 0) return "—";
  const seconds = Math.round(value / 1000);
  if (seconds < 60) return `${seconds} 秒`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes} 分 ${seconds % 60} 秒`;
  return `${Math.floor(minutes / 60)} 时 ${minutes % 60} 分`;
}

export function toneForStatus(status?: string | null): string {
  switch (status) {
    case "running":
    case "executing":
    case "verifying":
      return "info";
    case "blocked":
    case "failed":
      return "danger";
    case "queued":
    case "pausing":
    case "paused":
    case "pending":
      return "warn";
    case "completed":
    case "succeeded":
      return "success";
    case "archived":
    case "canceled":
      return "muted";
    default:
      return "muted";
  }
}

export function Badge({
  children,
  tone = "muted",
  title,
}: {
  children: ReactNode;
  tone?: string;
  title?: string;
}) {
  return (
    <span className={`badge badge-${tone}`} title={title}>
      {children}
    </span>
  );
}

export function StageBadge({ stage }: { stage: string }) {
  const tone =
    stage === "completed"
      ? "success"
      : stage === "executing" || stage === "summarizing"
        ? "info"
        : stage === "analysis"
          ? "warn"
          : "muted";
  return <Badge tone={tone}>{stageLabel(stage)}</Badge>;
}

export function StatusBadge({ status }: { status?: string | null }) {
  if (!status) return null;
  return <Badge tone={toneForStatus(status)}>{projectStatusLabel(status)}</Badge>;
}

export function TaskStateBadge({ stage, status }: { stage: string; status?: string | null }) {
  let tone = "muted";
  if (status === "canceled") tone = "muted";
  else if (status === "blocked") tone = "danger";
  else if (status === "running") tone = "info";
  else if (stage === "completed") tone = "success";
  else if (status === "paused" || status === "pausing" || status === "queued") tone = "warn";
  return <Badge tone={tone}>{taskStateLabel(stage, status)}</Badge>;
}

/// 任务完成比例；进度条宽度限定在 0..100%。
export function Progress({
  total,
  completed,
}: {
  total: number;
  completed: number;
}) {
  const percent = Number.isFinite(total) && total > 0 && Number.isFinite(completed)
    ? Math.min(100, Math.max(0, Math.round(completed / total * 100))) : 0;
  return (
    <div className="progress">
      <div className="progress-track" role="progressbar" aria-label="任务完成进度" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent} aria-valuetext={total > 0 ? `已完成 ${completed} / ${total} 项任务` : "尚无任务"}>
        <div className="progress-fill" style={{ width: `${percent}%` }} />
      </div>
      <span className="progress-text">
        {total > 0 ? `${completed}/${total}` : "尚无任务"}
      </span>
    </div>
  );
}

export function Empty({ title, hint }: { title: string; hint?: string }) {
  return (
    <div className="empty">
      <div className="empty-icon"><Icon name="projects" /></div>
      <div className="empty-title">{title}</div>
      {hint ? <div className="empty-hint">{hint}</div> : null}
    </div>
  );
}

/// 空状态引导：给出可执行的下一步步骤与首选操作，而不是只说明“暂无”。
export function EmptySteps({
  title,
  hint,
  steps,
  action,
}: {
  title: string;
  hint?: string;
  steps: string[];
  action?: { label: string; onClick: () => void };
}) {
  return (
    <div className="empty">
      <div className="empty-icon"><Icon name="projects" /></div>
      <div className="empty-title">{title}</div>
      {hint ? <div className="empty-hint">{hint}</div> : null}
      <ol className="empty-steps">
        {steps.map((step) => (
          <li key={step}>{step}</li>
        ))}
      </ol>
      {action ? (
        <div className="empty-actions">
          <button className="primary" onClick={action.onClick}>
            {action.label}
          </button>
        </div>
      ) : null}
    </div>
  );
}

export function ErrorBox({
  message,
  onRetry,
  retrying = false,
}: {
  message: string;
  onRetry?: () => void;
  retrying?: boolean;
}) {
  return (
    <div className="error-box" role="alert">
      <span>{message}</span>
      {onRetry ? (
        <button
          type="button"
          className="secondary"
          disabled={retrying}
          onClick={onRetry}
        >
          {retrying ? "重试中…" : "重试"}
        </button>
      ) : null}
    </div>
  );
}
