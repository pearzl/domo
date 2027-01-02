import { useMemo, useState } from 'react';
import type { FormEvent, KeyboardEvent } from 'react';
import type { Artifact, Member, Message } from '../types';
import { api, errorMessage } from '../api';
import { projectWorkspaceOpenUrl } from '../artifactPreview';
import { useToast } from './Toast';
import { Modal } from './Modal';
import { Chip, EmptyState, ErrorBanner, Spinner } from './ui';
import { Icon } from './Icon';
import {
  artifactIdsFromRefs,
  artifactKindMeta,
  cx,
  formatDateTime,
  isHtmlArtifact,
  relativeTime,
  sortByTimeDesc,
} from '../util';

export interface ArtifactsTabProps {
  projectId: string;
  artifacts: Artifact[];
  members: Member[];
  latestDelivery?: Message | null;
  deliverySubmitted?: boolean;
  accepted?: boolean;
  onOpenAcceptance?: () => void;
  onOpenArtifact: (artifactId: string) => void;
  onRefetch: () => void | Promise<void>;
}

const ARTIFACT_KIND_ORDER = ['doc', 'html', 'code', 'report', 'link', 'file', 'image'];

function artifactOwnerName(a: Artifact, members: Member[]): string {
  if (!a.member_id) return '你';
  const m = members.find((x) => String(x.id) === String(a.member_id));
  return m ? m.name : '团队成员';
}

export function ArtifactsTab({
  projectId,
  artifacts,
  members,
  latestDelivery,
  deliverySubmitted = false,
  accepted = false,
  onOpenAcceptance,
  onOpenArtifact,
  onRefetch,
}: ArtifactsTabProps) {
  const toast = useToast();
  const [adding, setAdding] = useState(false);
  const [query, setQuery] = useState('');
  const [kindFilter, setKindFilter] = useState('all');
  const [openingWorkspace, setOpeningWorkspace] = useState(false);

  const openWorkspaceFolder = async () => {
    if (openingWorkspace) return;
    setOpeningWorkspace(true);
    try {
      await api.post(projectWorkspaceOpenUrl(projectId), {});
      toast('已在文件浏览器中打开项目工作区');
    } catch (e) {
      toast(errorMessage(e), 'error');
    } finally {
      setOpeningWorkspace(false);
    }
  };

  const sorted = useMemo(() => sortByTimeDesc(artifacts, (a) => a.updated_at || a.created_at), [artifacts]);

  const deliveryIds = useMemo(() => artifactIdsFromRefs(latestDelivery?.refs), [latestDelivery]);
  const deliveryIdSet = useMemo(() => new Set(deliveryIds.map(String)), [deliveryIds]);
  const deliveryArtifacts = useMemo(() => {
    const byId = new Map(sorted.map((a) => [String(a.id), a]));
    const seen = new Set<string>();
    const out: Artifact[] = [];
    for (const id of deliveryIds) {
      const item = byId.get(String(id));
      if (item && !seen.has(String(item.id))) {
        seen.add(String(item.id));
        out.push(item);
      }
    }
    return out;
  }, [deliveryIds, sorted]);
  const deliveryActive = Boolean(latestDelivery) && (accepted || deliverySubmitted);

  const kindOptions = useMemo(() => {
    const counts = new Map<string, number>();
    for (const a of sorted) {
      const key = (a.kind || 'file').toLowerCase();
      counts.set(key, (counts.get(key) || 0) + 1);
    }
    return Array.from(counts.entries())
      .map(([key, count]) => ({ key, count, label: artifactKindMeta(key).label }))
      .sort((a, b) => {
        const ia = ARTIFACT_KIND_ORDER.indexOf(a.key);
        const ib = ARTIFACT_KIND_ORDER.indexOf(b.key);
        if (ia !== -1 || ib !== -1) return (ia === -1 ? 999 : ia) - (ib === -1 ? 999 : ib);
        return a.label.localeCompare(b.label, 'zh-CN');
      });
  }, [sorted]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return sorted.filter((a) => {
      const key = (a.kind || 'file').toLowerCase();
      if (kindFilter !== 'all' && key !== kindFilter) return false;
      if (!q) return true;
      const haystack = [
        a.title,
        a.description,
        a.path,
        a.url,
        artifactKindMeta(a.kind).label,
        artifactOwnerName(a, members),
      ]
        .filter(Boolean)
        .join(' ')
        .toLowerCase();
      return haystack.includes(q);
    });
  }, [kindFilter, members, query, sorted]);

  const filtersActive = query.trim() !== '' || kindFilter !== 'all';
  const clearFilters = () => {
    setQuery('');
    setKindFilter('all');
  };

  return (
    <div className="tab-body artifacts-tab">
      <div className="tab-toolbar">
        <span className="tab-toolbar-info">
          共 <strong>{artifacts.length}</strong> 个产物
          {deliveryArtifacts.length > 0 ? ` · 最终交付 ${deliveryArtifacts.length} 项` : ''} · 点击卡片预览内容
        </span>
        <div className="tab-toolbar-actions">
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={() => void openWorkspaceFolder()}
            disabled={openingWorkspace}
            title="在系统文件浏览器中打开项目工作区文件夹"
          >
            {openingWorkspace ? <Spinner size={14} /> : <Icon name="folder" size={14} />}
            打开工作区
          </button>
          <button type="button" className="btn btn-secondary btn-sm" onClick={() => setAdding(true)}>
            <Icon name="plus" size={14} />
            添加链接/文档
          </button>
        </div>
      </div>

      {deliveryActive ? (
        <section className="artifact-delivery-card" aria-label="最终交付">
          <div className="artifact-delivery-head">
            <span className="artifact-delivery-icon" aria-hidden="true">
              <Icon name="box" size={17} />
            </span>
            <div className="artifact-delivery-info">
              <div className="artifact-delivery-title-row">
                <span className="artifact-delivery-title">最终交付</span>
                <Chip tone={accepted ? 'ok' : 'violet'} dot>
                  {accepted ? '已验收' : '待验收'}
                </Chip>
              </div>
              <div className="artifact-delivery-sub" title={formatDateTime(latestDelivery?.created_at)}>
                {latestDelivery?.title || '项目交付说明'} · {latestDelivery?.sender_name || '团队'} ·{' '}
                {relativeTime(latestDelivery?.created_at)}
              </div>
            </div>
            {onOpenAcceptance ? (
              <button type="button" className="btn btn-secondary btn-sm" onClick={onOpenAcceptance}>
                查看验收
                <Icon name="chevron-right" size={13} />
              </button>
            ) : null}
          </div>
          {deliveryArtifacts.length > 0 ? (
            <div className="artifact-delivery-list">
              {deliveryArtifacts.map((a) => {
                const meta = artifactKindMeta(a.kind);
                return (
                  <button
                    key={a.id}
                    type="button"
                    className="artifact-delivery-item"
                    onClick={() => onOpenArtifact(a.id)}
                    title={`预览：${a.title || '未命名产物'}`}
                  >
                    <span className={`artifact-tile-icon tone-${meta.tone}`}>
                      <Icon name={meta.icon} size={16} />
                    </span>
                    <span className="artifact-delivery-item-main">
                      <span className="artifact-delivery-item-title">{a.title || '未命名产物'}</span>
                      {a.path ? <code className="artifact-delivery-item-path">{a.path}</code> : null}
                    </span>
                    <span className="artifact-delivery-item-kind">{meta.label}</span>
                    <Icon name="eye" size={14} />
                  </button>
                );
              })}
            </div>
          ) : (
            <div className="artifact-delivery-empty">交付说明没有引用具体产物，点击「查看验收」查看完整交付说明。</div>
          )}
        </section>
      ) : null}

      {sorted.length === 0 ? (
        <EmptyState
          icon="file"
          title="还没有产物"
          hint="团队写出的文档、原型、代码与报告会汇聚在这里，并引用在助理的汇报中。"
          action={
            <button type="button" className="btn btn-secondary btn-sm" onClick={() => setAdding(true)}>
              <Icon name="plus" size={14} /> 添加链接或文档
            </button>
          }
        />
      ) : (
        <>
          <div className="artifact-filter-bar">
            <div className="artifact-search">
              <Icon name="search" size={14} />
              <input
                type="search"
                className="artifact-search-input"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="搜索标题、说明或路径"
                aria-label="搜索产物"
              />
              {query ? (
                <button
                  type="button"
                  className="artifact-search-clear"
                  onClick={() => setQuery('')}
                  aria-label="清空搜索"
                >
                  <Icon name="x" size={12} />
                </button>
              ) : null}
            </div>
            <div className="artifact-kind-filters" role="group" aria-label="按类型筛选产物">
              <button
                type="button"
                className={cx('artifact-filter-chip', kindFilter === 'all' && 'is-active')}
                onClick={() => setKindFilter('all')}
              >
                全部 <span>{artifacts.length}</span>
              </button>
              {kindOptions.map((k) => (
                <button
                  key={k.key}
                  type="button"
                  className={cx('artifact-filter-chip', kindFilter === k.key && 'is-active')}
                  onClick={() => setKindFilter(k.key)}
                >
                  {k.label} <span>{k.count}</span>
                </button>
              ))}
            </div>
            {filtersActive ? (
              <div className="artifact-result-meta">
                显示 {filtered.length} / {artifacts.length} 个产物
                <button type="button" className="artifact-filter-reset" onClick={clearFilters}>
                  清除筛选
                </button>
              </div>
            ) : null}
          </div>

          {filtered.length === 0 ? (
            <EmptyState
              compact
              icon="search"
              title="没有匹配的产物"
              hint="换个关键词，或清除类型筛选后重试。"
              action={
                <button type="button" className="btn btn-secondary btn-sm" onClick={clearFilters}>
                  清除筛选
                </button>
              }
            />
          ) : (
            <div className="artifact-grid">
              {filtered.map((a) => {
                const meta = artifactKindMeta(a.kind);
                const html = isHtmlArtifact(a.kind, a.path);
                const isDelivery = deliveryIdSet.has(String(a.id));
                const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault();
                    onOpenArtifact(a.id);
                  }
                };
                return (
                  <div
                    key={a.id}
                    className={cx('artifact-tile', isDelivery && 'is-delivery')}
                    role="button"
                    tabIndex={0}
                    onClick={() => onOpenArtifact(a.id)}
                    onKeyDown={onKey}
                    aria-label={`预览产物：${a.title}`}
                  >
                    <div className="artifact-tile-top">
                      <span className={`artifact-tile-icon tone-${meta.tone}`}>
                        <Icon name={html ? 'code' : meta.icon} size={18} />
                      </span>
                      <div className="artifact-tile-heading">
                        <div className="artifact-tile-title">{a.title || '未命名产物'}</div>
                        <div className="artifact-tile-tags">
                          {isDelivery ? (
                            <Chip tone="violet" icon="box">
                              最终交付
                            </Chip>
                          ) : null}
                          <Chip tone={meta.tone}>{meta.label}</Chip>
                          <span className="artifact-version">v{a.version ?? 1}</span>
                        </div>
                      </div>
                    </div>
                    {a.description ? <p className="artifact-tile-desc">{a.description}</p> : null}
                    {a.path ? (
                      <div className="artifact-tile-path" title={a.path}>
                        <Icon name="file" size={12} />
                        <code>{a.path}</code>
                      </div>
                    ) : a.url ? (
                      <div className="artifact-tile-path" title={a.url}>
                        <Icon name="link" size={12} />
                        <code>{a.url}</code>
                      </div>
                    ) : null}
                    <div className="artifact-tile-foot">
                      <span className="artifact-tile-owner">
                        <Icon name="user" size={12} />
                        {artifactOwnerName(a, members)}
                      </span>
                      <span title={formatDateTime(a.updated_at || a.created_at)}>
                        {relativeTime(a.updated_at || a.created_at)}
                      </span>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </>
      )}

      {adding ? (
        <AddArtifactModal
          projectId={projectId}
          onClose={() => setAdding(false)}
          onSaved={async (artifact) => {
            setAdding(false);
            await onRefetch();
            if (artifact?.id) onOpenArtifact(artifact.id);
          }}
        />
      ) : null}
    </div>
  );
}

function AddArtifactModal({
  projectId,
  onClose,
  onSaved,
}: {
  projectId: string;
  onClose: () => void;
  onSaved: (artifact?: Artifact) => void | Promise<void>;
}) {
  const toast = useToast();
  const [title, setTitle] = useState('');
  const [kind, setKind] = useState('doc');
  const [path, setPath] = useState('');
  const [url, setUrl] = useState('');
  const [description, setDescription] = useState('');
  const [content, setContent] = useState('');
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (pending) return;
    if (!title.trim()) {
      setError('请填写产物标题');
      return;
    }
    if (kind === 'link' && !url.trim()) {
      setError('链接类型需要填写链接地址');
      return;
    }
    setPending(true);
    setError(null);
    try {
      const body: Record<string, unknown> = { title: title.trim(), kind };
      if (description.trim()) body.description = description.trim();
      if (path.trim()) body.path = path.trim();
      if (url.trim()) body.url = url.trim();
      if (content.trim()) body.content = content;
      const res = await api.post<{ artifact?: Artifact }>(`/projects/${encodeURIComponent(projectId)}/artifacts`, body);
      toast('已添加到项目产物');
      await onSaved(res?.artifact);
    } catch (err) {
      setError(errorMessage(err));
      setPending(false);
    }
  };

  return (
    <Modal
      title="添加链接或文档"
      subtitle="把你已有的资料、链接或说明共享到项目空间，团队可以在后续工作中引用它"
      size="md"
      onClose={() => {
        if (!pending) onClose();
      }}
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={onClose} disabled={pending}>
            取消
          </button>
          <button type="submit" form="add-artifact-form" className="btn btn-primary" disabled={pending}>
            {pending ? <Spinner size={14} /> : <Icon name="plus" size={15} />}
            添加产物
          </button>
        </>
      }
    >
      <form id="add-artifact-form" className="form-grid" onSubmit={submit}>
        <div className="field field-full">
          <label htmlFor="art-title">标题 *</label>
          <input
            id="art-title"
            className="input"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            placeholder="例如：竞品调研参考链接"
            data-autofocus
            maxLength={200}
          />
        </div>
        <div className="field">
          <label htmlFor="art-kind">类型</label>
          <select id="art-kind" className="select" value={kind} onChange={(e) => setKind(e.target.value)}>
            <option value="doc">文档</option>
            <option value="html">HTML 原型</option>
            <option value="code">代码</option>
            <option value="report">报告</option>
            <option value="link">链接</option>
            <option value="file">其他文件</option>
          </select>
        </div>
        <div className="field">
          <label htmlFor="art-path">工作区相对路径（可选）</label>
          <input
            id="art-path"
            className="input"
            value={path}
            onChange={(e) => setPath(e.target.value)}
            placeholder="例如 docs/research.md"
          />
        </div>
        <div className="field field-full">
          <label htmlFor="art-url">链接地址（链接类型必填）</label>
          <input
            id="art-url"
            className="input"
            value={url}
            onChange={(e) => setUrl(e.target.value)}
            placeholder="https://…"
          />
        </div>
        <div className="field field-full">
          <label htmlFor="art-desc">说明</label>
          <input
            id="art-desc"
            className="input"
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            placeholder="一句话说明这个产物的用途"
          />
        </div>
        <div className="field field-full">
          <label htmlFor="art-content">文本内容（可选）</label>
          <textarea
            id="art-content"
            className="textarea"
            rows={4}
            value={content}
            onChange={(e) => setContent(e.target.value)}
            placeholder="直接粘贴文档文本，或在路径中引用工作区文件"
          />
        </div>
      </form>
      {error ? <ErrorBanner message={error} /> : null}
    </Modal>
  );
}
