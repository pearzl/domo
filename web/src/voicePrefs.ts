import { useCallback, useEffect, useState } from 'react';

/** 语音输入本地偏好：聚焦输入框时自动开始收音（默认开启） */
export const VOICE_AUTO_LISTEN_KEY = 'domo.voice.autoListen';
export const VOICE_PREF_EVENT = 'domo:voice-pref-changed';

export function readAutoListen(): boolean {
  try {
    const raw = window.localStorage.getItem(VOICE_AUTO_LISTEN_KEY);
    if (raw === null) return true;
    const normalized = raw.trim().toLowerCase();
    return !(normalized === '0' || normalized === 'false' || normalized === 'off');
  } catch {
    return true;
  }
}

export function writeAutoListen(enabled: boolean): void {
  try {
    window.localStorage.setItem(VOICE_AUTO_LISTEN_KEY, enabled ? '1' : '0');
  } catch {
    // localStorage 不可用时保持内存状态
  }
  try {
    window.dispatchEvent(new CustomEvent(VOICE_PREF_EVENT, { detail: { enabled } }));
  } catch {
    // ignore
  }
}

export function useAutoListenPref(): [boolean, (enabled: boolean) => void] {
  const [enabled, setEnabled] = useState<boolean>(() => readAutoListen());

  useEffect(() => {
    const sync = () => setEnabled(readAutoListen());
    const onCustom = (event: Event) => {
      const detail = (event as CustomEvent<{ enabled?: boolean }>).detail;
      if (typeof detail?.enabled === 'boolean') setEnabled(detail.enabled);
      else sync();
    };
    const onStorage = (event: StorageEvent) => {
      if (event.key === null || event.key === VOICE_AUTO_LISTEN_KEY) sync();
    };
    window.addEventListener(VOICE_PREF_EVENT, onCustom);
    window.addEventListener('storage', onStorage);
    return () => {
      window.removeEventListener(VOICE_PREF_EVENT, onCustom);
      window.removeEventListener('storage', onStorage);
    };
  }, []);

  const update = useCallback((next: boolean) => {
    writeAutoListen(next);
    setEnabled(next);
  }, []);

  return [enabled, update];
}
