import { useMemo, useState } from 'react';
import type { KeyboardEvent } from 'react';
import type { Member } from '../types';
import { api, errorMessage } from '../api';
import { useToast } from './Toast';
import { Avatar, Chip, EmptyState, Spinner } from './ui';
import { Icon } from './Icon';
import { ConfirmDialog } from './ConfirmDialog';
import { Modal } from './Modal';
import { formatDateTime, memberStatusMeta, relativeTime } from '../util';

export interface TeamTabProps {
  projectId: string;
  members: Member[];
  onRefetch: () => void | Promise<void>;
}

type MemberAction = 'pause' | 'resume' | 'stop';

export function TeamTab({ projectId, members, onRefetch }: TeamTabProps) {
  const toast = useToast();
  const [pending, setPending] = useState<Record<string, MemberAction | undefined>>({});
  const [detailId, setDetailId] = useState<string | null>(null);
  const [stopTarget, setStopTarget] = useState<Member | null>(null);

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
      <p className="tab-lead">项目成员来自绑定的团队快照，各自拥有独立的会话与上下文。状态说明：工作中=正在执行轮次；推进中=名下有进行中事项；等待你处理=需要你拍板或补充信息；待命=当前没有待执行事项。点击成员卡片查看完整职责。</p>
      <div className="member-list">
        {sorted.map((m) => {
          const effectiveStatus = m.display_status || m.status;
          const statusMeta = memberStatusMeta(effectiveStatus);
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
                  className={`chip chip-${statusMeta.tone} member-status ${effectiveStatus === 'working' || effectiveStatus === 'assigned' || effectiveStatus === 'waiting_user' ? 'is-working' : ''}`}
                  title={
                    effectiveStatus === 'waiting_user'
                      ? '名下有等待你拍板/确认/补充信息的事项，需要你处理'
                      : effectiveStatus === 'assigned'
                        ? '名下有进行中任务，当前未在执行轮次（可能排队等待下一步调度）'
                        : undefined
                  }
                >
                  <span className="status-dot" />
                  {statusMeta.label}
                </span>
              </div>

              {m.current_work ? (
                <div className="member-current">
                  <span className="member-current-label">
                    {effectiveStatus === 'working'
                      ? '当前工作'
                      : effectiveStatus === 'waiting_user'
                        ? '等待你处理'
                        : effectiveStatus === 'assigned'
                          ? '名下事项'
                          : '最近任务'}
                  </span>
                  <span className="member-current-text">{m.current_work}</span>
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
        <Modal
          title={
            <span className="member-detail-title">
              <Avatar name={detail.name} size={34} assistant={detail.kind === 'assistant'} />
              <span>
                {detail.name}
                <span className="member-detail-sub">
                  {detail.title || '团队成员'}
                  {detail.kind === 'assistant' ? ' · 团队助理' : ''}
                </span>
              </span>
            </span>
          }
          size="lg"
          onClose={() => setDetailId(null)}
          footer={
            <button type="button" className="btn btn-secondary" onClick={() => setDetailId(null)}>
              关闭
            </button>
          }
        >
          <div className="detail-status-row">
            {(() => {
              const meta = memberStatusMeta(detail.display_status || detail.status);
              return (
                <span className={`chip chip-${meta.tone}`}>
                  <span className="status-dot" />
                  {meta.label}
                </span>
              );
            })()}
            {detail.model ? <Chip tone="muted" icon="zap">{detail.model}</Chip> : null}
            {detail.role_key ? <Chip tone="neutral">标识：{detail.role_key}</Chip> : null}
            {detail.last_active_at ? (
              <span className="muted small" title={formatDateTime(detail.last_active_at)}>
                最近活跃：{relativeTime(detail.last_active_at)}
              </span>
            ) : null}
          </div>

          {detail.current_work ? (
            <div className="detail-block detail-current">
              <div className="detail-label">当前工作</div>
              <div>{detail.current_work}</div>
            </div>
          ) : null}

          <DetailText label="岗位说明" value={detail.description} />
          <DetailText label="职责清单" value={detail.responsibilities} />
          <DetailText label="工作方式" value={detail.working_style} />
          <DetailText label="岗位知识" value={detail.knowledge} />

          {(detail.skills || []).length > 0 || (detail.mcp || []).length > 0 ? (
            <div className="detail-grid-2">
              <div>
                <div className="detail-label">Skills</div>
                <div className="chip-row">
                  {(detail.skills || []).length ? (
                    (detail.skills || []).map((s) => (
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
                  {(detail.mcp || []).length ? (
                    (detail.mcp || []).map((s) => (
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

          {detail.agent_profile_id ? (
            <div className="detail-agent muted small">
              <Icon name="terminal" size={13} /> Agent 配置 ID：<code>{detail.agent_profile_id}</code>
            </div>
          ) : null}
        </Modal>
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

function DetailText({ label, value }: { label: string; value?: string | null }) {
  if (!value || !value.trim()) return null;
  return (
    <div className="detail-block">
      <div className="detail-label">{label}</div>
      <div className="detail-text">{value}</div>
    </div>
  );
}
