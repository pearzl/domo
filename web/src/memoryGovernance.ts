import type { Memory } from './types';

export type MemoryStatus = 'active' | 'superseded' | 'archived';

export interface MemoryBudget {
  maxCount: number;
  maxChars: number;
}

export const MEMORY_BUDGETS: Record<string, MemoryBudget> = {
  project: { maxCount: 12, maxChars: 3000 },
  team: { maxCount: 10, maxChars: 2500 },
  user: { maxCount: 15, maxChars: 3000 },
};

export const MEMORY_SUGGEST_CHARS = 200;
export const MEMORY_MAX_CHARS = 300;

export function memoryStatus(memory: Pick<Memory, 'status'>): MemoryStatus {
  const status = memory.status || 'active';
  if (status === 'archived' || status === 'superseded') return status;
  return 'active';
}

export function isActiveMemory(memory: Pick<Memory, 'status'>): boolean {
  return memoryStatus(memory) === 'active';
}

export function memoryStatusMeta(status: MemoryStatus): { label: string; tone: string } {
  if (status === 'superseded') return { label: '已被替代', tone: 'muted' };
  if (status === 'archived') return { label: '已归档', tone: 'neutral' };
  return { label: '生效中', tone: 'ok' };
}

export function memoryChars(text: string): number {
  return Array.from(text || '').length;
}

function memoryTime(memory: Memory): string {
  return memory.updated_at || memory.created_at || '';
}

export function sortActiveMemories(memories: Memory[]): Memory[] {
  return memories
    .filter(isActiveMemory)
    .slice()
    .sort((a, b) => {
      const pinDiff = Number(Boolean(b.pinned)) - Number(Boolean(a.pinned));
      if (pinDiff !== 0) return pinDiff;
      return memoryTime(b).localeCompare(memoryTime(a));
    });
}

export function sortInactiveMemories(memories: Memory[]): Memory[] {
  return memories
    .filter((m) => !isActiveMemory(m))
    .slice()
    .sort((a, b) => memoryTime(b).localeCompare(memoryTime(a)));
}

export interface MemoryBudgetStats extends MemoryBudget {
  activeCount: number;
  activeChars: number;
  countPct: number;
  charPct: number;
  level: 'normal' | 'warning' | 'full' | 'exceeded';
  note: string;
}

export function memoryBudgetStats(scope: string, memories: Memory[]): MemoryBudgetStats {
  const budget = MEMORY_BUDGETS[scope] || MEMORY_BUDGETS.project;
  const active = memories.filter(isActiveMemory);
  const activeCount = active.length;
  const activeChars = active.reduce((sum, m) => sum + memoryChars(m.content), 0);
  const countPct = budget.maxCount > 0 ? activeCount / budget.maxCount : 0;
  const charPct = budget.maxChars > 0 ? activeChars / budget.maxChars : 0;
  const exceeded = activeCount > budget.maxCount || activeChars > budget.maxChars;
  const full = !exceeded && (activeCount >= budget.maxCount || activeChars >= budget.maxChars);
  const near = !exceeded && !full && (countPct >= 0.8 || charPct >= 0.8);
  const level: MemoryBudgetStats['level'] = exceeded ? 'exceeded' : full ? 'full' : near ? 'warning' : 'normal';
  let note = '';
  if (exceeded) note = '已超出记忆预算，请合并、归档或删除多余条目后再新增。';
  else if (full) note = '已达记忆预算上限，新增前请先合并或归档。';
  else if (near) note = '记忆接近预算，建议尽快治理（合并重复、归档临时进展）。';
  return { ...budget, activeCount, activeChars, countPct, charPct, level, note };
}

/**
 * 新增/恢复/编辑一条 active 记忆前的预算校验。
 * replaceId 为被编辑的现有 active 记忆（替换其字数，不增加条数）。
 */
export function checkMemoryBudget(
  scope: string,
  memories: Memory[],
  nextContent: string,
  replaceId?: string | null,
): { ok: boolean; reason: string } {
  const budget = MEMORY_BUDGETS[scope] || MEMORY_BUDGETS.project;
  const active = memories.filter(isActiveMemory);
  const replacing = replaceId ? active.find((m) => m.id === replaceId) : undefined;
  const nextCount = active.length + (replacing ? 0 : 1);
  const nextChars =
    active.reduce((sum, m) => sum + (replacing && m.id === replacing.id ? 0 : memoryChars(m.content)), 0) +
    memoryChars(nextContent);
  if (nextCount > budget.maxCount) {
    return {
      ok: false,
      reason: `已达到${scopeLabel(scope)}记忆预算上限（${budget.maxCount} 条），请先合并或归档，或到「偏好与记忆」页整理。`,
    };
  }
  if (nextChars > budget.maxChars) {
    return {
      ok: false,
      reason: `已达到${scopeLabel(scope)}记忆字数预算（${budget.maxChars} 字），请精简、合并或归档后再保存。`,
    };
  }
  return { ok: true, reason: '' };
}

export function scopeLabel(scope: string): string {
  if (scope === 'team') return '团队';
  if (scope === 'user') return '用户';
  return '项目';
}

/** 审计类内容 / 长度提示；仅提示引导，不阻断提交（超 300 字由输入框与后端硬限制）。 */
export function auditWarnings(content: string): string[] {
  const warnings: string[] = [];
  const text = content || '';
  const len = memoryChars(text);
  if (len > MEMORY_SUGGEST_CHARS) {
    warnings.push(
      len > MEMORY_MAX_CHARS
        ? `内容 ${len} 字，超过单条硬上限 ${MEMORY_MAX_CHARS} 字，请精简或拆分。`
        : `内容 ${len} 字，超过建议的 ${MEMORY_SUGGEST_CHARS} 字（硬上限 ${MEMORY_MAX_CHARS} 字），建议一条一事并精炼。`,
    );
  }
  const keywords = [
    '回归通过',
    '验收通过',
    '断言',
    '已验证关闭',
    '测试结论',
    '台账 v',
    '台账版本',
    '发布提交',
    'commit 哈希',
    'commit哈希',
    '提交哈希',
  ];
  const hits = keywords.filter((k) => text.includes(k));
  const lower = text.toLowerCase();
  if (lower.includes('commit') || text.includes('哈希')) {
    const hasHash = text.split(/\s+/).some((token) => {
      const cleaned = token.replace(/[^0-9a-zA-Z]/g, '');
      return /^[0-9a-fA-F]{7,40}$/.test(cleaned);
    });
    if (hasHash) hits.push('commit 哈希');
  }
  if (hits.length > 0) {
    const unique = Array.from(new Set(hits));
    warnings.push(
      `疑似审计留档（${unique.join('、')}）：测试结论/验收通过/commit 哈希/台账状态请写到 QA 报告、产物、台账或活动，不要长期保存在记忆。`,
    );
  }
  return warnings;
}

export function memorySourceHintText(memory: Memory): string {
  const status = memoryStatus(memory);
  if (status === 'active') return '生效中：会注入后续协作上下文';
  if (status === 'superseded') return '已被替代：只读保留追溯，不参与注入';
  return '已归档：只读保留，不参与注入';
}
