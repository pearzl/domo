import { useCallback, useEffect, useRef, useState } from 'react';

// 浏览器原生 Web Speech API 的最小类型定义（Chrome / Edge 支持 SpeechRecognition / webkitSpeechRecognition）。
interface SpeechAlternativeLike {
  transcript: string;
}

interface SpeechResultLike {
  isFinal: boolean;
  length: number;
  [index: number]: SpeechAlternativeLike;
}

interface SpeechResultListLike {
  length: number;
  [index: number]: SpeechResultLike;
}

interface SpeechEventLike {
  resultIndex: number;
  results: SpeechResultListLike;
}

interface SpeechErrorLike {
  error?: string;
  message?: string;
}

interface SpeechRecognitionLike {
  lang: string;
  continuous: boolean;
  interimResults: boolean;
  maxAlternatives: number;
  start(): void;
  stop(): void;
  abort(): void;
  onresult: ((event: SpeechEventLike) => void) | null;
  onerror: ((event: SpeechErrorLike) => void) | null;
  onend: (() => void) | null;
  onstart: (() => void) | null;
}

type SpeechCtor = new () => SpeechRecognitionLike;

function getSpeechCtor(): SpeechCtor | null {
  if (typeof window === 'undefined') return null;
  const w = window as unknown as {
    SpeechRecognition?: SpeechCtor;
    webkitSpeechRecognition?: SpeechCtor;
  };
  return w.SpeechRecognition || w.webkitSpeechRecognition || null;
}

export function isSpeechSupported(): boolean {
  return getSpeechCtor() !== null;
}

export type SpeechPhase =
  | 'unsupported'
  | 'denied'
  | 'idle'
  | 'starting'
  | 'listening'
  | 'processing'
  | 'pending'
  | 'error';

export type SpeechEndReason =
  | 'finish'
  | 'auto'
  | 'limit'
  | 'cancel'
  | 'error'
  | 'timeout'
  | null;

export function speechErrorMessage(code?: string): string {
  switch ((code || '').toLowerCase()) {
    case 'not-allowed':
    case 'service-not-allowed':
      return '无法使用麦克风：请在浏览器地址栏允许麦克风权限后重试，或直接输入文字。';
    case 'audio-capture':
      return '没有检测到可用的麦克风，请连接设备后重试，或直接输入文字。';
    case 'no-speech':
      return '没有听清，请再说一次，或直接输入文字';
    case 'network':
      return '语音识别服务暂时不可用（需要网络），可直接输入文字。';
    case 'aborted':
      return '语音输入已取消。';
    case 'language-not-supported':
      return '当前浏览器不支持中文语音识别，请直接输入文字。';
    default:
      return '语音识别暂时不可用，请重试或直接输入文字。';
  }
}

export interface UseSpeechOptions {
  lang?: string;
  /** 发送中/填写中禁用开始录音与自动收音 */
  disabled?: boolean;
  /** 实时转写（包含 baseText 与未定稿的临时结果） */
  onTranscript?: (text: string) => void;
  /** 兼容旧调用：仅当调用方显式提供 onDone 时，在进入 pending 时触发；新页面请勿使用，避免自动发送 */
  onDone?: (text: string) => void;
}

export interface StartSpeechOptions {
  /** 录音前输入框已有文字，作为基线保留；转写追加在其后 */
  baseText?: string;
  /** 是否由聚焦等自动触发（失败时静默降级为手动提示，不弹红色错误） */
  auto?: boolean;
}

export interface UseSpeechResult {
  supported: boolean;
  phase: SpeechPhase;
  /** starting / listening / processing 期间为 true（兼容旧页面） */
  listening: boolean;
  error: string | null;
  errorCode: string | null;
  notice: string | null;
  endReason: SpeechEndReason;
  baseText: string;
  /** 本次语音新增的纯转写文本（不含 baseText） */
  transcript: string;
  /** 权限拒绝/硬错误后暂停自动收音；手动重试成功后恢复 */
  autoBlocked: boolean;
  start: (options?: StartSpeechOptions) => void;
  startAuto: (options?: StartSpeechOptions) => boolean;
  finish: () => void;
  cancel: () => void;
  restart: () => void;
  discard: () => void;
  reset: () => void;
  clearError: () => void;
  dismissNotice: () => void;
  /** 兼容旧调用 */
  stop: () => void;
  toggle: () => void;
}

export function useSpeechRecognition(options?: UseSpeechOptions): UseSpeechResult {
  const supported = getSpeechCtor() !== null;
  const [phase, setPhase] = useState<SpeechPhase>(supported ? 'idle' : 'unsupported');
  const [error, setError] = useState<string | null>(null);
  const [errorCode, setErrorCode] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [endReason, setEndReason] = useState<SpeechEndReason>(null);
  const [baseText, setBaseText] = useState('');
  const [transcript, setTranscript] = useState('');
  const [autoBlocked, setAutoBlocked] = useState(false);

  const phaseRef = useRef<SpeechPhase>(supported ? 'idle' : 'unsupported');
  const disabledRef = useRef(Boolean(options?.disabled));
  const autoBlockedRef = useRef(false);
  const recRef = useRef<SpeechRecognitionLike | null>(null);
  const finalRef = useRef('');
  const interimRef = useRef('');
  const baseRef = useRef('');
  const sessionRef = useRef(0);
  const errorRef = useRef<string | null>(null);
  const finishRequestedRef = useRef(false);
  const limitReachedRef = useRef(false);
  const mountedRef = useRef(true);
  const limitTimerRef = useRef<number | null>(null);
  const finalizeTimerRef = useRef<number | null>(null);
  const hideTimerRef = useRef<number | null>(null);
  const onTranscriptRef = useRef(options?.onTranscript);
  const onDoneRef = useRef(options?.onDone);
  onTranscriptRef.current = options?.onTranscript;
  onDoneRef.current = options?.onDone;
  disabledRef.current = Boolean(options?.disabled);

  const setPhaseSafe = useCallback((next: SpeechPhase) => {
    phaseRef.current = next;
    if (mountedRef.current) setPhase(next);
  }, []);

  const clearTimers = useCallback(() => {
    if (limitTimerRef.current !== null) {
      window.clearTimeout(limitTimerRef.current);
      limitTimerRef.current = null;
    }
    if (finalizeTimerRef.current !== null) {
      window.clearTimeout(finalizeTimerRef.current);
      finalizeTimerRef.current = null;
    }
    if (hideTimerRef.current !== null) {
      window.clearTimeout(hideTimerRef.current);
      hideTimerRef.current = null;
    }
  }, []);

  const detachRecognition = useCallback(() => {
    const rec = recRef.current;
    if (!rec) return;
    rec.onstart = null;
    rec.onresult = null;
    rec.onerror = null;
    rec.onend = null;
    recRef.current = null;
  }, []);

  const emitTranscript = useCallback(() => {
    const voiceText = (finalRef.current + interimRef.current).trim();
    if (mountedRef.current) setTranscript(voiceText);
    const full = `${baseRef.current}${voiceText}`;
    onTranscriptRef.current?.(full);
  }, []);

  const finalizePending = useCallback(
    (reason: SpeechEndReason) => {
      clearTimers();
      const rec = recRef.current;
      detachRecognition();
      if (rec) {
        try {
          rec.abort();
        } catch {
          // ignore
        }
      }
      finalRef.current = finalRef.current + interimRef.current;
      interimRef.current = '';
      const voiceText = finalRef.current.trim();
      emitTranscript();
      const err = errorRef.current;
      if (voiceText) {
        let msg = '';
        if (reason === 'limit') {
          msg = '已达到单次录音上限，已停止并填入文字，可编辑后发送。';
        } else if (err && err !== 'no-speech') {
          msg = '识别中断，已保留已转写内容，可编辑或删除。';
        } else if (reason === 'timeout') {
          msg = '已保留已转写内容，可编辑后发送。';
        }
        if (mountedRef.current) {
          setNotice(msg || null);
          setError(null);
          setErrorCode(null);
          setEndReason(reason);
          setPhase('pending');
        }
        phaseRef.current = 'pending';
        onDoneRef.current?.(voiceText);
        return;
      }
      // 无转写文本
      if (mountedRef.current) {
        setTranscript('');
        setEndReason(reason);
      }
      if (err === 'not-allowed' || err === 'service-not-allowed') {
        if (mountedRef.current) {
          setError(speechErrorMessage(err));
          setErrorCode(err);
          setNotice(null);
        }
        autoBlockedRef.current = true;
        if (mountedRef.current) setAutoBlocked(true);
        setPhaseSafe('denied');
        return;
      }
      if (err === 'audio-capture' || err === 'language-not-supported') {
        if (mountedRef.current) {
          setError(speechErrorMessage(err));
          setErrorCode(err);
          setNotice(null);
        }
        autoBlockedRef.current = true;
        if (mountedRef.current) setAutoBlocked(true);
        setPhaseSafe('error');
        return;
      }
      if (err === 'no-speech') {
        if (mountedRef.current) {
          setError(null);
          setErrorCode(null);
          setNotice(speechErrorMessage('no-speech'));
        }
        setPhaseSafe('idle');
        return;
      }
      if (err) {
        if (mountedRef.current) {
          setError(speechErrorMessage(err));
          setErrorCode(err);
          setNotice(null);
        }
        autoBlockedRef.current = true;
        if (mountedRef.current) setAutoBlocked(true);
        setPhaseSafe('error');
        return;
      }
      // 正常但无文本（静音/手动结束）
      if (mountedRef.current) {
        setError(null);
        setErrorCode(null);
        setNotice('没有听清，请再说一次，或直接输入文字');
      }
      setPhaseSafe('idle');
    },
    [clearTimers, detachRecognition, emitTranscript, setPhaseSafe],
  );

  const scheduleFinalizeTimeout = useCallback(() => {
    if (finalizeTimerRef.current !== null) window.clearTimeout(finalizeTimerRef.current);
    finalizeTimerRef.current = window.setTimeout(() => {
      finalizeTimerRef.current = null;
      if (phaseRef.current === 'processing' || phaseRef.current === 'listening' || phaseRef.current === 'starting') {
        finalizePending(finishRequestedRef.current ? 'finish' : limitReachedRef.current ? 'limit' : 'timeout');
      }
    }, 1500);
  }, [finalizePending]);

  const internalStart = useCallback(
    (base: string, auto: boolean) => {
      if (!supported) {
        setPhaseSafe('unsupported');
        return;
      }
      if (disabledRef.current) return;
      const existing = recRef.current;
      if (existing) {
        sessionRef.current += 1;
        detachRecognition();
        try {
          existing.abort();
        } catch {
          // ignore
        }
      }
      clearTimers();
      const sid = sessionRef.current + 1;
      sessionRef.current = sid;
      baseRef.current = base;
      finalRef.current = '';
      interimRef.current = '';
      errorRef.current = null;
      finishRequestedRef.current = false;
      limitReachedRef.current = false;
      if (mountedRef.current) {
        setBaseText(base);
        setTranscript('');
        setError(null);
        setErrorCode(null);
        setNotice(null);
        setEndReason(null);
      }
      onTranscriptRef.current?.(base);
      const Ctor = getSpeechCtor();
      if (!Ctor) {
        setPhaseSafe('unsupported');
        return;
      }
      const rec = new Ctor();
      rec.lang = options?.lang || 'zh-CN';
      rec.continuous = true;
      rec.interimResults = true;
      rec.maxAlternatives = 1;
      rec.onstart = () => {
        if (sessionRef.current !== sid) return;
        autoBlockedRef.current = false;
        if (mountedRef.current) setAutoBlocked(false);
        if (phaseRef.current === 'starting') setPhaseSafe('listening');
      };
      rec.onresult = (event) => {
        if (sessionRef.current !== sid) return;
        let finalText = finalRef.current;
        let interim = '';
        for (let i = event.resultIndex; i < event.results.length; i += 1) {
          const result = event.results[i];
          const text = result?.[0]?.transcript || '';
          if (result.isFinal) finalText += text;
          else interim += text;
        }
        finalRef.current = finalText;
        interimRef.current = interim;
        if (phaseRef.current === 'starting') setPhaseSafe('listening');
        emitTranscript();
      };
      rec.onerror = (event) => {
        if (sessionRef.current !== sid) return;
        const code = (event.error || '').toLowerCase();
        if (code === 'aborted') return;
        errorRef.current = code;
        if (mountedRef.current) setErrorCode(code);
        if (code !== 'no-speech' && code !== 'aborted') {
          if (mountedRef.current) setError(speechErrorMessage(code));
        }
      };
      rec.onend = () => {
        if (sessionRef.current !== sid) return;
        if (phaseRef.current === 'starting' || phaseRef.current === 'listening' || phaseRef.current === 'processing') {
          const reason: SpeechEndReason = finishRequestedRef.current
            ? 'finish'
            : limitReachedRef.current
              ? 'limit'
              : 'auto';
          finalizePending(reason);
        }
      };
      recRef.current = rec;
      setPhaseSafe('starting');
      limitTimerRef.current = window.setTimeout(() => {
        limitTimerRef.current = null;
        if (sessionRef.current !== sid) return;
        if (phaseRef.current === 'starting' || phaseRef.current === 'listening') {
          limitReachedRef.current = true;
          finishRequestedRef.current = false;
          setPhaseSafe('processing');
          scheduleFinalizeTimeout();
          try {
            rec.stop();
          } catch {
            // ignore
          }
        }
      }, 120000);
      try {
        rec.start();
      } catch {
        clearTimers();
        detachRecognition();
        if (auto) {
          autoBlockedRef.current = true;
          if (mountedRef.current) {
            setError(null);
            setErrorCode(null);
            setNotice('已切换到手动语音：点击麦克风开始说话（自动收音已暂停，手动录音成功后可恢复）。');
            setAutoBlocked(true);
          }
          setPhaseSafe('idle');
        } else {
          if (mountedRef.current) {
            setError('无法启动语音识别，请稍后再试或直接输入文字。');
            setErrorCode('start-failed');
          }
          autoBlockedRef.current = true;
          if (mountedRef.current) setAutoBlocked(true);
          setPhaseSafe('error');
        }
      }
    },
    [clearTimers, detachRecognition, emitTranscript, finalizePending, options?.lang, scheduleFinalizeTimeout, setPhaseSafe, supported],
  );

  const start = useCallback(
    (opts?: StartSpeechOptions) => {
      if (disabledRef.current) return;
      if (!supported) {
        setPhaseSafe('unsupported');
        return;
      }
      if (phaseRef.current === 'starting' || phaseRef.current === 'listening' || phaseRef.current === 'processing') {
        return;
      }
      internalStart(opts?.baseText ?? '', Boolean(opts?.auto));
    },
    [internalStart, setPhaseSafe, supported],
  );

  const startAuto = useCallback(
    (opts?: StartSpeechOptions): boolean => {
      if (!supported || disabledRef.current || autoBlockedRef.current) return false;
      if (phaseRef.current !== 'idle') return false;
      internalStart(opts?.baseText ?? '', true);
      return true;
    },
    [internalStart, supported],
  );

  const finish = useCallback(() => {
    if (phaseRef.current !== 'starting' && phaseRef.current !== 'listening') return;
    finishRequestedRef.current = true;
    setPhaseSafe('processing');
    scheduleFinalizeTimeout();
    const rec = recRef.current;
    if (rec) {
      try {
        rec.stop();
      } catch {
        // ignore
      }
    } else {
      finalizePending('finish');
    }
  }, [finalizePending, scheduleFinalizeTimeout, setPhaseSafe]);

  const cancel = useCallback(() => {
    const active =
      phaseRef.current === 'starting' ||
      phaseRef.current === 'listening' ||
      phaseRef.current === 'processing';
    sessionRef.current += 1;
    clearTimers();
    const rec = recRef.current;
    detachRecognition();
    if (rec) {
      try {
        rec.abort();
      } catch {
        // ignore
      }
    }
    if (active) onTranscriptRef.current?.(baseRef.current);
    baseRef.current = '';
    finalRef.current = '';
    interimRef.current = '';
    errorRef.current = null;
    finishRequestedRef.current = false;
    limitReachedRef.current = false;
    if (mountedRef.current) {
      setBaseText('');
      setTranscript('');
      setError(null);
      setErrorCode(null);
      setNotice(null);
      setEndReason(active ? 'cancel' : null);
      setPhase('idle');
    }
    phaseRef.current = 'idle';
  }, [clearTimers, detachRecognition]);

  const discard = useCallback(() => {
    if (phaseRef.current !== 'pending') return;
    sessionRef.current += 1;
    clearTimers();
    detachRecognition();
    onTranscriptRef.current?.(baseRef.current);
    baseRef.current = '';
    finalRef.current = '';
    interimRef.current = '';
    errorRef.current = null;
    if (mountedRef.current) {
      setBaseText('');
      setTranscript('');
      setError(null);
      setErrorCode(null);
      setNotice(null);
      setEndReason('cancel');
      setPhase('idle');
    }
    phaseRef.current = 'idle';
  }, [clearTimers, detachRecognition]);

  const restart = useCallback(() => {
    if (phaseRef.current !== 'pending') return;
    const base = baseRef.current;
    sessionRef.current += 1;
    clearTimers();
    detachRecognition();
    internalStart(base, false);
  }, [clearTimers, detachRecognition, internalStart]);

  const reset = useCallback(() => {
    sessionRef.current += 1;
    clearTimers();
    const rec = recRef.current;
    detachRecognition();
    if (rec) {
      try {
        rec.abort();
      } catch {
        // ignore
      }
    }
    baseRef.current = '';
    finalRef.current = '';
    interimRef.current = '';
    errorRef.current = null;
    finishRequestedRef.current = false;
    limitReachedRef.current = false;
    if (mountedRef.current) {
      setBaseText('');
      setTranscript('');
      setError(null);
      setErrorCode(null);
      setNotice(null);
      setEndReason(null);
      setPhase(supported ? 'idle' : 'unsupported');
    }
    phaseRef.current = supported ? 'idle' : 'unsupported';
  }, [clearTimers, detachRecognition, supported]);

  const clearError = useCallback(() => {
    if (mountedRef.current) setError(null);
    errorRef.current = null;
    if (phaseRef.current === 'error' || phaseRef.current === 'denied') {
      setPhaseSafe('idle');
    }
  }, [setPhaseSafe]);

  const dismissNotice = useCallback(() => {
    if (mountedRef.current) setNotice(null);
  }, []);

  const toggle = useCallback(() => {
    if (phaseRef.current === 'starting' || phaseRef.current === 'listening') finish();
    else if (phaseRef.current === 'processing') return;
    else start({ baseText: '', auto: false });
  }, [finish, start]);

  // 页面隐藏超过 30 秒时中止未结束的录音并丢弃（pending 文本由页面/草稿缓存保留）
  useEffect(() => {
    if (typeof document === 'undefined') return;
    const onVisibility = () => {
      if (document.hidden) {
        if (hideTimerRef.current !== null) window.clearTimeout(hideTimerRef.current);
        hideTimerRef.current = window.setTimeout(() => {
          hideTimerRef.current = null;
          if (
            phaseRef.current === 'starting' ||
            phaseRef.current === 'listening' ||
            phaseRef.current === 'processing'
          ) {
            cancel();
          }
        }, 30000);
      } else if (hideTimerRef.current !== null) {
        window.clearTimeout(hideTimerRef.current);
        hideTimerRef.current = null;
      }
    };
    document.addEventListener('visibilitychange', onVisibility);
    return () => document.removeEventListener('visibilitychange', onVisibility);
  }, [cancel]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      sessionRef.current += 1;
      clearTimers();
      const rec = recRef.current;
      detachRecognition();
      if (rec) {
        try {
          rec.abort();
        } catch {
          // ignore
        }
      }
    };
  }, [clearTimers, detachRecognition]);

  return {
    supported,
    phase,
    listening: phase === 'starting' || phase === 'listening' || phase === 'processing',
    error,
    errorCode,
    notice,
    endReason,
    baseText,
    transcript,
    autoBlocked,
    start,
    startAuto,
    finish,
    cancel,
    restart,
    discard,
    reset,
    clearError,
    dismissNotice,
    stop: finish,
    toggle,
  };
}
