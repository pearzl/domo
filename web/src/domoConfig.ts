// Domo 全局个人助理 Agent / 模型配置：纯函数文案与解析辅助（与服务端 domo_config.rs 口径保持一致）。

import type { DomoConfigAgent, DomoConfigResponse, DomoEffectiveConfig } from './types';

/** 可用模型列表：去首尾空白、去空串、去重并保持原顺序 */
export function normalizeAgentModels(agent?: DomoConfigAgent | null): string[] {
  const raw = Array.isArray(agent?.models) ? agent!.models : [];
  const out: string[] = [];
  for (const item of raw) {
    if (typeof item !== 'string') continue;
    const trimmed = item.trim();
    if (!trimmed || out.includes(trimmed)) continue;
    out.push(trimmed);
  }
  return out;
}

/** Agent 默认模型：default_model 优先，为空则取可用模型列表首个 */
export function agentDefaultModel(agent?: DomoConfigAgent | null): string {
  if (!agent) return '';
  const dm = typeof agent.default_model === 'string' ? agent.default_model.trim() : '';
  if (dm) return dm;
  return normalizeAgentModels(agent)[0] || '';
}

export function agentUnavailableReason(agent: DomoConfigAgent): string {
  const message = (agent.status_message || '').trim();
  if (message) return message;
  if (agent.status === 'error') return '检测异常';
  if (agent.status === 'unknown') return '检测中，尚未就绪';
  return '当前不可用';
}

export function domoAgentName(eff?: DomoEffectiveConfig | null): string {
  if (!eff) return '';
  return (eff.agent?.name || eff.agent_name || '').trim();
}

/** 实际生效模型展示文案；未上报模型时显示「Agent 默认（未上报模型）」 */
export function domoModelLabel(eff?: DomoEffectiveConfig | null): string {
  if (!eff || eff.state !== 'ok') return '';
  const model = (eff.model || '').trim();
  return model || 'Agent 默认（未上报模型）';
}

export function domoSourceLabel(source?: string | null): string {
  return source === 'saved' ? '已保存配置' : '默认设置（自动）';
}

/** 当前生效状态为模型失效时，取出已保存但已不在列表中的模型名 */
export function domoEffectiveStaleModel(config?: DomoConfigResponse | null): string {
  if (!config) return '';
  const eff = config.effective;
  if (eff.state !== 'model_unavailable') return '';
  return (
    (config.saved?.model || '').trim() ||
    (eff.saved_model || '').trim() ||
    (eff.model || '').trim()
  );
}

/** Domo 页 / 新建项目填写区共用的异常提示文案（含对象、原因与下一步） */
export function domoProblemMessage(eff: DomoEffectiveConfig, staleModel = ''): string {
  if (eff.state === 'agent_unavailable') {
    const reason = (eff.reason || '').trim();
    if (reason) return reason;
    const name = domoAgentName(eff);
    return name
      ? `Domo 绑定的 Agent「${name}」当前不可用。请切换 Agent 后重试。`
      : 'Domo 绑定的 Agent 当前不可用。请切换 Agent 后重试。';
  }
  if (eff.state === 'model_unavailable') {
    const reason = (eff.reason || '').trim();
    if (reason) return reason;
    const model = staleModel || (eff.saved_model || '').trim() || (eff.model || '').trim() || '未知模型';
    const name = domoAgentName(eff) || '当前 Agent';
    return `Domo 配置的模型「${model}」在 Agent「${name}」当前不可用，请重新选择模型。`;
  }
  if (eff.state === 'no_agent') {
    return (
      (eff.reason || '').trim() ||
      '还没有可用的 Agent。请先到「Agent 接入」完成检测，或选择已接入的 Agent'
    );
  }
  return '';
}

export function domoAgentSummaryLine(agent: DomoConfigAgent): string {
  const models = normalizeAgentModels(agent);
  const defaultModel = (agent.default_model || '').trim() || '未设置';
  if (models.length === 0) {
    return `可用 · 默认模型 ${defaultModel} · 未上报可用模型`;
  }
  return `可用 · 默认模型 ${defaultModel} · 可用模型 ${models.length} 个`;
}

/** 去掉文案末尾句号，便于拼接「保存失败：{msg}。原配置仍然生效。」 */
export function trimEndPunctuation(text: string): string {
  return (text || '').trim().replace(/[。.\s]+$/g, '');
}
