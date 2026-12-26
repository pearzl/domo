import { useMemo, useState } from 'react';
import type { FormEvent } from 'react';
import type { Memory } from '../types';
import { api, errorMessage } from '../api';
import { useToast } from './Toast';
import { Chip, EmptyState, ErrorBanner, Spinner } from './ui';
import { Icon } from './Icon';
import { MemoryBudgetBar } from './MemoryBudgetBar';
import {
  auditWarnings,
  checkMemoryBudget,
  MEMORY_MAX_CHARS,
  MEMORY_SUGGEST_CHARS,
  memoryBudgetStats,
  memoryChars,
  memoryStatus,
  memoryStatusMeta,
  sortActiveMemories,
  sortInactiveMemories,
} from '../memoryGovernance';
import { cx, formatDateTime, relativeTime, scopeMeta, truncate } from '../util';

export interface MemoriesTabProps {
  projectId: string;
  memories: Memory[];
  onRefetch: () => void | Promise<void>;
}

const CATEGORY_SUGGESTIONS = ['项目事实', '目标与范围', '约束条件', '已定决策', '关键经验', '风险与注意事项'];

interface MemoryWriteResponse {
  memory?: Memory;
  hints?: string[];
}

function Hints({ hints }: { hints: string[] }) {
  if (!hints.length) return null;
  return (
    <div className="memory-hints" role="status">
      <Icon name="info" size={13} />
      <ul>
        {hints.map((h, idx) => (
          <li key={idx}>{h}</li>
        ))}
      </ul>
    </div>
  );
}

function AuditWarnings({ warnings }: { warnings: string[] }) {
  if (!warnings.length) return null;
  return (
    <div className="memory-audit-warning" role="status">
      <Icon name="alert" size={14} />
      <div>
        {warnings.map((w, idx) => (
          <div key={idx}>{w}</div>
        ))}
      </div>
    </div>
  );
}

export function MemoriesTab({ projectId, memories, onRefetch }: MemoriesTabProps) {
  const toast = useToast();
  const [category, setCategory] = useState('');
  const [content, setContent] = useState('');
  const [source, setSource] = useState('');
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [addHints, setAddHints] = useState<string[]>([]);

  const [editingId, setEditingId] = useState<string | null>(null);
  const [editCategory, setEditCategory] = useState('');
  const [editContent, setEditContent] = useState('');
  const [savingEdit, setSavingEdit] = useState(false);
  const [editError, setEditError] = useState<string | null>(null);
  const [editHints, setEditHints] = useState<string[]>([]);
  const [actionId, setActionId] = useState<string | null>(null);

  const projectMemories = useMemo(() => memories.filter((m) => m.scope === 'project'), [memories]);
  const teamMemories = useMemo(() => memories.filter((m) => m.scope === 'team'), [memories]);
  const userMemories = useMemo(() => memories.filter((m) => m.scope === 'user'), [memories]);

  const projectActive = useMemo(() => sortActiveMemories(projectMemories), [projectMemories]);
  const projectInactive = useMemo(() => sortInactiveMemories(projectMemories), [projectMemories]);
  const teamActive = useMemo(() => sortActiveMemories(teamMemories), [teamMemories]);
  const teamInactive = useMemo(() => sortInactiveMemories(teamMemories), [teamMemories]);
  const userActive = useMemo(() => sortActiveMemories(userMemories), [userMemories]);
  const userInactive = useMemo(() => sortInactiveMemories(userMemories), [userMemories]);

  const projectBudget = useMemo(() => memoryBudgetStats('project', projectMemories), [projectMemories]);
  const addBlockedByBudget = projectBudget.level === 'full' || projectBudget.level === 'exceeded';
  const contentWarnings = useMemo(() => auditWarnings(content), [content]);
  const editWarnings = useMemo(() => auditWarnings(editContent), [editContent]);

  const targetLabel = (m: Memory): string => {
    const target = m.superseded_by ? memories.find((x) => x.id === m.superseded_by) : undefined;
    if (target) return `已被新记忆替代：${truncate(target.content, 36)}`;
    return m.superseded_by ? `已被记忆 ${m.superseded_by} 替代` : '已被新记忆替代';
  };

  const startEdit = (m: Memory) => {
    setEditingId(m.id);
    setEditCategory(m.category || '');
    setEditContent(m.content || '');
    setEditError(null);
    setEditHints([]);
  };

  const cancelEdit = () => {
    setEditingId(null);
    setEditError(null);
    setEditHints([]);
    setSavingEdit(false);
  };

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (pending) return;
    const trimmed = content.trim();
    if (!trimmed) {
      setError('请填写记忆内容');
      return;
    }
    const budgetCheck = checkMemoryBudget('project', projectMemories, trimmed, null);
    if (!budgetCheck.ok) {
      setError(budgetCheck.reason);
      return;
    }
    setPending(true);
    setError(null);
    setAddHints([]);
    try {
      const body: Record<string, unknown> = { scope: 'project', content: trimmed };
      if (category.trim()) body.category = category.trim();
      if (source.trim()) body.source = source.trim();
      const res = await api.post<MemoryWriteResponse>(
        `/projects/${encodeURIComponent(projectId)}/memories`,
        body,
      );
      setContent('');
      setSource('');
      setAddHints(Array.isArray(res?.hints) ? res.hints : []);
      toast('已添加项目记忆');
      await onRefetch();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setPending(false);
    }
  };

  const saveEdit = async (m: Memory) => {
    if (savingEdit) return;
    const trimmed = editContent.trim();
    if (!trimmed) {
      setEditError('内容不能为空');
      return;
    }
    const budgetCheck = checkMemoryBudget('project', projectMemories, trimmed, m.id);
    if (!budgetCheck.ok) {
      setEditError(budgetCheck.reason);
      return;
    }
    setSavingEdit(true);
    setEditError(null);
    setEditHints([]);
    try {
      const res = await api.patch<MemoryWriteResponse>(
        `/projects/${encodeURIComponent(projectId)}/memories/${encodeURIComponent(m.id)}`,
        {
          category: editCategory.trim() || m.category || '事实',
          content: trimmed,
        },
      );
      setEditHints(Array.isArray(res?.hints) ? res.hints : []);
      toast('已更新项目记忆');
      setEditingId(null);
      await onRefetch();
    } catch (err) {
      setEditError(errorMessage(err));
    } finally {
      setSavingEdit(false);
    }
  };

  const patchProjectMemory = async (
    m: Memory,
    patch: Record<string, unknown>,
    successMsg: string,
    restoring = false,
  ) => {
    if (actionId) return;
    if (restoring) {
      const budgetCheck = checkMemoryBudget('project', projectMemories, m.content, null);
      if (!budgetCheck.ok) {
        toast(budgetCheck.reason, 'error');
        return;
      }
    }
    setActionId(m.id);
    try {
      await api.patch(
        `/projects/${encodeURIComponent(projectId)}/memories/${encodeURIComponent(m.id)}`,
        patch,
      );
      toast(successMsg);
      if (editingId === m.id) cancelEdit();
      await onRefetch();
    } catch (err) {
      toast(errorMessage(err), 'error');
    } finally {
      setActionId(null);
    }
  };

  const renderCardFoot = (m: Memory) => (
    <div className="memory-foot">
      {m.source ? (
        <span className="memory-foot-item">
          <Icon name="link" size={12} /> 来源：{m.source}
        </span>
      ) : null}
      {m.updated_by ? (
        <span className="memory-foot-item">
          <Icon name="user" size={12} /> {m.updated_by}
        </span>
      ) : null}
      <span className="memory-foot-item" title={formatDateTime(m.updated_at || m.created_at)}>
        <Icon name="clock" size={12} /> 更新于 {formatDateTime(m.updated_at || m.created_at)}
      </span>
    </div>
  );

  const renderInactiveNotes = (m: Memory) => {
    const status = memoryStatus(m);
    if (status === 'superseded') {
      return <div className="memory-state-note is-superseded">{targetLabel(m)}</div>;
    }
    if (status === 'archived' && m.archived_at) {
      return <div className="memory-state-note">归档于 {formatDateTime(m.archived_at)}</div>;
    }
    return null;
  };

  const renderProjectCard = (m: Memory, inactive = false) => {
    const status = memoryStatus(m);
    const sm = scopeMeta(m.scope);
    if (!inactive && status === 'active' && editingId === m.id) {
      return (
        <div key={m.id} className="memory-card is-editing">
          <form
            className="memory-edit-form"
            onSubmit={(e) => {
              e.preventDefault();
              void saveEdit(m);
            }}
          >
            <div className="field">
              <label htmlFor={`mem-edit-cat-${m.id}`}>分类</label>
              <input
                id={`mem-edit-cat-${m.id}`}
                className="input"
                list="memory-category-suggestions"
                value={editCategory}
                onChange={(e) => setEditCategory(e.target.value)}
                placeholder="例如：约束条件"
                maxLength={60}
                disabled={savingEdit}
                data-autofocus
              />
            </div>
            <div className="field">
              <label htmlFor={`mem-edit-content-${m.id}`}>内容</label>
              <textarea
                id={`mem-edit-content-${m.id}`}
                className="textarea"
                rows={4}
                value={editContent}
                onChange={(e) => setEditContent(e.target.value)}
                maxLength={MEMORY_MAX_CHARS}
                disabled={savingEdit}
              />
              <div className="memory-char-row">
                <span>
                  {memoryChars(editContent)}/{MEMORY_MAX_CHARS} 字
                </span>
                <span className="muted small">建议 ≤{MEMORY_SUGGEST_CHARS} 字，一条一事</span>
              </div>
            </div>
            <AuditWarnings warnings={editWarnings} />
            <Hints hints={editHints} />
            {editError ? <ErrorBanner message={editError} /> : null}
            <div className="memory-edit-actions">
              <button type="button" className="btn btn-secondary btn-sm" onClick={cancelEdit} disabled={savingEdit}>
                取消
              </button>
              <button
                type="submit"
                className="btn btn-primary btn-sm"
                disabled={savingEdit || !editContent.trim()}
              >
                {savingEdit ? <Spinner size={13} /> : <Icon name="check" size={14} />}
                保存修改
              </button>
            </div>
          </form>
        </div>
      );
    }
    const st = memoryStatusMeta(status);
    const isInactive = status !== 'active';
    return (
      <div
        key={m.id}
        className={cx(
          'memory-card',
          isInactive && 'is-readonly',
          status === 'archived' && 'is-archived',
          status === 'superseded' && 'is-superseded',
        )}
      >
        <div className="memory-card-head">
          <div className="memory-card-tags">
            <Chip tone={sm.tone}>{sm.label}</Chip>
            {m.category ? <Chip tone="neutral">{m.category}</Chip> : null}
            {isInactive ? <Chip tone={st.tone}>{st.label}</Chip> : null}
            {status === 'active' && m.pinned ? <Chip tone="primary">已置顶</Chip> : null}
          </div>
          <span className="memory-time" title={formatDateTime(m.updated_at || m.created_at)}>
            {relativeTime(m.updated_at || m.created_at)}
          </span>
        </div>
        <div className="memory-content">{m.content}</div>
        {renderInactiveNotes(m)}
        {renderCardFoot(m)}
        <div className="memory-card-actions">
          {status === 'active' ? (
            <>
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={() => startEdit(m)}
                disabled={actionId === m.id}
              >
                <Icon name="edit" size={13} /> 编辑
              </button>
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={() =>
                  void patchProjectMemory(m, { pinned: !m.pinned }, m.pinned ? '已取消置顶' : '已置顶')
                }
                disabled={actionId === m.id}
              >
                <Icon name="flag" size={13} /> {m.pinned ? '取消置顶' : '置顶'}
              </button>
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={() => void patchProjectMemory(m, { status: 'archived' }, '已归档到只读区')}
                disabled={actionId === m.id}
              >
                <Icon name="archive" size={13} /> 归档
              </button>
            </>
          ) : (
            <>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void patchProjectMemory(m, { status: 'active' }, '已恢复为生效记忆', true)}
                disabled={actionId === m.id}
              >
                {actionId === m.id ? <Spinner size={12} /> : <Icon name="rollback" size={13} />}
                恢复为有效
              </button>
              <span className="memory-readonly-tag">只读保留</span>
            </>
          )}
        </div>
      </div>
    );
  };

  const renderReadOnlyCard = (m: Memory) => {
    const status = memoryStatus(m);
    const sm = scopeMeta(m.scope);
    const st = memoryStatusMeta(status);
    return (
      <div
        key={m.id}
        className={cx(
          'memory-card',
          'is-readonly',
          status === 'archived' && 'is-archived',
          status === 'superseded' && 'is-superseded',
        )}
      >
        <div className="memory-card-head">
          <div className="memory-card-tags">
            <Chip tone={sm.tone}>{sm.label}</Chip>
            {m.category ? <Chip tone="neutral">{m.category}</Chip> : null}
            {status !== 'active' ? <Chip tone={st.tone}>{st.label}</Chip> : null}
            {status === 'active' && m.pinned ? <Chip tone="primary">已置顶</Chip> : null}
          </div>
          <span className="memory-time" title={formatDateTime(m.updated_at || m.created_at)}>
            {relativeTime(m.updated_at || m.created_at)}
          </span>
        </div>
        <div className="memory-content">{m.content}</div>
        {renderInactiveNotes(m)}
        {renderCardFoot(m)}
      </div>
    );
  };

  return (
    <div className="tab-body memories-tab">
      <p className="tab-lead">
        记忆只放长期有效、会改变后续行为的事实/约束/已定决策/偏好；测试结论、验收记录、commit 哈希、台账状态属于审计留档，请写到 QA
        报告、产物、台账或活动。团队会自行整理，你也可以在这里维护项目记忆。
      </p>

      <MemoryBudgetBar scope="project" memories={projectMemories} />

      <form className="memory-form" onSubmit={submit}>
        <div className="memory-form-row">
          <div className="field memory-cat-field">
            <label htmlFor="mem-category">项目记忆分类（可选）</label>
            <input
              id="mem-category"
              className="input"
              list="memory-category-suggestions"
              value={category}
              onChange={(e) => setCategory(e.target.value)}
              placeholder="例如：约束条件"
              maxLength={60}
            />
            <datalist id="memory-category-suggestions">
              {CATEGORY_SUGGESTIONS.map((c) => (
                <option key={c} value={c} />
              ))}
            </datalist>
          </div>
          <div className="field">
            <label htmlFor="mem-source">来源（可选）</label>
            <input
              id="mem-source"
              className="input"
              value={source}
              onChange={(e) => setSource(e.target.value)}
              placeholder="例如：用户确认 / issue-ledger"
              maxLength={80}
            />
          </div>
        </div>
        <div className="field">
          <label htmlFor="mem-content">内容</label>
          <textarea
            id="mem-content"
            className="textarea"
            rows={3}
            value={content}
            onChange={(e) => setContent(e.target.value)}
            maxLength={MEMORY_MAX_CHARS}
            placeholder="例如：所有对外文案在发布前必须先经过我确认；项目不引入新的付费依赖。"
          />
          <div className="memory-char-row">
            <span>
              {memoryChars(content)}/{MEMORY_MAX_CHARS} 字
            </span>
            <span className="muted small">建议 ≤{MEMORY_SUGGEST_CHARS} 字，一条一事</span>
          </div>
        </div>
        <AuditWarnings warnings={contentWarnings} />
        <Hints hints={addHints} />
        {error ? <ErrorBanner message={error} /> : null}
        <div className="memory-form-actions">
          <span className="muted small">
            {addBlockedByBudget
              ? '项目记忆预算已满，请先归档或合并后再新增。'
              : '记忆会记录来源与更新时间；团队/用户记忆请在「偏好与记忆」页维护。'}
          </span>
          <button
            type="submit"
            className="btn btn-primary btn-sm"
            disabled={pending || !content.trim() || addBlockedByBudget}
          >
            {pending ? <Spinner size={14} /> : <Icon name="plus" size={14} />}
            添加项目记忆
          </button>
        </div>
      </form>

      <section className="memory-section">
        <div className="memory-section-head">
          <h4 className="memory-section-title">
            项目记忆 <span className="section-count">{projectActive.length}</span>
          </h4>
          <span className="muted small">仅本项目生效，会注入协作上下文</span>
        </div>
        {projectActive.length === 0 ? (
          <EmptyState
            compact
            icon="book"
            title="还没有项目记忆"
            hint="随着项目推进，团队助理会把目标、约束、已定决策与关键经验沉淀在这里。"
          />
        ) : (
          <div className="memory-list">{projectActive.map((m) => renderProjectCard(m))}</div>
        )}
        {projectInactive.length > 0 ? (
          <details className="memory-archive">
            <summary>
              <span>已归档 / 已被替代（{projectInactive.length}）</span>
              <span className="muted small">只读保留，不参与注入；可恢复为有效</span>
            </summary>
            <div className="memory-list">{projectInactive.map((m) => renderProjectCard(m, true))}</div>
          </details>
        ) : null}
      </section>

      {teamMemories.length > 0 ? (
        <section className="memory-section">
          <div className="memory-section-head">
            <h4 className="memory-section-title">
              团队记忆 <span className="section-count">{teamActive.length}</span>
            </h4>
            <span className="muted small">团队共享，只读展示</span>
          </div>
          <MemoryBudgetBar scope="team" memories={teamMemories} />
          {teamActive.length > 0 ? (
            <div className="memory-list">{teamActive.map(renderReadOnlyCard)}</div>
          ) : (
            <div className="memory-empty-note">暂无活跃团队记忆</div>
          )}
          {teamInactive.length > 0 ? (
            <details className="memory-archive">
              <summary>
                <span>已归档 / 已被替代（{teamInactive.length}）</span>
                <span className="muted small">只读保留，不参与注入</span>
              </summary>
              <div className="memory-list">{teamInactive.map(renderReadOnlyCard)}</div>
            </details>
          ) : null}
        </section>
      ) : null}

      {userMemories.length > 0 ? (
        <section className="memory-section">
          <div className="memory-section-head">
            <h4 className="memory-section-title">
              用户偏好记忆 <span className="section-count">{userActive.length}</span>
            </h4>
            <span className="muted small">跨项目长期偏好，只读展示</span>
          </div>
          <MemoryBudgetBar scope="user" memories={userMemories} />
          {userActive.length > 0 ? (
            <div className="memory-list">{userActive.map(renderReadOnlyCard)}</div>
          ) : (
            <div className="memory-empty-note">暂无活跃用户偏好记忆</div>
          )}
          {userInactive.length > 0 ? (
            <details className="memory-archive">
              <summary>
                <span>已归档 / 已被替代（{userInactive.length}）</span>
                <span className="muted small">只读保留，不参与注入</span>
              </summary>
              <div className="memory-list">{userInactive.map(renderReadOnlyCard)}</div>
            </details>
          ) : null}
        </section>
      ) : null}

      {teamMemories.length > 0 || userMemories.length > 0 ? (
        <p className="memory-section-note">
          团队/用户记忆的编辑、归档、恢复与新增，请在「偏好与记忆」页由用户或团队助理操作。
        </p>
      ) : null}
    </div>
  );
}
