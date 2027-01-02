import { useCallback, useEffect, useState } from 'react';
import type { Artifact, ArtifactContent } from '../types';
import { api, errorMessage } from '../api';
import { Modal } from './Modal';
import { Icon } from './Icon';
import { Chip, ErrorBanner, Spinner } from './ui';
import { Markdown } from './Markdown';
import { useToast } from './Toast';
import { artifactKindMeta, copyText, cx, formatDateTime, formatSize } from '../util';
import { artifactOpenUrl, artifactPreviewKind, artifactRawUrl } from '../artifactPreview';
import type { ArtifactOpenAction } from '../artifactPreview';
import './artifactPreview.css';

export interface ArtifactPreviewModalProps {
  projectId: string;
  artifactId: string;
  fallback?: Partial<Artifact>;
  onClose: () => void;
}

export function ArtifactPreviewModal({ projectId, artifactId, fallback, onClose }: ArtifactPreviewModalProps) {
  const toast = useToast();
  const [data, setData] = useState<ArtifactContent | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [mode, setMode] = useState<'preview' | 'source'>('preview');
  const [copied, setCopied] = useState(false);
  const [mediaLoading, setMediaLoading] = useState(false);
  const [mediaError, setMediaError] = useState<string | null>(null);
  const [mediaAttempt, setMediaAttempt] = useState(0);
  const [opening, setOpening] = useState<ArtifactOpenAction | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    setMediaError(null);
    setMediaAttempt(0);
    try {
      const res = await api.get<ArtifactContent>(
        `/projects/${encodeURIComponent(projectId)}/artifacts/${encodeURIComponent(artifactId)}/content`,
      );
      setData(res || null);
      const nextKind = (res?.kind || fallback?.kind || 'file').toLowerCase();
      const nextPath = res?.path ?? fallback?.path ?? '';
      const preview = artifactPreviewKind(nextKind, nextPath);
      setMediaLoading(preview === 'image' || preview === 'video' || preview === 'audio');
      setMode('preview');
    } catch (e) {
      setError(errorMessage(e));
      setMediaLoading(false);
    } finally {
      setLoading(false);
    }
  }, [projectId, artifactId, fallback?.kind, fallback?.path]);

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
  const previewKind = artifactPreviewKind(kind, path);
  const html = previewKind === 'html';
  const markdown = previewKind === 'markdown';
  const image = previewKind === 'image';
  const video = previewKind === 'video';
  const audio = previewKind === 'audio';
  const pdf = previewKind === 'pdf';
  const kindMeta = artifactKindMeta(kind);
  const updateTime = fallback?.updated_at;
  const rawUrl = artifactRawUrl(projectId, artifactId) + (mediaAttempt > 0 ? `?retry=${mediaAttempt}` : '');
  const tooLarge =
    data?.too_large === true || (typeof content === 'string' && content.includes('文件较大'));
  const unsupportedContent =
    typeof content === 'string' &&
    (content.includes('二进制文件') || content.includes('非文本文件'));
  const sizeBytes =
    typeof data?.size_bytes === 'number' && Number.isFinite(data.size_bytes) ? data.size_bytes : null;

  const formatByteSize = (bytes: number) => {
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  };
  // 视频默认静音（仍不自动播放）；同时写入属性以满足默认静音约束。
  const bindVideoRef = useCallback((el: HTMLVideoElement | null) => {
    if (el) {
      el.muted = true;
      el.setAttribute('muted', '');
    }
  }, []);

  const handleCopyPath = async () => {
    if (!path) return;
    const ok = await copyText(path);
    if (ok) {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    }
  };

  const retryMedia = () => {
    setMediaError(null);
    setMediaLoading(true);
    setMediaAttempt((n) => n + 1);
  };

  const handleOpen = async (action: ArtifactOpenAction) => {
    if (opening) return;
    setOpening(action);
    try {
      await api.post(artifactOpenUrl(projectId, artifactId), { action });
      toast(
        action === 'reveal'
          ? '已在文件浏览器中打开'
          : action === 'folder'
            ? '已打开所在文件夹'
            : action === 'workspace'
              ? '已打开项目工作区'
              : '已用默认应用打开文件',
      );
    } catch (e) {
      toast(errorMessage(e), 'error');
    } finally {
      setOpening(null);
    }
  };

  const openButtonLabel = (action: ArtifactOpenAction, text: string) => (
    <>
      {opening === action ? <Spinner size={13} /> : <Icon name="folder" size={13} />}
      {text}
    </>
  );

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
              <span className="artifact-path-label">工作区文件：</span>
              <code className="artifact-path">{path}</code>
              <button
                type="button"
                className="btn btn-sm btn-secondary"
                onClick={() => void handleOpen('reveal')}
                disabled={Boolean(opening)}
                title="在系统文件浏览器中打开并选中该文件"
              >
                {openButtonLabel('reveal', '在文件浏览器打开')}
              </button>
              <button
                type="button"
                className="btn btn-sm btn-secondary"
                onClick={() => void handleOpen('open')}
                disabled={Boolean(opening)}
                title="使用系统默认应用直接打开该文件"
              >
                {opening === 'open' ? <Spinner size={13} /> : <Icon name="external" size={13} />}
                打开文件
              </button>
              <button
                type="button"
                className="btn btn-sm btn-secondary"
                onClick={() => void handleOpen('folder')}
                disabled={Boolean(opening)}
                title="打开该文件所在的文件夹"
              >
                {opening === 'folder' ? <Spinner size={13} /> : <Icon name="folder" size={13} />}
                打开所在文件夹
              </button>
              <button type="button" className="btn btn-sm btn-secondary" onClick={handleCopyPath}>
                <Icon name={copied ? 'check' : 'copy'} size={13} />
                {copied ? '已复制' : '复制路径'}
              </button>
            </>
          ) : (
            <>
              <span className="artifact-path-none">
                <Icon name="info" size={14} /> 该产物未关联工作区文件
              </span>
              <button
                type="button"
                className="btn btn-sm btn-secondary"
                onClick={() => void handleOpen('workspace')}
                disabled={Boolean(opening)}
                title="在系统文件浏览器中打开项目工作区文件夹"
              >
                {opening === 'workspace' ? <Spinner size={13} /> : <Icon name="folder" size={13} />}
                打开项目工作区
              </button>
            </>
          )}
        </div>
        <div className="artifact-toolbar-right">
          {updateTime ? <span className="muted small">更新于 {formatDateTime(updateTime)}</span> : null}
          {(html || markdown) && hasContent ? (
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
      ) : image ? (
        <div className="artifact-stage artifact-stage-media">
          {mediaError ? (
            <div className="artifact-media-failure" role="alert">
              <div className="artifact-media-failure-icon">
                <Icon name="alert" size={20} />
              </div>
              <div>{mediaError}</div>
              <div className="artifact-preview-hint">
                文件路径：<code>{path}</code>
              </div>
              <button type="button" className="btn btn-sm btn-secondary" onClick={retryMedia}>
                <Icon name="refresh" size={13} /> 重试加载
              </button>
            </div>
          ) : (
            <>
              <img
                className="artifact-image"
                src={rawUrl}
                alt={title}
                onLoad={() => setMediaLoading(false)}
                onError={() => {
                  setMediaLoading(false);
                  setMediaError(
                    '无法加载图片预览：文件可能不存在、过大或格式不受支持。请确认文件仍在项目工作区内，或使用「在文件浏览器打开」查看。',
                  );
                }}
              />
              {mediaLoading ? (
                <div className="artifact-preview-hint" role="status">
                  正在加载图片预览…
                </div>
              ) : null}
            </>
          )}
        </div>
      ) : video ? (
        <div className="artifact-stage artifact-stage-media">
          {mediaError ? (
            <div className="artifact-media-failure" role="alert">
              <div className="artifact-media-failure-icon">
                <Icon name="alert" size={20} />
              </div>
              <div>{mediaError}</div>
              <div className="artifact-preview-hint">
                文件路径：<code>{path}</code>
              </div>
              <button type="button" className="btn btn-sm btn-secondary" onClick={retryMedia}>
                <Icon name="refresh" size={13} /> 重试加载
              </button>
            </div>
          ) : (
            <>
              <video
                className="artifact-video"
                src={rawUrl}
                controls
                muted
                preload="metadata"
                ref={bindVideoRef}
                onLoadedMetadata={() => setMediaLoading(false)}
                onCanPlay={() => setMediaLoading(false)}
                onError={() => {
                  setMediaLoading(false);
                  setMediaError(
                    '无法加载视频预览：文件可能不存在、过大、格式不受支持或浏览器不支持该编码。请确认文件仍在项目工作区内，或使用「在文件浏览器打开」查看。',
                  );
                }}
              >
                当前浏览器不支持视频播放。
              </video>
              {mediaLoading ? (
                <div className="artifact-preview-hint" role="status">
                  正在加载视频预览…
                </div>
              ) : null}
            </>
          )}
        </div>
      ) : audio ? (
        <div className="artifact-stage artifact-stage-media artifact-stage-audio">
          {mediaError ? (
            <div className="artifact-media-failure" role="alert">
              <div className="artifact-media-failure-icon">
                <Icon name="alert" size={20} />
              </div>
              <div>{mediaError}</div>
              <div className="artifact-preview-hint">
                文件路径：<code>{path}</code>
              </div>
              <button type="button" className="btn btn-sm btn-secondary" onClick={retryMedia}>
                <Icon name="refresh" size={13} /> 重试加载
              </button>
            </div>
          ) : (
            <>
              <div className="artifact-audio-head">
                <span className="artifact-audio-icon">
                  <Icon name="file" size={22} />
                </span>
                <div className="artifact-audio-title">{title}</div>
              </div>
              <audio
                className="artifact-audio"
                src={rawUrl}
                controls
                preload="metadata"
                onLoadedMetadata={() => setMediaLoading(false)}
                onCanPlay={() => setMediaLoading(false)}
                onError={() => {
                  setMediaLoading(false);
                  setMediaError(
                    '无法加载音频预览：文件可能不存在、过大、格式不受支持或浏览器不支持该编码。请确认文件仍在项目工作区内，或使用「在文件浏览器打开」查看。',
                  );
                }}
              >
                当前浏览器不支持音频播放。
              </audio>
              {mediaLoading ? (
                <div className="artifact-preview-hint" role="status">
                  正在加载音频预览…
                </div>
              ) : null}
            </>
          )}
        </div>
      ) : pdf ? (
        <div className="artifact-stage artifact-stage-pdf">
          <iframe className="artifact-pdf" title={title} src={rawUrl} />
        </div>
      ) : tooLarge ? (
        <div className="artifact-stage artifact-stage-center">
          <div className="artifact-empty">
            <div className="artifact-empty-icon">
              <Icon name="file" size={24} />
            </div>
            <div className="artifact-empty-title">文件较大，暂不支持在线预览</div>
            <div className="artifact-empty-hint">
              文件较大，请使用「在文件浏览器打开」在本地工作区查看：
              <code>{path || '（未关联工作区文件）'}</code>
            </div>
            {sizeBytes !== null ? (
              <div className="muted small">
                文件大小约 {formatByteSize(sizeBytes)}（{sizeBytes.toLocaleString('en-US')} 字节）
              </div>
            ) : null}
            {path ? (
              <div className="artifact-empty-actions">
                <button type="button" className="btn btn-sm btn-primary" onClick={() => void handleOpen('reveal')}>
                  <Icon name="folder" size={13} /> 在文件浏览器打开
                </button>
                <button type="button" className="btn btn-sm btn-secondary" onClick={() => void handleOpen('open')}>
                  <Icon name="external" size={13} /> 打开文件
                </button>
              </div>
            ) : null}
          </div>
        </div>
      ) : (html || markdown) && hasContent && mode === 'preview' ? (
        html ? (
          <div className="artifact-stage artifact-stage-html">
            <iframe
              className="artifact-iframe"
              title={title}
              srcDoc={content || ''}
              sandbox="allow-scripts allow-same-origin"
            />
          </div>
        ) : (
          <div className="artifact-stage artifact-stage-markdown">
            <Markdown text={content} projectId={projectId} basePath={path} />
          </div>
        )
      ) : hasContent && !unsupportedContent ? (
        <div className="artifact-stage artifact-stage-code">
          <pre className="artifact-pre">{content}</pre>
        </div>
      ) : (
        <div className="artifact-stage artifact-stage-center">
          <div className="artifact-empty">
            <div className="artifact-empty-icon">
              <Icon name="file" size={24} />
            </div>
            <div className="artifact-empty-title">
              {unsupportedContent ? '该文件暂不支持在线预览' : image || video || audio ? '该产物未关联可预览文件' : '没有可预览的文本内容'}
            </div>
            <div className="artifact-empty-hint">
              {url ? (
                <a className="btn btn-primary" href={url} target="_blank" rel="noreferrer noopener">
                  <Icon name="external" size={15} /> 打开链接
                </a>
              ) : path ? (
                <>
                  {unsupportedContent
                    ? '当前支持 Markdown、HTML、图片、视频、音频与 PDF 在线预览；其他格式请使用「在文件浏览器打开」查看。'
                    : '文件位于项目工作区：'}
                  <code>{path}</code>
                </>
              ) : (
                '该产物可能是二进制文件或外部资源，请在项目工作区中查看。'
              )}
            </div>
            {path && unsupportedContent ? (
              <div className="artifact-empty-actions">
                <button type="button" className="btn btn-sm btn-primary" onClick={() => void handleOpen('reveal')}>
                  <Icon name="folder" size={13} /> 在文件浏览器打开
                </button>
                <button type="button" className="btn btn-sm btn-secondary" onClick={() => void handleOpen('open')}>
                  <Icon name="external" size={13} /> 打开文件
                </button>
              </div>
            ) : null}
            {!tooLarge && typeof content === 'string' && content.length > 0 ? (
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
