import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { CSSProperties, FormEvent, KeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import type { Member, WorkItem } from '../types';
import { api, errorMessage } from '../api';
import { useToast } from './Toast';
import { Modal } from './Modal';
import { Chip, EmptyState, ErrorBanner, Spinner } from './ui';
import { Icon } from './Icon';
import {
  WORK_STATUS_ORDER,
  cx,
  formatDateTime,
  memberStatusMeta,
  priorityMeta,
  relativeTime,
  workStatusMeta,
} from '../util';

export interface PlanTabProps {
  projectId: string;
  workItems: WorkItem[];
  members: Member[];
  onRefetch: () => void | Promise<void>;
}

function waitingOnOf(item: WorkItem): string {
  const explicit = String(item.waiting_on || '').trim().toLowerCase();
  if (explicit === 'user' || explicit === 'team' || explicit === 'external') return explicit;
  if (item.status !== 'blocked' && item.status !== 'in_progress') return '';
  const text = `${item.title || ''} ${item.note || ''}`;
  if (/等待用户|待用户|等待你|用户拍板|用户确认|用户回复|请用户/.test(text)) return 'user';
  if (item.status === 'blocked' && /依赖|等待|内部/.test(text)) return 'team';
  return '';
}

function itemGroupKey(item: WorkItem): string {
  if (item.status === 'in_progress' && waitingOnOf(item) === 'user') return 'blocked';
  return item.status;
}

function workItemDisplayMeta(item: WorkItem): {
  label: string;
  tone: string;
  hint?: string;
  needsUser?: boolean;
} {
  const waiting = waitingOnOf(item);
  if (item.status === 'blocked' || (item.status === 'in_progress' && waiting === 'user')) {
    if (waiting === 'user') {
      return {
        label: '等待你确认',
        tone: 'warn',
        hint: '需要你拍板、确认或补充信息；处理后团队才能继续。',
        needsUser: true,
      };
    }
    if (waiting === 'team') {
      return {
        label: '内部等待',
        tone: 'neutral',
        hint: '等待团队内部依赖或其他成员完成，会自动解除，一般无需你干预。',
      };
    }
    if (waiting === 'external') {
      return {
        label: '等待外部',
        tone: 'info',
        hint: '等待外部条件或资源；如团队需要你协助会另行发起请求。',
      };
    }
    return {
      label: '阻塞',
      tone: 'danger',
      hint: '推进受阻，原因见下方说明；如长时间未推进可在对话里询问团队助理。',
    };
  }
  if (item.status === 'in_progress') {
    return {
      label: '进行中',
      tone: 'info',
      hint: '团队正在推进，一般无需你干预。',
    };
  }
  return { label: workStatusMeta(item.status).label, tone: workStatusMeta(item.status).tone };
}

export function PlanTab({ projectId, workItems, members, onRefetch }: PlanTabProps) {
  const [editing, setEditing] = useState<WorkItem | null>(null);
  const [creating, setCreating] = useState(false);
  const [detailId, setDetailId] = useState<string | null>(null);
  const [detailStyle, setDetailStyle] = useState<CSSProperties | null>(null);
  const detailAnchorRef = useRef<HTMLElement | null>(null);
  const detailCloseTimerRef = useRef<number | null>(null);

  const memberName = (owner?: string | null): string => {
    if (!owner) return '';
    const m = members.find((x) => String(x.id) === String(owner));
    return m ? m.name : owner;
  };

  const clearDetailClose = useCallback(() => {
    if (detailCloseTimerRef.current !== null) {
      window.clearTimeout(detailCloseTimerRef.current);
      detailCloseTimerRef.current = null;
    }
  }, []);

  const positionDetail = useCallback((anchor: HTMLElement) => {
    if (typeof window === 'undefined') return;
    const rect = anchor.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const pad = 8;
    const gap = 8;
    const width = Math.min(Math.max(280, Math.min(rect.width, 420)), Math.max(240, vw - pad * 2));
    let left: number;
    if (rect.left - gap - width >= pad) {
      left = rect.left - gap - width;
    } else if (rect.right + gap + width <= vw - pad) {
      left = rect.right + gap;
    } else {
      left = Math.max(pad, Math.min(rect.left, vw - width - pad));
    }
    const maxTop = Math.max(pad, vh - pad - 320);
    const top = Math.max(pad, Math.min(rect.top, maxTop));
    const maxHeight = Math.max(120, vh - top - pad);
    setDetailStyle({
      position: 'fixed',
      top,
      left,
      width,
      maxHeight,
      overflowY: 'auto',
      overscrollBehavior: 'contain',
      zIndex: 1000,
    });
  }, []);

  const openDetail = useCallback(
    (itemId: string, anchor: HTMLElement) => {
      clearDetailClose();
      detailAnchorRef.current = anchor;
      positionDetail(anchor);
      setDetailId(itemId);
    },
    [clearDetailClose, positionDetail],
  );

  const scheduleCloseDetail = useCallback(() => {
    clearDetailClose();
    detailCloseTimerRef.current = window.setTimeout(() => {
      detailCloseTimerRef.current = null;
      setDetailId(null);
    }, 140);
  }, [clearDetailClose]);

  useEffect(() => {
    if (!detailId) return;
    const onScrollOrResize = () => {
      const anchor = detailAnchorRef.current;
      if (anchor && anchor.isConnected) positionDetail(anchor);
      else setDetailId(null);
    };
    const onKeyDown = (e: globalThis.KeyboardEvent) => {
      if (e.key === 'Escape') {
        clearDetailClose();
        setDetailId(null);
      }
    };
    window.addEventListener('scroll', onScrollOrResize, true);
    window.addEventListener('resize', onScrollOrResize);
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('scroll', onScrollOrResize, true);
      window.removeEventListener('resize', onScrollOrResize);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [detailId, positionDetail, clearDetailClose]);

  useEffect(() => () => clearDetailClose(), [clearDetailClose]);

  const groups = useMemo(() => {
    const keys: string[] = [...WORK_STATUS_ORDER];
    for (const item of workItems) {
      const key = itemGroupKey(item);
      if (!keys.includes(key)) keys.push(key);
    }
    return keys
      .map((key) => ({ key, items: workItems.filter((w) => itemGroupKey(w) === key) }))
      .filter((g) => g.items.length > 0);
  }, [workItems]);

  const counts = useMemo(() => {
    const done = workItems.filter((w) => w.status === 'done').length;
    const todo = workItems.filter((w) => w.status === 'todo').length;
    let inProgress = 0;
    let waitingUser = 0;
    let internalWaiting = 0;
    let externalWaiting = 0;
    let blockedOther = 0;
    for (const w of workItems) {
      const waiting = waitingOnOf(w);
      if (w.status === 'in_progress' && waiting !== 'user') {
        inProgress += 1;
        continue;
      }
      if (w.status === 'blocked' || (w.status === 'in_progress' && waiting === 'user')) {
        if (waiting === 'user') waitingUser += 1;
        else if (waiting === 'team') internalWaiting += 1;
        else if (waiting === 'external') externalWaiting += 1;
        else blockedOther += 1;
      }
    }
    return { done, todo, inProgress, waitingUser, internalWaiting, externalWaiting, blockedOther, total: workItems.length };
  }, [workItems]);

  const detailItem = detailId ? workItems.find((w) => w.id === detailId) || null : null;

  const renderItemDetails = (item: WorkItem) => {
    const pm = priorityMeta(item.priority);
    const sm = workItemDisplayMeta(item);
    const waiting = waitingOnOf(item);
    const owner = memberName(item.owner_member_id);
    const ownerMember = item.owner_member_id
      ? members.find((x) => String(x.id) === String(item.owner_member_id))
      : undefined;
    const ownerStatus = ownerMember ? ownerMember.display_status || ownerMember.status : '';
    const ownerStatusMeta = ownerMember ? memberStatusMeta(ownerStatus) : null;
    return (
      <>
        <div className="plan-item-detail-chips">
          <Chip tone={pm.tone}>{pm.label}</Chip>
          <Chip tone={sm.tone}>{sm.label}</Chip>
        </div>
        {item.description ? <p className="plan-item-desc">{item.description}</p> : null}
        {item.note ? (
          <div className={cx('plan-item-note', (item.status === 'blocked' || waiting === 'user') && 'is-reason')}>
            <Icon name={waiting === 'user' ? 'alert' : 'message'} size={12} />
            <span>
              {item.status === 'blocked' ? '原因：' : waiting === 'user' ? '等待说明：' : ''}
              {item.note}
            </span>
          </div>
        ) : null}
        {sm.hint && (item.status === 'blocked' || item.status === 'in_progress') ? (
          <div
            className={cx(
              'plan-wait-hint',
              sm.needsUser ? 'is-needs-user' : waiting === 'team' || waiting === 'external' ? 'is-internal' : 'is-normal',
            )}
          >
            <Icon name={sm.needsUser ? 'alert' : 'info'} size={12} />
            <span>
              {sm.needsUser ? '需要你处理：' : ''}
              {sm.hint}
              {item.status === 'in_progress' && ownerStatus === 'idle'
                ? ' 当前负责人处于待命/排队状态，通常是等待下一轮调度或项目已暂停。'
                : ''}
            </span>
          </div>
        ) : null}
        <div className="plan-item-meta">
          {owner ? (
            <span className="plan-owner">
              <Icon name="user" size={12} />
              {owner}
              {ownerStatusMeta && item.status !== 'done' && item.status !== 'cancelled' ? (
                <span className={`plan-owner-status tone-${ownerStatusMeta.tone}`}>
                  · {ownerStatusMeta.label}
                </span>
              ) : null}
            </span>
          ) : (
            <span className="plan-owner is-empty">未指派</span>
          )}
          <span className="plan-updated" title={formatDateTime(item.updated_at)}>
            更新于 {relativeTime(item.updated_at)}
          </span>
          <span className="plan-edit-hint">
            <Icon name="edit" size={12} /> 编辑
          </span>
        </div>
      </>
    );
  };

  return (
    <div className="tab-body plan-tab">
      <div className="tab-toolbar">
        <div className="plan-summary">
          <span>
            共 <strong>{counts.total}</strong> 项
          </span>
          {counts.inProgress > 0 ? <span className="plan-sum-item is-progress">进行中 {counts.inProgress}</span> : null}
          {counts.waitingUser > 0 ? <span className="plan-sum-item is-needs-user">等待你确认 {counts.waitingUser}</span> : null}
          {counts.internalWaiting > 0 ? <span className="plan-sum-item is-internal">内部等待 {counts.internalWaiting}</span> : null}
          {counts.externalWaiting > 0 ? <span className="plan-sum-item is-internal">等待外部 {counts.externalWaiting}</span> : null}
          {counts.blockedOther > 0 ? <span className="plan-sum-item is-blocked">阻塞 {counts.blockedOther}</span> : null}
          {counts.done > 0 ? <span className="plan-sum-item is-done">已完成 {counts.done}</span> : null}
        </div>
        <button type="button" className="btn btn-primary btn-sm" onClick={() => setCreating(true)}>
          <Icon name="plus" size={14} />
          新建事项
        </button>
      </div>
      {workItems.length > 0 ? (
        <p className="plan-legend">
          「进行中」由团队推进，一般无需你干预；「等待你确认」需要你拍板或补充信息；「内部等待」是团队内部依赖，会自动解除。
        </p>
      ) : null}

      {workItems.length === 0 ? (
        <EmptyState
          icon="list"
          title="计划还是空的"
          hint="团队助理会根据项目目标拆解任务并在这里维护计划。你也可以手动添加事项，提醒团队关注。"
          action={
            <button type="button" className="btn btn-secondary btn-sm" onClick={() => setCreating(true)}>
              <Icon name="plus" size={14} /> 新建事项
            </button>
          }
        />
      ) : (
        <div className="plan-groups">
          {groups.map((group) => {
            const meta = workStatusMeta(group.key);
            const groupLabel = group.key === 'blocked' ? '等待 / 阻塞' : meta.label;
            return (
              <section key={group.key} className="plan-group">
                <div className="plan-group-head">
                  <span className={`plan-group-dot tone-${meta.tone}`} />
                  <span className="plan-group-title">{groupLabel}</span>
                  <span className="plan-group-count">{group.items.length}</span>
                </div>
                <div className="plan-items">
                  {group.items.map((item) => {
                    const pm = priorityMeta(item.priority);
                    const sm = workItemDisplayMeta(item);
                    const waiting = waitingOnOf(item);
                    const owner = memberName(item.owner_member_id);
                    const ownerMember = item.owner_member_id
                      ? members.find((x) => String(x.id) === String(item.owner_member_id))
                      : undefined;
                    const ownerStatus = ownerMember ? ownerMember.display_status || ownerMember.status : '';
                    const ownerStatusMeta = ownerMember ? memberStatusMeta(ownerStatus) : null;
                    const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
                      if (e.target !== e.currentTarget) return;
                      if (e.key === 'Escape') {
                        clearDetailClose();
                        setDetailId(null);
                        e.currentTarget.blur();
                        return;
                      }
                      if (e.key === 'Enter' || e.key === ' ') {
                        e.preventDefault();
                        clearDetailClose();
                        setDetailId(null);
                        setEditing(item);
                      }
                    };
                    return (
                      <div
                        key={item.id}
                        className={cx('plan-item', (item.status === 'done' || item.status === 'cancelled') && 'is-closed')}
                        role="button"
                        tabIndex={0}
                        onClick={() => {
                          clearDetailClose();
                          setDetailId(null);
                          setEditing(item);
                        }}
                        onMouseEnter={(e) => openDetail(item.id, e.currentTarget)}
                        onMouseLeave={scheduleCloseDetail}
                        onFocus={(e) => {
                          if (e.target === e.currentTarget) openDetail(item.id, e.currentTarget);
                        }}
                        onBlur={(e) => {
                          if (!e.currentTarget.contains(e.relatedTarget as Node | null)) scheduleCloseDetail();
                        }}
                        onKeyDown={onKey}
                        aria-label={`编辑事项：${item.title}`}
                      >
                        <div className="plan-item-top">
                          <span className="plan-item-title">{item.title || '未命名事项'}</span>
                        </div>
                      </div>
                    );
                  })}
                </div>
              </section>
            );
          })}
        </div>
      )}

      {detailItem && detailStyle
        ? createPortal(
            <div
              className="plan-item-details is-floating"
              role="tooltip"
              style={detailStyle}
              onMouseEnter={clearDetailClose}
              onMouseLeave={scheduleCloseDetail}
            >
              {renderItemDetails(detailItem)}
            </div>,
            document.body,
          )
        : null}

      {creating || editing ? (
        <WorkItemModal
          projectId={projectId}
          workItem={editing}
          members={members}
          onClose={() => {
            setCreating(false);
            setEditing(null);
          }}
          onSaved={async () => {
            setCreating(false);
            setEditing(null);
            await onRefetch();
          }}
        />
      ) : null}
    </div>
  );
}

function WorkItemModal({
  projectId,
  workItem,
  members,
  onClose,
  onSaved,
}: {
  projectId: string;
  workItem: WorkItem | null;
  members: Member[];
  onClose: () => void;
  onSaved: () => void | Promise<void>;
}) {
  const toast = useToast();
  const [title, setTitle] = useState(workItem?.title || '');
  const [description, setDescription] = useState(workItem?.description || '');
  const [status, setStatus] = useState(workItem?.status || 'todo');
  const [waitingOn, setWaitingOn] = useState(workItem?.waiting_on || '');
  const [owner, setOwner] = useState(workItem?.owner_member_id || '');
  const [priority, setPriority] = useState(workItem?.priority || 'normal');
  const [note, setNote] = useState(workItem?.note || '');
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const ownerInList = !owner || members.some((m) => m.id === owner);
  const statusOptions: string[] = [...WORK_STATUS_ORDER];
  if (status && !statusOptions.includes(status)) statusOptions.push(status);
  const priorityOptions: string[] = ['low', 'normal', 'high', 'urgent'];
  if (priority && !priorityOptions.includes(priority)) priorityOptions.push(priority);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (pending) return;
    if (!title.trim()) {
      setError('请填写事项标题');
      return;
    }
    setPending(true);
    setError(null);
    try {
      const body: Record<string, unknown> = {
        title: title.trim(),
        description: description.trim(),
        status,
        waiting_on: status === 'blocked' ? waitingOn : '',
        owner: owner || '',
        priority,
        note: note.trim(),
      };
      if (workItem) body.id = workItem.id;
      await api.post(`/projects/${encodeURIComponent(projectId)}/work-items`, body);
      toast(workItem ? '事项已更新' : '事项已创建');
      await onSaved();
    } catch (err) {
      setError(errorMessage(err));
      setPending(false);
    }
  };

  return (
    <Modal
      title={workItem ? '编辑事项' : '新建事项'}
      subtitle={workItem ? '修改后的计划会同步给团队参考' : '添加一个需要团队推进或关注的事项'}
      size="md"
      onClose={() => {
        if (!pending) onClose();
      }}
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={onClose} disabled={pending}>
            取消
          </button>
          <button type="submit" form="work-item-form" className="btn btn-primary" disabled={pending}>
            {pending ? <Spinner size={14} /> : <Icon name="check" size={15} />}
            {workItem ? '保存修改' : '创建事项'}
          </button>
        </>
      }
    >
      <form id="work-item-form" className="form-grid" onSubmit={submit}>
        <div className="field field-full">
          <label htmlFor="wi-title">标题 *</label>
          <input
            id="wi-title"
            className="input"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            placeholder="例如：输出首页改版的原型并评审"
            data-autofocus
            maxLength={200}
          />
        </div>
        <div className="field field-full">
          <label htmlFor="wi-desc">描述</label>
          <textarea
            id="wi-desc"
            className="textarea"
            rows={3}
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            placeholder="补充背景、验收标准或注意事项（可选）"
          />
        </div>
        <div className="field">
          <label htmlFor="wi-status">状态</label>
          <select
            id="wi-status"
            className="select"
            value={status}
            onChange={(e) => {
              const next = e.target.value;
              setStatus(next);
              if (next !== 'blocked') setWaitingOn('');
            }}
          >
            {statusOptions.map((s) => (
              <option key={s} value={s}>
                {workStatusMeta(s).label}
              </option>
            ))}
          </select>
        </div>
        <div className="field">
          <label htmlFor="wi-waiting">等待 / 阻塞对象</label>
          <select id="wi-waiting" className="select" value={waitingOn} onChange={(e) => setWaitingOn(e.target.value)}>
            <option value="">不适用</option>
            <option value="user">需要你处理（拍板/确认/补充信息）</option>
            <option value="team">团队内部依赖（可自行解除）</option>
            <option value="external">外部条件/资源</option>
          </select>
        </div>
        <div className="field">
          <label htmlFor="wi-priority">优先级</label>
          <select id="wi-priority" className="select" value={priority} onChange={(e) => setPriority(e.target.value)}>
            {priorityOptions.map((p) => (
              <option key={p} value={p}>
                {priorityMeta(p).label}
              </option>
            ))}
          </select>
        </div>
        <div className="field field-full">
          <label htmlFor="wi-owner">负责人</label>
          <select id="wi-owner" className="select" value={owner || ''} onChange={(e) => setOwner(e.target.value)}>
            <option value="">未指派</option>
            {!ownerInList ? <option value={owner}>{`${owner}（当前值）`}</option> : null}
            {members.map((m) => (
              <option key={m.id} value={m.id}>
                {m.name}
                {m.title ? ` · ${m.title}` : ''}
                {m.kind === 'assistant' ? '（团队助理）' : ''}
              </option>
            ))}
          </select>
        </div>
        <div className="field field-full">
          <label htmlFor="wi-note">备注</label>
          <textarea
            id="wi-note"
            className="textarea"
            rows={2}
            value={note}
            onChange={(e) => setNote(e.target.value)}
            placeholder="补充说明、阻塞原因或下一步动作（标记为阻塞/等待时建议写清具体原因）"
          />
        </div>
      </form>
      {error ? <ErrorBanner message={error} /> : null}
    </Modal>
  );
}
