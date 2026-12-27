// 轻量 API 客户端：所有请求走同源 /api，失败时抛出带后端 error 文案的 ApiError。

export class ApiError extends Error {
  status: number;
  body: unknown;

  constructor(message: string, status: number, body: unknown) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.body = body;
  }
}

/** 把任意异常转换为适合展示给用户的中文/后端文案 */
export function errorMessage(err: unknown): string {
  if (err instanceof ApiError) return err.message;
  if (err instanceof Error) {
    if (err.name === 'AbortError') return '请求已取消';
    const msg = err.message || '';
    if (!msg || /failed to fetch|networkerror|load failed|fetch/i.test(msg)) {
      return '无法连接本地服务，请确认 DOMO 服务已启动';
    }
    return msg;
  }
  if (typeof err === 'string' && err.trim()) return err;
  return '操作失败，请稍后重试';
}

function extractError(parsed: unknown, status: number): string {
  if (parsed && typeof parsed === 'object') {
    const rec = parsed as Record<string, unknown>;
    if (typeof rec.error === 'string' && rec.error.trim()) return rec.error.trim();
    if (rec.error && typeof rec.error === 'object') {
      const nested = rec.error as Record<string, unknown>;
      if (typeof nested.message === 'string' && nested.message.trim()) return nested.message.trim();
    }
    if (typeof rec.message === 'string' && rec.message.trim()) return rec.message.trim();
  }
  if (typeof parsed === 'string' && parsed.trim() && parsed.length < 300) return parsed.trim();
  if (status === 404) return '请求的资源不存在（404）';
  if (status === 401 || status === 403) return '没有权限执行该操作';
  if (status >= 500) return `本地服务出错（${status}）`;
  return `请求失败（${status}）`;
}

let sessionToken: string | null = null;
let sessionTokenPromise: Promise<string | null> | null = null;

async function ensureSessionToken(force = false): Promise<string | null> {
  if (sessionToken && !force) return sessionToken;
  if (sessionTokenPromise && !force) return sessionTokenPromise;
  sessionTokenPromise = (async () => {
    try {
      const res = await fetch('/api/session', { headers: { Accept: 'application/json' } });
      if (!res.ok) return null;
      const data = (await res.json()) as { token?: unknown };
      sessionToken = typeof data?.token === 'string' && data.token ? data.token : null;
      return sessionToken;
    } catch {
      return null;
    } finally {
      sessionTokenPromise = null;
    }
  })();
  return sessionTokenPromise;
}

async function request<T>(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<T> {
  // 兼容调用方传 "/agents" 或 "/api/agents" 两种写法
  const clean = path.startsWith('/api/') ? path.slice(4) : path === '/api' ? '' : path;
  const full = clean.startsWith('/') ? `/api${clean}` : `/api/${clean}`;
  let payload: string | undefined;
  if (body !== undefined) payload = JSON.stringify(body);

  let res: Response;
  for (let attempt = 0; attempt < 2; attempt += 1) {
    const headers: Record<string, string> = { Accept: 'application/json' };
    if (body !== undefined) headers['Content-Type'] = 'application/json';
    const token = await ensureSessionToken(attempt > 0);
    if (token) headers['X-Domo-Token'] = token;
    try {
      res = await fetch(full, { method, headers, body: payload, signal });
    } catch (err) {
      if (err instanceof Error && err.name === 'AbortError') throw err;
      throw new ApiError('无法连接本地服务，请确认 DOMO 服务已启动', 0, null);
    }
    if (res.status === 401 && attempt === 0) {
      continue;
    }
    break;
  }
  if (!res!) {
    throw new ApiError('无法连接本地服务，请确认 DOMO 服务已启动', 0, null);
  }

  let text = '';
  try {
    text = await res.text();
  } catch {
    text = '';
  }

  let parsed: unknown = null;
  if (text) {
    try {
      parsed = JSON.parse(text);
    } catch {
      parsed = text;
    }
  }

  if (!res.ok) {
    throw new ApiError(extractError(parsed, res.status), res.status, parsed);
  }
  if (res.status === 204) return undefined as T;
  return parsed as T;
}

export const api = {
  get: <T>(path: string, signal?: AbortSignal): Promise<T> => request<T>('GET', path, undefined, signal),
  post: <T = unknown>(path: string, body: unknown = {}): Promise<T> => request<T>('POST', path, body),
  patch: <T = unknown>(path: string, body: unknown): Promise<T> => request<T>('PATCH', path, body),
  put: <T = unknown>(path: string, body: unknown): Promise<T> => request<T>('PUT', path, body),
  del: <T = { ok: boolean }>(path: string): Promise<T> => request<T>('DELETE', path),
};
