import { useCallback, useEffect, useMemo, useState } from 'react';
import type { FormEvent } from 'react';
import type { Memory, TeamWithRoles } from '../types';
import { api, errorMessage } from '../api';
import { useToast } from '../components/Toast';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { Icon } from '../components/Icon';
import { MemoryBudgetBar } from '../components/MemoryBudgetBar';
import { isSpeechSupported } from '../hooks/useSpeech';
import { useAutoListenPref } from '../voicePrefs';
import {
  Chip,
  EmptyState,
  ErrorBanner,
  LoadingBlock,
  PageHeader,
  Spinner,
} from '../components/ui';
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
import {
  cx,
  formatDateTime,
  relativeTime,
  scopeMeta,
  truncate,
} from '../util';

const CATEGORY_SUGGESTIONS = ['沟通偏好', '技术偏好', '把关风格', '协作习惯', '输出格式', '通用偏好'];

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

export function PreferencesPage() {
  const toast = useToast();
  const [autoListen, setAutoListen] = useAutoListenPref();
  const speechSupported = useMemo(() => isSpeechSupported(), []);
  const [memories, setMemories] = useState<Memory[]>([]);
  const [teams, setTeams] = useState<TeamWithRoles[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);

  const [category, setCategory] = useState('');
  const [content, setContent] = useState('');
  const [adding, setAdding] = useState(false);
  const [addError, setAddError] = useState<string | null>(null);
  const [addHints, setAddHints] = useState<string[]>([]);

  const [editingId, setEditingId] = useState<string | null>(null);
  const [editCategory, setEditCategory] = useState('');
  const [editContent, setEditContent] = useState('');
  const [savingEdit, setSavingEdit] = useState(false);
  const [editError, setEditError] = useState<string | null>(null);
  const [editHints, setEditHints] = useState<string[]>([]);
  const [deleteTarget, setDeleteTarget] = useState<Memory | null>(null);
  const [actionId, setActionId] = useState<string | null>(null);

  const load = useCallback(async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const [memRes, teamRes] = await Promise.all([
        api.get<{ memories?: Memory[] }>('/memories'),
        api.get<{ teams?: TeamWithRoles[] }>('/teams').catch(() => ({ teams: [] as TeamWithRoles[] })),
      ]);
      setMemories(Array.isArray(memRes?.memories) ? memRes.memories : []);
      setTeams(Array.isArray(teamRes?.teams) ? teamRes.teams : []);
      setLoadError(null);
    } catch (e) {
      setLoadError(errorMessage(e));
    } finally {
      if (!silent) setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const teamNameOf = useCallback(
    (teamId?: string | null): string => {
      if (!teamId) return '';
      const t = teams.find((x) => String(x.id) === String(teamId));
      return t ? t.name : '';
    },
    [teams],
  );

  const userAll = useMemo(() => memories.filter((m) => m.scope === 'user'), [memories]);
  const userActive = useMemo(() => sortActiveMemories(userAll), [userAll]);
  const userInactive = useMemo(() => sortInactiveMemories(userAll), [userAll]);
  const userBudget = useMemo(() => memoryBudgetStats('user', userAll), [userAll]);
  const addBlockedByBudget = userBudget.level === 'full' || userBudget.level === 'exceeded';
  const addWarnings = useMemo(() => auditWarnings(content), [content]);
  const editWarnings = useMemo(() => auditWarnings(editContent), [editContent]);

  const teamGroups = useMemo(() => {
    const map = new Map<string, Memory[]>();
    for (const m of memories) {
      if (m.scope !== 'team') continue;
      const key = m.team_id || '__unknown__';
      const existing = map.get(key);
      if (existing) existing.push(m);
      else map.set(key, [m]);
    }
    return Array.from(map.entries())
      .map(([key, all]) => ({
        teamId: key === '__unknown__' ? '' : key,
        all,
        active: sortActiveMemories(all),
        inactive: sortInactiveMemories(all),
        budget: memoryBudgetStats('team', all),
      }))
      .sort((a, b) => teamNameOf(a.teamId).localeCompare(teamNameOf(b.teamId)));
  }, [memories, teamNameOf]);

  const teamActiveTotal = useMemo(
    () => teamGroups.reduce((sum, g) => sum + g.active.length, 0),
    [teamGroups],
  );

  const scopeMemoriesFor = useCallback(
    (m: Memory): Memory[] => {
      if (m.scope === 'user') return userAll;
      if (m.scope === 'team') {
        return memories.filter(
          (x) => x.scope === 'team' && (x.team_id || '') === (m.team_id || ''),
        );
      }
      return memories.filter(
        (x) => x.scope === 'project' && x.project_id === m.project_id,
      );
    },
    [memories, userAll],
  );

  const targetLabel = (m: Memory): string => {
    const target = m.superseded_by ? memories.find((x) => x.id === m.superseded_by) : undefined;
    if (target) return `已被新记忆替代：${truncate(target.content, 36)}`;
    return m.superseded_by ? `已被记忆 ${m.superseded_by} 替代` : '已被新记忆替代';
  };

  const submitAdd = async (e: FormEvent) => {
    e.preventDefault();
    if (adding) return;
    const trimmed = content.trim();
    if (!trimmed) {
      setAddError('请填写偏好内容');
      return;
    }
    const budgetCheck = checkMemoryBudget('user', userAll, trimmed, null);
    if (!budgetCheck.ok) {
      setAddError(budgetCheck.reason);
      return;
    }
    setAdding(true);
    setAddError(null);
    setAddHints([]);
    try {
      const res = await api.post<MemoryWriteResponse>('/memories', {
        scope: 'user',
        category: category.trim() || '通用偏好',
        content: trimmed,
      });
      setContent('');
      setAddHints(Array.isArray(res?.hints) ? res.hints : []);
      toast('已添加你的偏好，后续项目会复用');
      await load(true);
    } catch (err) {
      setAddError(errorMessage(err));
    } finally {
      setAdding(false);
    }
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

  const saveEdit = async (m: Memory) => {
    if (savingEdit) return;
    const trimmed = editContent.trim();
    if (!trimmed) {
      setEditError('内容不能为空');
      return;
    }
    const budgetCheck = checkMemoryBudget(m.scope, scopeMemoriesFor(m), trimmed, m.id);
    if (!budgetCheck.ok) {
      setEditError(budgetCheck.reason);
      return;
    }
    setSavingEdit(true);
    setEditError(null);
    setEditHints([]);
    try {
      const res = await api.patch<MemoryWriteResponse>(`/memories/${encodeURIComponent(m.id)}`, {
        category: editCategory.trim() || m.category || '通用偏好',
        content: trimmed,
      });
      setEditHints(Array.isArray(res?.hints) ? res.hints : []);
      toast('已更新');
      setEditingId(null);
      await load(true);
    } catch (err) {
      setEditError(errorMessage(err));
    } finally {
      setSavingEdit(false);
    }
  };

  const patchMemory = async (
    m: Memory,
    patch: Record<string, unknown>,
    successMsg: string,
    restoring = false,
  ) => {
    if (actionId) return;
    if (restoring) {
      const budgetCheck = checkMemoryBudget(m.scope, scopeMemoriesFor(m), m.content, null);
      if (!budgetCheck.ok) {
        toast(budgetCheck.reason, 'error');
        return;
      }
    }
    setActionId(m.id);
    try {
      await api.patch(`/memories/${encodeURIComponent(m.id)}`, patch);
      toast(successMsg);
      if (editingId === m.id) cancelEdit();
      await load(true);
    } catch (err) {
      toast(errorMessage(err), 'error');
    } finally {
      setActionId(null);
    }
  };

  const renderMemory = (m: Memory) => {
    const status = memoryStatus(m);
    const isInactive = status !== 'active';
    const isEditing = editingId === m.id && status === 'active';
    const sm = scopeMeta(m.scope);
    const tName = teamNameOf(m.team_id);
    const st = memoryStatusMeta(status);
    if (isEditing) {
      return (
        <div key={m.id} className="pref-card is-editing">
          <div className="pref-edit-form">
            <div className="field">
              <label htmlFor={`edit-cat-${m.id}`}>分类</label>
              <input
                id={`edit-cat-${m.id}`}
                className="input"
                list="pref-category-suggestions-edit"
                value={editCategory}
                onChange={(e) => setEditCategory(e.target.value)}
                placeholder="例如：沟通偏好"
                maxLength={60}
                disabled={savingEdit}
              />
              <datalist id="pref-category-suggestions-edit">
                {CATEGORY_SUGGESTIONS.map((c) => (
                  <option key={c} value={c} />
                ))}
              </datalist>
            </div>
            <div className="field">
              <label htmlFor={`edit-content-${m.id}`}>内容</label>
              <textarea
                id={`edit-content-${m.id}`}
                className="textarea"
                rows={3}
                value={editContent}
                onChange={(e) => setEditContent(e.target.value)}
                maxLength={MEMORY_MAX_CHARS}
                disabled={savingEdit}
                data-autofocus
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
            <div className="pref-edit-actions">
              <button type="button" className="btn btn-secondary btn-sm" onClick={cancelEdit} disabled={savingEdit}>
                取消
              </button>
              <button
                type="button"
                className="btn btn-primary btn-sm"
                onClick={() => void saveEdit(m)}
                disabled={savingEdit || !editContent.trim()}
              >
                {savingEdit ? <Spinner size={13} /> : <Icon name="check" size={14} />}
                保存修改
              </button>
            </div>
          </div>
        </div>
      );
    }
    return (
      <div
        key={m.id}
        className={cx(
          'pref-card',
          `scope-${m.scope}`,
          isInactive && 'is-readonly',
          status === 'archived' && 'is-archived',
          status === 'superseded' && 'is-superseded',
        )}
      >
        <div className="pref-card-main">
          <div className="pref-card-tags">
            <Chip tone={sm.tone}>{sm.label}</Chip>
            {m.category ? <Chip tone="neutral">{m.category}</Chip> : null}
            {isInactive ? <Chip tone={st.tone}>{st.label}</Chip> : null}
            {status === 'active' && m.pinned ? <Chip tone="primary">已置顶</Chip> : null}
            {m.scope === 'team' ? (
              <span className="pref-team-name">
                <Icon name="users" size={12} /> {tName || '团队共享'}
              </span>
            ) : null}
          </div>
          <div className="pref-content">{m.content}</div>
          {status === 'superseded' ? (
            <div className="memory-state-note is-superseded">{targetLabel(m)}</div>
          ) : null}
          {status === 'archived' && m.archived_at ? (
            <div className="memory-state-note">归档于 {formatDateTime(m.archived_at)}</div>
          ) : null}
          <div className="pref-meta">
            {m.source ? (
              <span>
                <Icon name="link" size={12} /> 来源：{m.source}
              </span>
            ) : null}
            {m.updated_by ? (
              <span>
                <Icon name="user" size={12} /> {m.updated_by}
              </span>
            ) : null}
            <span title={formatDateTime(m.updated_at || m.created_at)}>
              <Icon name="clock" size={12} /> 更新于 {relativeTime(m.updated_at || m.created_at)}
            </span>
          </div>
        </div>
        <div className="pref-card-actions">
          {status === 'active' ? (
            <>
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={() => startEdit(m)}
                title="编辑这条记忆"
                disabled={actionId === m.id}
              >
                <Icon name="edit" size={14} /> 编辑
              </button>
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={() =>
                  void patchMemory(m, { pinned: !m.pinned }, m.pinned ? '已取消置顶' : '已置顶')
                }
                title={m.pinned ? '取消置顶' : '置顶保护（避免被自动归档）'}
                disabled={actionId === m.id}
              >
                <Icon name="flag" size={14} /> {m.pinned ? '取消置顶' : '置顶'}
              </button>
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={() => void patchMemory(m, { status: 'archived' }, '已归档到只读区')}
                title="归档这条记忆（不再注入上下文，可恢复）"
                disabled={actionId === m.id}
              >
                <Icon name="archive" size={14} /> 归档
              </button>
              <button
                type="button"
                className="btn btn-ghost btn-sm btn-ghost-danger"
                onClick={() => setDeleteTarget(m)}
                title="删除这条记忆"
                disabled={actionId === m.id}
              >
                <Icon name="trash" size={14} /> 删除
              </button>
            </>
          ) : (
            <>
              <button
                type="button"
                className="btn btn-secondary btn-sm"
                onClick={() => void patchMemory(m, { status: 'active' }, '已恢复为生效记忆', true)}
                title="恢复为生效记忆"
                disabled={actionId === m.id}
              >
                {actionId === m.id ? <Spinner size={12} /> : <Icon name="rollback" size={14} />}
                恢复
              </button>
              <span className="memory-readonly-tag">只读</span>
            </>
          )}
        </div>
      </div>
    );
  };

  return (
    <div className="page prefs-page">
      <PageHeader
        eyebrow="个人设置"
        title="偏好与记忆"
        subtitle="记录你长期有效的沟通习惯、技术偏好与把关风格。无需在每个项目里重复说明——团队助理会在协作中复用这些偏好。"
      />

      <div className="prefs-intro card">
        <div className="prefs-intro-icon">
          <Icon name="sparkles" size={20} />
        </div>
        <div>
          <div className="prefs-intro-title">这些偏好会跨项目复用</div>
          <p>
            用户偏好独立于具体团队与项目保存。与团队助理对话时，它们会作为你的长期设定被参考，例如「方案定稿前先给我看」「不要引入新的付费依赖」「汇报先说结论，再列细节」。
            记忆只保留长期有效的事实/约束/偏好；测试结论、验收记录、commit 哈希与台账状态请写到 QA 报告、产物、台账或活动。你随时可以在这里修正、归档或删除；团队沉淀的共享记忆会单独列在下方。
          </p>
        </div>
      </div>

      {loadError ? (
        <div className="page-error">
          <ErrorBanner message={loadError} onRetry={() => void load()} />
        </div>
      ) : null}

      <div className="prefs-layout">
        <div className="prefs-main">
          <section className="card voice-settings-card" aria-label="语音输入设置">
            <div className="prefs-section-head">
              <h3 className="pref-section-title">
                <Icon name="mic" size={16} /> 语音输入
              </h3>
              <span className="muted small">仅保存在本机浏览器</span>
            </div>
            <label
              className={`voice-setting-row ${!speechSupported ? 'is-disabled' : ''}`}
              htmlFor="pref-voice-auto-listen"
            >
              <span className="voice-setting-info">
                <span className="voice-setting-title">聚焦输入框时自动开始收音</span>
                <span className="muted small">
                  开启后，点击/聚焦 Domo 对话输入框或新建项目的 Domo 语音填写区会自动开始收音；识别结果仍需你确认后才会发送或填写。
                </span>
              </span>
              <input
                id="pref-voice-auto-listen"
                type="checkbox"
                role="switch"
                className="voice-setting-switch"
                checked={autoListen}
                onChange={(e) => setAutoListen(e.target.checked)}
                disabled={!speechSupported}
                aria-describedby="pref-voice-auto-listen-hint"
              />
            </label>
            <div className="voice-setting-notes" id="pref-voice-auto-listen-hint">
              <span>
                <Icon name="shield" size={13} /> 结束录音后必须确认才会发送/填写（不可关闭）。
              </span>
              {speechSupported ? (
                <span>
                  <Icon name="info" size={13} /> 继续使用浏览器原生语音识别；麦克风权限由浏览器管理，首次录音时会请求授权。
                </span>
              ) : (
                <span className="voice-setting-warn">
                  <Icon name="alert" size={13} /> 当前浏览器不支持语音识别，可直接输入文字；推荐使用 Chrome / Edge。
                </span>
              )}
            </div>
          </section>

          <form className="pref-add card" onSubmit={submitAdd}>
            <div className="pref-add-head">
              <h3 className="pref-section-title">
                <Icon name="plus" size={16} /> 添加一条偏好
              </h3>
              <span className="muted small">越具体越好，例如「涉及对外发布的文案必须先经我确认」</span>
            </div>
            <div className="pref-add-row">
              <div className="field pref-add-cat">
                <label htmlFor="pref-category">分类</label>
                <input
                  id="pref-category"
                  className="input"
                  list="pref-category-suggestions"
                  value={category}
                  onChange={(e) => setCategory(e.target.value)}
                  placeholder="例如：沟通偏好"
                  maxLength={60}
                />
                <datalist id="pref-category-suggestions">
                  {CATEGORY_SUGGESTIONS.map((c) => (
                    <option key={c} value={c} />
                  ))}
                </datalist>
              </div>
              <div className="field pref-add-content">
                <label htmlFor="pref-content">偏好内容 *</label>
                <textarea
                  id="pref-content"
                  className="textarea"
                  rows={2}
                  value={content}
                  onChange={(e) => setContent(e.target.value)}
                  maxLength={MEMORY_MAX_CHARS}
                  placeholder="例如：所有对外文案在发布前必须先经过我确认；汇报时先说结论，再补充关键依据。"
                />
                <div className="memory-char-row">
                  <span>
                    {memoryChars(content)}/{MEMORY_MAX_CHARS} 字
                  </span>
                  <span className="muted small">建议 ≤{MEMORY_SUGGEST_CHARS} 字，一条一事</span>
                </div>
              </div>
            </div>
            <AuditWarnings warnings={addWarnings} />
            <Hints hints={addHints} />
            {addError ? <ErrorBanner message={addError} /> : null}
            <div className="pref-add-actions">
              <span className="muted small">
                {addBlockedByBudget
                  ? '用户记忆预算已满，请先归档或清理后再新增。'
                  : category.trim()
                    ? `将保存为「${category.trim()}」分类`
                    : '未填写分类时默认归为「通用偏好」'}
              </span>
              <button
                type="submit"
                className="btn btn-primary"
                disabled={adding || !content.trim() || addBlockedByBudget}
              >
                {adding ? <Spinner size={14} /> : <Icon name="plus" size={15} />}
                添加偏好
              </button>
            </div>
          </form>

          <section className="prefs-section">
            <div className="prefs-section-head">
              <h3 className="pref-section-title">
                我的偏好与记忆
                <span className="section-count">{userActive.length}</span>
              </h3>
              <span className="muted small">默认只显示生效中记忆；归档只读区保留追溯</span>
            </div>
            <MemoryBudgetBar scope="user" memories={userAll} />
            {loading ? (
              <LoadingBlock label="正在加载偏好…" />
            ) : userActive.length === 0 ? (
              <div className="card">
                <EmptyState
                  icon="sparkles"
                  title="还没有生效中的个人偏好"
                  hint="把你希望团队始终遵守的沟通方式、技术选择或把关习惯写下来，之后在每个项目里都能生效。"
                />
              </div>
            ) : (
              <div className="pref-list">{userActive.map(renderMemory)}</div>
            )}
            {userInactive.length > 0 ? (
              <details className="memory-archive">
                <summary>
                  <span>已归档 / 已被替代（{userInactive.length}）</span>
                  <span className="muted small">只读保留，不参与注入；可恢复为生效记忆</span>
                </summary>
                <div className="pref-list">{userInactive.map(renderMemory)}</div>
              </details>
            ) : null}
          </section>
        </div>

        <aside className="prefs-side">
          <section className="prefs-section">
            <div className="prefs-section-head">
              <h3 className="pref-section-title">
                团队记忆
                <span className="section-count">{teamActiveTotal}</span>
              </h3>
              <span className="muted small">由团队在项目中沉淀，归属于具体团队；归档不参与注入</span>
            </div>
            {loading ? (
              <div className="card">
                <LoadingBlock label="加载中…" />
              </div>
            ) : teamGroups.length === 0 ? (
              <div className="prefs-team-empty card">
                <div className="prefs-team-empty-icon">
                  <Icon name="users" size={20} />
                </div>
                <div className="prefs-team-empty-title">暂无团队记忆</div>
                <p>
                  团队共享记忆属于具体的团队，会在项目协作中由团队助理与成员整理沉淀。你也可以在项目的「记忆」标签页中查看项目记忆。
                </p>
              </div>
            ) : (
              teamGroups.map((group) => (
                <div key={group.teamId || 'unknown'} className="pref-team-group">
                  <div className="pref-team-group-head">
                    <h4>{teamNameOf(group.teamId) || '团队共享'}</h4>
                    <span className="muted small">{group.active.length} 条生效中</span>
                  </div>
                  <MemoryBudgetBar scope="team" memories={group.all} />
                  {group.active.length > 0 ? (
                    <div className="pref-list">{group.active.map(renderMemory)}</div>
                  ) : (
                    <div className="memory-empty-note">暂无活跃团队记忆</div>
                  )}
                  {group.inactive.length > 0 ? (
                    <details className="memory-archive">
                      <summary>
                        <span>已归档 / 已被替代（{group.inactive.length}）</span>
                        <span className="muted small">只读保留，不参与注入；可恢复为生效记忆</span>
                      </summary>
                      <div className="pref-list">{group.inactive.map(renderMemory)}</div>
                    </details>
                  ) : null}
                </div>
              ))
            )}
          </section>
        </aside>
      </div>

      {deleteTarget ? (
        <ConfirmDialog
          title="删除这条记忆？"
          confirmLabel="确认删除"
          danger
          onClose={() => setDeleteTarget(null)}
          onConfirm={async () => {
            await api.del(`/memories/${encodeURIComponent(deleteTarget.id)}`);
            toast('已删除');
            if (editingId === deleteTarget.id) cancelEdit();
            setDeleteTarget(null);
            await load(true);
          }}
        >
          <p>删除后，团队在后续协作中将不再参考这条记忆：</p>
          <blockquote className="confirm-quote">{deleteTarget.content}</blockquote>
          {deleteTarget.scope === 'team' ? <p className="muted">这是一条团队共享记忆，删除后所有使用该团队的项目都将不再参考它。</p> : null}
        </ConfirmDialog>
      ) : null}
    </div>
  );
}
