import { useEffect, useRef, useState } from "react";
import type { ReactNode, SyntheticEvent } from "react";
import type { JobCheckpoint, JobDetail, JobHistory, JobSummary } from "../types";
import { api, errorMessage } from "../api";
import { SkeletonLines } from "./Skeleton";
import { JobActivity } from "./JobActivity";
import { RichContent } from "./RichContent";
import {
  Badge,
  FAILURE_KIND_LABELS,
  ROLE_LABELS,
  formatCost,
  formatDuration,
  formatMillis,
  formatTime,
  formatTokens,
  failureSummaryLabel,
  failureSummaryTitle,
  jobStatusLabel,
  shortText,
  toneForStatus,
} from "../ui";

/// 作业记录默认只列出最近若干条；更早的记录通过“展开全部”显示。
export const RECENT_JOB_LIMIT = 3;

type Diagnosis = NonNullable<JobSummary["diagnostic"]>;

const STOP_LABELS: Record<Diagnosis["stop"], string> = {
  completed: "正常结束",
  timeout: "运行超时",
  stalled: "长时间无输出",
  process_exit: "进程异常退出",
  service_interrupted: "服务中断",
  user_stopped: "人工停止",
  launch_error: "启动或运行设施错误",
};

const DIAGNOSIS_LABELS: Record<Diagnosis["kind"], string> = {
  network: "网络异常",
  provider_transient: "供应商临时错误",
  rate_limit: "限流",
  authentication: "认证或权限",
  quota: "余额或配额",
  configuration: "配置错误",
  session_unavailable: "原会话不可恢复",
  context_limit: "上下文硬限制",
  cli: "CLI 错误",
  unknown: "未知原因",
};

const EVIDENCE_LABELS: Record<Diagnosis["evidence"], string> = {
  supervisor: "DOMO 终止记录",
  structured: "适配器结构化事件",
  text: "文本推断，非确定结论",
  unknown: "无可靠诊断",
};

export function JobDetailView({
  job,
  retryable = false,
  readOnly = false,
  onRetry,
  onRestart,
  focusNonce = 0,
}: {
  job: JobSummary;
  retryable?: boolean;
  /** 只读项目保留作业内容，但不提供变更操作。 */
  readOnly?: boolean;
  onRetry?: () => void;
  onRestart?: () => void;
  /** 大于 0 时展开该作业并滚动到可见位置；用于从执行历史跳转。 */
  focusNonce?: number;
}) {
  const [detail, setDetail] = useState<JobDetail | null>(null);
  const [history, setHistory] = useState<JobHistory | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [open, setOpen] = useState(job.status === "running" || focusNonce > 0);
  const containerRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (focusNonce <= 0) return;
    setOpen(true);
    const element = containerRef.current;
    element?.scrollIntoView?.({
      block: "start",
      behavior:
        typeof window !== "undefined" &&
        window.matchMedia?.("(prefers-reduced-motion: reduce)").matches
          ? "auto"
          : "smooth",
    });
  }, [focusNonce]);


  useEffect(() => {
    if (!open) return;
    let active = true;
    setDetail(null);
    setHistory(null);
    setLoading(true);
    setError("");
    api
      .getJob(job.id)
      .then((next) => {
        if (active) setDetail(next);
      })
      .catch((err) => {
        if (active) setError(errorMessage(err));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    // 继续前的留档只作为审计信息随作业详情一起取；读取失败不打断作业正文的呈现。
    api
      .getJobHistory(job.id)
      .then((next) => {
        if (active) setHistory(next);
      })
      .catch(() => {
        if (active) setHistory({ runs: [], diagnostics: [] });
      });
    return () => {
      active = false;
    };
  }, [open, job.id, job.status, job.finished_at]);

  function handleToggle(event: SyntheticEvent<HTMLDetailsElement>) {
    setOpen(event.currentTarget.open);
  }

  const duration = job.duration_ms
    ? formatMillis(job.duration_ms)
    : formatDuration(job.started_at, job.finished_at);
  const pid = detail?.pid ?? null;
  const tokenDetails = formatTokenDetails(job);
  const failure = job.failure_summary;

  return (
    <div className="job" ref={containerRef}>
      <details open={open} onToggle={handleToggle}>
        <summary className="job-summary">
          <span className="job-role">{ROLE_LABELS[job.role] ?? job.role}</span>
          <Badge tone={toneForStatus(job.status)}>
            {jobStatusLabel(job.status)}
          </Badge>
          <span className="muted">{job.agent_name ?? "无 Agent"}</span>
          <span className="muted" title="当前作业自身的尝试编号，不是任务历史执行轮次">本作业尝试 {job.attempt}</span>
          <span className="muted job-duration">{duration}</span>
          {job.usage_known ? (
            <span className="muted" title={tokenDetails || undefined}>
              {formatTokens(job.input_tokens)} in · {formatTokens(job.output_tokens)} out ·{" "}
              {formatCost(job.cost)}
            </span>
          ) : null}
          {failure ? (
            <Badge tone="danger">
              {failureSummaryLabel(failure.kind, failure.ai_category)} ·{" "}
              {shortText(failure.message, 60)}
            </Badge>
          ) : job.failure_kind ? (
            <Badge tone="danger">
              {FAILURE_KIND_LABELS[job.failure_kind] ?? job.failure_kind}
            </Badge>
          ) : null}
          {job.exit_code !== null ? (
            <span className="muted">exit {job.exit_code}</span>
          ) : null}
           {!readOnly && job.can_continue && onRetry ? (
            <button
              className="secondary"
               title="尝试恢复原会话；请确认外部条件，仍受冷却、预算和队列限制"
              onClick={(event) => {
                event.preventDefault();
                event.stopPropagation();
                onRetry();
              }}
            >
               继续
            </button>
           ) : null}
           {!readOnly && (retryable || job.can_continue) && onRestart ? (
             <button className="secondary" title="创建新会话检查当前文件现场后重新执行" onClick={(event) => {
               event.preventDefault(); event.stopPropagation(); onRestart();
             }}>新会话执行</button>
           ) : null}
        </summary>
        {open ? (
          <div className="job-body">
             <div className="job-meta">
               创建 {formatTime(job.created_at)} · 开始 {formatTime(job.started_at)} · 结束{" "}
              {formatTime(job.finished_at)}
              {pid ? ` · PID ${pid}` : ""}
             </div>
             {job.diagnostic ? <div className="job-meta">
               上次结束：{STOP_LABELS[job.diagnostic.stop]}
               {" · "}诊断：{DIAGNOSIS_LABELS[job.diagnostic.kind]}
               {" · "}依据：{EVIDENCE_LABELS[job.diagnostic.evidence]}
               {job.diagnostic.code ? ` · ${job.diagnostic.code}` : ""}
             </div> : null}
            <div className="job-meta">
              用量：
              {job.usage_known
                ? `输入 ${formatTokens(job.input_tokens)} · 输出 ${formatTokens(
                    job.output_tokens,
                  )} · 费用 ${formatCost(job.cost)}${
                    tokenDetails ? ` · ${tokenDetails}` : ""
                  }`
                : "未记录（Agent 未提供 token/费用）"}
              {" · "}时长 {formatMillis(job.duration_ms)}
            </div>
            {failure ? (
              <div className="failure-summary">
                <div className="failure-summary-head">
                  <Badge tone="danger">{failureSummaryTitle(failure)}</Badge>
                  <span>{failure.message}</span>
                </div>
                {failure.source === "ai" && failure.mechanical_kind &&
                failure.mechanical_kind !== failure.kind ? (
                  <div className="job-meta">
                    机械分类原判 {failureSummaryLabel(failure.mechanical_kind)}
                  </div>
                ) : null}
                {failure.status !== null || failure.retry_after_ms !== null ? (
                  <div className="job-meta">
                    {failure.status !== null ? `HTTP ${failure.status}` : ""}
                    {failure.status !== null && failure.retry_after_ms !== null ? " · " : ""}
                    {failure.retry_after_ms !== null
                      ? `${formatMillis(failure.retry_after_ms)} 后重试`
                      : ""}
                  </div>
                ) : null}
              </div>
            ) : null}
            {job.error ? (
              <details className="raw-error">
                <summary>查看原始错误</summary>
                <div className="error-box">
                  <RichContent content={job.error} />
                </div>
              </details>
            ) : null}
            <JobActivity jobId={job.id} running={job.status === "running"} />
            {loading ? <SkeletonLines label="加载作业详情…" /> : null}
            {error ? <div className="error-box">{error}</div> : null}
            {detail ? <JobBlock title="结果" value={detail.result} /> : null}
            {detail ? <JobPrompt value={detail.prompt} /> : null}
            {history ? <JobHistoryBlock history={history} /> : null}
          </div>
        ) : null}
      </details>
    </div>
  );
}

/** 提示词原文默认收起，需要时再展开；内容仍完整渲染。 */
export function JobPrompt({ value }: { value: string | null }) {
  if (!value) return null;
  return (
    <details className="job-block job-prompt drawer-fold">
      <summary>提示词（{countLines(value)} 行）</summary>
      <RichContent content={value} />
    </details>
  );
}

/**
 * 继续前的执行留档：同一作业被“继续”复用 id 后，上一次的提示词、结果与费用
 * 只留在这里。没有留档时不占据任何位置。
 */
export function JobHistoryBlock({ history }: { history: JobHistory }) {
  const runs = history.runs ?? [];
  const checkpoints = history.diagnostics ?? [];
  if (runs.length === 0 && checkpoints.length === 0) return null;
  return (
    <details className="job-history drawer-fold">
      <summary>
        {runs.length ? `继续前的执行记录（${runs.length} 次）` : "继续前的会话记录"}
      </summary>
      <p className="muted job-history-note">
        同一作业被继续时沿用同一个作业号，作业列表只显示最近一次；更早的提示词、结果与费用留在这里备查。
      </p>
      {runs.length ? (
        <ol className="job-runs">
          {runs.map((run, index) => (
            <li className="job-run" key={run.id}>
              <div className="job-run-head">
                <span className="job-run-index">第 {index + 1} 次</span>
                {run.finished_at ? (
                  <span className="muted">{formatTime(run.finished_at)}</span>
                ) : null}
                {run.cost != null ? (
                  <span className="muted">费用 {formatCost(run.cost)}</span>
                ) : null}
                {run.snapshot?.error ? <Badge tone="danger">上次失败</Badge> : null}
              </div>
              {run.snapshot?.result ? (
                <JobBlock title="结果" value={run.snapshot.result} />
              ) : null}
              {run.snapshot?.error ? (
                <div className="error-box">
                  <RichContent content={run.snapshot.error} />
                </div>
              ) : null}
              <JobPrompt value={run.snapshot?.prompt ?? null} />
            </li>
          ))}
        </ol>
      ) : null}
      {checkpoints.length ? (
        <div className="job-meta job-history-checkpoints">
          {checkpoints.map((checkpoint, index) => (
            <div key={`${checkpoint.session}-${index}`}>
              {checkpointSummary(checkpoint)}
            </div>
          ))}
        </div>
      ) : null}
    </details>
  );
}

/// 会话检查点一句话：多少轮、能否继续、上次为什么结束。
function checkpointSummary(checkpoint: JobCheckpoint): string {
  const rounds = `${checkpoint.turns} 轮 · 协议 ${checkpoint.protocol_rounds} 轮`;
  const eligible = checkpoint.eligible
    ? "可继续"
    : `不可继续${checkpoint.missing_rounds > 0 ? `（缺 ${checkpoint.missing_rounds} 轮记录）` : ""}`;
  const stop = checkpoint.diagnostic
    ? STOP_LABELS[checkpoint.diagnostic.stop]
    : "未知";
  return `会话检查点：${rounds} · ${eligible} · 上次结束：${stop}`;
}

/// 作业记录的可见切片：展开后返回全部，否则只取最近 limit 条（limit <= 0 视为不截断）。
export function recentJobs(
  jobs: JobSummary[],
  limit: number,
  showAll: boolean,
): JobSummary[] {
  if (showAll || limit <= 0) return jobs;
  return jobs.slice(Math.max(0, jobs.length - limit));
}

/**
 * 作业记录列表：默认只渲染最近 limit 条，更早的记录通过“展开全部”显示，
 * 已展示条数始终可达。revealJobId 指定的作业（执行历史跳转目标）始终可见。
 */
export function JobRecordList({
  jobs,
  limit = RECENT_JOB_LIMIT,
  renderJob,
  emptyText = "还没有作业。",
  revealJobId = null,
}: {
  jobs: JobSummary[];
  limit?: number;
  renderJob: (job: JobSummary) => ReactNode;
  emptyText?: string;
  /** 需要展示的作业：在最近 limit 条之外时自动展开全部。 */
  revealJobId?: string | null;
}) {
  const [showAll, setShowAll] = useState(false);
  useEffect(() => {
    setShowAll(false);
  }, [jobs.length, limit]);
  if (jobs.length === 0) return <div className="muted">{emptyText}</div>;
  // 跳转目标不在最近的可见切片里时展开全部，保证目标作业可达。
  const revealed =
    revealJobId !== null &&
    recentJobs(jobs, limit, false).every((job) => job.id !== revealJobId) &&
    jobs.some((job) => job.id === revealJobId);
  const visible = recentJobs(jobs, limit, showAll || revealed);
  const hiddenCount = jobs.length - visible.length;
  return (
    <>
      <div className="jobs">{visible.map((job) => renderJob(job))}</div>
      {hiddenCount > 0 ? (
        <div className="button-row job-records-more">
          <button className="secondary" type="button" onClick={() => setShowAll(true)}>
            展开全部（还有 {hiddenCount} 条）
          </button>
        </div>
      ) : null}
    </>
  );
}

function JobBlock({ title, value }: { title: string; value: string | null }) {
  if (!value) return null;
  return (
    <div className="job-block">
      <div className="job-block-title">{title}</div>
      <RichContent content={value} />
    </div>
  );
}

function countLines(value: string): number {
  return value.split(/\r?\n/).length;
}

function formatTokenDetails(job: JobSummary): string {
  const parts: string[] = [];
  if (job.cache_read_tokens != null) {
    parts.push(`缓存读 ${formatTokens(job.cache_read_tokens)}`);
  }
  if (job.cache_write_tokens != null) {
    parts.push(`缓存写 ${formatTokens(job.cache_write_tokens)}`);
  }
  if (job.reasoning_tokens != null) {
    parts.push(`推理 ${formatTokens(job.reasoning_tokens)}`);
  }
  return parts.join(" · ");
}
