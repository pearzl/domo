import { useMemo, useState } from 'react';
import type { FormEvent, KeyboardEvent } from 'react';
import type { Artifact, Member } from '../types';
import { api, errorMessage } from '../api';
import { useToast } from './Toast';
import { Modal } from './Modal';
import { Chip, EmptyState, ErrorBanner, Spinner } from './ui';
import { Icon } from './Icon';
import { artifactKindMeta, formatDateTime, isHtmlArtifact, relativeTime, sortByTimeDesc } from '../util';

export interface ArtifactsTabProps {
  projectId: string;
  artifacts: Artifact[];
  members: Member[];
  onOpenArtifact: (artifactId: string) => void;
  onRefetch: () => void | Promise<void>;
}

export function ArtifactsTab({ projectId, artifacts, members, onOpenArtifact, onRefetch }: ArtifactsTabProps) {
  const [adding, setAdding] = useState(false);

  const sorted = useMemo(() => sortByTimeDesc(artifacts, (a) => a.updated_at || a.created_at), [artifacts]);
  const ownerName = (a: Artifact): string => {
    if (!a.member_id) return '你';
    const m = members.find((x) => String(x.id) === String(a.member_id));
    return m ? m.name : '团队成员';
  };

  return (
    <div className="tab-body artifacts-tab">
      <div className="tab-toolbar">
        <span className="tab-toolbar-info">
          共 <strong>{artifacts.length}</strong> 个产物 · 点击卡片预览内容
        </span>
        <button type="button" className="btn btn-secondary btn-sm" onClick={() => setAdding(true)}>
          <Icon name="plus" size={14} />
          添加链接/文档
        </button>
      </div>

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
        <div className="artifact-grid">
          {sorted.map((a) => {
            const meta = artifactKindMeta(a.kind);
            const html = isHtmlArtifact(a.kind, a.path);
            const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
              if (e.key === 'Enter' || e.key === ' ') {
                e.preventDefault();
                onOpenArtifact(a.id);
              }
            };
            return (
              <div
                key={a.id}
                className="artifact-tile"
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
                    {ownerName(a)}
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
