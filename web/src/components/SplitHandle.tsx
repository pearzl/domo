import { useCallback, useEffect, useRef, useState } from 'react';
import type { KeyboardEvent, PointerEvent, RefObject } from 'react';
import {
  WORKSPACE_DRAG_MIN_WIDTH,
  WORKSPACE_MAX_RATIO,
  WORKSPACE_MIN_RATIO,
  applyWorkspaceGridRight,
  clampWorkspaceRight,
  workspaceBounds,
} from '../hooks/useWorkspaceLayout';
import { cx } from '../util';

export interface SplitHandleProps {
  gridRef: RefObject<HTMLDivElement | null>;
  width: number;
  rightPx: number;
  onCommitRight: (rightPx: number) => void;
  onNudge: (deltaPx: number) => void;
  onReset: () => void;
}

interface DragState {
  pointerId: number;
  startClientX: number;
  startRightPx: number;
  minRight: number;
  maxRight: number;
  width: number;
  rightPx: number;
}

function boundaryLabel(rightPx: number, minRight: number, maxRight: number): 'min' | 'max' | null {
  if (rightPx <= minRight + 0.5) return 'min';
  if (rightPx >= maxRight - 0.5) return 'max';
  return null;
}

/** 左右分栏拖动手柄：指针捕获 + rAF 更新 + 键盘/双击/Esc。 */
export function SplitHandle({ gridRef, width, rightPx, onCommitRight, onNudge, onReset }: SplitHandleProps) {
  const handleRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<DragState | null>(null);
  const rafRef = useRef<number | null>(null);
  const pendingRightRef = useRef<number | null>(null);
  const [drag, setDrag] = useState<{ rightPx: number; boundary: 'min' | 'max' | null; pointerId: number } | null>(
    null,
  );

  const bounds = workspaceBounds(width);
  const activeRight = drag ? drag.rightPx : rightPx;
  const activeRatioPct = width > 0 ? Math.round((activeRight / width) * 100) : 0;
  const valueMinPct =
    width > 0 ? Math.round((bounds.minRight / width) * 100) : Math.round(WORKSPACE_MIN_RATIO * 100);
  const valueMaxPct =
    width > 0 ? Math.round((bounds.maxRight / width) * 100) : Math.round(WORKSPACE_MAX_RATIO * 100);

  const clearRaf = useCallback(() => {
    if (rafRef.current !== null) {
      window.cancelAnimationFrame(rafRef.current);
      rafRef.current = null;
    }
    pendingRightRef.current = null;
  }, []);

  const cleanupDrag = useCallback(() => {
    const state = dragRef.current;
    if (state) {
      const el = handleRef.current;
      try {
        if (el && el.hasPointerCapture(state.pointerId)) el.releasePointerCapture(state.pointerId);
      } catch {
        // ignore
      }
    }
    dragRef.current = null;
    clearRaf();
    document.body.classList.remove('workspace-resizing');
    window.removeEventListener('keydown', onDragKeyDownCapture, true);
    handleRef.current?.classList.remove('is-dragging');
  }, [clearRaf]);

  // 用 ref 保存最新的取消函数，供捕获阶段键盘监听调用
  const cancelDragRef = useRef<() => void>(() => {});
  const onDragKeyDownCapture = useCallback(
    (event: KeyboardEvent | globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape' || !dragRef.current) return;
      event.preventDefault();
      event.stopPropagation();
      cancelDragRef.current();
    },
    [],
  );

  const scheduleApply = useCallback((nextRight: number) => {
    pendingRightRef.current = nextRight;
    if (rafRef.current !== null) return;
    rafRef.current = window.requestAnimationFrame(() => {
      rafRef.current = null;
      const r = pendingRightRef.current;
      const state = dragRef.current;
      if (r === null || !state) return;
      applyWorkspaceGridRight(gridRef.current, state.width, r);
      setDrag({
        pointerId: state.pointerId,
        rightPx: r,
        boundary: boundaryLabel(r, state.minRight, state.maxRight),
      });
    });
  }, [gridRef]);

  const finishDrag = useCallback(
    (commit: boolean) => {
      const state = dragRef.current;
      if (!state) return;
      if (rafRef.current !== null) {
        window.cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
      const latest = pendingRightRef.current ?? state.rightPx;
      pendingRightRef.current = null;
      cleanupDrag();
      setDrag(null);
      if (commit) {
        applyWorkspaceGridRight(gridRef.current, state.width, latest);
        onCommitRight(latest);
      } else {
        // 取消：恢复到拖拽开始时的宽度，不写存储
        applyWorkspaceGridRight(gridRef.current, state.width, state.startRightPx);
      }
    },
    [cleanupDrag, gridRef, onCommitRight],
  );

  useEffect(() => {
    cancelDragRef.current = () => finishDrag(false);
  }, [finishDrag]);

  useEffect(() => {
    return () => {
      const state = dragRef.current;
      if (state) {
        cleanupDrag();
        dragRef.current = null;
        if (gridRef.current && state.width > 0) {
          applyWorkspaceGridRight(gridRef.current, state.width, state.startRightPx);
        }
      }
    };
  }, [cleanupDrag, gridRef]);

  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    if (event.pointerType === 'mouse' && event.button !== 0) return;
    if (dragRef.current || width < WORKSPACE_DRAG_MIN_WIDTH) return;
    const el = event.currentTarget;
    try {
      el.setPointerCapture(event.pointerId);
    } catch {
      // ignore
    }
    el.focus({ preventScroll: true });
    const dragState: DragState = {
      pointerId: event.pointerId,
      startClientX: event.clientX,
      startRightPx: rightPx,
      minRight: bounds.minRight,
      maxRight: bounds.maxRight,
      width,
      rightPx,
    };
    dragRef.current = dragState;
    pendingRightRef.current = rightPx;
    el.classList.add('is-dragging');
    document.body.classList.add('workspace-resizing');
    window.addEventListener('keydown', onDragKeyDownCapture, true);
    setDrag({
      pointerId: event.pointerId,
      rightPx,
      boundary: boundaryLabel(rightPx, bounds.minRight, bounds.maxRight),
    });
  };

  const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    const state = dragRef.current;
    if (!state || state.pointerId !== event.pointerId) return;
    const deltaX = event.clientX - state.startClientX;
    const nextRight = clampWorkspaceRight(state.width, state.startRightPx - deltaX);
    if (Math.abs(nextRight - state.rightPx) < 0.5) return;
    state.rightPx = nextRight;
    scheduleApply(nextRight);
  };

  const onPointerUp = (event: PointerEvent<HTMLDivElement>) => {
    const state = dragRef.current;
    if (!state || state.pointerId !== event.pointerId) return;
    finishDrag(true);
  };

  const onPointerCancel = (event: PointerEvent<HTMLDivElement>) => {
    const state = dragRef.current;
    if (!state || state.pointerId !== event.pointerId) return;
    finishDrag(false);
  };

  const onLostPointerCapture = (event: PointerEvent<HTMLDivElement>) => {
    const state = dragRef.current;
    if (!state || state.pointerId !== event.pointerId) return;
    finishDrag(true);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'ArrowLeft') {
      event.preventDefault();
      onNudge(-(event.shiftKey ? 64 : 16));
    } else if (event.key === 'ArrowRight') {
      event.preventDefault();
      onNudge(event.shiftKey ? 64 : 16);
    } else if (event.key === 'Home') {
      event.preventDefault();
      onReset();
    } else if (event.key === 'Escape' && dragRef.current) {
      event.preventDefault();
      event.stopPropagation();
      finishDrag(false);
    }
  };

  const onDoubleClick = () => {
    if (dragRef.current) return;
    onReset();
  };

  const overlayText = drag
    ? drag.boundary === 'min'
      ? '右栏已到最窄'
      : drag.boundary === 'max'
        ? '右栏已到最宽'
        : `右栏 ${activeRatioPct}% · ${Math.round(activeRight)}px`
    : '';

  return (
    <div
      ref={handleRef}
      className={cx(
        'split-handle',
        drag && 'is-dragging',
        drag?.boundary === 'min' && 'is-at-min',
        drag?.boundary === 'max' && 'is-at-max',
      )}
      role="separator"
      aria-orientation="vertical"
      aria-label="调整对话区与侧栏宽度"
      aria-valuemin={valueMinPct}
      aria-valuemax={valueMaxPct}
      aria-valuenow={activeRatioPct}
      aria-valuetext={`右栏 ${activeRatioPct}%，${Math.round(activeRight)}px`}
      tabIndex={0}
      title="拖动调整对话区与侧栏宽度（双击恢复默认）"
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerCancel}
      onLostPointerCapture={onLostPointerCapture}
      onKeyDown={onKeyDown}
      onDoubleClick={onDoubleClick}
    >
      <span className="split-handle-bar" aria-hidden="true" />
      {drag ? (
        <div className="split-handle-overlay" role="status" aria-live="polite">
          {overlayText}
        </div>
      ) : null}
    </div>
  );
}
