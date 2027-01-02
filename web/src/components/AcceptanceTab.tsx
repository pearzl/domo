import { useMemo, useState } from 'react';
import type { Artifact, Message, ProjectCard } from '../types';
import { api, errorMessage } from '../api';
import { useToast } from './Toast';
import { Chip, Spinner } from './ui';
import { Icon } from './Icon';
import { Markdown } from './Markdown';
import { artifactKindMeta, formatDateTime, relativeTime } from '../util';

export interface AcceptanceTabProps {
  projectId: string;
  project: ProjectCard;
  latestDelivery?: Message | null;
  artifacts: Artifact[];
  onOpenArtifact: (artifactId: string) => void;
  onOpenArtifacts: () => void;
  onRefetch: () => void | Promise<void>;
}

export function AcceptanceTab({
  projectId,
  project,
  latestDelivery,
  artifacts,
  onOpenArtifact,
  onOpenArtifacts,
  onRefetch,
}: AcceptanceTabProps) {
  const toast = useToast();
  const [busy, setBusy] = useState<'accept' | 'reject' | null>(null);
  const [rejecting, setRejecting] = useState(false);
  const [feedback, setFeedback] = useState('');
  const [error, setError] = useState<string | null>(null);

  const linked = useMemo(() => {
    const refs = (latestDelivery?.refs || {}) as { artifact_ids?: unknown };
    const ids = Array.isArray(refs.artifact_ids)
      ? refs.artifact_ids.filter((id): id is string => typeof id === 'string')
      : [];
    const byId = new Map(artifacts.map((a) => [String(a.id), a]));
    const seen = new Set<string>();
    const out: Artifact[] = [];
    for (const id of ids) {
      const item = byId.get(id);
      if (item && !seen.has(String(item.id))) {
        seen.add(String(item.id));
        out.push(item);
      }
    }
    return out;
  }, [artifacts, latestDelivery]);

  const accepted = Boolean(project.accepted_at);
  const pending = Boolean(project.delivery_submitted) && !accepted;

  const accept = async () => {
    if (busy) return;
    setBusy('accept');
    setError(null);
    try {
      await api.post(`/projects/${encodeURIComponent(projectId)}/acceptance/accept`);
      toast('已通过验收');
      await onRefetch();
    } catch (e) {
      const message = errorMessage(e);
      setError(message);
      toast(message, 'error');
    } finally {
      setBusy(null);
    }
  };

  const reject = async () => {
    if (busy) return;
    const text = feedback.trim();
    if (!text) {
      setError('请填写退回修改意见');
      return;
    }
    setBusy('reject');
    setError(null);
    try {
      await api.post(`/projects/${encodeURIComponent(projectId)}/acceptance/reject`, { feedback: text });
      toast('已退回修改，意见已发送给团队助理');
      setRejecting(false);
      setFeedback('');
      await onRefetch();
    } catch (e) {
      const message = errorMessage(e);
      setError(message);
      toast(message, 'error');
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="tab-body acceptance-tab">
      <div className="acceptance-status-row">
        <Chip tone={accepted ? 'ok' : 'violet'} dot>
          {accepted ? '已验收' : '待你验收'}
        </Chip>
        {accepted && project.accepted_at ? (
          <span className="muted small" title={formatDateTime(project.accepted_at)}>
            验收于 {relativeTime(project.accepted_at)}
          </span>
        ) : null}
      </div>

      {pending ? (
        <div className="acceptance-actions">
          <div className="acceptance-action-row">
            <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={() => void accept()}
              disabled={busy !== null}
            >
              {busy === 'accept' ? <Spinner size={13} /> : <Icon name="check-circle" size={14} />}
              通过验收
            </button>
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={() => {
                setRejecting((v) => !v);
                setError(null);
              }}
              disabled={busy !== null}
            >
              <Icon name="edit" size={14} />
              退回修改
            </button>
          </div>
          {rejecting ? (
            <div className="acceptance-reject-box">
              <textarea
                className="textarea"
                rows={3}
                value={feedback}
                onChange={(e) => setFeedback(e.target.value)}
                placeholder="写清需要修改什么，退回后会发给团队助理并恢复执行"
                maxLength={4000}
                autoFocus
              />
              <div className="acceptance-reject-actions">
                <button
                  type="button"
                  className="btn btn-secondary btn-sm"
                  onClick={() => {
                    setRejecting(false);
                    setError(null);
                  }}
                  disabled={busy !== null}
                >
                  取消
                </button>
                <button
                  type="button"
                  className="btn btn-primary btn-sm"
                  onClick={() => void reject()}
                  disabled={busy !== null || !feedback.trim()}
                >
                  {busy === 'reject' ? <Spinner size={13} /> : <Icon name="send" size={13} />}
                  确认退回
                </button>
              </div>
            </div>
          ) : null}
          {error ? <div className="acceptance-error">{error}</div> : null}
        </div>
      ) : null}

      {latestDelivery ? (
        <div className="acceptance-section">
          <div className="acceptance-section-head">
            <span className="detail-label">交付说明</span>
            <span className="muted small" title={formatDateTime(latestDelivery.created_at)}>
              {latestDelivery.sender_name} · {relativeTime(latestDelivery.created_at)}
            </span>
          </div>
          {latestDelivery.title ? <div className="acceptance-delivery-title">{latestDelivery.title}</div> : null}
          <Markdown text={latestDelivery.content} className="acceptance-delivery-body" projectId={projectId} />
        </div>
      ) : (
        <div className="acceptance-section muted small">暂无提交的交付说明。</div>
      )}

      <div className="acceptance-section">
        <div className="acceptance-section-head">
          <span className="detail-label">交付产物</span>
          <span className="muted small">{linked.length > 0 ? `${linked.length} 项关联产物` : '未关联具体产物'}</span>
        </div>
        {linked.length > 0 ? (
          <div className="acceptance-artifacts">
            {linked.map((a) => {
              const meta = artifactKindMeta(a.kind);
              return (
                <button
                  key={a.id}
                  type="button"
                  className="acceptance-artifact"
                  onClick={() => onOpenArtifact(a.id)}
                >
                  <span className={`artifact-tile-icon tone-${meta.tone}`}>
                    <Icon name={meta.icon} size={17} />
                  </span>
                  <span className="acceptance-artifact-main">
                    <span className="acceptance-artifact-title">{a.title || '未命名产物'}</span>
                    {a.path ? <code className="acceptance-artifact-path">{a.path}</code> : null}
                  </span>
                  <Chip tone={meta.tone}>{meta.label}</Chip>
                  <Icon name="chevron-right" size={14} />
                </button>
              );
            })}
          </div>
        ) : (
          <div className="muted small">交付说明没有引用产物；可在产物页查看项目全部产物。</div>
        )}
        <button type="button" className="btn btn-ghost btn-sm acceptance-all-link" onClick={onOpenArtifacts}>
          <Icon name="file" size={13} />
          查看全部 {artifacts.length} 个产物
        </button>
      </div>
    </div>
  );
}
