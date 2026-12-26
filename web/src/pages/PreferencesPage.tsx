import { useCallback, useEffect, useMemo, useState } from 'react';
import type { FormEvent } from 'react';
import type { Memory, TeamWithRoles } from '../types';
import { api, errorMessage } from '../api';
import { useToast } from '../components/Toast';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { Icon } from '../components/Icon';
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
  cx,
  formatDateTime,
  relativeTime,
  scopeMeta,
  sortByTimeDesc,
} from '../util';

const CATEGORY_SUGGESTIONS = ['沟通偏好', '技术偏好', '把关风格', '协作习惯', '输出格式', '通用偏好'];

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

  const [editingId, setEditingId] = useState<string | null>(null);
  const [editCategory, setEditCategory] = useState('');
  const [editContent, setEditContent] = useState('');
  const [savingEdit, setSavingEdit] = useState(false);
  const [editError, setEditError] = useState<string | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<Memory | null>(null);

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

  const userMemories = useMemo(
    () => sortByTimeDesc(memories.filter((m) => m.scope === 'user'), (m) => m.updated_at || m.created_at),
    [memories],
  );
  const otherMemories = useMemo(
    () => sortByTimeDesc(memories.filter((m) => m.scope !== 'user'), (m) => m.updated_at || m.created_at),
    [memories],
  );

  const submitAdd = async (e: FormEvent) => {
    e.preventDefault();
    if (adding) return;
    if (!content.trim()) {
      setAddError('请填写偏好内容');
      return;
    }
    setAdding(true);
    setAddError(null);
    try {
      await api.post('/memories', {
        scope: 'user',
        category: category.trim() || '通用偏好',
        content: content.trim(),
      });
      setContent('');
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
  };

  const cancelEdit = () => {
    setEditingId(null);
    setEditError(null);
    setSavingEdit(false);
  };

  const saveEdit = async (m: Memory) => {
    if (savingEdit) return;
    if (!editContent.trim()) {
      setEditError('内容不能为空');
      return;
    }
    setSavingEdit(true);
    setEditError(null);
    try {
      await api.patch(`/memories/${encodeURIComponent(m.id)}`, {
        category: editCategory.trim() || m.category || '通用偏好',
        content: editContent.trim(),
      });
      toast('已更新');
      setEditingId(null);
      await load(true);
    } catch (err) {
      setEditError(errorMessage(err));
    } finally {
      setSavingEdit(false);
    }
  };

  const teamName = (teamId?: string | null): string => {
    if (!teamId) return '';
    const t = teams.find((x) => String(x.id) === String(teamId));
    return t ? t.name : '';
  };

  const renderMemory = (m: Memory) => {
    const isEditing = editingId === m.id;
    const sm = scopeMeta(m.scope);
    const tName = teamName(m.team_id);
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
                disabled={savingEdit}
                data-autofocus
              />
            </div>
            {editError ? <ErrorBanner message={editError} /> : null}
            <div className="pref-edit-actions">
              <button type="button" className="btn btn-secondary btn-sm" onClick={cancelEdit} disabled={savingEdit}>
                取消
              </button>
              <button type="button" className="btn btn-primary btn-sm" onClick={() => void saveEdit(m)} disabled={savingEdit}>
                {savingEdit ? <Spinner size={13} /> : <Icon name="check" size={14} />}
                保存修改
              </button>
            </div>
          </div>
        </div>
      );
    }
    return (
      <div key={m.id} className={cx('pref-card', `scope-${m.scope}`)}>
        <div className="pref-card-main">
          <div className="pref-card-tags">
            <Chip tone={sm.tone}>{sm.label}</Chip>
            {m.category ? <Chip tone="neutral">{m.category}</Chip> : null}
            {m.scope === 'team' ? (
              <span className="pref-team-name">
                <Icon name="users" size={12} /> {tName || '团队共享'}
              </span>
            ) : null}
          </div>
          <div className="pref-content">{m.content}</div>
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
          <button type="button" className="btn btn-ghost btn-sm" onClick={() => startEdit(m)} title="编辑这条记忆">
            <Icon name="edit" size={14} /> 编辑
          </button>
          <button
            type="button"
            className="btn btn-ghost btn-sm btn-ghost-danger"
            onClick={() => setDeleteTarget(m)}
            title="删除这条记忆"
          >
            <Icon name="trash" size={14} /> 删除
          </button>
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
            你随时可以在这里修正或删除；团队沉淀的共享记忆会单独列在下方。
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
                  placeholder="例如：所有对外文案在发布前必须先经过我确认；汇报时先说结论，再补充关键依据。"
                />
              </div>
            </div>
            {addError ? <ErrorBanner message={addError} /> : null}
            <div className="pref-add-actions">
              <span className="muted small">
                {category.trim() ? `将保存为「${category.trim()}」分类` : '未填写分类时默认归为「通用偏好」'}
              </span>
              <button type="submit" className="btn btn-primary" disabled={adding || !content.trim()}>
                {adding ? <Spinner size={14} /> : <Icon name="plus" size={15} />}
                添加偏好
              </button>
            </div>
          </form>

          <section className="prefs-section">
            <div className="prefs-section-head">
              <h3 className="pref-section-title">
                我的偏好与记忆
                <span className="section-count">{userMemories.length}</span>
              </h3>
              <span className="muted small">来自你的长期设定，适用于所有项目</span>
            </div>
            {loading ? (
              <LoadingBlock label="正在加载偏好…" />
            ) : userMemories.length === 0 ? (
              <div className="card">
                <EmptyState
                  icon="sparkles"
                  title="还没有记录个人偏好"
                  hint="把你希望团队始终遵守的沟通方式、技术选择或把关习惯写下来，之后在每个项目里都能生效。"
                />
              </div>
            ) : (
              <div className="pref-list">{userMemories.map(renderMemory)}</div>
            )}
          </section>
        </div>

        <aside className="prefs-side">
          <section className="prefs-section">
            <div className="prefs-section-head">
              <h3 className="pref-section-title">
                团队记忆
                <span className="section-count">{otherMemories.length}</span>
              </h3>
              <span className="muted small">由团队在项目中沉淀，归属于具体团队</span>
            </div>
            {loading ? (
              <div className="card">
                <LoadingBlock label="加载中…" />
              </div>
            ) : otherMemories.length === 0 ? (
              <div className="prefs-team-empty card">
                <div className="prefs-team-empty-icon">
                  <Icon name="users" size={20} />
                </div>
                <div className="prefs-team-empty-title">暂无团队记忆</div>
                <p>
                  团队共享记忆属于具体的团队，会在项目协作中由团队助理与成员整理沉淀。你也可以在项目的「记忆」标签页中手动添加。
                </p>
              </div>
            ) : (
              <div className="pref-list">{otherMemories.map(renderMemory)}</div>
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
            if (editingId === deleteTarget.id) setEditingId(null);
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
