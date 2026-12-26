import type { CSSProperties, ReactNode } from 'react';
import { Icon } from './Icon';
import {
  asNumber,
  avatarTone,
  budgetOver,
  budgetPercent,
  cx,
  displayStatusMeta,
  formatMoney,
  initials,
} from '../util';

/* ------------------------------- Avatar ------------------------------- */

export interface AvatarProps {
  name?: string | null;
  size?: number;
  assistant?: boolean;
  className?: string;
}

export function Avatar({ name, size = 32, assistant, className }: AvatarProps) {
  const tone = avatarTone(name);
  const style: CSSProperties = {
    width: size,
    height: size,
    fontSize: Math.max(10, Math.round(size * 0.36)),
  };
  return (
    <span
      className={cx('avatar', `tone-${tone}`, assistant && 'avatar-assistant', className)}
      style={style}
      aria-hidden="true"
    >
      {initials(name)}
    </span>
  );
}

/* ------------------------------- Chips ------------------------------- */

export function Chip({
  children,
  tone = 'neutral',
  dot,
  icon,
  className,
  title,
}: {
  children: ReactNode;
  tone?: string;
  dot?: boolean;
  icon?: string;
  className?: string;
  title?: string;
}) {
  return (
    <span className={cx('chip', `chip-${tone}`, className)} title={title}>
      {dot ? <span className="chip-dot" /> : null}
      {icon ? <Icon name={icon} size={12} /> : null}
      {children}
    </span>
  );
}

export function StatusChip({ status, className }: { status?: string | null; className?: string }) {
  const meta = displayStatusMeta(status);
  return (
    <span className={cx('status-chip', `tone-${meta.tone}`, status === 'waiting_user' && 'is-pulsing', className)}>
      <span className="status-dot" />
      {meta.label}
    </span>
  );
}

/* ------------------------------- Feedback ------------------------------- */

export function Spinner({ size = 16, className }: { size?: number; className?: string }) {
  return <span className={cx('spinner', className)} style={{ width: size, height: size }} aria-hidden="true" />;
}

export function LoadingBlock({ label = '加载中…' }: { label?: string }) {
  return (
    <div className="loading-block" role="status">
      <Spinner size={22} />
      <span>{label}</span>
    </div>
  );
}

export function ErrorBanner({
  message,
  onRetry,
  onClose,
}: {
  message: ReactNode;
  onRetry?: () => void;
  onClose?: () => void;
}) {
  if (!message) return null;
  return (
    <div className="error-banner" role="alert">
      <Icon name="alert" size={17} />
      <div className="error-banner-text">{message}</div>
      {onRetry ? (
        <button type="button" className="btn btn-sm btn-secondary" onClick={onRetry}>
          重试
        </button>
      ) : null}
      {onClose ? (
        <button type="button" className="icon-btn icon-btn-sm" onClick={onClose} aria-label="关闭错误提示">
          <Icon name="x" size={14} />
        </button>
      ) : null}
    </div>
  );
}

export function EmptyState({
  icon = 'layers',
  title,
  hint,
  action,
  compact,
}: {
  icon?: string;
  title: string;
  hint?: ReactNode;
  action?: ReactNode;
  compact?: boolean;
}) {
  return (
    <div className={cx('empty-state', compact && 'empty-compact')}>
      <div className="empty-icon">
        <Icon name={icon} size={compact ? 20 : 24} />
      </div>
      <div className="empty-title">{title}</div>
      {hint ? <div className="empty-hint">{hint}</div> : null}
      {action ? <div className="empty-action">{action}</div> : null}
    </div>
  );
}

/* ------------------------------- Budget ------------------------------- */

export function BudgetBar({
  used,
  limit,
  showLabel = true,
  className,
}: {
  used: unknown;
  limit: unknown;
  showLabel?: boolean;
  className?: string;
}) {
  const limitNum = typeof limit === 'number' ? limit : Number(limit);
  const hasLimit = Number.isFinite(limitNum) && limitNum > 0;
  const pct = budgetPercent(used, limit) ?? 0;
  const over = budgetOver(used, limit);
  return (
    <div className={cx('budget', className)}>
      {showLabel ? (
        <div className="budget-labels">
          <span className="budget-used">{formatMoney(used)}</span>
          <span className="budget-limit">{hasLimit ? `/ ${formatMoney(limitNum)}` : '未设预算上限'}</span>
          {hasLimit ? <span className={cx('budget-pct', over && 'is-over')}>{Math.round(pct)}%</span> : null}
        </div>
      ) : null}
      <div
        className={cx('budget-track', over && 'is-over')}
        role="progressbar"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.round(pct)}
      >
        <div
          className={cx('budget-fill', !hasLimit && 'is-unbounded', over && 'is-over')}
          style={{ width: `${hasLimit ? Math.max(pct, pct > 0 ? 3 : 0) : 100}%` }}
        />
      </div>
    </div>
  );
}

/* ------------------------------- Layout helpers ------------------------------- */

export function PageHeader({
  title,
  subtitle,
  actions,
  eyebrow,
}: {
  title: ReactNode;
  subtitle?: ReactNode;
  actions?: ReactNode;
  eyebrow?: ReactNode;
}) {
  return (
    <div className="page-header">
      <div className="page-header-text">
        {eyebrow ? <div className="page-eyebrow">{eyebrow}</div> : null}
        <h1 className="page-title">{title}</h1>
        {subtitle ? <p className="page-subtitle">{subtitle}</p> : null}
      </div>
      {actions ? <div className="page-actions">{actions}</div> : null}
    </div>
  );
}

export function SectionHeading({
  title,
  count,
  actions,
  hint,
}: {
  title: ReactNode;
  count?: number;
  actions?: ReactNode;
  hint?: ReactNode;
}) {
  return (
    <div className="section-heading">
      <div className="section-heading-left">
        <h3 className="section-title">
          {title}
          {typeof count === 'number' ? <span className="section-count">{count}</span> : null}
        </h3>
        {hint ? <span className="section-hint">{hint}</span> : null}
      </div>
      {actions ? <div className="section-actions">{actions}</div> : null}
    </div>
  );
}

/** 安全读取数字（用于展示可缺省的计数） */
export function numOrZero(v: unknown): number {
  return Math.max(0, Math.round(asNumber(v, 0)));
}
