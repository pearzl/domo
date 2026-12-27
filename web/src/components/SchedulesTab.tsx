import { useMemo, useState } from 'react';
import type { FormEvent } from 'react';
import type { Member, Schedule } from '../types';
import { api, errorMessage } from '../api';
import { useToast } from './Toast';
import { Modal } from './Modal';
import { ConfirmDialog } from './ConfirmDialog';
import { Chip, EmptyState, ErrorBanner, Spinner } from './ui';
import { Icon } from './Icon';
import { cx, formatDateTime, parseTime, relativeTime } from '../util';

export interface SchedulesTabProps {
  projectId: string;
  schedules: Schedule[];
  members: Member[];
  archived: boolean;
  onRefetch: () => void | Promise<void>;
}

type EditorState = { mode: 'create' } | { mode: 'edit'; schedule: Schedule };

function timingLabel(s: Schedule): string {
  if (s.schedule_type === 'once') return `仅一次 · ${formatDateTime(s.next_run_at)}`;
  if (s.schedule_type === 'daily') return `每天 ${s.daily_time || '09:00'}`;
  const n = Number(s.interval_minutes) || 0;
  if (n >= 60 && n % 60 === 0) return `每 ${n / 60} 小时`;
  return `每 ${n} 分钟`;
}

function toDateTimeLocal(iso?: string): string {
  const d = iso ? new Date(iso) : new Date(Date.now() + 10 * 60_000);
  const safe = Number.isNaN(d.getTime()) ? new Date(Date.now() + 10 * 60_000) : d;
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${safe.getFullYear()}-${pad(safe.getMonth() + 1)}-${pad(safe.getDate())}T${pad(safe.getHours())}:${pad(safe.getMinutes())}`;
}

function nextRunLabel(iso: string): string {
  const t = parseTime(iso);
  if (Number.isNaN(t)) return '—';
  const diff = t - Date.now();
  if (diff <= 0) return '即将执行';
  if (diff < 60_000) return '不到 1 分钟后';
  if (diff < 3_600_000) return `${Math.ceil(diff / 60_000)} 分钟后`;
  if (diff < 86_400_000) return `${Math.ceil(diff / 3_600_000)} 小时后`;
  return formatDateTime(iso);
}

function sortMembersForSelect(members: Member[]): Member[] {
  return [...members].sort((a, b) => {
    const aa = a.kind === 'assistant' ? 0 : 1;
    const bb = b.kind === 'assistant' ? 0 : 1;
    if (aa !== bb) return aa - bb;
    return (a.sort_order ?? 0) - (b.sort_order ?? 0);
  });
}

function defaultMemberId(members: Member[]): string {
  const preferred = members.find((m) => {
    if (m.kind === 'assistant') return false;
    return /(运维|运营|ops|devops)/i.test(`${m.role_key} ${m.name} ${m.title}`);
  });
  if (preferred) return preferred.id;
  const assistant = members.find((m) => m.kind === 'assistant');
  return (assistant || members[0])?.id || '';
}

export function SchedulesTab({ projectId, schedules, members, archived, onRefetch }: SchedulesTabProps) {
  const toast = useToast();
  const [editor, setEditor] = useState<EditorState | null>(null);
  const [actionId, setActionId] = useState<string | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<Schedule | null>(null);

  const memberById = useMemo(() => new Map(members.map((m) => [m.id, m])), [members]);

  const patchSchedule = async (s: Schedule, body: Record<string, unknown>, okMessage: string) => {
    if (actionId) return;
    setActionId(s.id);
    try {
      await api.patch(`/projects/${encodeURIComponent(projectId)}/schedules/${encodeURIComponent(s.id)}`, body);
      toast(okMessage);
      await onRefetch();
    } catch (e) {
      toast(errorMessage(e), 'error');
    } finally {
      setActionId(null);
    }
  };

  const runNow = async (s: Schedule) => {
    if (actionId) return;
    setActionId(s.id);
    try {
      const res = await api.post<{ triggered?: boolean; message?: string }>(
        `/projects/${encodeURIComponent(projectId)}/schedules/${encodeURIComponent(s.id)}/run`,
      );
      toast(res?.message || (res?.triggered === false ? '该定时任务已有待处理触发，已合并' : '已加入成员执行队列'));
      await onRefetch();
    } catch (e) {
      toast(errorMessage(e), 'error');
    } finally {
      setActionId(null);
    }
  };

  return (
    <div className="tab-body schedules-tab">
      <p className="tab-lead">
        定时任务会按设定的间隔、每日时间或一次性时间自动唤醒指定成员执行检查（例如让运维角色定期查看 GitHub
        issue/PR，或成员在执行长任务时给自己定的提醒）。GitHub 等外部操作由该成员配置的 Skills / MCP 与 Agent
        完成；没有新变化时成员会保持静默，需要你拍板或涉及对外动作时会发起决策/审批。
      </p>

      <div className="tab-toolbar">
        <span className="tab-toolbar-info">共 {schedules.length} 个定时任务</span>
        <button
          type="button"
          className="btn btn-primary btn-sm"
          disabled={archived || members.length === 0}
          onClick={() => setEditor({ mode: 'create' })}
          title={archived ? '项目已归档，无法新建定时任务' : undefined}
        >
          <Icon name="plus" size={14} /> 新建定时任务
        </button>
      </div>

      {archived ? (
        <div className="schedule-note">项目已归档，定时任务不会触发；恢复项目后会继续按计划执行。</div>
      ) : null}

      {schedules.length === 0 ? (
        <EmptyState
          icon="clock"
          title="还没有定时任务"
          hint="点击「新建定时任务」，让指定成员按固定间隔或每日时间自动执行检查。"
        />
      ) : (
        <div className="schedule-list">
          {schedules.map((s) => {
            const member = memberById.get(s.member_id);
            const memberBlocked = member ? member.status === 'paused' || member.status === 'stopped' : true;
            const busy = actionId === s.id;
            const oneShotDone = s.schedule_type === 'once' && !s.enabled && !!s.last_run_at;
            return (
              <div key={s.id} className={cx('schedule-card', !s.enabled && 'is-disabled')}>
                <div className="schedule-card-head">
                  <div className="schedule-title-row">
                    <span className="schedule-name">{s.name}</span>
                    <Chip tone={s.enabled ? 'ok' : 'neutral'}>{s.enabled ? '已启用' : oneShotDone ? '已触发' : '已停用'}</Chip>
                  </div>
                  <span className="schedule-member" title={member ? `执行成员：${member.name}` : '成员不存在'}>
                    <Icon name="user" size={12} />
                    {member ? member.name : '未知成员'}
                    {member?.kind === 'assistant' ? ' · 团队助理' : ''}
                  </span>
                </div>

                <div className="schedule-meta">
                  <span className="schedule-meta-item">
                    <Icon name="clock" size={12} /> {timingLabel(s)}
                  </span>
                  {s.enabled ? (
                    <span className="schedule-meta-item" title={formatDateTime(s.next_run_at)}>
                      下次：{nextRunLabel(s.next_run_at)}
                    </span>
                  ) : null}
                  {s.last_run_at ? (
                    <span className="schedule-meta-item" title={formatDateTime(s.last_run_at)}>
                      上次：{relativeTime(s.last_run_at)}
                    </span>
                  ) : (
                    <span className="schedule-meta-item">尚未触发</span>
                  )}
                  {member && memberBlocked ? (
                    <Chip tone="warn">{member.status === 'paused' ? '成员已暂停' : '成员已停止'}</Chip>
                  ) : null}
                </div>

                <div className="schedule-prompt">{s.prompt}</div>

                <div className="schedule-actions">
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    onClick={() => void runNow(s)}
                    disabled={busy || archived || memberBlocked}
                    title={
                      archived
                        ? '项目已归档'
                        : memberBlocked
                          ? '成员当前不可用，无法立即执行'
                          : '立即触发一次（不影响下次定时时间）'
                    }
                  >
                    {busy ? <Spinner size={12} /> : <Icon name="play" size={13} />} 立即执行
                  </button>
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    onClick={() =>
                      void patchSchedule(
                        s,
                        { enabled: !s.enabled },
                        s.enabled ? '定时任务已停用' : '定时任务已启用',
                      )
                    }
                    disabled={busy || archived}
                  >
                    <Icon name={s.enabled ? 'pause' : 'play'} size={13} /> {s.enabled ? '停用' : '启用'}
                  </button>
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    onClick={() => setEditor({ mode: 'edit', schedule: s })}
                    disabled={busy || archived}
                  >
                    <Icon name="edit" size={13} /> 编辑
                  </button>
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm btn-ghost-danger"
                    onClick={() => setDeleteTarget(s)}
                    disabled={busy}
                  >
                    <Icon name="trash" size={13} /> 删除
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {editor ? (
        <ScheduleEditorModal
          projectId={projectId}
          members={members}
          schedule={editor.mode === 'edit' ? editor.schedule : null}
          onClose={() => setEditor(null)}
          onSaved={async () => {
            setEditor(null);
            await onRefetch();
          }}
        />
      ) : null}

      {deleteTarget ? (
        <ConfirmDialog
          title={`删除定时任务「${deleteTarget.name}」？`}
          confirmLabel="确认删除"
          danger
          onClose={() => setDeleteTarget(null)}
          onConfirm={async () => {
            await api.del(
              `/projects/${encodeURIComponent(projectId)}/schedules/${encodeURIComponent(deleteTarget.id)}`,
            );
            toast('定时任务已删除');
            setDeleteTarget(null);
            await onRefetch();
          }}
        >
          删除后不再按计划触发；已经排队但尚未开始执行的该任务触发也会取消。
        </ConfirmDialog>
      ) : null}
    </div>
  );
}

function ScheduleEditorModal({
  projectId,
  members,
  schedule,
  onClose,
  onSaved,
}: {
  projectId: string;
  members: Member[];
  schedule: Schedule | null;
  onClose: () => void;
  onSaved: () => void | Promise<void>;
}) {
  const toast = useToast();
  const isEdit = !!schedule;
  const [name, setName] = useState(schedule?.name || '');
  const [memberId, setMemberId] = useState(schedule?.member_id || defaultMemberId(members));
  const [scheduleType, setScheduleType] = useState<'interval' | 'daily' | 'once'>(
    schedule?.schedule_type === 'daily'
      ? 'daily'
      : schedule?.schedule_type === 'once'
        ? 'once'
        : 'interval',
  );
  const [intervalMinutes, setIntervalMinutes] = useState(
    String(schedule && schedule.schedule_type === 'interval' ? schedule.interval_minutes : 60),
  );
  const [dailyTime, setDailyTime] = useState(schedule?.daily_time || '09:00');
  const [onceAt, setOnceAt] = useState(
    toDateTimeLocal(
      schedule?.schedule_type === 'once' && schedule.enabled ? schedule.next_run_at : undefined,
    ),
  );
  const [prompt, setPrompt] = useState(schedule?.prompt || '');
  const [enabled, setEnabled] = useState(schedule ? schedule.enabled : true);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const orderedMembers = useMemo(() => sortMembersForSelect(members), [members]);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (pending) return;
    if (!name.trim()) {
      setError('请填写定时任务名称');
      return;
    }
    if (!memberId) {
      setError('请选择执行成员');
      return;
    }
    if (!prompt.trim()) {
      setError('请填写定时任务要执行的指令');
      return;
    }
    let minutes = 60;
    if (scheduleType === 'interval') {
      minutes = Number(intervalMinutes);
      if (!Number.isFinite(minutes) || !Number.isInteger(minutes) || minutes < 1 || minutes > 43200) {
        setError('间隔分钟数需为 1 到 43200 之间的整数（最长 30 天）');
        return;
      }
    } else if (scheduleType === 'daily' && !/^\d{2}:\d{2}$/.test(dailyTime)) {
      setError('请选择每日执行时间（HH:MM）');
      return;
    } else if (scheduleType === 'once') {
      const ts = new Date(onceAt).getTime();
      if (!onceAt || Number.isNaN(ts)) {
        setError('请选择一次性执行时间');
        return;
      }
    }
    setPending(true);
    setError(null);
    try {
      const body: Record<string, unknown> = {
        member_id: memberId,
        name: name.trim(),
        prompt: prompt.trim(),
        schedule_type: scheduleType,
        enabled,
      };
      if (scheduleType === 'interval') body.interval_minutes = minutes;
      if (scheduleType === 'daily') body.daily_time = dailyTime;
      if (scheduleType === 'once') body.once_at = new Date(onceAt).toISOString();
      if (isEdit && schedule) {
        await api.patch(
          `/projects/${encodeURIComponent(projectId)}/schedules/${encodeURIComponent(schedule.id)}`,
          body,
        );
        toast('定时任务已保存');
      } else {
        await api.post(`/projects/${encodeURIComponent(projectId)}/schedules`, body);
        toast('定时任务已创建');
      }
      await onSaved();
    } catch (err) {
      setError(errorMessage(err));
      setPending(false);
    }
  };

  return (
    <Modal
      title={isEdit ? '编辑定时任务' : '新建定时任务'}
      subtitle="到点后 DOMO 会向所选成员投递一次触发；成员按自己的岗位职责、Skills / MCP 与 Agent 能力完成检查与处理。"
      size="lg"
      onClose={() => {
        if (!pending) onClose();
      }}
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={onClose} disabled={pending}>
            取消
          </button>
          <button type="submit" form="schedule-editor-form" className="btn btn-primary" disabled={pending}>
            {pending ? <Spinner size={14} /> : <Icon name="check" size={15} />}
            {isEdit ? '保存修改' : '创建定时任务'}
          </button>
        </>
      }
    >
      <form id="schedule-editor-form" className="form-grid" onSubmit={submit}>
        <div className="field field-full">
          <label htmlFor="sch-name">任务名称 *</label>
          <input
            id="sch-name"
            className="input"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="例如：GitHub 每日巡检"
            maxLength={100}
            data-autofocus
          />
        </div>

        <div className="field">
          <label htmlFor="sch-member">执行成员 *</label>
          <select
            id="sch-member"
            className="input"
            value={memberId}
            onChange={(e) => setMemberId(e.target.value)}
          >
            {orderedMembers.map((m) => (
              <option key={m.id} value={m.id}>
                {m.name}
                {m.kind === 'assistant' ? '（团队助理）' : m.title ? `（${m.title}）` : ''}
              </option>
            ))}
          </select>
          <div className="hint">定时触发会直接进入该成员的队列，由它自行判断是否需要汇报或发起决策。</div>
        </div>

        <div className="field">
          <label htmlFor="sch-type">触发方式 *</label>
          <select
            id="sch-type"
            className="input"
            value={scheduleType}
            onChange={(e) =>
              setScheduleType(e.target.value === 'daily' ? 'daily' : e.target.value === 'once' ? 'once' : 'interval')
            }
          >
            <option value="interval">按间隔重复</option>
            <option value="daily">每日固定时间</option>
            <option value="once">仅一次</option>
          </select>
          <div className="hint">按本机时区计算下次执行时间。</div>
        </div>

        {scheduleType === 'interval' ? (
          <div className="field">
            <label htmlFor="sch-interval">间隔分钟数 *</label>
            <input
              id="sch-interval"
              className="input"
              type="number"
              min={1}
              max={43200}
              step={1}
              value={intervalMinutes}
              onChange={(e) => setIntervalMinutes(e.target.value)}
            />
            <div className="hint">例如 60 表示每小时一次；创建后从该间隔开始计算首次执行时间，可用「立即执行」先试跑。</div>
          </div>
        ) : scheduleType === 'daily' ? (
          <div className="field">
            <label htmlFor="sch-daily">每日执行时间 *</label>
            <input
              id="sch-daily"
              className="input"
              type="time"
              value={dailyTime}
              onChange={(e) => setDailyTime(e.target.value)}
            />
            <div className="hint">每天到该时间触发一次；若当天时间已过，则从明天开始。</div>
          </div>
        ) : (
          <div className="field">
            <label htmlFor="sch-once">执行时间 *</label>
            <input
              id="sch-once"
              className="input"
              type="datetime-local"
              value={onceAt}
              onChange={(e) => setOnceAt(e.target.value)}
            />
            <div className="hint">到点触发一次后自动停用；成员可通过工具给自己设定这类一次性提醒。</div>
          </div>
        )}

        <div className="field field-full">
          <label htmlFor="sch-prompt">任务指令 *</label>
          <textarea
            id="sch-prompt"
            className="textarea"
            rows={5}
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
            maxLength={8000}
            placeholder="例如：检查 GitHub 仓库的新 issue 和 PR（上次巡检之后新增的动态），按你的岗位职责判断是否需要回复或处理；涉及对外评论、关闭 issue、提交 PR 等动作先发起审批；有需要我拍板的事项发起决策；没有新变化就保持静默。"
          />
          <div className="hint">
            指令会随触发事项交给该成员。可把仓库地址、检查范围、汇报/审批边界写清楚；长期规则也可放到岗位知识或项目把关规则中。
          </div>
        </div>

        <div className="field field-full">
          <label className="schedule-check">
            <input
              type="checkbox"
              checked={enabled}
              onChange={(e) => setEnabled(e.target.checked)}
            />
            <span>启用该定时任务（取消勾选则会保存但暂不触发）</span>
          </label>
        </div>
      </form>
      {error ? <ErrorBanner message={error} /> : null}
    </Modal>
  );
}
