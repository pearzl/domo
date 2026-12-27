import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { api, ApiError, errorMessage } from '../api';
import {
  agentDefaultModel,
  agentUnavailableReason,
  domoAgentName,
  domoAgentSummaryLine,
  domoEffectiveStaleModel,
  domoModelLabel,
  domoSourceLabel,
  normalizeAgentModels,
  trimEndPunctuation,
} from '../domoConfig';
import type { DomoConfigAgent, DomoConfigResponse, DomoEffectiveConfig } from '../types';
import { cx, navigate } from '../util';
import { Icon } from './Icon';
import { Modal } from './Modal';
import { useToast } from './Toast';
import { ErrorBanner, LoadingBlock, Spinner } from './ui';

export interface DomoConfigModalProps {
  onClose: () => void;
  /** 保存/恢复默认成功后回调（服务端返回的最新配置），用于页头/填写区即时刷新 */
  onSaved: (config: DomoConfigResponse) => void;
  /** 关闭后优先归还焦点的元素（入口按钮） */
  returnFocusTo?: HTMLElement | null;
}

interface Draft {
  agentId: string;
  /** null 表示「请选择模型」未选择占位（失效模型场景），空字符串表示跟随 Agent 默认 */
  model: string | null;
}

function draftFromConfig(res: DomoConfigResponse): { draft: Draft; staleSavedModel: string } {
  const saved = res.saved;
  if (saved) {
    const agent = res.agents.find((item) => item.id === saved.agent_profile_id);
    if (agent && agent.status === 'ok') {
      const models = normalizeAgentModels(agent);
      const savedModel = (saved.model || '').trim();
      if (!savedModel) {
        return { draft: { agentId: agent.id, model: '' }, staleSavedModel: '' };
      }
      if (models.length > 0 && !models.includes(savedModel)) {
        // 已保存的显式模型不在当前可用列表：不静默改成默认，显示未选择占位并要求重选
        return { draft: { agentId: agent.id, model: null }, staleSavedModel: savedModel };
      }
      if (models.length === 0) {
        // 未上报模型清单的 Agent 仅提供「跟随 Agent 默认」
        return { draft: { agentId: agent.id, model: '' }, staleSavedModel: '' };
      }
      return { draft: { agentId: agent.id, model: savedModel }, staleSavedModel: '' };
    }
    // 已保存的 Agent 被删除或不可用：不强行选中禁用项，要求重新选择可用 Agent
    return { draft: { agentId: '', model: '' }, staleSavedModel: '' };
  }
  const eff = res.effective;
  const defaultAgentId =
    eff.state === 'ok' && eff.agent && eff.agent.status === 'ok' ? eff.agent.id : '';
  return { draft: { agentId: defaultAgentId, model: '' }, staleSavedModel: '' };
}

function currentUnavailableTitle(eff: DomoEffectiveConfig, staleModel: string): string {
  if (eff.state === 'agent_unavailable') return '当前配置不可用：Agent 不可用';
  if (eff.state === 'model_unavailable') {
    const model = staleModel || (eff.saved_model || '').trim() || (eff.model || '').trim() || '未知模型';
    return `当前配置不可用：模型「${model}」`;
  }
  if (eff.state === 'no_agent') return '当前配置不可用：无可用 Agent';
  return '当前配置不可用';
}

function currentUnavailableReason(eff: DomoEffectiveConfig, staleModel: string): string {
  const reason = (eff.reason || '').trim();
  if (reason) return `原因：${reason}`;
  if (eff.state === 'model_unavailable') {
    return `原因：模型「${staleModel || (eff.saved_model || '').trim()}」不在 Agent 当前可用模型列表中`;
  }
  if (eff.state === 'no_agent') return '原因：尚未接入任何可用 Agent';
  return '原因：当前生效配置不可用';
}

/** 全局个人助理 Domo 的 Agent 与模型配置弹层（每次打开重新拉取 /api/domo/config） */
export function DomoConfigModal({ onClose, onSaved, returnFocusTo }: DomoConfigModalProps) {
  const toast = useToast();
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [data, setData] = useState<DomoConfigResponse | null>(null);
  const [draft, setDraft] = useState<Draft>({ agentId: '', model: '' });
  const [initialDraft, setInitialDraft] = useState<Draft>({ agentId: '', model: '' });
  const [staleSavedModel, setStaleSavedModel] = useState('');
  const [invalidSelectedModel, setInvalidSelectedModel] = useState('');
  const [busy, setBusy] = useState<'save' | 'reset' | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [retryAction, setRetryAction] = useState<'save' | 'reset' | null>(null);
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const [confirmIntent, setConfirmIntent] = useState<'close' | 'agents'>('close');
  const errorRef = useRef<HTMLDivElement>(null);
  const mountedRef = useRef(true);
  const seqRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const applyLoaded = useCallback((res: DomoConfigResponse) => {
    setData(res);
    const next = draftFromConfig(res);
    setDraft(next.draft);
    setInitialDraft(next.draft);
    setStaleSavedModel(next.staleSavedModel);
    setInvalidSelectedModel('');
    setSaveError(null);
    setRetryAction(null);
    setLoadError(null);
  }, []);

  const load = useCallback(async () => {
    const seq = ++seqRef.current;
    setLoading(true);
    setLoadError(null);
    try {
      const res = await api.get<DomoConfigResponse>('/api/domo/config');
      if (!mountedRef.current || seq !== seqRef.current) return;
      applyLoaded(res);
    } catch (e) {
      if (!mountedRef.current || seq !== seqRef.current) return;
      setLoadError(errorMessage(e));
    } finally {
      if (mountedRef.current && seq === seqRef.current) setLoading(false);
    }
  }, [applyLoaded]);

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    if (saveError) errorRef.current?.scrollIntoView({ block: 'nearest' });
  }, [saveError]);

  const agents = useMemo<DomoConfigAgent[]>(
    () => (Array.isArray(data?.agents) ? data!.agents : []),
    [data],
  );
  const eff = data?.effective || null;
  const saved = data?.saved || null;
  const okAgents = useMemo(() => agents.filter((a) => a.status === 'ok'), [agents]);
  const badAgents = useMemo(() => agents.filter((a) => a.status !== 'ok'), [agents]);
  const foundAgent = draft.agentId ? agents.find((a) => a.id === draft.agentId) || null : null;
  const chosenAgent = foundAgent && foundAgent.status === 'ok' ? foundAgent : null;
  const chosenModels = normalizeAgentModels(chosenAgent);
  const validAgent = !!chosenAgent;
  const validModel =
    !!chosenAgent && draft.model !== null && (draft.model === '' || chosenModels.includes(draft.model));
  const dirty = draft.agentId !== initialDraft.agentId || draft.model !== initialDraft.model;
  const canSave =
    !!data && !loading && !loadError && !busy && dirty && validAgent && validModel;

  let saveDisabledReason = '';
  if (loading || !data) saveDisabledReason = '正在读取配置…';
  else if (loadError) saveDisabledReason = '请先重试读取配置';
  else if (!dirty) saveDisabledReason = '当前没有需要保存的修改';
  else if (!validAgent) saveDisabledReason = okAgents.length === 0 ? '还没有可用的 Agent' : '请先选择可用的 Agent';
  else if (!validModel) saveDisabledReason = '请先重新选择模型';
  else if (busy) saveDisabledReason = busy === 'save' ? '正在保存…' : '正在恢复默认设置…';

  const attemptClose = () => {
    if (busy) return;
    if (dirty) {
      setConfirmIntent('close');
      setConfirmDiscard(true);
      return;
    }
    onClose();
  };

  const discardAndClose = () => {
    setConfirmDiscard(false);
    if (confirmIntent === 'agents') {
      onClose();
      navigate('/agents');
      return;
    }
    onClose();
  };

  const handleAgentsLink = () => {
    if (busy) return;
    if (dirty) {
      setConfirmIntent('agents');
      setConfirmDiscard(true);
      return;
    }
    onClose();
    navigate('/agents');
  };

  const changeAgent = (value: string) => {
    if (busy) return;
    setDraft({ agentId: value, model: '' });
    setStaleSavedModel('');
    setInvalidSelectedModel('');
    setSaveError(null);
    setRetryAction(null);
  };

  const changeModel = (value: string) => {
    if (busy) return;
    setDraft((prev) => ({ ...prev, model: value }));
    setStaleSavedModel('');
    setInvalidSelectedModel('');
    setSaveError(null);
    setRetryAction(null);
  };

  const refreshAfterConcurrentError = async (message: string) => {
    try {
      const fresh = await api.get<DomoConfigResponse>('/api/domo/config');
      if (!mountedRef.current) return;
      setData(fresh);
      const selected = fresh.agents.find((a) => a.id === draft.agentId);
      if (!selected || selected.status !== 'ok') {
        setDraft({ agentId: '', model: '' });
        setStaleSavedModel('');
        setInvalidSelectedModel('');
      } else {
        const models = normalizeAgentModels(selected);
        if (draft.model && draft.model !== '' && !models.includes(draft.model)) {
          setInvalidSelectedModel(draft.model);
          setDraft((prev) => ({ ...prev, model: null }));
        } else {
          setDraft((prev) => ({ ...prev }));
        }
      }
      setSaveError(
        `保存失败：${trimEndPunctuation(message)}。已刷新 Agent 当前状态，请重新选择后再保存。`,
      );
      setRetryAction('save');
    } catch {
      if (!mountedRef.current) return;
      setSaveError(`保存失败：${trimEndPunctuation(message)}。原配置仍然生效。`);
      setRetryAction('save');
    }
  };

  const doSave = async () => {
    if (busy) return;
    if (!data || !validAgent || !validModel || draft.model === null) return;
    setBusy('save');
    setSaveError(null);
    setRetryAction(null);
    const payload = { agent_profile_id: draft.agentId, model: draft.model };
    try {
      const res = await api.put<DomoConfigResponse>('/api/domo/config', payload);
      if (!mountedRef.current) return;
      const agentName = domoAgentName(res.effective) || chosenAgent?.name || '';
      const modelLabel = domoModelLabel(res.effective) || res.effective.model || 'Agent 默认';
      toast(`已保存，下一条消息起由「${agentName} · ${modelLabel}」响应`);
      onSaved(res);
      onClose();
    } catch (e) {
      if (!mountedRef.current) return;
      const message = errorMessage(e);
      const conflict = e instanceof ApiError && (e.status === 400 || e.status === 409);
      if (conflict) {
        await refreshAfterConcurrentError(message);
      } else {
        setSaveError(`保存失败：${trimEndPunctuation(message)}。原配置仍然生效。`);
        setRetryAction('save');
      }
      if (mountedRef.current) setBusy(null);
    }
  };

  const doReset = async () => {
    if (busy) return;
    setBusy('reset');
    setSaveError(null);
    setRetryAction(null);
    try {
      const res = await api.del<DomoConfigResponse>('/api/domo/config');
      if (!mountedRef.current) return;
      toast('已恢复默认设置（自动选择首个可用 Agent）');
      onSaved(res);
      onClose();
    } catch (e) {
      if (!mountedRef.current) return;
      setBusy(null);
      setSaveError(
        `恢复默认设置失败：${trimEndPunctuation(errorMessage(e))}。原配置仍然生效。`,
      );
      setRetryAction('reset');
    }
  };

  const retryFailedAction = () => {
    if (busy) return;
    if (retryAction === 'reset') void doReset();
    else if (retryAction === 'save' && canSave) void doSave();
  };

  const showRetry =
    retryAction === 'reset' || (retryAction === 'save' && validAgent && validModel && !busy);

  const staleModel = domoEffectiveStaleModel(data);

  let modalWarn = '';
  if (data && eff) {
    if (saved && eff.state === 'agent_unavailable') {
      if (eff.agent) {
        const detail = (eff.agent.status_message || '').trim() || '检测异常或尚未就绪';
        modalWarn = `当前绑定的 Agent「${eff.agent.name}」不可用：${detail}。请选择其他可用的 Agent 并保存。`;
      } else {
        modalWarn = `当前绑定的 Agent（${saved.agent_profile_id}）不可用：Agent 不存在或已被删除。请选择其他可用的 Agent 并保存。`;
      }
    } else if (saved && eff.state === 'model_unavailable') {
      const model = staleSavedModel || saved.model || '未知模型';
      modalWarn = `已保存的模型「${model}」不在该 Agent 当前可用模型列表中，请重新选择模型。`;
    } else if (eff.state === 'no_agent') {
      modalWarn =
        agents.length === 0
          ? '还没有可用的 Agent。请先到「Agent 接入」完成检测。'
          : '当前没有可用的 Agent（全部不可用）。请先到「Agent 接入」完成检测，或选择可用 Agent。';
    }
  }
  const modalNeedsAgentsLink =
    !!eff && (eff.state === 'no_agent' || (eff.state === 'agent_unavailable' && okAgents.length === 0));

  let agentInfoText = '';
  let agentInfoWarn = false;
  if (agents.length === 0) {
    agentInfoText = '还没有可用的 Agent，请先到「Agent 接入」完成检测。';
    agentInfoWarn = true;
  } else if (okAgents.length === 0) {
    agentInfoText = '当前没有可用的 Agent（全部不可用）。请先到「Agent 接入」完成检测，或选择可用 Agent。';
    agentInfoWarn = true;
  } else if (saved && eff?.state === 'agent_unavailable' && !draft.agentId) {
    agentInfoText = '请选择一个可用的 Agent；原绑定已不可用，未保存前不会生效。';
    agentInfoWarn = true;
  } else if (!chosenAgent) {
    agentInfoText = '请选择可用的 Agent；不可用或检测中的 Agent 不可选。';
  } else {
    agentInfoText = domoAgentSummaryLine(chosenAgent);
  }

  let modelInfoText = '';
  let modelInfoWarn = false;
  if (!chosenAgent) {
    modelInfoText = '需要先选择一个可用的 Agent，再选择模型。';
  } else if (draft.model === null) {
    modelInfoWarn = true;
    if (staleSavedModel) {
      modelInfoText = `已保存的模型「${staleSavedModel}」不在该 Agent 当前可用模型列表中，请重新选择模型。`;
    } else if (chosenModels.length === 0) {
      modelInfoText = `Agent「${chosenAgent.name}」当前未上报可用模型，请选择「跟随 Agent 默认」后保存。`;
    } else {
      modelInfoText = `模型「${invalidSelectedModel}」不在 Agent「${chosenAgent.name}」当前可用模型列表中，请重新选择模型。`;
    }
  } else if (chosenModels.length === 0) {
    const defaultModel = (chosenAgent.default_model || '').trim();
    modelInfoText = defaultModel
      ? `该 Agent 未上报可用模型，Domo 将沿用 Agent 默认模型「${defaultModel}」；可前往 Agent 接入重新检测。`
      : '该 Agent 暂未上报可用模型，Domo 将沿用 Agent 自身默认模型；可前往 Agent 接入重新检测。';
  } else if (draft.model === '') {
    modelInfoText = '跟随 Agent 默认时，Agent 接入页修改默认模型后 Domo 会自动跟随。';
  } else {
    modelInfoText = '将固定使用该模型；Agent 默认模型变化不会影响此选择。';
  }

  const resetButton = saved ? (
    <button
      type="button"
      className="btn btn-ghost btn-sm domo-config-reset"
      onClick={() => void doReset()}
      disabled={busy !== null || loading || !!loadError}
    >
      {busy === 'reset' ? <Spinner size={13} /> : null}
      {busy === 'reset' ? '正在恢复…' : '恢复默认设置'}
    </button>
  ) : null;

  const footer = (
    <>
      {resetButton}
      <span className="domo-config-save-hint">
        {!busy && data && !loading && !loadError && !canSave ? saveDisabledReason : ''}
      </span>
      <button
        type="button"
        className="btn btn-secondary"
        onClick={attemptClose}
        disabled={busy !== null}
      >
        取消
      </button>
      <button
        type="button"
        className="btn btn-primary"
        onClick={() => void doSave()}
        disabled={!canSave}
        title={canSave ? '保存并生效' : saveDisabledReason}
      >
        {busy === 'save' ? <Spinner size={14} /> : null}
        {busy === 'save' ? '保存中…' : '保存'}
      </button>
    </>
  );

  const modal = (
    <Modal
      title="Domo 的 Agent 与模型"
      subtitle="仅作用于全局个人助理 Domo，不影响团队角色与项目助理"
      size="md"
      className="domo-config-modal"
      titleId="domo-config-title"
      onClose={attemptClose}
      closeDisabled={busy !== null}
      returnFocusTo={returnFocusTo}
      footer={footer}
    >
      {loading ? (
        <LoadingBlock label="正在读取 Domo 配置与 Agent 列表…" />
      ) : loadError || !data || !eff ? (
        <ErrorBanner
          message={`读取 Domo 配置失败：${trimEndPunctuation(loadError || '未知错误')}。请检查本地服务后重试。`}
          onRetry={() => void load()}
        />
      ) : (
        <>
          <div ref={errorRef}>
            {saveError ? (
              <ErrorBanner message={saveError} onRetry={showRetry ? retryFailedAction : undefined} />
            ) : null}
          </div>

          <div className={cx('domo-config-current', eff.state !== 'ok' && 'is-warn')}>
            <div className="domo-config-current-label">当前生效</div>
            {eff.state === 'ok' ? (
              <>
                <div className="domo-config-current-line">
                  <span className="domo-agent-dot is-ok" />
                  <span className="domo-config-current-text">
                    {domoAgentName(eff)} · {domoModelLabel(eff)}
                  </span>
                  <span className={cx('domo-config-badge', eff.source === 'default' && 'is-muted')}>
                    {domoSourceLabel(eff.source)}
                  </span>
                </div>
                <div className="domo-config-current-sub">
                  {eff.source === 'default'
                    ? '未保存配置时自动使用首个可用 Agent 及其默认模型'
                    : '当前生效配置已保存到本机'}
                </div>
              </>
            ) : (
              <>
                <div className="domo-config-current-line">
                  <span className="domo-agent-dot is-warn" />
                  <span className="domo-config-current-text">
                    {currentUnavailableTitle(eff, staleModel)}
                  </span>
                  <span className="domo-config-badge is-muted">{domoSourceLabel(eff.source)}</span>
                </div>
                <div className="domo-config-current-sub">
                  {currentUnavailableReason(eff, staleModel)}
                </div>
              </>
            )}
          </div>

          {modalWarn ? (
            <div className="domo-config-warn" role="alert">
              <Icon name="alert" size={16} />
              <div className="domo-config-warn-body">
                <span>{modalWarn}</span>
                {modalNeedsAgentsLink ? (
                  <div className="domo-config-warn-action">
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      onClick={handleAgentsLink}
                      disabled={busy !== null}
                    >
                      去 Agent 接入
                    </button>
                  </div>
                ) : null}
              </div>
            </div>
          ) : null}

          <div className="field">
            <label htmlFor="domo-config-agent">驱动 Agent *</label>
            <select
              id="domo-config-agent"
              className="select"
              value={chosenAgent ? draft.agentId : ''}
              onChange={(e) => changeAgent(e.target.value)}
              disabled={busy !== null || okAgents.length === 0}
              required
              aria-required="true"
              aria-describedby="domo-config-agent-info"
            >
              <option value="" disabled>
                请选择可用的 Agent
              </option>
              {okAgents.length > 0 ? (
                <optgroup label="可用">
                  {okAgents.map((agent) => (
                    <option key={agent.id} value={agent.id}>
                      {agent.name}（可用）
                    </option>
                  ))}
                </optgroup>
              ) : null}
              {badAgents.length > 0 ? (
                <optgroup label="暂不可用">
                  {badAgents.map((agent) => (
                    <option key={agent.id} value={agent.id} disabled>
                      {agent.name}（不可用：{agentUnavailableReason(agent)}）
                    </option>
                  ))}
                </optgroup>
              ) : null}
            </select>
            <div
              id="domo-config-agent-info"
              className={cx('hint domo-config-field-info', agentInfoWarn && 'is-warn')}
              aria-live="polite"
            >
              {agentInfoText}
            </div>
          </div>

          <div className="field">
            <label htmlFor="domo-config-model">模型 *</label>
            {!chosenAgent ? (
              <select id="domo-config-model" className="select" value="__unselected__" disabled>
                <option value="__unselected__">请先选择可用的 Agent</option>
              </select>
            ) : (
              <select
                id="domo-config-model"
                className="select"
                value={draft.model === null ? '__unselected__' : draft.model}
                onChange={(e) => changeModel(e.target.value)}
                disabled={busy !== null}
                required
                aria-required="true"
                aria-describedby="domo-config-model-info"
              >
                {draft.model === null ? (
                  <option value="__unselected__" disabled>
                    请选择模型
                  </option>
                ) : null}
                <optgroup label="跟随默认">
                  <option value="">
                    跟随 Agent 默认（当前：{agentDefaultModel(chosenAgent) || '未上报模型'}）
                  </option>
                </optgroup>
                {chosenModels.length > 0 ? (
                  <optgroup label="指定模型">
                    {chosenModels.map((model) => (
                      <option key={model} value={model}>
                        {model}
                        {model === (chosenAgent.default_model || '').trim() ? '（Agent 默认）' : ''}
                      </option>
                    ))}
                  </optgroup>
                ) : null}
              </select>
            )}
            <div
              id="domo-config-model-info"
              className={cx('hint domo-config-field-info', modelInfoWarn && 'is-warn')}
              aria-live="polite"
            >
              {modelInfoText}
            </div>
          </div>

          <div className="domo-config-info">
            <div className="domo-config-info-row">
              <Icon name="info" size={14} />
              <span>
                Agent 与可用模型来自「Agent 接入」；如需新增或重新检测，请前往 Agent 接入{' '}
                <button
                  type="button"
                  className="link-btn"
                  onClick={handleAgentsLink}
                  disabled={busy !== null}
                >
                  管理 Agent 接入
                </button>
                。
              </span>
            </div>
            <div className="domo-config-info-row">
              <Icon name="info" size={14} />
              <span>保存后立即生效，下一条消息将使用新配置；正在回复的消息不受影响。</span>
            </div>
          </div>
        </>
      )}
    </Modal>
  );

  const confirmModal = confirmDiscard ? (
    <Modal
      title="放弃未保存的修改？"
      size="sm"
      onClose={() => setConfirmDiscard(false)}
      footer={
        <>
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => setConfirmDiscard(false)}
            data-autofocus
          >
            继续编辑
          </button>
          <button type="button" className="btn btn-danger-solid" onClick={discardAndClose}>
            放弃修改
          </button>
        </>
      }
    >
      <div className="confirm-body">
        <div className="confirm-text">你对 Domo 的 Agent 或模型做了修改，尚未保存。放弃后不会生效。</div>
      </div>
    </Modal>
  ) : null;

  return createPortal(
    <>
      {modal}
      {confirmModal}
    </>,
    document.body,
  );
}
