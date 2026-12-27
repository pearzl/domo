import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { FormEvent, KeyboardEvent } from 'react';
import type { Artifact, Conversation, Decision, Member, Message, MessagesPage } from '../types';
import { api, errorMessage } from '../api';
import { useToast } from './Toast';
import { Modal } from './Modal';
import { MessageItem } from './MessageItem';
import { EmptyState, ErrorBanner, Spinner } from './ui';
import { Icon } from './Icon';
import { VoiceFeedback, VoiceMicButton } from './VoiceInput';
import { useVoiceInput } from '../hooks/useVoiceInput';
import { cx, formatDateTime, relativeTime, sortByTimeAsc } from '../util';

export interface DiscussionsTabProps {
  projectId: string;
  conversations: Conversation[];
  members: Member[];
  artifacts: Artifact[];
  decisions: Decision[];
  archived: boolean;
  messageRevision: number;
  onRefetch: () => void | Promise<void>;
  onOpenArtifact: (artifactId: string) => void;
}

function mergeMessages(existing: Message[], incoming: Message[]): Message[] {
  const map = new Map<string, Message>();
  for (const m of existing) map.set(m.id, m);
  for (const m of incoming) map.set(m.id, m);
  return [...map.values()].sort((a, b) => {
    const ta = a.created_at || '';
    const tb = b.created_at || '';
    if (ta !== tb) return ta < tb ? -1 : 1;
    return String(a.id) < String(b.id) ? -1 : String(a.id) > String(b.id) ? 1 : 0;
  });
}

function convTitle(c: Conversation, members: Member[]): string {
  if (c.kind === 'dm') {
    const a = members.find((m) => String(m.id) === String(c.member_a_id));
    const b = members.find((m) => String(m.id) === String(c.member_b_id));
    const parts = [a?.name, b?.name].filter(Boolean) as string[];
    if (parts.length > 0) return parts.join(' ↔ ');
    return c.title || '成员私聊';
  }
  return c.title || (c.kind === 'channel' ? '团队频道' : c.kind === 'thread' ? '未命名话题' : '对话');
}

function convIcon(c: Conversation): string {
  if (c.kind === 'thread') return 'message';
  if (c.kind === 'dm') return 'user';
  return 'hash';
}

const KIND_LABEL: Record<string, string> = {
  channel: '团队频道',
  thread: '话题',
  dm: '私聊',
};

export function DiscussionsTab({
  projectId,
  conversations,
  members,
  artifacts,
  decisions,
  archived,
  messageRevision,
  onRefetch,
  onOpenArtifact,
}: DiscussionsTabProps) {
  const toast = useToast();
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [threadOpen, setThreadOpen] = useState(false);

  const groups = useMemo(() => {
    const visible = conversations.filter((c) => c.kind !== 'assistant');
    const channels = visible.filter((c) => c.kind === 'channel');
    const threads = visible.filter((c) => c.kind === 'thread');
    const dms = visible.filter((c) => c.kind === 'dm');
    const others = visible.filter((c) => !['channel', 'thread', 'dm'].includes(c.kind));
    return { channels, threads, dms: [...dms, ...others], ordered: [...channels, ...threads, ...dms, ...others] };
  }, [conversations]);

  const active = groups.ordered.find((c) => c.id === selectedId) || groups.ordered[0] || null;

  const renderItem = (c: Conversation, threaded?: boolean) => {
    const title = convTitle(c, members);
    const count = c.message_count ?? 0;
    return (
      <button
        key={c.id}
        type="button"
        className={cx('conv-item', active?.id === c.id && 'is-active', threaded && 'is-thread')}
        onClick={() => setSelectedId(c.id)}
        title={title}
      >
        <Icon name={convIcon(c)} size={14} />
        <span className="conv-item-title">{title}</span>
        {count > 0 ? <span className="conv-item-count">{count}</span> : null}
      </button>
    );
  };

  return (
    <div className="discussions-tab">
      <aside className="conv-list" aria-label="会话列表">
        <div className="conv-list-head">
          <span className="conv-list-title">讨论空间</span>
          <button
            type="button"
            className="icon-btn icon-btn-sm icon-btn-primary"
            onClick={() => setThreadOpen(true)}
            title="开启新话题"
            aria-label="开启新话题"
          >
            <Icon name="plus" size={15} />
          </button>
        </div>
        <div className="conv-list-scroll">
          {groups.ordered.length === 0 ? (
            <div className="conv-list-empty">暂无频道或话题</div>
          ) : (
            <>
              {groups.channels.length > 0 ? (
                <div className="conv-group">
                  <div className="conv-group-label">频道</div>
                  {groups.channels.map((c) => renderItem(c))}
                </div>
              ) : null}
              {groups.threads.length > 0 ? (
                <div className="conv-group">
                  <div className="conv-group-label">话题</div>
                  {groups.threads.map((c) => renderItem(c, true))}
                </div>
              ) : null}
              {groups.dms.length > 0 ? (
                <div className="conv-group">
                  <div className="conv-group-label">私聊（可审计）</div>
                  {groups.dms.map((c) => renderItem(c))}
                </div>
              ) : null}
            </>
          )}
        </div>
        <div className="conv-list-foot">
          <button type="button" className="btn btn-secondary btn-sm conv-new-thread" onClick={() => setThreadOpen(true)}>
            <Icon name="message-plus" size={14} />
            开启新话题
          </button>
        </div>
      </aside>

      <div className="conv-main">
        {active ? (
          <ConversationViewer
            key={active.id}
            projectId={projectId}
            conversation={active}
            title={convTitle(active, members)}
            messageRevision={messageRevision}
            members={members}
            artifacts={artifacts}
            decisions={decisions}
            archived={archived}
            onRefetch={onRefetch}
            onOpenArtifact={onOpenArtifact}
          />
        ) : (
          <div className="conv-main-empty">
            <EmptyState
              icon="message"
              title="还没有讨论"
              hint="项目创建后会自动生成团队频道。也可以点击「开启新话题」发起一次讨论。"
            />
          </div>
        )}
      </div>

      {threadOpen ? (
        <NewThreadModal
          projectId={projectId}
          members={members}
          onClose={() => setThreadOpen(false)}
          onCreated={async (convId) => {
            setThreadOpen(false);
            toast('话题已开启');
            if (convId) setSelectedId(convId);
            await onRefetch();
          }}
        />
      ) : null}
    </div>
  );
}

/* ------------------------------- 会话查看与发言 ------------------------------- */

interface ConversationViewerProps {
  projectId: string;
  conversation: Conversation;
  title: string;
  messageRevision: number;
  members: Member[];
  artifacts: Artifact[];
  decisions: Decision[];
  archived: boolean;
  onRefetch: () => void | Promise<void>;
  onOpenArtifact: (artifactId: string) => void;
}

function ConversationViewer({
  projectId,
  conversation,
  title,
  messageRevision,
  members,
  artifacts,
  decisions,
  archived,
  onRefetch,
  onOpenArtifact,
}: ConversationViewerProps) {
  const [msgs, setMsgs] = useState<Message[]>([]);
  const [hasMore, setHasMore] = useState(false);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const msgsRef = useRef<Message[]>([]);
  msgsRef.current = msgs;
  const latestRequestRef = useRef(0);
  const scrollRef = useRef<HTMLDivElement>(null);
  const taRef = useRef<HTMLTextAreaElement>(null);
  const didScroll = useRef(false);
  const prevFirstIdRef = useRef('');
  const prevLastIdRef = useRef('');
  const prependAnchorRef = useRef<{ scrollHeight: number; scrollTop: number } | null>(null);

  const loadLatest = useCallback(async (): Promise<void> => {
    const seq = ++latestRequestRef.current;
    const wasEmpty = msgsRef.current.length === 0;
    const page = await api.get<MessagesPage>(
      `/projects/${encodeURIComponent(projectId)}/messages?conversation_id=${encodeURIComponent(
        conversation.id,
      )}&limit=50`,
    );
    if (seq !== latestRequestRef.current) return;
    const incoming = Array.isArray(page?.messages) ? page.messages : [];
    setMsgs((prev) => mergeMessages(prev, incoming));
    if (wasEmpty) setHasMore(Boolean(page?.has_more));
  }, [conversation.id, projectId]);

  const loadOlder = useCallback(async () => {
    if (!hasMore || loadingOlder) return;
    const oldest = msgsRef.current[0];
    if (!oldest) return;
    const el = scrollRef.current;
    const anchor = el ? { scrollHeight: el.scrollHeight, scrollTop: el.scrollTop } : null;
    setLoadingOlder(true);
    try {
      const page = await api.get<MessagesPage>(
        `/projects/${encodeURIComponent(projectId)}/messages?conversation_id=${encodeURIComponent(
          conversation.id,
        )}&before=${encodeURIComponent(oldest.id)}&limit=50`,
      );
      const incoming = Array.isArray(page?.messages) ? page.messages : [];
      prependAnchorRef.current = anchor;
      setMsgs((prev) => mergeMessages(incoming, prev));
      setHasMore(Boolean(page?.has_more));
    } finally {
      setLoadingOlder(false);
    }
  }, [conversation.id, hasMore, loadingOlder, projectId]);

  useEffect(() => {
    void loadLatest().catch(() => undefined);
  }, [loadLatest, messageRevision]);

  const [text, setText] = useState('');
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const voice = useVoiceInput({
    lang: 'zh-CN',
    value: text,
    onValueChange: setText,
    disabled: sending || archived,
  });
  const isRecording = voice.isRecording;

  const lastId = msgs.length > 0 ? msgs[msgs.length - 1].id : '';
  const firstId = msgs.length > 0 ? msgs[0].id : '';
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const prevLast = prevLastIdRef.current;
    const prevFirst = prevFirstIdRef.current;
    prevLastIdRef.current = lastId;
    prevFirstIdRef.current = firstId;
    if (!didScroll.current) {
      el.scrollTop = el.scrollHeight;
      didScroll.current = true;
      prependAnchorRef.current = null;
      return;
    }
    if (prevFirst && firstId !== prevFirst && lastId === prevLast) {
      const anchor = prependAnchorRef.current;
      prependAnchorRef.current = null;
      if (anchor) el.scrollTop = anchor.scrollTop + (el.scrollHeight - anchor.scrollHeight);
      return;
    }
    prependAnchorRef.current = null;
    el.scrollTo({ top: el.scrollHeight, behavior: 'smooth' });
  }, [lastId, firstId, msgs.length]);

  const mentioned = useMemo(
    () => members.filter((m) => m.name && text.includes(`@${m.name}`)).map((m) => m.name),
    [text, members],
  );

  const addMention = (name: string) => {
    setText((prev) => {
      if (prev.includes(`@${name}`)) return prev;
      const sep = prev && !/\s$/.test(prev) ? ' ' : '';
      return `${prev}${sep}@${name} `;
    });
    window.setTimeout(() => taRef.current?.focus(), 0);
  };

  const send = async () => {
    const content = text.trim();
    if (!content || sending || archived || isRecording) return;
    setSending(true);
    setError(null);
    try {
      const body: Record<string, unknown> = { content };
      if (mentioned.length > 0) body.mentions = mentioned;
      await api.post(
        `/projects/${encodeURIComponent(projectId)}/conversations/${encodeURIComponent(conversation.id)}/messages`,
        body,
      );
      setText('');
      voice.clearVoiceFeedback();
      await loadLatest().catch(() => undefined);
      await onRefetch();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSending(false);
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

  const kindLabel = KIND_LABEL[conversation.kind] || '讨论';
  const lastTime = conversation.updated_at || conversation.created_at;

  return (
    <>
      <div className="conv-head">
        <div className="conv-head-main">
          <span className={cx('conv-kind-badge', `kind-${conversation.kind}`)}>
            <Icon name={convIcon(conversation)} size={13} />
            {kindLabel}
          </span>
          <h4 className="conv-title" title={title}>
            {title}
          </h4>
        </div>
        <span className="conv-updated" title={formatDateTime(lastTime)}>
          {relativeTime(lastTime)}
        </span>
      </div>

      <div className="conv-messages" ref={scrollRef}>
        {msgs.length === 0 ? (
          <div className="conv-empty">
            <EmptyState
              compact
              icon={convIcon(conversation)}
              title={conversation.kind === 'thread' ? '这个话题还没有消息' : '这里还没有讨论'}
              hint={archived ? '项目已归档。' : '在下方发言，或用 @ 提及成员来推动讨论。'}
            />
          </div>
        ) : (
          <div className="msg-list msg-list-compact">
            {hasMore ? (
              <div className="msg-load-older">
                <button
                  type="button"
                  className="btn btn-secondary btn-sm"
                  disabled={loadingOlder}
                  onClick={() => void loadOlder()}
                >
                  {loadingOlder ? '正在加载…' : '加载更早消息'}
                </button>
              </div>
            ) : null}
            {msgs.map((m) => (
              <MessageItem
                key={m.id}
                message={m}
                projectId={projectId}
                members={members}
                decisions={decisions}
                artifacts={artifacts}
                onOpenArtifact={onOpenArtifact}
                onRefetch={onRefetch}
                compact
              />
            ))}
          </div>
        )}
      </div>

      {archived ? (
        <div className="conv-composer is-disabled">
          <Icon name="archive" size={14} /> 项目已归档，讨论记录只读
        </div>
      ) : (
        <div className="conv-composer">
          {members.length > 0 ? (
            <div className="mention-row">
              <span className="mention-label">
                <Icon name="at-sign" size={13} /> 提及
              </span>
              <div className="mention-chips">
                {members.map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    className={cx('mention-chip', mentioned.includes(m.name) && 'is-active')}
                    onClick={() => addMention(m.name)}
                    title={`在消息中提及 ${m.name}`}
                  >
                    {m.name}
                  </button>
                ))}
              </div>
            </div>
          ) : null}
          <div className="conv-input-row">
            <VoiceMicButton voice={voice} />
            <textarea
              ref={taRef}
              className={cx('textarea conv-input', isRecording && 'voice-input-listening')}
              rows={2}
              placeholder={
                isRecording
                  ? voice.isStarting
                    ? '正在开启麦克风…'
                    : voice.isProcessing
                      ? '正在识别…'
                      : '正在聆听… 松开结束'
                  : `在「${title}」中发言…（单击可打字；按住约 0.3 秒说话，松开即停）`
              }
              value={text}
              {...voice.inputProps}
              onChange={(e) => setText(e.target.value)}
              onKeyDown={onKeyDown}
              disabled={sending}
              readOnly={isRecording}
              aria-label="输入讨论消息"
            />
            <button
              type="button"
              className="btn btn-primary conv-send"
              onClick={() => void send()}
              disabled={sending || isRecording || !text.trim()}
            >
              {sending ? <Spinner size={14} /> : <Icon name="send" size={14} />}
              发送
            </button>
          </div>
          <VoiceFeedback
            voice={voice}
            className="is-conv"
            transcribedText="语音已转写并填入输入框，可继续编辑；点击发送后才会发出。"
          />
          {mentioned.length > 0 ? (
            <div className="mention-hint">将提及：{mentioned.map((n) => `@${n}`).join('、')}</div>
          ) : null}
          {error ? (
            <div className="inline-error" role="alert">
              <Icon name="alert" size={14} />
              <span>{error}</span>
            </div>
          ) : null}
        </div>
      )}
    </>
  );
}

/* ------------------------------- 开启新话题 ------------------------------- */

function NewThreadModal({
  projectId,
  members,
  onClose,
  onCreated,
}: {
  projectId: string;
  members: Member[];
  onClose: () => void;
  onCreated: (conversationId?: string) => void | Promise<void>;
}) {
  const [topic, setTopic] = useState('');
  const [content, setContent] = useState('');
  const [mentions, setMentions] = useState<string[]>([]);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const voice = useVoiceInput({
    lang: 'zh-CN',
    value: content,
    onValueChange: setContent,
    disabled: pending,
  });
  const isRecording = voice.isRecording;

  const toggleMention = (name: string) => {
    setMentions((prev) => (prev.includes(name) ? prev.filter((n) => n !== name) : [...prev, name]));
  };

  // 如果正文里手写了 @名字，也一并算作提及
  const effectiveMentions = useMemo(() => {
    const set = new Set(mentions);
    for (const m of members) {
      if (m.name && content.includes(`@${m.name}`)) set.add(m.name);
    }
    return Array.from(set);
  }, [mentions, content, members]);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (pending || isRecording) return;
    if (!topic.trim()) {
      setError('请填写话题名称');
      return;
    }
    setPending(true);
    setError(null);
    try {
      const body: Record<string, unknown> = { topic: topic.trim() };
      if (content.trim()) body.content = content.trim();
      if (effectiveMentions.length > 0) body.mentions = effectiveMentions;
      const res = await api.post<{ conversation?: Conversation; message?: Message }>(
        `/projects/${encodeURIComponent(projectId)}/threads`,
        body,
      );
      await onCreated(res?.conversation?.id);
    } catch (err) {
      setError(errorMessage(err));
      setPending(false);
    }
  };

  return (
    <Modal
      title="开启新话题"
      subtitle="在团队频道下发起一个聚焦的话题，所有成员可见；被提及的成员会收到提醒"
      size="md"
      onClose={() => {
        if (!pending) onClose();
      }}
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={onClose} disabled={pending}>
            取消
          </button>
          <button type="submit" form="new-thread-form" className="btn btn-primary" disabled={pending || isRecording}>
            {pending ? <Spinner size={14} /> : <Icon name="message-plus" size={15} />}
            开启话题
          </button>
        </>
      }
    >
      <form id="new-thread-form" className="form-grid" onSubmit={submit}>
        <div className="field field-full">
          <label htmlFor="thread-topic">话题名称 *</label>
          <input
            id="thread-topic"
            className="input"
            value={topic}
            onChange={(e) => setTopic(e.target.value)}
            placeholder="例如：首页改版的视觉方向讨论"
            data-autofocus
            maxLength={160}
          />
        </div>
        <div className="field field-full">
          <label htmlFor="thread-content">首条消息（可选）</label>
          <div className="conv-input-row">
            <VoiceMicButton voice={voice} />
            <textarea
              id="thread-content"
              className={cx('textarea conv-input', isRecording && 'voice-input-listening')}
              rows={4}
              value={content}
              {...voice.inputProps}
              onChange={(e) => setContent(e.target.value)}
              onKeyDown={(e) => {
                voice.handleKeyDown(e);
              }}
              readOnly={isRecording}
              placeholder={
                isRecording
                  ? voice.isStarting
                    ? '正在开启麦克风…'
                    : voice.isProcessing
                      ? '正在识别…'
                      : '正在聆听… 松开结束'
                  : '说明话题背景、希望谁参与、期望产出什么…（单击可打字；按住约 0.3 秒说话，松开结束）'
              }
            />
          </div>
          <VoiceFeedback
            voice={voice}
            transcribedText="语音已转写并填入输入框，可继续编辑；点击「开启话题」后才会提交。"
          />
        </div>
        {members.length > 0 ? (
          <div className="field field-full">
            <label>提及成员（可选）</label>
            <div className="mention-chips mention-chips-box">
              {members.map((m) => (
                <button
                  key={m.id}
                  type="button"
                  className={cx('mention-chip', effectiveMentions.includes(m.name) && 'is-active')}
                  onClick={() => toggleMention(m.name)}
                >
                  {m.name}
                </button>
              ))}
            </div>
          </div>
        ) : null}
      </form>
      {error ? <ErrorBanner message={error} /> : null}
    </Modal>
  );
}
