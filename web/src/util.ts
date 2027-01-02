// 通用工具函数：路由、时间、格式化、状态文案与表单解析

import type { ProjectCard } from './types';

export function cx(...parts: Array<string | false | null | undefined>): string {
  return parts.filter(Boolean).join(' ');
}

/* ------------------------------- 路由 ------------------------------- */

export function parseHash(hash: string): string {
  const raw = (hash || '').replace(/^#/, '');
  if (!raw) return '/';
  return raw.startsWith('/') ? raw : `/${raw}`;
}

export function navigate(path: string, opts?: { replace?: boolean }): void {
  const clean = path.startsWith('/') ? path : `/${path}`;
  const target = `#${clean}`;
  if (opts?.replace) {
    if (window.location.hash === target) return;
    window.history.replaceState(null, '', target);
    window.dispatchEvent(new HashChangeEvent('hashchange'));
    return;
  }
  if (window.location.hash !== target) {
    window.location.hash = target;
  }
}

/* ------------------------------- 时间 ------------------------------- */

/** 宽容地把后端时间字符串解析为时间戳（毫秒）。无时区信息时按 UTC 处理。 */
export function parseTime(value?: string | null): number {
  if (!value) return NaN;
  let s = String(value).trim();
  if (!s) return NaN;
  if (/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}/.test(s)) s = s.replace(' ', 'T');
  if (/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d+)?)?$/.test(s)) s += 'Z';
  return Date.parse(s);
}

function pad(n: number): string {
  return n < 10 ? `0${n}` : String(n);
}

export function formatDate(value?: string | null): string {
  const t = parseTime(value);
  if (Number.isNaN(t)) return '—';
  const d = new Date(t);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

export function formatDateTime(value?: string | null): string {
  const t = parseTime(value);
  if (Number.isNaN(t)) return '—';
  const d = new Date(t);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function formatClock(value?: string | null): string {
  const t = parseTime(value);
  if (Number.isNaN(t)) return '—';
  const d = new Date(t);
  const now = new Date();
  const sameDay =
    d.getFullYear() === now.getFullYear() && d.getMonth() === now.getMonth() && d.getDate() === now.getDate();
  if (sameDay) return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** 中文相对时间：刚刚 / N 分钟前 / N 小时前 / N 天前 / 日期 */
export function relativeTime(value?: string | null): string {
  const t = parseTime(value);
  if (Number.isNaN(t)) return '—';
  const diff = Date.now() - t;
  if (diff < 60_000) return '刚刚';
  if (diff < 3_600_000) return `${Math.floor(diff / 60_000)} 分钟前`;
  if (diff < 86_400_000) return `${Math.floor(diff / 3_600_000)} 小时前`;
  if (diff < 7 * 86_400_000) return `${Math.floor(diff / 86_400_000)} 天前`;
  return formatDate(value);
}

/* ------------------------------- 数字与金额 ------------------------------- */

export function asNumber(value: unknown, fallback = 0): number {
  const n = typeof value === 'number' ? value : Number(value);
  return Number.isFinite(n) ? n : fallback;
}

export function formatMoney(value: unknown): string {
  const n = asNumber(value);
  if (n === 0) return '$0.00';
  if (Math.abs(n) < 0.01) return `$${n.toFixed(4)}`;
  return `$${n.toFixed(2)}`;
}

export function formatTokens(value: unknown): string {
  const n = Math.max(0, Math.round(asNumber(value)));
  return n.toLocaleString('en-US');
}

export function formatSize(chars: number): string {
  const bytes = Math.max(0, chars) * 2; // 粗略估算 UTF-8 字节数
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

export function budgetPercent(used: unknown, limit: unknown): number | null {
  const l = typeof limit === 'number' ? limit : Number(limit);
  if (!Number.isFinite(l) || l <= 0) return null;
  const u = asNumber(used);
  return Math.max(0, Math.min(100, (u / l) * 100));
}

export function budgetOver(used: unknown, limit: unknown): boolean {
  const l = typeof limit === 'number' ? limit : Number(limit);
  if (!Number.isFinite(l) || l <= 0) return false;
  return asNumber(used) > l;
}

/* ------------------------------- 文本与名字 ------------------------------- */

export function initials(name?: string | null): string {
  const s = (name || '').trim();
  if (!s) return '?';
  if (/^[\x20-\x7E]+$/.test(s)) {
    const words = s.split(/\s+/).filter(Boolean);
    if (words.length >= 2) return (words[0][0] + words[1][0]).toUpperCase();
    return s.slice(0, 2).toUpperCase();
  }
  // 中文等宽字符取前两个字
  return Array.from(s).slice(0, 2).join('');
}

export function hashString(s: string): number {
  let h = 0;
  for (let i = 0; i < s.length; i++) {
    h = (h * 31 + s.charCodeAt(i)) | 0;
  }
  return Math.abs(h);
}

export function avatarTone(seed?: string | null): number {
  return hashString(seed || 'domo') % 8;
}

export function truncate(s: string, n: number): string {
  const arr = Array.from(s || '');
  return arr.length > n ? `${arr.slice(0, n).join('')}…` : arr.join('');
}

const SILENT_ASSISTANT_STRONG_MARKERS = [
  '内部进展已归档',
  '无需向用户',
  '无需再次汇报',
  '无需向用户汇报',
  '无需向用户播报',
  '无需向用户同步',
  '保持静默',
  '仅内部协调',
  '内部超时恢复',
  '本轮无新增',
  '无新增需你',
  '无新增需用户',
  '无新增用户待办',
  '无新增待办',
  '已归档，无需',
];

const SILENT_ASSISTANT_WEAK_MARKERS = [
  '无需你操作',
  '无需用户操作',
  '无需操作',
  '无需你处理',
  '无需用户处理',
  '无需你介入',
  '无需介入',
];

const SILENT_ASSISTANT_ACTION_HINTS = [
  '完成',
  '交付',
  '产物',
  '结果',
  '需要你',
  '请你',
  '决策',
  '审批',
  '风险',
  '失败',
  '阻塞',
  '选择',
];

/**
 * 识别团队助理产出的“内部进展已归档 / 本轮无需你操作 / 保持静默”类占位话术。
 * 与后端 scheduler::is_silent_placeholder_output 口径保持一致，用于隐藏历史存量占位消息；
 * 新消息由后端在自动交付前直接抑制。
 */
export function isSilentAssistantNotice(content?: string | null): boolean {
  const text = (content || '').trim();
  if (!text) return false;
  if (Array.from(text).length > 160) return false;
  if (SILENT_ASSISTANT_STRONG_MARKERS.some((marker) => text.includes(marker))) return true;
  return (
    SILENT_ASSISTANT_WEAK_MARKERS.some((marker) => text.includes(marker)) &&
    !SILENT_ASSISTANT_ACTION_HINTS.some((hint) => text.includes(hint))
  );
}

export function splitList(text: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of (text || '').split(/[,，\n]/)) {
    const v = part.trim();
    if (v && !seen.has(v)) {
      seen.add(v);
      out.push(v);
    }
  }
  return out;
}

export function asArray<T = unknown>(value: unknown): T[] {
  return Array.isArray(value) ? (value as T[]) : [];
}

export function parseArgLines(text: string): string[] {
  return (text || '')
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
}

/** 解析 KEY=VALUE 多行文本为环境变量对象；遇到非法行返回错误信息 */
export function parseEnvLines(text: string): { env: Record<string, string>; error?: string } {
  const env: Record<string, string> = {};
  const lines = (text || '').split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (!line || line.startsWith('#')) continue;
    const eq = line.indexOf('=');
    if (eq <= 0) {
      return { env, error: `环境变量格式应为 KEY=VALUE（第 ${i + 1} 行）` };
    }
    const key = line.slice(0, eq).trim();
    if (!key) {
      return { env, error: `环境变量名不能为空（第 ${i + 1} 行）` };
    }
    env[key] = line.slice(eq + 1).trim();
  }
  return { env };
}

export function envToText(env?: Record<string, string> | null): string {
  if (!env || typeof env !== 'object') return '';
  return Object.entries(env)
    .map(([k, v]) => `${k}=${v ?? ''}`)
    .join('\n');
}

/** 复制文本到剪贴板，返回是否成功 */
export async function copyText(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard && window.isSecureContext) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // 继续尝试降级方案
  }
  try {
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.style.position = 'fixed';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand('copy');
    document.body.removeChild(ta);
    return ok;
  } catch {
    return false;
  }
}

/* ------------------------------- 状态映射 ------------------------------- */

export interface ToneMeta {
  label: string;
  tone: string;
}

export const DISPLAY_STATUS: Record<string, ToneMeta> = {
  active: { label: '进行中', tone: 'ok' },
  waiting_user: { label: '等待你拍板', tone: 'warn' },
  paused: { label: '已暂停', tone: 'muted' },
  delivered: { label: '已交付待验收', tone: 'violet' },
  accepted: { label: '已验收', tone: 'ok' },
  archived: { label: '已归档', tone: 'neutral' },
};

export function displayStatusOf(project: Partial<ProjectCard> | null | undefined): string {
  if (!project) return 'active';
  if (project.display_status) return project.display_status;
  if (project.status === 'archived') return 'archived';
  if (project.status === 'paused') return 'paused';
  if (project.accepted_at) return 'accepted';
  if ((project as { delivery_submitted?: boolean }).delivery_submitted) return 'delivered';
  return 'active';
}

export function displayStatusMeta(status?: string | null): ToneMeta {
  if (!status) return DISPLAY_STATUS.active;
  return DISPLAY_STATUS[status] || { label: status, tone: 'neutral' };
}

export const MEMBER_STATUS: Record<string, ToneMeta> = {
  idle: { label: '待命', tone: 'neutral' },
  working: { label: '工作中', tone: 'info' },
  paused: { label: '已暂停', tone: 'warn' },
  stopped: { label: '已停止', tone: 'danger' },
};

export function memberStatusMeta(status?: string | null): ToneMeta {
  return (status && MEMBER_STATUS[status]) || { label: status || '未知', tone: 'neutral' };
}

export const WORK_STATUS_ORDER = ['todo', 'in_progress', 'blocked', 'done', 'cancelled'] as const;

export const WORK_STATUS: Record<string, ToneMeta> = {
  todo: { label: '待办', tone: 'muted' },
  in_progress: { label: '进行中', tone: 'info' },
  blocked: { label: '阻塞', tone: 'warn' },
  done: { label: '已完成', tone: 'ok' },
  cancelled: { label: '已取消', tone: 'neutral' },
};

export function workStatusMeta(status?: string | null): ToneMeta {
  return (status && WORK_STATUS[status]) || { label: status || '待办', tone: 'neutral' };
}

export const PRIORITY: Record<string, ToneMeta> = {
  low: { label: '低', tone: 'neutral' },
  normal: { label: '普通', tone: 'muted' },
  high: { label: '高', tone: 'warn' },
  urgent: { label: '紧急', tone: 'danger' },
};

export function priorityMeta(priority?: string | null): ToneMeta {
  return (priority && PRIORITY[priority]) || { label: priority || '普通', tone: 'muted' };
}

export const SCOPE_META: Record<string, ToneMeta> = {
  project: { label: '项目记忆', tone: 'primary' },
  team: { label: '团队记忆', tone: 'violet' },
  user: { label: '用户偏好', tone: 'teal' },
};

export function scopeMeta(scope?: string | null): ToneMeta {
  return (scope && SCOPE_META[scope]) || { label: scope || '记忆', tone: 'neutral' };
}

export const AGENT_STATUS: Record<string, ToneMeta> = {
  ok: { label: '可用', tone: 'ok' },
  error: { label: '异常', tone: 'danger' },
  unknown: { label: '未检测', tone: 'muted' },
};

export function agentStatusMeta(status?: string | null): ToneMeta {
  return (status && AGENT_STATUS[status]) || { label: status || '未检测', tone: 'muted' };
}

export const ARTIFACT_KINDS: Record<string, { label: string; tone: string; icon: string }> = {
  doc: { label: '文档', tone: 'info', icon: 'file' },
  html: { label: 'HTML 原型', tone: 'violet', icon: 'code' },
  code: { label: '代码', tone: 'teal', icon: 'code' },
  report: { label: '报告', tone: 'primary', icon: 'report' },
  link: { label: '链接', tone: 'warn', icon: 'link' },
  file: { label: '文件', tone: 'neutral', icon: 'file' },
  image: { label: '图片', tone: 'violet', icon: 'file' },
};

export function artifactKindMeta(kind?: string | null): { label: string; tone: string; icon: string } {
  if (!kind) return ARTIFACT_KINDS.file;
  return ARTIFACT_KINDS[kind.toLowerCase()] || { label: kind, tone: 'neutral', icon: 'file' };
}

export function isHtmlArtifact(kind?: string | null, path?: string | null): boolean {
  if ((kind || '').toLowerCase() === 'html') return true;
  return /\.html?(\?.*)?$/i.test(path || '');
}

/** 从消息 refs 中提取去重后的产物 ID 列表（兼容 artifact_id / artifact_ids）。 */
export function artifactIdsFromRefs(refs: unknown): string[] {
  if (!refs || typeof refs !== 'object' || Array.isArray(refs)) return [];
  const record = refs as Record<string, unknown>;
  const raw: unknown[] = Array.isArray(record.artifact_ids)
    ? record.artifact_ids
    : record.artifact_id != null
      ? [record.artifact_id]
      : [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const item of raw) {
    if (item == null) continue;
    const id = String(item);
    if (!id || seen.has(id)) continue;
    seen.add(id);
    out.push(id);
  }
  return out;
}

/* ------------------------------- 其他 ------------------------------- */

export function sortByTimeDesc<T>(items: T[], getTime: (item: T) => string | null | undefined): T[] {
  return [...items].sort((a, b) => {
    const ta = parseTime(getTime(a));
    const tb = parseTime(getTime(b));
    return (Number.isNaN(tb) ? 0 : tb) - (Number.isNaN(ta) ? 0 : ta);
  });
}

export function sortByTimeAsc<T>(items: T[], getTime: (item: T) => string | null | undefined): T[] {
  return [...items].sort((a, b) => {
    const ta = parseTime(getTime(a));
    const tb = parseTime(getTime(b));
    return (Number.isNaN(ta) ? 0 : ta) - (Number.isNaN(tb) ? 0 : tb);
  });
}
