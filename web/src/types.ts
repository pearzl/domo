// DOMO 前端数据类型定义（与后端 API 契约保持一致，对可缺省字段保持宽容）
// 枚举与工具/事件清单来自 contracts/domo-contracts.json 生成的 ./generated/contracts。
import type {
  ConversationKind,
  MemoryScope,
  MemberStatus,
  ProjectStatus,
  RoleKind,
  ScheduleType,
  WorkItemPriority,
  WorkItemStatus,
} from './generated/contracts';
export type {
  ConversationKind,
  DecisionKind,
  EventType,
  MemoryScope,
  MemberStatus,
  ProjectStatus,
  RoleKind,
  ScheduleType,
  TriggerType,
  WorkItemPriority,
  WorkItemStatus,
} from './generated/contracts';

export type AgentStatus = 'ok' | 'error' | 'unknown';

export interface AgentProfile {
  id: string;
  name: string;
  description: string;
  command: string;
  args: string[];
  env: Record<string, string>;
  default_model: string;
  models: string[];
  disabled_models?: string[];
  status: AgentStatus | string;
  status_message: string;
  last_checked_at?: string | null;
  is_builtin: boolean;
  protocol?: string;
  created_at: string;
  updated_at: string;
}

export interface DiscoveredAgent {
  preset_key: string;
  name: string;
  description: string;
  command: string;
  command_display?: string;
  resolved_path?: string | null;
  args: string[];
  env?: Record<string, string>;
  protocol: string;
  installed: boolean;
  usable: boolean;
  version?: string | null;
  note?: string;
  install_hint?: string;
  already_added?: boolean;
  profile_id?: string | null;
}

export interface TeamRoleInput {
  id?: string;
  role_key: string;
  kind: RoleKind;
  name: string;
  title: string;
  description: string;
  responsibilities: string;
  working_style: string;
  agent_profile_id: string | null;
  model: string;
  skills: string[];
  mcp: string[];
  knowledge: string;
  sort_order: number;
}

export interface TeamRole extends TeamRoleInput {
  id: string;
}

export interface Team {
  id: string;
  name: string;
  description: string;
  conventions: string;
  knowledge: string;
  revision: number;
  created_at: string;
  updated_at: string;
}

export interface TeamWithRoles extends Team {
  roles: TeamRole[];
  project_count: number;
}

export interface TeamRevision {
  id: string;
  revision: number;
  note: string;
  created_at: string;
  snapshot?: unknown;
}

export interface TeamSuggestion {
  description?: string;
  conventions?: string;
  knowledge?: string;
  roles?: Array<Partial<TeamRoleInput>>;
}

export interface TeamDetailResponse {
  team: Team;
  roles: TeamRole[];
  revisions?: TeamRevision[];
}

export interface Memory {
  id: string;
  project_id?: string | null;
  team_id?: string | null;
  scope: MemoryScope | string;
  category: string;
  content: string;
  source: string;
  updated_by: string;
  status?: 'active' | 'superseded' | 'archived' | string;
  superseded_by?: string | null;
  archived_at?: string | null;
  pinned?: boolean;
  created_at: string;
  updated_at: string;
}

export interface Project {
  id: string;
  name: string;
  goal: string;
  background: string;
  expected_outcome: string;
  constraints: string;
  workspace_path: string;
  output_dir?: string;
  status: ProjectStatus | string;
  delivery_submitted: boolean;
  accepted_at?: string | null;
  team_id: string;
  team_name: string;
  team_revision: number;
  team_snapshot: unknown;
  guardrails: string;
  budget_limit_usd: number | null;
  budget_used_usd: number;
  created_at: string;
  updated_at: string;
  last_activity_at: string;
}

export interface ProjectCard extends Project {
  display_status?: string;
  open_decisions?: number;
  pending_inbox?: number;
  member_count?: number;
  assistant_name?: string;
}

export interface QuotaWait {
  project_id?: string;
  member_id: string;
  member_name: string;
  message: string;
  reset_at?: string | null;
  since: string;
}

export interface RecoveryWait {
  project_id?: string;
  member_id: string;
  member_name: string;
  anomaly_kind: string;
  message: string;
  action: string;
  attempts: number;
  max_attempts: number;
  session_rotated: boolean;
  upstream: boolean;
  resume_at?: string | null;
  since: string;
}

export interface LatestTrace {
  turn_id: string;
  kind: string;
  summary: string;
  ts: string;
  turn_status?: string;
}

export interface Member {
  id: string;
  project_id: string;
  team_role_id: string;
  role_key: string;
  kind: RoleKind;
  name: string;
  title: string;
  description: string;
  responsibilities: string;
  working_style: string;
  agent_profile_id: string | null;
  model: string;
  skills: string[];
  mcp: string[];
  knowledge: string;
  status: MemberStatus | string;
  quota_wait?: QuotaWait | null;
  recovery_wait?: RecoveryWait | null;
  active_tasks?: Array<{ id: string; title: string; status: string }>;
  latest_trace?: LatestTrace | null;
  current_work: string;
  last_active_at?: string | null;
  sort_order: number;
  created_at: string;
}

export interface MemberTurn {
  id: string;
  project_id: string;
  member_id: string;
  status: string;
  summary: string;
  model: string;
  agent_profile_id?: string | null;
  started_at: string;
  ended_at?: string | null;
  updated_at: string;
  last_seq: number;
  event_count: number;
  error: string;
  latest_event_kind?: string;
  latest_event_summary?: string;
  latest_event_ts?: string;
}

export interface MemberTurnEvent {
  id: number;
  turn_id: string;
  project_id?: string;
  member_id?: string;
  seq: number;
  ts: string;
  kind: string;
  item_id: string;
  summary: string;
  payload?: unknown;
  created_at: string;
}

export type TraceStreamUpdate =
  | { type: 'event'; memberId: string; turnId: string; event: MemberTurnEvent; turnStatus?: string }
  | { type: 'turn'; memberId: string; turn: MemberTurn }
  | { type: 'resync' };

export interface Schedule {
  id: string;
  project_id: string;
  member_id: string;
  name: string;
  prompt: string;
  schedule_type: ScheduleType | string;
  interval_minutes: number;
  daily_time: string;
  enabled: boolean;
  next_run_at: string;
  last_run_at?: string | null;
  created_at: string;
  updated_at: string;
}

export interface Conversation {
  id: string;
  project_id: string;
  kind: ConversationKind | string;
  title: string;
  parent_id?: string | null;
  member_a_id?: string | null;
  member_b_id?: string | null;
  created_by?: string | null;
  created_at: string;
  updated_at: string;
  message_count?: number;
}

export type MessageKind =
  | 'chat'
  | 'artifact'
  | 'decision'
  | 'approval'
  | 'progress'
  | 'report'
  | 'delivery'
  | 'decision_result'
  | string;

export interface Message {
  id: string;
  project_id: string;
  conversation_id: string;
  sender_type: 'user' | 'member' | 'system' | string;
  sender_member_id?: string | null;
  sender_name: string;
  kind: MessageKind;
  title?: string | null;
  content: string;
  refs?: Record<string, unknown> | null;
  mentions?: string[];
  created_at: string;
}

export interface WorkItem {
  id: string;
  project_id: string;
  title: string;
  description: string;
  status: WorkItemStatus | string;
  owner_member_id?: string | null;
  priority: WorkItemPriority | string;
  note: string;
  created_by?: string | null;
  created_at: string;
  updated_at: string;
}

export interface Artifact {
  id: string;
  project_id: string;
  member_id?: string | null;
  title: string;
  kind: string;
  path?: string | null;
  description: string;
  content?: string | null;
  url?: string | null;
  version: number;
  created_at: string;
  updated_at: string;
}

export interface ArtifactContent {
  id: string;
  title: string;
  kind: string;
  path?: string | null;
  content?: string | null;
  size_bytes?: number | null;
  too_large?: boolean;
  version: number;
}

export type DecisionOption = string | { label?: string; impact?: string; [key: string]: unknown };

export interface Decision {
  id: string;
  project_id: string;
  created_by_member_id?: string | null;
  created_by_name: string;
  kind: 'decision' | 'approval' | string;
  title: string;
  background: string;
  options: DecisionOption[] | unknown;
  recommendation: string;
  status: 'open' | 'resolved' | string;
  chosen_option?: number | string | null;
  chosen_label?: string | null;
  user_response?: string | null;
  resolved_at?: string | null;
  created_at: string;
}

export interface EventItem {
  id: string;
  project_id?: string | null;
  member_id?: string | null;
  member_name?: string | null;
  event_type: string;
  summary: string;
  data?: unknown;
  created_at: string;
}

export interface MemberUsage {
  member_name: string;
  input_tokens: number;
  output_tokens: number;
  cost_usd: number;
}

export interface UsageSummary {
  total_cost_usd: number;
  total_input_tokens: number;
  total_output_tokens: number;
  by_member: MemberUsage[];
}

/** 项目工作台骨架：轻量公共状态，分节数据通过独立接口按需加载。 */
export interface ProjectSkeleton {
  project: ProjectCard;
  latest_team_revision: number;
  members: Member[];
  conversations: Conversation[];
  artifacts: Artifact[];
  decisions: Decision[];
  usage: UsageSummary;
  chain_notice?: EventItem | null;
  latest_delivery?: Message | null;
}

export interface MessagesPage {
  messages: Message[];
  has_more: boolean;
  queued_messages?: Message[];
}

export interface EventsPage {
  events: EventItem[];
  has_more: boolean;
}

export interface MemberTurnsPage {
  turns: MemberTurn[];
  has_more: boolean;
}

export interface MemberTurnEventsPage {
  events: MemberTurnEvent[];
  has_more: boolean;
}

export interface SseEvent {
  seq?: number;
  kind: string;
  project_id?: string | null;
  data?: Record<string, unknown>;
  at?: string;
}

export interface WorkspaceTab {
  key:
    | 'team'
    | 'plan'
    | 'schedules'
    | 'artifacts'
    | 'discussions'
    | 'decisions'
    | 'memories'
    | 'activity'
    | 'acceptance';
}

/* ------------------------------- 全局助理 Domo ------------------------------- */

export interface ProjectDraft {
  name?: string;
  goal?: string;
  background?: string;
  expected_outcome?: string;
  constraints?: string;
  guardrails?: string;
  budget_limit_usd?: number | string | null;
  team_id?: string;
  team_name?: string;
  workspace_path?: string;
}

export interface DomoMessage {
  id: string;
  role: 'user' | 'assistant' | string;
  content: string;
  draft?: ProjectDraft | null;
  meta?: Record<string, unknown> | null;
  created_at: string;
}

export interface DomoChatResponse {
  reply: string;
  project_draft?: ProjectDraft | null;
  message?: DomoMessage;
  user_message?: DomoMessage;
}

/** /api/domo/config 返回的 Agent 摘要（不含命令/环境变量等敏感字段） */
export interface DomoConfigAgent {
  id: string;
  name: string;
  description?: string;
  status: string;
  status_message?: string;
  default_model?: string;
  models?: string[];
  disabled_models?: string[];
  protocol?: string;
  last_checked_at?: string | null;
  is_builtin?: boolean;
  created_at?: string;
  updated_at?: string;
}

export interface DomoSavedConfig {
  agent_profile_id: string;
  model: string;
  updated_at?: string;
}

export interface DomoEffectiveConfig {
  /** ok | agent_unavailable | model_unavailable | no_agent */
  state: string;
  /** default | saved */
  source: string;
  agent: DomoConfigAgent | null;
  agent_profile_id?: string | null;
  agent_name?: string | null;
  model: string;
  /** default | explicit | unreported | unavailable */
  model_mode: string;
  model_unreported: boolean;
  default_model: string;
  reason?: string | null;
  saved_agent_profile_id?: string | null;
  saved_model?: string | null;
}

export interface DomoConfigResponse {
  saved: DomoSavedConfig | null;
  effective: DomoEffectiveConfig;
  agents: DomoConfigAgent[];
  deleted?: boolean;
}
