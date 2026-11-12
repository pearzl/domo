import { useMemo, useState } from "react";
import type { AuditEvent, JobSummary, Task } from "../types";
import { api, errorMessage } from "../api";
import { RichContent } from "./RichContent";
import { CONFIG_KINDS, KEY_JOB_KINDS, JOB_KINDS, eventSummary, isKeyEventKind } from "../presentation/events";
export { isKeyEventKind } from "../presentation/events";
import {
  Badge,
  JOB_STATUS_LABELS,
  ROLE_LABELS,
  failureSummaryLabel,
  formatMillis,
  formatTime,
  jobStatusLabel,
  shortText,
  toneForStatus,
} from "../ui";

export type EventFilter = "key" | "all" | "jobs" | "config";

const FILTERS: Array<{ key: EventFilter; label: string }> = [
  { key: "key", label: "关键" },
  { key: "all", label: "全部" },
  { key: "jobs", label: "作业" },
  { key: "config", label: "配置" },
];

const PREVIEW_CHARS = 400;

/// 连续出现的同类配置事件折叠成一组，展开后仍逐条可读。
const GROUP_KINDS = CONFIG_KINDS;

const KIND_LABELS: Record<string, string> = {
  task_state_changed: "任务状态更新",
  project_state_changed: "项目状态更新",
  job_state_changed: "作业状态更新",
  arbitration_retry: "人工新会话执行",
  arbitration_guide: "人工指导",
  arbitration_switch_agent: "人工切换 Agent",
  goal_confirmed: "目标已确认",
  goal_updated: "目标已更新",
  project_created: "项目创建",
  project_reopened: "项目重新打开",
  project_completed: "项目完成",
  project_merged: "项目已合并",
  project_blocked: "项目阻塞",
  project_retry: "项目作业自动重试",
  job_retry: "作业新会话执行",
  job_continue: "继续原作业会话",
  job_continuation_invalid: "会话继续资格失效",
  project_paused: "项目暂停",
  project_paused_forced: "项目强制暂停",
  project_pausing: "项目暂停中",
  project_resumed: "项目恢复",
  project_archived: "项目归档",
  project_agents_updated: "项目 Agent 池更新",
  default_team_updated: "默认团队更新",
  task_agents_updated: "任务 Agent 池更新",
  agent_usage_reset: "Agent 用量重置",
  agent_unavailable: "Agent 不可用",
  analysis_message: "分析消息",
  analysis_questions: "分析提问",
  analysis_ready: "分析就绪",
  analysis_confirmed: "分析已确认",
  analysis_auto_confirmed: "分析自动确认",
  analysis_direct: "直接完成分析",
  analysis_failed: "分析失败",
  analysis_policy_updated: "分析策略更新",
  plan_created: "计划已生成",
  plan_failed: "计划失败",
  plan_ignored: "计划被忽略",
  plan_superseded: "计划被取代",
  task_created: "任务创建",
  task_executed: "任务执行",
  task_completed: "任务完成",
  task_retry: "任务重试",
  task_verification_waiting: "等待验证条件",
  task_decision_requested: "请求上级决策",
  project_acceptance_retried: "重新进行项目验收",
  task_blocked: "任务阻塞",
  auto_resume_queued: "限流冷却，等待自动继续",
  task_rejected: "任务验收未通过",
  task_queue_reordered: "任务队列调整",
  task_paused: "任务暂停",
  task_paused_forced: "任务强制暂停",
  task_pausing: "任务暂停中",
  task_resumed: "任务恢复",
  milestone_set: "里程碑设置",
  milestone_cleared: "里程碑取消",
  milestone_accepted: "里程碑通过",
  milestone_rejected: "里程碑未通过",
  milestone_acceptance_required: "里程碑待人工确认",
  milestone_merge_conflict: "里程碑合并冲突",
  milestone_replanning: "里程碑重新规划",
  report_ready: "报告就绪",
  report_opinion: "报告意见",
  report_rejected: "报告未通过",
  report_superseded: "报告被取代",
  project_accepted: "项目验收通过",
  project_acceptance_failed: "项目验收未通过",
  project_acceptance_blocked: "项目验收阻塞",
  acceptance_replan: "项目验收重新规划",
  acceptance_retry: "项目验收自动重试",
  acceptance_failed: "项目验收失败",
  acceptance_superseded: "项目验收结论作废",
  summary_failed: "总结失败",
  summarizing: "总结中",
  guidance: "补充指导",
  replan_requested: "重规划请求",
  replan_review_requested: "申请重规划审批",
  replan_review_planned: "重规划替代方案就绪",
  replan_review_rejected: "重规划申请被拒绝",
  replan_review_waiting: "重规划申请等待条件",
  replan_review_retried: "重规划审批重新处理",
  merge_conflict: "合并冲突",
  job_queued: "作业排队",
  job_started: "作业开始",
  job_continued: "作业继续",
  job_finished: "作业结束",
  job_failed: "作业失败",
  job_stalled: "作业卡死",
  job_stall_recovered: "作业自行恢复",
  job_recovered: "作业重新调度",
  direct_completed: "直接完成",
  direct_failed: "直接完成失败",
  up_to_date: "无需合并",
};

const KIND_TONES: Record<string, string> = {
  project_completed: "success",
  project_merged: "success",
  project_created: "info",
  project_reopened: "warn",
  project_blocked: "danger",
  project_retry: "warn",
  job_retry: "warn",
  project_paused: "warn",
  project_paused_forced: "warn",
  project_pausing: "warn",
  project_resumed: "info",
  project_archived: "muted",
  project_agents_updated: "muted",
  default_team_updated: "muted",
  task_agents_updated: "muted",
  agent_usage_reset: "muted",
  agent_unavailable: "warn",
  analysis_ready: "success",
  analysis_confirmed: "success",
  analysis_auto_confirmed: "success",
  analysis_direct: "info",
  analysis_failed: "danger",
  analysis_questions: "info",
  analysis_message: "info",
  analysis_policy_updated: "muted",
  plan_created: "success",
  plan_failed: "danger",
  plan_ignored: "warn",
  plan_superseded: "warn",
  task_created: "info",
  task_executed: "info",
  task_completed: "success",
  task_retry: "warn",
  task_blocked: "danger",
  auto_resume_queued: "warn",
  task_rejected: "danger",
  task_queue_reordered: "muted",
  task_paused: "warn",
  task_paused_forced: "warn",
  task_pausing: "warn",
  task_resumed: "info",
  milestone_set: "warn",
  milestone_cleared: "muted",
  milestone_accepted: "success",
  milestone_rejected: "danger",
  milestone_acceptance_required: "warn",
  milestone_merge_conflict: "danger",
  milestone_replanning: "warn",
  report_ready: "success",
  report_opinion: "info",
  report_rejected: "danger",
  report_superseded: "warn",
  summary_failed: "danger",
  summarizing: "info",
  guidance: "info",
  replan_requested: "warn",
  merge_conflict: "danger",
  job_queued: "info",
  job_started: "info",
  job_continued: "info",
  job_finished: "success",
  job_failed: "danger",
  job_stalled: "danger",
  job_stall_recovered: "warn",
  job_recovered: "warn",
  direct_completed: "success",
  direct_failed: "danger",
  up_to_date: "success",
};

function kindLabel(kind: string): string {
  return KIND_LABELS[kind] ?? kind;
}

function kindTone(kind: string): string {
  return KIND_TONES[kind] ?? (isJobKind(kind) ? "info" : "muted");
}

function isJobKind(kind: string): boolean {
  return JOB_KINDS.has(kind);
}

function isConfigKind(kind: string): boolean {
  return CONFIG_KINDS.has(kind);
}

function matchesFilter(kind: string, filter: EventFilter): boolean {
  if (filter === "all") return true;
  if (filter === "jobs") return isJobKind(kind);
  if (filter === "config") return isConfigKind(kind);
  return isKeyEventKind(kind);
}

/// 关键视图按作业整体保留：某个作业出现失败、卡死或恢复时带上它的全部阶段。
function filterEvents(events: AuditEvent[], filter: EventFilter): AuditEvent[] {
  if (filter !== "key") {
    return events.filter((event) => matchesFilter(event.kind, filter));
  }
  const keyJobs = new Set<string>();
  for (const event of events) {
    if (event.job_id && KEY_JOB_KINDS.has(event.kind)) keyJobs.add(event.job_id);
  }
  return events.filter((event) => {
    if (isConfigKind(event.kind)) return false;
    if (isJobKind(event.kind)) {
      return event.job_id ? keyJobs.has(event.job_id) : KEY_JOB_KINDS.has(event.kind);
    }
    return isKeyEventKind(event.kind);
  });
}

type TimelineItem =
  | { type: "event"; event: AuditEvent; anchor: AuditEvent }
  | { type: "job"; jobId: string; events: AuditEvent[]; anchor: AuditEvent }
  | { type: "group"; kind: string; events: AuditEvent[]; anchor: AuditEvent };

function buildTimeline(events: AuditEvent[]): TimelineItem[] {
  const jobStages = new Map<string, AuditEvent[]>();
  for (const event of events) {
    if (!isJobKind(event.kind) || !event.job_id) continue;
    const stages = jobStages.get(event.job_id) ?? [];
    stages.push(event);
    jobStages.set(event.job_id, stages);
  }

  const emittedJobs = new Set<string>();
  const items: TimelineItem[] = [];
  for (const event of events) {
    if (isJobKind(event.kind) && event.job_id) {
      if (emittedJobs.has(event.job_id)) continue;
      emittedJobs.add(event.job_id);
      const stages = jobStages.get(event.job_id) ?? [event];
      items.push({
        type: "job",
        jobId: event.job_id,
        events: stages,
        anchor: stages[stages.length - 1],
      });
      continue;
    }
    if (GROUP_KINDS.has(event.kind)) {
      const last = items[items.length - 1];
      if (last && last.type === "group" && last.kind === event.kind) {
        last.events.push(event);
        last.anchor = event;
      } else {
        items.push({ type: "group", kind: event.kind, events: [event], anchor: event });
      }
      continue;
    }
    items.push({ type: "event", event, anchor: event });
  }
  return items.sort((left, right) => anchorTime(left) - anchorTime(right));
}

function anchorTime(item: TimelineItem): number {
  const value = stageTime(item.anchor);
  return Number.isNaN(value) ? 0 : value;
}

function taskKeyFor(event: AuditEvent, taskKeys: Map<string, string>): string | null {
  if (!event.task_id) return null;
  return taskKeys.get(event.task_id) ?? null;
}

/// 作业行优先用结构化作业记录定位任务，事件只作为结构化记录缺失时的补充。
interface JobTaskRef {
  key: string | null;
  title: string | null;
}

function jobTask(
  jobId: string,
  events: AuditEvent[],
  jobMap: Map<string, JobSummary>,
  taskMap: Map<string, Task>,
  taskKeys: Map<string, string>,
): JobTaskRef {
  const job = jobMap.get(jobId);
  const taskId =
    job?.task_id ??
    events.find((event) => event.task_id)?.task_id ??
    null;
  const task = taskId ? taskMap.get(taskId) : undefined;
  if (task) return { key: task.key, title: task.title };
  return {
    key: taskId ? taskKeys.get(taskId) ?? null : taskKeyFor(events[0], taskKeys),
    title: null,
  };
}

function stageTime(event: AuditEvent): number {
  return new Date(event.created_at).getTime();
}

function jobRoleLabel(job: JobSummary | undefined): string {
  if (job) return ROLE_LABELS[job.role] ?? job.role;
  return ROLE_LABELS.executor;
}

function jobAgentName(job: JobSummary | undefined, events: AuditEvent[]): string {
  if (job) return job.agent_name ?? "未知 Agent";
  for (const event of events) {
    const dispatched = event.message.match(/作业已派发给 (.+?)(?:（|$)/);
    if (dispatched?.[1]) return dispatched[1].trim();
    const started = event.message.match(/作业开始（(.+?)）/);
    if (started?.[1]) return started[1].trim();
  }
  return "未知 Agent";
}

function jobResult(
  events: AuditEvent[],
  jobs: Map<string, JobSummary>,
  jobId: string,
): { text: string; tone: string } {
  const job = jobs.get(jobId);
  if (job) {
    return { text: jobStatusLabel(job.status), tone: toneForStatus(job.status) };
  }
  const kinds = new Set(events.map((event) => event.kind));
  if (kinds.has("job_failed") || kinds.has("job_stalled")) {
    return { text: JOB_STATUS_LABELS.failed, tone: "danger" };
  }
  const finished = events.find((event) => event.kind === "job_finished");
  if (finished) {
    return finished.message.includes("失败")
      ? { text: JOB_STATUS_LABELS.failed, tone: "danger" }
      : { text: JOB_STATUS_LABELS.succeeded, tone: "success" };
  }
  if (kinds.has("job_started")) {
    return { text: JOB_STATUS_LABELS.running, tone: "info" };
  }
  return { text: "排队", tone: "warn" };
}

function jobDurationMs(events: AuditEvent[]): number | null {
  const times = events.map(stageTime).filter((value) => !Number.isNaN(value));
  if (times.length < 2) return null;
  const elapsed = Math.max(...times) - Math.min(...times);
  return elapsed > 0 ? elapsed : null;
}

/// 作业阶段（一次 Agent 调用内部的事件）用短词，与作业状态文案区分开。
const JOB_STAGE_LABELS: Record<string, string> = {
  job_queued: "排队",
  job_started: "开始",
  job_finished: "结束",
  job_failed: "失败",
  job_stalled: "卡死",
  job_stall_recovered: "自行恢复",
  job_recovered: "重新调度",
};

export function EventTimeline({
  events,
  tasks = [],
  jobs = [],
  defaultFilter = "key",
  showFilters = true,
  emptyText = "暂无事件",
  onOpenTask,
  onOpenJob,
}: {
  events: AuditEvent[];
  tasks?: Task[];
  jobs?: JobSummary[];
  defaultFilter?: EventFilter;
  showFilters?: boolean;
  emptyText?: string;
  onOpenTask?: (taskId: string) => void;
  onOpenJob?: (jobId: string) => void;
}) {
  const [filter, setFilter] = useState<EventFilter>(defaultFilter);
  // 对象过滤：项目级事件与单个任务的事件分开查看；不跨会话保存。
  const [object, setObject] = useState<string>("all");
  const [visibleCount, setVisibleCount] = useState(20);

  const scoped = useMemo(() => {
    if (object === "all") return events;
    if (object === "project") return events.filter((event) => !event.task_id);
    return events.filter((event) => event.task_id === object);
  }, [events, object]);

  const taskKeys = useMemo(() => {
    const map = new Map<string, string>();
    for (const task of tasks) map.set(task.id, task.key);
    return map;
  }, [tasks]);

  const jobMap = useMemo(() => {
    const map = new Map<string, JobSummary>();
    for (const job of jobs) map.set(job.id, job);
    return map;
  }, [jobs]);

  const taskMap = useMemo(() => {
    const map = new Map<string, Task>();
    for (const task of tasks) map.set(task.id, task);
    return map;
  }, [tasks]);

  const counts = useMemo(() => {
    const result: Record<EventFilter, number> = { key: 0, all: 0, jobs: 0, config: 0 };
    for (const definition of FILTERS) {
      result[definition.key] = buildTimeline(filterEvents(scoped, definition.key)).length;
    }
    return result;
  }, [scoped]);

  const items = useMemo(() => {
    return buildTimeline(filterEvents(scoped, filter)).reverse();
  }, [scoped, filter]);

  return (
    <div className="event-timeline">
      {showFilters ? (
        <div className="event-toolbar">
          {tasks.length > 0 ? (
            <select
              className="event-object-filter"
              aria-label="按对象过滤"
              value={object}
              onChange={(event) => {
                setObject(event.target.value);
                setVisibleCount(20);
              }}
            >
              <option value="all">全部对象</option>
              <option value="project">仅项目级</option>
              {tasks.map((task) => (
                <option key={task.id} value={task.id}>
                  {task.key} {task.title}
                </option>
              ))}
            </select>
          ) : null}
          <div className="event-filters" role="group" aria-label="事件过滤">
            {FILTERS.map((definition) => (
              <button
                key={definition.key}
                type="button"
                aria-pressed={filter === definition.key}
                className={`ghost event-filter${filter === definition.key ? " active" : ""}`}
                onClick={() => { setFilter(definition.key); setVisibleCount(20); }}
              >
                {definition.label}
                <span className="event-filter-count">{counts[definition.key]}</span>
              </button>
            ))}
          </div>
          <span className="muted event-result-count" role="status">显示 {Math.min(visibleCount, items.length)} / {items.length} 条</span>
        </div>
      ) : null}

      {items.length === 0 ? (
        <div className="muted event-empty">{emptyText}</div>
      ) : (
        <div className="events">
          {items.slice(0, visibleCount).map((item) => {
            if (item.type === "job") {
              return (
                <JobRow
                  key={`job-${item.jobId}`}
                  item={item}
                  task={jobTask(item.jobId, item.events, jobMap, taskMap, taskKeys)}
                  jobs={jobMap}
                  onOpenJob={onOpenJob}
                />
              );
            }
            if (item.type === "group" && item.events.length > 1) {
              return <GroupRow key={`group-${item.kind}-${item.anchor.id}`} item={item} />;
            }
            const event = item.type === "event" ? item.event : item.events[0];
            return (
              <EventRow
                key={`event-${event.id}`}
                event={event}
                taskKey={taskKeyFor(event, taskKeys)}
                onOpenTask={onOpenTask}
              />
            );
          })}
        </div>
      )}
      {items.length > visibleCount ? <div className="button-row"><button className="secondary" onClick={() => setVisibleCount(count => count + 20)}>加载更早 20 条</button></div> : null}
    </div>
  );
}

function EventRow({
  event,
  taskKey,
  onOpenTask,
}: {
  event: AuditEvent;
  taskKey: string | null;
  onOpenTask?: (taskId: string) => void;
}) {
  return (
    <div className="event-item">
      <div className="event">
        <div className="event-kind">
          <Badge tone={kindTone(event.kind)}>{kindLabel(event.kind)}</Badge>
        </div>
        <div className="event-message">
          <EventMessage event={event} />
        </div>
        <div className="event-meta muted">
          {taskKey && event.task_id && onOpenTask ? (
            <button
              type="button"
              className="ghost event-task"
              onClick={() => onOpenTask(event.task_id as string)}
            >
              {taskKey}
            </button>
          ) : taskKey ? (
            <span className="event-task">{taskKey}</span>
          ) : null}
          <span className="event-time">{formatTime(event.created_at)}</span>
        </div>
      </div>
    </div>
  );
}

function GroupRow({ item }: { item: Extract<TimelineItem, { type: "group" }> }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="event-item">
      <div className="event">
        <div className="event-kind">
          <Badge tone={kindTone(item.kind)}>
            {kindLabel(item.kind)} ×{item.events.length}
          </Badge>
        </div>
        <div className="event-message">
          <button
            type="button"
            className="ghost event-toggle"
            aria-expanded={open}
            onClick={() => setOpen((current) => !current)}
          >
            {open ? "收起分组" : `展开 ${item.events.length} 条记录`}
          </button>
        </div>
        <div className="event-meta muted">
          <span className="event-time">{formatTime(item.anchor.created_at)}</span>
        </div>
      </div>
      {open ? (
        <div className="event-expanded">
          {[...item.events].reverse().map((event) => (
            <div className="event-sub" key={event.id}>
              <span className="event-sub-time muted">{formatTime(event.created_at)}</span>
              <span className="event-sub-message">
                <EventMessage event={event} />
              </span>
            </div>
          ))}
        </div>
      ) : null}
    </div>
  );
}

function JobRow({
  item,
  task,
  jobs,
  onOpenJob,
}: {
  item: Extract<TimelineItem, { type: "job" }>;
  task: JobTaskRef;
  jobs: Map<string, JobSummary>;
  onOpenJob?: (jobId: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const job = jobs.get(item.jobId);
  const role = jobRoleLabel(job);
  const agent = jobAgentName(job, item.events);
  const result = jobResult(item.events, jobs, item.jobId);
  const failure = job?.failure_summary ?? null;
  const duration = job?.duration_ms ?? jobDurationMs(item.events);
  const stages = [...item.events].sort((left, right) => stageTime(left) - stageTime(right));

  return (
    <div className="event-item">
      <div className="event">
        <div className="event-kind">
          <Badge tone={result.tone}>{role}作业</Badge>
        </div>
        <div className="event-message">
          <button
            type="button"
            className="ghost event-toggle event-job-title"
            aria-expanded={open}
            onClick={() => setOpen((current) => !current)}
          >
            {agent} · {result.text} · {duration === null ? "—" : formatMillis(duration)}
          </button>
          {task.title ? (
            <span className="event-job-task" title={task.title}>
              {task.key ? `${task.key} · ` : ""}
              {shortText(task.title, 60)}
            </span>
          ) : null}
          {onOpenJob ? (
            <button
              type="button"
              className="ghost event-toggle"
              onClick={() => onOpenJob(item.jobId)}
            >
              查看作业
            </button>
          ) : null}
          {failure ? (
            <span className="event-failure">
              <Badge tone="danger" title={failure.message}>
                {failureSummaryLabel(failure.kind, failure.ai_category)}
              </Badge>
              <span className="event-failure-message">{shortText(failure.message, 100)}</span>
            </span>
          ) : null}
        </div>
        <div className="event-meta muted">
          {task.key ? <span className="event-task">{task.key}</span> : null}
          <span className="event-time">{formatTime(item.anchor.created_at)}</span>
        </div>
      </div>
      {open ? (
        <div className="event-expanded event-stages">
          {stages.map((stage) => (
            <div className="event-stage" key={stage.id}>
              <span className="event-stage-name">{JOB_STAGE_LABELS[stage.kind] ?? kindLabel(stage.kind)}</span>
              <span className="event-stage-time muted">{formatTime(stage.created_at)}</span>
              <span className="event-stage-message">
                <EventMessage event={stage} />
              </span>
            </div>
          ))}
        </div>
      ) : null}
    </div>
  );
}

function EventMessage({ event }: { event: AuditEvent }) {
  const [open, setOpen] = useState(false);
  const [loading, setLoading] = useState(false);
  const [full, setFull] = useState<string | null>(null);
  const [error, setError] = useState("");
  const preview = eventSummary(event.message, PREVIEW_CHARS);
  const long = event.message_length > PREVIEW_CHARS || preview !== event.message;

  async function load() {
    setOpen(true);
    if (full !== null || loading) return;
    setLoading(true);
    setError("");
    try {
      const detail = await api.getEvent(event.id);
      setFull(detail.message);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setLoading(false);
    }
  }

  if (!long) {
    return <span className="event-preview">{event.message}</span>;
  }

  return (
    <div className="event-message-body">
      {open ? (
        <>
          {loading ? <span className="muted">加载完整事件…</span> : null}
          {error ? <span className="event-error">{error}</span> : null}
          {full !== null ? <RichContent content={full} format="text" /> : null}
          {full !== null || error ? (
            <button type="button" className="ghost event-toggle" onClick={() => setOpen(false)}>
              收起
            </button>
          ) : null}
        </>
      ) : (
        <>
          <span className="event-preview">
            {preview}
            {long ? "…" : ""}
          </span>
          <button type="button" className="ghost event-toggle" onClick={() => void load()}>
            查看完整（{event.message_length} 字）
          </button>
        </>
      )}
    </div>
  );
}
