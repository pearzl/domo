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

function speechErrorMessage(code?: string): string {
  switch ((code || '').toLowerCase()) {
    case 'not-allowed':
    case 'service-not-allowed':
      return '无法使用麦克风：请在浏览器地址栏允许麦克风权限后重试，或直接输入文字。';
    case 'audio-capture':
      return '没有检测到可用的麦克风设备，请检查设备或直接输入文字。';
    case 'no-speech':
      return '没有听到声音，请靠近麦克风再试一次，或直接输入文字。';
    case 'network':
      return '语音识别服务暂时不可用（需要网络连接），可以直接输入文字。';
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
  /** 实时转写（包含未定稿的临时结果） */
  onTranscript?: (text: string) => void;
  /** 用户停止说话/点击停止且得到非空文本时触发 */
  onDone?: (text: string) => void;
}

export interface UseSpeechResult {
  supported: boolean;
  listening: boolean;
  error: string | null;
  start: () => void;
  stop: () => void;
  toggle: () => void;
  clearError: () => void;
}

export function useSpeechRecognition(options?: UseSpeechOptions): UseSpeechResult {
  const supported = getSpeechCtor() !== null;
  const [listening, setListening] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const recRef = useRef<SpeechRecognitionLike | null>(null);
  const finalRef = useRef('');
  const interimRef = useRef('');
  const hadErrorRef = useRef(false);
  const onTranscriptRef = useRef(options?.onTranscript);
  const onDoneRef = useRef(options?.onDone);
  onTranscriptRef.current = options?.onTranscript;
  onDoneRef.current = options?.onDone;

  const emit = useCallback(() => {
    onTranscriptRef.current?.((finalRef.current + interimRef.current).trim());
  }, []);

  const stop = useCallback(() => {
    const rec = recRef.current;
    if (rec) {
      try {
        rec.stop();
      } catch {
        // ignore
      }
    }
  }, []);

  const start = useCallback(() => {
    const Ctor = getSpeechCtor();
    if (!Ctor) {
      setError('当前浏览器不支持语音输入，请直接输入文字（推荐使用 Chrome 或 Edge）。');
      return;
    }
    const existing = recRef.current;
    if (existing) {
      existing.onend = null;
      existing.onerror = null;
      existing.onresult = null;
      try {
        existing.abort();
      } catch {
        // ignore
      }
      recRef.current = null;
    }
    setError(null);
    hadErrorRef.current = false;
    finalRef.current = '';
    interimRef.current = '';
    onTranscriptRef.current?.('');
    const rec = new Ctor();
    rec.lang = options?.lang || 'zh-CN';
    rec.continuous = true;
    rec.interimResults = true;
    rec.maxAlternatives = 1;
    rec.onstart = () => {
      setListening(true);
    };
    rec.onresult = (event) => {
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
      emit();
    };
    rec.onerror = (event) => {
      const code = (event.error || '').toLowerCase();
      if (code === 'aborted') return;
      hadErrorRef.current = true;
      setError(speechErrorMessage(code));
    };
    rec.onend = () => {
      setListening(false);
      recRef.current = null;
      const text = (finalRef.current + interimRef.current).trim();
      interimRef.current = '';
      if (text && !hadErrorRef.current) {
        onDoneRef.current?.(text);
      }
    };
    recRef.current = rec;
    try {
      rec.start();
      setListening(true);
    } catch {
      recRef.current = null;
      setListening(false);
      setError('无法启动语音识别，请稍后再试或直接输入文字。');
    }
  }, [emit, options?.lang]);

  const toggle = useCallback(() => {
    if (recRef.current) stop();
    else start();
  }, [start, stop]);

  const clearError = useCallback(() => setError(null), []);

  useEffect(() => {
    return () => {
      const rec = recRef.current;
      if (rec) {
        rec.onend = null;
        rec.onerror = null;
        rec.onresult = null;
        rec.onstart = null;
        try {
          rec.abort();
        } catch {
          // ignore
        }
        recRef.current = null;
      }
    };
  }, []);

  return { supported, listening, error, start, stop, toggle, clearError };
}
