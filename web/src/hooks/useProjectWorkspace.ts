import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api, errorMessage } from '../api';
import type {
  Conversation,
  EventsPage,
  EventItem,
  Memory,
  Message,
  MessagesPage,
  MemberTurn,
  MemberTurnEvent,
  ProjectSkeleton,
  Schedule,
  SseEvent,
  TraceStreamUpdate,
  WorkItem,
} from '../types';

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

function normalizeSkeleton(raw: Partial<ProjectSkeleton> | null | undefined): ProjectSkeleton {
  const project = (raw?.project || {}) as ProjectSkeleton['project'];
  return {
    project: {
      ...project,
      id: project.id || '',
      name: project.name || '未命名项目',
      goal: project.goal || '',
      background: project.background || '',
      expected_outcome: project.expected_outcome || '',
      constraints: project.constraints || '',
      workspace_path: project.workspace_path || '',
      status: project.status || 'active',
      accepted_at: project.accepted_at ?? null,
      team_id: project.team_id || '',
      team_name: project.team_name || '',
      team_revision: Number(project.team_revision ?? 0),
      guardrails: project.guardrails || '',
      budget_limit_usd: project.budget_limit_usd == null ? null : Number(project.budget_limit_usd),
      budget_used_usd: Number(project.budget_used_usd ?? 0),
      created_at: project.created_at || '',
      updated_at: project.updated_at || '',
      last_activity_at: project.last_activity_at || project.updated_at || '',
    },
    latest_team_revision: Number(raw?.latest_team_revision ?? 0),
    members: Array.isArray(raw?.members) ? raw.members : [],
    conversations: Array.isArray(raw?.conversations) ? raw.conversations : [],
    artifacts: Array.isArray(raw?.artifacts) ? raw.artifacts : [],
    decisions: Array.isArray(raw?.decisions) ? raw.decisions : [],
    usage: {
      total_cost_usd: Number(raw?.usage?.total_cost_usd ?? 0),
      total_input_tokens: Number(raw?.usage?.total_input_tokens ?? 0),
      total_output_tokens: Number(raw?.usage?.total_output_tokens ?? 0),
      by_member: Array.isArray(raw?.usage?.by_member) ? raw.usage.by_member : [],
    },
    chain_notice: raw?.chain_notice ?? null,
    latest_delivery: raw?.latest_delivery ?? null,
  };
}

export interface ProjectWorkspaceData {
  skeleton: ProjectSkeleton | null;
  loading: boolean;
  loadError: string | null;
  sseOnline: boolean;
  liveActive: boolean;
  chatMessages: Message[];
  queuedChatMessages: Message[];
  chatHasMore: boolean;
  loadOlderChat: () => Promise<void>;
  workItems: WorkItem[] | null;
  memories: Memory[] | null;
  schedules: Schedule[] | null;
  events: EventItem[] | null;
  eventsHasMore: boolean;
  messagesRevision: number;
  ensureWorkItems: (force?: boolean) => Promise<void>;
  ensureMemories: (force?: boolean) => Promise<void>;
  ensureSchedules: (force?: boolean) => Promise<void>;
  ensureEvents: (force?: boolean) => Promise<void>;
  loadMoreEvents: () => Promise<void>;
  refetch: () => Promise<void>;
  subscribeTrace: (listener: (update: TraceStreamUpdate) => void) => () => void;
}

export function useProjectWorkspace(projectId: string): ProjectWorkspaceData {
  const [skeleton, setSkeleton] = useState<ProjectSkeleton | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [sseOnline, setSseOnline] = useState(false);
  const [liveActive, setLiveActive] = useState(false);
  const [chatMessages, setChatMessages] = useState<Message[]>([]);
  const [queuedChatMessages, setQueuedChatMessages] = useState<Message[]>([]);
  const [chatHasMore, setChatHasMore] = useState(false);
  const [workItems, setWorkItems] = useState<WorkItem[] | null>(null);
  const [memories, setMemories] = useState<Memory[] | null>(null);
  const [schedules, setSchedules] = useState<Schedule[] | null>(null);
  const [events, setEvents] = useState<EventItem[] | null>(null);
  const [eventsHasMore, setEventsHasMore] = useState(false);
  const [messagesRevision, setMessagesRevision] = useState(0);

  const skeletonRef = useRef<ProjectSkeleton | null>(null);
  const chatMessagesRef = useRef<Message[]>([]);
  const chatHasMoreRef = useRef(false);
  const chatLoadingRef = useRef(false);
  const workItemsLoadedRef = useRef(false);
  const memoriesLoadedRef = useRef(false);
  const schedulesLoadedRef = useRef(false);
  const eventsLoadedRef = useRef(false);
  const eventsHasMoreRef = useRef(false);
  const eventsListRef = useRef<EventItem[]>([]);
  const sseOnlineRef = useRef(false);
  const liveTimerRef = useRef<number | null>(null);
  const requestSeqRef = useRef(0);
  const traceListenersRef = useRef<Set<(update: TraceStreamUpdate) => void>>(new Set());

  const subscribeTrace = useCallback((listener: (update: TraceStreamUpdate) => void) => {
    traceListenersRef.current.add(listener);
    return () => {
      traceListenersRef.current.delete(listener);
    };
  }, []);

  chatMessagesRef.current = chatMessages;
  chatHasMoreRef.current = chatHasMore;
  eventsHasMoreRef.current = eventsHasMore;
  eventsListRef.current = events ?? [];

  const assistantConvId = useCallback((): string | null => {
    const convs = skeletonRef.current?.conversations ?? [];
    return convs.find((c) => c.kind === 'assistant')?.id ?? null;
  }, []);

  const loadSkeleton = useCallback(
    async (silent: boolean): Promise<ProjectSkeleton | null> => {
      const seq = ++requestSeqRef.current;
      try {
        const raw = await api.get<Partial<ProjectSkeleton>>(
          `/projects/${encodeURIComponent(projectId)}/bundle`,
        );
        if (seq !== requestSeqRef.current) return skeletonRef.current;
        const next = normalizeSkeleton(raw);
        skeletonRef.current = next;
        setSkeleton(next);
        setLoadError(null);
        return next;
      } catch (e) {
        if (seq !== requestSeqRef.current) return skeletonRef.current;
        if (!silent) setLoadError(errorMessage(e));
        throw e;
      }
    },
    [projectId],
  );

  const loadChatLatest = useCallback(
    async (initial: boolean): Promise<void> => {
      const convId = assistantConvId();
      if (!convId) {
        if (initial) {
          setChatMessages([]);
          setQueuedChatMessages([]);
          setChatHasMore(false);
        }
        return;
      }
      const page = await api.get<MessagesPage>(
        `/projects/${encodeURIComponent(projectId)}/messages?conversation_id=${encodeURIComponent(convId)}&limit=50`,
      );
      const incoming = Array.isArray(page?.messages) ? page.messages : [];
      const queued = Array.isArray(page?.queued_messages) ? page.queued_messages : [];
      setQueuedChatMessages(queued);
      if (initial) {
        setChatMessages(mergeMessages([], incoming));
        setChatHasMore(Boolean(page?.has_more));
      } else {
        setChatMessages((prev) => mergeMessages(prev, incoming));
      }
    },
    [assistantConvId, projectId],
  );

  const loadOlderChat = useCallback(async (): Promise<void> => {
    if (chatLoadingRef.current || !chatHasMoreRef.current) return;
    const convId = assistantConvId();
    const oldest = chatMessagesRef.current[0];
    if (!convId || !oldest) return;
    chatLoadingRef.current = true;
    try {
      const page = await api.get<MessagesPage>(
        `/projects/${encodeURIComponent(projectId)}/messages?conversation_id=${encodeURIComponent(convId)}&before=${encodeURIComponent(
          oldest.id,
        )}&limit=50`,
      );
      const incoming = Array.isArray(page?.messages) ? page.messages : [];
      setChatMessages((prev) => mergeMessages(incoming, prev));
      setChatHasMore(Boolean(page?.has_more));
    } finally {
      chatLoadingRef.current = false;
    }
  }, [assistantConvId, projectId]);

  const loadWorkItems = useCallback(async (): Promise<void> => {
    try {
      const res = await api.get<{ work_items?: WorkItem[] }>(
        `/projects/${encodeURIComponent(projectId)}/work-items`,
      );
      setWorkItems(Array.isArray(res?.work_items) ? res.work_items : []);
    } catch {
      workItemsLoadedRef.current = false;
    }
  }, [projectId]);

  const ensureWorkItems = useCallback(
    async (force = false): Promise<void> => {
      if (!force && workItemsLoadedRef.current) return;
      workItemsLoadedRef.current = true;
      await loadWorkItems();
    },
    [loadWorkItems],
  );

  const loadMemories = useCallback(async (): Promise<void> => {
    try {
      const res = await api.get<{ memories?: Memory[] }>(
        `/projects/${encodeURIComponent(projectId)}/memories`,
      );
      setMemories(Array.isArray(res?.memories) ? res.memories : []);
    } catch {
      memoriesLoadedRef.current = false;
    }
  }, [projectId]);

  const ensureMemories = useCallback(
    async (force = false): Promise<void> => {
      if (!force && memoriesLoadedRef.current) return;
      memoriesLoadedRef.current = true;
      await loadMemories();
    },
    [loadMemories],
  );

  const loadSchedules = useCallback(async (): Promise<void> => {
    try {
      const res = await api.get<{ schedules?: Schedule[] }>(
        `/projects/${encodeURIComponent(projectId)}/schedules`,
      );
      setSchedules(Array.isArray(res?.schedules) ? res.schedules : []);
    } catch {
      schedulesLoadedRef.current = false;
    }
  }, [projectId]);

  const ensureSchedules = useCallback(
    async (force = false): Promise<void> => {
      if (!force && schedulesLoadedRef.current) return;
      schedulesLoadedRef.current = true;
      await loadSchedules();
    },
    [loadSchedules],
  );

  const loadEventsFirst = useCallback(async (): Promise<void> => {
    try {
      const page = await api.get<EventsPage>(
        `/projects/${encodeURIComponent(projectId)}/events?limit=200`,
      );
      const list = Array.isArray(page?.events) ? page.events : [];
      setEvents(list);
      setEventsHasMore(Boolean(page?.has_more));
    } catch {
      eventsLoadedRef.current = false;
    }
  }, [projectId]);

  const ensureEvents = useCallback(
    async (force = false): Promise<void> => {
      if (!force && eventsLoadedRef.current) return;
      eventsLoadedRef.current = true;
      await loadEventsFirst();
    },
    [loadEventsFirst],
  );

  const loadMoreEvents = useCallback(async (): Promise<void> => {
    if (!eventsHasMoreRef.current) return;
    const list = eventsListRef.current;
    const oldest = list.length > 0 ? list[list.length - 1] : null;
    if (!oldest) return;
    const page = await api.get<EventsPage>(
      `/projects/${encodeURIComponent(projectId)}/events?before_id=${encodeURIComponent(
        String(oldest.id),
      )}&limit=200`,
    );
    const incoming = Array.isArray(page?.events) ? page.events : [];
    setEvents((prev) => {
      const existing = prev ?? [];
      const seen = new Set(existing.map((e) => String(e.id)));
      return [...existing, ...incoming.filter((e) => !seen.has(String(e.id)))];
    });
    setEventsHasMore(Boolean(page?.has_more));
  }, [projectId]);

  const refetch = useCallback(async (): Promise<void> => {
    try {
      await loadSkeleton(true);
      await loadChatLatest(false);
    } catch {
      return;
    }
    if (workItemsLoadedRef.current) await loadWorkItems();
    if (memoriesLoadedRef.current) await loadMemories();
    if (schedulesLoadedRef.current) await loadSchedules();
    if (eventsLoadedRef.current) await loadEventsFirst();
  }, [loadChatLatest, loadEventsFirst, loadMemories, loadSchedules, loadSkeleton, loadWorkItems]);

  // 首次加载：骨架 + 助理会话第一页消息
  useEffect(() => {
    setSkeleton(null);
    skeletonRef.current = null;
    setChatMessages([]);
    chatMessagesRef.current = [];
    setQueuedChatMessages([]);
    setChatHasMore(false);
    setWorkItems(null);
    memoriesLoadedRef.current = false;
    setMemories(null);
    schedulesLoadedRef.current = false;
    setSchedules(null);
    eventsLoadedRef.current = false;
    setEvents(null);
    setEventsHasMore(false);
    workItemsLoadedRef.current = false;
    setMessagesRevision(0);
    setLoading(true);
    setLoadError(null);
    setSseOnline(false);
    setLiveActive(false);
    let cancelled = false;
    (async () => {
      try {
        await loadSkeleton(false);
        if (cancelled) return;
        await loadChatLatest(true);
      } catch (e) {
        if (!cancelled) setLoadError((prev) => prev ?? errorMessage(e));
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [projectId, loadSkeleton, loadChatLatest]);

  // SSE：按事件类型定向失效 + 防抖；重连依赖 Last-Event-ID 回放/客户端补拉
  useEffect(() => {
    let disposed = false;
    const pending = {
      skeleton: false,
      chat: false,
      workItems: false,
      memories: false,
      schedules: false,
      events: false,
      messagesRevision: false,
    };
    let timer: number | null = null;
    let openedOnce = false;

    const flush = () => {
      timer = null;
      if (disposed) return;
      const job = { ...pending };
      pending.skeleton = false;
      pending.chat = false;
      pending.workItems = false;
      pending.memories = false;
      pending.schedules = false;
      pending.events = false;
      pending.messagesRevision = false;
      void (async () => {
        if (job.skeleton) {
          try {
            await loadSkeleton(true);
          } catch {
            /* 下次事件或轮询兜底 */
          }
        }
        if (job.chat) {
          try {
            await loadChatLatest(false);
          } catch {
            /* ignore */
          }
        }
        if (job.workItems && workItemsLoadedRef.current) await loadWorkItems();
        if (job.memories && memoriesLoadedRef.current) await loadMemories();
        if (job.schedules && schedulesLoadedRef.current) await loadSchedules();
        if (job.events && eventsLoadedRef.current) await loadEventsFirst();
        if (job.messagesRevision) setMessagesRevision((v) => v + 1);
      })();
    };

    const schedule = () => {
      if (timer !== null) window.clearTimeout(timer);
      timer = window.setTimeout(flush, 250);
    };

    const markAllLoaded = () => {
      pending.skeleton = true;
      pending.chat = true;
      pending.messagesRevision = true;
      if (workItemsLoadedRef.current) pending.workItems = true;
      if (memoriesLoadedRef.current) pending.memories = true;
      if (schedulesLoadedRef.current) pending.schedules = true;
      if (eventsLoadedRef.current) pending.events = true;
    };

    const emitTrace = (update: TraceStreamUpdate) => {
      traceListenersRef.current.forEach((listener) => {
        try {
          listener(update);
        } catch {
          /* 单个订阅者异常不影响其他订阅者 */
        }
      });
    };

    let es: EventSource | null = null;
    try {
      es = new EventSource('/api/events');
    } catch {
      setSseOnline(false);
    }
    if (!es) return;

    const clearLiveTimer = () => {
      if (liveTimerRef.current !== null) {
        window.clearTimeout(liveTimerRef.current);
        liveTimerRef.current = null;
      }
    };

    es.onopen = () => {
      if (disposed) return;
      setSseOnline(true);
      sseOnlineRef.current = true;
      if (openedOnce) {
        markAllLoaded();
        schedule();
        emitTrace({ type: 'resync' });
      }
      openedOnce = true;
    };
    es.onerror = () => {
      if (disposed) return;
      setSseOnline(false);
      sseOnlineRef.current = false;
    };
    es.onmessage = (ev) => {
      if (disposed) return;
      let payload: SseEvent;
      try {
        payload = JSON.parse(ev.data) as SseEvent;
      } catch {
        return;
      }
      if (!payload) return;
      if (payload.kind === 'resync') {
        markAllLoaded();
        schedule();
        emitTrace({ type: 'resync' });
        return;
      }
      if (payload.kind === 'trace') {
        if (payload.project_id == null || String(payload.project_id) !== String(projectId)) return;
        const data = payload.data || {};
        const memberId = typeof data.member_id === 'string' ? data.member_id : '';
        const turnRaw = data.turn;
        if (turnRaw && typeof turnRaw === 'object') {
          const turn = turnRaw as MemberTurn;
          emitTrace({
            type: 'turn',
            memberId: memberId || turn.member_id || '',
            turn,
          });
        }
        const eventRaw = data.event;
        if (eventRaw && typeof eventRaw === 'object') {
          const event = eventRaw as MemberTurnEvent;
          emitTrace({
            type: 'event',
            memberId: memberId || event.member_id || '',
            turnId: typeof data.turn_id === 'string' ? data.turn_id : event.turn_id,
            event,
            turnStatus: typeof data.turn_status === 'string' ? data.turn_status : undefined,
          });
        }
        return;
      }
      if (payload.kind === 'live') {
        if (payload.project_id == null || String(payload.project_id) !== String(projectId)) return;
        setLiveActive(true);
        clearLiveTimer();
        liveTimerRef.current = window.setTimeout(() => {
          if (!disposed) setLiveActive(false);
        }, 12000);
        return;
      }
      if (payload.project_id == null || String(payload.project_id) !== String(projectId)) return;
      const data = payload.data || {};
      switch (payload.kind) {
        case 'message': {
          pending.skeleton = true;
          pending.chat = true;
          pending.messagesRevision = true;
          schedule();
          break;
        }
        case 'member':
        case 'project':
        case 'inbox':
        case 'conversation':
        case 'usage':
        case 'team': {
          pending.skeleton = true;
          schedule();
          break;
        }
        case 'decision':
        case 'artifact': {
          pending.skeleton = true;
          if (eventsLoadedRef.current) pending.events = true;
          schedule();
          break;
        }
        case 'work_item': {
          pending.skeleton = true;
          if (workItemsLoadedRef.current) pending.workItems = true;
          if (eventsLoadedRef.current) pending.events = true;
          schedule();
          break;
        }
        case 'memory': {
          if (memoriesLoadedRef.current) pending.memories = true;
          schedule();
          break;
        }
        case 'schedule': {
          if (schedulesLoadedRef.current) pending.schedules = true;
          schedule();
          break;
        }
        case 'event': {
          const eventType = typeof data.event_type === 'string' ? data.event_type : '';
          if (eventType === 'chain.stop' || eventType === 'chain.limit') {
            pending.skeleton = true;
          }
          if (eventsLoadedRef.current) pending.events = true;
          schedule();
          break;
        }
        default:
          break;
      }
    };

    return () => {
      disposed = true;
      es?.close();
      if (timer !== null) window.clearTimeout(timer);
      clearLiveTimer();
    };
  }, [
    projectId,
    loadSkeleton,
    loadChatLatest,
    loadWorkItems,
    loadMemories,
    loadSchedules,
    loadEventsFirst,
  ]);

  // 轮询兜底：仅刷新骨架；SSE 断开时补齐已加载分节
  useEffect(() => {
    const interval = window.setInterval(() => {
      if (document.visibilityState !== 'visible') return;
      void loadSkeleton(true).catch(() => undefined);
      if (!sseOnlineRef.current) {
        void loadChatLatest(false).catch(() => undefined);
        if (workItemsLoadedRef.current) void loadWorkItems();
        if (memoriesLoadedRef.current) void loadMemories();
        if (schedulesLoadedRef.current) void loadSchedules();
        if (eventsLoadedRef.current) void loadEventsFirst();
      }
    }, 20000);
    return () => window.clearInterval(interval);
  }, [loadChatLatest, loadEventsFirst, loadMemories, loadSchedules, loadSkeleton, loadWorkItems]);

  return useMemo(
    () => ({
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
    }),
    [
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
    ],
  );
}

export type { Conversation, EventItem };
