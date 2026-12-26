import type { Memory } from '../types';
import { memoryBudgetStats } from '../memoryGovernance';
import { cx } from '../util';

export function MemoryBudgetBar({ scope, memories }: { scope: string; memories: Memory[] }) {
  const stats = memoryBudgetStats(scope, memories);
  const pct = Math.min(100, Math.max(stats.countPct, stats.charPct) * 100);
  const className = cx(
    'memory-budget',
    (stats.level === 'warning' || stats.level === 'full') && 'is-warning',
    stats.level === 'exceeded' && 'is-over',
  );
  return (
    <div className={className} role="status" aria-live="polite">
      <div className="memory-budget-head">
        <span className="memory-budget-title">记忆预算</span>
        <span className="memory-budget-count">
          {stats.activeCount}/{stats.maxCount} 条 · {stats.activeChars}/{stats.maxChars} 字
        </span>
      </div>
      <div className="memory-budget-track" aria-hidden="true">
        <div className="memory-budget-fill" style={{ width: `${pct}%` }} />
      </div>
      {stats.note ? <div className="memory-budget-note">{stats.note}</div> : null}
    </div>
  );
}
