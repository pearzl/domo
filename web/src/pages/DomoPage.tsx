import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { api, errorMessage } from '../api';
import { DomoAvatar } from '../components/DomoAvatar';
import { Icon } from '../components/Icon';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { ErrorBanner, LoadingBlock, Spinner } from '../components/ui';
import { useSpeechRecognition } from '../hooks/useSpeech';
import { useAutoListenPref } from '../voicePrefs';
import { DOMO_PROJECT_DRAFT_KEY, draftSummary } from '../domo';
import type {
  AgentProfile,
  DomoChatResponse,
  DomoMessage,
  ProjectCard,
  ProjectDraft,
  TeamWithRoles,
} from '../types';
import { cx, formatClock, navigate } from '../util';

const SUGGESTIONS = [
  '帮我看看现在有哪些团队和角色配置',
  '我想新建一个「官网首页改版」项目：两周内完成改版，提升访客对核心产品的理解与留资转化，用产品迭代小组，预算 5 美元，发布前必须让我确认。',
  '在「产品迭代小组」里新增一个数据分析师角色',
];

function agentStatusLabel(status?: string): string {
  if (status === 'ok') return '可用';
  if (status === 'error') return '异常';
  return '检测中';
}

export function DomoPage() {
  const [messages, setMessages] = useState<DomoMessage[]>([]);
  const [loadingHistory, setLoadingHistory] = useState(true);
  const [historyError, setHistoryError] = useState<string | null>(null);
  const [input, setInput] = useState('');
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState<string | null>(null);
  const [pendingEdited, setPendingEdited] = useState(false);
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const [confirmClear, setConfirmClear] = useState(false);
  const [teams, setTeams] = useState<TeamWithRoles[]>([]);
  const [agents, setAgents] = useState<AgentProfile[]>([]);
  const [projects, setProjects] = useState<ProjectCard[]>([]);
  const [autoListen] = useAutoListenPref();
  const sendingRef = useRef(false);
  const messagesRef = useRef<HTMLDivElement>(null);
  const composerRef = useRef<HTMLDivElement>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const composingRef = useRef(false);
  const clearTimerRef = useRef<number | null>(null);

  const voice = useSpeechRecognition({
    lang: 'zh-CN',
    disabled: sending,
    onTranscript: (text) => setInput(text),
  });

  const loadSide = useCallback(async () => {
    const [teamsRes, projectsRes, agentsRes] = await Promise.all([
      api.get<{ teams?: TeamWithRoles[] }>('/api/teams').catch(() => null),
      api.get<{ projects?: ProjectCard[] }>('/api/projects').catch(() => null),
      api.get<{ agents?: AgentProfile[] }>('/api/agents').catch(() => null),
    ]);
    if (teamsRes) setTeams(Array.isArray(teamsRes.teams) ? teamsRes.teams : []);
    if (projectsRes) setProjects(Array.isArray(projectsRes.projects) ? projectsRes.projects : []);
    if (agentsRes) setAgents(Array.isArray(agentsRes.agents) ? agentsRes.agents : []);
  }, []);

  const loadHistory = useCallback(async () => {
    setLoadingHistory(true);
    setHistoryError(null);
    try {
      const res = await api.get<{ messages?: DomoMessage[] }>('/api/domo/messages');
      setMessages(Array.isArray(res?.messages) ? res.messages : []);
    } catch (e) {
      setHistoryError(errorMessage(e));
    } finally {
      setLoadingHistory(false);
    }
  }, []);

  useEffect(() => {
    void loadHistory();
    void loadSide();
  }, [loadHistory, loadSide]);

  // Agent 列表在启动后异步检测：若还没有可用 Agent，短暂轮询刷新侧栏状态。
  useEffect(() => {
    let alive = true;
    let timer: number | undefined;
    let ticks = 0;
    const tick = async () => {
      try {
        const res = await api.get<{ agents?: AgentProfile[] }>('/api/agents');
        if (!alive) return;
        const list = Array.isArray(res?.agents) ? res.agents : [];
        setAgents(list);
        if (list.some((a) => a.status === 'ok')) return;
      } catch {
        // ignore
      }
      ticks += 1;
      if (alive && ticks < 12) {
        timer = window.setTimeout(tick, 1500);
      }
    };
    void tick();
    return () => {
      alive = false;
      if (timer) window.clearTimeout(timer);
    };
  }, []);

  useEffect(() => {
    const el = messagesRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [messages, sending]);

  useEffect(() => {
    return () => {
      if (clearTimerRef.current) window.clearTimeout(clearTimerRef.current);
    };
  }, []);

  const send = useCallback(
    async (raw: string): Promise<boolean> => {
      const text = raw.trim();
      if (!text || sendingRef.current) return false;
      sendingRef.current = true;
      setSending(true);
      setSendError(null);
      setInput('');
      const tempId = `local-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
      const tempUser: DomoMessage = {
        id: tempId,
        role: 'user',
        content: text,
        draft: {},
        meta: {},
        created_at: new Date().toISOString(),
      };
      setMessages((prev) => [...prev, tempUser]);
      try {
        const res = await api.post<DomoChatResponse>('/api/domo/chat', {
          message: text,
          mode: 'chat',
          context: { page: 'domo' },
        });
        const assistant: DomoMessage =
          res.message && res.message.id
            ? res.message
            : {
                id: `local-a-${Date.now()}`,
                role: 'assistant',
                content: res.reply,
                draft: res.project_draft || {},
                meta: {},
                created_at: new Date().toISOString(),
              };
        setMessages((prev) => {
          const rest = prev.filter((m) => m.id !== tempId);
          const userMessage = res.user_message && res.user_message.id ? res.user_message : tempUser;
          return [...rest, userMessage, assistant];
        });
        void loadSide();
        return true;
      } catch (e) {
        setMessages((prev) => prev.filter((m) => m.id !== tempId));
        setInput(text);
        setSendError(errorMessage(e));
        return false;
      } finally {
        sendingRef.current = false;
        setSending(false);
      }
    },
    [loadSide],
  );

  const isRecording =
    voice.phase === 'starting' || voice.phase === 'listening' || voice.phase === 'processing';
  const isPending = voice.phase === 'pending';

  useEffect(() => {
    if (voice.phase === 'pending') setPendingEdited(false);
  }, [voice.phase]);

  // Esc 在收音/整理阶段触发取消；有转写时先轻确认（录音中失焦不自动中断）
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

  // 确认框打开期间若录音自然结束进入 pending（或发生异常），自动关闭确认框，避免确认对象错位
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
    if (!voice.supported || sending) return;
    if (voice.phase === 'starting' || voice.phase === 'listening') {
      voice.finish();
      return;
    }
    if (voice.phase === 'processing' || isPending) return;
    voice.start({ baseText: input });
  };

  const onTextareaFocus = () => {
    if (composingRef.current) return;
    if (!autoListen || sending || !voice.supported || voice.autoBlocked) return;
    if (voice.phase !== 'idle') return;
    // 仅空输入框聚焦时自动收音，避免覆盖已有文字
    if (input.length > 0) return;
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
    if (!isPending || sending) return;
    const text = input.trim();
    if (!text) return;
    const ok = await send(text);
    if (ok) {
      voice.reset();
      setPendingEdited(false);
    }
  };

  const onTextareaKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.nativeEvent.isComposing || composingRef.current) return;
    if (isRecording) {
      if (e.key === 'Enter') {
        e.preventDefault();
        if (voice.phase === 'starting' || voice.phase === 'listening') voice.finish();
      }
      return;
    }
    if (isPending) {
      // 暂存态 Enter 不发送；Shift+Enter 仍可换行
      if (e.key === 'Enter' && !e.shiftKey) e.preventDefault();
      return;
    }
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      void send(input);
    }
  };

  const clearHistory = async () => {
    if (!confirmClear) {
      setConfirmClear(true);
      if (clearTimerRef.current) window.clearTimeout(clearTimerRef.current);
      clearTimerRef.current = window.setTimeout(() => setConfirmClear(false), 3500);
      return;
    }
    setConfirmClear(false);
    if (clearTimerRef.current) window.clearTimeout(clearTimerRef.current);
    try {
      await api.del('/api/domo/messages');
      setMessages([]);
      setSendError(null);
    } catch (e) {
      setSendError(errorMessage(e));
    }
  };

  const goCreate = (draft: ProjectDraft) => {
    try {
      window.localStorage.setItem(DOMO_PROJECT_DRAFT_KEY, JSON.stringify(draft));
    } catch {
      // ignore storage errors
    }
    navigate('/projects');
  };

  const activeAgent = useMemo(() => agents.find((a) => a.status === 'ok') || agents[0], [agents]);
  const agentMap = useMemo(() => {
    const map: Record<string, string> = {};
    for (const a of agents) map[a.id] = a.name;
    return map;
  }, [agents]);
  const okAgentCount = agents.filter((a) => a.status === 'ok').length;

  return (
    <div className="page domo-page">
      <div className="domo-hero">
        <DomoAvatar size={68} active={sending || isRecording} listening={isRecording} />
        <div className="domo-hero-text">
          <div className="page-eyebrow">全局个人助理</div>
          <h1 className="page-title domo-title">
            Domo
            <span className="domo-title-badge">只属于你 · 独立于团队</span>
          </h1>
          <p className="domo-hero-sub">
            我可以查看你的所有团队、角色配置、Agent 和项目，也可以直接替你调整它们，或者听你口述想法、帮你填写并创建项目。
          </p>
        </div>
        <div className="domo-hero-actions">
          <span className={cx('domo-agent-chip', activeAgent?.status === 'ok' && 'is-ok')} title="Domo 使用的真实 Agent">
            <span className="domo-agent-dot" />
            {activeAgent ? `由 ${activeAgent.name} 驱动` : '正在检测本机 Agent…'}
          </span>
          <button type="button" className="btn btn-ghost btn-sm" onClick={() => void clearHistory()}>
            <Icon name="trash" size={14} />
            {confirmClear ? '再点一次确认清空' : '清空对话'}
          </button>
        </div>
      </div>

      <div className="domo-layout">
        <section className="domo-chat card" aria-label="与 Domo 对话">
          <div className="domo-messages" ref={messagesRef}>
            {loadingHistory ? (
              <LoadingBlock label="正在读取与 Domo 的对话…" />
            ) : historyError ? (
              <ErrorBanner message={historyError} onRetry={() => void loadHistory()} />
            ) : messages.length === 0 ? (
              <div className="domo-welcome">
                <DomoAvatar size={58} />
                <h2>你好，我是 Domo 👋</h2>
                <p>
                  你的个人助理。我可以帮你查看和调整团队角色配置、了解项目进展，也可以听你口述一句项目想法，
                  自动整理成项目草稿并带入新建项目表单。
                </p>
                <div className="domo-suggestions">
                  {SUGGESTIONS.map((text) => (
                    <button
                      key={text}
                      type="button"
                      className="domo-suggestion"
                      disabled={sending || isRecording || isPending}
                      onClick={() => {
                        setInput(text);
                        void send(text);
                      }}
                    >
                      <Icon name="sparkles" size={14} />
                      <span>{text}</span>
                    </button>
                  ))}
                </div>
                <p className="domo-welcome-hint">
                  {voice.supported
                    ? '点击下方麦克风直接说话，或聚焦空输入框自动开始收音；录音结束需确认后才会发送。'
                    : '当前浏览器不支持语音识别，可以直接打字；推荐使用 Chrome 或 Edge 体验语音输入。'}
                </p>
              </div>
            ) : (
              messages.map((m) => {
                const isUser = m.role === 'user';
                const draftItems = !isUser ? draftSummary(m.draft) : [];
                const meta = (m.meta || {}) as Record<string, unknown>;
                return (
                  <div key={m.id} className={cx('domo-msg', isUser ? 'is-user' : 'is-assistant')}>
                    {!isUser ? <DomoAvatar size={34} className="domo-msg-avatar" /> : null}
                    <div className="domo-msg-col">
                      <div className="domo-bubble">{m.content}</div>
                      {draftItems.length > 0 ? (
                        <div className="domo-draft-card">
                          <div className="domo-draft-head">
                            <Icon name="sparkles" size={14} />
                            <span>Domo 整理的项目草稿</span>
                          </div>
                          <dl className="domo-draft-list">
                            {draftItems.map((item) => (
                              <div className="domo-draft-row" key={item.key}>
                                <dt>{item.label}</dt>
                                <dd>{item.value}</dd>
                              </div>
                            ))}
                          </dl>
                          <button
                            type="button"
                            className="btn btn-primary btn-sm"
                            onClick={() => goCreate(m.draft || {})}
                          >
                            <Icon name="folder" size={14} />
                            去创建项目
                          </button>
                        </div>
                      ) : null}
                      <div className="domo-msg-meta">
                        <span>{formatClock(m.created_at)}</span>
                        {!isUser && typeof meta.agent === 'string' ? (
                          <span>· {meta.agent}</span>
                        ) : null}
                        {!isUser && typeof meta.tool_calls === 'number' && meta.tool_calls > 0 ? (
                          <span>· 调用了 {meta.tool_calls} 次工具</span>
                        ) : null}
                      </div>
                    </div>
                  </div>
                );
              })
            )}

            {sending ? (
              <div className="domo-msg is-assistant">
                <DomoAvatar size={34} active className="domo-msg-avatar" />
                <div className="domo-msg-col">
                  <div className="domo-bubble domo-typing" role="status" aria-label="Domo 正在思考">
                    <span className="domo-typing-dots">
                      <i />
                      <i />
                      <i />
                    </span>
                    <span>Domo 正在思考，可能会帮你查看或调整团队配置…</span>
                  </div>
                </div>
              </div>
            ) : null}
          </div>

          {sendError ? (
            <div className="domo-composer-error">
              <ErrorBanner message={sendError} onClose={() => setSendError(null)} />
            </div>
          ) : null}
          {voice.error ? (
            <div className="domo-composer-error">
              <ErrorBanner
                message={voice.error}
                onClose={voice.clearError}
                onRetry={() => voice.start({ baseText: input })}
              />
            </div>
          ) : null}
          {voice.notice ? (
            <div className="domo-voice-notice" role="status" aria-live="polite">
              <Icon name="info" size={14} />
              <span>{voice.notice}</span>
              <button type="button" className="icon-btn icon-btn-sm" onClick={voice.dismissNotice} title="关闭提示">
                <Icon name="x" size={13} />
              </button>
            </div>
          ) : null}

          <div
            ref={composerRef}
            className={cx('domo-composer', isRecording && 'is-listening', isPending && 'is-pending')}
          >
            <button
              type="button"
              className={cx('voice-btn', isRecording && 'is-listening')}
              onClick={startManualVoice}
              disabled={sending || !voice.supported || isPending || voice.phase === 'processing'}
              title={
                !voice.supported
                  ? '当前浏览器不支持语音识别'
                  : isRecording
                    ? '完成收音'
                    : isPending
                      ? '请先处理暂存的语音转写'
                      : '语音输入'
              }
              aria-label={isRecording ? '完成收音' : '语音输入'}
              aria-pressed={isRecording}
            >
              <Icon name={isRecording ? 'stop' : 'mic'} size={18} />
            </button>
            <textarea
              ref={textareaRef}
              className="domo-composer-input"
              value={input}
              onChange={(e) => {
                setInput(e.target.value);
                if (isPending) setPendingEdited(true);
              }}
              onKeyDown={onTextareaKeyDown}
              onFocus={onTextareaFocus}
              onCompositionStart={() => {
                composingRef.current = true;
              }}
              onCompositionEnd={(e) => {
                composingRef.current = false;
                setInput(e.currentTarget.value);
                if (isPending) setPendingEdited(true);
              }}
              readOnly={isRecording || sending}
              rows={isPending ? 2 : 1}
              placeholder={
                isRecording
                  ? voice.phase === 'starting'
                    ? '正在开启麦克风…'
                    : voice.phase === 'processing'
                      ? '正在整理语音…'
                      : '正在聆听…说完后点「完成收音」；录音中不会发送'
                  : isPending
                    ? '语音转写草稿，可编辑；确认后才会发送给 Domo…'
                    : autoListen && voice.supported && !voice.autoBlocked
                      ? '和 Domo 说点什么…（聚焦空输入框会自动开始收音，也可直接输入文字）'
                      : '和 Domo 说点什么，例如：帮我看看团队配置，或我想新建一个项目…'
              }
            />
            {!isRecording && !isPending ? (
              <button
                type="button"
                className="btn btn-primary domo-send-btn"
                onClick={() => void send(input)}
                disabled={sending || !input.trim()}
                title="发送"
              >
                {sending ? <Spinner size={15} /> : <Icon name="send" size={16} />}
                <span>发送</span>
              </button>
            ) : null}
          </div>

          {isRecording ? (
            <div className="domo-voice-actions" role="status" aria-live="polite">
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
            <div className="domo-voice-actions is-pending" role="status" aria-live="polite">
              <span className="domo-voice-tag">
                <Icon name="mic" size={13} />
                {pendingEdited ? '已编辑 · 待确认' : '语音转写 · 尚未发送'}
              </span>
              <div className="domo-voice-buttons">
                <button type="button" className="btn btn-secondary btn-sm" onClick={discardVoice} disabled={sending}>
                  取消并丢弃
                </button>
                <button type="button" className="btn btn-ghost btn-sm" onClick={restartVoice} disabled={sending}>
                  重新录制
                </button>
                <button
                  type="button"
                  className="btn btn-primary btn-sm"
                  onClick={() => void confirmVoice()}
                  disabled={sending || !input.trim()}
                >
                  {sending ? <Spinner size={13} /> : <Icon name="check" size={14} />}
                  确认发送
                </button>
              </div>
            </div>
          ) : null}

          <div className="domo-composer-hint">
            {voice.phase === 'starting'
              ? '正在开启麦克风…可点击「取消并丢弃」中止；可在偏好设置关闭自动收音。'
              : voice.phase === 'listening'
                ? '录音中不会发送；可随时取消并丢弃（Esc 同效）。'
                : voice.phase === 'processing'
                  ? '正在整理语音…'
                  : isPending
                    ? '请检查转写内容，确认后才会发送给 Domo；可直接修改文字，Enter 不会发送。可在偏好设置关闭自动收音。'
                    : voice.supported
                      ? autoListen && !voice.autoBlocked
                        ? '聚焦空输入框会自动开始收音（可在偏好设置关闭）；Enter 发送，Shift+Enter 换行。'
                        : '支持语音输入（中文），当前聚焦自动收音未开启；Enter 发送，Shift+Enter 换行。'
                      : '当前浏览器不支持语音输入，可直接打字（推荐 Chrome / Edge）。'}
          </div>
        </section>

        <aside className="domo-side">
          <div className="card domo-side-card">
            <div className="domo-side-head">
              <div>
                <h3>Domo 可访问的工作空间</h3>
                <p className="domo-side-sub">团队配置变更后会实时刷新</p>
              </div>
              <button type="button" className="icon-btn icon-btn-sm" title="刷新" onClick={() => void loadSide()}>
                <Icon name="refresh" size={15} />
              </button>
            </div>
            <div className="domo-side-stats">
              <div>
                <strong>{teams.length}</strong>
                <span>团队</span>
              </div>
              <div>
                <strong>{okAgentCount || agents.length}</strong>
                <span>Agent</span>
              </div>
              <div>
                <strong>{projects.length}</strong>
                <span>项目</span>
              </div>
            </div>

            <div className="domo-side-section-title">
              <Icon name="users" size={14} />
              团队与角色配置
            </div>
            {teams.length === 0 ? (
              <div className="domo-side-empty">
                还没有团队。
                <button type="button" className="link-btn" onClick={() => navigate('/teams/new')}>
                  去创建团队
                </button>
              </div>
            ) : (
              <div className="domo-team-list">
                {teams.map((team) => (
                  <div className="domo-team-card" key={team.id}>
                    <button
                      type="button"
                      className="domo-team-head"
                      onClick={() => navigate(`/teams/${team.id}`)}
                      title="打开团队配置"
                    >
                      <span className="domo-team-name">{team.name}</span>
                      <span className="domo-team-rev">v{team.revision}</span>
                      <Icon name="chevron-right" size={14} />
                    </button>
                    <div className="domo-role-list">
                      {(team.roles || []).map((role) => (
                        <div className="domo-role-row" key={role.id || role.role_key}>
                          <span className={cx('domo-role-kind', role.kind === 'assistant' && 'is-assistant')}>
                            {role.kind === 'assistant' ? '助理' : '角色'}
                          </span>
                          <span className="domo-role-name">{role.name}</span>
                          <span className="domo-role-title">{role.title || role.role_key}</span>
                          <span className="domo-role-model">
                            {role.model ||
                              (role.agent_profile_id ? agentMap[role.agent_profile_id] || '已绑定' : '未绑定模型')}
                          </span>
                        </div>
                      ))}
                    </div>
                  </div>
                ))}
              </div>
            )}

            <div className="domo-side-section-title">
              <Icon name="terminal" size={14} />
              Agent 接入
            </div>
            {agents.length === 0 ? (
              <div className="domo-side-empty">正在检测本机 Agent…</div>
            ) : (
              <div className="domo-agent-list">
                {agents.map((agent) => (
                  <div className="domo-agent-row" key={agent.id}>
                    <span className={cx('domo-agent-dot', agent.status === 'ok' && 'is-ok', agent.status === 'error' && 'is-error')} />
                    <span className="domo-agent-name">{agent.name}</span>
                    <span className="domo-agent-status">{agentStatusLabel(agent.status)}</span>
                  </div>
                ))}
              </div>
            )}

            <div className="domo-side-tip">
              <Icon name="lightbulb" size={14} />
              <span>
                试着对 Domo 说：“把产品迭代小组里产品经理角色的模型换成默认模型”，或“新增一个数据分析师角色”。Domo
                会通过全局工具真实修改团队配置。
              </span>
            </div>
          </div>
        </aside>
      </div>

      {confirmDiscard ? (
        <ConfirmDialog
          title="丢弃本次录音？"
          confirmLabel="丢弃"
          cancelLabel="继续录音"
          danger
          onClose={() => setConfirmDiscard(false)}
          onConfirm={performCancelVoice}
        >
          <p>本次已转写的语音内容将被丢弃，不会发送给 Domo。</p>
          {voice.transcript.trim() ? (
            <div className="decision-confirm-text">{voice.transcript.trim()}</div>
          ) : null}
        </ConfirmDialog>
      ) : null}
    </div>
  );
}
