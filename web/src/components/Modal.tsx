import { useEffect, useRef } from 'react';
import type { ReactNode } from 'react';
import { Icon } from './Icon';
import { cx } from '../util';

export type ModalSize = 'sm' | 'md' | 'lg' | 'xl' | 'full';

export interface ModalProps {
  title: ReactNode;
  subtitle?: ReactNode;
  size?: ModalSize;
  onClose: () => void;
  children: ReactNode;
  footer?: ReactNode;
  bodyClassName?: string;
  className?: string;
  /** 指定标题元素 id 时用 aria-labelledby 关联标题（默认沿用 aria-label） */
  titleId?: string;
  /** 保存中/恢复中等进行态可禁用右上角关闭按钮 */
  closeDisabled?: boolean;
  /** 关闭后优先归还焦点的元素（例如页面常驻的入口按钮） */
  returnFocusTo?: HTMLElement | null;
}

const FOCUSABLE =
  'a[href], button:not([disabled]), textarea:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])';

/** 键盘无障碍弹窗：Esc 关闭、点击遮罩关闭、焦点循环与恢复 */
export function Modal({
  title,
  subtitle,
  size = 'md',
  onClose,
  children,
  footer,
  bodyClassName,
  className,
  titleId,
  closeDisabled,
  returnFocusTo,
}: ModalProps) {
  const panelRef = useRef<HTMLDivElement>(null);
  const overlayRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  const returnFocusRef = useRef(returnFocusTo);
  returnFocusRef.current = returnFocusTo;

  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    const prevOverflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';

    const onKeyDown = (e: KeyboardEvent) => {
      // 嵌套弹窗（例如新建项目里的文件夹选择器通过 Portal 挂在 body 上）：只让最上层弹窗响应键盘。
      const overlays = document.querySelectorAll('.modal-overlay');
      if (overlays.length > 1 && overlays[overlays.length - 1] !== overlayRef.current) {
        return;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        closeRef.current();
        return;
      }
      if (e.key === 'Tab') {
        const panel = panelRef.current;
        if (!panel) return;
        const nodes = Array.from(panel.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(
          (el) => el.offsetParent !== null || el === document.activeElement,
        );
        if (nodes.length === 0) {
          e.preventDefault();
          panel.focus();
          return;
        }
        const first = nodes[0];
        const last = nodes[nodes.length - 1];
        const active = document.activeElement as HTMLElement | null;
        if (e.shiftKey) {
          if (active === first || active === panel || !panel.contains(active)) {
            e.preventDefault();
            last.focus();
          }
        } else if (active === last) {
          e.preventDefault();
          first.focus();
        }
      }
    };

    document.addEventListener('keydown', onKeyDown, true);
    const focusTimer = window.setTimeout(() => {
      const panel = panelRef.current;
      if (!panel) return;
      const auto = panel.querySelector<HTMLElement>('[data-autofocus]');
      if (auto) {
        auto.focus();
        if (auto instanceof HTMLInputElement && auto.type !== 'checkbox') auto.select?.();
      } else {
        panel.focus();
      }
    }, 20);

    return () => {
      window.clearTimeout(focusTimer);
      document.removeEventListener('keydown', onKeyDown, true);
      document.body.style.overflow = prevOverflow;
      const preferred = returnFocusRef.current;
      if (preferred && document.contains(preferred) && typeof preferred.focus === 'function') {
        preferred.focus();
      } else if (previous && typeof previous.focus === 'function' && document.contains(previous)) {
        previous.focus();
      }
    };
  }, []);

  return (
    <div
      ref={overlayRef}
      className="modal-overlay"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={panelRef}
        className={cx('modal', `modal-${size}`, className)}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId || undefined}
        aria-label={titleId ? undefined : typeof title === 'string' ? title : '对话框'}
        tabIndex={-1}
      >
        <div className="modal-head">
          <div className="modal-head-text">
            <h3 id={titleId} className="modal-title">
              {title}
            </h3>
            {subtitle ? <p className="modal-subtitle">{subtitle}</p> : null}
          </div>
          <button
            type="button"
            className="icon-btn modal-close"
            onClick={onClose}
            aria-label="关闭"
            disabled={closeDisabled}
          >
            <Icon name="x" size={18} />
          </button>
        </div>
        <div className={cx('modal-body', bodyClassName)}>{children}</div>
        {footer ? <div className="modal-foot">{footer}</div> : null}
      </div>
    </div>
  );
}
