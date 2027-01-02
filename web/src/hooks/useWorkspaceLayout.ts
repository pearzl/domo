import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';

export const WORKSPACE_LAYOUT_KEY = 'domo.workspace.layout.v1';
export const WORKSPACE_DEFAULT_RATIO = 0.42;
export const WORKSPACE_MIN_RATIO = 0.24;
export const WORKSPACE_MAX_RATIO = 0.72;
export const WORKSPACE_GAP_PX = 12;
export const WORKSPACE_LEFT_MIN_PX = 320;
export const WORKSPACE_RIGHT_MIN_PX = 320;
export const WORKSPACE_RIGHT_MAX_PX = 1200;
export const WORKSPACE_DRAG_MIN_WIDTH = 920;
export const WORKSPACE_DRAG_MIN_VIEWPORT = 1081;

export function clampWorkspaceRatio(value: number): number {
  if (!Number.isFinite(value)) return WORKSPACE_DEFAULT_RATIO;
  return Math.min(WORKSPACE_MAX_RATIO, Math.max(WORKSPACE_MIN_RATIO, value));
}

export function readStoredWorkspaceRatio(): number {
  try {
    const raw = window.localStorage.getItem(WORKSPACE_LAYOUT_KEY);
    if (raw === null || raw.trim() === '') return WORKSPACE_DEFAULT_RATIO;
    let parsed: unknown = Number(raw);
    if (!Number.isFinite(parsed as number)) {
      try {
        const json = JSON.parse(raw) as unknown;
        if (typeof json === 'number') parsed = json;
        else if (json && typeof json === 'object' && typeof (json as { ratio?: unknown }).ratio === 'number') {
          parsed = (json as { ratio: number }).ratio;
        }
      } catch {
        return WORKSPACE_DEFAULT_RATIO;
      }
    }
    const num = Number(parsed);
    if (!Number.isFinite(num)) return WORKSPACE_DEFAULT_RATIO;
    return clampWorkspaceRatio(num);
  } catch {
    return WORKSPACE_DEFAULT_RATIO;
  }
}

export function writeStoredWorkspaceRatio(ratio: number): void {
  try {
    window.localStorage.setItem(WORKSPACE_LAYOUT_KEY, String(clampWorkspaceRatio(ratio)));
  } catch {
    // localStorage 不可用时仅保留内存状态
  }
}

export function clearStoredWorkspaceRatio(): void {
  try {
    window.localStorage.removeItem(WORKSPACE_LAYOUT_KEY);
  } catch {
    // ignore
  }
}

export interface WorkspaceBounds {
  minRight: number;
  maxRight: number;
}

export function workspaceBounds(width: number): WorkspaceBounds {
  if (!Number.isFinite(width) || width <= 0) {
    return { minRight: WORKSPACE_RIGHT_MIN_PX, maxRight: WORKSPACE_RIGHT_MAX_PX };
  }
  const maxRight = Math.max(
    0,
    Math.min(
      WORKSPACE_RIGHT_MAX_PX,
      width * WORKSPACE_MAX_RATIO,
      width - WORKSPACE_GAP_PX - WORKSPACE_LEFT_MIN_PX,
    ),
  );
  const ratioMinRight = width * WORKSPACE_MIN_RATIO;
  const minRight = Math.min(Math.max(WORKSPACE_RIGHT_MIN_PX, ratioMinRight), maxRight);
  return { minRight, maxRight };
}

export function clampWorkspaceRight(width: number, rightPx: number): number {
  const { minRight, maxRight } = workspaceBounds(width);
  if (maxRight <= 0) return 0;
  return Math.min(maxRight, Math.max(minRight, rightPx));
}

export function workspaceRightForRatio(width: number, ratio: number): number {
  if (!Number.isFinite(width) || width <= 0) return 0;
  return clampWorkspaceRight(width, width * clampWorkspaceRatio(ratio));
}

export function formatWorkspaceGridColumns(width: number, rightPx: number): string {
  const roundedRight = Math.round(clampWorkspaceRight(width, rightPx));
  const roundedLeft = Math.max(0, Math.round(width) - WORKSPACE_GAP_PX - roundedRight);
  return `${roundedLeft}px ${WORKSPACE_GAP_PX}px ${roundedRight}px`;
}

export function applyWorkspaceGridRight(grid: HTMLElement | null, width: number, rightPx: number): void {
  if (!grid || !Number.isFinite(width) || width <= 0) return;
  grid.style.gridTemplateColumns = formatWorkspaceGridColumns(width, rightPx);
}

export interface WorkspaceLayoutMetrics {
  width: number;
  leftPx: number;
  rightPx: number;
  minRight: number;
  maxRight: number;
  ratio: number;
  stacked: boolean;
  canDrag: boolean;
  gridStyle: { gridTemplateColumns: string } | undefined;
}

export interface UseWorkspaceLayoutResult {
  gridRef: React.RefObject<HTMLDivElement | null>;
  /** 回调 ref：工作台 grid 在 loading 结束后才挂载，挂载时立即测量并挂 ResizeObserver */
  setGridRef: (node: HTMLDivElement | null) => void;
  layout: WorkspaceLayoutMetrics;
  ratio: number;
  hasCustomRatio: boolean;
  commitRightPx: (rightPx: number) => void;
  nudgeRight: (deltaPx: number) => void;
  resetLayout: () => void;
}

export function useWorkspaceLayout(): UseWorkspaceLayoutResult {
  const gridRef = useRef<HTMLDivElement | null>(null);
  const [gridEl, setGridEl] = useState<HTMLDivElement | null>(null);
  const setGridRef = useCallback((node: HTMLDivElement | null) => {
    gridRef.current = node;
    setGridEl(node);
  }, []);
  const [ratio, setRatio] = useState<number>(() =>
    typeof window === 'undefined' ? WORKSPACE_DEFAULT_RATIO : readStoredWorkspaceRatio(),
  );
  const [containerWidth, setContainerWidth] = useState(0);
  const [viewportWidth, setViewportWidth] = useState<number>(() =>
    typeof window === 'undefined' ? 1440 : window.innerWidth,
  );

  // 依赖 gridEl：ProjectWorkspacePage 加载期间不渲染 grid（gridRef 初始为 null），
  // 改为 callback ref 后 grid 挂载即触发测量并绑定 ResizeObserver，避免宽度一直为 0。
  useLayoutEffect(() => {
    const el = gridEl;
    if (!el) return;
    const measure = () => {
      const width = el.clientWidth;
      if (width > 0) setContainerWidth((prev) => (Math.abs(prev - width) > 0.5 ? width : prev));
    };
    measure();
    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(measure);
      ro.observe(el);
    }
    return () => ro?.disconnect();
  }, [gridEl]);

  useEffect(() => {
    const onResize = () => setViewportWidth(window.innerWidth);
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  const layout = useMemo<WorkspaceLayoutMetrics>(() => {
    const width = containerWidth;
    const safeRatio = clampWorkspaceRatio(ratio);
    const stacked = width > 0 ? width < WORKSPACE_DRAG_MIN_WIDTH || viewportWidth <= 1080 : viewportWidth <= 1080;
    const bounds = workspaceBounds(width > 0 ? width : 0);
    let rightPx = 0;
    let leftPx = 0;
    if (width > 0) {
      rightPx = stacked ? width * safeRatio : workspaceRightForRatio(width, safeRatio);
      if (stacked) rightPx = 0;
      leftPx = Math.max(0, width - WORKSPACE_GAP_PX - rightPx);
    }
    const canDrag = width >= WORKSPACE_DRAG_MIN_WIDTH && viewportWidth >= WORKSPACE_DRAG_MIN_VIEWPORT;
    const gridStyle =
      width > 0 && !stacked
        ? { gridTemplateColumns: formatWorkspaceGridColumns(width, rightPx) }
        : undefined;
    return {
      width,
      leftPx,
      rightPx,
      minRight: bounds.minRight,
      maxRight: bounds.maxRight,
      ratio: safeRatio,
      stacked,
      canDrag,
      gridStyle,
    };
  }, [containerWidth, ratio, viewportWidth]);

  const commitRightPx = useCallback(
    (rightPx: number) => {
      if (containerWidth <= 0) return;
      const nextRatio = clampWorkspaceRatio(rightPx / containerWidth);
      setRatio(nextRatio);
      writeStoredWorkspaceRatio(nextRatio);
    },
    [containerWidth],
  );

  const nudgeRight = useCallback(
    (deltaPx: number) => {
      if (containerWidth < WORKSPACE_DRAG_MIN_WIDTH || viewportWidth < WORKSPACE_DRAG_MIN_VIEWPORT) return;
      const currentRight = workspaceRightForRatio(containerWidth, ratio);
      const nextRight = clampWorkspaceRight(containerWidth, currentRight + deltaPx);
      const nextRatio = clampWorkspaceRatio(nextRight / containerWidth);
      if (Math.abs(nextRatio - ratio) < 1e-6) return;
      setRatio(nextRatio);
      writeStoredWorkspaceRatio(nextRatio);
    },
    [containerWidth, ratio, viewportWidth],
  );

  const resetLayout = useCallback(() => {
    clearStoredWorkspaceRatio();
    setRatio(WORKSPACE_DEFAULT_RATIO);
  }, []);

  // 监听 storage 同步（同浏览器其他标签页调整布局时保持一致）
  useEffect(() => {
    const onStorage = (event: StorageEvent) => {
      if (event.key === null || event.key === WORKSPACE_LAYOUT_KEY) {
        setRatio(readStoredWorkspaceRatio());
      }
    };
    window.addEventListener('storage', onStorage);
    return () => window.removeEventListener('storage', onStorage);
  }, []);

  const hasCustomRatio = Math.abs(ratio - WORKSPACE_DEFAULT_RATIO) > 0.001;

  return { gridRef, setGridRef, layout, ratio, hasCustomRatio, commitRightPx, nudgeRight, resetLayout };
}
