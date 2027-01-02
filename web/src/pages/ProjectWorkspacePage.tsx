import { useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import type { ProjectCard, WorkspaceTab } from '../types';
import { api, errorMessage } from '../api';
import { useToast } from '../components/Toast';
import { Modal } from '../components/Modal';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { Icon } from '../components/Icon';
import {
  BudgetBar,
  ErrorBanner,
  LoadingBlock,
  Spinner,
  StatusChip,
  numOrZero,
} from '../components/ui';
import { AssistantChat } from '../components/AssistantChat';
import { TeamTab } from '../components/TeamTab';
import { PlanTab } from '../components/PlanTab';
import { SchedulesTab } from '../components/SchedulesTab';
import { ArtifactsTab } from '../components/ArtifactsTab';
import { DiscussionsTab } from '../components/DiscussionsTab';
import { DecisionsTab } from '../components/DecisionsTab';
import { MemoriesTab } from '../components/MemoriesTab';
import { ActivityTab } from '../components/ActivityTab';
import { ArtifactPreviewModal } from '../components/ArtifactPreviewModal';
import { AcceptanceTab } from '../components/AcceptanceTab';
import { SplitHandle } from '../components/SplitHandle';
import { useWorkspaceLayout } from '../hooks/useWorkspaceLayout';
import { useProjectWorkspace } from '../hooks/useProjectWorkspace';
import { cx, displayStatusOf, formatDateTime, navigate, relativeTime } from '../util';

const TABS: Array<{ key: WorkspaceTab['key']; label: string; icon: string }> = [
  { key: 'acceptance', label: '验收', icon: 'check-circle' },
  { key: 'team', label: '团队', icon: 'users' },
  { key: 'plan', label: '计划', icon: 'list' },
  { key: 'schedules', label: '定时', icon: 'clock' },
  { key: 'artifacts', label: '产物', icon: 'file' },
  { key: 'discussions', label: '讨论', icon: 'message' },
  { key: 'decisions', label: '决策', icon: 'zap' },
  { key: 'memories', label: '记忆', icon: 'book' },
  { key: 'activity', label: '活动', icon: 'activity' },
];

export function ProjectWorkspacePage({ projectId }: { projectId: string }) {
  const toast = useToast();
  const { gridRef, setGridRef, layout, hasCustomRatio, commitRightPx, nudgeRight, resetLayout } =
    useWorkspaceLayout();
  const {
    skeleton,
    loading,
    loadError,
    sseOnline,
    liveActive,
    chatMessages,
    queuedChatMessages,
    chatHasMore,
    loadOlderChat,
    workItems,
    memories,
    schedules,
    events,
    eventsHasMore,
    messagesRevision,
    ensureWorkItems,
    ensureMemories,
    ensureSchedules,
    ensureEvents,
    loadMoreEvents,
    refetch,
    subscribeTrace,
  } = useProjectWorkspace(projectId);

  const handleResetLayout = () => {
    resetLayout();
    toast('已恢复默认布局');
  };

  const [tab, setTab] = useState<WorkspaceTab['key']>('team');
  const [actionPending, setActionPending] = useState<string | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [previewId, setPreviewId] = useState<string | null>(null);
  const [confirmArchive, setConfirmArchive] = useState(false);
  const [loadingMoreEvents, setLoadingMoreEvents] = useState(false);
  const autoOpenedAcceptanceRef = useRef(false);

  useEffect(() => {
    if (!skeleton) return;
    const status = displayStatusOf(skeleton.project);
    if (status === 'delivered' && !autoOpenedAcceptanceRef.current) {
      autoOpenedAcceptanceRef.current = true;
      setTab('acceptance');
    } else if (tab === 'acceptance' && status !== 'delivered' && status !== 'accepted') {
      setTab('team');
    }
  }, [skeleton, tab]);

  useEffect(() => {
    if (tab === 'plan') void ensureWorkItems().catch(() => undefined);
    else if (tab === 'schedules') void ensureSchedules().catch(() => undefined);
    else if (tab === 'memories') void ensureMemories().catch(() => undefined);
    else if (tab === 'activity') void ensureEvents().catch(() => undefined);
  }, [tab, ensureWorkItems, ensureSchedules, ensureMemories, ensureEvents]);

  const runProjectAction = async (action: 'pause' | 'resume' | 'update-team') => {
    if (actionPending) return;
    setActionPending(action);
    try {
      await api.post(`/projects/${encodeURIComponent(projectId)}/${action}`);
      const labels: Record<string, string> = {
        pause: '项目已暂停',
        resume: '项目已恢复运行',
        'update-team': '已更新到最新团队版本，成员配置已同步',
      };
      toast(labels[action]);
      await refetch();
    } catch (e) {
      toast(errorMessage(e), 'error');
    } finally {
      setActionPending(null);
    }
  };

  const loadMoreActivity = async () => {
    if (loadingMoreEvents) return;
    setLoadingMoreEvents(true);
    try {
      await loadMoreEvents();
    } catch (e) {
      toast(errorMessage(e), 'error');
    } finally {
      setLoadingMoreEvents(false);
    }
  };

  if (loading && !skeleton) {
    return (
      <div className="page">
        <LoadingBlock label="正在加载项目空间…" />
      </div>
    );
  }

  if (loadError || !skeleton) {
    return (
      <div className="page">
        <div className="error-page card">
          <div className="error-page-icon">
            <Icon name="alert" size={26} />
          </div>
          <h2>无法打开项目</h2>
          <ErrorBanner message={loadError || '项目数据为空'} onRetry={() => void refetch()} />
          <button type="button" className="btn btn-secondary" onClick={() => navigate('/projects')}>
            <Icon name="arrow-left" size={15} /> 返回项目列表
          </button>
        </div>
      </div>
    );
  }

  const project = skeleton.project;
  const displayStatus = displayStatusOf(project);
  const archived = displayStatus === 'archived' || project.status === 'archived';
  const paused = displayStatus === 'paused' || project.status === 'paused';
  const showAcceptance = displayStatus === 'delivered' || displayStatus === 'accepted';
  const visibleTabs = TABS.filter((t) => t.key !== 'acceptance' || showAcceptance);
  const hasUpdate = skeleton.latest_team_revision > (project.team_revision ?? 0);
  const openDecisions = skeleton.decisions.filter((d) => d.status !== 'resolved').length;
  const openDecisionCount = openDecisions || numOrZero(project.open_decisions);
  const memberCount = skeleton.members.length || numOrZero(project.member_count);
  const previewArtifact = previewId
    ? skeleton.artifacts.find((a) => String(a.id) === String(previewId))
    : undefined;

  return (
    <div className={cx('page workspace-page', layout.stacked && 'is-stacked')}>
      <header className="workspace-head">
        <div className="workspace-head-top">
          <a className="back-link" href="#/projects">
            <Icon name="arrow-left" size={15} /> 全部项目
          </a>
          <span
            className={cx('sse-indicator', sseOnline ? 'is-online' : 'is-offline')}
            title={sseOnline ? '实时事件流已连接' : '实时事件流重连中，已启用轮询兜底'}
          >
            <span className="sse-dot" />
            {sseOnline ? '实时连接' : '重连中 · 自动刷新'}
          </span>
        </div>

        <div className="workspace-head-main">
          <div className="workspace-title-wrap">
            <div className="workspace-title-row">
              <h1 className="workspace-title">{project.name}</h1>
              <StatusChip status={displayStatus} />
            </div>
            <div className="workspace-meta">
              <span className="meta-item" title={`绑定团队：${project.team_name || '未知'}`}>
                <Icon name="users" size={13} />
                {project.team_name || '未知团队'}
                <span className="meta-sep">·</span>
                团队 v{project.team_revision}
              </span>
              <span className="meta-item">
                <Icon name="user" size={13} />
                {memberCount} 位成员
              </span>
              <span
                className="meta-item"
                title={formatDateTime(project.last_activity_at || project.updated_at)}
              >
                <Icon name="clock" size={13} />
                最近活动 {relativeTime(project.last_activity_at || project.updated_at)}
              </span>
              <span className="meta-item workspace-budget">
                <Icon name="dollar" size={13} />
                <BudgetBar
                  used={project.budget_used_usd}
                  limit={project.budget_limit_usd}
                  className="budget-inline"
                />
              </span>
              {hasUpdate ? (
                <button
                  type="button"
                  className="btn btn-sm update-team-btn"
                  onClick={() => void runProjectAction('update-team')}
                  disabled={actionPending !== null}
                  title={`当前使用团队 v${project.team_revision}，最新为 v${skeleton.latest_team_revision}`}
                >
                  {actionPending === 'update-team' ? (
                    <Spinner size={13} />
                  ) : (
                    <Icon name="refresh" size={13} />
                  )}
                  更新团队到 v{skeleton.latest_team_revision}
                </button>
              ) : null}
            </div>
          </div>

          <div className="workspace-actions">
            {!paused && !archived ? (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void runProjectAction('pause')}
                disabled={actionPending !== null}
              >
                {actionPending === 'pause' ? (
                  <Spinner size={14} />
                ) : (
                  <Icon name="pause" size={14} />
                )}
                暂停
              </button>
            ) : null}
            {paused || archived ? (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void runProjectAction('resume')}
                disabled={actionPending !== null}
              >
                {actionPending === 'resume' ? (
                  <Spinner size={14} />
                ) : (
                  <Icon name="play" size={14} />
                )}
                {archived ? '恢复项目' : '继续'}
              </button>
            ) : null}
            {!archived ? (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => setConfirmArchive(true)}
                disabled={actionPending !== null}
              >
                <Icon name="archive" size={14} />
                归档
              </button>
            ) : null}
            {layout.canDrag && hasCustomRatio ? (
              <button
                type="button"
                className="btn btn-ghost btn-sm ws-reset-layout-btn"
                onClick={handleResetLayout}
                title="恢复默认布局（左 58% / 右 42%）"
              >
                <Icon name="refresh" size={14} />
                恢复默认布局
              </button>
            ) : null}
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={() => setSettingsOpen(true)}
            >
              <Icon name="settings" size={14} />
              设置
            </button>
          </div>
        </div>
      </header>

      <div
        ref={setGridRef}
        className={cx('workspace-grid', layout.stacked && 'is-stacked', layout.canDrag && 'is-resizable')}
        style={layout.gridStyle}
      >
        <AssistantChat
          project={project}
          conversations={skeleton.conversations}
          members={skeleton.members}
          decisions={skeleton.decisions}
          artifacts={skeleton.artifacts}
          messages={chatMessages}
          queuedMessages={queuedChatMessages}
          messagesHasMore={chatHasMore}
          onLoadOlderMessages={loadOlderChat}
          chainNotice={skeleton.chain_notice ?? null}
          onRefetch={refetch}
          onOpenArtifact={setPreviewId}
          liveActive={liveActive}
          onOpenDecisions={() => setTab('decisions')}
          latestDelivery={skeleton.latest_delivery ?? null}
          onOpenAcceptance={() => setTab('acceptance')}
        />

        {layout.canDrag ? (
          <SplitHandle
            gridRef={gridRef}
            width={layout.width}
            rightPx={layout.rightPx}
            onCommitRight={commitRightPx}
            onNudge={nudgeRight}
            onReset={handleResetLayout}
          />
        ) : null}

        <aside className="side-panel card" aria-label="项目空间侧边面板">
          <div className="side-tabs" role="tablist" aria-label="项目空间视图">
            {visibleTabs.map((t) => (
              <button
                key={t.key}
                type="button"
                role="tab"
                aria-selected={tab === t.key}
                className={cx('side-tab', tab === t.key && 'is-active')}
                onClick={() => setTab(t.key)}
              >
                <Icon name={t.icon} size={14} />
                <span>{t.label}</span>
                {t.key === 'decisions' && openDecisionCount > 0 ? (
                  <span className="tab-badge">{openDecisionCount}</span>
                ) : null}
                {t.key === 'acceptance' && displayStatus === 'delivered' ? (
                  <span className="tab-badge">1</span>
                ) : null}
              </button>
            ))}
          </div>
          <div className={cx('side-panel-body', tab === 'discussions' && 'no-scroll')}>
            {tab === 'acceptance' ? (
              <AcceptanceTab
                projectId={projectId}
                project={project}
                latestDelivery={skeleton.latest_delivery ?? null}
                artifacts={skeleton.artifacts}
                onOpenArtifact={setPreviewId}
                onOpenArtifacts={() => setTab('artifacts')}
                onRefetch={refetch}
              />
            ) : null}
            {tab === 'team' ? (
              <TeamTab
                projectId={projectId}
                members={skeleton.members}
                subscribeTrace={subscribeTrace}
                onRefetch={refetch}
              />
            ) : null}
            {tab === 'plan' ? (
              <PlanTab
                projectId={projectId}
                workItems={workItems ?? []}
                members={skeleton.members}
                onRefetch={refetch}
              />
            ) : null}
            {tab === 'schedules' ? (
              <SchedulesTab
                projectId={projectId}
                schedules={schedules ?? []}
                members={skeleton.members}
                archived={archived}
                onRefetch={refetch}
              />
            ) : null}
            {tab === 'artifacts' ? (
              <ArtifactsTab
                projectId={projectId}
                artifacts={skeleton.artifacts}
                members={skeleton.members}
                latestDelivery={skeleton.latest_delivery ?? null}
                deliverySubmitted={Boolean(project.delivery_submitted)}
                accepted={Boolean(project.accepted_at)}
                onOpenAcceptance={() => setTab('acceptance')}
                onOpenArtifact={setPreviewId}
                onRefetch={refetch}
              />
            ) : null}
            {tab === 'discussions' ? (
              <DiscussionsTab
                projectId={projectId}
                conversations={skeleton.conversations}
                members={skeleton.members}
                artifacts={skeleton.artifacts}
                decisions={skeleton.decisions}
                archived={archived}
                messageRevision={messagesRevision}
                onRefetch={refetch}
                onOpenArtifact={setPreviewId}
              />
            ) : null}
            {tab === 'decisions' ? (
              <DecisionsTab
                projectId={projectId}
                decisions={skeleton.decisions}
                onRefetch={refetch}
              />
            ) : null}
            {tab === 'memories' ? (
              <MemoriesTab
                projectId={projectId}
                memories={memories ?? []}
                onRefetch={refetch}
              />
            ) : null}
            {tab === 'activity' ? (
              <ActivityTab
                project={project}
                usage={skeleton.usage}
                events={events ?? []}
                hasMore={eventsHasMore}
                loadingMore={loadingMoreEvents}
                onLoadMore={loadMoreActivity}
              />
            ) : null}
          </div>
        </aside>
      </div>

      {previewId ? (
        <ArtifactPreviewModal
          projectId={projectId}
          artifactId={previewId}
          fallback={previewArtifact}
          onClose={() => setPreviewId(null)}
        />
      ) : null}

      {settingsOpen ? (
        <ProjectSettingsModal
          project={project}
          onClose={() => setSettingsOpen(false)}
          onSaved={async () => {
            setSettingsOpen(false);
            await refetch();
          }}
        />
      ) : null}

      {confirmArchive ? (
        <ConfirmDialog
          title="归档这个项目？"
          confirmLabel="确认归档"
          danger
          onClose={() => setConfirmArchive(false)}
          onConfirm={async () => {
            await api.post(`/projects/${encodeURIComponent(projectId)}/archive`);
            toast('项目已归档');
            setConfirmArchive(false);
            await refetch();
          }}
        >
          <p>
            归档后项目将停止运行，成员不再处理新任务，项目空间变为只读（仍可查看全部对话、产物与记录）。
          </p>
          <p className="muted">归档后可以随时通过顶部的「恢复项目」重新激活。</p>
        </ConfirmDialog>
      ) : null}
    </div>
  );
}

/* ------------------------------- 项目设置弹窗 ------------------------------- */

function ProjectSettingsModal({
  project,
  onClose,
  onSaved,
}: {
  project: ProjectCard;
  onClose: () => void;
  onSaved: () => void | Promise<void>;
}) {
  const toast = useToast();
  const [name, setName] = useState(project.name || '');
  const [goal, setGoal] = useState(project.goal || '');
  const [background, setBackground] = useState(project.background || '');
  const [expectedOutcome, setExpectedOutcome] = useState(project.expected_outcome || '');
  const [constraints, setConstraints] = useState(project.constraints || '');
  const [guardrails, setGuardrails] = useState(project.guardrails || '');
  const [budget, setBudget] = useState(
    project.budget_limit_usd != null && Number(project.budget_limit_usd) > 0 ? String(project.budget_limit_usd) : '',
  );
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (pending) return;
    if (!name.trim()) {
      setError('请填写项目名称');
      return;
    }
    if (!goal.trim()) {
      setError('请填写项目目标');
      return;
    }
    let budgetValue: number | null = null;
    if (budget.trim()) {
      const n = Number(budget);
      if (!Number.isFinite(n) || n < 0) {
        setError('预算上限需要是大于等于 0 的数字');
        return;
      }
      budgetValue = n > 0 ? n : null;
    }
    setPending(true);
    setError(null);
    try {
      await api.patch(`/projects/${encodeURIComponent(project.id)}`, {
        name: name.trim(),
        goal: goal.trim(),
        background: background.trim(),
        expected_outcome: expectedOutcome.trim(),
        constraints: constraints.trim(),
        guardrails: guardrails.trim(),
        budget_limit_usd: budgetValue,
      });
      toast('项目设置已保存');
      await onSaved();
    } catch (err) {
      setError(errorMessage(err));
      setPending(false);
    }
  };

  return (
    <Modal
      title="项目设置"
      subtitle="调整项目目标、边界与预算。团队会在后续协作中遵循新的设定。"
      size="lg"
      onClose={() => {
        if (!pending) onClose();
      }}
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={onClose} disabled={pending}>
            取消
          </button>
          <button type="submit" form="project-settings-form" className="btn btn-primary" disabled={pending}>
            {pending ? <Spinner size={14} /> : <Icon name="check" size={15} />}
            保存设置
          </button>
        </>
      }
    >
      <form id="project-settings-form" className="form-grid" onSubmit={submit}>
        <div className="field field-full">
          <label htmlFor="ps-name">项目名称 *</label>
          <input id="ps-name" className="input" value={name} onChange={(e) => setName(e.target.value)} data-autofocus maxLength={120} />
        </div>
        <div className="field field-full">
          <label htmlFor="ps-goal">项目目标 *</label>
          <textarea id="ps-goal" className="textarea" rows={2} value={goal} onChange={(e) => setGoal(e.target.value)} />
        </div>
        <div className="field field-full">
          <label htmlFor="ps-bg">背景说明</label>
          <textarea id="ps-bg" className="textarea" rows={3} value={background} onChange={(e) => setBackground(e.target.value)} />
        </div>
        <div className="field field-full">
          <label htmlFor="ps-outcome">期望成果</label>
          <textarea
            id="ps-outcome"
            className="textarea"
            rows={2}
            value={expectedOutcome}
            onChange={(e) => setExpectedOutcome(e.target.value)}
          />
        </div>
        <div className="field field-full">
          <label htmlFor="ps-constraints">约束条件</label>
          <textarea
            id="ps-constraints"
            className="textarea"
            rows={2}
            value={constraints}
            onChange={(e) => setConstraints(e.target.value)}
          />
        </div>
        <div className="field field-full">
          <label htmlFor="ps-guardrails">把关规则</label>
          <textarea
            id="ps-guardrails"
            className="textarea"
            rows={4}
            value={guardrails}
            onChange={(e) => setGuardrails(e.target.value)}
            placeholder="描述哪些事项必须先征得你的同意，例如：方案定稿前先给我确认；涉及数据库变更、对外发布或删除数据必须经过我同意。"
          />
        </div>
        <div className="field">
          <label htmlFor="ps-budget">预算上限（USD）</label>
          <input
            id="ps-budget"
            className="input"
            type="number"
            min="0"
            step="0.01"
            inputMode="decimal"
            value={budget}
            onChange={(e) => setBudget(e.target.value)}
            placeholder="留空表示不设上限"
          />
          <div className="hint">当前已用 ${Number(project.budget_used_usd || 0).toFixed(2)}。超预算时团队会先向你请示。</div>
        </div>
      </form>
      {error ? <ErrorBanner message={error} /> : null}
    </Modal>
  );
}
