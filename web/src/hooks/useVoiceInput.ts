import { useCallback, useEffect, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent, PointerEvent as ReactPointerEvent } from 'react';
import { useSpeechRecognition } from './useSpeech';
import type { SpeechPhase } from './useSpeech';

/**
 * 长按录音触发阈值：短按视为正常聚焦/点击，按住达到该时长才开始录音。
 * 对齐产品设计 voice-input-ux.md v2.0 / spec §2.8：250–300ms，统一取 280ms。
 */
export const VOICE_HOLD_MS = 280;

/** 鼠标按住输入框/按钮移动超过该距离视为拖选/拖动，取消录音启动。 */
const POINTER_MOVE_CANCEL_PX = 6;
/** 触屏直接长按输入框时移动超过该距离按滚动/选文处理，不触发录音。 */
const TOUCH_INPUT_MOVE_CANCEL_PX = 8;

type HoldSource = 'input' | 'mic';

interface PointerHoldState {
  id: number;
  x: number;
  y: number;
  pointerType: string;
  source: HoldSource;
  target: HTMLElement;
  started: boolean;
}

interface KeyboardHoldState {
  key: string;
  started: boolean;
}

interface InsertionContext {
  before: string;
  after: string;
  selected: string;
  original: string;
  inputEl: HTMLTextAreaElement | HTMLInputElement | null;
}

export interface UseVoiceInputOptions {
  value: string;
  onValueChange: (next: string) => void;
  disabled?: boolean;
  lang?: string;
}

export interface UseVoiceInputResult {
  supported: boolean;
  phase: SpeechPhase;
  /** starting / listening / processing：录音中（输入框只读、不发送） */
  isRecording: boolean;
  /** 正在请求麦克风权限或识别启动中 */
  isStarting: boolean;
  /** 已松开，正在整理识别结果 */
  isProcessing: boolean;
  /** 语音转写已写入输入框（可编辑，尚未发送） */
  transcribed: boolean;
  error: string | null;
  notice: string | null;
  /** 录音/暂停等场景下麦克风按钮是否禁用 */
  micDisabled: boolean;
  /** 绑定到 textarea/input 的指针与 contextmenu 处理（不包含 onKeyDown） */
  inputProps: {
    onPointerDown: (e: ReactPointerEvent<HTMLTextAreaElement | HTMLInputElement>) => void;
    onPointerMove: (e: ReactPointerEvent<HTMLTextAreaElement | HTMLInputElement>) => void;
    onFocus: (e: React.FocusEvent<HTMLTextAreaElement | HTMLInputElement>) => void;
    onContextMenu: (e: React.MouseEvent<HTMLTextAreaElement | HTMLInputElement>) => void;
  };
  /** 绑定到麦克风按钮的按住说话处理 */
  micProps: {
    onPointerDown: (e: ReactPointerEvent<HTMLButtonElement>) => void;
    onPointerMove: (e: ReactPointerEvent<HTMLButtonElement>) => void;
    onPointerUp: (e: ReactPointerEvent<HTMLButtonElement>) => void;
    onPointerCancel: (e: ReactPointerEvent<HTMLButtonElement>) => void;
    onKeyDown: (e: ReactKeyboardEvent<HTMLButtonElement>) => void;
    onKeyUp: (e: ReactKeyboardEvent<HTMLButtonElement>) => void;
    onContextMenu: (e: React.MouseEvent<HTMLButtonElement>) => void;
  };
  /**
   * 处理输入框的 keydown：仅在录音/识别中阻塞 Enter 发送与文字输入；
   * 正常输入时空格/Enter 均保持原样，不触发录音。
   * 返回 true 表示事件已被语音逻辑处理，页面应直接 return。
   */
  handleKeyDown: (e: ReactKeyboardEvent<HTMLTextAreaElement | HTMLInputElement>) => boolean;
  /** 取消正在进行的录音并恢复录音前文字（Esc 同效） */
  cancel: () => void;
  dismissNotice: () => void;
  clearError: () => void;
  /** 发送/提交完成后清除「语音已转写」标记与提示 */
  clearVoiceFeedback: () => void;
}

function phaseIsActive(phase: SpeechPhase): boolean {
  return phase === 'starting' || phase === 'listening' || phase === 'processing';
}

export function useVoiceInput(options: UseVoiceInputOptions): UseVoiceInputResult {
  const [transcribed, setTranscribed] = useState(false);
  const [localNotice, setLocalNotice] = useState<string | null>(null);

  const valueRef = useRef(options.value);
  valueRef.current = options.value;
  const onValueChangeRef = useRef(options.onValueChange);
  onValueChangeRef.current = options.onValueChange;
  const disabledRef = useRef(Boolean(options.disabled));
  disabledRef.current = Boolean(options.disabled);

  const inputElRef = useRef<HTMLTextAreaElement | HTMLInputElement | null>(null);
  const insertionRef = useRef<InsertionContext | null>(null);
  const pendingCaretRef = useRef<{ el: HTMLTextAreaElement | HTMLInputElement; pos: number } | null>(null);

  const speech = useSpeechRecognition({
    lang: options.lang || 'zh-CN',
    disabled: Boolean(options.disabled),
    onTranscript: (text) => {
      const ctx = insertionRef.current;
      if (!ctx) {
        valueRef.current = text;
        onValueChangeRef.current(text);
        return;
      }
      let voiceText = text;
      if (text.startsWith(ctx.before)) voiceText = text.slice(ctx.before.length);
      let next: string;
      if (!voiceText && ctx.selected) {
        // 录音即将开始、还没有转写结果时保留原选区文字；转写到达后替换选区。
        next = ctx.original;
      } else {
        next = ctx.before + voiceText + ctx.after;
      }
      valueRef.current = next;
      onValueChangeRef.current(next);
      const el = ctx.inputEl;
      if (el && el.isConnected) {
        const caret = ctx.before.length + (voiceText ? voiceText.length : ctx.selected ? ctx.selected.length : 0);
        pendingCaretRef.current = { el, pos: caret };
      }
    },
  });

  const supportedRef = useRef(speech.supported);
  supportedRef.current = speech.supported;
  const speechRef = useRef(speech);
  speechRef.current = speech;

  const pointerRef = useRef<PointerHoldState | null>(null);
  const keyboardRef = useRef<KeyboardHoldState | null>(null);
  const holdTimerRef = useRef<number | null>(null);

  const onWindowPointerUpRef = useRef<(e: PointerEvent) => void>(() => {});
  const onWindowPointerCancelRef = useRef<(e: PointerEvent) => void>(() => {});

  const clearHoldTimer = useCallback(() => {
    if (holdTimerRef.current !== null) {
      window.clearTimeout(holdTimerRef.current);
      holdTimerRef.current = null;
    }
  }, []);

  const stopPointerWindowListeners = useCallback(() => {
    window.removeEventListener('pointerup', onWindowPointerUpRef.current);
    window.removeEventListener('pointercancel', onWindowPointerCancelRef.current);
  }, []);

  const finishActiveSpeech = useCallback(() => {
    const phase = speechRef.current.phase;
    if (phase === 'starting' || phase === 'listening') {
      speechRef.current.finish();
    }
  }, []);

  /** 立即中止并丢弃本次未完成转写，恢复录音前文字（Esc / pointercancel / 失焦隐藏）。 */
  const cancelActiveSpeech = useCallback(() => {
    const phase = speechRef.current.phase;
    if (phaseIsActive(phase)) {
      speechRef.current.cancel();
    }
    insertionRef.current = null;
    pendingCaretRef.current = null;
  }, []);

  const endPointerHold = useCallback(
    (canceled: boolean) => {
      const hold = pointerRef.current;
      if (!hold) return;
      pointerRef.current = null;
      clearHoldTimer();
      stopPointerWindowListeners();
      if (hold.started) {
        if (canceled) cancelActiveSpeech();
        else finishActiveSpeech();
      } else if (hold.source === 'mic' && !canceled) {
        setLocalNotice('按住麦克风说话，松开结束');
      }
    },
    [cancelActiveSpeech, clearHoldTimer, finishActiveSpeech, stopPointerWindowListeners],
  );

  const endPointerHoldRef = useRef(endPointerHold);
  endPointerHoldRef.current = endPointerHold;

  const onWindowPointerUpRefImpl = useCallback((e: PointerEvent) => {
    const hold = pointerRef.current;
    if (!hold || hold.id !== e.pointerId) return;
    endPointerHoldRef.current(false);
  }, []);
  onWindowPointerUpRef.current = onWindowPointerUpRefImpl;

  const onWindowPointerCancelRefImpl = useCallback((e: PointerEvent) => {
    const hold = pointerRef.current;
    if (!hold || hold.id !== e.pointerId) return;
    endPointerHoldRef.current(true);
  }, []);
  onWindowPointerCancelRef.current = onWindowPointerCancelRefImpl;

  const addPointerWindowListeners = useCallback(() => {
    window.addEventListener('pointerup', onWindowPointerUpRef.current);
    window.addEventListener('pointercancel', onWindowPointerCancelRef.current);
  }, []);

  const captureInsertionContext = useCallback((): string => {
    const value = valueRef.current;
    const active = typeof document !== 'undefined' ? document.activeElement : null;
    let el = inputElRef.current;
    if (!el || !el.isConnected) {
      const isInput =
        typeof HTMLTextAreaElement !== 'undefined' &&
        (active instanceof HTMLTextAreaElement || active instanceof HTMLInputElement);
      el = isInput ? (active as HTMLTextAreaElement | HTMLInputElement) : null;
    }
    let start = value.length;
    let end = value.length;
    if (el) {
      try {
        const s = el.selectionStart;
        const e = el.selectionEnd;
        if (typeof s === 'number' && typeof e === 'number' && s >= 0 && s <= value.length && e >= s && e <= value.length) {
          start = s;
          end = e;
        }
      } catch {
        // 某些输入类型不支持 selectionStart，退化为追加末尾
      }
    }
    const before = value.slice(0, start);
    const selected = value.slice(start, end);
    const after = value.slice(end);
    insertionRef.current = { before, after, selected, original: value, inputEl: el };
    return before;
  }, []);

  const startFromHold = useCallback((): boolean => {
    if (disabledRef.current) return false;
    if (!supportedRef.current) {
      setLocalNotice('当前浏览器不支持语音输入，可直接打字（推荐 Chrome / Edge）');
      return false;
    }
    const phase = speechRef.current.phase;
    if (phase === 'starting' || phase === 'listening' || phase === 'processing' || phase === 'pending') {
      return false;
    }
    setLocalNotice(null);
    setTranscribed(false);
    speechRef.current.clearError();
    speechRef.current.dismissNotice();
    const baseText = captureInsertionContext();
    speechRef.current.start({ baseText });
    return true;
  }, [captureInsertionContext]);

  const firePointerHold = useCallback(
    (source: HoldSource) => {
      holdTimerRef.current = null;
      const hold = pointerRef.current;
      if (!hold || hold.source !== source) return;
      if (startFromHold()) {
        hold.started = true;
        try {
          hold.target.setPointerCapture(hold.id);
        } catch {
          // ignore
        }
      } else {
        pointerRef.current = null;
        stopPointerWindowListeners();
      }
    },
    [startFromHold, stopPointerWindowListeners],
  );

  const fireKeyboardHold = useCallback(() => {
    holdTimerRef.current = null;
    const hold = keyboardRef.current;
    if (!hold) return;
    if (startFromHold()) {
      hold.started = true;
    } else {
      keyboardRef.current = null;
    }
  }, [startFromHold]);

  const beginPointerHold = useCallback(
    (e: ReactPointerEvent<HTMLElement>, source: HoldSource) => {
      if (disabledRef.current) return;
      if (e.pointerType === 'mouse' && e.button !== 0) return;
      if (e.pointerType !== 'mouse' && e.button !== 0 && e.button !== undefined) return;
      if (pointerRef.current) return;
      const phase = speechRef.current.phase;
      if (phaseIsActive(phase) || phase === 'pending') return;
      const target = e.currentTarget as HTMLElement;
      if (source === 'input') {
        inputElRef.current = target as HTMLTextAreaElement | HTMLInputElement;
      } else {
        // 阻止麦克风按钮获取焦点/触发选中，保留输入框原有光标位置
        e.preventDefault();
      }
      pointerRef.current = {
        id: e.pointerId,
        x: e.clientX,
        y: e.clientY,
        pointerType: e.pointerType || 'mouse',
        source,
        target,
        started: false,
      };
      clearHoldTimer();
      holdTimerRef.current = window.setTimeout(() => firePointerHold(source), VOICE_HOLD_MS);
      addPointerWindowListeners();
    },
    [addPointerWindowListeners, clearHoldTimer, firePointerHold],
  );

  const handlePointerMove = useCallback(
    (e: ReactPointerEvent<HTMLElement>) => {
      const hold = pointerRef.current;
      if (!hold || hold.id !== e.pointerId || hold.started) return;
      const dx = e.clientX - hold.x;
      const dy = e.clientY - hold.y;
      const limit =
        hold.source === 'input' && hold.pointerType === 'touch'
          ? TOUCH_INPUT_MOVE_CANCEL_PX
          : POINTER_MOVE_CANCEL_PX;
      if (Math.hypot(dx, dy) > limit) {
        // 视为拖选文字/滚动，取消长按计时
        pointerRef.current = null;
        clearHoldTimer();
        stopPointerWindowListeners();
      }
    },
    [clearHoldTimer, stopPointerWindowListeners],
  );

  const handleContextMenu = useCallback((e: React.MouseEvent<HTMLElement>) => {
    // 录音按住期间抑制系统长按/右键菜单
    if (pointerRef.current) e.preventDefault();
  }, []);

  const handleInputKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLTextAreaElement | HTMLInputElement>): boolean => {
      const phase = speechRef.current.phase;
      if (phaseIsActive(phase) || phase === 'pending') {
        // 录音/识别期间阻塞 Enter 发送与文字输入；Esc 由全局监听取消
        e.preventDefault();
        return true;
      }
      // 正常输入时不劫持空格/Enter，交由页面原有打字/发送语义处理
      return false;
    },
    [],
  );

  const handleMicKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLButtonElement>) => {
      if (e.key !== ' ' && e.key !== 'Enter') return;
      e.preventDefault();
      if (e.repeat) return;
      if (disabledRef.current || !supportedRef.current) return;
      if (keyboardRef.current) return;
      const phase = speechRef.current.phase;
      if (phaseIsActive(phase) || phase === 'pending') return;
      keyboardRef.current = { key: e.key, started: false };
      clearHoldTimer();
      holdTimerRef.current = window.setTimeout(() => fireKeyboardHold(), VOICE_HOLD_MS);
    },
    [clearHoldTimer, fireKeyboardHold],
  );

  const handleMicKeyUp = useCallback(
    (e: ReactKeyboardEvent<HTMLButtonElement>) => {
      if (e.key !== ' ' && e.key !== 'Enter') return;
      e.preventDefault();
      const hold = keyboardRef.current;
      if (!hold) return;
      clearHoldTimer();
      keyboardRef.current = null;
      if (hold.started) {
        finishActiveSpeech();
      } else {
        setLocalNotice('按住麦克风说话，松开结束');
      }
    },
    [clearHoldTimer, finishActiveSpeech],
  );

  const cancel = useCallback(() => {
    clearHoldTimer();
    pointerRef.current = null;
    keyboardRef.current = null;
    stopPointerWindowListeners();
    const phase = speechRef.current.phase;
    if (phaseIsActive(phase)) {
      cancelActiveSpeech();
      setLocalNotice('已取消本次录音，输入框内容保持不变。');
    } else {
      insertionRef.current = null;
      pendingCaretRef.current = null;
    }
  }, [cancelActiveSpeech, clearHoldTimer, stopPointerWindowListeners]);

  // 松开后语音结果进入 pending：立即复位内核状态，保留转写文字在输入框中可编辑，
  // 页面按普通输入处理（不会自动发送），并保留必要的提示信息。
  useEffect(() => {
    if (speech.phase !== 'pending') return;
    const pendingNotice = speech.notice;
    const hasText = Boolean(speech.transcript.trim());
    speech.reset();
    insertionRef.current = null;
    if (hasText) {
      setTranscribed(true);
      if (pendingNotice) setLocalNotice(pendingNotice);
    } else if (pendingNotice) {
      setLocalNotice(pendingNotice);
    }
  }, [speech.phase, speech.notice, speech.transcript, speech.reset]);

  // 录音结束但未进入 pending（空结果/错误/不支持）时清理插入上下文
  useEffect(() => {
    if (speech.phase === 'idle' || speech.phase === 'error' || speech.phase === 'denied' || speech.phase === 'unsupported') {
      if (insertionRef.current) {
        insertionRef.current = null;
        pendingCaretRef.current = null;
      }
    }
  }, [speech.phase]);

  // 转写更新后把光标放到插入文本之后，便于继续编辑/续写
  useEffect(() => {
    const pending = pendingCaretRef.current;
    if (!pending) return;
    pendingCaretRef.current = null;
    const el = pending.el;
    if (!el || !el.isConnected) return;
    try {
      const pos = Math.max(0, Math.min(pending.pos, el.value.length));
      el.setSelectionRange(pos, pos);
    } catch {
      // 不支持 selection 的输入类型忽略
    }
  }, [options.value]);

  // 输入框被清空后清除「已转写」标记
  useEffect(() => {
    if (!options.value && transcribed) setTranscribed(false);
  }, [options.value, transcribed]);

  // Esc 取消；窗口失焦/页面隐藏立即中止并丢弃未完成转写；卸载时清理计时器与监听
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      const phase = speechRef.current.phase;
      if (phaseIsActive(phase)) {
        e.preventDefault();
        cancel();
      }
    };
    const abortForLoss = () => {
      clearHoldTimer();
      const pointerHold = pointerRef.current;
      pointerRef.current = null;
      stopPointerWindowListeners();
      const keyHold = keyboardRef.current;
      keyboardRef.current = null;
      if ((pointerHold && pointerHold.started) || (keyHold && keyHold.started)) {
        cancelActiveSpeech();
      }
      if (speechRef.current.phase === 'pending') {
        insertionRef.current = null;
        pendingCaretRef.current = null;
      }
    };
    const onVisibility = () => {
      if (document.hidden) abortForLoss();
    };
    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('blur', abortForLoss);
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('blur', abortForLoss);
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [cancel, cancelActiveSpeech, clearHoldTimer, stopPointerWindowListeners]);

  useEffect(() => {
    return () => {
      clearHoldTimer();
      window.removeEventListener('pointerup', onWindowPointerUpRef.current);
      window.removeEventListener('pointercancel', onWindowPointerCancelRef.current);
    };
  }, [clearHoldTimer]);

  const dismissNotice = useCallback(() => {
    setLocalNotice(null);
    speechRef.current.dismissNotice();
  }, []);

  const clearError = useCallback(() => {
    speechRef.current.clearError();
  }, []);

  const clearVoiceFeedback = useCallback(() => {
    setTranscribed(false);
    setLocalNotice(null);
    speechRef.current.dismissNotice();
    speechRef.current.clearError();
  }, []);

  const phase = speech.phase;
  const isRecording = phaseIsActive(phase);
  const isStarting = phase === 'starting';
  const isProcessing = phase === 'processing';
  const notice = localNotice ?? speech.notice;
  const micDisabled = Boolean(options.disabled) || !speech.supported || phase === 'processing';

  return {
    supported: speech.supported,
    phase,
    isRecording,
    isStarting,
    isProcessing,
    transcribed,
    error: speech.error,
    notice,
    micDisabled,
    inputProps: {
      onPointerDown: (e) => beginPointerHold(e, 'input'),
      onPointerMove: handlePointerMove,
      onFocus: (e) => {
        inputElRef.current = e.currentTarget;
      },
      onContextMenu: handleContextMenu,
    },
    micProps: {
      onPointerDown: (e) => beginPointerHold(e, 'mic'),
      onPointerMove: handlePointerMove,
      onPointerUp: (e) => {
        const hold = pointerRef.current;
        if (!hold || hold.id !== e.pointerId) return;
        endPointerHold(false);
      },
      onPointerCancel: (e) => {
        const hold = pointerRef.current;
        if (!hold || hold.id !== e.pointerId) return;
        endPointerHold(true);
      },
      onKeyDown: handleMicKeyDown,
      onKeyUp: handleMicKeyUp,
      onContextMenu: handleContextMenu,
    },
    handleKeyDown: handleInputKeyDown,
    cancel,
    dismissNotice,
    clearError,
    clearVoiceFeedback,
  };
}
