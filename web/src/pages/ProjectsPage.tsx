import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { FormEvent, KeyboardEvent } from 'react';
import type { DomoChatResponse, ProjectCard, ProjectDraft, TeamWithRoles } from '../types';
import { api, errorMessage } from '../api';
import { useToast } from '../components/Toast';
import { Modal } from '../components/Modal';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { Icon } from '../components/Icon';
import { DirectoryPicker } from '../components/DirectoryPicker';
import { DomoAvatar } from '../components/DomoAvatar';
import { useSpeechRecognition } from '../hooks/useSpeech';
import { useAutoListenPref } from '../voicePrefs';
import { clearStoredDraft, readStoredDraft, resolveDraftTeamId } from '../domo';
import {
  Avatar,
  BudgetBar,
  Chip,
  EmptyState,
  ErrorBanner,
  LoadingBlock,
  PageHeader,
  Spinner,
  StatusChip,
  numOrZero,
} from '../components/ui';
import {
  cx,
  displayStatusOf,
  formatDateTime,
  navigate,
  parseTime,
  relativeTime,
} from '../util';

export function ProjectsPage() {
  const [projects, setProjects] = useState<ProjectCard[]>([]);
  const [teams, setTeams] = useState<TeamWithRoles[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [showArchived, setShowArchived] = useState(false);
  const [createOpen, setCreateOpen] = useState(false);
  const [draft, setDraft] = useState<ProjectDraft | null>(null);

  const loadProjects = useCallback(async (silent: boolean) => {
    try {
      const res = await api.get<{ projects?: ProjectCard[] }>('/api/projects');
      setProjects(Array.isArray(res?.projects) ? res.projects : []);
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      if (!silent) setLoading(false);
    }
  }, []);

  const loadTeams = useCallback(async () => {
    try {
      const res = await api.get<{ teams?: TeamWithRoles[] }>('/api/teams');
      setTeams(Array.isArray(res?.teams) ? res.teams : []);
    } catch {
      // 团队列表加载失败不阻塞项目列表；新建弹窗内会再次提示
    }
  }, []);

  useEffect(() => {
    void loadProjects(false);
    void loadTeams();
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'visible' && !createOpen) void loadProjects(true);
    }, 5000);
    const onFocus = () => {
      if (!createOpen) void loadProjects(true);
    };
    window.addEventListener('focus', onFocus);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener('focus', onFocus);
    };
  }, [loadProjects, loadTeams, createOpen]);

  const { active, archived, stats } = useMemo(() => {
    const byActivity = (a: ProjectCard, b: ProjectCard) => {
      const ta = parseTime(a.last_activity_at || a.updated_at);
      const tb = parseTime(b.last_activity_at || b.updated_at);
      return (Number.isNaN(tb) ? 0 : tb) - (Number.isNaN(ta) ? 0 : ta);
    };
    const act: ProjectCard[] = [];
    const arc: ProjectCard[] = [];
    for (const p of projects) {
      if (displayStatusOf(p) === 'archived') arc.push(p);
      else act.push(p);
    }
    act.sort(byActivity);
    arc.sort(byActivity);
    return {
      active: act,
      archived: arc,
      stats: {
        active: act.filter((p) => displayStatusOf(p) !== 'paused').length,
        waiting: act.reduce((sum, p) => sum + numOrZero(p.open_decisions), 0),
        delivered: act.filter((p) => displayStatusOf(p) === 'delivered').length,
        archived: arc.length,
      },
    };
  }, [projects]);

  // 从 Domo 页面点击「去创建项目」后，读取草稿并自动打开新建项目弹窗
  useEffect(() => {
    const stored = readStoredDraft();
    if (!stored) return;
    clearStoredDraft();
    setDraft(stored);
    void loadTeams();
    setCreateOpen(true);
  }, [loadTeams]);

  const openCreate = () => {
    setDraft(null);
    void loadTeams();
    setCreateOpen(true);
  };

  return (
    <div className="page projects-page">
      <PageHeader
        eyebrow="工作台"
        title="项目"
        subtitle="每个项目由一支 AI 团队执行。向团队助理交代目标与边界，团队会自主拆解、协作并交付成果。"
        actions={
          <>
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => {
                void loadProjects(false);
                void loadTeams();
              }}
              title="刷新项目列表"
            >
              <Icon name="refresh" size={15} />
              刷新
            </button>
            <button type="button" className="btn btn-primary" onClick={openCreate}>
              <Icon name="plus" size={16} />
              新建项目
            </button>
          </>
        }
      />

      <div className="stat-strip">
        <div className="stat-card">
          <div className="stat-icon tone-primary">
            <Icon name="folder" size={18} />
          </div>
          <div>
            <div className="stat-value">{stats.active}</div>
            <div className="stat-label">进行中的项目</div>
          </div>
        </div>
        <div className="stat-card">
          <div className={cx('stat-icon', stats.waiting > 0 ? 'tone-warn' : 'tone-neutral')}>
            <Icon name="zap" size={18} />
          </div>
          <div>
            <div className="stat-value">{stats.waiting}</div>
            <div className="stat-label">等待你拍板的事项</div>
          </div>
        </div>
        <div className="stat-card">
          <div className="stat-icon tone-violet">
            <Icon name="box" size={18} />
          </div>
          <div>
            <div className="stat-value">{stats.delivered}</div>
            <div className="stat-label">已交付待验收</div>
          </div>
        </div>
        <div className="stat-card">
          <div className="stat-icon tone-neutral">
            <Icon name="archive" size={18} />
          </div>
          <div>
            <div className="stat-value">{stats.archived}</div>
            <div className="stat-label">已归档</div>
          </div>
        </div>
      </div>

      {error ? (
        <div className="page-error">
          <ErrorBanner message={error} onRetry={() => void loadProjects(false)} />
        </div>
      ) : null}

      {loading ? (
        <LoadingBlock label="正在加载项目…" />
      ) : projects.length === 0 && !error ? (
        <div className="empty-panel card">
          <EmptyState
            icon="folder"
            title="还没有项目"
            hint="创建第一个项目，选择一支团队，向团队助理说明你的目标。团队会像真实的同事一样讨论、查证、产出并请你拍板。"
            action={
              <button type="button" className="btn btn-primary" onClick={openCreate}>
                <Icon name="plus" size={16} /> 新建项目
              </button>
            }
          />
        </div>
      ) : (
        <>
          {active.length > 0 ? (
            <div className="project-grid">
              {active.map((p) => (
                <ProjectCardView key={p.id} project={p} />
              ))}
            </div>
          ) : projects.length > 0 ? (
            <div className="empty-panel card">
              <EmptyState
                icon="folder"
                title="没有进行中的项目"
                hint="所有项目都已归档。你可以新建项目，或在下方展开已归档项目。"
                action={
                  <button type="button" className="btn btn-primary" onClick={openCreate}>
                    <Icon name="plus" size={16} /> 新建项目
                  </button>
                }
              />
            </div>
          ) : null}

          {archived.length > 0 ? (
            <div className="archived-section">
              <button
                type="button"
                className="archived-toggle"
                onClick={() => setShowArchived((v) => !v)}
                aria-expanded={showArchived}
              >
                <Icon name={showArchived ? 'chevron-down' : 'chevron-right'} size={16} />
                <span>已归档项目</span>
                <span className="archived-count">{archived.length}</span>
              </button>
              {showArchived ? (
                <div className="project-grid project-grid-archived">
                  {archived.map((p) => (
                    <ProjectCardView key={p.id} project={p} archived />
                  ))}
                </div>
              ) : null}
            </div>
          ) : null}
        </>
      )}

      {createOpen ? (
        <CreateProjectModal
          teams={teams}
          initialDraft={draft}
          onClose={() => {
            setCreateOpen(false);
            setDraft(null);
          }}
          onCreated={(id) => {
            setCreateOpen(false);
            setDraft(null);
            navigate(`/projects/${id}`);
          }}
        />
      ) : null}
    </div>
  );
}

function ProjectCardView({ project: p, archived }: { project: ProjectCard; archived?: boolean }) {
  const status = displayStatusOf(p);
  const openDecisions = numOrZero(p.open_decisions);
  const pendingInbox = numOrZero(p.pending_inbox);
  const open = () => navigate(`/projects/${p.id}`);
  const onKeyDown = (e: KeyboardEvent<HTMLElement>) => {
    if (e.target !== e.currentTarget) return;
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      open();
    }
  };
  return (
    <article
      className={cx('project-card card', archived && 'is-archived')}
      role="button"
      tabIndex={0}
      onClick={open}
      onKeyDown={onKeyDown}
      aria-label={`打开项目：${p.name}`}
    >
      <div className="project-card-top">
        <div className="project-card-title-wrap">
          <h3 className="project-card-title">{p.name || '未命名项目'}</h3>
          <StatusChip status={status} />
        </div>
        <span className="project-card-assistant" title="团队助理">
          <Avatar name={p.assistant_name} size={24} assistant />
          <span>{p.assistant_name || '团队助理'}</span>
        </span>
      </div>

      <p className="project-card-goal">{p.goal || '（未填写项目目标）'}</p>

      <div className="project-card-meta">
        <span className="meta-item">
          <Icon name="users" size={13} />
          {p.team_name || '未知团队'}
          <span className="meta-sep">·</span>v{p.team_revision}
        </span>
        <span className="meta-item">
          <Icon name="user" size={13} />
          {numOrZero(p.member_count)} 位成员
        </span>
        <span className="meta-item" title={formatDateTime(p.last_activity_at || p.updated_at)}>
          <Icon name="clock" size={13} />
          {relativeTime(p.last_activity_at || p.updated_at)}
        </span>
      </div>

      <div className="project-card-budget">
        <span className="budget-caption">预算</span>
        <BudgetBar used={p.budget_used_usd} limit={p.budget_limit_usd} />
      </div>

      <div className="project-card-foot">
        <div className="project-card-flags">
          {openDecisions > 0 ? (
            <Chip tone="warn" dot>
              等待你拍板 {openDecisions} 项
            </Chip>
          ) : null}
          {pendingInbox > 0 ? (
            <Chip tone="info" dot>
              待处理 {pendingInbox} 项
            </Chip>
          ) : null}
          {openDecisions === 0 && pendingInbox === 0 ? <Chip tone="neutral">暂无待办提醒</Chip> : null}
        </div>
        <span className="project-open-link">
          进入工作台 <Icon name="arrow-right" size={14} />
        </span>
      </div>
    </article>
  );
}

/* ------------------------------- 新建项目弹窗 ------------------------------- */

function CreateProjectModal({
  teams,
  initialDraft,
  onClose,
  onCreated,
}: {
  teams: TeamWithRoles[];
  initialDraft?: ProjectDraft | null;
  onClose: () => void;
  onCreated: (projectId: string) => void;
}) {
  const toast = useToast();
  const draft0 = initialDraft || {};
  const draftBudget =
    draft0.budget_limit_usd !== undefined &&
    draft0.budget_limit_usd !== null &&
    String(draft0.budget_limit_usd).trim() !== '' &&
    Number(draft0.budget_limit_usd) > 0
      ? String(draft0.budget_limit_usd)
      : '';
  const [name, setName] = useState(typeof draft0.name === 'string' ? draft0.name : '');
  const [goal, setGoal] = useState(typeof draft0.goal === 'string' ? draft0.goal : '');
  const [background, setBackground] = useState(typeof draft0.background === 'string' ? draft0.background : '');
  const [expectedOutcome, setExpectedOutcome] = useState(
    typeof draft0.expected_outcome === 'string' ? draft0.expected_outcome : '',
  );
  const [constraints, setConstraints] = useState(typeof draft0.constraints === 'string' ? draft0.constraints : '');
  const [teamId, setTeamId] = useState<string>(typeof draft0.team_id === 'string' ? draft0.team_id : '');
  const [workspacePath, setWorkspacePath] = useState(
    typeof draft0.workspace_path === 'string' ? draft0.workspace_path : '',
  );
  const [guardrails, setGuardrails] = useState(typeof draft0.guardrails === 'string' ? draft0.guardrails : '');
  const [budget, setBudget] = useState(draftBudget);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [voiceText, setVoiceText] = useState('');
  const [pendingEdited, setPendingEdited] = useState(false);
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const [aiFilling, setAiFilling] = useState(false);
  const [aiReply, setAiReply] = useState<string | null>(null);
  const [aiError, setAiError] = useState<string | null>(null);
  const [aiFilled, setAiFilled] = useState<string[]>([]);
  const [autoListen] = useAutoListenPref();
  const aiFillingRef = useRef(false);
  const composingRef = useRef(false);
  const userTouchedRef = useRef<Set<string>>(new Set());
  const initialTeamNameRef = useRef(typeof draft0.team_name === 'string' ? draft0.team_name : '');

  const voice = useSpeechRecognition({
    lang: 'zh-CN',
    disabled: aiFilling || pending,
    onTranscript: (text) => setVoiceText(text),
  });

  const selectedTeam = teams.find((t) => t.id === teamId);

  useEffect(() => {
    if (teams.length === 0) return;
    if (teamId && teams.some((t) => t.id === teamId)) return;
    const resolved = resolveDraftTeamId(
      {
        team_id: teamId || undefined,
        team_name: initialTeamNameRef.current || undefined,
      },
      teams,
    );
    setTeamId(resolved || teams[0].id);
  }, [teams, teamId]);

  const markEdited = (key: string) => {
    userTouchedRef.current.add(key);
    setAiFilled((prev) => (prev.includes(key) ? prev.filter((k) => k !== key) : prev));
  };

  const askDomo = async (raw?: string): Promise<boolean> => {
    const text = (raw ?? voiceText).trim();
    if (!text || aiFillingRef.current) return false;
    aiFillingRef.current = true;
    setAiFilling(true);
    setAiError(null);
    setAiReply(null);
    try {
      const res = await api.post<DomoChatResponse>('/api/domo/chat', {
        message: text,
        mode: 'project_form',
        context: {
          page: 'projects/create',
          form: {
            name,
            goal,
            background,
            expected_outcome: expectedOutcome,
            constraints,
            guardrails,
            budget_limit_usd: budget,
            team_id: teamId,
            team_name: selectedTeam?.name || '',
            workspace_path: workspacePath,
          },
        },
      });
      const d = res.project_draft || {};
      const filled: string[] = [];
      const preserved: string[] = [];
      const touched = userTouchedRef.current;
      const canOverwrite = (key: string, current: string) =>
        current.trim() === '' || !touched.has(key) || aiFilled.includes(key);
      const applyText = (
        key: string,
        label: string,
        value: unknown,
        current: string,
        setter: (v: string) => void,
      ) => {
        if (typeof value === 'string' && value.trim()) {
          if (!canOverwrite(key, current)) {
            preserved.push(label);
            return;
          }
          setter(value.trim());
          filled.push(key);
        }
      };
      applyText('name', '项目名称', d.name, name, setName);
      applyText('goal', '项目目标', d.goal, goal, setGoal);
      applyText('background', '背景说明', d.background, background, setBackground);
      applyText('expected_outcome', '期望成果', d.expected_outcome, expectedOutcome, setExpectedOutcome);
      applyText('constraints', '约束条件', d.constraints, constraints, setConstraints);
      applyText('guardrails', '把关规则', d.guardrails, guardrails, setGuardrails);
      if (d.budget_limit_usd !== undefined && d.budget_limit_usd !== null && String(d.budget_limit_usd).trim() !== '') {
        const n = Number(d.budget_limit_usd);
        if (Number.isFinite(n) && n > 0) {
          if (!canOverwrite('budget_limit_usd', budget)) {
            preserved.push('预算上限');
          } else {
            setBudget(String(n));
            filled.push('budget_limit_usd');
          }
        }
      }
      const resolvedTeam = resolveDraftTeamId(d, teams);
      if (resolvedTeam) {
        if (!canOverwrite('team_id', teamId)) {
          preserved.push('执行团队');
        } else {
          setTeamId(resolvedTeam);
          filled.push('team_id');
        }
      }
      if (typeof d.workspace_path === 'string' && d.workspace_path.trim()) {
        if (!canOverwrite('workspace_path', workspacePath)) {
          preserved.push('工作区路径');
        } else {
          setWorkspacePath(d.workspace_path.trim());
          filled.push('workspace_path');
        }
      }
      setAiFilled((prev) => {
        const untouched = prev.filter((k) => !filled.includes(k) && !touched.has(k));
        return Array.from(new Set([...untouched, ...filled]));
      });
      let reply = (res.reply || '').trim() || '已经帮你整理好了。';
      if (preserved.length > 0) {
        reply += `\n已保留你手动填写的 ${preserved.length} 项内容（${preserved.join('、')}），未静默覆盖。`;
      }
      setAiReply(reply);
      if (filled.length > 0) {
        toast(`Domo 已帮你填写了 ${filled.length} 项内容`);
      } else if (preserved.length > 0) {
        toast(`已保留你手填的 ${preserved.length} 项内容`);
      }
      // 成功后清空语音区并回到空闲；失败路径由 catch 保留转写与待确认态
      setVoiceText('');
      setPendingEdited(false);
      voice.reset();
      return true;
    } catch (e) {
      setAiError(errorMessage(e));
      return false;
    } finally {
      aiFillingRef.current = false;
      setAiFilling(false);
    }
  };

  const isRecording =
    voice.phase === 'starting' || voice.phase === 'listening' || voice.phase === 'processing';
  const isPending = voice.phase === 'pending';

  useEffect(() => {
    if (voice.phase === 'pending') setPendingEdited(false);
  }, [voice.phase]);

  // Esc 取消录音；有转写时先轻确认（录音中失焦不自动中断；普通表单字段聚焦不触发自动收音）
  useEffect(() => {
    if (!isRecording) return;
    const onKeyDown = (e: globalThis.KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        if (confirmDiscard) return;
        requestCancelVoice();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [isRecording, confirmDiscard, voice]);

  // 确认框打开期间若录音自然结束进入 pending（或发生异常），自动关闭确认框
  useEffect(() => {
    if (!isRecording && confirmDiscard) setConfirmDiscard(false);
  }, [isRecording, confirmDiscard]);

  const performCancelVoice = () => {
    if (voice.phase === 'pending') {
      voice.discard();
    } else {
      voice.cancel();
    }
    setPendingEdited(false);
    setConfirmDiscard(false);
  };

  const requestCancelVoice = () => {
    if (!isRecording) return;
    if (voice.transcript.trim()) {
      setConfirmDiscard(true);
      return;
    }
    performCancelVoice();
  };

  const startManualVoice = () => {
    if (!voice.supported || aiFilling || pending) return;
    if (voice.phase === 'starting' || voice.phase === 'listening') {
      voice.finish();
      return;
    }
    if (voice.phase === 'processing' || isPending) return;
    voice.start({ baseText: voiceText });
  };

  const onVoiceFocus = () => {
    if (composingRef.current) return;
    if (!autoListen || aiFilling || pending || !voice.supported || voice.autoBlocked) return;
    if (voice.phase !== 'idle') return;
    // 仅空输入/语音区聚焦自动收音，不覆盖已输入内容
    if (voiceText.length > 0) return;
    voice.startAuto({ baseText: '' });
  };

  const cancelVoice = () => {
    if (!isRecording) return;
    requestCancelVoice();
  };

  const discardVoice = () => {
    if (!isPending) return;
    voice.discard();
    setPendingEdited(false);
  };

  const restartVoice = () => {
    if (!isPending) return;
    voice.restart();
    setPendingEdited(false);
  };

  const confirmVoice = async () => {
    if (!isPending || aiFilling || pending) return;
    const text = voiceText.trim();
    if (!text) return;
    await askDomo(text);
  };

  const onVoiceKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.nativeEvent.isComposing || composingRef.current) return;
    if (isRecording) {
      if (e.key === 'Enter') {
        e.preventDefault();
        if (voice.phase === 'starting' || voice.phase === 'listening') voice.finish();
      }
      return;
    }
    if (isPending && e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
    }
  };

  const closeModal = () => {
    if (pending || aiFilling) return;
    if (isRecording) {
      voice.cancel();
      setPendingEdited(false);
    } else if (isPending) {
      voice.discard();
      setPendingEdited(false);
    }
    onClose();
  };

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (pending) return;
    if (!name.trim()) {
      setError('请填写项目名称');
      return;
    }
    if (!goal.trim()) {
      setError('请填写项目目标：团队助理会围绕目标拆解任务与安排分工');
      return;
    }
    if (!teamId) {
      setError('请选择一支执行团队；如果还没有团队，请先到「团队与角色」创建');
      return;
    }
    if (!workspacePath.trim()) {
      setError('请选择项目工作区文件夹：点击「选择文件夹」在本机挑选一个目录');
      return;
    }
    let budgetValue: number | undefined;
    if (budget.trim()) {
      const n = Number(budget);
      if (!Number.isFinite(n) || n <= 0) {
        setError('预算上限需要是大于 0 的数字（或留空表示不设上限）');
        return;
      }
      budgetValue = n;
    }

    setPending(true);
    setError(null);
    try {
      const body: Record<string, unknown> = {
        name: name.trim(),
        goal: goal.trim(),
        background: background.trim(),
        expected_outcome: expectedOutcome.trim(),
        constraints: constraints.trim(),
        team_id: teamId,
        workspace_path: workspacePath.trim(),
        guardrails: guardrails.trim(),
      };
      if (budgetValue !== undefined) body.budget_limit_usd = budgetValue;

      const res = await api.post<{ project?: { id?: string; name?: string } }>('/api/projects', body);
      const id = res?.project?.id;
      if (!id) {
        throw new Error('服务端未返回新项目 ID');
      }
      toast(`项目「${res.project?.name || name.trim()}」已创建，团队助理开始工作`);
      onCreated(id);
    } catch (err) {
      setError(errorMessage(err));
      setPending(false);
    }
  };

  const filledTag = (key: string) =>
    aiFilled.includes(key) ? (
      <span className="ai-filled-tag">
        <Icon name="sparkles" size={11} /> Domo 已填
      </span>
    ) : null;

  return (
    <>
    <Modal
      title="新建项目"
      subtitle="说出你的想法让 Domo 帮你填，或者逐项补充：目标、约束、工作区与要服务的团队"
      size="lg"
      onClose={() => {
        if (!pickerOpen) closeModal();
      }}
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={closeModal} disabled={pending || aiFilling}>
            取消
          </button>
          <button
            type="submit"
            form="create-project-form"
            className="btn btn-primary"
            disabled={pending || teams.length === 0 || aiFilling}
          >
            {pending ? <Spinner size={14} /> : <Icon name="sparkles" size={15} />}
            {pending ? '正在创建并唤醒团队…' : '创建项目'}
          </button>
        </>
      }
    >
      {teams.length === 0 ? (
        <div className="inline-notice warn">
          <Icon name="alert" size={16} />
          <div>
            还没有可用于执行项目的团队。请先创建一支团队（至少包含团队助理），再回来新建项目。
            <div className="inline-notice-action">
              <button type="button" className="btn btn-secondary btn-sm" onClick={() => navigate('/teams/new')}>
                <Icon name="plus" size={14} /> 去创建团队
              </button>
            </div>
          </div>
        </div>
      ) : null}

      <div
        className={cx(
          'domo-fill-panel',
          isRecording && 'is-listening',
          (aiFilling || isPending) && 'is-thinking',
        )}
      >
        <div className="domo-fill-head">
          <DomoAvatar size={40} active={aiFilling || isRecording} listening={isRecording} />
          <div className="domo-fill-text">
            <div className="domo-fill-title">直接说想法，让 Domo 帮你填写</div>
            <div className="domo-fill-sub">
              例如：“做一个官网首页改版项目，目标两周内提升留资转化，用产品迭代小组，预算 5 美元，发布前必须让我确认。”
            </div>
          </div>
        </div>
        <div className="domo-fill-input-row">
          <textarea
            className="textarea domo-fill-input"
            rows={2}
            value={voiceText}
            onChange={(e) => {
              setVoiceText(e.target.value);
              if (isPending) setPendingEdited(true);
            }}
            onKeyDown={onVoiceKeyDown}
            onFocus={onVoiceFocus}
            onCompositionStart={() => {
              composingRef.current = true;
            }}
            onCompositionEnd={(e) => {
              composingRef.current = false;
              setVoiceText(e.currentTarget.value);
              if (isPending) setPendingEdited(true);
            }}
            readOnly={isRecording || aiFilling || pending}
            placeholder={
              isRecording
                ? voice.phase === 'starting'
                  ? '正在开启麦克风…'
                  : voice.phase === 'processing'
                    ? '正在整理语音…'
                    : '正在聆听…说完后点「完成收音」，确认后才会填写表单'
                : isPending
                  ? '语音转写草稿，可编辑；确认后才会交给 Domo 填写…'
                  : autoListen && voice.supported && !voice.autoBlocked
                    ? '聚焦空输入框会自动开始收音；也可直接输入想法，或点击麦克风说话'
                    : '点击麦克风说出项目想法，或在这里输入想法后点「让 Domo 填写」'
            }
          />
          <div className="domo-fill-actions">
            <button
              type="button"
              className={cx('voice-btn', isRecording && 'is-listening')}
              onClick={startManualVoice}
              disabled={aiFilling || pending || !voice.supported || isPending || voice.phase === 'processing'}
              title={
                !voice.supported
                  ? '当前浏览器不支持语音识别，可直接输入文字'
                  : isRecording
                    ? '完成收音'
                    : isPending
                      ? '请先处理暂存的语音转写'
                      : '开始语音输入'
              }
              aria-label={isRecording ? '完成收音' : '开始语音输入'}
              aria-pressed={isRecording}
            >
              <Icon name={isRecording ? 'stop' : 'mic'} size={18} />
            </button>
            {!isRecording && !isPending ? (
              <button
                type="button"
                className="btn btn-ai btn-sm"
                onClick={() => void askDomo()}
                disabled={aiFilling || pending || !voiceText.trim()}
              >
                {aiFilling ? <Spinner size={14} /> : <Icon name="sparkles" size={14} />}
                {aiFilling ? 'Domo 正在整理…' : '让 Domo 填写'}
              </button>
            ) : null}
          </div>
        </div>

        {isRecording ? (
          <div className="domo-voice-actions domo-fill-voice-actions" role="status" aria-live="polite">
            <span className="domo-voice-status">
              {voice.phase === 'starting'
                ? '正在请求麦克风权限…'
                : voice.phase === 'processing'
                  ? '正在整理语音…'
                  : `正在聆听… 说完后点「完成收音」${voice.transcript ? ` · ${voice.transcript}` : ''}`}
            </span>
            <div className="domo-voice-buttons">
              <button type="button" className="btn btn-secondary btn-sm" onClick={cancelVoice}>
                <Icon name="x" size={14} /> 取消并丢弃
              </button>
              <button
                type="button"
                className="btn btn-primary btn-sm"
                onClick={voice.finish}
                disabled={voice.phase === 'processing'}
              >
                {voice.phase === 'processing' ? <Spinner size={13} /> : <Icon name="check" size={14} />}
                完成收音
              </button>
            </div>
          </div>
        ) : null}

        {isPending ? (
          <div className="domo-voice-actions is-pending domo-fill-voice-actions" role="status" aria-live="polite">
            <span className="domo-voice-tag">
              <Icon name="mic" size={13} />
              {pendingEdited ? '已编辑 · 待确认' : '语音转写 · 待确认'}
            </span>
            <div className="domo-voice-buttons">
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={discardVoice}
                disabled={aiFilling || pending}
              >
                取消并丢弃
              </button>
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={restartVoice}
                disabled={aiFilling || pending}
              >
                重新录制
              </button>
              <button
                type="button"
                className="btn btn-ai btn-sm"
                onClick={() => void confirmVoice()}
                disabled={aiFilling || pending || !voiceText.trim()}
              >
                {aiFilling ? <Spinner size={14} /> : <Icon name="sparkles" size={14} />}
                {aiFilling ? 'Domo 正在整理…' : '确认并交给 Domo 填写'}
              </button>
            </div>
          </div>
        ) : null}

        {aiFilling ? (
          <div className="domo-fill-status">Domo 正在整理并填写表单，可能需要几秒钟…（不会覆盖你已手填的非空字段）</div>
        ) : null}
        {voice.notice ? (
          <div className="domo-voice-notice domo-fill-notice" role="status" aria-live="polite">
            <Icon name="info" size={14} />
            <span>{voice.notice}</span>
            <button type="button" className="icon-btn icon-btn-sm" onClick={voice.dismissNotice} title="关闭提示">
              <Icon name="x" size={13} />
            </button>
          </div>
        ) : null}
        {voice.error ? (
          <ErrorBanner
            message={voice.error}
            onClose={voice.clearError}
            onRetry={() => voice.start({ baseText: voiceText })}
          />
        ) : null}
        {aiError ? <ErrorBanner message={aiError} onClose={() => setAiError(null)} /> : null}
        {!voice.supported && !voice.error ? (
          <div className="domo-fill-hint">
            当前浏览器不支持语音识别，可以直接在上面的输入框里打字，再点「让 Domo 填写」。推荐使用 Chrome / Edge 体验语音输入。
          </div>
        ) : null}
        {aiReply ? (
          <div className="domo-fill-reply">
            <DomoAvatar size={26} />
            <div className="domo-fill-reply-text">
              <strong>Domo：</strong>
              {aiReply}
            </div>
            <button type="button" className="icon-btn icon-btn-sm" onClick={() => setAiReply(null)} title="关闭">
              <Icon name="x" size={13} />
            </button>
          </div>
        ) : null}
      </div>

      <form id="create-project-form" className="form-grid" onSubmit={submit}>
        <div className="form-section-title">目标与背景</div>
        <div className="field field-full">
          <label htmlFor="cp-name">
            项目名称 * {filledTag('name')}
          </label>
          <input
            id="cp-name"
            className={cx('input', aiFilled.includes('name') && 'is-ai-filled')}
            value={name}
            onChange={(e) => {
              setName(e.target.value);
              markEdited('name');
            }}
            placeholder="例如：官网首页改版"
            data-autofocus
            maxLength={120}
          />
        </div>
        <div className="field field-full">
          <label htmlFor="cp-goal">
            项目目标 * {filledTag('goal')}
          </label>
          <textarea
            id="cp-goal"
            className={cx('textarea', aiFilled.includes('goal') && 'is-ai-filled')}
            rows={2}
            value={goal}
            onChange={(e) => {
              setGoal(e.target.value);
              markEdited('goal');
            }}
            placeholder="用一两句话说明这次要达成什么结果，例如：在两周内完成官网首页改版，提升访客对核心产品的理解与留资转化。"
          />
        </div>
        <div className="field field-full">
          <label htmlFor="cp-bg">
            背景说明 {filledTag('background')}
          </label>
          <textarea
            id="cp-bg"
            className={cx('textarea', aiFilled.includes('background') && 'is-ai-filled')}
            rows={3}
            value={background}
            onChange={(e) => {
              setBackground(e.target.value);
              markEdited('background');
            }}
            placeholder="当前情况、已有资料、为什么现在要做（可选）"
          />
        </div>
        <div className="field field-full">
          <label htmlFor="cp-outcome">
            期望成果 {filledTag('expected_outcome')}
          </label>
          <textarea
            id="cp-outcome"
            className={cx('textarea', aiFilled.includes('expected_outcome') && 'is-ai-filled')}
            rows={2}
            value={expectedOutcome}
            onChange={(e) => {
              setExpectedOutcome(e.target.value);
              markEdited('expected_outcome');
            }}
            placeholder="希望团队交付哪些具体成果，例如：改版方案、可预览的 HTML 原型、上线检查清单（可选）"
          />
        </div>
        <div className="field field-full">
          <label htmlFor="cp-constraints">
            约束条件 {filledTag('constraints')}
          </label>
          <textarea
            id="cp-constraints"
            className={cx('textarea', aiFilled.includes('constraints') && 'is-ai-filled')}
            rows={2}
            value={constraints}
            onChange={(e) => {
              setConstraints(e.target.value);
              markEdited('constraints');
            }}
            placeholder="时间、预算、技术栈、品牌规范等限制（可选）"
          />
        </div>

        <div className="form-section-title">执行团队与工作区</div>
        <div className="field field-full">
          <label htmlFor="cp-team">
            执行团队 * {filledTag('team_id')}
          </label>
          <select
            id="cp-team"
            className={cx('select', aiFilled.includes('team_id') && 'is-ai-filled')}
            value={teamId}
            onChange={(e) => {
              setTeamId(e.target.value);
              markEdited('team_id');
            }}
            disabled={teams.length === 0}
          >
            {teams.length === 0 ? <option value="">暂无可选团队</option> : null}
            {teams.some((t) => t.id === teamId) ? null : <option value={teamId}>{teamId ? '指定团队（正在加载…）' : '请选择团队'}</option>}
            {teams.map((t) => (
              <option key={t.id} value={t.id}>
                {t.name}（v{t.revision} · {t.roles?.length ?? 0} 个角色）
              </option>
            ))}
          </select>
          {selectedTeam ? (
            <div className="hint">
              项目将绑定该团队当前的 v{selectedTeam.revision} 快照；之后团队更新不会自动影响项目，可在项目内手动「更新团队」。
              {selectedTeam.description ? ` ${selectedTeam.description}` : ''}
            </div>
          ) : null}
        </div>
        <div className="field field-full">
          <label htmlFor="cp-workspace">
            工作区路径 * {filledTag('workspace_path')}
          </label>
          <div className="workspace-pick-row">
            <div
              id="cp-workspace"
              className={cx(
                'workspace-pick-display',
                !workspacePath && 'is-empty',
                aiFilled.includes('workspace_path') && 'is-ai-filled',
              )}
              title={workspacePath || '尚未选择工作区文件夹'}
            >
              <Icon name="folder" size={15} />
              <span className="workspace-pick-path">{workspacePath || '尚未选择工作区文件夹'}</span>
            </div>
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => setPickerOpen(true)}
              disabled={pending}
            >
              <Icon name="folder" size={15} />
              选择文件夹…
            </button>
          </div>
          <div className="hint">必选。点击「选择文件夹」在弹出的目录选择器里挑选本机文件夹，团队的文件与产物会读写到该目录。</div>
        </div>
        <div className="form-section-title">边界与预算</div>
        <div className="field field-full">
          <label htmlFor="cp-guardrails">
            把关规则（授权边界） {filledTag('guardrails')}
          </label>
          <textarea
            id="cp-guardrails"
            className={cx('textarea', aiFilled.includes('guardrails') && 'is-ai-filled')}
            rows={4}
            value={guardrails}
            onChange={(e) => {
              setGuardrails(e.target.value);
              markEdited('guardrails');
            }}
            placeholder={
              '例如：\n· 方案定稿前必须先让我确认；\n· 涉及数据库变更、对外发布、删除数据或任何付费操作必须征得我同意；\n· 预算使用超过 80% 时停下来问我；\n· 普通的技术实现细节你们可以自己决定，不用问我。'
            }
          />
          <div className="hint">团队助理会把这些要求记录为项目的把关规则，并在触发时向你发出决策请求。之后也可以随时通过对话或「设置」修改。</div>
        </div>
        <div className="field">
          <label htmlFor="cp-budget">
            预算上限（USD，可选） {filledTag('budget_limit_usd')}
          </label>
          <input
            id="cp-budget"
            className={cx('input', aiFilled.includes('budget_limit_usd') && 'is-ai-filled')}
            type="number"
            min="0"
            step="0.01"
            inputMode="decimal"
            value={budget}
            onChange={(e) => {
              setBudget(e.target.value);
              markEdited('budget_limit_usd');
            }}
            placeholder="例如 5；留空表示不设上限"
          />
          <div className="hint">按模型调用费用累计，达到上限前团队会向你请示。</div>
        </div>
      </form>

      {error ? <ErrorBanner message={error} /> : null}

      {pickerOpen ? (
        <DirectoryPicker
          initialPath={workspacePath || ''}
          onSelect={(path) => {
            setWorkspacePath(path);
            markEdited('workspace_path');
            setPickerOpen(false);
          }}
          onClose={() => setPickerOpen(false)}
        />
      ) : null}
    </Modal>

    {confirmDiscard ? (
      <ConfirmDialog
        title="丢弃本次录音？"
        confirmLabel="丢弃"
        cancelLabel="继续录音"
        danger
        onClose={() => setConfirmDiscard(false)}
        onConfirm={performCancelVoice}
      >
        <p>本次已转写的语音内容将被丢弃，不会交给 Domo 填写表单。</p>
        {voice.transcript.trim() ? (
          <div className="decision-confirm-text">{voice.transcript.trim()}</div>
        ) : null}
      </ConfirmDialog>
    ) : null}
    </>
  );
}
