import { useId } from 'react';
import type { ReactNode } from 'react';
import type { Artifact, Decision, Member, Message } from '../types';
import { Avatar, Chip } from './ui';
import { Icon } from './Icon';
import { Markdown } from './Markdown';
import { DecisionCard } from './DecisionCard';
import { CollapsibleBody } from './CollapsibleBody';
import { artifactKindMeta, cx, formatClock, formatDateTime } from '../util';

export interface MessageItemProps {
  message: Message;
  projectId: string;
  members: Member[];
  decisions: Decision[];
  artifacts: Artifact[];
  onOpenArtifact: (artifactId: string) => void;
  onRefetch: () => void | Promise<void>;
  compact?: boolean;
  /** 仅主对话 AssistantChat 启用折叠；DiscussionsTab / compact 保持原样 */
  collapsible?: boolean;
  /** 助理正在处理上一轮时暂存在队列中的用户消息 */
  queued?: boolean;
  /** 会话层按 message.id 缓存的展开状态 */
  expanded?: boolean;
  onToggleExpanded?: (messageId: string, expanded: boolean) => void;
}

const REPORT_META: Record<string, { label: string; icon: string; tone: string }> = {
  delivery: { label: '交付说明', icon: 'box', tone: 'violet' },
  progress: { label: '进展汇报', icon: 'activity', tone: 'info' },
  report: { label: '阶段报告', icon: 'file-text', tone: 'primary' },
  decision_result: { label: '决定已记录', icon: 'check-circle', tone: 'ok' },
};

const ASSISTANT_ROLE = '团队助理';

const ROLE_KEY_LABEL: Record<string, string> = {
  assistant: '团队助理',
  product: '产品经理',
  product_manager: '产品经理',
  pm: '产品经理',
  design: '设计师',
  designer: '设计师',
  ux: '设计师',
  dev: '研发工程师',
  developer: '研发工程师',
  engineer: '研发工程师',
  qa: '测试工程师',
  test: '测试工程师',
  tester: '测试工程师',
  ops: '运营',
  operation: '运营',
  operator: '运营',
};

function memberRoleLabel(member?: Member): string {
  if (!member) return '';
  if (member.kind === 'assistant') {
    const title = (member.title || '').trim();
    return title && title !== ASSISTANT_ROLE ? `${ASSISTANT_ROLE} · ${title}` : ASSISTANT_ROLE;
  }
  const title = (member.title || '').trim();
  if (title) return title;
  const key = (member.role_key || '').trim();
  return key ? ROLE_KEY_LABEL[key.toLowerCase()] || key : '';
}

interface ArtifactChipsProps {
  ids: string[];
  artifacts: Artifact[];
  onOpenArtifact: (id: string) => void;
}

export function ArtifactChips({ ids, artifacts, onOpenArtifact }: ArtifactChipsProps) {
  if (!ids.length) return null;
  return (
    <div className="artifact-chips">
      {ids.map((id) => {
        const art = artifacts.find((a) => String(a.id) === String(id));
        if (!art) {
          return (
            <span key={id} className="artifact-chip is-missing">
              <Icon name="file" size={14} />
              <span>产物 {id}</span>
            </span>
          );
        }
        const meta = artifactKindMeta(art.kind);
        return (
          <button
            key={id}
            type="button"
            className="artifact-chip"
            onClick={() => onOpenArtifact(art.id)}
            title={`预览：${art.title}`}
          >
            <Icon name={meta.icon} size={14} />
            <span className="artifact-chip-title">{art.title}</span>
            <span className="artifact-chip-kind">{meta.label}</span>
          </button>
        );
      })}
    </div>
  );
}

function str(v: unknown): string {
  return typeof v === 'string' ? v : v == null ? '' : String(v);
}

interface ArtifactCardProps {
  artifact?: Artifact;
  refs: Record<string, unknown>;
  onOpenArtifact: (id: string) => void;
}

function ArtifactCard({ artifact, refs, onOpenArtifact }: ArtifactCardProps) {
  const kind = artifact?.kind || str(refs.kind) || 'file';
  const meta = artifactKindMeta(kind);
  const title = artifact?.title || str(refs.artifact_title) || str(refs.title) || '未命名产物';
  const path = artifact?.path || str(refs.path);
  const description = artifact?.description || '';
  return (
    <div className="artifact-card">
      <div className={`artifact-card-icon tone-${meta.tone}`}>
        <Icon name={meta.icon} size={20} />
      </div>
      <div className="artifact-card-main">
        <div className="artifact-card-top">
          <span className="artifact-card-title">{title}</span>
          <Chip tone={meta.tone}>{meta.label}</Chip>
          {artifact?.version ? <span className="artifact-version">v{artifact.version}</span> : null}
        </div>
        {description ? <div className="artifact-card-desc">{description}</div> : null}
        {path ? (
          <div className="artifact-card-path">
            <Icon name="file" size={12} />
            <code>{path}</code>
          </div>
        ) : null}
      </div>
      {artifact ? (
        <button type="button" className="btn btn-secondary btn-sm artifact-card-open" onClick={() => onOpenArtifact(artifact.id)}>
          <Icon name="eye" size={14} />
          预览
        </button>
      ) : (
        <span className="muted small">产物暂不可用</span>
      )}
    </div>
  );
}

export function MessageItem({
  message,
  projectId,
  members,
  decisions,
  artifacts,
  onOpenArtifact,
  onRefetch,
  compact,
  collapsible = false,
  queued = false,
  expanded,
  onToggleExpanded,
}: MessageItemProps) {
  const member =
    members.find((m) => message.sender_member_id && String(m.id) === String(message.sender_member_id)) ||
    members.find((m) => m.name === message.sender_name);
  const senderType = message.sender_type || 'member';
  const roleClass = senderType === 'user' ? 'user' : senderType === 'system' ? 'system' : member?.kind === 'assistant' ? 'assistant' : 'member';
  const displayName = senderType === 'user' ? '你' : senderType === 'system' ? '系统' : member?.name || message.sender_name || '成员';
  const roleLabel = senderType === 'member' || (!senderType && member) ? memberRoleLabel(member) : '';

  const refs: Record<string, unknown> =
    message.refs && typeof message.refs === 'object' && !Array.isArray(message.refs)
      ? (message.refs as Record<string, unknown>)
      : {};

  const nestedDecision =
    refs.decision && typeof refs.decision === 'object' ? (refs.decision as Record<string, unknown>) : null;
  const decisionId = refs.decision_id != null ? String(refs.decision_id) : nestedDecision?.id != null ? String(nestedDecision.id) : '';
  const decision = decisionId ? decisions.find((d) => String(d.id) === decisionId) : undefined;

  const rawIds: unknown[] = Array.isArray(refs.artifact_ids)
    ? refs.artifact_ids
    : refs.artifact_id != null
      ? [refs.artifact_id]
      : [];
  const artifactIds = rawIds.filter((x) => x != null).map((x) => String(x));
  const primaryArtifactId = refs.artifact_id != null ? String(refs.artifact_id) : artifactIds[0] || '';
  const primaryArtifact = primaryArtifactId ? artifacts.find((a) => String(a.id) === primaryArtifactId) : undefined;

  const kind = message.kind || 'chat';
  const isDecision = kind === 'decision' || kind === 'approval' || !!decisionId;
  const isReport = !isDecision && (kind === 'delivery' || kind === 'progress' || kind === 'report' || kind === 'decision_result');
  const isArtifact = !isDecision && !kindIsReport(kind) && (kind === 'artifact' || refs.artifact_id != null);
  const content = message.content || '';
  const detailMarkdown = typeof refs.detail_markdown === 'string' ? refs.detail_markdown.trim() : '';
  const detailPanelId = useId().replace(/:/g, '');
  const contentChars = Array.from(content).length;
  const isMemberChat = roleClass === 'assistant' || roleClass === 'member';
  // H6 存量超长消息兜底：无详情结构的旧拼接长消息默认只展示前 300 字摘要，按需展开全文。
  const isLegacyLong =
    collapsible && isMemberChat && contentChars > 300 && !detailMarkdown && artifactIds.length === 0;
  const historyExpanded = !!expanded;
  const legacySummary = isLegacyLong ? `${Array.from(content).slice(0, 300).join('').trimEnd()}…` : '';

  const renderMarkdown = (text: string, limit: number, enableAt: number, className?: string) => {
    const md = (
      <Markdown text={text} projectId={projectId} basePath={primaryArtifact?.path || undefined} />
    );
    if (!collapsible) {
      return className ? <div className={className}>{md}</div> : md;
    }
    return (
      <CollapsibleBody
        limit={limit}
        enableAt={enableAt}
        expanded={expanded}
        onExpandedChange={(next) => onToggleExpanded?.(message.id, next)}
        charCount={text.length}
        className={className}
      >
        {md}
      </CollapsibleBody>
    );
  };

  const clockLabel = formatClock(message.created_at);
  const fullTimeLabel = formatDateTime(message.created_at);
  const speakerAria = `${displayName}${roleLabel ? `（${roleLabel}）` : ''} ${clockLabel} 发言`;
  const roleChipClass = roleClass === 'assistant' ? 'msg-role msg-role-assistant' : 'msg-role msg-role-member';

  const head = (
    <div className="msg-head">
      <span className="msg-identity">
        <span className="msg-name">{displayName}</span>
        {roleLabel ? <span className={roleChipClass}>{roleLabel}</span> : null}
      </span>
      <span className="msg-time" title={fullTimeLabel}>
        {clockLabel}
      </span>
      {queued ? <span className="msg-queued-chip">排队中</span> : null}
    </div>
  );

  /* ---------------- 普通聊天消息 ---------------- */
  if (!isDecision && !isReport && !isArtifact) {
    if (roleClass === 'system') {
      return (
        <div
          className={cx('msg-system', compact && 'is-compact')}
          role="note"
          aria-label={`系统提示 ${clockLabel}`}
        >
          <span className="msg-system-badge">系统</span>
          <Icon name="info" size={13} />
          <span className="msg-system-text">{content || message.title || ''}</span>
          <span className="msg-time" title={fullTimeLabel}>
            {clockLabel}
          </span>
        </div>
      );
    }
    const bubble = (
      <div className="msg-bubble">
        {content ? (
          collapsible && isMemberChat ? (
            isLegacyLong ? (
              <>
                <div className="msg-summary" id={`${detailPanelId}-history`}>
                  <Markdown text={historyExpanded ? content : legacySummary} projectId={projectId} />
                </div>
                <div className="collapsible-bar">
                  <button
                    type="button"
                    className="collapsible-toggle"
                    aria-expanded={historyExpanded}
                    aria-controls={`${detailPanelId}-history`}
                    onClick={() => onToggleExpanded?.(message.id, !historyExpanded)}
                  >
                    <span>
                      {historyExpanded
                        ? '收起完整历史内容 ▴'
                        : `查看完整历史内容（约 ${contentChars.toLocaleString()} 字）`}
                    </span>
                  </button>
                </div>
              </>
            ) : (
              <>
                <Markdown text={content} projectId={projectId} />
                {detailMarkdown ? (
                  <>
                    <div className="collapsible-bar detail-bar">
                      <button
                        type="button"
                        className="collapsible-toggle"
                        aria-expanded={historyExpanded}
                        aria-controls={`${detailPanelId}-detail`}
                        onClick={() => onToggleExpanded?.(message.id, !historyExpanded)}
                      >
                        <span>{historyExpanded ? '收起详情 ▴' : '查看详情 ▾'}</span>
                      </button>
                    </div>
                    {historyExpanded ? (
                      <div className="msg-detail" id={`${detailPanelId}-detail`}>
                        <Markdown text={detailMarkdown} projectId={projectId} />
                      </div>
                    ) : null}
                  </>
                ) : null}
              </>
            )
          ) : (
            renderMarkdown(content, 220, 240)
          )
        ) : null}
        {!content && message.title ? <div className="msg-bubble-title">{message.title}</div> : null}
        {artifactIds.length > 0 ? (
          <ArtifactChips ids={artifactIds} artifacts={artifacts} onOpenArtifact={onOpenArtifact} />
        ) : null}
      </div>
    );
    return (
      <div
        className={cx('msg', `msg-${roleClass}`, compact && 'msg-compact', queued && 'is-queued')}
        role="article"
        aria-label={speakerAria}
      >
        {roleClass !== 'user' ? <Avatar name={displayName} size={compact ? 26 : 32} assistant={roleClass === 'assistant'} /> : null}
        <div className="msg-body">
          {head}
          {bubble}
        </div>
      </div>
    );
  }

  /* ---------------- 卡片类消息 ---------------- */
  let card: ReactNode = null;

  if (isDecision) {
    if (decision) {
      card = (
        <>
          {kind === 'decision_result' && content.trim() ? (
            <div className="msg-caption">{renderMarkdown(content, 220, 240)}</div>
          ) : null}
          <DecisionCard decision={decision} projectId={projectId} onResolved={onRefetch} compact={compact} />
        </>
      );
    } else {
      card = (
        <div className="decision-card decision-missing">
          <div className="decision-head">
            <div className="decision-head-left">
              <span className="decision-icon tone-warn">
                <Icon name="zap" size={16} />
              </span>
              <span className="decision-kind">{kind === 'approval' ? '审批请求' : '决策请求'}</span>
            </div>
            <Chip tone="warn">等待处理</Chip>
          </div>
          <h4 className="decision-title">{message.title || '需要你决定的事项'}</h4>
          <div className="report-body">
            <Markdown
              text={content || '决策详情暂时无法加载，请稍后在「决策」标签页查看或刷新重试。'}
              projectId={projectId}
            />
          </div>
        </div>
      );
    }
  } else if (isReport) {
    const meta = REPORT_META[kind] || REPORT_META.report;
    card = (
      <div className={cx('report-card', `report-${kind}`)}>
        <div className="report-head">
          <span className={`report-icon tone-${meta.tone}`}>
            <Icon name={meta.icon} size={16} />
          </span>
          <span className="report-kind">{meta.label}</span>
        </div>
        {message.title ? <h4 className="report-title">{message.title}</h4> : null}
        {renderMarkdown(content, 240, 260, 'report-body')}
        <ArtifactChips ids={artifactIds} artifacts={artifacts} onOpenArtifact={onOpenArtifact} />
      </div>
    );
  } else if (isArtifact) {
    const extraIds = artifactIds.filter((id) => id !== primaryArtifactId);
    card = (
      <>
        {content.trim() ? (
          <div className="msg-caption">{renderMarkdown(content, 220, 240)}</div>
        ) : null}
        <ArtifactCard artifact={primaryArtifact} refs={refs} onOpenArtifact={onOpenArtifact} />
        {extraIds.length > 0 ? (
          <ArtifactChips ids={extraIds} artifacts={artifacts} onOpenArtifact={onOpenArtifact} />
        ) : null}
      </>
    );
  }

  if (roleClass === 'system') {
    return (
      <div
        className={cx('msg', 'msg-system-rich', 'msg-rich', compact && 'msg-compact')}
        role="article"
        aria-label={`系统 ${clockLabel} 消息`}
      >
        <div className="msg-body">
          {head}
          {card}
        </div>
      </div>
    );
  }

  return (
    <div
      className={cx('msg', `msg-${roleClass}`, 'msg-rich', compact && 'msg-compact')}
      role="article"
      aria-label={speakerAria}
    >
      {roleClass !== 'user' ? <Avatar name={displayName} size={compact ? 26 : 32} assistant={roleClass === 'assistant'} /> : null}
      <div className="msg-body">
        {head}
        {card}
      </div>
    </div>
  );
}

function kindIsReport(kind: string): boolean {
  return kind === 'delivery' || kind === 'progress' || kind === 'report' || kind === 'decision_result';
}
