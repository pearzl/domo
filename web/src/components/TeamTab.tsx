import { useEffect, useMemo, useState } from 'react';
import type { KeyboardEvent } from 'react';
import type { LatestTrace, Member, TraceStreamUpdate } from '../types';
import { api, errorMessage } from '../api';
import { useToast } from './Toast';
import { Avatar, Chip, EmptyState, Spinner } from './ui';
import { Icon } from './Icon';
import { ConfirmDialog } from './ConfirmDialog';
import { MemberTraceDrawer, traceKindLabel } from './MemberTraceDrawer';
import { formatClock, formatDateTime, memberStatusMeta, relativeTime } from '../util';

export interface TeamTabProps {
  projectId: string;
  members: Member[];
  subscribeTrace: (listener: (update: TraceStreamUpdate) => void) => () => void;
  onRefetch: () => void | Promise<void>;
}

type MemberAction = 'pause' | 'resume' | 'stop';

function newerTrace(a?: LatestTrace | null, b?: LatestTrace | null): LatestTrace | null {
  if (!a) return b || null;
  if (!b) return a;
  return String(b.ts || '') > String(a.ts || '') ? b : a;
}

export function TeamTab({ projectId, members, subscribeTrace, onRefetch }: TeamTabProps) {
  const toast = useToast();
  const [pending, setPending] = useState<Record<string, MemberAction | undefined>>({});
  const [quotaRetrying, setQuotaRetrying] = useState<Record<string, boolean | undefined>>({});
  const [detailId, setDetailId] = useState<string | null>(null);
  const [stopTarget, setStopTarget] = useState<Member | null>(null);
  const [liveTraces, setLiveTraces] = useState<Record<string, LatestTrace>>({});

  useEffect(() => {
    return subscribeTrace((update) => {
      if (update.type === 'event') {
        const event = update.event;
        if (!event.summary) return;
        setLiveTraces((prev) => ({
          ...prev,
          [update.memberId]: {
            turn_id: update.turnId,
            kind: event.kind,
            summary: event.summary,
            ts: event.ts,
            turn_status: update.turnStatus,
          },
        }));
      } else if (update.type === 'turn') {
        const turn = update.turn;
        setLiveTraces((prev) => {
          const current = prev[update.memberId];
          if (!current || current.turn_id !== turn.id) return prev;
          return { ...prev, [update.memberId]: { ...current, turn_status: turn.status } };
        });
      }
    });
  }, [subscribeTrace]);

  const sorted = useMemo(() => {
    return [...members].sort((a, b) => {
      const aa = a.kind === 'assistant' ? 0 : 1;
      const bb = b.kind === 'assistant' ? 0 : 1;
      if (aa !== bb) return aa - bb;
      return (a.sort_order ?? 0) - (b.sort_order ?? 0);
    });
  }, [members]);

  const detail = detailId ? members.find((m) => m.id === detailId) || null : null;

  const runAction = async (member: Member, action: MemberAction) => {
    if (pending[member.id]) return;
    setPending((p) => ({ ...p, [member.id]: action }));
    try {
      await api.post(`/projects/${encodeURIComponent(projectId)}/members/${encodeURIComponent(member.id)}/${action}`);
      const label = action === 'pause' ? '已暂停' : action === 'resume' ? '已继续' : '已停止';
      toast(`${member.name} ${label}`);
      await onRefetch();
    } catch (e) {
      toast(errorMessage(e), 'error');
    } finally {
      setPending((p) => ({ ...p, [member.id]: undefined }));
    }
  };

  const retryQuota = async (member: Member) => {
    if (quotaRetrying[member.id]) return;
    setQuotaRetrying((p) => ({ ...p, [member.id]: true }));
    try {
      await api.post(
        `/projects/${encodeURIComponent(projectId)}/members/${encodeURIComponent(member.id)}/quota-retry`,
      );
      toast(`${member.name} 已开始立即重试`);
      await onRefetch();
    } catch (e) {
      toast(errorMessage(e), 'error');
    } finally {
      setQuotaRetrying((p) => ({ ...p, [member.id]: undefined }));
    }
  };

  if (sorted.length === 0) {
    return (
      <EmptyState
        icon="users"
        title="还没有团队成员"
        hint="项目会根据绑定的团队快照生成成员。如果刚创建项目，请稍候刷新。"
      />
    );
  }

  return (
    <div className="tab-body team-tab">
      <p className="tab-lead">项目成员来自绑定的团队快照，各自拥有独立的会话与上下文。状态说明：工作中=正在执行轮次；待命=当前没有执行轮次；名下事项是团队在计划中声明的工作。点击成员卡片查看完整职责。</p>
      <div className="member-list">
        {sorted.map((m) => {
          const effectiveStatus = m.status;
          const quotaWait = m.quota_wait || null;
          const recoveryWait = m.recovery_wait || null;
          const statusMeta = quotaWait
            ? { label: quotaWait.reset_at ? '额度等待中' : '额度用尽', tone: 'warn' }
            : recoveryWait
              ? { label: recoveryWait.action === 'circuit_open' ? '恢复受阻' : '自动恢复中', tone: 'warn' }
              : memberStatusMeta(effectiveStatus);
          const isPending = !!pending[m.id];
          const isAssistant = m.kind === 'assistant';
          const stopped = m.status === 'stopped';
          const paused = m.status === 'paused';
          const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
            if (e.target !== e.currentTarget) return;
            if (e.key === 'Enter' || e.key === ' ') {
              e.preventDefault();
              setDetailId(m.id);
            }
          };
          const latestTrace = newerTrace(m.latest_trace, liveTraces[m.id]);
          return (
            <div
              key={m.id}
              className={`member-card ${isAssistant ? 'is-assistant' : ''}`}
              role="button"
              tabIndex={0}
              onClick={() => setDetailId(m.id)}
              onKeyDown={onKey}
              aria-label={`查看 ${m.name} 的详情`}
            >
              <div className="member-top">
                <Avatar name={m.name} size={38} assistant={isAssistant} />
                <div className="member-id">
                  <div className="member-name-row">
                    <span className="member-name">{m.name || '未命名成员'}</span>
                    {isAssistant ? <Chip tone="primary">团队助理</Chip> : null}
                  </div>
                  <div className="member-title">{m.title || (isAssistant ? '团队接口人' : '团队成员')}</div>
                </div>
                <span
                  className={`chip chip-${statusMeta.tone} member-status ${effectiveStatus === 'working' ? 'is-working' : ''}`}
                >
                  <span className="status-dot" />
                  {statusMeta.label}
                </span>
              </div>

              {quotaWait ? (
                <div className="member-current member-quota-note">
                  <span className="member-current-label">额度等待</span>
                  <span className="member-current-text">
                    {quotaWait.reset_at
                      ? `预计 ${formatClock(quotaWait.reset_at)} 自动继续；等待期间新消息会排队合并处理`
                      : '恢复时间未知；排队事项将保持等待，可点击「立即重试」手动继续'}
                  </span>
                </div>
              ) : recoveryWait ? (
                <div className="member-current member-quota-note">
                  <span className="member-current-label">自动恢复</span>
                  <span className="member-current-text">
                    {recoveryWait.action === 'circuit_open'
                      ? `已连续异常 ${recoveryWait.attempts} 次并暂停自动重试，已通知项目助理处理${
                          recoveryWait.resume_at ? `；预计 ${formatClock(recoveryWait.resume_at)} 自动探测` : ''
                        }`
                      : recoveryWait.upstream
                        ? `检测到同一 Agent 多成员同时异常，${
                            recoveryWait.resume_at ? `预计 ${formatClock(recoveryWait.resume_at)} ` : ''
                          }自动重试`
                        : `${recoveryWait.session_rotated ? '已自动重建会话' : '系统等待'}，${
                            recoveryWait.resume_at ? `预计 ${formatClock(recoveryWait.resume_at)} ` : ''
                          }自动重试（第 ${recoveryWait.attempts}/${recoveryWait.max_attempts} 次异常）`}
                  </span>
                </div>
              ) : m.current_work ? (
                <div className="member-current">
                  <span className="member-current-label">
                    {effectiveStatus === 'working' ? '当前工作' : '名下事项'}
                  </span>
                  <span className="member-current-text">{m.current_work}</span>
                </div>
              ) : null}

              {latestTrace && latestTrace.summary ? (
                <div
                  className="member-trace-line"
                  title={`${traceKindLabel(latestTrace.kind)}：${latestTrace.summary}`}
                >
                  <span className="member-trace-kind">{traceKindLabel(latestTrace.kind)}</span>
                  <span className="member-trace-text">{latestTrace.summary}</span>
                  <span className="member-trace-time" title={formatDateTime(latestTrace.ts)}>
                    {formatClock(latestTrace.ts)}
                  </span>
                </div>
              ) : null}

              {m.responsibilities ? <p className="member-resp">{m.responsibilities}</p> : null}

              <div className="member-meta">
                {m.model ? (
                  <Chip tone="muted" icon="zap">
                    {m.model}
                  </Chip>
                ) : null}
                {(m.skills || []).slice(0, 3).map((s) => (
                  <Chip key={s} tone="neutral">
                    {s}
                  </Chip>
                ))}
                {(m.skills || []).length > 3 ? <span className="muted small">+{(m.skills || []).length - 3}</span> : null}
                {m.last_active_at ? (
                  <span className="member-last" title={formatDateTime(m.last_active_at)}>
                    活跃于 {relativeTime(m.last_active_at)}
                  </span>
                ) : null}
              </div>

              <div className="member-actions" onClick={(e) => e.stopPropagation()}>
                {quotaWait ? (
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm"
                    disabled={!!quotaRetrying[m.id] || paused || stopped}
                    onClick={() => void retryQuota(m)}
                    title={
                      paused
                        ? '项目已暂停，恢复项目后可立即重试'
                        : stopped
                          ? '成员已停止，无法重试'
                          : '立即放行一轮，不等重置时间'
                    }
                  >
                    {quotaRetrying[m.id] ? <Spinner size={13} /> : <Icon name="refresh" size={13} />}
                    立即重试
                  </button>
                ) : null}
                {!paused && !stopped ? (
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    disabled={isPending}
                    onClick={() => void runAction(m, 'pause')}
                    title="暂停该成员：不再领取新任务"
                  >
                    {pending[m.id] === 'pause' ? <Spinner size={13} /> : <Icon name="pause" size={13} />}
                    暂停
                  </button>
                ) : null}
                {paused ? (
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    disabled={isPending}
                    onClick={() => void runAction(m, 'resume')}
                    title="继续该成员的工作"
                  >
                    {pending[m.id] === 'resume' ? <Spinner size={13} /> : <Icon name="play" size={13} />}
                    继续
                  </button>
                ) : null}
                {!stopped ? (
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm btn-ghost-danger"
                    disabled={isPending}
                    onClick={() => setStopTarget(m)}
                    title="停止该成员：需要确认"
                  >
                    {pending[m.id] === 'stop' ? <Spinner size={13} /> : <Icon name="stop" size={13} />}
                    停止
                  </button>
                ) : (
                  <span className="member-stopped-note">已停止，不再响应任务</span>
                )}
                <button
                  type="button"
                  className="btn btn-ghost btn-sm member-more"
                  onClick={() => setDetailId(m.id)}
                >
                  详情
                  <Icon name="chevron-right" size={13} />
                </button>
              </div>
            </div>
          );
        })}
      </div>

      {detail ? (
        <MemberTraceDrawer
          projectId={projectId}
          member={detail}
          subscribeTrace={subscribeTrace}
          onClose={() => setDetailId(null)}
        />
      ) : null}

      {stopTarget ? (
        <ConfirmDialog
          title={`停止成员「${stopTarget.name}」？`}
          confirmLabel="确认停止"
          danger
          onClose={() => setStopTarget(null)}
          onConfirm={async () => {
            await api.post(
              `/projects/${encodeURIComponent(projectId)}/members/${encodeURIComponent(stopTarget.id)}/stop`,
            );
            toast(`${stopTarget.name} 已停止`);
            setStopTarget(null);
            await onRefetch();
          }}
        >
          停止后，该成员将不再响应本项目的任务与提及，也不会再被重新唤起。此操作不能通过界面撤销（重新更新团队版本可能重新生成成员）。
        </ConfirmDialog>
      ) : null}
    </div>
  );
}
