import { useCallback, useEffect, useState } from 'react';
import type { Artifact, ArtifactContent } from '../types';
import { api, errorMessage } from '../api';
import { Modal } from './Modal';
import { Icon } from './Icon';
import { Chip, ErrorBanner, Spinner } from './ui';
import { artifactKindMeta, copyText, cx, formatDateTime, formatSize, isHtmlArtifact } from '../util';

export interface ArtifactPreviewModalProps {
  projectId: string;
  artifactId: string;
  fallback?: Partial<Artifact>;
  onClose: () => void;
}

export function ArtifactPreviewModal({ projectId, artifactId, fallback, onClose }: ArtifactPreviewModalProps) {
  const [data, setData] = useState<ArtifactContent | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [mode, setMode] = useState<'preview' | 'source'>('preview');
  const [copied, setCopied] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const res = await api.get<ArtifactContent>(
        `/projects/${encodeURIComponent(projectId)}/artifacts/${encodeURIComponent(artifactId)}/content`,
      );
      setData(res || null);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setLoading(false);
    }
  }, [projectId, artifactId]);

  useEffect(() => {
    void load();
  }, [load]);

  const title = data?.title || fallback?.title || '产物预览';
  const kind = data?.kind || fallback?.kind || 'file';
  const path = data?.path ?? fallback?.path ?? '';
  const url = fallback?.url || '';
  const description = fallback?.description || '';
  const content = data?.content;
  const hasContent = typeof content === 'string' && content.length > 0;
  const html = isHtmlArtifact(kind, path);
  const kindMeta = artifactKindMeta(kind);
  const updateTime = fallback?.updated_at;

  const handleCopyPath = async () => {
    if (!path) return;
    const ok = await copyText(path);
    if (ok) {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    }
  };

  return (
    <Modal
      title={
        <span className="artifact-modal-title">
          <span className="artifact-modal-title-text">{title}</span>
          <Chip tone={kindMeta.tone}>{kindMeta.label}</Chip>
          {data?.version ? <span className="artifact-version">v{data.version}</span> : null}
        </span>
      }
      subtitle={description || undefined}
      size="full"
      onClose={onClose}
      bodyClassName="artifact-modal-body"
    >
      <div className="artifact-toolbar">
        <div className="artifact-path-row">
          {path ? (
            <>
              <Icon name="file" size={15} />
              <span className="artifact-path-label">在工作区打开路径：</span>
              <code className="artifact-path">{path}</code>
              <button type="button" className="btn btn-sm btn-secondary" onClick={handleCopyPath}>
                <Icon name={copied ? 'check' : 'copy'} size={13} />
                {copied ? '已复制' : '复制路径'}
              </button>
            </>
          ) : (
            <span className="artifact-path-none">
              <Icon name="info" size={14} /> 该产物未关联工作区文件
            </span>
          )}
        </div>
        <div className="artifact-toolbar-right">
          {updateTime ? <span className="muted small">更新于 {formatDateTime(updateTime)}</span> : null}
          {html && hasContent ? (
            <div className="segmented" role="tablist" aria-label="预览模式">
              <button
                type="button"
                role="tab"
                aria-selected={mode === 'preview'}
                className={cx('segmented-item', mode === 'preview' && 'is-active')}
                onClick={() => setMode('preview')}
              >
                预览
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={mode === 'source'}
                className={cx('segmented-item', mode === 'source' && 'is-active')}
                onClick={() => setMode('source')}
              >
                源码
              </button>
            </div>
          ) : null}
        </div>
      </div>

      {loading ? (
        <div className="artifact-stage artifact-stage-center">
          <Spinner size={24} />
          <span>正在读取产物内容…</span>
        </div>
      ) : error ? (
        <div className="artifact-stage artifact-stage-center">
          <ErrorBanner message={error} onRetry={() => void load()} />
        </div>
      ) : html && hasContent && mode === 'preview' ? (
        <div className="artifact-stage artifact-stage-html">
          <iframe
            className="artifact-iframe"
            title={title}
            srcDoc={content || ''}
            sandbox="allow-scripts allow-same-origin"
          />
        </div>
      ) : hasContent ? (
        <div className="artifact-stage artifact-stage-code">
          <pre className="artifact-pre">{content}</pre>
        </div>
      ) : (
        <div className="artifact-stage artifact-stage-center">
          <div className="artifact-empty">
            <div className="artifact-empty-icon">
              <Icon name="file" size={24} />
            </div>
            <div className="artifact-empty-title">没有可预览的文本内容</div>
            <div className="artifact-empty-hint">
              {url ? (
                <a className="btn btn-primary" href={url} target="_blank" rel="noreferrer noopener">
                  <Icon name="external" size={15} /> 打开链接
                </a>
              ) : path ? (
                <>文件位于项目工作区：<code>{path}</code></>
              ) : (
                '该产物可能是二进制文件或外部资源，请在工作区中查看。'
              )}
            </div>
            {typeof content === 'string' && content.length > 0 ? (
              <div className="muted small">内容大小约 {formatSize(content.length)}</div>
            ) : null}
          </div>
        </div>
      )}

      {url && (hasContent || html) ? (
        <div className="artifact-url-note">
          <Icon name="link" size={14} />
          <span>关联链接：</span>
          <a href={url} target="_blank" rel="noreferrer noopener">
            {url}
          </a>
        </div>
      ) : null}
    </Modal>
  );
}
