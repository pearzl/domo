import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import type {
  AgentProfile,
  Team,
  TeamDetailResponse,
  TeamRevision,
  TeamRole,
  TeamRoleInput,
  TeamSuggestion,
} from '../types';
import { api, errorMessage } from '../api';
import { useToast } from '../components/Toast';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { Icon } from '../components/Icon';
import { Avatar, Chip, ErrorBanner, LoadingBlock, PageHeader, Spinner } from '../components/ui';
import {
  agentDetectedModels,
  agentDisabledModels,
  agentEnabledModels,
} from '../agentModels';
import { cx, formatDateTime, navigate, relativeTime } from '../util';

/* ------------------------------- 草稿模型 ------------------------------- */

interface RoleDraft {
  key: string;
  id?: string;
  role_key: string;
  kind: 'assistant' | 'role';
  name: string;
  title: string;
  description: string;
  responsibilities: string;
  working_style: string;
  agent_profile_id: string | null;
  model: string;
  skillsText: string;
  mcpText: string;
  knowledge: string;
  keyTouched: boolean;
  expanded: boolean;
}

let draftSeq = 0;
function nextDraftKey(): string {
  draftSeq += 1;
  return `draft-${draftSeq}`;
}

function slugify(name: string): string {
  return (name || '')
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '');
}

function uniqueKey(base: string, taken: Set<string>): string {
  const root = base || 'role';
  if (!taken.has(root)) return root;
  let n = 2;
  while (taken.has(`${root}-${n}`)) n += 1;
  return `${root}-${n}`;
}

function defaultAssistantDraft(expanded: boolean): RoleDraft {
  return {
    key: nextDraftKey(),
    role_key: 'assistant',
    kind: 'assistant',
    name: '团队助理',
    title: '项目经理',
    description: '作为用户与团队之间的主要接口，负责理解目标、协调分工、汇总进展并向用户提出决策请求。',
    responsibilities:
      '- 澄清项目目标、范围、验收标准与边界\n- 维护项目简报、计划与待决问题\n- 把任务交给合适的角色，推动讨论与协作\n- 汇总阶段进展与最终交付，向用户提出决策请求',
    working_style: '主动同步关键进展；遇到阻塞、分歧或需要用户拍板的事项及时升级；不替角色做专业工作。',
    agent_profile_id: null,
    model: '',
    skillsText: '',
    mcpText: '',
    knowledge: '',
    keyTouched: false,
    expanded,
  };
}

function blankRoleDraft(): RoleDraft {
  return {
    key: nextDraftKey(),
    role_key: '',
    kind: 'role',
    name: '',
    title: '',
    description: '',
    responsibilities: '',
    working_style: '',
    agent_profile_id: null,
    model: '',
    skillsText: '',
    mcpText: '',
    knowledge: '',
    keyTouched: false,
    expanded: true,
  };
}

function draftFromRole(r: Partial<TeamRoleInput> | null | undefined, existing: boolean, expanded: boolean): RoleDraft {
  const src = r || {};
  return {
    key: nextDraftKey(),
    id: existing ? src.id : undefined,
    role_key: src.role_key || '',
    kind: src.kind === 'assistant' ? 'assistant' : 'role',
    name: src.name || '',
    title: src.title || '',
    description: src.description || '',
    responsibilities: src.responsibilities || '',
    working_style: src.working_style || '',
    agent_profile_id: src.agent_profile_id || null,
    model: src.model || '',
    skillsText: Array.isArray(src.skills) ? src.skills.join(', ') : '',
    mcpText: Array.isArray(src.mcp) ? src.mcp.join(', ') : '',
    knowledge: src.knowledge || '',
    keyTouched: existing && !!src.role_key,
    expanded,
  };
}

/** 规范化角色草稿：确保有且仅有一名团队助理并排在第一位 */
function buildDrafts(roles: Array<Partial<TeamRoleInput>>, expandAll?: boolean): RoleDraft[] {
  const list = Array.isArray(roles) ? roles.filter(Boolean) : [];
  const firstAssistantIdx = list.findIndex((r) => r.kind === 'assistant');
  const ordered: Array<Partial<TeamRoleInput>> = [];
  if (firstAssistantIdx >= 0) ordered.push(list[firstAssistantIdx]);
  list.forEach((r, i) => {
    if (i === firstAssistantIdx) return;
    ordered.push(r.kind === 'assistant' ? { ...r, kind: 'role' } : r);
  });
  const hasAssistant = firstAssistantIdx >= 0;
  const total = ordered.length + (hasAssistant ? 0 : 1);
  const shouldExpand = (idx: number) => {
    if (expandAll === true) return true;
    if (expandAll === false) return false;
    if (total <= 3) return true;
    return idx === 0;
  };
  const drafts: RoleDraft[] = [];
  if (!hasAssistant) {
    drafts.push(defaultAssistantDraft(shouldExpand(0)));
    ordered.forEach((r, i) => drafts.push(draftFromRole(r, false, shouldExpand(i + 1))));
  } else {
    ordered.forEach((r, i) => {
      if (i === 0) {
        const d = draftFromRole(r, true, shouldExpand(0));
        d.kind = 'assistant';
        if (!d.role_key) d.role_key = 'assistant';
        if (!d.name) d.name = '团队助理';
        drafts.push(d);
      } else {
        drafts.push(draftFromRole(r, false, shouldExpand(i)));
      }
    });
  }
  return drafts;
}

function snapshotRoles(rev: TeamRevision): Array<Partial<TeamRoleInput>> | null {
  const snap = rev?.snapshot;
  if (!snap) return null;
  if (Array.isArray(snap)) return snap as Array<Partial<TeamRoleInput>>;
  if (typeof snap === 'object') {
    const rec = snap as Record<string, unknown>;
    if (Array.isArray(rec.roles)) return rec.roles as Array<Partial<TeamRoleInput>>;
    if (rec.snapshot && typeof rec.snapshot === 'object') {
      return snapshotRoles({ ...rev, snapshot: rec.snapshot });
    }
  }
  return null;
}

function syncDraftIds(drafts: RoleDraft[], saved: TeamRole[]): RoleDraft[] {
  const used = new Set<string>();
  return drafts.map((d, i) => {
    let match = saved.find((r) => r.role_key === d.role_key && !used.has(r.id));
    if (!match && saved.length === drafts.length) match = saved[i];
    if (match) {
      used.add(match.id);
      return { ...d, id: match.id, role_key: match.role_key };
    }
    return d;
  });
}

/* ------------------------------- 页面组件 ------------------------------- */

export function TeamEditorPage({ teamId }: { teamId?: string }) {
  const toast = useToast();
  const isNew = !teamId;

  const [team, setTeam] = useState<Team | null>(null);
  const [revisions, setRevisions] = useState<TeamRevision[]>([]);
  const [agents, setAgents] = useState<AgentProfile[]>([]);
  const [loading, setLoading] = useState(!isNew);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [reloadTick, setReloadTick] = useState(0);

  // 表单
  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  const [conventions, setConventions] = useState('');
  const [knowledge, setKnowledge] = useState('');
  const [roles, setRoles] = useState<RoleDraft[]>(() => [defaultAssistantDraft(true)]);
  const [note, setNote] = useState('');
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);

  // AI 建议
  const [sugName, setSugName] = useState('');
  const [sugDesc, setSugDesc] = useState('');
  const [sugGoal, setSugGoal] = useState('');
  const [sugPending, setSugPending] = useState(false);
  const [sugError, setSugError] = useState<string | null>(null);
  const [suggestion, setSuggestion] = useState<TeamSuggestion | null>(null);
  const [confirmApply, setConfirmApply] = useState(false);

  // 回滚 / 版本
  const [rollbackRev, setRollbackRev] = useState<TeamRevision | null>(null);
  const [showAllRevs, setShowAllRevs] = useState(false);

  const rolesRef = useRef<HTMLDivElement>(null);
  const rolesEndRef = useRef<HTMLDivElement>(null);

  const applyTeamData = useCallback(
    (t: Team, rs: Array<Partial<TeamRoleInput>>, expandAll?: boolean) => {
      setTeam(t);
      setName(t.name || '');
      setDescription(t.description || '');
      setConventions(t.conventions || '');
      setKnowledge(t.knowledge || '');
      setRoles(buildDrafts(rs || [], expandAll));
      setSugName(t.name || '');
      setSugDesc(t.description || '');
      setNote('');
      setSaveError(null);
    },
    [],
  );

  // 加载 Agent 列表（供角色选择）
  useEffect(() => {
    let alive = true;
    api
      .get<{ agents?: AgentProfile[] }>('/api/agents')
      .then((res) => {
        if (alive) setAgents(Array.isArray(res?.agents) ? res.agents : []);
      })
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, []);

  // Agent 列表是异步检测的：若尚未就绪或仍在检测，短暂轮询刷新模型列表
  const agentPollKey =
    agents.some((a) => !a.status || a.status === 'unknown' || a.status === 'probing')
      ? 'pending'
      : agents.length === 0
        ? 'empty'
        : 'idle';
  useEffect(() => {
    if (agentPollKey === 'idle') return;
    let ticks = 0;
    const timer = window.setInterval(() => {
      ticks += 1;
      if (ticks > 12) {
        window.clearInterval(timer);
        return;
      }
      api
        .get<{ agents?: AgentProfile[] }>('/api/agents')
        .then((res) => setAgents(Array.isArray(res?.agents) ? res.agents : []))
        .catch(() => undefined);
    }, 1500);
    return () => window.clearInterval(timer);
  }, [agentPollKey]);

  // 加载团队（编辑）或重置为新建状态
  useEffect(() => {
    let alive = true;
    setSuggestion(null);
    setConfirmApply(false);
    setRollbackRev(null);
    setSugError(null);
    setSugGoal('');
    setSaveError(null);
    setLoadError(null);
    setShowAllRevs(false);

    if (!teamId) {
      setLoading(false);
      setTeam(null);
      setRevisions([]);
      setName('');
      setDescription('');
      setConventions('');
      setKnowledge('');
      setRoles([defaultAssistantDraft(true)]);
      setSugName('');
      setSugDesc('');
      setNote('');
      return;
    }

    setLoading(true);
    (async () => {
      try {
        const [detail, revRes] = await Promise.all([
          api.get<TeamDetailResponse>(`/api/teams/${encodeURIComponent(teamId)}`),
          api
            .get<{ revisions?: TeamRevision[] }>(`/api/teams/${encodeURIComponent(teamId)}/revisions`)
            .catch(() => ({ revisions: [] as TeamRevision[] })),
        ]);
        if (!alive) return;
        if (!detail?.team) throw new Error('团队不存在或已被删除');
        applyTeamData(detail.team, Array.isArray(detail.roles) ? detail.roles : [], undefined);
        const revs = Array.isArray(revRes?.revisions) ? revRes.revisions : [];
        setRevisions([...revs].sort((a, b) => (b.revision ?? 0) - (a.revision ?? 0)));
      } catch (e) {
        if (alive) setLoadError(errorMessage(e));
      } finally {
        if (alive) setLoading(false);
      }
    })();

    return () => {
      alive = false;
    };
  }, [teamId, reloadTick, applyTeamData]);

  const fetchRevisions = useCallback(async (id: string) => {
    try {
      const revRes = await api.get<{ revisions?: TeamRevision[] }>(`/api/teams/${encodeURIComponent(id)}/revisions`);
      if (Array.isArray(revRes?.revisions)) {
        setRevisions([...revRes.revisions].sort((a, b) => (b.revision ?? 0) - (a.revision ?? 0)));
      }
    } catch {
      // 版本列表刷新失败不阻断主流程
    }
  }, []);

  /* ----------------------------- 角色操作 ----------------------------- */

  const updateRole = (key: string, patch: Partial<RoleDraft>) => {
    setRoles((prev) =>
      prev.map((r) => {
        if (r.key !== key) return r;
        const next = { ...r, ...patch };
        if ('name' in patch && !patch.keyTouched && !next.keyTouched && next.kind === 'role') {
          const taken = new Set(
            prev
              .filter((x) => x.key !== key)
              .map((x) => x.role_key.trim())
              .filter(Boolean),
          );
          next.role_key = uniqueKey(slugify(next.name), taken);
        }
        return next;
      }),
    );
  };

  const onAgentChange = (key: string, agentId: string) => {
    const agent = agentId ? agents.find((a) => a.id === agentId) : undefined;
    setRoles((prev) =>
      prev.map((r) => {
        if (r.key !== key) return r;
        // 切换 Agent 时同步为它的默认模型（留空表示跟随 Agent 默认）
        return { ...r, agent_profile_id: agentId || null, model: agent?.default_model || '' };
      }),
    );
  };

  const toggleRole = (key: string) => {
    setRoles((prev) => prev.map((r) => (r.key === key ? { ...r, expanded: !r.expanded } : r)));
  };

  const removeRole = (key: string) => {
    setRoles((prev) => prev.filter((r) => r.key !== key || r.kind === 'assistant'));
  };

  const addRole = () => {
    setRoles((prev) => [...prev, blankRoleDraft()]);
    window.setTimeout(() => {
      rolesEndRef.current?.scrollIntoView({ behavior: 'smooth', block: 'center' });
    }, 60);
  };

  const setAllExpanded = (expanded: boolean) => {
    setRoles((prev) => prev.map((r) => ({ ...r, expanded })));
  };

  /* ----------------------------- AI 建议 ----------------------------- */

  const runSuggest = async () => {
    if (sugPending) return;
    const payloadName = (sugName || name).trim();
    const payloadDesc = (sugDesc || description).trim();
    const payloadGoal = sugGoal.trim();
    if (!payloadName && !payloadDesc && !payloadGoal) {
      setSugError('请至少填写团队名称、团队描述或项目目标中的一项，帮助 AI 理解你的需求');
      return;
    }
    setSugPending(true);
    setSugError(null);
    try {
      const res = await api.post<{ suggestion?: TeamSuggestion }>('/teams/suggest', {
        name: payloadName,
        description: payloadDesc,
        goal: payloadGoal,
      });
      const s = res?.suggestion;
      if (!s || typeof s !== 'object') throw new Error('服务端未返回建议内容');
      setSuggestion({
        description: s.description || '',
        conventions: s.conventions || '',
        knowledge: s.knowledge || '',
        roles: Array.isArray(s.roles) ? s.roles : [],
      });
    } catch (e) {
      setSugError(errorMessage(e));
      setSuggestion(null);
    } finally {
      setSugPending(false);
    }
  };

  const applySuggestion = () => {
    if (!suggestion) return;
    setRoles((prev) => {
      const currentAssistant = prev.find((r) => r.kind === 'assistant') || defaultAssistantDraft(true);
      const suggested = Array.isArray(suggestion.roles) ? suggestion.roles : [];
      const hasAssistant = suggested.some((r) => r && r.kind === 'assistant');
      const drafts = buildDrafts(suggested, true);
      if (!hasAssistant) {
        const rest = drafts.filter((d) => d.kind !== 'assistant');
        return [{ ...currentAssistant, expanded: true }, ...rest];
      }
      return drafts;
    });
    if ((suggestion.description || '').trim()) setDescription(suggestion.description || '');
    if ((suggestion.conventions || '').trim()) setConventions(suggestion.conventions || '');
    if ((suggestion.knowledge || '').trim()) setKnowledge(suggestion.knowledge || '');
    setSuggestion(null);
    setConfirmApply(false);
    setSaveError(null);
    toast('已应用建议配置，请检查并继续调整后保存');
    window.setTimeout(() => {
      rolesRef.current?.scrollIntoView({ behavior: 'smooth', block: 'start' });
    }, 80);
  };

  /* ----------------------------- 保存 ----------------------------- */

  const save = async () => {
    if (saving) return;
    setSaveError(null);
    if (!name.trim()) {
      setSaveError('请填写团队名称');
      return;
    }
    const unnamedIdx = roles.findIndex((r) => !r.name.trim());
    if (unnamedIdx >= 0) {
      setSaveError(`请填写第 ${unnamedIdx + 1} 个角色的岗位名称`);
      setRoles((prev) => prev.map((r, i) => (i === unnamedIdx ? { ...r, expanded: true } : r)));
      return;
    }

    const used = new Set<string>();
    const payloadRoles: TeamRoleInput[] = roles.map((r, idx) => {
      let k = r.role_key.trim();
      if (r.kind === 'assistant') {
        k = k || 'assistant';
      } else if (!k) {
        k = slugify(r.name) || 'role';
      }
      if (used.has(k)) {
        let n = 2;
        while (used.has(`${k}-${n}`)) n += 1;
        k = `${k}-${n}`;
      }
      used.add(k);
      const out: TeamRoleInput = {
        role_key: k,
        kind: r.kind,
        name: r.name.trim(),
        title: r.title.trim(),
        description: r.description.trim(),
        responsibilities: r.responsibilities.trim(),
        working_style: r.working_style.trim(),
        agent_profile_id: r.agent_profile_id || null,
        model: r.model.trim(),
        skills: splitListText(r.skillsText),
        mcp: splitListText(r.mcpText),
        knowledge: r.knowledge.trim(),
        sort_order: idx,
      };
      if (r.id) out.id = r.id;
      return out;
    });

    setSaving(true);
    try {
      if (isNew) {
        const res = await api.post<{ team?: Team }>('/api/teams', {
          name: name.trim(),
          description: description.trim(),
          conventions: conventions.trim(),
          knowledge: knowledge.trim(),
          roles: payloadRoles,
        });
        const created = res?.team;
        toast(`团队已创建${created?.revision ? `（v${created.revision}）` : ''}，现在可以新建项目了`);
        if (created?.id) navigate(`/teams/${created.id}`, { replace: true });
        else navigate('/teams', { replace: true });
      } else if (teamId) {
        const body: Record<string, unknown> = {
          name: name.trim(),
          description: description.trim(),
          conventions: conventions.trim(),
          knowledge: knowledge.trim(),
          roles: payloadRoles,
        };
        if (note.trim()) body.note = note.trim();
        const res = await api.patch<{ team?: Team }>(`/api/teams/${encodeURIComponent(teamId)}`, body);
        const updated = res?.team;
        toast(`已保存${updated?.revision ? `为 v${updated.revision}` : ''}`);
        setNote('');
        if (updated) setTeam(updated);
        setRevisions((prev) => {
          if (!updated) return prev;
          const exists = prev.some((r) => r.revision === updated.revision);
          const rest = prev.filter((r) => r.revision !== updated.revision);
          const entry: TeamRevision = { id: `local-${updated.revision}`, revision: updated.revision, note: note.trim(), created_at: updated.updated_at || new Date().toISOString() };
          return exists ? prev : [entry, ...rest].sort((a, b) => (b.revision ?? 0) - (a.revision ?? 0));
        });
        // 重新拉取团队与版本，同步角色 id 与规范化后的 role_key
        const [detail] = await Promise.all([
          api.get<TeamDetailResponse>(`/api/teams/${encodeURIComponent(teamId)}`).catch(() => null),
          fetchRevisions(teamId),
        ]);
        if (detail?.team) {
          setTeam(detail.team);
          if (Array.isArray(detail.roles)) {
            setRoles((prev) => syncDraftIds(prev, detail.roles));
          }
        }
      }
    } catch (e) {
      const msg = errorMessage(e);
      setSaveError(msg);
      toast(msg, 'error');
    } finally {
      setSaving(false);
    }
  };

  /* ----------------------------- 回滚 ----------------------------- */

  const doRollback = async (rev: TeamRevision) => {
    if (!teamId) return;
    const res = await api.post<{ team?: Team }>(`/api/teams/${encodeURIComponent(teamId)}/rollback`, {
      revision: rev.revision,
    });
    setRollbackRev(null);
    try {
      const [detail, revRes] = await Promise.all([
        api.get<TeamDetailResponse>(`/api/teams/${encodeURIComponent(teamId)}`),
        api
          .get<{ revisions?: TeamRevision[] }>(`/api/teams/${encodeURIComponent(teamId)}/revisions`)
          .catch(() => ({ revisions: [] as TeamRevision[] })),
      ]);
      if (detail?.team) {
        applyTeamData(detail.team, Array.isArray(detail.roles) ? detail.roles : [], true);
      } else if (res?.team) {
        setTeam(res.team);
      }
      if (Array.isArray(revRes?.revisions)) {
        setRevisions([...revRes.revisions].sort((a, b) => (b.revision ?? 0) - (a.revision ?? 0)));
      }
    } catch (e) {
      toast(`已回滚，但刷新团队数据失败：${errorMessage(e)}`, 'error');
    }
    const current = res?.team?.revision;
    toast(`已回滚到 v${rev.revision}${current ? `（当前版本 v${current}）` : ''}`);
  };

  /* ----------------------------- 渲染 ----------------------------- */

  const sortedRevisions = useMemo(
    () => [...revisions].sort((a, b) => (b.revision ?? 0) - (a.revision ?? 0)),
    [revisions],
  );
  const shownRevisions = showAllRevs ? sortedRevisions : sortedRevisions.slice(0, 12);
  const assistantCount = roles.filter((r) => r.kind === 'assistant').length;
  const roleCount = roles.length;

  if (loading) {
    return (
      <div className="page">
        <LoadingBlock label="正在加载团队配置…" />
      </div>
    );
  }

  if (loadError) {
    return (
      <div className="page">
        <div className="error-page card">
          <div className="error-page-icon">
            <Icon name="alert" size={26} />
          </div>
          <h2>无法打开团队</h2>
          <ErrorBanner message={loadError} onRetry={() => setReloadTick((t) => t + 1)} />
          <button type="button" className="btn btn-secondary" onClick={() => navigate('/teams')}>
            <Icon name="arrow-left" size={15} /> 返回团队列表
          </button>
        </div>
      </div>
    );
  }

  return (
    <div className="page team-editor-page">
      <a className="back-link editor-back" href="#/teams">
        <Icon name="arrow-left" size={15} /> 团队列表
      </a>

      <PageHeader
        eyebrow={isNew ? '新建团队' : `编辑团队${team ? ` · 当前 v${team.revision}` : ''}`}
        title={isNew ? '新建团队' : team?.name || name || '编辑团队'}
        subtitle={
          isNew
            ? '配置团队助理、角色分工、协作约定与共享知识。保存后即可在新建项目时选择这支团队。'
            : '修改会生成新的团队版本快照；已运行的项目仍使用原快照，除非你在项目中选择「更新团队」。'
        }
        actions={
          <button type="button" className="btn btn-secondary" onClick={() => navigate('/teams')}>
            <Icon name="arrow-left" size={15} /> 返回列表
          </button>
        }
      />

      <div className="editor-layout">
        <div className="editor-main">
          {/* 基本信息 */}
          <section className="editor-card card">
            <div className="editor-card-head">
              <span className="editor-step">1</span>
              <div>
                <h3 className="editor-card-title">基本信息</h3>
                <p className="editor-card-sub">团队名称、定位，以及所有成员共享的协作约定与知识。</p>
              </div>
            </div>
            <div className="form-grid">
              <div className="field field-full">
                <label htmlFor="team-name">团队名称 *</label>
                <input
                  id="team-name"
                  className="input"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  placeholder="例如：产品增长小分队"
                  maxLength={120}
                />
              </div>
              <div className="field field-full">
                <label htmlFor="team-desc">团队描述</label>
                <textarea
                  id="team-desc"
                  className="textarea"
                  rows={2}
                  value={description}
                  onChange={(e) => setDescription(e.target.value)}
                  placeholder="这支团队擅长什么、通常承担哪类项目（可选）"
                />
              </div>
              <div className="field">
                <label htmlFor="team-conventions">协作约定</label>
                <textarea
                  id="team-conventions"
                  className="textarea"
                  rows={5}
                  value={conventions}
                  onChange={(e) => setConventions(e.target.value)}
                  placeholder={'例如：\n- 重要结论先写成文档再同步\n- 有分歧时先列事实与选项，再请助理汇总给用户\n- 交接时附上产物路径与验证方式'}
                />
                <div className="hint">团队内所有角色共同遵守的沟通与协作方式。</div>
              </div>
              <div className="field">
                <label htmlFor="team-knowledge">团队共享知识</label>
                <textarea
                  id="team-knowledge"
                  className="textarea"
                  rows={5}
                  value={knowledge}
                  onChange={(e) => setKnowledge(e.target.value)}
                  placeholder={'例如：\n- 品牌语气：专业、克制、具体\n- 设计规范：8pt 栅格、主色 #4F46E5\n- 代码规范：TypeScript 严格模式、提交信息用中文'}
                />
                <div className="hint">随团队版本复用的长期知识，供所有角色参考。</div>
              </div>
            </div>
          </section>

          {/* AI 建议配置 */}
          <section className="editor-card card suggest-card">
            <div className="editor-card-head">
              <span className="editor-step editor-step-ai">
                <Icon name="sparkles" size={15} />
              </span>
              <div>
                <h3 className="editor-card-title">AI 建议配置</h3>
                <p className="editor-card-sub">
                  描述你想要的团队与项目目标，系统会给出团队描述、协作约定、共享知识与角色分工建议；你可以先预览，再应用到表单并继续调整。
                </p>
              </div>
            </div>

            <div className="suggest-inputs">
              <div className="field">
                <label htmlFor="sug-name">团队名称</label>
                <input
                  id="sug-name"
                  className="input"
                  value={sugName}
                  onChange={(e) => setSugName(e.target.value)}
                  placeholder="例如：官网改版团队"
                  maxLength={120}
                />
              </div>
              <div className="field">
                <label htmlFor="sug-goal">项目目标</label>
                <input
                  id="sug-goal"
                  className="input"
                  value={sugGoal}
                  onChange={(e) => setSugGoal(e.target.value)}
                  placeholder="例如：两周内完成官网首页改版并上线"
                  maxLength={240}
                />
              </div>
              <div className="field suggest-inputs-full">
                <label htmlFor="sug-desc">团队 / 需求描述</label>
                <textarea
                  id="sug-desc"
                  className="textarea"
                  rows={2}
                  value={sugDesc}
                  onChange={(e) => setSugDesc(e.target.value)}
                  placeholder="用自然语言描述你希望这支团队具备哪些能力、负责哪些工作"
                />
              </div>
              <div className="suggest-actions">
                <button type="button" className="btn btn-ai" onClick={() => void runSuggest()} disabled={sugPending}>
                  {sugPending ? <Spinner size={14} /> : <Icon name="sparkles" size={15} />}
                  {sugPending ? '正在生成建议…' : suggestion ? '重新生成建议' : '生成团队配置建议'}
                </button>
                <span className="muted small">建议仅供参考，最终配置由你确认。</span>
              </div>
              {sugError ? <div className="suggest-inputs-full"><ErrorBanner message={sugError} /></div> : null}
            </div>

            {suggestion ? (
              <div className="suggest-preview">
                <div className="suggest-preview-head">
                  <span className="suggest-preview-title">
                    <Icon name="lightbulb" size={15} /> 建议配置预览
                  </span>
                  <span className="muted small">
                    建议 {Array.isArray(suggestion.roles) ? suggestion.roles.length : 0} 个角色
                  </span>
                </div>

                <div className="sug-preview-grid">
                  {suggestion.description ? (
                    <div className="sug-block">
                      <div className="sug-block-label">团队描述</div>
                      <div className="sug-block-text">{suggestion.description}</div>
                    </div>
                  ) : null}
                  {suggestion.conventions ? (
                    <div className="sug-block">
                      <div className="sug-block-label">协作约定</div>
                      <div className="sug-block-text">{suggestion.conventions}</div>
                    </div>
                  ) : null}
                  {suggestion.knowledge ? (
                    <div className="sug-block">
                      <div className="sug-block-label">团队共享知识</div>
                      <div className="sug-block-text">{suggestion.knowledge}</div>
                    </div>
                  ) : null}
                </div>

                <div className="sug-roles">
                  <div className="sug-block-label">建议角色</div>
                  {(suggestion.roles || []).length === 0 ? (
                    <div className="muted small">本次建议没有包含角色。</div>
                  ) : (
                    (suggestion.roles || []).map((r, i) => {
                      const kind = r?.kind === 'assistant' ? 'assistant' : 'role';
                      const agent = r?.agent_profile_id ? agents.find((a) => a.id === r.agent_profile_id) : null;
                      const skills = Array.isArray(r?.skills) ? r.skills : [];
                      const mcp = Array.isArray(r?.mcp) ? r.mcp : [];
                      return (
                        <div key={i} className="sug-role">
                          <Avatar name={r?.name || r?.role_key || '角色'} size={30} assistant={kind === 'assistant'} />
                          <div className="sug-role-main">
                            <div className="sug-role-top">
                              <span className="sug-role-name">{r?.name || '未命名角色'}</span>
                              {kind === 'assistant' ? <Chip tone="primary">团队助理</Chip> : null}
                              {r?.title ? <span className="sug-role-title">{r.title}</span> : null}
                            </div>
                            {r?.description ? <div className="sug-role-desc">{r.description}</div> : null}
                            <div className="sug-role-meta">
                              {agent ? (
                                <Chip tone="neutral" icon="terminal">
                                  {agent.name}
                                </Chip>
                              ) : r?.agent_profile_id ? (
                                <Chip tone="warn" icon="terminal">
                                  Agent 配置 {r.agent_profile_id}（未找到）
                                </Chip>
                              ) : (
                                <Chip tone="muted">未指定 Agent</Chip>
                              )}
                              {r?.model ? <Chip tone="muted">{r.model}</Chip> : null}
                              {skills.slice(0, 6).map((s) => (
                                <Chip key={`s-${s}`} tone="teal">
                                  {s}
                                </Chip>
                              ))}
                              {mcp.slice(0, 6).map((s) => (
                                <Chip key={`m-${s}`} tone="violet">
                                  {s}
                                </Chip>
                              ))}
                            </div>
                          </div>
                        </div>
                      );
                    })
                  )}
                </div>

                <div className="suggest-preview-actions">
                  <button type="button" className="btn btn-primary" onClick={() => setConfirmApply(true)}>
                    <Icon name="check" size={15} /> 应用到表单
                  </button>
                  <button type="button" className="btn btn-secondary" onClick={() => void runSuggest()} disabled={sugPending}>
                    <Icon name="refresh" size={14} /> 重新生成
                  </button>
                  <button type="button" className="btn btn-ghost" onClick={() => setSuggestion(null)}>
                    放弃建议
                  </button>
                </div>
              </div>
            ) : null}
          </section>

          {/* 角色配置 */}
          <section className="editor-card card" ref={rolesRef}>
            <div className="editor-card-head editor-card-head-row">
              <div className="editor-card-head-left">
                <span className="editor-step">2</span>
                <div>
                  <h3 className="editor-card-title">
                    角色配置
                    <span className="section-count">{roleCount}</span>
                  </h3>
                  <p className="editor-card-sub">
                    团队必须且只能有一名团队助理（固定在第一位），其余角色按需添加。每个角色独立配置 Agent、模型、Skill 与 MCP。
                  </p>
                </div>
              </div>
              <div className="editor-card-head-actions">
                <button type="button" className="btn btn-ghost btn-sm" onClick={() => setAllExpanded(true)}>
                  全部展开
                </button>
                <button type="button" className="btn btn-ghost btn-sm" onClick={() => setAllExpanded(false)}>
                  全部收起
                </button>
                <button type="button" className="btn btn-primary btn-sm" onClick={addRole}>
                  <Icon name="plus" size={14} /> 添加角色
                </button>
              </div>
            </div>

            {assistantCount !== 1 ? (
              <div className="inline-notice warn">
                <Icon name="alert" size={16} />
                <div>团队需要且只能有一名团队助理。当前检测到 {assistantCount} 名，请调整。</div>
              </div>
            ) : null}

            <div className="role-list">
              {roles.map((role, index) => renderRoleCard(role, index))}
            </div>
            <div ref={rolesEndRef} />

            <button type="button" className="add-role-btn" onClick={addRole}>
              <span className="add-role-icon">
                <Icon name="plus" size={18} />
              </span>
              <span>
                <span className="add-role-title">添加角色</span>
                <span className="add-role-hint">例如：产品经理、视觉设计、前端研发、测试、运营…</span>
              </span>
            </button>
          </section>
        </div>

        {/* 侧栏：版本历史 */}
        <aside className="editor-side">
          {isNew ? (
            <div className="editor-card card revision-card">
              <h3 className="revision-card-title">
                <Icon name="layers" size={16} /> 版本与复用
              </h3>
              <ul className="editor-tips">
                <li>首次保存会自动创建团队 v1，并作为项目的可选执行团队。</li>
                <li>之后每次保存都会生成新的版本快照，并记录你填写的版本说明。</li>
                <li>项目创建时会绑定当时的团队版本；团队更新后，项目可自行决定是否「更新团队」。</li>
                <li>在项目列表里可以复制已有团队作为新团队的起点。</li>
              </ul>
            </div>
          ) : (
            <div className="editor-card card revision-card">
              <h3 className="revision-card-title">
                <Icon name="layers" size={16} /> 版本历史
                <span className="section-count">{sortedRevisions.length || (team ? 1 : 0)}</span>
              </h3>
              <p className="revision-card-sub">
                当前使用 v{team?.revision ?? '—'}。历史版本可随时回滚，回滚会生成一个新的版本。
              </p>
              {sortedRevisions.length === 0 ? (
                <div className="muted small">暂无版本记录。</div>
              ) : (
                <div className="revision-list">
                  {shownRevisions.map((rev) => {
                    const isCurrent = team?.revision === rev.revision;
                    const snapRoles = snapshotRoles(rev);
                    return (
                      <div key={`${rev.id}-${rev.revision}`} className={cx('revision-item', isCurrent && 'is-current')}>
                        <span className="revision-dot" />
                        <div className="revision-main">
                          <div className="revision-top">
                            <span className="revision-no">v{rev.revision}</span>
                            {isCurrent ? <Chip tone="ok">当前版本</Chip> : null}
                            <span className="revision-time" title={formatDateTime(rev.created_at)}>
                              {relativeTime(rev.created_at)}
                            </span>
                          </div>
                          <div className={cx('revision-note', !rev.note && 'is-empty')}>{rev.note || '未填写版本说明'}</div>
                          <div className="revision-meta">
                            <span title={formatDateTime(rev.created_at)}>{formatDateTime(rev.created_at)}</span>
                            {snapRoles ? (
                              <span>
                                {' · '}
                                {snapRoles.length} 个角色
                                {snapRoles.length > 0
                                  ? `：${snapRoles
                                      .slice(0, 4)
                                      .map((r) => r?.name || r?.role_key || '角色')
                                      .join('、')}${snapRoles.length > 4 ? '…' : ''}`
                                  : ''}
                              </span>
                            ) : null}
                          </div>
                          {!isCurrent ? (
                            <button
                              type="button"
                              className="btn btn-secondary btn-sm revision-rollback"
                              onClick={() => setRollbackRev(rev)}
                              disabled={saving}
                            >
                              <Icon name="rollback" size={13} /> 回滚到此版本
                            </button>
                          ) : null}
                        </div>
                      </div>
                    );
                  })}
                  {sortedRevisions.length > 12 ? (
                    <button type="button" className="btn btn-ghost btn-sm revision-more" onClick={() => setShowAllRevs((v) => !v)}>
                      {showAllRevs ? '收起较早版本' : `显示全部 ${sortedRevisions.length} 个版本`}
                    </button>
                  ) : null}
                </div>
              )}
            </div>
          )}
        </aside>
      </div>

      {/* 底部保存栏 */}
      <div className="save-bar card">
        <div className="save-bar-left">
          {!isNew ? (
            <div className="save-note-field">
              <label htmlFor="team-note">版本说明</label>
              <input
                id="team-note"
                className="input"
                value={note}
                onChange={(e) => setNote(e.target.value)}
                placeholder="简单说明这次修改，例如：调整测试角色职责（可选）"
                maxLength={200}
                disabled={saving}
              />
            </div>
          ) : (
            <div className="save-bar-hint">
              <Icon name="info" size={16} />
              保存后将创建团队 v1，之后可在新建项目时选择这支团队。
            </div>
          )}
        </div>
        <div className="save-bar-actions">
          {saveError ? (
            <span className="save-bar-error" role="alert">
              <Icon name="alert" size={15} />
              {saveError}
            </span>
          ) : null}
          <button type="button" className="btn btn-secondary" onClick={() => navigate('/teams')} disabled={saving}>
            取消
          </button>
          <button type="button" className="btn btn-primary" onClick={() => void save()} disabled={saving}>
            {saving ? <Spinner size={14} /> : <Icon name="check" size={15} />}
            {saving ? '正在保存…' : isNew ? '创建团队' : '保存修改'}
          </button>
        </div>
      </div>

      {confirmApply && suggestion ? (
        <ConfirmDialog
          title="应用建议配置到表单？"
          confirmLabel="应用到表单"
          onClose={() => setConfirmApply(false)}
          onConfirm={() => {
            applySuggestion();
          }}
        >
          <p>
            将应用建议中的描述、协作约定、共享知识
            {(suggestion.roles || []).length > 0 ? `，并用建议的 ${(suggestion.roles || []).length} 个角色替换当前角色配置` : ''}
            （若建议中不包含团队助理，会保留你当前配置的团队助理）。
          </p>
          <p className="muted">应用后不会立即保存，你可以继续检查与调整，再点击底部的「保存修改」。</p>
        </ConfirmDialog>
      ) : null}

      {rollbackRev && teamId ? (
        <ConfirmDialog
          title={`回滚到 v${rollbackRev.revision}？`}
          confirmLabel="确认回滚"
          danger
          onClose={() => setRollbackRev(null)}
          onConfirm={async () => {
            await doRollback(rollbackRev);
          }}
        >
          <p>
            团队配置将恢复为 v{rollbackRev.revision} 的快照
            {snapshotRoles(rollbackRev) ? `（${snapshotRoles(rollbackRev)?.length ?? 0} 个角色）` : ''}。
          </p>
          <p className="muted">回滚会生成一个新的团队版本；已创建的项目仍使用各自绑定的旧快照，除非你在项目中选择「更新团队」。</p>
          <p className="muted">当前表单里尚未保存的修改将被丢弃。</p>
        </ConfirmDialog>
      ) : null}
    </div>
  );

  function renderRoleCard(role: RoleDraft, index: number) {
    const roleAgent = role.agent_profile_id ? agents.find((a) => a.id === role.agent_profile_id) : undefined;
    const roleDetectedModels = agentDetectedModels(roleAgent);
    const roleModels = agentEnabledModels(roleAgent);
    const roleModelDisabled =
      !!roleAgent &&
      !!role.model.trim() &&
      agentDisabledModels(roleAgent).includes(role.model.trim());
    const roleModelUnavailable =
      !!roleAgent &&
      roleDetectedModels.length > 0 &&
      !!role.model.trim() &&
      !roleModels.includes(role.model.trim());
    const subParts = [
      role.title.trim(),
      roleAgent ? roleAgent.name : role.agent_profile_id ? '未知 Agent 配置' : '未选择 Agent',
      role.model.trim() || roleAgent?.default_model || '',
    ].filter(Boolean);
    const onHeadKey = (e: KeyboardEvent<HTMLDivElement>) => {
      if (e.target !== e.currentTarget) return;
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        toggleRole(role.key);
      }
    };
    return (
      <div
        key={role.key}
        className={cx('role-card', role.expanded && 'is-expanded', role.kind === 'assistant' && 'is-assistant')}
      >
        <div
          className="role-card-head"
          role="button"
          tabIndex={0}
          aria-expanded={role.expanded}
          aria-label={`${role.expanded ? '收起' : '展开'}角色：${role.name || '未命名角色'}`}
          onClick={() => toggleRole(role.key)}
          onKeyDown={onHeadKey}
        >
          <span className={cx('role-expand', role.expanded && 'is-open')}>
            <Icon name="chevron-right" size={16} />
          </span>
          <Avatar name={role.name || (role.kind === 'assistant' ? '团队助理' : `角色${index}`)} size={34} assistant={role.kind === 'assistant'} />
          <div className="role-head-main">
            <div className="role-head-title-row">
              <span className="role-head-name">{role.name.trim() || '未命名角色'}</span>
              <Chip tone={role.kind === 'assistant' ? 'primary' : 'neutral'}>
                {role.kind === 'assistant' ? '团队助理' : '角色'}
              </Chip>
              {role.kind === 'assistant' ? (
                <span className="role-lock" title="团队必须且只能有一名团队助理，固定在第一位">
                  <Icon name="lock" size={12} /> 固定首位
                </span>
              ) : null}
            </div>
            <div className="role-head-sub">{subParts.join(' · ') || '点击展开，配置岗位职责与能力'}</div>
          </div>
          {role.kind !== 'assistant' ? (
            <button
              type="button"
              className="btn btn-ghost btn-sm btn-ghost-danger role-remove"
              onClick={(e) => {
                e.stopPropagation();
                removeRole(role.key);
              }}
              title="从团队中移除该角色（保存后生效）"
            >
              <Icon name="trash" size={14} /> 移除
            </button>
          ) : null}
        </div>

        {role.expanded ? (
          <div className="role-card-body">
            <div className="form-grid role-grid">
              <div className="field">
                <label htmlFor={`${role.key}-name`}>岗位名称 *</label>
                <input
                  id={`${role.key}-name`}
                  className="input"
                  value={role.name}
                  onChange={(e) => updateRole(role.key, { name: e.target.value })}
                  placeholder={role.kind === 'assistant' ? '团队助理' : '例如：研发工程师'}
                  maxLength={60}
                />
              </div>
              <div className="field">
                <label htmlFor={`${role.key}-title`}>头衔 / 简称</label>
                <input
                  id={`${role.key}-title`}
                  className="input"
                  value={role.title}
                  onChange={(e) => updateRole(role.key, { title: e.target.value })}
                  placeholder="例如：高级前端工程师"
                  maxLength={60}
                />
              </div>
              <div className="field field-full">
                <label htmlFor={`${role.key}-desc`}>岗位说明</label>
                <textarea
                  id={`${role.key}-desc`}
                  className="textarea"
                  rows={2}
                  value={role.description}
                  onChange={(e) => updateRole(role.key, { description: e.target.value })}
                  placeholder="这个岗位负责什么、在团队中扮演什么角色"
                />
              </div>
              <div className="field field-full">
                <label htmlFor={`${role.key}-resp`}>职责清单</label>
                <textarea
                  id={`${role.key}-resp`}
                  className="textarea"
                  rows={4}
                  value={role.responsibilities}
                  onChange={(e) => updateRole(role.key, { responsibilities: e.target.value })}
                  placeholder={'- 负责……\n- 交付……\n- 与其他角色协作……'}
                />
              </div>
              <div className="field field-full">
                <label htmlFor={`${role.key}-style`}>工作方式</label>
                <textarea
                  id={`${role.key}-style`}
                  className="textarea"
                  rows={2}
                  value={role.working_style}
                  onChange={(e) => updateRole(role.key, { working_style: e.target.value })}
                  placeholder="如何表达、何时质疑、如何交接、遇到分歧如何处理（可选）"
                />
              </div>

              <div className="form-section-title role-section-title">
                <Icon name="terminal" size={14} /> 执行与模型
              </div>
              <div className="field">
                <label htmlFor={`${role.key}-agent`}>Agent 配置</label>
                <select
                  id={`${role.key}-agent`}
                  className="select"
                  value={role.agent_profile_id || ''}
                  onChange={(e) => onAgentChange(role.key, e.target.value)}
                >
                  <option value="">未选择（使用默认）</option>
                  {agents.map((a) => (
                    <option key={a.id} value={a.id}>
                      {a.name}
                      {a.status === 'error' ? '（异常）' : a.status === 'unknown' ? '（未检测）' : ''}
                    </option>
                  ))}
                </select>
                {role.agent_profile_id && !roleAgent ? (
                  <div className="hint hint-warn">当前引用的 Agent 配置不存在或已被删除，请重新选择。</div>
                ) : roleAgent ? (
                  <div className="hint">
                    {roleAgent.status === 'ok'
                      ? `连接正常${roleAgent.default_model ? ` · 默认模型 ${roleAgent.default_model}` : ''}`
                      : roleAgent.status === 'error'
                        ? `Agent 异常：${roleAgent.status_message || '请到 Agent 接入页检测'}`
                        : '尚未检测可用性，建议先到 Agent 接入页检测'}
                  </div>
                ) : agents.length === 0 ? (
                  <div className="hint">还没有登记 Agent，可稍后在「Agent 接入」页添加并回来选择。</div>
                ) : null}
              </div>
              <div className="field">
                <label htmlFor={`${role.key}-model`}>模型</label>
                <select
                  id={`${role.key}-model`}
                  className="select"
                  value={role.model}
                  onChange={(e) => updateRole(role.key, { model: e.target.value })}
                  disabled={!roleAgent}
                >
                  <option value="">
                    {roleAgent?.default_model ? `跟随 Agent 默认（${roleAgent.default_model}）` : '跟随 Agent 默认模型'}
                  </option>
                  {roleModels.map((m) => (
                    <option key={m} value={m}>
                      {m}
                    </option>
                  ))}
                  {role.model && (roleDetectedModels.length === 0 || roleModelUnavailable) ? (
                    <option value={role.model}>
                      {role.model}
                      {roleModelUnavailable ? (roleModelDisabled ? '（已禁用）' : '（当前不可用）') : ''}
                    </option>
                  ) : null}
                </select>
                <div className={cx('hint', roleModelUnavailable && 'hint-warn')}>
                  {roleAgent
                    ? roleDetectedModels.length === 0
                      ? '该 Agent 尚未检测到模型列表，可在「Agent 接入」页点击检测获取。'
                      : roleModelUnavailable
                        ? roleModelDisabled
                          ? '当前角色使用的模型已在「Agent 接入」中被禁用，执行时会回退到 Agent 默认模型，请重新选择。'
                          : '当前角色使用的模型不在 Agent 当前可用列表中，执行时会回退到 Agent 默认模型，请重新选择。'
                        : roleModels.length > 0
                          ? '从所选 Agent 已启用的模型中选择，留空则使用 Agent 默认模型。'
                          : '该 Agent 暂未启用任何可用模型，请到「Agent 接入」页启用模型。'
                    : '先选择 Agent 配置，再选择模型。'}
                </div>
              </div>

              <div className="field">
                <label htmlFor={`${role.key}-key`}>角色标识（role_key）</label>
                <input
                  id={`${role.key}-key`}
                  className="input input-mono"
                  value={role.role_key}
                  onChange={(e) => updateRole(role.key, { role_key: e.target.value, keyTouched: true })}
                  placeholder="例如：developer"
                  disabled={role.kind === 'assistant'}
                />
                <div className="hint">
                  {role.kind === 'assistant'
                    ? '团队助理使用固定标识 assistant。'
                    : '用于程序内部标识；留空或重名时保存时会自动根据岗位名称生成并去重。'}
                </div>
              </div>
              <div className="form-section-title role-section-title">
                <Icon name="sparkles" size={14} /> 能力与知识
              </div>
              <div className="field">
                <label htmlFor={`${role.key}-skills`}>Skills</label>
                <input
                  id={`${role.key}-skills`}
                  className="input"
                  value={role.skillsText}
                  onChange={(e) => updateRole(role.key, { skillsText: e.target.value })}
                  placeholder="用逗号分隔，例如：代码评审, 单元测试"
                />
              </div>
              <div className="field">
                <label htmlFor={`${role.key}-mcp`}>MCP</label>
                <input
                  id={`${role.key}-mcp`}
                  className="input"
                  value={role.mcpText}
                  onChange={(e) => updateRole(role.key, { mcpText: e.target.value })}
                  placeholder="用逗号分隔，例如：filesystem, github"
                />
              </div>
              <div className="field field-full">
                <label htmlFor={`${role.key}-knowledge`}>岗位知识</label>
                <textarea
                  id={`${role.key}-knowledge`}
                  className="textarea"
                  rows={2}
                  value={role.knowledge}
                  onChange={(e) => updateRole(role.key, { knowledge: e.target.value })}
                  placeholder="该岗位长期有效的方法、规范或检查清单（可选）"
                />
              </div>
            </div>
          </div>
        ) : null}
      </div>
    );
  }
}

function splitListText(text: string): string[] {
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
