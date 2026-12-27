import { useCallback, useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import type { ProjectBundle, ProjectCard, SseEvent, UsageSummary, WorkspaceTab } from '../types';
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
import { SplitHandle } from '../components/SplitHandle';
import { useWorkspaceLayout } from '../hooks/useWorkspaceLayout';
import { cx, displayStatusOf, formatDateTime, navigate, relativeTime } from '../util';

const TABS: Array<{ key: WorkspaceTab['key']; label: string; icon: string }> = [
  { key: 'team', label: '团队', icon: 'users' },
  { key: 'plan', label: '计划', icon: 'list' },
  { key: 'schedules', label: '定时', icon: 'clock' },
  { key: 'artifacts', label: '产物', icon: 'file' },
  { key: 'discussions', label: '讨论', icon: 'message' },
  { key: 'decisions', label: '决策', icon: 'zap' },
  { key: 'memories', label: '记忆', icon: 'book' },
  { key: 'activity', label: '活动', icon: 'activity' },
];

function normalizeBundle(raw: Partial<ProjectBundle> | null | undefined): ProjectBundle {
  const p = (raw?.project || {}) as Partial<ProjectCard>;
  const usageRaw = (raw?.usage || {}) as Partial<UsageSummary>;
  return {
    project: {
      ...(p as ProjectCard),
      id: p.id || '',
      name: p.name || '未命名项目',
      goal: p.goal || '',
      background: p.background || '',
      expected_outcome: p.expected_outcome || '',
      constraints: p.constraints || '',
      workspace_path: p.workspace_path || '',
      status: p.status || 'active',
      team_id: p.team_id || '',
      team_name: p.team_name || '',
      team_revision: Number(p.team_revision ?? 0),
      guardrails: p.guardrails || '',
      budget_limit_usd: p.budget_limit_usd == null ? null : Number(p.budget_limit_usd),
      budget_used_usd: Number(p.budget_used_usd ?? 0),
      created_at: p.created_at || '',
      updated_at: p.updated_at || '',
      last_activity_at: p.last_activity_at || p.updated_at || '',
    },
    latest_team_revision: Number(raw?.latest_team_revision ?? 0),
    members: Array.isArray(raw?.members) ? raw.members : [],
    conversations: Array.isArray(raw?.conversations) ? raw.conversations : [],
    messages: Array.isArray(raw?.messages) ? raw.messages : [],
    work_items: Array.isArray(raw?.work_items) ? raw.work_items : [],
    artifacts: Array.isArray(raw?.artifacts) ? raw.artifacts : [],
    decisions: Array.isArray(raw?.decisions) ? raw.decisions : [],
    memories: Array.isArray(raw?.memories) ? raw.memories : [],
    events: Array.isArray(raw?.events) ? raw.events : [],
    schedules: Array.isArray(raw?.schedules) ? raw.schedules : [],
    usage: {
      total_cost_usd: Number(usageRaw.total_cost_usd ?? 0),
      total_input_tokens: Number(usageRaw.total_input_tokens ?? 0),
      total_output_tokens: Number(usageRaw.total_output_tokens ?? 0),
      by_member: Array.isArray(usageRaw.by_member) ? usageRaw.by_member : [],
    },
  };
}

export function ProjectWorkspacePage({ projectId }: { projectId: string }) {
  const toast = useToast();
  const { gridRef, setGridRef, layout, hasCustomRatio, commitRightPx, nudgeRight, resetLayout } = useWorkspaceLayout();
  const handleResetLayout = () => {
    resetLayout();
    toast('已恢复默认布局');
  };
  const [bundle, setBundle] = useState<ProjectBundle | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [tab, setTab] = useState<WorkspaceTab['key']>('team');
  const [actionPending, setActionPending] = useState<string | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [previewId, setPreviewId] = useState<string | null>(null);
  const [confirmArchive, setConfirmArchive] = useState(false);
  const [sseOnline, setSseOnline] = useState(false);
  const [liveActive, setLiveActive] = useState(false);

  const seqRef = useRef(0);

  const fetchBundle = useCallback(
    async (silent: boolean) => {
      const seq = ++seqRef.current;
      try {
        const raw = await api.get<Partial<ProjectBundle>>(`/projects/${encodeURIComponent(projectId)}/bundle`);
        if (seq !== seqRef.current) return;
        setBundle(normalizeBundle(raw));
        setLoadError(null);
      } catch (e) {
        if (seq !== seqRef.current) return;
        if (!silent) setLoadError(errorMessage(e));
      } finally {
        if (!silent) setLoading(false);
      }
    },
    [projectId],
  );

  const refetch = useCallback(async () => {
    await fetchBundle(true);
  }, [fetchBundle]);

  // 初始加载 + 定期兜底刷新
  useEffect(() => {
    setLoading(true);
    setBundle(null);
    setLoadError(null);
    setTab('team');
    setLiveActive(false);
    void fetchBundle(false);
    const interval = window.setInterval(() => {
      if (document.visibilityState === 'visible') void fetchBundle(true);
    }, 20000);
    return () => window.clearInterval(interval);
  }, [projectId, fetchBundle]);

  // SSE：当前项目的非 live 事件防抖 250ms 刷新；live 事件用于「成员处理中」脉冲并节流刷新
  useEffect(() => {
    let debounceTimer: number | null = null;
    let liveTimer: number | null = null;
    let liveActiveTimer: number | null = null;
    let lastLiveRefetch = 0;
    let disposed = false;

    const schedule = (delay: number) => {
      if (debounceTimer) window.clearTimeout(debounceTimer);
      debounceTimer = window.setTimeout(() => {
        debounceTimer = null;
        if (!disposed) void fetchBundle(true);
      }, delay);
    };

    let es: EventSource | null = null;
    try {
      es = new EventSource('/api/events');
    } catch {
      setSseOnline(false);
    }
    if (!es) return;

    es.onopen = () => {
      if (disposed) return;
      setSseOnline(true);
      // 重连后补偿可能错过的事件
      schedule(350);
    };
    es.onerror = () => {
      if (!disposed) setSseOnline(false);
    };
    es.onmessage = (ev) => {
      if (disposed) return;
      let payload: SseEvent;
      try {
        payload = JSON.parse(ev.data) as SseEvent;
      } catch {
        return;
      }
      if (!payload || payload.project_id == null) return;
      if (String(payload.project_id) !== String(projectId)) return;

      if (payload.kind === 'live') {
        setLiveActive(true);
        if (liveActiveTimer) window.clearTimeout(liveActiveTimer);
        liveActiveTimer = window.setTimeout(() => {
          if (!disposed) setLiveActive(false);
        }, 12000);
        const now = Date.now();
        if (now - lastLiveRefetch > 1500) {
          lastLiveRefetch = now;
          if (liveTimer) window.clearTimeout(liveTimer);
          liveTimer = window.setTimeout(() => {
            liveTimer = null;
            if (!disposed) void fetchBundle(true);
          }, 700);
        }
        return;
      }
      schedule(250);
    };

    return () => {
      disposed = true;
      es?.close();
      if (debounceTimer) window.clearTimeout(debounceTimer);
      if (liveTimer) window.clearTimeout(liveTimer);
      if (liveActiveTimer) window.clearTimeout(liveActiveTimer);
    };
  }, [projectId, fetchBundle]);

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

  if (loading) {
    return (
      <div className="page">
        <LoadingBlock label="正在加载项目空间…" />
      </div>
    );
  }

  if (loadError || !bundle) {
    return (
      <div className="page">
        <div className="error-page card">
          <div className="error-page-icon">
            <Icon name="alert" size={26} />
          </div>
          <h2>无法打开项目</h2>
          <ErrorBanner message={loadError || '项目数据为空'} onRetry={() => void fetchBundle(false)} />
          <button type="button" className="btn btn-secondary" onClick={() => navigate('/projects')}>
            <Icon name="arrow-left" size={15} /> 返回项目列表
          </button>
        </div>
      </div>
    );
  }

  const project = bundle.project;
  const displayStatus = displayStatusOf(project);
  const archived = displayStatus === 'archived' || project.status === 'archived';
  const paused = displayStatus === 'paused' || project.status === 'paused';
  const hasUpdate = bundle.latest_team_revision > (project.team_revision ?? 0);
  const openDecisions = bundle.decisions.filter((d) => d.status !== 'resolved').length;
  const memberCount = bundle.members.length || numOrZero(project.member_count);
  const previewArtifact = previewId ? bundle.artifacts.find((a) => String(a.id) === String(previewId)) : undefined;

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
              <span className="meta-item" title={formatDateTime(project.last_activity_at || project.updated_at)}>
                <Icon name="clock" size={13} />
                最近活动 {relativeTime(project.last_activity_at || project.updated_at)}
              </span>
              <span className="meta-item workspace-budget">
                <Icon name="dollar" size={13} />
                <BudgetBar used={project.budget_used_usd} limit={project.budget_limit_usd} className="budget-inline" />
              </span>
              {hasUpdate ? (
                <button
                  type="button"
                  className="btn btn-sm update-team-btn"
                  onClick={() => void runProjectAction('update-team')}
                  disabled={actionPending !== null}
                  title={`当前使用团队 v${project.team_revision}，最新为 v${bundle.latest_team_revision}`}
                >
                  {actionPending === 'update-team' ? <Spinner size={13} /> : <Icon name="refresh" size={13} />}
                  更新团队到 v{bundle.latest_team_revision}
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
                {actionPending === 'pause' ? <Spinner size={14} /> : <Icon name="pause" size={14} />}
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
                {actionPending === 'resume' ? <Spinner size={14} /> : <Icon name="play" size={14} />}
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
            <button type="button" className="btn btn-secondary btn-sm" onClick={() => setSettingsOpen(true)}>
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
          bundle={bundle}
          onRefetch={refetch}
          onOpenArtifact={setPreviewId}
          liveActive={liveActive}
          onOpenDecisions={() => setTab('decisions')}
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
            {TABS.map((t) => (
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
                {t.key === 'decisions' && openDecisions > 0 ? <span className="tab-badge">{openDecisions}</span> : null}
              </button>
            ))}
          </div>
          <div className={cx('side-panel-body', tab === 'discussions' && 'no-scroll')}>
            {tab === 'team' ? <TeamTab projectId={projectId} members={bundle.members} onRefetch={refetch} /> : null}
            {tab === 'plan' ? (
              <PlanTab projectId={projectId} workItems={bundle.work_items} members={bundle.members} onRefetch={refetch} />
            ) : null}
            {tab === 'schedules' ? (
              <SchedulesTab
                projectId={projectId}
                schedules={bundle.schedules}
                members={bundle.members}
                archived={archived}
                onRefetch={refetch}
              />
            ) : null}
            {tab === 'artifacts' ? (
              <ArtifactsTab
                projectId={projectId}
                artifacts={bundle.artifacts}
                members={bundle.members}
                onOpenArtifact={setPreviewId}
                onRefetch={refetch}
              />
            ) : null}
            {tab === 'discussions' ? (
              <DiscussionsTab
                projectId={projectId}
                conversations={bundle.conversations}
                messages={bundle.messages}
                members={bundle.members}
                artifacts={bundle.artifacts}
                decisions={bundle.decisions}
                archived={archived}
                onRefetch={refetch}
                onOpenArtifact={setPreviewId}
              />
            ) : null}
            {tab === 'decisions' ? (
              <DecisionsTab projectId={projectId} decisions={bundle.decisions} onRefetch={refetch} />
            ) : null}
            {tab === 'memories' ? (
              <MemoriesTab projectId={projectId} memories={bundle.memories} onRefetch={refetch} />
            ) : null}
            {tab === 'activity' ? (
              <ActivityTab project={project} usage={bundle.usage} events={bundle.events} />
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
