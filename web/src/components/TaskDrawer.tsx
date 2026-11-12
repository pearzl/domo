/**
 * 任务抽屉：控制、结果、验收、历史、依赖与配置的呈现顺序由布局模块决定。
 * 抽屉按任务重建，草稿与焦点还原都只作用于当前任务。
 */
import { useEffect, useId, useRef, useState } from "react";
import type { ProjectDetail, Task } from "../types";
import { api, errorMessage } from "../api";
import { InputBox } from "./InputBox";
import { useDraftValue } from "./useDraft";
import { JobDetailView, JobRecordList } from "./JobDetailView";
import { TaskHistoryBlock } from "./TaskHistory";
import { RichContent } from "./RichContent";
import {
  ResultSummary,
  VerificationRecapBlock,
  useVerificationHistory,
} from "./TaskVerification";
import { TaskAgentPoolPanel } from "./TaskAgentPoolPanel";
import { EventTimeline } from "./EventTimeline";
import { HumanAcceptancePanel } from "./HumanAcceptancePanel";
import { ArbitrationPanel } from "./ArbitrationPanel";
import { taskHistory } from "../presentation/taskHistory";
import { latestFailedJobId } from "../presentation/jobSelection";
import { isReordableQueueTask, reordableQueueIds } from "../taskQueue";
import { queueSummary } from "../presentation/taskList";
import { verificationRecap } from "../presentation/taskSummary";
import {
  DRAWER_ACCEPTANCE_TITLE,
  DRAWER_CONTENT_SECTION_CLASS,
  DRAWER_DESCRIPTION_TITLE,
  DRAWER_FEEDBACK_TITLE,
  DRAWER_LEAD_TITLES,
  DRAWER_TAB_LABELS,
  DRAWER_TAB_ORDER,
  DEPS_FIELD_LABELS,
  DEPS_PRIMARY_FIELDS,
  acceptanceMarkdown,
  depsFoldedFields,
  drawerLayout,
  drawerTabSections,
  hasVerifierFeedback,
  rawErrorEntry,
  verifierFeedback,
  type DepsField,
  type DrawerTabKey,
  type DrawerTailSection,
} from "../presentation/taskDrawer";
import {
  Badge,
  FAILURE_KIND_LABELS,
  FailureSummaryNote,
  TaskStateBadge,
  failureSummaryTitle,
} from "../ui";

/// 与后端在回收工作区前写入的标记保持一致。
const ARTIFACTS_RELEASING = "releasing";

export function TaskDrawer({
  task,
  detail,
  onClose,
  onRetry,
  onRetryJob,
  onRestartJob,
  onSaveGuidance,
  onToggleMilestone,
  onRefresh,
  archived,
  busy,
  agentName,
  snapshotVersion = 0,
}: {
  task: Task;
  detail: ProjectDetail;
  onClose: () => void;
  onRetry: () => void;
  onRetryJob: (jobId: string) => void;
  onRestartJob?: (jobId: string) => void;
  onSaveGuidance: (guidance: string) => Promise<boolean>;
  onToggleMilestone: () => void;
  onRefresh: () => Promise<void>;
  archived: boolean;
  busy: boolean;
  agentName: (id: string | null) => string;
  /** 项目快照版本：验收记录随任务与作业一起刷新。 */
  snapshotVersion?: number;
}) {
  const isGit = detail.project.workspace_type !== "plain";
  const jobs = detail.jobs.filter((job) => job.task_id === task.id);
  // 验收摘要优先取逐轮验收记录；接口不可用时呈现层回退到任务字段并标注来源。
  const verificationHistory = useVerificationHistory(
    task.project_id,
    task.id,
    snapshotVersion,
  );
  // 执行与验收历史只按轮次对齐作业元信息，结果与原因长文本在作业视图中查看。
  // 当前轮次 = 验收退回次数 + 1；退回后尚未重新派发时，历史补一个空的当前轮。
  const history = taskHistory(
    jobs,
    verificationHistory.history,
    verificationHistory.state,
    task.rejections + 1,
  );
  // 跳转到作业详情：记录目标作业与跳转序号，作业记录列表据此展示并展开该作业。
  const [focusJob, setFocusJob] = useState<{ jobId: string; nonce: number }>({
    jobId: "",
    nonce: 0,
  });
  // 五个视图各自成页：当前视图决定哪一块内容可见，切页不改变页面其余状态。
  const [activeTab, setActiveTab] = useState<DrawerTabKey>("status");
  // 从执行历史跳作业：先切到作业记录视图，再让目标作业展开并聚焦。
  const jumpToJob = (jobId: string) => {
    setFocusJob((current) => ({ jobId, nonce: current.nonce + 1 }));
    setActiveTab("jobs");
  };

  const artifactsReleasing = task.artifacts_released_at === ARTIFACTS_RELEASING;
  const artifactsReleased = Boolean(task.artifacts_released_at);
  const archiveReference = task.branch
    ? `refs/domo-archive/heads/${task.branch}`
    : null;
  const archiveRecovery =
    task.branch && archiveReference
      ? `git branch ${task.branch} ${archiveReference}`
      : null;
  const retryableJobId =
    !archived && task.status === "blocked" && task.human_gate !== "milestone"
      ? latestFailedJobId(jobs)
      : null;
  // 后继由依赖声明反推：任何依赖本任务 key 的任务都要等它完成。
  const successors = detail.tasks.filter((item) => item.deps.includes(task.key));
  const taskEvents = (detail.events ?? []).filter((event) => event.task_id === task.id);
  const guidanceDraft = useDraftValue(
    { projectId: task.project_id, taskId: task.id, field: "guidance" },
    task.guidance,
  );
  const guidance = guidanceDraft.value;
  const setGuidance = guidanceDraft.setValue;
  const [controlBusy, setControlBusy] = useState(false);
  const [controlError, setControlError] = useState("");
  const guidanceLocked = archived || task.stage === "completed" || task.status === "canceled";
  const taskPaused = task.status === "paused" || task.status === "pausing";
  // 首区块按状态决定：blocked 与里程碑人工验收先裁决，已完成/已取消先给结果，其余进行中先给控制条。
  const layout = drawerLayout({ ...task, archived });
  // 任务失败分类优先取摘要里的 kind：last_failure_kind 只在尝试上限时写入。
  const failure = task.failure_summary ?? null;
  const failureKind = failure?.kind ?? task.last_failure_kind;
  // 摘要带来源（机械 / AI / 分析中），仅在没有摘要时退回枚举标签。
  const failureTitle = failure
    ? failureSummaryTitle(failure)
    : failureKind
      ? FAILURE_KIND_LABELS[failureKind] ?? failureKind
      : "";
  // 视图分组：每个 tail 区块只归属一个视图，切换视图即换页。
  const tabSections = drawerTabSections(layout);
  // 裁决面板与原始错误入口已经呈现失败原因，验收摘要不再重复同一条原文。
  const verificationRecapValue = verificationRecap(
    {
      ...task,
      last_error: layout.gateCarriesError || rawErrorEntry(layout) === "collapsed"
        ? null
        : task.last_error,
    },
    verificationHistory.history,
    verificationHistory.state,
  );
  const resultFirst = layout.lead === "result";
  const canControl =
    !archived && task.stage !== "completed" && task.status !== "canceled";
  // 暂停分两层：项目级暂停与任务自身暂停。控制条只作用于任务，
  // 因此必须说明“继续”解除的是哪一层。
  const projectPaused =
    detail.project.status === "paused" || detail.project.status === "pausing";
  const pauseScopeText =
    projectPaused && taskPaused
      ? "项目级暂停与任务暂停同时生效：这里的“继续”只解除任务暂停，项目仍需在页头继续。"
      : projectPaused
        ? "当前是项目级暂停，任务随项目一起停下；如需单独推进该任务，请先在页头继续项目。"
        : taskPaused
          ? "当前是任务自身暂停：“继续”只恢复这个任务，不影响其他任务。"
          : "任务未暂停；“暂停”只作用于本任务，项目级暂停在页头操作。";
  const canReorder = isReordableQueueTask(task, archived);
  const edge = queueSummary(reordableQueueIds(detail.tasks, archived), task.id);
  const titleId = useId();
  const drawerRef = useRef<HTMLElement | null>(null);
  const closeRef = useRef<HTMLButtonElement | null>(null);
  // 打开时记录焦点来源，关闭后把焦点还给打开前的任务行或卡片。
  const returnFocusRef = useRef<HTMLElement | null>(null);
  useEffect(() => {
    const active = document.activeElement;
    const overflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    returnFocusRef.current = active instanceof HTMLElement ? active : null;
    closeRef.current?.focus();
    return () => {
      document.body.style.overflow = overflow;
      const target = returnFocusRef.current;
      if (target?.isConnected) target.focus();
      returnFocusRef.current = null;
    };
  }, []);
  // 切页后回到页首：每个视图从自己的开头读起，不继承上一个视图的滚动位置。
  useEffect(() => {
    const body = drawerRef.current?.querySelector<HTMLElement>(".drawer-body");
    body?.scrollTo({ top: 0 });
  }, [activeTab]);
  // 选项卡键盘操作：左右方向键在视图之间移动并把焦点落到目标选项卡，Home/End 直达首尾。
  function handleTabsKeyDown(event: React.KeyboardEvent<HTMLDivElement>) {
    const index = DRAWER_TAB_ORDER.indexOf(activeTab);
    const target =
      event.key === "Home"
        ? DRAWER_TAB_ORDER[0]
        : event.key === "End"
          ? DRAWER_TAB_ORDER[DRAWER_TAB_ORDER.length - 1]
          : event.key === "ArrowRight"
            ? DRAWER_TAB_ORDER[(index + 1) % DRAWER_TAB_ORDER.length]
            : event.key === "ArrowLeft"
              ? DRAWER_TAB_ORDER[
                  (index - 1 + DRAWER_TAB_ORDER.length) % DRAWER_TAB_ORDER.length
                ]
              : null;
    if (!target) return;
    event.preventDefault();
    setActiveTab(target);
    drawerRef.current
      ?.querySelector<HTMLButtonElement>(`#${drawerTabId(target)}`)
      ?.focus();
  }
  // 抽屉内 Tab 循环，Esc 关闭；焦点不会被背后的页面接走。
  function handleDrawerKeyDown(event: React.KeyboardEvent<HTMLElement>) {
    if (event.key === "Escape") {
      event.stopPropagation();
      event.preventDefault();
      onClose();
      return;
    }
    if (event.key !== "Tab") return;
    const drawer = drawerRef.current;
    if (!drawer) return;
    const focusable = Array.from(
      drawer.querySelectorAll<HTMLElement>(
        'a[href], button, input, select, textarea, summary, [tabindex]:not([tabindex="-1"])',
      ),
    ).filter(
      (element) =>
        !element.hasAttribute("disabled") &&
        element.getAttribute("aria-hidden") !== "true" &&
        element.tabIndex !== -1 &&
        element.getClientRects().length > 0,
    );
    if (focusable.length === 0) {
      event.preventDefault();
      return;
    }
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    const current = document.activeElement;
    if (event.shiftKey) {
      if (current === first || !drawer.contains(current)) {
        event.preventDefault();
        last.focus();
      }
    } else if (current === last || !drawer.contains(current)) {
      event.preventDefault();
      first.focus();
    }
  }
  async function control(action: () => Promise<unknown>) {
    setControlBusy(true);
    setControlError("");
    try {
      await action();
      await onRefresh();
    } catch (err) {
      setControlError(errorMessage(err));
    } finally {
      setControlBusy(false);
    }
  }
  // 结果摘要按 Markdown 排版，并标注来自哪一次执行作业；没有结果时给出空状态。
  const resultSection = (
    <ResultSummary taskId={task.id} summary={task.result_summary} jobs={jobs} />
  );
  const verificationSection = <>
    <VerificationRecapBlock recap={verificationRecapValue} />
    {verificationHistory.history?.verifications.filter(record => record.evidence).map(record => (
      <details key={record.id}><summary>第 {record.round} 轮验收证据 · 契约 #{record.evidence!.contract_id}</summary>
        <p>产物版本：{record.evidence!.artifact_version ?? "普通工作区当前产物，不提供历史内容恢复"}</p>
        <p>检查时间：{record.finished_at ?? "—"}</p>
        {record.evidence!.record
          ? <RichContent content={record.evidence!.record} format="markdown" />
          : <p>本轮未提供验收执行记录</p>}
        <p>未覆盖风险：{record.evidence!.risks.join("；") || "无声明"}</p>
        <p>人工检查项：{record.evidence!.human_checks.join("；") || "无声明"}</p>
      </details>
    ))}
  </>;
  // 作业记录：从执行历史跳转时，目标作业即使不在最近几条也保持可见并展开。
  const jobsSection = (
    <section>
      <h3>作业（{jobs.length}）</h3>
      <JobRecordList
        jobs={jobs}
        revealJobId={focusJob.jobId || null}
        renderJob={(job) => (
          <JobDetailView
            key={job.id}
            job={job}
            retryable={job.id === retryableJobId}
            readOnly={archived}
             onRetry={() => onRetryJob(job.id)}
             onRestart={onRestartJob ? () => onRestartJob(job.id) : undefined}
            focusNonce={job.id === focusJob.jobId ? focusJob.nonce : 0}
          />
        )}
      />
    </section>
  );
  const historySection = (
    <TaskHistoryBlock history={history} onJumpToJob={jumpToJob} />
  );
  // 任务自己的事件时间线：阶段状态变更、裁决、验收证据与作业记录都在这里。
  const eventsSection = (
    <section>
      <h3>事件（{taskEvents.length}）</h3>
      <EventTimeline
        events={taskEvents}
        tasks={detail.tasks}
        jobs={detail.jobs}
        defaultFilter="all"
        showFilters={false}
        emptyText="该任务暂无事件"
      />
    </section>
  );
  const feedbackSection =
    hasVerifierFeedback(task) ? (
      <section className="task-feedback" data-drawer-block="feedback">
        <h3>{DRAWER_FEEDBACK_TITLE}</h3>
        {!resultFirst && verificationRecapValue.conclusion === "rejected" ? <div className="latest-feedback"><strong>最近一次验收未通过，修复后需重新核验</strong>{verificationRecapValue.reason ? <RichContent content={verificationRecapValue.reason} format="markdown" /> : null}</div> : null}
        <details className="reference-fold current-feedback">
          <summary>当前待处理反馈（{verifierFeedback(task.verifier_issues).length} 条）</summary>
          <p className="muted">以下为最近一次验收或合入返回的待处理问题，修复或补齐条件后需重新核验。历轮反馈与证据保留在作业历史中。</p>
        <ul>
          {verifierFeedback(task.verifier_issues).map((issue, index) => (
            <li key={`${index}-${issue}`}>
              <RichContent content={issue} />
            </li>
          ))}
        </ul>
        </details>
      </section>
    ) : null;
  // 任务描述与验收标准同级并列：同一个容器类、同一级标题、同一套 Markdown 排版。
  const descriptionSection = (
    <section className={DRAWER_CONTENT_SECTION_CLASS} data-drawer-block="description">
      <h3>{DRAWER_DESCRIPTION_TITLE}</h3>
      <RichContent
        content={task.description}
        format="markdown"
        emptyText="没有记录任务描述。"
      />
    </section>
  );
  const acceptanceSection = (
    <section className={DRAWER_CONTENT_SECTION_CLASS} data-drawer-block="acceptance">
      <h3>{DRAWER_ACCEPTANCE_TITLE}</h3>
      <RichContent
        content={acceptanceMarkdown(task.acceptance)}
        format="markdown"
        emptyText="没有记录验收标准。"
      />
    </section>
  );
  // 依赖与位置分层：依赖、排队位置与等待原因常显，其余字段折叠在“更多位置信息”中。
  const depsRow = (field: DepsField) => {
    const label = DEPS_FIELD_LABELS[field];
    switch (field) {
      case "deps":
        return (
          <div className="kv" key={field}>
            <span>{label}</span>
            <span>{task.deps.length ? task.deps.join(", ") : "无"}</span>
          </div>
        );
      case "queue":
        return (
          <div className="kv" key={field}>
            <span>{label}</span>
            <span>
              {edge.position > 0
                ? `可调整队列第 ${edge.position}/${edge.total} 位`
                : task.queue_position !== null
                  ? `派发队列第 ${task.queue_position} 位`
                  : "未在队列中"}
            </span>
          </div>
        );
      case "waitingReason":
        return (
          <div className="kv" key={field}>
            <span>{label}</span>
            <span>{task.status === "blocked"
              ? task.waiting_reason ?? "查看技术详情或作业记录"
              : task.waiting_reason ?? "—"}</span>
          </div>
        );
      case "failureKind":
        return (
          <div className="kv" key={field}>
            <span>{label}</span>
            <span>{failureTitle || "—"}</span>
          </div>
        );
      case "agent":
        return (
          <div className="kv" key={field}>
            <span>{label}</span>
            <span>{agentName(task.agent_id)}</span>
          </div>
        );
      case "branch":
        return (
          <div className="kv" key={field}>
            <span>{label}</span>
            <span className="mono">{task.branch ?? "—"}</span>
          </div>
        );
      case "worktree":
        return (
          <div className="kv" key={field}>
            <span>{label}</span>
            <span className="badge-row">
              <span className="mono">
                {task.worktree ??
                  (artifactsReleasing
                    ? "回收中"
                    : artifactsReleased
                      ? "已回收"
                      : "尚未创建")}
              </span>
              {task.worktree && artifactsReleased ? (
                <Badge
                  tone="muted"
                  title="工作区已回收，分支提交保留在 refs/domo-archive"
                >
                  {artifactsReleasing ? "回收中" : "已回收"}
                </Badge>
              ) : null}
            </span>
          </div>
        );
      case "archiveRef":
        return (
          <div className="kv" key={field}>
            <span>{label}</span>
            <span className="mono">{archiveReference}</span>
          </div>
        );
      case "archiveRecovery":
        return (
          <div className="kv" key={field}>
            <span>{label}</span>
            <span className="mono">{archiveRecovery}</span>
          </div>
        );
    }
  };
  const depsFolded = depsFoldedFields({
    archiveReference: Boolean(archiveReference && artifactsReleased && !artifactsReleasing),
    archiveRecovery: Boolean(artifactsReleased && !artifactsReleasing && archiveRecovery),
  }).filter(
    (field) =>
      isGit ||
      (field !== "branch" && field !== "worktree" && field !== "archiveRef" &&
        field !== "archiveRecovery"),
  );
  const depsSection = (
    <section className="task-deps">
      <h3>依赖与位置</h3>
      {DEPS_PRIMARY_FIELDS.map(depsRow)}
      <div className="kv">
        <span>后继</span>
        <span>
          {successors.length
            ? successors.map((item) => `${item.key} ${item.title}`).join("、")
            : "无"}
        </span>
      </div>
      <details className="drawer-fold deps-fold">
        <summary>更多位置信息</summary>
        {depsFolded.map(depsRow)}
      </details>
    </section>
  );
  const rawErrorSection =
    rawErrorEntry(layout) === "collapsed" && task.last_error ? (
      <details className="raw-error drawer-fold" key="rawError">
        <summary>查看原始错误（{task.last_error.length} 字符）</summary>
        {task.failure_summary ? (
          <FailureSummaryNote summary={task.failure_summary} showMessage />
        ) : null}
        <div className="error-box">
          <RichContent content={task.last_error} />
        </div>
      </details>
    ) : null;
  const saveGuidance = async () => {
    const ok = await onSaveGuidance(guidance);
    if (ok) guidanceDraft.clear(guidance);
  };
  const guidanceEditor = (
    <section>
      <h3>人工指导</h3>
      <InputBox
        value={guidance}
        onChange={setGuidance}
        draftKey={guidanceDraft.key}
        rows={4}
        maxAutoGrowChars={520}
        disabled={guidanceLocked || busy}
        placeholder="指导会在该任务下一次执行作业时生效；保存后，执行者会带着这段说明开始下一次作业。"
        actions={
          <div className="button-row guidance-actions">
            <button
              className="primary"
              disabled={
                guidanceLocked ||
                busy ||
                !guidance.trim() ||
                guidance.trim() === task.guidance.trim()
              }
              onClick={() => void saveGuidance()}
            >
              保存指导
            </button>
            {guidanceLocked ? (
              <span className="muted">
                {task.status === "canceled"
                  ? "任务已取消，不能再编辑指导。"
                  : task.stage === "completed"
                    ? "任务已完成，不能再编辑指导。"
                    : "项目已归档，不能再编辑指导。"}
              </span>
            ) : null}
          </div>
        }
      />
    </section>
  );
  const guidanceReadonly = (
    <details className="drawer-fold">
      <summary>人工指导</summary>
      <RichContent content={task.guidance} emptyText="没有人工指导。" />
    </details>
  );
  const agentPoolSection = (
    <TaskAgentPoolPanel
      task={task}
      activeRole="executor"
      onRefresh={onRefresh}
      disabled={archived || task.stage === "completed" || task.status === "canceled"}
    />
  );
  const controlSection = canControl ? (
    <div className="task-control">
      <div className="task-control-bar">
      {taskPaused ? (
        <button
          className="secondary"
          disabled={controlBusy}
          onClick={() => void control(() => api.resumeTask(task.project_id, task.id))}
        >
          继续
        </button>
      ) : (
        <>
          <button
            className="secondary"
            disabled={controlBusy}
            onClick={() => void control(() => api.pauseTask(task.project_id, task.id))}
          >
            暂停
          </button>
          <button
            className="danger"
            disabled={controlBusy}
            onClick={() => {
              if (window.confirm("强制暂停会终止当前作业；之后点“继续”重新派发。确认继续？")) {
                void control(() => api.pauseTask(task.project_id, task.id, true));
              }
            }}
          >
            强制暂停
          </button>
        </>
      )}
      {canReorder ? (
        <>
          <button
            className="ghost"
            disabled={controlBusy || !edge.canMoveUp}
            aria-label={`${task.key} 排队上移`}
            title={edge.canMoveUp ? "上移一位" : "已经在可调整队列首位"}
            onClick={() =>
              void control(() => api.reorderTaskQueue(task.project_id, task.id, "up"))
            }
          >
            上移
          </button>
          <button
            className="ghost"
            disabled={controlBusy || !edge.canMoveDown}
            aria-label={`${task.key} 排队下移`}
            title={edge.canMoveDown ? "下移一位" : "已经在可调整队列末位"}
            onClick={() =>
              void control(() => api.reorderTaskQueue(task.project_id, task.id, "down"))
            }
          >
            下移
          </button>
        </>
      ) : null}
      </div>
      <p className="muted task-control-note">{pauseScopeText}</p>
    </div>
  ) : null;
  const milestoneSection = (
    <div className="milestone-bar">
      <span className="muted">
        {task.milestone
          ? "验收者通过后不会自动合并，需要人工确认。"
          : "把任务标记为里程碑，验收通过后交给人工确认。"}
      </span>
      <button
        className={task.milestone ? "secondary" : "ghost"}
        disabled={
          archived ||
          busy ||
          task.stage === "completed" ||
          task.status === "canceled" ||
          task.human_gate === "milestone"
        }
        onClick={onToggleMilestone}
      >
        {task.milestone ? "取消里程碑" : "标记为里程碑"}
      </button>
    </div>
  );
  const gateSection =
    task.human_gate === "milestone" ? (
      <HumanAcceptancePanel
        task={task}
        projectId={task.project_id}
        onRefresh={onRefresh}
        disabled={archived}
      />
    ) : task.status === "blocked" ? (
      <ArbitrationPanel
        projectId={task.project_id}
        task={task}
        onRefresh={onRefresh}
        disabled={archived}
        onLegacyRetry={onRetry}
      />
    ) : null;
  // 首区块：gate 由裁决/人工验收面板承载，result 由结果摘要承载，control 由控制条承载。
  const controlBlock = (
    <section className="task-control" aria-label={DRAWER_LEAD_TITLES.control}>
      <h3>控制</h3>
      {controlSection ?? <p className="muted">该任务当前没有可用的控制操作。</p>}
      {controlError ? <div className="error-box">{controlError}</div> : null}
    </section>
  );
  const guidanceSection = guidanceLocked ? guidanceReadonly : guidanceEditor;
  const tailBlock = (key: DrawerTailSection) => {
    switch (key) {
      case "control":
        return <div key={key}>{controlBlock}</div>;
      case "verification":
        return <div key={key}>{verificationSection}</div>;
      case "history":
        return <div key={key}>{historySection}</div>;
      case "milestone":
        return <div key={key}>{milestoneSection}</div>;
      case "result":
        return <div key={key}>{resultSection}</div>;
      case "description":
        return <div key={key}>{descriptionSection}</div>;
      case "acceptance":
        return <div key={key}>{acceptanceSection}</div>;
      case "feedback":
        return feedbackSection ? <div key={key}>{feedbackSection}</div> : null;
      case "deps":
        return <div key={key}>{depsSection}</div>;
      case "rawError":
        return rawErrorSection;
      case "guidance":
        return <div key={key}>{guidanceSection}</div>;
      case "jobs":
        return <div key={key}>{jobsSection}</div>;
      case "events":
        return <div key={key}>{eventsSection}</div>;
      case "agentPool":
        return (
          <section className="drawer-config" key={key}>
            <h3>配置</h3>
            {agentPoolSection}
          </section>
        );
    }
  };
  return (
    <div className="drawer-backdrop" onClick={onClose}>
      <aside
        className="drawer"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        data-drawer-lead={layout.lead}
        ref={drawerRef}
        onKeyDown={handleDrawerKeyDown}
        onClick={(event) => event.stopPropagation()}
      >
        <div className="drawer-header">
          <div>
            <div className="muted">{task.key}</div>
            <h2 id={titleId}>{task.title}</h2>
          </div>
          <button className="ghost" ref={closeRef} onClick={onClose}>
            关闭
          </button>
        </div>
        <div className="badge-row drawer-badges">
          <TaskStateBadge stage={task.stage} status={task.status} />
          {task.attempts ? <Badge tone="warn" title="本任务最近的连续执行失败次数，达到 3 次阻塞；不是轮次，也不计入验收退回次数">连续失败 {task.attempts}</Badge> : null}
          {task.rejections ? <Badge tone="warn" title="轮次与验收退回次数是同一个计量：第 N 轮表示已退回 N-1 次；执行尝试上限与升级判断都读这个值">第 {task.rejections + 1} 轮 · 已退回 {task.rejections} 次</Badge> : null}
          {!resultFirst && failureKind ? (
            <Badge tone="danger">失败分类 · {failureTitle}</Badge>
          ) : null}
          {!resultFirst && task.milestone ? (
            <Badge tone="warn">里程碑 · 需人工验收</Badge>
          ) : null}
          {!resultFirst && layout.gateCarriesError ? (
            <Badge tone="danger">等待人工验收</Badge>
          ) : null}
        </div>
        {/* 五个视图：每个选项卡是一页内容，不再把全部区块排成一条长页。 */}
        <div
          className="drawer-tabs"
          role="tablist"
          aria-label="任务视图"
          onKeyDown={handleTabsKeyDown}
        >
          {DRAWER_TAB_ORDER.map((tab) => {
            const selected = tab === activeTab;
            return (
              <button
                key={tab}
                type="button"
                role="tab"
                id={drawerTabId(tab)}
                aria-selected={selected}
                aria-controls={drawerPanelId(tab)}
                tabIndex={selected ? 0 : -1}
                className={`drawer-tab${selected ? " active" : ""}`}
                onClick={() => setActiveTab(tab)}
              >
                {DRAWER_TAB_LABELS[tab]}
                {tab === "jobs" && jobs.length ? (
                  <span className="drawer-tab-count">{jobs.length}</span>
                ) : null}
              </button>
            );
          })}
        </div>
        <div className="drawer-body">
          {DRAWER_TAB_ORDER.map((tab) => (
            <div
              className="drawer-panel"
              key={tab}
              role="tabpanel"
              id={drawerPanelId(tab)}
              aria-labelledby={drawerTabId(tab)}
              hidden={tab !== activeTab}
            >
              {tab === "status" ? (
                <div className="drawer-lead" data-lead={layout.lead}>
                  {layout.lead === "gate" ? gateSection : null}
                  {layout.lead === "result" ? resultSection : null}
                  {layout.lead === "control" ? controlBlock : null}
                </div>
              ) : null}
              {tabSections[tab].map((key) => (
                <div className="drawer-section-anchor" id={`task-section-${key}`} key={key}>
                  {tailBlock(key)}
                </div>
              ))}
            </div>
          ))}
        </div>
      </aside>
    </div>
  );
}

/// 选项卡与面板的 id 成对出现：ARIA 的 tab/tabpanel 关联依赖它们。
export function drawerTabId(tab: DrawerTabKey): string {
  return `task-drawer-tab-${tab}`;
}

export function drawerPanelId(tab: DrawerTabKey): string {
  return `task-drawer-panel-${tab}`;
}
