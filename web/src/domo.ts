import type { ProjectDraft, TeamWithRoles } from './types';

/** 从 Domo 页面把项目草稿带到「项目」页新建弹窗的 localStorage key */
export const DOMO_PROJECT_DRAFT_KEY = 'domo_project_draft';

export interface DraftSummaryItem {
  key: string;
  label: string;
  value: string;
}

export function draftSummary(draft?: ProjectDraft | null): DraftSummaryItem[] {
  if (!draft || typeof draft !== 'object') return [];
  const out: DraftSummaryItem[] = [];
  const text = (key: keyof ProjectDraft, label: string) => {
    const v = draft[key];
    if (typeof v === 'string' && v.trim()) out.push({ key, label, value: v.trim() });
  };
  text('name', '项目名称');
  text('goal', '项目目标');
  text('background', '背景说明');
  text('expected_outcome', '期望成果');
  text('constraints', '约束条件');
  text('guardrails', '把关规则');
  const teamLabel =
    typeof draft.team_name === 'string' && draft.team_name.trim()
      ? draft.team_name.trim()
      : typeof draft.team_id === 'string' && draft.team_id.trim()
        ? draft.team_id.trim()
        : '';
  if (teamLabel) out.push({ key: 'team', label: '执行团队', value: teamLabel });
  if (draft.budget_limit_usd !== undefined && draft.budget_limit_usd !== null && draft.budget_limit_usd !== '') {
    const n = Number(draft.budget_limit_usd);
    if (Number.isFinite(n) && n > 0) {
      out.push({ key: 'budget', label: '预算上限', value: `$${n}` });
    }
  }
  text('workspace_path', '工作区（需确认）');
  return out;
}

export function isDraftNonEmpty(draft?: ProjectDraft | null): boolean {
  return draftSummary(draft).length > 0;
}

/** 根据草稿里的 team_id / team_name 匹配当前团队列表 */
export function resolveDraftTeamId(draft: ProjectDraft | null | undefined, teams: TeamWithRoles[]): string | null {
  if (!draft) return null;
  if (typeof draft.team_id === 'string' && draft.team_id.trim()) {
    const id = draft.team_id.trim();
    if (teams.some((t) => t.id === id)) return id;
  }
  if (typeof draft.team_name === 'string' && draft.team_name.trim()) {
    const name = draft.team_name.trim();
    const exact = teams.find((t) => t.name === name);
    if (exact) return exact.id;
    const loose = teams.find((t) => t.name && (t.name.includes(name) || name.includes(t.name)));
    if (loose) return loose.id;
  }
  return null;
}

export function readStoredDraft(): ProjectDraft | null {
  try {
    const raw = window.localStorage.getItem(DOMO_PROJECT_DRAFT_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      return parsed as ProjectDraft;
    }
  } catch {
    // ignore malformed storage
  }
  return null;
}

export function clearStoredDraft(): void {
  try {
    window.localStorage.removeItem(DOMO_PROJECT_DRAFT_KEY);
  } catch {
    // ignore
  }
}
