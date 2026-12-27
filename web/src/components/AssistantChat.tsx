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
import { MessageItem } from './MessageItem';
import { Avatar, EmptyState, Spinner, numOrZero } from './ui';
import { Icon } from './Icon';
import { VoiceFeedback, VoiceMicButton } from './VoiceInput';
import { useVoiceInput } from '../hooks/useVoiceInput';
import { cx, isSilentAssistantNotice, sortByTimeAsc } from '../util';

export interface AssistantChatProps {
  project: ProjectCard;
  conversations: Conversation[];
  members: Member[];
  decisions: Decision[];
  artifacts: Artifact[];
  messages: Message[];
  messagesHasMore: boolean;
  onLoadOlderMessages: () => Promise<void>;
  chainNotice: EventItem | null;
  onRefetch: () => Promise<void>;
  onOpenArtifact: (artifactId: string) => void;
  liveActive: boolean;
  onOpenDecisions: () => void;
}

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
  messagesHasMore,
  onLoadOlderMessages,
  chainNotice,
  onRefetch,
  onOpenArtifact,
  liveActive,
  onOpenDecisions,
}: AssistantChatProps) {
  const archived = project.status === 'archived' || project.display_status === 'archived';
  const paused = project.status === 'paused' || project.display_status === 'paused';

  const assistantConv = useMemo(() => conversations.find((c) => c.kind === 'assistant'), [conversations]);
  const assistantMember = useMemo(() => members.find((m) => m.kind === 'assistant'), [members]);
  const assistantName = assistantMember?.name || project.assistant_name || '团队助理';

  const chatMessages = useMemo(() => {
    if (!assistantConv) return [];
    const list = messages.filter((m) => {
      if (String(m.conversation_id) !== String(assistantConv.id)) return false;
      // 历史存量占位话术（内部进展已归档/本轮无需你操作等）不再展示给用户；
      // 仅过滤助理纯聊天消息，带决策/产物的消息始终保留。
      const fromAssistant = assistantMember
        ? String(m.sender_member_id || '') === String(assistantMember.id)
        : m.sender_type === 'member' && m.sender_name === assistantName;
      if (!fromAssistant) return true;
      if ((m.kind || 'chat') !== 'chat') return true;
      const refs = m.refs && typeof m.refs === 'object' ? (m.refs as Record<string, unknown>) : null;
      const artifactIds = Array.isArray(refs?.artifact_ids) ? refs?.artifact_ids : [];
      if (refs?.decision_id || refs?.artifact_id || artifactIds.length > 0) return true;
      return !isSilentAssistantNotice(m.content);
    });
    return sortByTimeAsc(list, (m) => m.created_at);
  }, [assistantConv, assistantMember, assistantName, messages]);

  const openDecisionCount = useMemo(() => {
    const fromList = decisions.filter((d) => d.status !== 'resolved').length;
    return fromList || numOrZero(project.open_decisions);
  }, [decisions, project.open_decisions]);

  const workingMembers = useMemo(() => members.filter((m) => m.status === 'working'), [members]);
  const pendingInbox = numOrZero(project.pending_inbox);
  const showWorking = workingMembers.length > 0 || pendingInbox > 0 || liveActive;

  const [text, setText] = useState('');
  const [sending, setSending] = useState(false);
  const [continueSending, setContinueSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [expandedMessages, setExpandedMessages] = useState<Set<string>>(() => new Set());
  const [showNewMessages, setShowNewMessages] = useState(false);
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

  const lastId = chatMessages.length > 0 ? chatMessages[chatMessages.length - 1].id : '';
  const firstId = chatMessages.length > 0 ? chatMessages[0].id : '';
  const convId = assistantConv?.id || '';
  const hasMessages = chatMessages.length > 0;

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
    prevCountRef.current = chatMessages.length;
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
    const addedCount = Math.max(0, chatMessages.length - prevCount);
    const hasNewMessage = lastId !== prevLastId || chatMessages.length > prevCount;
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
  }, [convId, lastId, firstId, chatMessages.length, scrollToBottom]);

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
            <p className="chat-subtitle">团队助理 · 交代目标、调整方向，或静候团队进展汇报</p>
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

      <div className="chat-messages-shell">
        <div className="chat-messages" ref={scrollRef} onScroll={onMessagesScroll}>
          {chatMessages.length === 0 ? (
            <div className="chat-empty">
              <EmptyState
                icon="message"
                title="还没有对话"
                hint={
                  archived
                    ? '这个项目没有留下与团队助理的对话记录。'
                    : `向${assistantName}说明目标、补充约束，或者问问当前进展。助理会把任务分派给合适的角色，并在需要你拍板时回来找你。`
                }
              />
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
              {chatMessages.map((m) => (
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
