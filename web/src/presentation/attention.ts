import type { AttentionAction, ProjectSummary } from "../types";

export interface AttentionItem {
  id: string;
  action: AttentionAction;
  affectedTasks: number;
  blocksMilestone: boolean;
  blocksSummary: boolean;
  projectAdvancing: boolean;
  project: ProjectSummary;
  waitingMs: number;
}

/// 影响优先级的排序键：阻挡里程碑或项目总结的事项最紧急；其次是受影响的后继
/// 任务数量；最后是项目已经无法推进的事项排在还能推进的前面。
function impactKey(item: AttentionItem): [number, number, number] {
  return [
    item.blocksMilestone || item.blocksSummary ? 1 : 0,
    item.affectedTasks,
    item.projectAdvancing ? 0 : 1,
  ];
}

/** 服务端事项逐条展示，先按影响倒序，影响相同再按等待时长倒序。 */
export function attentionItems(projects: ProjectSummary[], now: number): AttentionItem[] {
  return projects.flatMap(project => project.attention_items.map(action => ({
    id: action.id,
    action,
    affectedTasks: action.affected_tasks,
    blocksMilestone: action.blocks_milestone,
    blocksSummary: action.blocks_summary,
    projectAdvancing: action.project_advancing,
    project,
    waitingMs: Number.isNaN(Date.parse(action.since))
      ? 0 : Math.max(0, now - Date.parse(action.since)),
  }))).sort((left, right) => {
    const leftKey = impactKey(left);
    const rightKey = impactKey(right);
    for (let index = 0; index < leftKey.length; index += 1) {
      if (leftKey[index] !== rightKey[index]) return rightKey[index] - leftKey[index];
    }
    return right.waitingMs - left.waitingMs;
  });
}
