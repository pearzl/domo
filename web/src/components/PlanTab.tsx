import { useMemo, useState } from 'react';
import type { FormEvent, KeyboardEvent } from 'react';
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

export function PlanTab({ projectId, workItems, members, onRefetch }: PlanTabProps) {
  const [editing, setEditing] = useState<WorkItem | null>(null);
  const [creating, setCreating] = useState(false);

  const memberName = (owner?: string | null): string => {
    if (!owner) return '';
    const m = members.find((x) => String(x.id) === String(owner));
    return m ? m.name : owner;
  };

  const groups = useMemo(() => {
    const keys: string[] = [...WORK_STATUS_ORDER];
    for (const item of workItems) {
      if (!keys.includes(item.status)) keys.push(item.status);
    }
    return keys
      .map((key) => ({ key, items: workItems.filter((w) => w.status === key) }))
      .filter((g) => g.items.length > 0);
  }, [workItems]);

  const counts = useMemo(() => {
    const done = workItems.filter((w) => w.status === 'done').length;
    const active = workItems.filter((w) => w.status === 'in_progress' || w.status === 'blocked').length;
    const todo = workItems.filter((w) => w.status === 'todo').length;
    return { done, active, todo, total: workItems.length };
  }, [workItems]);

  return (
    <div className="tab-body plan-tab">
      <div className="tab-toolbar">
        <div className="plan-summary">
          <span>
            共 <strong>{counts.total}</strong> 项
          </span>
          {counts.active > 0 ? <span className="plan-sum-item is-active">进行中/阻塞 {counts.active}</span> : null}
          {counts.done > 0 ? <span className="plan-sum-item is-done">已完成 {counts.done}</span> : null}
        </div>
        <button type="button" className="btn btn-primary btn-sm" onClick={() => setCreating(true)}>
          <Icon name="plus" size={14} />
          新建事项
        </button>
      </div>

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
            return (
              <section key={group.key} className="plan-group">
                <div className="plan-group-head">
                  <span className={`plan-group-dot tone-${meta.tone}`} />
                  <span className="plan-group-title">{meta.label}</span>
                  <span className="plan-group-count">{group.items.length}</span>
                </div>
                <div className="plan-items">
                  {group.items.map((item) => {
                    const pm = priorityMeta(item.priority);
                    const owner = memberName(item.owner_member_id);
                    const ownerMember = item.owner_member_id
                      ? members.find((x) => String(x.id) === String(item.owner_member_id))
                      : undefined;
                    const ownerStatusMeta = ownerMember
                      ? memberStatusMeta(ownerMember.display_status || ownerMember.status)
                      : null;
                    const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
                      if (e.target !== e.currentTarget) return;
                      if (e.key === 'Escape') {
                        e.currentTarget.blur();
                        return;
                      }
                      if (e.key === 'Enter' || e.key === ' ') {
                        e.preventDefault();
                        setEditing(item);
                      }
                    };
                    return (
                      <div
                        key={item.id}
                        className={cx('plan-item', (item.status === 'done' || item.status === 'cancelled') && 'is-closed')}
                        role="button"
                        tabIndex={0}
                        onClick={() => setEditing(item)}
                        onKeyDown={onKey}
                        aria-label={`编辑事项：${item.title}`}
                      >
                        <div className="plan-item-top">
                          <span className="plan-item-title">{item.title || '未命名事项'}</span>
                        </div>
                        <div className="plan-item-details" role="tooltip">
                          <div className="plan-item-detail-chips">
                            <Chip tone={pm.tone}>{pm.label}</Chip>
                          </div>
                          {item.description ? <p className="plan-item-desc">{item.description}</p> : null}
                          {item.note ? (
                            <div className="plan-item-note">
                              <Icon name="message" size={12} />
                              <span>{item.note}</span>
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
          <select id="wi-status" className="select" value={status} onChange={(e) => setStatus(e.target.value)}>
            {statusOptions.map((s) => (
              <option key={s} value={s}>
                {workStatusMeta(s).label}
              </option>
            ))}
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
            placeholder="补充说明、阻塞原因或下一步动作（可选）"
          />
        </div>
      </form>
      {error ? <ErrorBanner message={error} /> : null}
    </Modal>
  );
}
