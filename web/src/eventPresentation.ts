import type { EventItem } from './types';

export const CHAIN_STOP_USER_TEXT =
  '自动协作已达本次任务轮次上限，已暂停自动继续（新消息仍可继续推进）';

export type EventFilter = 'all' | 'attention' | 'abnormal';

export interface EventPresentation {
  title: string;
  tone: string;
  needsAttention: boolean;
  isAbnormal: boolean;
  rawType: string;
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

function str(value: unknown): string {
  if (typeof value === 'string') return value;
  if (value == null) return '';
  return String(value);
}

function clip(text: string, max: number): string {
  const chars = Array.from(text || '');
  return chars.length > max ? `${chars.slice(0, max).join('')}…` : chars.join('');
}

const SCOPE_LABEL: Record<string, string> = {
  project: '项目',
  team: '团队',
  user: '用户',
};

export function presentEvent(ev: EventItem): EventPresentation {
  const type = ev.event_type || '';
  const data = asRecord(ev.data);
  const summary = (ev.summary || '').trim();
  const who = (ev.member_name || str(data.member_name) || '').trim();
  let title = summary && summary !== type ? summary : '项目活动';
  let tone = 'neutral';
  let needsAttention = false;
  let isAbnormal = false;

  switch (type) {
    case 'chain.stop':
    case 'chain.limit':
      // 历史 chain.stop 摘要可能仍带旧故障口吻，统一以用户可理解的非故障文案展示。
      title = CHAIN_STOP_USER_TEXT;
      tone = 'info';
      break;
    case 'member.turn_done':
      title = `${who || '成员'} 完成一次处理`;
      tone = 'ok';
      break;
    case 'member.turn_failed':
    case 'member.error': {
      const reason = clip(str(data.error), 80);
      title = `${who || '成员'} 处理失败${reason ? `：${reason}` : '，请查看原因或重试'}`;
      tone = 'warn';
      needsAttention = true;
      isAbnormal = true;
      break;
    }
    case 'member.cancelled':
      title = summary || `${who || '成员'} 本次执行已取消`;
      tone = 'neutral';
      break;
    case 'member.turn_anomaly': {
      title = summary || `${who || '成员'} 本轮出现异常，系统正在自动恢复`;
      tone = 'warn';
      const action = str(data.action);
      isAbnormal = true;
      needsAttention = action === 'circuit_open';
      break;
    }
    case 'member.turn_recovered':
      title = summary || `${who || '成员'} 已从异常中自动恢复`;
      tone = 'ok';
      break;
    case 'member.quota_limited': {
      const resetAt = str(data.reset_at);
      title =
        summary ||
        (resetAt
          ? `${who || '成员'} 额度已用完，等待重置后自动继续`
          : `${who || '成员'} 额度已用完，恢复时间未知，请手动重试`);
      tone = 'warn';
      needsAttention = !resetAt;
      break;
    }
    case 'member.quota_resumed':
      title = summary || `${who || '成员'} 的额度限制已恢复，自动继续处理排队事项`;
      tone = 'ok';
      break;
    case 'member.quota_retry_requested':
      title = summary || `已要求 ${who || '成员'} 立即重试`;
      tone = 'info';
      break;
    case 'memory.updated': {
      let scope = str(data.scope);
      if (!SCOPE_LABEL[scope]) {
        const matchedScope = summary.match(/更新(project|team|user)记忆/);
        if (matchedScope) scope = matchedScope[1];
      }
      const label = SCOPE_LABEL[scope];
      const categoryMatch = summary.match(/「([^」]+)」/);
      const category = categoryMatch ? `「${categoryMatch[1]}」` : '';
      title = label
        ? `更新了${label}记忆${category}`
        : summary && !/更新(project|team|user)记忆/.test(summary)
          ? summary
          : '更新了项目记忆';
      tone = 'primary';
      break;
    }
    case 'artifact.shared': {
      if (summary && summary.includes('产物')) {
        title = summary;
      } else {
        const artTitle = str(data.title) || str(data.artifact_title);
        const path = str(data.path);
        title = `共享了产物${artTitle ? `《${artTitle}》` : path ? `：${path}` : ''}`;
      }
      tone = 'teal';
      break;
    }
    case 'decision.created': {
      const kind = str(data.kind);
      const isApproval = kind === 'approval';
      if (summary && (summary.includes('决策') || summary.includes('审批'))) {
        title = summary;
      } else {
        title = `${who || '成员'} 发起了${isApproval ? '审批请求' : '决策请求'}`;
      }
      tone = 'warn';
      needsAttention = true;
      break;
    }
    case 'decision.resolved':
      title = summary || '决策已处理';
      tone = 'ok';
      break;
    case 'delivery.submitted':
      title = summary || `${who || '团队'} 提交了交付说明`;
      tone = 'violet';
      needsAttention = true;
      break;
    case 'budget.paused':
      title = summary || '预算已达到上限，项目已暂停等待你的决定';
      tone = 'warn';
      needsAttention = true;
      break;
    case 'budget.extended':
      title = summary || '已追加项目预算';
      tone = 'ok';
      break;
    case 'budget.resumed':
      title = summary || '预算已调整，项目已恢复运行';
      tone = 'ok';
      break;
    case 'report.posted':
      title = summary || `${who || '成员'} 提交了报告`;
      tone = 'info';
      break;
    case 'work_item.updated': {
      title = summary || '更新了工作项';
      tone = 'neutral';
      const status = str(data.status);
      if (status === 'blocked') {
        tone = 'warn';
      }
      break;
    }
    case 'project.created':
      title = summary || '创建了项目';
      tone = 'info';
      break;
    case 'project.no_progress':
      title = summary || '项目长时间无新进展，已让小助检查当前状态';
      tone = 'warn';
      break;
    case 'project.paused':
      title = summary || '项目已暂停';
      tone = 'warn';
      break;
    case 'project.resumed':
      title = summary || '项目已恢复运行';
      tone = 'ok';
      break;
    case 'project.archived':
      title = summary || '项目已归档';
      tone = 'neutral';
      break;
    case 'member.paused':
      title = summary || `${who || '成员'} 已暂停`;
      tone = 'warn';
      break;
    case 'member.resumed':
      title = summary || `${who || '成员'} 已恢复`;
      tone = 'ok';
      break;
    case 'member.stopped':
      title = summary || `${who || '成员'} 已停止`;
      tone = 'neutral';
      break;
    default:
      if (summary && summary !== type) {
        title = summary;
      } else if (/error|failed|失败/i.test(type)) {
        title = '处理遇到问题，请查看详情或重试';
      } else if (type) {
        title = `项目事件（${type}）`;
      }
      if (/error|failed/i.test(type)) {
        tone = 'warn';
        needsAttention = true;
        isAbnormal = true;
      }
      break;
  }

  return { title, tone, needsAttention, isAbnormal, rawType: type };
}

export function matchesEventFilter(presentation: EventPresentation, filter: EventFilter): boolean {
  if (filter === 'attention') return presentation.needsAttention || presentation.isAbnormal;
  if (filter === 'abnormal') return presentation.isAbnormal;
  return true;
}
