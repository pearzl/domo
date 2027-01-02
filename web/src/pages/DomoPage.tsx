import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { api, ApiError, errorMessage } from '../api';
import { DomoAvatar } from '../components/DomoAvatar';
import { DomoConfigModal } from '../components/DomoConfigModal';
import { Icon } from '../components/Icon';
import { ErrorBanner, LoadingBlock, Spinner } from '../components/ui';
import { VoiceFeedback, VoiceMicButton } from '../components/VoiceInput';
import { useDomoConfig } from '../hooks/useDomoConfig';
import { useVoiceInput } from '../hooks/useVoiceInput';
import { DOMO_PROJECT_DRAFT_KEY, draftSummary } from '../domo';
import {
  domoAgentName,
  domoEffectiveStaleModel,
  domoModelLabel,
  domoProblemMessage,
  domoSourceLabel,
} from '../domoConfig';
import type {
  AgentProfile,
  DomoChatResponse,
  DomoMessage,
  ProjectCard,
  ProjectDraft,
  SseEvent,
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

function isPendingMessage(message: DomoMessage): boolean {
  return message.role === 'assistant' && Boolean(message.meta && message.meta.pending === true);
}

export function DomoPage() {
  const [messages, setMessages] = useState<DomoMessage[]>([]);
  const [loadingHistory, setLoadingHistory] = useState(true);
  const [historyError, setHistoryError] = useState<string | null>(null);
  const [input, setInput] = useState('');
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState<string | null>(null);
  const [confirmClear, setConfirmClear] = useState(false);
  const [teams, setTeams] = useState<TeamWithRoles[]>([]);
  const [agents, setAgents] = useState<AgentProfile[]>([]);
  const [projects, setProjects] = useState<ProjectCard[]>([]);
  const [configOpen, setConfigOpen] = useState(false);
  const sendingRef = useRef(false);
  const pendingRef = useRef(false);
  const messagesRef = useRef<HTMLDivElement>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const configBtnRef = useRef<HTMLButtonElement>(null);
  const composingRef = useRef(false);
  const clearTimerRef = useRef<number | null>(null);

  const pendingMessage = useMemo(() => messages.find(isPendingMessage) || null, [messages]);
  const visibleMessages = useMemo(() => messages.filter((m) => !isPendingMessage(m)), [messages]);
  const pending = pendingMessage !== null;
  const thinking = sending || pending;
  pendingRef.current = pending;

  const {
    config: domoConfig,
    error: configError,
    reload: reloadConfig,
    setConfig: applyDomoConfig,
  } = useDomoConfig();

  const eff = domoConfig?.effective || null;
  const configBlocked = !!eff && eff.state !== 'ok';
  const staleModel = domoEffectiveStaleModel(domoConfig);
  const configProblem = eff && eff.state !== 'ok' ? domoProblemMessage(eff, staleModel) : '';

  const voice = useVoiceInput({
    lang: 'zh-CN',
    value: input,
    onValueChange: setInput,
    disabled: thinking,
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

  const loadHistory = useCallback(async (silent = false) => {
    if (!silent) {
      setLoadingHistory(true);
      setHistoryError(null);
    }
    try {
      const res = await api.get<{ messages?: DomoMessage[] }>('/api/domo/messages');
      setMessages(Array.isArray(res?.messages) ? res.messages : []);
      if (silent) setHistoryError(null);
    } catch (e) {
      if (!silent) setHistoryError(errorMessage(e));
    } finally {
      if (!silent) setLoadingHistory(false);
    }
  }, []);

  useEffect(() => {
    void loadHistory();
    void loadSide();
  }, [loadHistory, loadSide]);

  // 监听全局事件流：发送页切换离开后重新回来时，本轮回复完成/失败能实时刷新对话记录。
  useEffect(() => {
    let es: EventSource | null = null;
    try {
      es = new EventSource('/api/events');
    } catch {
      return;
    }
    es.onmessage = (ev) => {
      let payload: SseEvent;
      try {
        payload = JSON.parse(ev.data) as SseEvent;
      } catch {
        return;
      }
      if (!payload) return;
      if (payload.kind === 'resync') {
        if (!sendingRef.current) void loadHistory(true);
        return;
      }
      if (payload.kind !== 'domo') return;
      if (sendingRef.current) return;
      const data = payload.data || {};
      if (data.phase === 'error' && typeof data.error === 'string') {
        setSendError(data.error);
      }
      void loadHistory(true);
      if (data.phase === 'done' || data.phase === 'cleared') void loadSide();
    };
    return () => es?.close();
  }, [loadHistory, loadSide]);

  // SSE 不可用时的兜底：只要历史里还有「思考中」占位回复，就轻量轮询直到结果落库。
  useEffect(() => {
    if (!pending) return;
    const timer = window.setInterval(() => {
      if (sendingRef.current) return;
      if (document.visibilityState !== 'visible') return;
      void loadHistory(true);
    }, 1500);
    return () => window.clearInterval(timer);
  }, [pending, loadHistory]);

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
        if (list.some((a) => a.status === 'ok')) {
          // Agent 检测完成后刷新 Domo 生效配置，避免页头停留在「无可用 Agent」
          void reloadConfig();
          return;
        }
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
  }, [reloadConfig]);

  useEffect(() => {
    const el = messagesRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [messages, thinking]);

  useEffect(() => {
    return () => {
      if (clearTimerRef.current) window.clearTimeout(clearTimerRef.current);
    };
  }, []);

  const send = useCallback(
    async (raw: string): Promise<boolean> => {
      const text = raw.trim();
      if (!text || sendingRef.current || pendingRef.current) return false;
      if (configBlocked) return false;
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
        voice.clearVoiceFeedback();
        return true;
      } catch (e) {
        setMessages((prev) => prev.filter((m) => m.id !== tempId));
        setInput(text);
        setSendError(errorMessage(e));
        if (e instanceof ApiError && e.status === 409) {
          // 配置在页面打开后被外部变更（例如 Agent 被删除/停用）：刷新生效配置并展示警告态
          void reloadConfig();
        }
        return false;
      } finally {
        sendingRef.current = false;
        setSending(false);
      }
    },
    [loadSide, configBlocked, reloadConfig],
  );

  const isRecording = voice.isRecording;

  const onTextareaKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (voice.handleKeyDown(e)) return;
    if (e.nativeEvent.isComposing || composingRef.current) return;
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

  const agentMap = useMemo(() => {
    const map: Record<string, string> = {};
    for (const a of agents) map[a.id] = a.name;
    return map;
  }, [agents]);
  const okAgentCount = agents.filter((a) => a.status === 'ok').length;

  let chipText = '正在读取 Domo 配置…';
  let chipClass = 'domo-agent-chip';
  let chipTitle = '正在读取 Domo 配置…';
  let chipDotClass = 'domo-agent-dot';
  if (eff) {
    if (eff.state === 'ok') {
      const agentName = domoAgentName(eff);
      const modelLabel = domoModelLabel(eff);
      chipText = `由 ${agentName} 驱动 · ${modelLabel}`;
      chipClass = 'domo-agent-chip is-ok';
      chipDotClass = 'domo-agent-dot is-ok';
      chipTitle = `${domoSourceLabel(eff.source)} · 由 ${agentName} 驱动 · ${modelLabel}`;
    } else {
      chipClass = 'domo-agent-chip is-warn';
      chipDotClass = eff.state === 'no_agent' ? 'domo-agent-dot is-warn is-muted' : 'domo-agent-dot is-warn';
      if (eff.state === 'agent_unavailable') {
        chipText = 'Domo 绑定的 Agent 不可用';
      } else if (eff.state === 'model_unavailable') {
        chipText = 'Domo 配置的模型不可用';
      } else {
        chipText = '尚未接入可用 Agent';
      }
      chipTitle = configProblem || chipText;
    }
  } else if (configError) {
    chipText = 'Domo 配置读取失败';
    chipClass = 'domo-agent-chip is-warn';
    chipDotClass = 'domo-agent-dot is-warn is-muted';
    chipTitle = '读取 Domo 配置失败，请重试';
  }

  const sendBlocked = configBlocked;
  const sendDisabled = thinking || isRecording || !input.trim() || sendBlocked;
  const sendTitle = sendBlocked
    ? eff?.state === 'agent_unavailable'
      ? '请先重新配置 Domo 的 Agent'
      : eff?.state === 'model_unavailable'
        ? '请先重新选择 Domo 的模型'
        : '请先完成 Domo 的 Agent / 模型配置'
    : '发送';

  return (
    <div className="page domo-page">
      <div className="domo-hero">
        <DomoAvatar size={68} active={thinking || isRecording} listening={isRecording} />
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
          <span className={chipClass} title={chipTitle}>
            <span className={chipDotClass} />
            <span className="domo-agent-chip-text">{chipText}</span>
          </span>
          <button
            ref={configBtnRef}
            type="button"
            className={cx('btn btn-secondary btn-sm domo-config-btn', configBlocked && 'is-attention')}
            onClick={() => setConfigOpen(true)}
            aria-label="配置 Domo 的 Agent 与模型"
          >
            <Icon name="settings" size={14} />
            配置 Agent 与模型
          </button>
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            disabled={thinking}
            onClick={() => void clearHistory()}
          >
            <Icon name="trash" size={14} />
            {confirmClear ? '再点一次确认清空' : '清空对话'}
          </button>
        </div>
      </div>

      {configError ? (
        <div className="inline-notice warn domo-config-notice" role="status">
          <Icon name="alert" size={16} />
          <span className="domo-config-notice-text">
            {eff ? '读取 Domo 配置失败，当前展示的为上次已知配置。请重试。' : '读取 Domo 配置失败，请重试'}
          </span>
          <span className="domo-config-notice-actions">
            <button type="button" className="btn btn-secondary btn-sm" onClick={() => void reloadConfig()}>
              重试
            </button>
          </span>
        </div>
      ) : null}

      {eff && eff.state !== 'ok' ? (
        <div className="inline-notice warn domo-config-notice" role="alert">
          <Icon name="alert" size={16} />
          <span className="domo-config-notice-text">{configProblem}</span>
          <span className="domo-config-notice-actions">
            {eff.state === 'agent_unavailable' || eff.state === 'no_agent' ? (
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => navigate('/agents')}
              >
                去 Agent 接入
              </button>
            ) : null}
            <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={() => setConfigOpen(true)}
            >
              {eff.state === 'no_agent' ? '配置' : '重新配置'}
            </button>
          </span>
        </div>
      ) : null}

      <div className="domo-layout">
        <section className="domo-chat card" aria-label="与 Domo 对话">
          <div className="domo-messages" ref={messagesRef}>
            {loadingHistory ? (
              <LoadingBlock label="正在读取与 Domo 的对话…" />
            ) : historyError ? (
              <ErrorBanner message={historyError} onRetry={() => void loadHistory()} />
            ) : visibleMessages.length === 0 ? (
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
                      disabled={thinking || isRecording || sendBlocked}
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
                    ? '单击输入框可直接打字；按住输入框或麦克风约 0.3 秒说话，松开即停，转写会留在输入框可编辑，不会自动发送。'
                    : '当前浏览器不支持语音识别，可以直接打字；推荐使用 Chrome 或 Edge 体验语音输入。'}
                </p>
              </div>
            ) : (
              visibleMessages.map((m) => {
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

            {thinking ? (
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

          <div className={cx('domo-composer', isRecording && 'is-listening')}>
            <VoiceMicButton voice={voice} />
            <textarea
              ref={textareaRef}
              className={cx('domo-composer-input', isRecording && 'voice-input-listening')}
              value={input}
              onChange={(e) => setInput(e.target.value)}
              {...voice.inputProps}
              onKeyDown={onTextareaKeyDown}
              onCompositionStart={() => {
                composingRef.current = true;
              }}
              onCompositionEnd={(e) => {
                composingRef.current = false;
                setInput(e.currentTarget.value);
              }}
              readOnly={isRecording || thinking}
              rows={1}
              placeholder={
                isRecording
                  ? voice.isStarting
                    ? '正在开启麦克风…'
                    : voice.isProcessing
                      ? '正在识别…'
                      : '正在聆听… 松开结束'
                  : sendBlocked
                    ? '可继续输入并保留草稿；请先完成 Domo 的 Agent / 模型配置'
                    : voice.supported
                      ? '和 Domo 说点什么…（单击可直接打字；按住约 0.3 秒说话，松开即停）'
                      : '和 Domo 说点什么，例如：帮我看看团队配置，或我想新建一个项目…'
              }
            />
            <button
              type="button"
              className="btn btn-primary domo-send-btn"
              onClick={() => void send(input)}
              disabled={sendDisabled}
              title={sendTitle}
            >
              {thinking ? <Spinner size={15} /> : <Icon name="send" size={16} />}
              <span>发送</span>
            </button>
          </div>

          <VoiceFeedback
            voice={voice}
            className="is-domo"
            transcribedText="语音已转写并填入输入框，可继续编辑；点击发送后才会发给 Domo。"
          />

          <div className="domo-composer-hint">
            {voice.phase === 'starting'
              ? '正在开启麦克风…松开输入框/按键即停止，Esc 可取消。'
              : voice.phase === 'listening'
                ? '正在录音：松开鼠标/按键即停止并保留转写文字；录音中不会发送，Esc 可取消。'
                : voice.phase === 'processing'
                  ? '正在识别…'
                  : sendBlocked
                    ? '发送已禁用：请先点击「配置 Agent 与模型」完成配置；输入内容和草稿不会丢失。'
                    : voice.supported
                      ? '单击输入框可直接打字；按住输入框或麦克风约 0.3 秒录音，松开即停；转写留在输入框可编辑，不会自动发送。Enter 发送，Shift+Enter 换行。'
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
              <button
                type="button"
                className="icon-btn icon-btn-sm"
                title="刷新"
                onClick={() => {
                  void loadSide();
                  void reloadConfig();
                }}
              >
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

      {configOpen ? (
        <DomoConfigModal
          onClose={() => setConfigOpen(false)}
          onSaved={applyDomoConfig}
          returnFocusTo={configBtnRef.current}
        />
      ) : null}
    </div>
  );
}
