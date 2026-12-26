import { useEffect, useMemo, useState } from 'react';
import type { Decision } from '../types';
import { api } from '../api';
import { useToast } from './Toast';
import { ConfirmDialog } from './ConfirmDialog';
import { Icon } from './Icon';
import { Spinner } from './ui';
import { formatClock, formatDateTime, relativeTime } from '../util';

export interface NormOption {
  label: string;
  impact: string;
}

/** 宽容地把 options 规范化为 {label, impact} 数组（可能是字符串数组或对象数组） */
export function normalizeOptions(options: unknown): NormOption[] {
  if (!Array.isArray(options)) return [];
  const out: NormOption[] = [];
  for (const raw of options) {
    if (raw == null) continue;
    if (typeof raw === 'string' || typeof raw === 'number' || typeof raw === 'boolean') {
      out.push({ label: String(raw), impact: '' });
    } else if (typeof raw === 'object') {
      const rec = raw as Record<string, unknown>;
      const label = rec.label ?? rec.title ?? rec.text ?? rec.name ?? rec.option ?? rec.value;
      const impact = rec.impact ?? rec.description ?? rec.effect ?? rec.detail ?? rec.consequence;
      if (label != null) {
        out.push({ label: String(label), impact: impact != null ? String(impact) : '' });
      } else {
        out.push({ label: JSON.stringify(rec), impact: '' });
      }
    }
  }
  return out;
}

export function resolvedLabel(decision: Decision, options: NormOption[]): string {
  if (decision.chosen_label) return decision.chosen_label;
  const chosen = decision.chosen_option;
  if (typeof chosen === 'number') {
    return options[chosen]?.label ?? String(chosen);
  }
  if (typeof chosen === 'string' && chosen !== '') {
    const asIdx = Number(chosen);
    if (Number.isInteger(asIdx) && options[asIdx]) return options[asIdx].label;
    const match = options.find((o) => o.label === chosen);
    return match ? match.label : chosen;
  }
  return '';
}

export interface DecisionCardProps {
  decision: Decision;
  projectId: string;
  onResolved: () => void | Promise<void>;
  compact?: boolean;
}

export function DecisionCard({ decision, projectId, onResolved, compact }: DecisionCardProps) {
  const toast = useToast();
  const options = useMemo(() => normalizeOptions(decision.options), [decision.options]);
  const [selected, setSelected] = useState<number | null>(null);
  const [text, setText] = useState('');
  const [pending, setPending] = useState<'submit' | null>(null);
  const [confirming, setConfirming] = useState<{
    optionIndex: number | null;
    optionLabel: string;
    response: string;
  } | null>(null);

  useEffect(() => {
    setSelected(null);
    setText('');
    setPending(null);
    setConfirming(null);
  }, [decision.id]);

  const isApproval = decision.kind === 'approval';
  const kindLabel = isApproval ? '审批请求' : '决策请求';
  const open = decision.status !== 'resolved';

  useEffect(() => {
    if (!open) setConfirming(null);
  }, [open]);

  const trimmedText = text.trim();
  const canSubmit = open && (selected !== null || trimmedText.length > 0);

  const openConfirm = () => {
    if (pending || !canSubmit) return;
    setConfirming({
      optionIndex: selected,
      optionLabel: selected !== null ? options[selected]?.label ?? `选项 ${selected + 1}` : '',
      response: trimmedText,
    });
  };

  const submitResolved = async (payload: { optionIndex: number | null; optionLabel: string; response: string }) => {
    if (pending) return;
    setPending('submit');
    try {
      const body: Record<string, unknown> = {};
      if (payload.optionIndex !== null) body.option_index = payload.optionIndex;
      if (payload.response) body.response = payload.response;
      await api.post(
        `/projects/${encodeURIComponent(projectId)}/decisions/${encodeURIComponent(decision.id)}/resolve`,
        body,
      );
      if (payload.optionIndex !== null && payload.response) {
        toast('已提交你的决定与补充说明');
      } else if (payload.optionIndex !== null) {
        toast('已提交你的决定');
      } else {
        toast('已回复团队');
      }
      setConfirming(null);
      await onResolved();
    } finally {
      setPending(null);
    }
  };

  return (
    <div
      className={`decision-card ${open ? 'is-open' : 'is-resolved'} ${compact ? 'is-compact' : ''} ${
        isApproval ? 'is-approval' : ''
      }`}
    >
      <div className="decision-head">
        <div className="decision-head-left">
          <span className={`decision-icon ${open ? 'tone-warn' : 'tone-ok'}`}>
            <Icon name={isApproval ? 'shield' : 'zap'} size={16} />
          </span>
          <span className="decision-kind">{kindLabel}</span>
          {decision.created_by_name ? <span className="decision-by">由 {decision.created_by_name} 发起</span> : null}
        </div>
        <span className={`chip ${open ? 'chip-warn' : 'chip-ok'}`} title={formatDateTime(decision.created_at)}>
          {open ? '等待你拍板' : '已决定'}
        </span>
      </div>

      <h4 className="decision-title">{decision.title}</h4>

      {decision.background ? (
        <div className="decision-section">
          <div className="decision-label">背景</div>
          <div className="decision-background">{decision.background}</div>
        </div>
      ) : null}

      {options.length > 0 ? (
        <div className="decision-section">
          <div className="decision-label">{open ? '请选择一个方案' : '选项'}</div>
          <div className="decision-options" role={open ? 'radiogroup' : undefined} aria-label="决策选项">
            {options.map((opt, idx) => {
              const isSelected = selected === idx;
              const isChosen =
                !open &&
                (decision.chosen_option === idx ||
                  (typeof decision.chosen_option !== 'number' &&
                    (decision.chosen_option === opt.label ||
                      (decision.chosen_label || '') === opt.label)));
              if (open) {
                return (
                  <button
                    key={idx}
                    type="button"
                    role="radio"
                    aria-checked={isSelected}
                    className={`decision-option ${isSelected ? 'is-selected' : ''}`}
                    onClick={() => setSelected(isSelected ? null : idx)}
                    disabled={pending !== null}
                  >
                    <span className="option-radio" aria-hidden="true">
                      {isSelected ? <span className="option-radio-dot" /> : null}
                    </span>
                    <span className="option-content">
                      <span className="option-label">{opt.label}</span>
                      {opt.impact ? <span className="option-impact">{opt.impact}</span> : null}
                    </span>
                  </button>
                );
              }
              return (
                <div key={idx} className={`decision-option is-static ${isChosen ? 'is-chosen' : ''}`}>
                  <span className="option-radio" aria-hidden="true">
                    {isChosen ? <Icon name="check" size={12} strokeWidth={2.6} /> : null}
                  </span>
                  <span className="option-content">
                    <span className="option-label">{opt.label}</span>
                    {opt.impact ? <span className="option-impact">{opt.impact}</span> : null}
                  </span>
                </div>
              );
            })}
          </div>
        </div>
      ) : null}

      {decision.recommendation ? (
        <div className="decision-recommendation">
          <Icon name="lightbulb" size={15} />
          <div>
            <span className="rec-label">团队建议：</span>
            {decision.recommendation}
          </div>
        </div>
      ) : null}

      {open ? (
        <div className="decision-controls">
          {options.length > 0 ? (
            <div className="decision-action-hint">
              {selected === null
                ? '请选择一个方案（可在下方补充说明），或直接在下方输入文字回复'
                : `已选择：${options[selected]?.label ?? ''}${trimmedText ? ' · 已填写补充说明' : ''}`}
            </div>
          ) : null}
          <div className="decision-response">
            <textarea
              className="textarea"
              rows={2}
              placeholder={
                selected !== null
                  ? '补充说明（可选）：会与上方所选方案一并提交…'
                  : '也可以直接输入文字回复：补充约束、提出新方案，或告诉团队你希望怎么处理…'
              }
              value={text}
              onChange={(e) => setText(e.target.value)}
              disabled={pending !== null}
              aria-label="决策补充说明或文字回复"
            />
            <button
              type="button"
              className="btn btn-primary"
              disabled={!canSubmit || pending !== null}
              onClick={openConfirm}
            >
              {pending === 'submit' ? (
                <Spinner size={14} />
              ) : (
                <Icon name={selected !== null ? 'check' : 'message'} size={15} />
              )}
              {selected !== null ? '提交决定' : '发送回复'}
            </button>
          </div>
        </div>
      ) : (
        <div className="decision-resolved">
          <div className="decision-resolved-row">
            <span className="resolved-icon">
              <Icon name="check-circle" size={17} />
            </span>
            <div>
              <div className="resolved-label">
                你的决定：<strong>{resolvedLabel(decision, options) || '已回复'}</strong>
              </div>
              {decision.user_response ? <div className="resolved-response">{decision.user_response}</div> : null}
              <div className="resolved-time" title={formatDateTime(decision.resolved_at)}>
                {decision.resolved_at
                  ? `${formatDateTime(decision.resolved_at)} · ${relativeTime(decision.resolved_at)} 决定`
                  : '已处理'}
              </div>
            </div>
          </div>
        </div>
      )}

      {!compact ? (
        <div className="decision-foot">
          <span title={formatDateTime(decision.created_at)}>发起于 {formatClock(decision.created_at)}</span>
        </div>
      ) : null}

      {confirming ? (
        <ConfirmDialog
          title={`确认提交${kindLabel}结果`}
          confirmLabel="确认提交"
          onClose={() => {
            if (pending === null) setConfirming(null);
          }}
          onConfirm={() => submitResolved(confirming)}
        >
          <div className="decision-confirm-summary">
            {confirming.optionIndex !== null ? (
              <div className="decision-confirm-block">
                <span className="decision-label">你的选择</span>
                <div className="decision-confirm-choice">
                  <Icon name="check-circle" size={15} />
                  <strong>{confirming.optionLabel}</strong>
                </div>
              </div>
            ) : null}
            {confirming.response ? (
              <div className="decision-confirm-block">
                <span className="decision-label">
                  {confirming.optionIndex !== null ? '补充说明' : '回复内容'}
                </span>
                <div className="decision-confirm-text">{confirming.response}</div>
              </div>
            ) : null}
            <div className="muted small">提交后作为本次{kindLabel}的结论同步给团队，不可再次修改。</div>
          </div>
        </ConfirmDialog>
      ) : null}
    </div>
  );
}
