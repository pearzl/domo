import { useCallback, useEffect, useRef, useState } from 'react';
import { api, errorMessage } from '../api';
import type { DomoConfigResponse } from '../types';

export interface UseDomoConfigResult {
  config: DomoConfigResponse | null;
  loading: boolean;
  error: string | null;
  reload: () => Promise<DomoConfigResponse | null>;
  setConfig: (config: DomoConfigResponse) => void;
}

/** 读取全局个人助理 Domo 的生效配置（/api/domo/config，以服务端 effective 为准） */
export function useDomoConfig(): UseDomoConfigResult {
  const [config, setConfig] = useState<DomoConfigResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const seqRef = useRef(0);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const reload = useCallback(async (): Promise<DomoConfigResponse | null> => {
    const seq = ++seqRef.current;
    setLoading(true);
    setError(null);
    try {
      const res = await api.get<DomoConfigResponse>('/api/domo/config');
      if (!mountedRef.current) return null;
      if (seq === seqRef.current) {
        setConfig(res);
      }
      return res;
    } catch (e) {
      if (!mountedRef.current) return null;
      if (seq === seqRef.current) setError(errorMessage(e));
      return null;
    } finally {
      if (mountedRef.current && seq === seqRef.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    void reload();
  }, [reload]);

  const applyConfig = useCallback((next: DomoConfigResponse) => {
    setConfig(next);
    setError(null);
    setLoading(false);
  }, []);

  return { config, loading, error, reload, setConfig: applyConfig };
}
