import { useCallback, useEffect, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent, PointerEvent as ReactPointerEvent } from 'react';
import { useSpeechRecognition } from './useSpeech';
import type { SpeechPhase } from './useSpeech';

/**
 * 长按录音触发阈值：短按视为正常聚焦/点击，按住达到该时长才开始录音。
 * 产品修订稿尚未落盘前采用暂定口径 280ms（250–300ms 区间）。
 */
export const VOICE_HOLD_MS = 280;

/** 按住期间手指/鼠标移动超过该距离则视为选择/拖动，不触发录音。 */
const MOVE_CANCEL_PX = 10;

type HoldSource = 'input' | 'mic';

interface PointerHoldState {
  id: number;
  x: number;
  y: number;
  source: HoldSource;
  base: string;
  started: boolean;
}

interface KeyboardHoldState {
  key: string;
  base: string;
  started: boolean;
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
    onContextMenu: (e: React.MouseEvent<HTMLTextAreaElement | HTMLInputElement>) => void;
    onKeyUp: (e: ReactKeyboardEvent<HTMLTextAreaElement | HTMLInputElement>) => void;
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
   * 处理输入框的 keydown（空格长按录音、录音中阻塞 Enter 发送等）。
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

export function useVoiceInput(options: UseVoiceInputOptions): UseVoiceInputResult {
  const speech = useSpeechRecognition({
    lang: options.lang || 'zh-CN',
    disabled: Boolean(options.disabled),
    onTranscript: (text) => {
      valueRef.current = text;
      onValueChangeRef.current(text);
    },
  });

  const [transcribed, setTranscribed] = useState(false);
  const [localNotice, setLocalNotice] = useState<string | null>(null);

  const valueRef = useRef(options.value);
  valueRef.current = options.value;
  const onValueChangeRef = useRef(options.onValueChange);
  onValueChangeRef.current = options.onValueChange;
  const disabledRef = useRef(Boolean(options.disabled));
  disabledRef.current = Boolean(options.disabled);
  const supportedRef = useRef(speech.supported);
  supportedRef.current = speech.supported;
  const speechRef = useRef(speech);
  speechRef.current = speech;

  const pointerRef = useRef<PointerHoldState | null>(null);
  const keyboardRef = useRef<KeyboardHoldState | null>(null);
  const holdTimerRef = useRef<number | null>(null);

  const clearHoldTimer = useCallback(() => {
    if (holdTimerRef.current !== null) {
      window.clearTimeout(holdTimerRef.current);
      holdTimerRef.current = null;
    }
  }, []);

  const onWindowPointerUpRef = useRef<(e: PointerEvent) => void>(() => {});
  const onWindowPointerCancelRef = useRef<(e: PointerEvent) => void>(() => {});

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

  const endPointerHold = useCallback(
    (canceled: boolean) => {
      const hold = pointerRef.current;
      if (!hold) return;
      pointerRef.current = null;
      clearHoldTimer();
      stopPointerWindowListeners();
      if (hold.started) {
        // 松开/指针取消：立即停止录音并保留已转写文字（不自动发送）
        finishActiveSpeech();
      } else if (hold.source === 'mic' && !canceled) {
        setLocalNotice('按住麦克风或输入框约 0.3 秒开始说话，松开即停。');
      }
    },
    [clearHoldTimer, finishActiveSpeech, stopPointerWindowListeners],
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

  const startFromHold = useCallback((base: string): boolean => {
    if (disabledRef.current) return false;
    if (!supportedRef.current) {
      setLocalNotice('当前浏览器不支持语音识别，可直接输入文字（推荐使用 Chrome / Edge）。');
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
    speechRef.current.start({ baseText: base });
    return true;
  }, []);

  const firePointerHold = useCallback(
    (source: HoldSource) => {
      holdTimerRef.current = null;
      const hold = pointerRef.current;
      if (!hold || hold.source !== source) return;
      if (startFromHold(hold.base)) {
        hold.started = true;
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
    if (startFromHold(hold.base)) {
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
      if (phase === 'starting' || phase === 'listening' || phase === 'processing' || phase === 'pending') {
        return;
      }
      if (source === 'mic') e.preventDefault();
      pointerRef.current = {
        id: e.pointerId,
        x: e.clientX,
        y: e.clientY,
        source,
        base: valueRef.current,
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
      if (Math.hypot(dx, dy) > MOVE_CANCEL_PX) {
        // 视为拖拽选择或滚动，取消长按计时
        pointerRef.current = null;
        clearHoldTimer();
        stopPointerWindowListeners();
      }
    },
    [clearHoldTimer, stopPointerWindowListeners],
  );

  const handleContextMenu = useCallback((e: React.MouseEvent<HTMLElement>) => {
    if (pointerRef.current) e.preventDefault();
  }, []);

  const handleInputKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLTextAreaElement | HTMLInputElement>): boolean => {
      const phase = speechRef.current.phase;
      if (phase === 'starting' || phase === 'listening' || phase === 'processing') {
        // 录音/整理期间阻塞 Enter 发送与文字输入；Esc 由全局监听取消
        e.preventDefault();
        return true;
      }
      if (e.nativeEvent.isComposing || (e.nativeEvent as KeyboardEvent).keyCode === 229) {
        return false;
      }
      if (e.key !== ' ') return false;
      if (e.ctrlKey || e.metaKey || e.altKey) return false;
      if (disabledRef.current || !supportedRef.current) return false;
      if (e.repeat) {
        if (keyboardRef.current) {
          e.preventDefault();
          return true;
        }
        return false;
      }
      if (keyboardRef.current) return false;
      // 允许短按空格的默认行为（正常插入空格）；按住超过阈值时以录音前文字为基线，
      // 转写结果会覆盖掉初始按键带入的空格。
      keyboardRef.current = { key: ' ', base: valueRef.current, started: false };
      clearHoldTimer();
      holdTimerRef.current = window.setTimeout(() => fireKeyboardHold(), VOICE_HOLD_MS);
      return false;
    },
    [clearHoldTimer, fireKeyboardHold],
  );

  const handleInputKeyUp = useCallback(
    (e: ReactKeyboardEvent<HTMLTextAreaElement | HTMLInputElement>) => {
      if (e.key !== ' ') return;
      const hold = keyboardRef.current;
      if (!hold || hold.key !== ' ') return;
      clearHoldTimer();
      keyboardRef.current = null;
      if (hold.started) {
        e.preventDefault();
        finishActiveSpeech();
      }
    },
    [clearHoldTimer, finishActiveSpeech],
  );

  const handleMicKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLButtonElement>) => {
      if (e.key !== ' ' && e.key !== 'Enter') return;
      e.preventDefault();
      if (e.repeat) return;
      if (disabledRef.current || !supportedRef.current) return;
      if (keyboardRef.current) return;
      const phase = speechRef.current.phase;
      if (phase === 'starting' || phase === 'listening' || phase === 'processing' || phase === 'pending') {
        return;
      }
      keyboardRef.current = { key: e.key, base: valueRef.current, started: false };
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
        setLocalNotice('按住麦克风或输入框约 0.3 秒开始说话，松开即停。');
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
    if (phase === 'starting' || phase === 'listening' || phase === 'processing') {
      speechRef.current.cancel();
      setLocalNotice('已取消本次录音，输入框内容保持不变。');
    }
  }, [clearHoldTimer, stopPointerWindowListeners]);

  // 松开后语音结果进入 pending：立即复位内核状态，让转写文字留在输入框内可编辑，
  // 页面按普通输入处理（不会自动发送），并保留必要的提示信息。
  useEffect(() => {
    if (speech.phase !== 'pending') return;
    const pendingNotice = speech.notice;
    const hasText = Boolean(speech.transcript.trim());
    speech.reset();
    if (hasText) {
      setTranscribed(true);
      if (pendingNotice) setLocalNotice(pendingNotice);
    } else if (pendingNotice) {
      setLocalNotice(pendingNotice);
    }
  }, [speech.phase, speech.notice, speech.transcript, speech.reset]);

  // 输入框被清空后清除「已转写」标记
  useEffect(() => {
    if (!options.value && transcribed) setTranscribed(false);
  }, [options.value, transcribed]);

  // Esc 取消录音；失焦/窗口隐藏时结束按住状态，避免卡在录音中
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      const phase = speechRef.current.phase;
      if (phase === 'starting' || phase === 'listening' || phase === 'processing') {
        e.preventDefault();
        cancel();
      }
    };
    const onBlur = () => {
      clearHoldTimer();
      const pointerHold = pointerRef.current;
      if (pointerHold) {
        pointerRef.current = null;
        stopPointerWindowListeners();
        if (pointerHold.started) finishActiveSpeech();
      }
      const keyHold = keyboardRef.current;
      if (keyHold) {
        keyboardRef.current = null;
        if (keyHold.started) finishActiveSpeech();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('blur', onBlur);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('blur', onBlur);
    };
  }, [cancel, clearHoldTimer, finishActiveSpeech, stopPointerWindowListeners]);

  // 组件卸载时清理计时器与窗口监听（useSpeech 自身会中止识别）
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
  const isRecording = phase === 'starting' || phase === 'listening' || phase === 'processing';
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
      onContextMenu: handleContextMenu,
      onKeyUp: handleInputKeyUp,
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
