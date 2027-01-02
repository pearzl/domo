import { useCallback, useEffect, useRef, useState } from 'react';
import type {
  Member,
  MemberTurn,
  MemberTurnEvent,
  MemberTurnEventsPage,
  MemberTurnsPage,
  TraceStreamUpdate,
} from '../types';
import { api, errorMessage } from '../api';
import { Avatar, Chip, Spinner } from './ui';
import { Icon } from './Icon';
import { Modal } from './Modal';
import { cx, formatClock, formatDateTime, memberStatusMeta, parseTime, relativeTime, truncate } from '../util';

export function traceKindLabel(kind?: string | null): string {
  switch (kind) {
    case 'thought':
      return '思考';
    case 'message':
      return '输出';
    case 'tool_call':
    case 'tool_update':
      return '工具';
    case 'notice':
      return '提示';
    default:
      return '轨迹';
  }
}

function turnStatusMeta(status?: string | null): { label: string; tone: string } {
  switch (status) {
    case 'running':
      return { label: '进行中', tone: 'info' };
    case 'completed':
      return { label: '已完成', tone: 'ok' };
    case 'failed':
      return { label: '失败', tone: 'danger' };
    case 'cancelled':
      return { label: '已取消', tone: 'neutral' };
    case 'quota':
      return { label: '额度中断', tone: 'warn' };
    case 'interrupted':
      return { label: '已中断', tone: 'warn' };
    default:
      return { label: status || '未知', tone: 'neutral' };
  }
}

function toolStatusMeta(status?: string | null): { label: string; tone: string } {
  switch (status) {
    case 'in_progress':
      return { label: '进行中', tone: 'info' };
    case 'pending':
      return { label: '等待中', tone: 'neutral' };
    case 'completed':
      return { label: '已完成', tone: 'ok' };
    case 'failed':
      return { label: '失败', tone: 'danger' };
    default:
      return { label: status || '', tone: 'neutral' };
  }
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

function str(value: unknown): string {
  if (typeof value === 'string') return value;
  if (value == null) return '';
  if (typeof value === 'number' || typeof value === 'boolean') return String(value);
  return '';
}

function mergeEvents(existing: MemberTurnEvent[], incoming: MemberTurnEvent[]): MemberTurnEvent[] {
  const map = new Map<number, MemberTurnEvent>();
  for (const event of existing) map.set(event.id, event);
  for (const event of incoming) map.set(event.id, event);
  return [...map.values()].sort((a, b) => a.seq - b.seq);
}

function compareTurnsAsc(a: MemberTurn, b: MemberTurn): number {
  const ta = parseTime(a.started_at);
  const tb = parseTime(b.started_at);
  if (!Number.isNaN(ta) && !Number.isNaN(tb) && ta !== tb) return ta - tb;
  return String(a.id).localeCompare(String(b.id));
}

function formatDuration(start?: string | null, end?: string | null): string {
  const s = parseTime(start);
  if (Number.isNaN(s)) return '';
  const rawEnd = end ? parseTime(end) : Date.now();
  const e = Number.isNaN(rawEnd) ? Date.now() : rawEnd;
  const ms = Math.max(0, e - s);
  if (ms < 60_000) return `${Math.max(1, Math.round(ms / 1000))} 秒`;
  if (ms < 3_600_000) return `${Math.floor(ms / 60_000)} 分钟`;
  const hours = Math.floor(ms / 3_600_000);
  const minutes = Math.floor((ms % 3_600_000) / 60_000);
  return minutes > 0 ? `${hours} 小时 ${minutes} 分钟` : `${hours} 小时`;
}

function prettyValue(value: unknown): string {
  if (typeof value === 'string') return value;
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return String(value);
  }
}

interface DetailField {
  label: string;
  value: string;
}

function toolDetailFields(payload: Record<string, unknown>): DetailField[] {
  const fields: DetailField[] = [];
  const push = (label: string, value: unknown) => {
    if (value == null) return;
    if (typeof value === 'string' && !value.trim()) return;
    if (Array.isArray(value) && value.length === 0) return;
    fields.push({ label, value: prettyValue(value) });
  };
  if (payload.name) push('工具名称', payload.name);
  if (payload.kind) push('类型', payload.kind);
  push('输入', payload.raw_input);
  push('输出', payload.raw_output);
  push('内容', payload.content);
  if (payload.locations) push('位置', payload.locations);
  return fields;
}

function TraceEventItem({ event }: { event: MemberTurnEvent }) {
  const payload = asRecord(event.payload);
  const time = (
    <span className="trace-event-time" title={formatDateTime(event.ts)}>
      {formatClock(event.ts)}
    </span>
  );
  if (event.kind === 'thought') {
    const text = str(payload.text) || event.summary;
    return (
      <details className="trace-event trace-event-thought">
        <summary className="trace-event-head">
          <span className="trace-event-kind">思考</span>
          <span className="trace-event-preview">{event.summary || truncate(text, 120)}</span>
          {time}
        </summary>
        <pre className="trace-event-text">{text}</pre>
      </details>
    );
  }
  if (event.kind === 'message') {
    const text = str(payload.text) || event.summary;
    return (
      <div className="trace-event trace-event-message">
        <div className="trace-event-head">
          <span className="trace-event-kind">输出</span>
          {time}
        </div>
        <pre className="trace-event-text">{text}</pre>
      </div>
    );
  }
  // 默认按工具调用处理（含旧数据 / tool_update）
  const status = str(payload.status);
  const statusMeta = toolStatusMeta(status);
  const title = str(payload.title) || event.summary || '工具调用';
  const fields = toolDetailFields(payload);
  return (
    <details className="trace-event trace-event-tool">
      <summary className="trace-event-head">
        <span className={cx('trace-tool-dot', `is-${status || 'unknown'}`)} />
        <span className="trace-event-kind">工具</span>
        <span className="trace-event-title">{title}</span>
        {status ? <span className={cx('trace-tool-status', `is-${statusMeta.tone}`)}>{statusMeta.label}</span> : null}
        {time}
      </summary>
      <div className="trace-tool-body">
        {fields.length > 0 ? (
          fields.map((field, idx) => (
            <div key={`${field.label}-${idx}`} className="trace-tool-field">
              <div className="trace-tool-field-label">{field.label}</div>
              <pre className="trace-tool-field-value">{field.value}</pre>
            </div>
          ))
        ) : (
          <div className="trace-tool-empty">Agent 未提供更多工具详情。</div>
        )}
      </div>
    </details>
  );
}

function DetailText({ label, value }: { label: string; value?: string | null }) {
  if (!value || !value.trim()) return null;
  return (
    <div className="detail-block">
      <div className="detail-label">{label}</div>
      <div className="detail-text">{value}</div>
    </div>
  );
}

export interface MemberTraceDrawerProps {
  projectId: string;
  member: Member;
  subscribeTrace: (listener: (update: TraceStreamUpdate) => void) => () => void;
  onClose: () => void;
}

export function MemberTraceDrawer({ projectId, member, subscribeTrace, onClose }: MemberTraceDrawerProps) {
  const [turns, setTurns] = useState<MemberTurn[]>([]);
  const [turnsLoading, setTurnsLoading] = useState(true);
  const [turnsLoadingOlder, setTurnsLoadingOlder] = useState(false);
  const [turnsHasMore, setTurnsHasMore] = useState(false);
  const [turnsError, setTurnsError] = useState<string | null>(null);
  const [expandedIds, setExpandedIds] = useState<Set<string>>(() => new Set());
  const [eventsByTurn, setEventsByTurn] = useState<Record<string, MemberTurnEvent[]>>({});
  const [eventsHasMore, setEventsHasMore] = useState<Record<string, boolean>>({});
  const [eventsLoading, setEventsLoading] = useState<Record<string, boolean>>({});
  const [eventsError, setEventsError] = useState<Record<string, string | undefined>>({});
  const [following, setFollowing] = useState(true);
  const [newEvents, setNewEvents] = useState(0);

  const scrollRef = useRef<HTMLDivElement>(null);
  const turnsRef = useRef<MemberTurn[]>([]);
  const eventsRef = useRef<Record<string, MemberTurnEvent[]>>({});
  const expandedRef = useRef<Set<string>>(new Set());
  const loadedEventsRef = useRef<Set<string>>(new Set());
  const loadingEventsRef = useRef<Set<string>>(new Set());
  const followingRef = useRef(true);
  const autoOpenedRef = useRef<string | null>(null);
  const latestTurnIdRef = useRef<string | null>(null);

  turnsRef.current = turns;
  eventsRef.current = eventsByTurn;
  followingRef.current = following;
  const latestTurnId = turns.length > 0 ? turns[turns.length - 1].id : null;
  latestTurnIdRef.current = latestTurnId;

  const fetchTurns = useCallback(
    async (opts?: { initial?: boolean; before?: string }) => {
      const params = new URLSearchParams();
      params.set('limit', '20');
      if (opts?.before) params.set('before', opts.before);
      try {
        const page = await api.get<MemberTurnsPage>(
          `/projects/${encodeURIComponent(projectId)}/members/${encodeURIComponent(member.id)}/turns?${params.toString()}`,
        );
        const incoming = Array.isArray(page?.turns) ? page.turns : [];
        setTurns((prev) => {
          let merged: MemberTurn[];
          if (opts?.initial) {
            merged = incoming;
          } else if (opts?.before) {
            const seen = new Set(incoming.map((t) => t.id));
            merged = [...incoming, ...prev.filter((t) => !seen.has(t.id))];
          } else {
            const map = new Map<string, MemberTurn>();
            for (const turn of prev) map.set(turn.id, turn);
            for (const turn of incoming) map.set(turn.id, turn);
            merged = [...map.values()];
          }
          return merged.sort(compareTurnsAsc);
        });
        if (opts?.initial || opts?.before) {
          setTurnsHasMore(Boolean(page?.has_more));
        }
        if (opts?.initial) setTurnsError(null);
      } catch (e) {
        if (opts?.initial) setTurnsError(errorMessage(e));
      } finally {
        if (opts?.initial) setTurnsLoading(false);
      }
    },
    [projectId, member.id],
  );

  const loadEvents = useCallback(
    async (turnId: string, opts?: { older?: boolean; newer?: boolean }) => {
      if (loadingEventsRef.current.has(turnId)) return;
      const current = eventsRef.current[turnId] ?? [];
      if (opts?.older && current.length === 0) return;
      const params = new URLSearchParams();
      params.set('limit', '300');
      if (opts?.older) {
        const minSeq = Math.min(...current.map((e) => e.seq));
        params.set('before_seq', String(minSeq));
      } else if (opts?.newer) {
        const maxSeq = current.length > 0 ? Math.max(...current.map((e) => e.seq)) : 0;
        params.set('after_seq', String(maxSeq));
      }
      loadingEventsRef.current.add(turnId);
      setEventsLoading((prev) => ({ ...prev, [turnId]: true }));
      try {
        const page = await api.get<MemberTurnEventsPage>(
          `/projects/${encodeURIComponent(projectId)}/members/${encodeURIComponent(member.id)}/turns/${encodeURIComponent(turnId)}/events?${params.toString()}`,
        );
        const incoming = Array.isArray(page?.events) ? page.events : [];
        setEventsByTurn((prev) => ({
          ...prev,
          [turnId]: mergeEvents(prev[turnId] ?? [], incoming),
        }));
        if (!opts?.newer) {
          setEventsHasMore((prev) => ({ ...prev, [turnId]: Boolean(page?.has_more) }));
          setEventsError((prev) => ({ ...prev, [turnId]: undefined }));
        }
        loadedEventsRef.current.add(turnId);
      } catch (e) {
        if (!opts?.newer) {
          setEventsError((prev) => ({ ...prev, [turnId]: errorMessage(e) }));
        }
      } finally {
        loadingEventsRef.current.delete(turnId);
        setEventsLoading((prev) => ({ ...prev, [turnId]: false }));
      }
    },
    [projectId, member.id],
  );

  const ensureEvents = useCallback(
    (turnId: string) => {
      if (loadedEventsRef.current.has(turnId)) {
        void loadEvents(turnId, { newer: true });
      } else {
        void loadEvents(turnId);
      }
    },
    [loadEvents],
  );

  // 切换成员/项目时重置所有本地状态并拉取第一页轮次。
  useEffect(() => {
    setTurns([]);
    turnsRef.current = [];
    eventsRef.current = {};
    expandedRef.current = new Set();
    loadedEventsRef.current = new Set();
    loadingEventsRef.current = new Set();
    autoOpenedRef.current = null;
    latestTurnIdRef.current = null;
    setExpandedIds(new Set());
    setEventsByTurn({});
    setEventsHasMore({});
    setEventsLoading({});
    setEventsError({});
    setTurnsHasMore(false);
    setTurnsError(null);
    setTurnsLoading(true);
    setFollowing(true);
    setNewEvents(0);
    followingRef.current = true;
    void fetchTurns({ initial: true });
  }, [fetchTurns, member.id, projectId]);

  // 自动展开最新一轮（新出现的 running 轮次也会自动展开；用户手动折叠后不重复展开）。
  useEffect(() => {
    if (turns.length === 0) return;
    const latest = turns[turns.length - 1];
    if (autoOpenedRef.current === latest.id) return;
    if (expandedRef.current.size > 0 && latest.status !== 'running') return;
    autoOpenedRef.current = latest.id;
    const next = new Set(expandedRef.current);
    next.add(latest.id);
    expandedRef.current = next;
    setExpandedIds(next);
    ensureEvents(latest.id);
  }, [turns, ensureEvents]);

  // 订阅增量轨迹事件与重连 resync。
  useEffect(() => {
    const applyTurnUpdate = (turn: MemberTurn) => {
      setTurns((prev) => {
        const index = prev.findIndex((t) => t.id === turn.id);
        if (index >= 0) {
          const next = [...prev];
          next[index] = { ...prev[index], ...turn };
          return next;
        }
        return [...prev, turn].sort(compareTurnsAsc);
      });
    };
    const unsubscribe = subscribeTrace((update: TraceStreamUpdate) => {
      if (update.type === 'resync') {
        void fetchTurns({});
        loadedEventsRef.current.forEach((turnId) => {
          void loadEvents(turnId, { newer: true });
        });
        return;
      }
      if (update.type === 'turn') {
        if (update.memberId && update.memberId !== member.id) return;
        if (!turnsRef.current.some((t) => t.id === update.turn.id)) {
          void fetchTurns({});
        }
        applyTurnUpdate(update.turn);
        return;
      }
      if (update.memberId && update.memberId !== member.id) return;
      const event = update.event;
      const turnId = update.turnId || event.turn_id;
      if (!turnId) return;
      const known = turnsRef.current.some((t) => t.id === turnId);
      if (!known) {
        void fetchTurns({});
      } else {
        setTurns((prev) =>
          prev.map((turn) =>
            turn.id === turnId
              ? {
                  ...turn,
                  latest_event_kind: event.kind,
                  latest_event_summary: event.summary,
                  latest_event_ts: event.ts,
                }
              : turn,
          ),
        );
      }
      if (loadedEventsRef.current.has(turnId) || expandedRef.current.has(turnId)) {
        setEventsByTurn((prev) => ({
          ...prev,
          [turnId]: mergeEvents(prev[turnId] ?? [], [event]),
        }));
        if (!followingRef.current && turnId === latestTurnIdRef.current) {
          setNewEvents((n) => n + 1);
        }
      }
    });
    return unsubscribe;
  }, [fetchTurns, loadEvents, member.id, subscribeTrace]);

  // 仅在贴底跟随状态下自动滚动到最新事件。
  useEffect(() => {
    if (!following) return;
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
  }, [eventsByTurn, turns, expandedIds, following]);

  const toggleTurn = (turnId: string) => {
    const next = new Set(expandedRef.current);
    if (next.has(turnId)) {
      next.delete(turnId);
    } else {
      next.add(turnId);
      ensureEvents(turnId);
    }
    expandedRef.current = next;
    setExpandedIds(next);
  };

  const loadOlderTurns = async () => {
    const oldest = turnsRef.current[0];
    if (!oldest || turnsLoadingOlder) return;
    setTurnsLoadingOlder(true);
    try {
      await fetchTurns({ before: oldest.id });
    } finally {
      setTurnsLoadingOlder(false);
    }
  };

  const jumpToLatest = () => {
    setFollowing(true);
    followingRef.current = true;
    setNewEvents(0);
    const el = scrollRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  };

  const handleScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    const nearBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
    if (nearBottom) {
      if (!followingRef.current) {
        followingRef.current = true;
        setFollowing(true);
        setNewEvents(0);
      }
    } else if (followingRef.current) {
      followingRef.current = false;
      setFollowing(false);
    }
  };

  const statusMeta = member.quota_wait
    ? { label: member.quota_wait.reset_at ? '额度等待中' : '额度用尽', tone: 'warn' }
    : member.recovery_wait
      ? { label: member.recovery_wait.action === 'circuit_open' ? '恢复受阻' : '自动恢复中', tone: 'warn' }
      : memberStatusMeta(member.status);

  return (
    <Modal
      title={
        <span className="member-detail-title">
          <Avatar name={member.name} size={34} assistant={member.kind === 'assistant'} />
          <span>
            {member.name}
            <span className="member-detail-sub">
              {member.title || '团队成员'}
              {member.kind === 'assistant' ? ' · 团队助理' : ''}
            </span>
          </span>
        </span>
      }
      size="xl"
      className="trace-drawer"
      bodyClassName="trace-modal-body"
      onClose={onClose}
      footer={
        <button type="button" className="btn btn-secondary" onClick={onClose}>
          关闭
        </button>
      }
    >
      <div className="trace-drawer-top">
        <div className="detail-status-row">
          <span className={`chip chip-${statusMeta.tone}`}>
            <span className="status-dot" />
            {statusMeta.label}
          </span>
          {member.model ? (
            <Chip tone="muted" icon="zap">
              {member.model}
            </Chip>
          ) : null}
          {member.last_active_at ? (
            <span className="muted small" title={formatDateTime(member.last_active_at)}>
              最近活跃：{relativeTime(member.last_active_at)}
            </span>
          ) : null}
        </div>
        {member.quota_wait ? (
          <div className="detail-block detail-current member-quota-detail">
            <div className="detail-label">额度等待</div>
            <div>
              {member.quota_wait.reset_at
                ? `Agent 额度已用完，预计 ${formatDateTime(member.quota_wait.reset_at)} 自动继续；等待期间的新消息会排队合并处理。`
                : 'Agent 额度已用完且未返回重置时间；排队事项保持等待，请在恢复后点击「立即重试」。'}
            </div>
            {member.quota_wait.message ? (
              <div className="muted small member-quota-raw">{member.quota_wait.message}</div>
            ) : null}
          </div>
        ) : member.recovery_wait ? (
          <div className="detail-block detail-current member-quota-detail">
            <div className="detail-label">自动恢复</div>
            <div>
              {member.recovery_wait.action === 'circuit_open'
                ? `该成员连续 ${member.recovery_wait.attempts} 次出现轮次异常（${member.recovery_wait.anomaly_kind}），系统已暂停自动重试并通知项目助理处理${
                    member.recovery_wait.resume_at
                      ? `；预计 ${formatDateTime(member.recovery_wait.resume_at)} 进行自动探测`
                      : ''
                  }。`
                : `该成员本轮因 ${member.recovery_wait.anomaly_kind} 异常中断，系统${
                    member.recovery_wait.session_rotated ? '已自动重建会话' : '将保留当前会话'
                  }，${member.recovery_wait.resume_at ? `预计 ${formatDateTime(member.recovery_wait.resume_at)} ` : ''}自动重试（第 ${member.recovery_wait.attempts}/${member.recovery_wait.max_attempts} 次异常）。`}
            </div>
            {member.recovery_wait.message ? (
              <div className="muted small member-quota-raw">{member.recovery_wait.message}</div>
            ) : null}
          </div>
        ) : member.current_work ? (
          <div className="detail-block detail-current">
            <div className="detail-label">当前工作</div>
            <div>{member.current_work}</div>
          </div>
        ) : null}
        <details className="trace-role-details">
          <summary>岗位职责与配置</summary>
          <div className="trace-role-body">
            <DetailText label="岗位说明" value={member.description} />
            <DetailText label="职责清单" value={member.responsibilities} />
            <DetailText label="工作方式" value={member.working_style} />
            <DetailText label="岗位知识" value={member.knowledge} />
            {(member.skills || []).length > 0 || (member.mcp || []).length > 0 ? (
              <div className="detail-grid-2">
                <div>
                  <div className="detail-label">Skills</div>
                  <div className="chip-row">
                    {(member.skills || []).length ? (
                      (member.skills || []).map((s) => (
                        <Chip key={s} tone="teal">
                          {s}
                        </Chip>
                      ))
                    ) : (
                      <span className="muted small">未配置</span>
                    )}
                  </div>
                </div>
                <div>
                  <div className="detail-label">MCP</div>
                  <div className="chip-row">
                    {(member.mcp || []).length ? (
                      (member.mcp || []).map((s) => (
                        <Chip key={s} tone="violet">
                          {s}
                        </Chip>
                      ))
                    ) : (
                      <span className="muted small">未配置</span>
                    )}
                  </div>
                </div>
              </div>
            ) : null}
            {member.agent_profile_id ? (
              <div className="detail-agent muted small">
                <Icon name="terminal" size={13} /> Agent 配置 ID：<code>{member.agent_profile_id}</code>
              </div>
            ) : null}
          </div>
        </details>
      </div>

      <div className="trace-timeline-wrap">
        <div className="trace-timeline" ref={scrollRef} onScroll={handleScroll}>
          {turnsLoading && turns.length === 0 ? (
            <div className="trace-state">
              <Spinner size={18} />
              <span>正在加载执行轨迹…</span>
            </div>
          ) : null}
          {turnsError && turns.length === 0 ? (
            <div className="trace-state trace-state-error">
              <Icon name="alert" size={15} />
              <span>{turnsError}</span>
              <button type="button" className="btn btn-secondary btn-sm" onClick={() => void fetchTurns({ initial: true })}>
                重试
              </button>
            </div>
          ) : null}
          {!turnsLoading && !turnsError && turns.length === 0 ? (
            <div className="trace-state">
              <Icon name="activity" size={16} />
              <span>暂无执行轨迹。该成员尚未运行过，或本轮尚未产生可见事件。</span>
            </div>
          ) : null}
          {turnsHasMore ? (
            <button
              type="button"
              className="btn btn-ghost btn-sm trace-load-older"
              onClick={() => void loadOlderTurns()}
              disabled={turnsLoadingOlder}
            >
              {turnsLoadingOlder ? <Spinner size={13} /> : <Icon name="chevron-up" size={13} />}
              加载更早轮次
            </button>
          ) : null}
          {turns.map((turn) => {
            const isOpen = expandedIds.has(turn.id);
            const meta = turnStatusMeta(turn.status);
            const events = eventsByTurn[turn.id] ?? [];
            const loading = Boolean(eventsLoading[turn.id]);
            const error = eventsError[turn.id];
            const hasMore = Boolean(eventsHasMore[turn.id]);
            return (
              <section
                key={turn.id}
                className={cx('trace-turn', isOpen && 'is-open', turn.status === 'running' && 'is-running')}
              >
                <button
                  type="button"
                  className="trace-turn-head"
                  onClick={() => toggleTurn(turn.id)}
                  aria-expanded={isOpen}
                >
                  <span className="trace-turn-chevron">
                    <Icon name={isOpen ? 'chevron-down' : 'chevron-right'} size={14} />
                  </span>
                  <span className={`chip chip-${meta.tone} trace-turn-status`}>
                    <span className="status-dot" />
                    {meta.label}
                  </span>
                  <span className="trace-turn-main">
                    <span className="trace-turn-summary">{turn.summary || '处理消息'}</span>
                    {!isOpen && turn.latest_event_summary ? (
                      <span className="trace-turn-latest">
                        {traceKindLabel(turn.latest_event_kind)} · {turn.latest_event_summary}
                      </span>
                    ) : null}
                  </span>
                  <span className="trace-turn-meta" title={formatDateTime(turn.started_at)}>
                    {formatClock(turn.started_at)}
                    {turn.status === 'running'
                      ? ` · 已进行 ${formatDuration(turn.started_at, null)}`
                      : turn.ended_at
                        ? ` · ${formatDuration(turn.started_at, turn.ended_at)}`
                        : ''}
                  </span>
                </button>
                {turn.status === 'failed' && turn.error ? (
                  <div className="trace-turn-error">{turn.error}</div>
                ) : null}
                {isOpen ? (
                  <div className="trace-turn-body">
                    {hasMore ? (
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm trace-load-older-events"
                        onClick={() => void loadEvents(turn.id, { older: true })}
                        disabled={loading}
                      >
                        {loading ? <Spinner size={13} /> : <Icon name="chevron-up" size={13} />}
                        加载更早事件
                      </button>
                    ) : null}
                    {loading && events.length === 0 ? (
                      <div className="trace-state trace-state-inline">
                        <Spinner size={15} />
                        <span>正在加载本轮过程…</span>
                      </div>
                    ) : null}
                    {error ? (
                      <div className="trace-state trace-state-inline trace-state-error">
                        <Icon name="alert" size={14} />
                        <span>{error}</span>
                      </div>
                    ) : null}
                    {!loading && !error && events.length === 0 ? (
                      <div className="trace-empty-inline">
                        本轮暂无可见过程事件（Agent 可能未发送过程内容，或刚刚开始）。
                      </div>
                    ) : null}
                    {events.map((event) => (
                      <TraceEventItem key={event.id} event={event} />
                    ))}
                  </div>
                ) : null}
              </section>
            );
          })}
        </div>
        {!following || newEvents > 0 ? (
          <button type="button" className="trace-jump-latest" onClick={jumpToLatest}>
            <Icon name="chevron-down" size={14} />
            回到最新{newEvents > 0 ? `（${newEvents} 条新事件）` : ''}
          </button>
        ) : null}
      </div>
    </Modal>
  );
}
