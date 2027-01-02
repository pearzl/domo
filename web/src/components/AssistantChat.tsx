import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import type {
  Artifact,
  Conversation,
  Decision,
  EventItem,
  Member,
  Message,
  ProjectCard,
} from '../types';
import { api, errorMessage } from '../api';
import { ArtifactChips, MessageItem } from './MessageItem';
import { Avatar, Chip, EmptyState, Spinner, numOrZero } from './ui';
import { Icon } from './Icon';
import { Markdown } from './Markdown';
import { VoiceFeedback, VoiceMicButton } from './VoiceInput';
import { useVoiceInput } from '../hooks/useVoiceInput';
import {
  artifactIdsFromRefs,
  cx,
  formatClock,
  formatDateTime,
  isSilentAssistantNotice,
  relativeTime,
  sortByTimeAsc,
  truncate,
} from '../util';

export interface AssistantChatProps {
  project: ProjectCard;
  conversations: Conversation[];
  members: Member[];
  decisions: Decision[];
  artifacts: Artifact[];
  messages: Message[];
  queuedMessages: Message[];
  messagesHasMore: boolean;
  onLoadOlderMessages: () => Promise<void>;
  chainNotice: EventItem | null;
  onRefetch: () => Promise<void>;
  onOpenArtifact: (artifactId: string) => void;
  liveActive: boolean;
  onOpenDecisions: () => void;
  latestDelivery?: Message | null;
  onOpenAcceptance: () => void;
}

const MEMBER_REPORT_KIND: Record<string, string> = {
  progress: '进展汇报',
  report: '阶段报告',
  delivery: '交付说明',
};

const SUGGESTIONS = [
  '请汇报当前进展和下一步计划',
  '目前有哪些需要我拍板的事项？',
  '请总结一下已经产出的成果',
];

const NEAR_BOTTOM_PX = 120;

function preferredScrollBehavior(): ScrollBehavior {
  try {
    return window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth';
  } catch {
    return 'smooth';
  }
}

export function AssistantChat({
  project,
  conversations,
  members,
  decisions,
  artifacts,
  messages,
  queuedMessages,
  messagesHasMore,
  onLoadOlderMessages,
  chainNotice,
  onRefetch,
  onOpenArtifact,
  liveActive,
  onOpenDecisions,
  latestDelivery,
  onOpenAcceptance,
}: AssistantChatProps) {
  const archived = project.status === 'archived' || project.display_status === 'archived';
  const paused = project.status === 'paused' || project.display_status === 'paused';

  const assistantConv = useMemo(() => conversations.find((c) => c.kind === 'assistant'), [conversations]);
  const assistantMember = useMemo(() => members.find((m) => m.kind === 'assistant'), [members]);
  const assistantName = assistantMember?.name || project.assistant_name || '团队助理';

  const { chatMessages, memberReports } = useMemo(() => {
    if (!assistantConv) return { chatMessages: [] as Message[], memberReports: [] as Message[] };
    const visible: Message[] = [];
    const reports: Message[] = [];
    for (const m of messages) {
      if (String(m.conversation_id) !== String(assistantConv.id)) continue;
      const fromAssistant = assistantMember
        ? String(m.sender_member_id || '') === String(assistantMember.id)
        : m.sender_type === 'member' && m.sender_name === assistantName;
      const kind = m.kind || 'chat';
      const refs = m.refs && typeof m.refs === 'object' ? (m.refs as Record<string, unknown>) : null;
      const isDecision = kind === 'decision' || kind === 'approval' || Boolean(refs?.decision_id);
      // 其他成员发到助理会话的进展/报告/交付/聊天消息，若不涉及拍板，统一折叠到独立面板，
      // 避免淹没用户与助理的主对话；需要用户拍板的决策卡片仍保留在主对话中。
      if (!fromAssistant && m.sender_type === 'member' && m.sender_member_id && !isDecision) {
        reports.push(m);
        continue;
      }
      if (fromAssistant) {
        // 历史存量占位话术（内部进展已归档/本轮无需你操作等）不再展示给用户；
        // 仅过滤助理纯聊天消息，带决策/产物的消息始终保留。
        if (kind !== 'chat') {
          visible.push(m);
          continue;
        }
        const artifactIds = artifactIdsFromRefs(refs);
        if (refs?.decision_id || refs?.artifact_id || artifactIds.length > 0) {
          visible.push(m);
          continue;
        }
        if (isSilentAssistantNotice(m.content)) continue;
      }
      visible.push(m);
    }
    return {
      chatMessages: sortByTimeAsc(visible, (m) => m.created_at),
      memberReports: sortByTimeAsc(reports, (m) => m.created_at),
    };
  }, [assistantConv, assistantMember, assistantName, messages]);

  const accepted = Boolean(project.accepted_at);
  const deliveryActive = accepted || Boolean(project.delivery_submitted);
  const deliveryArtifactIds = useMemo(
    () => artifactIdsFromRefs(latestDelivery?.refs),
    [latestDelivery],
  );

  const openDecisionCount = useMemo(() => {
    const fromList = decisions.filter((d) => d.status !== 'resolved').length;
    return fromList || numOrZero(project.open_decisions);
  }, [decisions, project.open_decisions]);

  const workingMembers = useMemo(() => members.filter((m) => m.status === 'working'), [members]);
  const quotaWaitMembers = useMemo(() => members.filter((m) => Boolean(m.quota_wait)), [members]);
  const pendingInbox = numOrZero(project.pending_inbox);
  // 等待额度恢复的排队事项不是“正在处理”，避免同时出现处理中动画与额度等待提示。
  const showWorking =
    workingMembers.length > 0 || (pendingInbox > 0 && quotaWaitMembers.length === 0) || liveActive;

  const [text, setText] = useState('');
  const [sending, setSending] = useState(false);
  const [continueSending, setContinueSending] = useState(false);
  const [quotaRetrying, setQuotaRetrying] = useState<Record<string, boolean | undefined>>({});
  const [error, setError] = useState<string | null>(null);
  const [expandedMessages, setExpandedMessages] = useState<Set<string>>(() => new Set());
  const [showNewMessages, setShowNewMessages] = useState(false);
  const [showReports, setShowReports] = useState(false);
  const scrollRef = useRef<HTMLDivElement>(null);
  const taRef = useRef<HTMLTextAreaElement>(null);
  const didInitialScroll = useRef(false);
  const nearBottomRef = useRef(true);
  const followingBottomRef = useRef(false);
  const followTimerRef = useRef<number | null>(null);
  const prevLastIdRef = useRef('');
  const prevCountRef = useRef(0);
  const prevFirstIdRef = useRef('');
  const prependAnchorRef = useRef<{ scrollHeight: number; scrollTop: number } | null>(null);

  const displayMessages = useMemo(
    () => [...chatMessages, ...queuedMessages],
    [chatMessages, queuedMessages],
  );
  const queuedIds = useMemo(
    () => new Set(queuedMessages.map((m) => String(m.id))),
    [queuedMessages],
  );
  const lastId = displayMessages.length > 0 ? displayMessages[displayMessages.length - 1].id : '';
  const firstId = displayMessages.length > 0 ? displayMessages[0].id : '';
  const convId = assistantConv?.id || '';
  const hasMessages = displayMessages.length > 0;

  const handleLoadOlder = useCallback(async () => {
    const el = scrollRef.current;
    if (el) {
      prependAnchorRef.current = { scrollHeight: el.scrollHeight, scrollTop: el.scrollTop };
    }
    try {
      await onLoadOlderMessages();
    } catch {
      prependAnchorRef.current = null;
    }
  }, [onLoadOlderMessages]);

  const voice = useVoiceInput({
    lang: 'zh-CN',
    value: text,
    onValueChange: setText,
    disabled: sending || archived,
  });
  const isRecording = voice.isRecording;

  const distanceToBottom = (el: HTMLElement) => el.scrollHeight - el.scrollTop - el.clientHeight;

  const toggleExpanded = useCallback((messageId: string, next: boolean) => {
    setExpandedMessages((prev) => {
      if (prev.has(messageId) === next) return prev;
      const copy = new Set(prev);
      if (next) copy.add(messageId);
      else copy.delete(messageId);
      return copy;
    });
  }, []);

  const scrollToBottom = useCallback((behavior: ScrollBehavior) => {
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTo({ top: el.scrollHeight, behavior });
    nearBottomRef.current = true;
    followingBottomRef.current = true;
    if (followTimerRef.current !== null) window.clearTimeout(followTimerRef.current);
    followTimerRef.current = window.setTimeout(() => {
      followingBottomRef.current = false;
      followTimerRef.current = null;
    }, 700);
    setShowNewMessages(false);
  }, []);

  const onMessagesScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    const near = distanceToBottom(el) <= NEAR_BOTTOM_PX;
    nearBottomRef.current = near;
    if (near) {
      followingBottomRef.current = false;
      setShowNewMessages(false);
    }
  };

  // 切换会话：回到默认折叠与初始贴底，不显示新消息提示
  useEffect(() => {
    didInitialScroll.current = false;
    nearBottomRef.current = true;
    followingBottomRef.current = false;
    if (followTimerRef.current !== null) {
      window.clearTimeout(followTimerRef.current);
      followTimerRef.current = null;
    }
    prevLastIdRef.current = '';
    prevCountRef.current = 0;
    prevFirstIdRef.current = '';
    prependAnchorRef.current = null;
    setShowNewMessages(false);
    setShowReports(false);
  }, [convId]);

  useEffect(() => {
    return () => {
      if (followTimerRef.current !== null) window.clearTimeout(followTimerRef.current);
    };
  }, []);

  // 高度变化（展开/收起长消息、拖动改宽、容器高度变化）时重新计算距底距离，避免 nearBottomRef 过期
  useEffect(() => {
    const el = scrollRef.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const recompute = () => {
      if (followingBottomRef.current) return;
      const near = distanceToBottom(el) <= NEAR_BOTTOM_PX;
      nearBottomRef.current = near;
      if (near) setShowNewMessages(false);
    };
    const ro = new ResizeObserver(recompute);
    ro.observe(el);
    const list = el.querySelector('.msg-list');
    if (list) ro.observe(list);
    return () => ro.disconnect();
  }, [convId, hasMessages]);

  // 新消息跟随：按当前 DOM 重新计算距底距离（扣除刚追加的新消息高度，得到用户阅读位置）；
  // 距底 ≤120px 自动滚底；向上阅读时只显示「有新消息 ↓」，不强行拉底。
  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const prevLastId = prevLastIdRef.current;
    const prevFirstId = prevFirstIdRef.current;
    const prevCount = prevCountRef.current;
    prevLastIdRef.current = lastId;
    prevFirstIdRef.current = firstId;
    prevCountRef.current = displayMessages.length;
    if (!didInitialScroll.current) {
      didInitialScroll.current = true;
      el.scrollTop = el.scrollHeight;
      nearBottomRef.current = true;
      followingBottomRef.current = false;
      prependAnchorRef.current = null;
      setShowNewMessages(false);
      return;
    }
    // 加载更早消息：头部消息变化而尾部未变，不触发“有新消息”跟随，保持当前阅读位置。
    if (prevFirstId && firstId !== prevFirstId && lastId === prevLastId) {
      const anchor = prependAnchorRef.current;
      prependAnchorRef.current = null;
      if (anchor) {
        el.scrollTop = anchor.scrollTop + (el.scrollHeight - anchor.scrollHeight);
      }
      return;
    }
    prependAnchorRef.current = null;
    const addedCount = Math.max(0, displayMessages.length - prevCount);
    const hasNewMessage = lastId !== prevLastId || displayMessages.length > prevCount;
    if (hasNewMessage) {
      let addedHeight = 0;
      if (addedCount > 0) {
        const list = el.querySelector('.msg-list');
        const children = list ? Array.from(list.children) : [];
        for (let i = Math.max(0, children.length - addedCount); i < children.length; i += 1) {
          const node = children[i] as HTMLElement;
          addedHeight += node.getBoundingClientRect().height;
        }
      }
      nearBottomRef.current = el.scrollHeight - addedHeight - el.scrollTop - el.clientHeight <= NEAR_BOTTOM_PX;
    } else {
      nearBottomRef.current = distanceToBottom(el) <= NEAR_BOTTOM_PX;
    }
    if (nearBottomRef.current) {
      scrollToBottom(preferredScrollBehavior());
    } else if (hasNewMessage) {
      setShowNewMessages(true);
    }
  }, [convId, lastId, firstId, displayMessages.length, scrollToBottom]);

  // 成员处理中状态出现/消失时，仅在用户本来就靠近底部时跟随
  useEffect(() => {
    if (!didInitialScroll.current || !nearBottomRef.current) return;
    scrollToBottom(preferredScrollBehavior());
  }, [showWorking, scrollToBottom]);

  // 自适应输入框高度
  useEffect(() => {
    const ta = taRef.current;
    if (!ta) return;
    ta.style.height = 'auto';
    ta.style.height = `${Math.min(ta.scrollHeight, 150)}px`;
  }, [text]);

  useEffect(() => {
    if (error) setError(null);
    // 仅在切换会话时清空旧错误
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [convId]);

  const send = async () => {
    const content = text.trim();
    if (!content || sending || archived || isRecording) return;
    setSending(true);
    setError(null);
    try {
      await api.post(`/projects/${encodeURIComponent(project.id)}/messages`, { content });
      setText('');
      voice.clearVoiceFeedback();
      nearBottomRef.current = true;
      setShowNewMessages(false);
      await onRefetch();
      scrollToBottom(preferredScrollBehavior());
      window.setTimeout(() => taRef.current?.focus(), 30);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSending(false);
    }
  };

  const continueWork = async () => {
    if (continueSending || archived || paused) return;
    setContinueSending(true);
    setError(null);
    try {
      await api.post(`/projects/${encodeURIComponent(project.id)}/messages`, {
        content: '继续推进当前项目：请查看当前计划和最近进展，继续完成未完成的工作。',
      });
      await onRefetch();
      nearBottomRef.current = true;
      scrollToBottom(preferredScrollBehavior());
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setContinueSending(false);
    }
  };

  const retryQuota = async (memberId: string) => {
    if (quotaRetrying[memberId] || archived || paused) return;
    setQuotaRetrying((prev) => ({ ...prev, [memberId]: true }));
    setError(null);
    try {
      await api.post(
        `/projects/${encodeURIComponent(project.id)}/members/${encodeURIComponent(memberId)}/quota-retry`,
      );
      await onRefetch();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setQuotaRetrying((prev) => ({ ...prev, [memberId]: undefined }));
    }
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (voice.handleKeyDown(e)) return;
    if (e.key === 'Enter' && !e.shiftKey) {
      if (e.nativeEvent.isComposing) return;
      e.preventDefault();
      void send();
    }
  };

  return (
    <section className="chat-card" aria-label="与团队助理的对话">
      <header className="chat-head">
        <div className="chat-head-left">
          <Avatar name={assistantName} size={38} assistant />
          <div className="chat-head-text">
            <h2 className="chat-title">与{assistantName}的对话</h2>
            <p className="chat-subtitle">团队助理 · 交代目标、调整方向；成员汇报已折叠，随时可展开</p>
          </div>
        </div>
        <div className="chat-head-right">
          {openDecisionCount > 0 ? (
            <button type="button" className="pending-pill" onClick={onOpenDecisions} title="查看需要你拍板的事项">
              <span className="pending-dot" />
              {openDecisionCount} 项待你决定
              <Icon name="chevron-right" size={13} />
            </button>
          ) : (
            <span className="live-pill" title="SSE 实时同步与自动刷新已开启">
              <span className="live-dot" />
              实时同步中
            </span>
          )}
        </div>
      </header>

      {deliveryActive && latestDelivery ? (
        <div className={cx('chat-delivery-banner', accepted && 'is-accepted')} role="status">
          <span className="chat-delivery-icon" aria-hidden="true">
            <Icon name="box" size={17} />
          </span>
          <div className="chat-delivery-main">
            <div className="chat-delivery-title-row">
              <span className="chat-delivery-title">{accepted ? '项目已验收' : '最终交付已就绪'}</span>
              <Chip tone={accepted ? 'ok' : 'violet'} dot>
                {accepted ? '已验收' : '待你验收'}
              </Chip>
            </div>
            <div className="chat-delivery-sub" title={formatDateTime(latestDelivery.created_at)}>
              {latestDelivery.title || '交付说明'} · {latestDelivery.sender_name || '团队'} ·{' '}
              {relativeTime(latestDelivery.created_at)}
            </div>
            {deliveryArtifactIds.length > 0 ? (
              <ArtifactChips ids={deliveryArtifactIds} artifacts={artifacts} onOpenArtifact={onOpenArtifact} />
            ) : null}
          </div>
          <button type="button" className="btn btn-primary btn-sm chat-delivery-action" onClick={onOpenAcceptance}>
            <Icon name="check-circle" size={14} />
            {accepted ? '查看验收' : '查看并验收'}
          </button>
        </div>
      ) : null}

      {memberReports.length > 0 ? (
        <div className="member-report-strip">
          <button
            type="button"
            className="member-report-toggle"
            onClick={() => setShowReports((v) => !v)}
            aria-expanded={showReports}
            aria-controls="chat-member-reports"
          >
            <span className="member-report-toggle-main">
              <Icon name="file-text" size={13} />
              已折叠 {memberReports.length} 条成员进展与汇报
            </span>
            <span className="member-report-toggle-action">
              {showReports ? '收起' : '展开查看'}
              <Icon name={showReports ? 'chevron-up' : 'chevron-down'} size={12} />
            </span>
          </button>
          {showReports ? (
            <div className="member-report-panel" id="chat-member-reports">
              {memberReports.map((m) => {
                const kind = m.kind || 'report';
                const ids = artifactIdsFromRefs(m.refs);
                const preview =
                  truncate((m.title || m.content || '').replace(/\s+/g, ' ').trim(), 90) || '无标题汇报';
                return (
                  <details key={m.id} className={cx('member-report-item', `report-${kind}`)}>
                    <summary>
                      <span className="member-report-kind">{MEMBER_REPORT_KIND[kind] || '成员汇报'}</span>
                      <span className="member-report-sender">{m.sender_name || '团队成员'}</span>
                      <span className="member-report-title" title={preview}>
                        {preview}
                      </span>
                      <span className="member-report-time" title={formatDateTime(m.created_at)}>
                        {relativeTime(m.created_at)}
                      </span>
                    </summary>
                    <div className="member-report-body">
                      {m.title ? <div className="member-report-body-title">{m.title}</div> : null}
                      {m.content ? <Markdown text={m.content} projectId={project.id} /> : null}
                      {ids.length > 0 ? (
                        <ArtifactChips ids={ids} artifacts={artifacts} onOpenArtifact={onOpenArtifact} />
                      ) : null}
                    </div>
                  </details>
                );
              })}
            </div>
          ) : null}
        </div>
      ) : null}

      <div className="chat-messages-shell">
        <div className="chat-messages" ref={scrollRef} onScroll={onMessagesScroll}>
          {displayMessages.length === 0 ? (
            <div className="chat-empty">
              <EmptyState
                icon="message"
                title={memberReports.length > 0 ? '暂无助理对话' : '还没有对话'}
                hint={
                  memberReports.length > 0
                    ? `其他成员的进展与汇报已折叠在上方，可展开查看；向${assistantName}发消息后会显示在这里。`
                    : archived
                      ? '这个项目没有留下与团队助理的对话记录。'
                      : `向${assistantName}说明目标、补充约束，或者问问当前进展。助理会把任务分派给合适的角色，并在需要你拍板时回来找你。`
                }
              />
              {messagesHasMore && displayMessages.length === 0 ? (
                <button
                  type="button"
                  className="btn btn-secondary btn-sm chat-empty-load-older"
                  onClick={() => void handleLoadOlder()}
                >
                  加载更早消息
                </button>
              ) : null}
              {!archived ? (
                <div className="chat-suggestions">
                  {SUGGESTIONS.map((s) => (
                    <button
                      key={s}
                      type="button"
                      className="suggestion-chip"
                      onClick={() => {
                        setText(s);
                        taRef.current?.focus();
                      }}
                    >
                      {s}
                    </button>
                  ))}
                </div>
              ) : null}
            </div>
          ) : (
            <div className="msg-list">
              {messagesHasMore ? (
                <div className="msg-load-older">
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm"
                    onClick={() => void handleLoadOlder()}
                  >
                    加载更早消息
                  </button>
                </div>
              ) : null}
              {displayMessages.map((m) => (
                <MessageItem
                  key={m.id}
                  message={m}
                  projectId={project.id}
                  members={members}
                  decisions={decisions}
                  artifacts={artifacts}
                  onOpenArtifact={onOpenArtifact}
                  onRefetch={onRefetch}
                  collapsible
                  queued={queuedIds.has(String(m.id))}
                  expanded={expandedMessages.has(m.id)}
                  onToggleExpanded={toggleExpanded}
                />
              ))}
            </div>
          )}
        </div>
        {showNewMessages ? (
          <button
            type="button"
            className="chat-new-messages"
            aria-live="polite"
            onClick={() => scrollToBottom(preferredScrollBehavior())}
          >
            有新消息 ↓
          </button>
        ) : null}
      </div>

      <footer className="chat-foot">
        {!archived && quotaWaitMembers.length > 0 ? (
          <div className="chat-quota-waits">
            {quotaWaitMembers.map((member) => {
              const wait = member.quota_wait;
              if (!wait) return null;
              const retrying = Boolean(quotaRetrying[member.id]);
              return (
                <div key={member.id} className="chat-chain-notice chat-quota-notice" role="status">
                  <span>
                    {wait.reset_at
                      ? `${member.name} 额度已用完，预计 ${formatClock(wait.reset_at)} 自动继续；等待期间的新消息会排队合并处理。`
                      : `${member.name} 额度已用完，恢复时间未知；排队事项会保持等待，可点击「立即重试」手动继续。`}
                  </span>
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm"
                    disabled={retrying || paused}
                    title={paused ? '项目已暂停，恢复项目后可立即重试' : '不等重置时间，立即放行一轮'}
                    onClick={() => void retryQuota(member.id)}
                  >
                    {retrying ? <Spinner size={13} /> : <Icon name="refresh" size={13} />} 立即重试
                  </button>
                </div>
              );
            })}
          </div>
        ) : null}
        {chainNotice && !archived && !paused && !showWorking && !continueSending ? (
          <div className="chat-chain-notice" role="status">
            <span>自动协作已达本次任务轮次上限，已暂停自动继续。</span>
            <button type="button" className="btn btn-secondary btn-sm" onClick={() => void continueWork()}>
              <Icon name="refresh" size={13} /> 继续推进
            </button>
          </div>
        ) : null}
        {showWorking && !archived ? (
          <div className="chat-working" role="status" aria-live="polite">
            <span className="typing-dots" aria-hidden="true">
              <i />
              <i />
              <i />
            </span>
            <span className="chat-working-text">
              {workingMembers.length > 0
                ? `${workingMembers.map((m) => m.name).slice(0, 3).join('、')} 正在处理…`
                : '成员正在处理…'}
            </span>
            {pendingInbox > 0 ? <span className="chat-working-sub">待处理 {pendingInbox} 项</span> : null}
          </div>
        ) : null}

        {error ? (
          <div className="inline-error chat-error" role="alert">
            <Icon name="alert" size={15} />
            <span>{error}</span>
          </div>
        ) : null}

        {archived ? (
          <div className="chat-archived-note">
            <Icon name="archive" size={16} />
            项目已归档，对话与空间内容为只读状态。如需继续推进，可点击顶部「恢复项目」。
          </div>
        ) : (
          <>
            <div className={cx('chat-composer', sending && 'is-sending', isRecording && 'is-listening')}>
              <VoiceMicButton voice={voice} />
              <textarea
                ref={taRef}
                className={cx('chat-input', isRecording && 'voice-input-listening')}
                rows={1}
                placeholder={
                  isRecording
                    ? voice.isStarting
                      ? '正在开启麦克风…'
                      : voice.isProcessing
                        ? '正在识别…'
                        : '正在聆听… 松开结束'
                    : paused
                      ? '项目已暂停，你仍可以留言，团队将在继续后处理…'
                      : `给${assistantName}发消息（单击可直接打字；按住约 0.3 秒说话，松开即停）`
                }
                value={text}
                {...voice.inputProps}
                onChange={(e) => setText(e.target.value)}
                onKeyDown={onKeyDown}
                disabled={sending}
                readOnly={isRecording}
                aria-label="发送给团队助理的消息"
              />
              <button
                type="button"
                className="btn btn-primary chat-send"
                onClick={() => void send()}
                disabled={sending || isRecording || !text.trim()}
              >
                {sending ? <Spinner size={14} /> : <Icon name="send" size={15} />}
                发送
              </button>
            </div>
            <VoiceFeedback
              voice={voice}
              transcribedText="语音已转写并填入输入框，可继续编辑；点击发送后才会发给团队助理。"
            />
            <div className="chat-hint-row">
              <span>
                {paused
                  ? '项目当前已暂停，助理可能不会立即响应；点击顶部「继续」恢复运行。'
                  : '你的消息会直接发送给团队助理，不会打断正在执行的成员；单击输入框可打字，按住约 0.3 秒说话、松开即停。'}
              </span>
              <span className="chat-kbd">Enter 发送 · Shift + Enter 换行</span>
            </div>
          </>
        )}
      </footer>
    </section>
  );
}
