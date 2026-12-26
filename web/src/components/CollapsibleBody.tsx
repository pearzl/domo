import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { cx } from '../util';

export interface CollapsibleBodyProps {
  children: ReactNode;
  /** 折叠后的最大高度（px）：聊天 220 / 报告与 caption 240 */
  limit: number;
  /** 超过该高度才启用折叠（px）：聊天 240 / 报告 260 */
  enableAt: number;
  enabled?: boolean;
  /** 受控展开状态（可按 message.id 在会话层持久化，SSE 刷新不丢失） */
  expanded?: boolean;
  onExpandedChange?: (expanded: boolean) => void;
  /** 展示「共 N 字」 */
  charCount?: number;
  className?: string;
}

function prefersReducedMotion(): boolean {
  try {
    return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  } catch {
    return false;
  }
}

/** 按 Markdown 渲染后实际高度折叠长正文；支持渐隐、展开/收起、inert 与收起滚动锚定。 */
export function CollapsibleBody({
  children,
  limit,
  enableAt,
  enabled = true,
  expanded,
  onExpandedChange,
  charCount,
  className,
}: CollapsibleBodyProps) {
  const contentId = useId().replace(/:/g, '');
  const rootRef = useRef<HTMLDivElement>(null);
  const innerRef = useRef<HTMLDivElement>(null);
  const [contentHeight, setContentHeight] = useState(0);
  const [localExpanded, setLocalExpanded] = useState(false);
  const anchorOnCollapseRef = useRef(false);
  const isControlled = typeof expanded === 'boolean';
  const isExpanded = isControlled ? expanded : localExpanded;

  // Markdown 渲染完成（含字体/列表/表格）后按真实高度判定；改宽后 ResizeObserver 自动重测
  useLayoutEffect(() => {
    const inner = innerRef.current;
    if (!inner) return;
    const measure = () => {
      const h = inner.getBoundingClientRect().height;
      setContentHeight((prev) => (Math.abs(prev - h) > 0.5 ? h : prev));
    };
    measure();
    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(measure);
      ro.observe(inner);
    }
    return () => ro?.disconnect();
  }, []);

  const collapsible = enabled && contentHeight > enableAt;
  const collapsed = collapsible && !isExpanded;
  const count = typeof charCount === 'number' ? Math.max(0, charCount) : 0;

  const setExpanded = useCallback(
    (next: boolean) => {
      if (!isControlled) setLocalExpanded(next);
      onExpandedChange?.(next);
    },
    [isControlled, onExpandedChange],
  );

  // 收起时若消息顶部已滚出聊天视口，锚定回消息顶部（遵守 reduced-motion）
  useLayoutEffect(() => {
    if (!anchorOnCollapseRef.current) return;
    anchorOnCollapseRef.current = false;
    const root = rootRef.current;
    const container = root?.closest('.chat-messages') as HTMLElement | null;
    if (!root || !container) return;
    const top = container.scrollTop + root.getBoundingClientRect().top - container.getBoundingClientRect().top;
    container.scrollTo({
      top: Math.max(0, top),
      behavior: prefersReducedMotion() ? 'auto' : 'smooth',
    });
  }, [isExpanded]);

  // inert 兼容降级：不支持 inert 的浏览器折叠态移除内部可聚焦元素的 tab 顺序
  useEffect(() => {
    const inner = innerRef.current;
    if (!inner || !collapsed) return;
    if (typeof HTMLElement !== 'undefined' && 'inert' in HTMLElement.prototype) return;
    const nodes = Array.from(
      inner.querySelectorAll<HTMLElement>('a[href], button, input, select, textarea, [tabindex]'),
    );
    const prev = nodes.map((node) => node.getAttribute('tabindex'));
    nodes.forEach((node) => node.setAttribute('tabindex', '-1'));
    return () => {
      nodes.forEach((node, i) => {
        const val = prev[i];
        if (val === null) node.removeAttribute('tabindex');
        else node.setAttribute('tabindex', val);
      });
    };
  }, [collapsed]);

  const isOutOfView = useCallback(() => {
    const root = rootRef.current;
    if (!root) return false;
    const container = root.closest('.chat-messages') as HTMLElement | null;
    if (container) {
      const rect = root.getBoundingClientRect();
      const box = container.getBoundingClientRect();
      return rect.top < box.top;
    }
    return root.getBoundingClientRect().top < 0;
  }, []);

  const onToggle = () => {
    if (isExpanded) {
      if (isOutOfView()) anchorOnCollapseRef.current = true;
      setExpanded(false);
    } else {
      setExpanded(true);
    }
  };

  return (
    <div
      ref={rootRef}
      className={cx(
        'collapsible-body',
        collapsible && 'is-collapsible',
        collapsed && 'is-collapsed',
        isExpanded && collapsible && 'is-expanded',
        className,
      )}
    >
      <div
        className="collapsible-content-wrap"
        style={collapsed ? { maxHeight: `${limit}px` } : undefined}
      >
        <div
          ref={innerRef}
          id={contentId}
          className="collapsible-inner"
          inert={collapsed ? true : undefined}
          aria-hidden={collapsed ? true : undefined}
        >
          {children}
        </div>
        {collapsed ? <div className="collapsible-fade" aria-hidden="true" /> : null}
      </div>
      {collapsible ? (
        <div className="collapsible-bar">
          <button
            type="button"
            className="collapsible-toggle"
            aria-expanded={!collapsed}
            aria-controls={contentId}
            aria-label={collapsed ? `展开全文，共 ${count} 字` : '收起全文'}
            onClick={onToggle}
          >
            <span>{collapsed ? '展开全文 ▾' : '收起 ▴'}</span>
          </button>
          {count > 0 ? <span className="collapsible-count">共 {count.toLocaleString()} 字</span> : null}
        </div>
      ) : null}
    </div>
  );
}
