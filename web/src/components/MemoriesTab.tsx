import { useMemo, useState } from 'react';
import type { FormEvent } from 'react';
import type { Memory } from '../types';
import { api, errorMessage } from '../api';
import { useToast } from './Toast';
import { Chip, EmptyState, ErrorBanner, Spinner } from './ui';
import { Icon } from './Icon';
import { formatDateTime, relativeTime, scopeMeta, sortByTimeDesc } from '../util';

export interface MemoriesTabProps {
  projectId: string;
  memories: Memory[];
  onRefetch: () => void | Promise<void>;
}

const CATEGORY_SUGGESTIONS = ['项目事实', '目标与范围', '约束条件', '已定决策', '关键经验', '风险与注意事项'];
const SCOPE_OPTIONS: Array<{ value: 'project' | 'team' | 'user'; label: string }> = [
  { value: 'project', label: '项目记忆' },
  { value: 'team', label: '团队记忆' },
  { value: 'user', label: '用户偏好' },
];

export function MemoriesTab({ projectId, memories, onRefetch }: MemoriesTabProps) {
  const toast = useToast();
  const [scope, setScope] = useState<'project' | 'team' | 'user'>('project');
  const [category, setCategory] = useState('');
  const [content, setContent] = useState('');
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const sorted = useMemo(() => sortByTimeDesc(memories, (m) => m.updated_at || m.created_at), [memories]);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (pending) return;
    if (!content.trim()) {
      setError('请填写记忆内容');
      return;
    }
    setPending(true);
    setError(null);
    try {
      const body: Record<string, unknown> = { scope, content: content.trim() };
      if (category.trim()) body.category = category.trim();
      await api.post(`/projects/${encodeURIComponent(projectId)}/memories`, body);
      setContent('');
      toast('已添加项目记忆');
      await onRefetch();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setPending(false);
    }
  };

  return (
    <div className="tab-body memories-tab">
      <p className="tab-lead">
        记忆是团队在后续会话中会反复使用的事实与约定。团队会自行整理，你也可以把重要约束、偏好写下来。
      </p>

      <form className="memory-form" onSubmit={submit}>
        <div className="memory-form-row">
          <div className="field">
            <label htmlFor="mem-scope">记忆范围</label>
            <select
              id="mem-scope"
              className="select"
              value={scope}
              onChange={(e) => setScope(e.target.value as 'project' | 'team' | 'user')}
            >
              {SCOPE_OPTIONS.map((o) => (
                <option key={o.value} value={o.value}>
                  {o.label}
                </option>
              ))}
            </select>
          </div>
          <div className="field memory-cat-field">
            <label htmlFor="mem-category">分类（可选）</label>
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
        </div>
        <div className="field">
          <label htmlFor="mem-content">内容</label>
          <textarea
            id="mem-content"
            className="textarea"
            rows={2}
            value={content}
            onChange={(e) => setContent(e.target.value)}
            placeholder="例如：所有对外文案在发布前必须先经过我确认；项目不引入新的付费依赖。"
          />
        </div>
        {error ? <ErrorBanner message={error} /> : null}
        <div className="memory-form-actions">
          <span className="muted small">记忆条目会带上来源与更新时间，便于追溯与修正。</span>
          <button type="submit" className="btn btn-primary btn-sm" disabled={pending || !content.trim()}>
            {pending ? <Spinner size={14} /> : <Icon name="plus" size={14} />}
            添加记忆
          </button>
        </div>
      </form>

      {sorted.length === 0 ? (
        <EmptyState
          icon="book"
          title="还没有项目记忆"
          hint="随着项目推进，团队助理会把目标、约束、已定决策与关键经验沉淀在这里。"
        />
      ) : (
        <div className="memory-list">
          {sorted.map((m) => {
            const sm = scopeMeta(m.scope);
            return (
              <div key={m.id} className="memory-card">
                <div className="memory-card-head">
                  <Chip tone={sm.tone}>{sm.label}</Chip>
                  {m.category ? <Chip tone="neutral">{m.category}</Chip> : null}
                  <span className="memory-time" title={formatDateTime(m.updated_at || m.created_at)}>
                    {relativeTime(m.updated_at || m.created_at)}
                  </span>
                </div>
                <div className="memory-content">{m.content}</div>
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
                  <span className="memory-foot-item" title={formatDateTime(m.updated_at)}>
                    <Icon name="clock" size={12} /> 更新于 {formatDateTime(m.updated_at || m.created_at)}
                  </span>
                </div>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
