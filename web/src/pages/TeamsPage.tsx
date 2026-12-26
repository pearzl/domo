import { useCallback, useEffect, useState } from 'react';
import type { TeamRole, TeamWithRoles } from '../types';
import { api, errorMessage } from '../api';
import { useToast } from '../components/Toast';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { Icon } from '../components/Icon';
import {
  Avatar,
  Chip,
  EmptyState,
  ErrorBanner,
  LoadingBlock,
  PageHeader,
  Spinner,
} from '../components/ui';
import { cx, formatDateTime, navigate, relativeTime } from '../util';

function sortRoles(roles?: TeamRole[]): TeamRole[] {
  return [...(roles || [])].sort((a, b) => {
    const aa = a.kind === 'assistant' ? 0 : 1;
    const bb = b.kind === 'assistant' ? 0 : 1;
    if (aa !== bb) return aa - bb;
    return (a.sort_order ?? 0) - (b.sort_order ?? 0);
  });
}

export function TeamsPage() {
  const toast = useToast();
  const [teams, setTeams] = useState<TeamWithRoles[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [duplicating, setDuplicating] = useState<string | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<TeamWithRoles | null>(null);

  const load = useCallback(async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const res = await api.get<{ teams?: TeamWithRoles[] }>('/api/teams');
      setTeams(Array.isArray(res?.teams) ? res.teams : []);
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      if (!silent) setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const duplicate = async (team: TeamWithRoles) => {
    if (duplicating) return;
    setDuplicating(team.id);
    try {
      const res = await api.post<{ team?: { name?: string } }>(`/teams/${encodeURIComponent(team.id)}/duplicate`);
      toast(`已复制团队${res?.team?.name ? `：${res.team.name}` : ''}`);
      await load(true);
    } catch (e) {
      toast(errorMessage(e), 'error');
    } finally {
      setDuplicating(null);
    }
  };

  return (
    <div className="page teams-page">
      <PageHeader
        eyebrow="配置资产"
        title="团队与角色"
        subtitle="团队由一名团队助理与若干角色组成，可带协作约定与共享知识。团队可以复制、版本化，并复用到不同项目。"
        actions={
          <>
            <button type="button" className="btn btn-secondary" onClick={() => void load()} title="刷新团队列表">
              <Icon name="refresh" size={15} /> 刷新
            </button>
            <button type="button" className="btn btn-primary" onClick={() => navigate('/teams/new')}>
              <Icon name="plus" size={16} /> 新建团队
            </button>
          </>
        }
      />

      {error ? (
        <div className="page-error">
          <ErrorBanner message={error} onRetry={() => void load()} />
        </div>
      ) : null}

      {loading ? (
        <LoadingBlock label="正在加载团队…" />
      ) : teams.length === 0 && !error ? (
        <div className="empty-panel card">
          <EmptyState
            icon="users"
            title="还没有团队"
            hint="组建你的第一支 AI 团队：先配置团队助理，再按需添加产品、设计、研发、测试等角色，或者让 AI 根据你的描述给出配置建议。"
            action={
              <button type="button" className="btn btn-primary" onClick={() => navigate('/teams/new')}>
                <Icon name="plus" size={16} /> 新建团队
              </button>
            }
          />
        </div>
      ) : (
        <div className="team-grid">
          {teams.map((team) => {
            const roles = sortRoles(team.roles);
            const assistant = roles.find((r) => r.kind === 'assistant');
            const others = roles.filter((r) => r.kind !== 'assistant');
            const preview = roles.slice(0, 5);
            const isDuplicating = duplicating === team.id;
            return (
              <article key={team.id} className="team-card card">
                <div className="team-card-head">
                  <div className="team-mark" aria-hidden="true">
                    <Icon name="users" size={20} />
                  </div>
                  <div className="team-card-title-wrap">
                    <h3 className="team-card-title">{team.name || '未命名团队'}</h3>
                    <div className="team-card-sub">
                      <Chip tone="primary">v{team.revision}</Chip>
                      <span>
                        {assistant ? '1 名团队助理' : '缺少团队助理'} · {others.length} 个角色
                      </span>
                    </div>
                  </div>
                  <span className="team-card-projects" title="正在使用该团队的项目数量">
                    <Icon name="folder" size={13} />
                    {team.project_count ?? 0} 个项目使用
                  </span>
                </div>

                <p className={cx('team-card-desc', !team.description && 'is-empty')}>
                  {team.description || '这个团队还没有填写描述。'}
                </p>

                <div className="team-role-preview">
                  {preview.map((r) => (
                    <span key={r.id || r.role_key || r.name} className={cx('role-pill', r.kind === 'assistant' && 'is-assistant')}>
                      <Avatar name={r.name || r.title} size={18} assistant={r.kind === 'assistant'} />
                      <span>{r.name || r.role_key || '未命名角色'}</span>
                    </span>
                  ))}
                  {roles.length > preview.length ? <span className="role-pill-more">+{roles.length - preview.length}</span> : null}
                  {roles.length === 0 ? <span className="muted small">尚未配置任何角色</span> : null}
                </div>

                <div className="team-card-foot">
                  <span className="team-updated" title={formatDateTime(team.updated_at)}>
                    更新于 {relativeTime(team.updated_at)}
                  </span>
                  <div className="team-card-actions">
                    <button
                      type="button"
                      className="btn btn-primary btn-sm"
                      onClick={() => navigate(`/teams/${team.id}`)}
                    >
                      <Icon name="edit" size={14} /> 编辑
                    </button>
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      onClick={() => void duplicate(team)}
                      disabled={isDuplicating}
                      title="复制为一支新团队"
                    >
                      {isDuplicating ? <Spinner size={13} /> : <Icon name="copy" size={14} />} 复制
                    </button>
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm btn-ghost-danger"
                      onClick={() => setDeleteTarget(team)}
                      title="删除团队"
                    >
                      <Icon name="trash" size={14} /> 删除
                    </button>
                  </div>
                </div>
              </article>
            );
          })}
        </div>
      )}

      {deleteTarget ? (
        <ConfirmDialog
          title={`删除团队「${deleteTarget.name}」？`}
          confirmLabel="确认删除"
          danger
          onClose={() => setDeleteTarget(null)}
          onConfirm={async () => {
            await api.del(`/teams/${encodeURIComponent(deleteTarget.id)}`);
            toast(`已删除团队「${deleteTarget.name}」`);
            setDeleteTarget(null);
            await load(true);
          }}
        >
          <p>删除后该团队及其全部版本历史将无法恢复。</p>
          <p className="muted">
            该项目前被 {deleteTarget.project_count ?? 0} 个项目引用。如果仍有项目在使用它，删除会被服务端拒绝，已创建的项目不会受影响。
          </p>
        </ConfirmDialog>
      ) : null}
    </div>
  );
}
