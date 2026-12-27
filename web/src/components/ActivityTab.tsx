import { useMemo, useState } from 'react';
import type { EventItem, ProjectCard, UsageSummary } from '../types';
import { useToast } from './Toast';
import { EmptyState } from './ui';
import { Icon } from './Icon';
import {
  matchesEventFilter,
  presentEvent,
  type EventFilter,
} from '../eventPresentation';
import {
  copyText,
  cx,
  formatDateTime,
  formatMoney,
  formatTokens,
  relativeTime,
  sortByTimeDesc,
} from '../util';

export interface ActivityTabProps {
  project: ProjectCard;
  usage: UsageSummary;
  events: EventItem[];
  hasMore?: boolean;
  loadingMore?: boolean;
  onLoadMore?: () => void | Promise<void>;
}

const FILTERS: Array<{ key: EventFilter; label: string }> = [
  { key: 'all', label: '全部' },
  { key: 'attention', label: '仅需我关注' },
  { key: 'abnormal', label: '仅异常' },
];

export function ActivityTab({
  project,
  usage,
  events,
  hasMore = false,
  loadingMore = false,
  onLoadMore,
}: ActivityTabProps) {
  const toast = useToast();
  const [copiedPath, setCopiedPath] = useState(false);
  const [filter, setFilter] = useState<EventFilter>('all');

  const sortedEvents = useMemo(() => sortByTimeDesc(events, (e) => e.created_at), [events]);
  const presentedEvents = useMemo(
    () => sortedEvents.map((event) => ({ event, presentation: presentEvent(event) })),
    [sortedEvents],
  );
  const filterCounts = useMemo(
    () => ({
      all: presentedEvents.length,
      attention: presentedEvents.filter(({ presentation }) => matchesEventFilter(presentation, 'attention')).length,
      abnormal: presentedEvents.filter(({ presentation }) => matchesEventFilter(presentation, 'abnormal')).length,
    }),
    [presentedEvents],
  );
  const filteredEvents = useMemo(
    () => presentedEvents.filter(({ presentation }) => matchesEventFilter(presentation, filter)),
    [presentedEvents, filter],
  );
  const byMember = Array.isArray(usage.by_member) ? usage.by_member : [];

  const copyPath = async () => {
    if (!project.workspace_path) return;
    const ok = await copyText(project.workspace_path);
    if (ok) {
      setCopiedPath(true);
      toast('已复制工作区路径');
      window.setTimeout(() => setCopiedPath(false), 1800);
    } else {
      toast('复制失败，请手动选择路径复制', 'error');
    }
  };

  return (
    <div className="tab-body activity-tab">
      {/* 用量概览 */}
      <section className="activity-section">
        <div className="activity-section-head">
          <h4 className="activity-section-title">
            <Icon name="dollar" size={15} /> 用量与花费
          </h4>
          <span className="muted small">累计消耗</span>
        </div>
        <div className="usage-stats">
          <div className="usage-stat">
            <div className="usage-stat-label">总花费</div>
            <div className="usage-stat-value">{formatMoney(usage.total_cost_usd)}</div>
            <div className="usage-stat-sub">
              {project.budget_limit_usd && project.budget_limit_usd > 0
                ? `预算上限 ${formatMoney(project.budget_limit_usd)}`
                : '未设置预算上限'}
            </div>
          </div>
          <div className="usage-stat">
            <div className="usage-stat-label">输入 Tokens</div>
            <div className="usage-stat-value">{formatTokens(usage.total_input_tokens)}</div>
            <div className="usage-stat-sub">上下文与提示词</div>
          </div>
          <div className="usage-stat">
            <div className="usage-stat-label">输出 Tokens</div>
            <div className="usage-stat-value">{formatTokens(usage.total_output_tokens)}</div>
            <div className="usage-stat-sub">模型生成内容</div>
          </div>
        </div>

        {byMember.length > 0 ? (
          <div className="table-wrap">
            <table className="data-table usage-table">
              <thead>
                <tr>
                  <th>成员</th>
                  <th className="num">输入 Tokens</th>
                  <th className="num">输出 Tokens</th>
                  <th className="num">花费</th>
                </tr>
              </thead>
              <tbody>
                {byMember.map((row, i) => (
                  <tr key={`${row.member_name}-${i}`}>
                    <td>
                      <span className="usage-member">
                        <Icon name="user" size={12} />
                        {row.member_name || '未知成员'}
                      </span>
                    </td>
                    <td className="num">{formatTokens(row.input_tokens)}</td>
                    <td className="num">{formatTokens(row.output_tokens)}</td>
                    <td className="num">{formatMoney(row.cost_usd)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <div className="muted small">暂无成员用量明细，团队开始工作后会在这里展示。</div>
        )}
      </section>

      {/* 工作区 */}
      <section className="activity-section">
        <div className="activity-section-head">
          <h4 className="activity-section-title">
            <Icon name="folder" size={15} /> 工作区
          </h4>
        </div>

        <div className="workspace-path-row">
          <span className="workspace-path-label">工作区</span>
          <code className="workspace-path" title={project.workspace_path || ''}>
            {project.workspace_path || '（未设置工作区路径）'}
          </code>
          {project.workspace_path ? (
            <button
              type="button"
              className="icon-btn icon-btn-sm"
              onClick={() => void copyPath()}
              title="复制工作区路径"
            >
              <Icon name={copiedPath ? 'check' : 'copy'} size={14} />
            </button>
          ) : null}
        </div>
      </section>

      {/* 活动时间线 */}
      <section className="activity-section">
        <div className="activity-section-head">
          <h4 className="activity-section-title">
            <Icon name="activity" size={15} /> 活动记录
          </h4>
          <span className="muted small">共 {sortedEvents.length} 条 · 最新在前</span>
        </div>
        <div className="activity-filters" role="group" aria-label="活动记录筛选">
          {FILTERS.map((item) => (
            <button
              key={item.key}
              type="button"
              className={cx('activity-filter', filter === item.key && 'is-active')}
              aria-pressed={filter === item.key}
              onClick={() => setFilter(item.key)}
            >
              {item.label} {filterCounts[item.key]}
            </button>
          ))}
        </div>
        {sortedEvents.length === 0 ? (
          <EmptyState
            compact
            icon="activity"
            title="还没有活动记录"
            hint="团队开始工作后，消息、工具调用、文件变更与决策都会记录在这里。"
          />
        ) : filteredEvents.length === 0 ? (
          <div className="activity-filter-empty">当前筛选下暂无活动记录。</div>
        ) : (
          <ol className="timeline">
            {filteredEvents.map(({ event: ev, presentation }) => (
              <li
                key={ev.id}
                className={cx(
                  'timeline-item',
                  presentation.needsAttention && 'is-attention',
                  presentation.isAbnormal && 'is-abnormal',
                )}
              >
                <span className={`timeline-dot tone-${presentation.tone}`} />
                <div className="timeline-content">
                  <div className="timeline-summary">{presentation.title}</div>
                  <div className="timeline-meta">
                    {ev.member_name ? <span className="timeline-member">{ev.member_name}</span> : null}
                    <span className="timeline-time" title={formatDateTime(ev.created_at)}>
                      {relativeTime(ev.created_at)}
                    </span>
                    {presentation.rawType ? (
                      <span className="timeline-event-type" title="事件类型（内部标识）">
                        {presentation.rawType}
                      </span>
                    ) : null}
                  </div>
                </div>
              </li>
            ))}
          </ol>
        )}
        {hasMore && onLoadMore ? (
          <div className="activity-load-more">
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              disabled={loadingMore}
              onClick={() => void onLoadMore()}
            >
              {loadingMore ? '正在加载…' : '加载更早活动'}
            </button>
          </div>
        ) : null}
      </section>
    </div>
  );
}
