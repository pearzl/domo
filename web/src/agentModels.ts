// Agent 模型列表解析：区分探测到的全部模型与用户禁用的模型。

export interface AgentModelSource {
  models?: unknown;
  disabled_models?: unknown;
  default_model?: unknown;
}

/** 解析模型列表：去首尾空白、去空串、去重并保持原顺序 */
export function normalizeModelList(value: unknown): string[] {
  const raw = Array.isArray(value)
    ? value
    : typeof value === 'string'
      ? value.split(/[\n,，]/)
      : [];
  const out: string[] = [];
  for (const item of raw) {
    if (typeof item !== 'string') continue;
    const trimmed = item.trim();
    if (!trimmed || out.includes(trimmed)) continue;
    out.push(trimmed);
  }
  return out;
}

/** 探测到的全部模型（含已禁用） */
export function agentDetectedModels(agent?: AgentModelSource | null): string[] {
  return normalizeModelList(agent?.models);
}

/** 被禁用的模型 */
export function agentDisabledModels(agent?: AgentModelSource | null): string[] {
  return normalizeModelList(agent?.disabled_models);
}

/** 启用中的模型（可供角色 / Domo 选择） */
export function agentEnabledModels(agent?: AgentModelSource | null): string[] {
  const disabled = new Set(agentDisabledModels(agent));
  return agentDetectedModels(agent).filter((m) => !disabled.has(m));
}

/** 实际生效的默认模型：显式默认且启用时优先，否则取首个启用模型；未上报模型时保留原值 */
export function agentEffectiveDefaultModel(agent?: AgentModelSource | null): string {
  const detected = agentDetectedModels(agent);
  const enabled = agentEnabledModels(agent);
  const dm = typeof agent?.default_model === 'string' ? agent.default_model.trim() : '';
  if (detected.length === 0) return dm;
  if (dm && enabled.includes(dm)) return dm;
  return enabled[0] || '';
}
