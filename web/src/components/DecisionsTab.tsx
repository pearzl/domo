import { useMemo } from 'react';
import type { Decision } from '../types';
import { DecisionCard } from './DecisionCard';
import { EmptyState } from './ui';
import { sortByTimeDesc } from '../util';

export interface DecisionsTabProps {
  projectId: string;
  decisions: Decision[];
  onRefetch: () => void | Promise<void>;
}

export function DecisionsTab({ projectId, decisions, onRefetch }: DecisionsTabProps) {
  const { open, resolved } = useMemo(() => {
    const openList = sortByTimeDesc(
      decisions.filter((d) => d.status !== 'resolved'),
      (d) => d.created_at,
    );
    const resolvedList = sortByTimeDesc(
      decisions.filter((d) => d.status === 'resolved'),
      (d) => d.resolved_at || d.created_at,
    );
    return { open: openList, resolved: resolvedList };
  }, [decisions]);

  if (decisions.length === 0) {
    return (
      <div className="tab-body decisions-tab">
        <EmptyState
          icon="zap"
          title="暂时没有需要你拍板的事项"
          hint="当团队遇到需要你确认的方案、范围变化或风险时，助理会在这里和对话中同时发出决策卡片。"
        />
      </div>
    );
  }

  return (
    <div className="tab-body decisions-tab">
      <div className="decisions-summary">
        <span className={`summary-pill ${open.length > 0 ? 'is-warn' : ''}`}>
          <span className="status-dot" />
          待你决定 <strong>{open.length}</strong>
        </span>
        <span className="summary-pill">
          <span className="status-dot" />
          已决定 <strong>{resolved.length}</strong>
        </span>
      </div>

      {open.length > 0 ? (
        <section className="decision-group">
          <div className="plan-group-head">
            <span className="plan-group-dot tone-warn" />
            <span className="plan-group-title">等待你拍板</span>
            <span className="plan-group-count">{open.length}</span>
          </div>
          <div className="decision-list">
            {open.map((d) => (
              <DecisionCard key={d.id} decision={d} projectId={projectId} onResolved={onRefetch} />
            ))}
          </div>
        </section>
      ) : (
        <div className="decision-all-clear">
          <span className="decision-all-clear-icon">
            <span className="status-dot" />
          </span>
          所有决策都已处理，团队会按你的结论继续推进。
        </div>
      )}

      {resolved.length > 0 ? (
        <section className="decision-group">
          <div className="plan-group-head">
            <span className="plan-group-dot tone-ok" />
            <span className="plan-group-title">已决定</span>
            <span className="plan-group-count">{resolved.length}</span>
          </div>
          <div className="decision-list">
            {resolved.map((d) => (
              <DecisionCard key={d.id} decision={d} projectId={projectId} onResolved={onRefetch} />
            ))}
          </div>
        </section>
      ) : null}
    </div>
  );
}
