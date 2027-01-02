import { useCallback, useEffect, useState } from 'react';
import type { FormEvent } from 'react';
import type { AgentProfile, DiscoveredAgent } from '../types';
import {
  agentDetectedModels,
  agentDisabledModels,
  agentEnabledModels,
} from '../agentModels';
import { api, errorMessage } from '../api';
import { useToast } from '../components/Toast';
import { Modal } from '../components/Modal';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { Icon } from '../components/Icon';
import {
  Chip,
  EmptyState,
  ErrorBanner,
  LoadingBlock,
  PageHeader,
  Spinner,
} from '../components/ui';
import {
  agentStatusMeta,
  cx,
  envToText,
  formatDateTime,
  parseArgLines,
  parseEnvLines,
  relativeTime,
} from '../util';

function formatCommand(agent: AgentProfile): string {
  const args = Array.isArray(agent.args) ? agent.args : [];
  const parts = [agent.command || '', ...args.map((a) => (/\s/.test(a) ? `"${a}"` : a))].filter(Boolean);
  return parts.join(' ');
}

export function AgentsPage() {
  const toast = useToast();
  const [agents, setAgents] = useState<AgentProfile[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [modal, setModal] = useState<{ mode: 'create' } | { mode: 'edit'; agent: AgentProfile } | null>(null);
  const [modelAgent, setModelAgent] = useState<AgentProfile | null>(null);
  const [probing, setProbing] = useState<Record<string, boolean>>({});
  const [deleteTarget, setDeleteTarget] = useState<AgentProfile | null>(null);
  const [discovered, setDiscovered] = useState<DiscoveredAgent[]>([]);
  const [discoverLoading, setDiscoverLoading] = useState(false);
  const [importingKey, setImportingKey] = useState<string | null>(null);
  const [importingAll, setImportingAll] = useState(false);
  const [showMissing, setShowMissing] = useState(false);

  const load = useCallback(async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const res = await api.get<{ agents?: AgentProfile[] }>('/api/agents');
      setAgents(Array.isArray(res?.agents) ? res.agents : []);
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      if (!silent) setLoading(false);
    }
  }, []);

  const runDiscovery = useCallback(async (silent = false) => {
    if (!silent) setDiscoverLoading(true);
    try {
      const res = await api.get<{ candidates?: DiscoveredAgent[] }>('/agents/discover');
      setDiscovered(Array.isArray(res?.candidates) ? res.candidates : []);
    } catch (e) {
      if (!silent) toast(errorMessage(e), 'error');
    } finally {
      if (!silent) setDiscoverLoading(false);
    }
  }, [toast]);

  useEffect(() => {
    void load();
    void runDiscovery(false);
  }, [load, runDiscovery]);

  // 后台检测是异步的：页面先出现，随后轮询刷新 Agent 状态直到检测完成。
  const pollKey =
    agents.some((a) => !a.status || a.status === 'unknown' || a.status === 'probing')
      ? 'pending'
      : agents.length === 0
        ? 'empty'
        : 'idle';
  useEffect(() => {
    if (pollKey === 'idle') return;
    let ticks = 0;
    const timer = window.setInterval(() => {
      ticks += 1;
      if (ticks > 16) {
        window.clearInterval(timer);
        return;
      }
      void load(true);
      void runDiscovery(true);
    }, 1500);
    return () => window.clearInterval(timer);
  }, [pollKey, load, runDiscovery]);

  const importAgents = async (presetKey?: string) => {
    if (importingAll || importingKey) return;
    if (presetKey) setImportingKey(presetKey);
    else setImportingAll(true);
    try {
      const body = presetKey ? { preset_key: presetKey } : { all: true };
      const res = await api.post<{ created?: AgentProfile[]; agents?: AgentProfile[] }>('/agents/discover/import', body);
      const created = res?.created || [];
      if (Array.isArray(res?.agents)) setAgents(res.agents);
      if (created.length === 0) {
        toast('没有新的可添加 Agent（可能已接入或未安装）');
      } else {
        const failed = created.filter((a) => a.status === 'error');
        if (failed.length > 0) {
          toast(`已添加 ${created.length} 个 Agent，其中 ${failed.length} 个检测失败`, 'error');
        } else {
          toast(`已添加 ${created.length} 个本机 Agent，正在后台检测…`);
        }
      }
      await Promise.all([load(true), runDiscovery(true)]);
    } catch (e) {
      toast(errorMessage(e), 'error');
    } finally {
      setImportingKey(null);
      setImportingAll(false);
    }
  };

  const setDefaultModel = async (agent: AgentProfile, model: string) => {
    try {
      await api.patch(`/agents/${encodeURIComponent(agent.id)}`, { default_model: model });
      toast(`已将「${agent.name}」默认模型设为 ${model}`);
      await load(true);
    } catch (e) {
      toast(errorMessage(e), 'error');
    }
  };

  const probe = async (agent: AgentProfile) => {
    if (probing[agent.id]) return;
    setProbing((p) => ({ ...p, [agent.id]: true }));
    try {
      const res = await api.post<{ agent?: AgentProfile }>(`/agents/${encodeURIComponent(agent.id)}/probe`, { confirm: true });
      const updated = res?.agent;
      if (updated) {
        setAgents((prev) => prev.map((a) => (a.id === updated.id ? updated : a)));
      }
      const st = updated?.status;
      if (st === 'ok') {
        const modelCount = Array.isArray(updated?.models) ? updated?.models?.length || 0 : 0;
        toast(`「${agent.name}」检测通过${modelCount > 0 ? `，发现 ${modelCount} 个可用模型` : ''}`);
      } else if (st === 'error') {
        toast(`「${agent.name}」检测失败：${updated?.status_message || '请检查命令、参数与环境变量'}`, 'error');
      } else {
        toast(`已完成「${agent.name}」检测`);
      }
      await load(true);
    } catch (e) {
      toast(errorMessage(e), 'error');
    } finally {
      setProbing((p) => ({ ...p, [agent.id]: false }));
    }
  };

  const detectedCandidates = discovered.filter((c) => c.usable || c.already_added || c.installed);
  const missingCandidates = discovered.filter((c) => !(c.usable || c.already_added || c.installed));
  const usableCount = detectedCandidates.filter((c) => c.usable && !c.already_added).length;

  const renderCandidate = (c: DiscoveredAgent) => (
    <div key={c.preset_key} className={cx('discover-item', !c.usable && !c.installed && 'is-missing')}>
      <div className="discover-main">
        <div className="discover-name-row">
          <strong className="discover-name">{c.name}</strong>
          {c.already_added ? (
            <Chip tone="ok">已接入</Chip>
          ) : c.usable ? (
            <Chip tone="primary">已检测到{c.version ? ` · ${c.version}` : ''}</Chip>
          ) : c.installed ? (
            <Chip tone="warn">需安装适配器</Chip>
          ) : (
            <Chip tone="neutral">未安装</Chip>
          )}
          <Chip tone="neutral">{c.protocol === 'codex_exec' ? 'Codex CLI' : 'ACP'}</Chip>
        </div>
        <div className="agent-desc">{c.description}</div>
        <div className="discover-meta">
          <code>{c.command_display || c.command}</code>
        </div>
        {c.usable && c.note ? <div className="muted small discover-note">{c.note}</div> : null}
        {!c.usable && c.installed && c.note ? <div className="muted small discover-note">{c.note}</div> : null}
        {!c.usable && !c.installed && c.install_hint ? (
          <div className="muted small discover-note">安装提示：{c.install_hint}</div>
        ) : null}
      </div>
      <div className="discover-actions">
        {c.usable && !c.already_added ? (
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={() => void importAgents(c.preset_key)}
            disabled={!!importingKey || importingAll}
          >
            {importingKey === c.preset_key ? <Spinner size={13} /> : <Icon name="plus" size={14} />}
            {importingKey === c.preset_key ? '添加中…' : '添加并检测'}
          </button>
        ) : c.already_added ? (
          <span className="muted small">已添加到下方列表</span>
        ) : null}
      </div>
    </div>
  );

  return (
    <div className="page agents-page">
      <PageHeader
        eyebrow="执行引擎"
        title="Agent 接入"
        subtitle="自动检测本机已安装的真实编程 Agent（OpenCode、Codex、Google Antigravity、Pi/Pai、CodeBuddy 等），或手动登记 ACP Agent。检测可用后，团队中的每个角色都可以选择自己的 Agent 与模型。"
        actions={
          <>
            <button type="button" className="btn btn-secondary" onClick={() => void load()} title="刷新 Agent 列表">
              <Icon name="refresh" size={15} /> 刷新
            </button>
            <button type="button" className="btn btn-primary" onClick={() => setModal({ mode: 'create' })}>
              <Icon name="plus" size={16} /> 添加 Agent
            </button>
          </>
        }
      />

      <div className="info-strip">
        <Icon name="info" size={16} />
        <span>
          DOMO 不内置模型，也不上传你的配置到云端。它会扫描 PATH 与常见安装目录，自动发现已安装的真实 Agent：ACP 原生 Agent 通过 ACP 协议接入，OpenAI Codex CLI 通过内置 codex exec 适配器接入并自动注入协作 MCP 工具。也可通过环境变量 DOMO_EXTRA_AGENTS 扩展自定义 Agent。
        </span>
      </div>

      <section className="card discover-panel">
        <div className="discover-head">
          <div>
            <h3 className="discover-title">本机 Agent 自动发现</h3>
            <p className="muted small">扫描内置常见 Agent 预设、任意 *-acp 适配器与 DOMO_EXTRA_AGENTS 自定义预设；添加时会立即握手检测。</p>
          </div>
          <div className="discover-head-actions">
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={() => void runDiscovery()}
              disabled={discoverLoading}
            >
              {discoverLoading ? <Spinner size={13} /> : <Icon name="refresh" size={14} />} 重新扫描
            </button>
            {usableCount > 0 ? (
              <button
                type="button"
                className="btn btn-primary btn-sm"
                onClick={() => void importAgents()}
                disabled={!!importingKey || importingAll}
              >
                {importingAll ? <Spinner size={13} /> : <Icon name="plus" size={14} />} 全部添加（{usableCount}）
              </button>
            ) : null}
          </div>
        </div>
        {discoverLoading && discovered.length === 0 ? (
          <div className="discover-loading">
            <Spinner size={14} /> 正在检测本机 Agent…
          </div>
        ) : (
          <>
            <div className="discover-list">
              {detectedCandidates.length === 0 ? (
                <div className="muted small discover-note">暂未检测到本机已安装的常见 Agent。安装后可点击「重新扫描」，或手动添加。</div>
              ) : (
                detectedCandidates.map(renderCandidate)
              )}
            </div>
            {missingCandidates.length > 0 ? (
              <div className="discover-missing">
                <button type="button" className="link-btn" onClick={() => setShowMissing((v) => !v)}>
                  {showMissing ? '收起' : '查看'}其他支持的 Agent（{missingCandidates.length}）
                </button>
                {showMissing ? <div className="discover-list discover-list-missing">{missingCandidates.map(renderCandidate)}</div> : null}
              </div>
            ) : null}
          </>
        )}
      </section>

      {error ? (
        <div className="page-error">
          <ErrorBanner message={error} onRetry={() => void load()} />
        </div>
      ) : null}

      {loading ? (
        <LoadingBlock label="正在加载 Agent 配置…" />
      ) : agents.length === 0 && !error ? (
        <div className="empty-panel card">
          <EmptyState
            icon="terminal"
            title="还没有接入 Agent"
            hint="在上方「本机 Agent 自动发现」中一键添加已安装的 OpenCode、Codex 等真实 Agent，或在这里手动登记一个 ACP / Codex CLI 配置。之后即可在团队角色中为它分配模型与职责。"
            action={
              <button type="button" className="btn btn-primary" onClick={() => setModal({ mode: 'create' })}>
                <Icon name="plus" size={16} /> 添加 Agent
              </button>
            }
          />
        </div>
      ) : (
        <div className="agent-grid">
          {agents.map((agent) => {
            const st = agentStatusMeta(agent.status);
            const detectedModels = agentDetectedModels(agent);
            const enabledModels = agentEnabledModels(agent);
            const disabledCount = detectedModels.length - enabledModels.length;
            const envKeys = agent.env && typeof agent.env === 'object' ? Object.keys(agent.env) : [];
            const isProbing = !!probing[agent.id];
            return (
              <article key={agent.id} className={cx('agent-card card', `agent-status-${agent.status || 'unknown'}`)}>
                <div className="agent-card-head">
                  <div className="agent-mark">
                    <Icon name="terminal" size={20} />
                  </div>
                  <div className="agent-title-wrap">
                    <div className="agent-name-row">
                      <h3 className="agent-name">{agent.name || '未命名 Agent'}</h3>
                      {agent.protocol === 'codex_exec' ? <Chip tone="teal">Codex CLI</Chip> : null}
                      {agent.is_builtin ? <Chip tone="violet">内置</Chip> : null}
                    </div>
                    <div className="agent-desc">{agent.description || '未填写描述'}</div>
                  </div>
                  <span className={cx('agent-status', `tone-${st.tone}`)}>
                    <span className="status-dot" />
                    {st.label}
                  </span>
                </div>

                <div className="agent-field">
                  <div className="agent-field-label">启动命令</div>
                  <code className="agent-command" title={formatCommand(agent)}>
                    {formatCommand(agent) || '（未配置命令）'}
                  </code>
                </div>

                {agent.status_message ? (
                  <div className={cx('agent-status-msg', agent.status === 'error' && 'is-error')}>
                    <Icon name={agent.status === 'error' ? 'alert' : 'info'} size={14} />
                    <span>{agent.status_message}</span>
                  </div>
                ) : null}

                <div className="agent-kv-grid">
                  <div className="agent-kv">
                    <div className="agent-field-label">默认模型</div>
                    <div className="agent-kv-value">
                      {agent.default_model ? <code className="inline-code">{agent.default_model}</code> : <span className="muted">未设置</span>}
                    </div>
                  </div>
                  <div className="agent-kv">
                    <div className="agent-field-label">环境变量</div>
                    <div className="agent-kv-value">
                      {envKeys.length > 0 ? (
                        <span className="muted">{envKeys.length} 项：{envKeys.slice(0, 3).join('、')}{envKeys.length > 3 ? '…' : ''}</span>
                      ) : (
                        <span className="muted">无</span>
                      )}
                    </div>
                  </div>
                </div>

                {detectedModels.length > 0 ? (
                  <div className="agent-field">
                    <div className="agent-field-head">
                      <div className="agent-field-label">
                        可用模型（{enabledModels.length}
                        {disabledCount > 0 ? ` / ${detectedModels.length}` : ''}）
                      </div>
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm agent-model-manage-btn"
                        onClick={() => setModelAgent(agent)}
                        disabled={isProbing}
                        title="管理检测到的模型：选择启用或禁用哪些模型"
                      >
                        <Icon name="settings" size={13} /> 管理模型
                      </button>
                    </div>
                    {enabledModels.length > 0 ? (
                      <div className="chip-row">
                        {enabledModels.slice(0, 8).map((m) => (
                          <button
                            key={m}
                            type="button"
                            className={cx('model-chip-btn', m === agent.default_model && 'is-active')}
                            onClick={() => void setDefaultModel(agent, m)}
                            title={m === agent.default_model ? '当前默认模型' : '点击设为默认模型'}
                          >
                            <Chip tone={m === agent.default_model ? 'primary' : 'neutral'}>{m}</Chip>
                          </button>
                        ))}
                        {enabledModels.length > 8 ? (
                          <span className="muted small">+{enabledModels.length - 8}</span>
                        ) : null}
                      </div>
                    ) : (
                      <div className="muted small">当前未启用任何模型</div>
                    )}
                    {disabledCount > 0 ? (
                      <div className="muted small agent-model-disabled-note">
                        已禁用 {disabledCount} 个模型，可在「管理模型」中重新启用。
                      </div>
                    ) : null}
                  </div>
                ) : null}

                <div className="agent-card-foot">
                  <span className="agent-checked" title={formatDateTime(agent.last_checked_at)}>
                    {agent.last_checked_at ? `上次检测：${relativeTime(agent.last_checked_at)}` : '尚未检测'}
                  </span>
                  <div className="agent-actions">
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      onClick={() => void probe(agent)}
                      disabled={isProbing}
                      title="启动 Agent 并握手，检测命令、可用模型与能力"
                    >
                      {isProbing ? <Spinner size={13} /> : <Icon name="activity" size={14} />}
                      {isProbing ? '检测中…' : '检测'}
                    </button>
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      onClick={() => setModal({ mode: 'edit', agent })}
                      disabled={isProbing}
                    >
                      <Icon name="edit" size={14} /> 编辑
                    </button>
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm btn-ghost-danger"
                      onClick={() => setDeleteTarget(agent)}
                      disabled={agent.is_builtin || isProbing}
                      title={agent.is_builtin ? '内置 Agent 不可删除' : '删除该 Agent 配置'}
                    >
                      <Icon name={agent.is_builtin ? 'lock' : 'trash'} size={14} /> 删除
                    </button>
                  </div>
                </div>
              </article>
            );
          })}
        </div>
      )}

      {modal ? (
        <AgentFormModal
          agent={modal.mode === 'edit' ? modal.agent : null}
          onClose={() => setModal(null)}
          onSaved={async () => {
            setModal(null);
            await load(true);
          }}
        />
      ) : null}

      {modelAgent ? (
        <AgentModelsModal
          agent={modelAgent}
          onClose={() => setModelAgent(null)}
          onSaved={async () => {
            setModelAgent(null);
            await load(true);
          }}
        />
      ) : null}

      {deleteTarget ? (
        <ConfirmDialog
          title={`删除 Agent「${deleteTarget.name}」？`}
          confirmLabel="确认删除"
          danger
          onClose={() => setDeleteTarget(null)}
          onConfirm={async () => {
            await api.del(`/agents/${encodeURIComponent(deleteTarget.id)}`);
            toast(`已删除 Agent「${deleteTarget.name}」`);
            setDeleteTarget(null);
            await load(true);
          }}
        >
          <p>删除后，引用了该 Agent 的团队角色将无法再通过它启动会话，需要重新为角色选择 Agent 配置。</p>
          <p className="muted">此操作不可恢复。</p>
        </ConfirmDialog>
      ) : null}
    </div>
  );
}

/* ------------------------------- 新增 / 编辑 Agent ------------------------------- */

function AgentFormModal({
  agent,
  onClose,
  onSaved,
}: {
  agent: AgentProfile | null;
  onClose: () => void;
  onSaved: () => void | Promise<void>;
}) {
  const toast = useToast();
  const isEdit = !!agent;
  const [name, setName] = useState(agent?.name || '');
  const [description, setDescription] = useState(agent?.description || '');
  const [command, setCommand] = useState(agent?.command || '');
  const [argsText, setArgsText] = useState((agent?.args || []).join('\n'));
  const [envText, setEnvText] = useState(envToText(agent?.env));
  const [defaultModel, setDefaultModel] = useState(agent?.default_model || '');
  const [protocol, setProtocol] = useState(agent?.protocol || 'acp');
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const detectedModels = agentEnabledModels(agent);
  const modelOptions =
    defaultModel && !detectedModels.includes(defaultModel)
      ? [defaultModel, ...detectedModels]
      : detectedModels;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (pending) return;
    if (!name.trim()) {
      setError('请填写 Agent 名称');
      return;
    }
    if (!command.trim()) {
      setError('请填写启动命令');
      return;
    }
    const parsedEnv = parseEnvLines(envText);
    if (parsedEnv.error) {
      setError(parsedEnv.error);
      return;
    }
    setPending(true);
    setError(null);
    try {
      const body = {
        name: name.trim(),
        description: description.trim(),
        command: command.trim(),
        args: parseArgLines(argsText),
        env: parsedEnv.env,
        default_model: defaultModel.trim(),
        protocol,
      };
      if (isEdit && agent) {
        await api.patch(`/agents/${encodeURIComponent(agent.id)}`, body);
        toast(`已保存 Agent「${body.name}」，建议重新检测可用性`);
      } else {
        await api.post('/agents', body);
        toast(`已添加 Agent「${body.name}」，记得点击「检测」验证可用性`);
      }
      await onSaved();
    } catch (err) {
      setError(errorMessage(err));
      setPending(false);
    }
  };

  return (
    <Modal
      title={isEdit ? '编辑 Agent 配置' : '添加 Agent'}
      subtitle="填写如何启动并连接这个 Agent（ACP Agent，或使用 Codex CLI 适配器）；修改后可以点击「检测」验证配置是否可用。"
      size="lg"
      onClose={() => {
        if (!pending) onClose();
      }}
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={onClose} disabled={pending}>
            取消
          </button>
          <button type="submit" form="agent-form" className="btn btn-primary" disabled={pending}>
            {pending ? <Spinner size={14} /> : <Icon name="check" size={15} />}
            {isEdit ? '保存修改' : '添加 Agent'}
          </button>
        </>
      }
    >
      <form id="agent-form" className="form-grid" onSubmit={submit}>
        <div className="field">
          <label htmlFor="ag-name">名称 *</label>
          <input
            id="ag-name"
            className="input"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="例如：Claude Code (工作账号)"
            data-autofocus
            maxLength={80}
          />
        </div>
        <div className="field">
          <label htmlFor="ag-model">默认模型</label>
          <select
            id="ag-model"
            className="input"
            value={defaultModel}
            onChange={(e) => setDefaultModel(e.target.value)}
            disabled={modelOptions.length === 0}
          >
            <option value="">使用 Agent 默认模型</option>
            {modelOptions.map((m) => (
              <option key={m} value={m}>
                {m}
              </option>
            ))}
          </select>
          <div className="hint">
            {modelOptions.length > 0
              ? '仅显示已启用的模型；可在 Agent 卡片的「管理模型」中启用或禁用模型'
              : '尚未检测到已启用的模型，保存后点击「检测」即可获得可选模型列表'}
          </div>
        </div>
        <div className="field">
          <label htmlFor="ag-protocol">接入协议</label>
          <select
            id="ag-protocol"
            className="input"
            value={protocol}
            onChange={(e) => setProtocol(e.target.value)}
          >
            <option value="acp">ACP（Agent Client Protocol）</option>
            <option value="codex_exec">Codex CLI（codex exec JSON）</option>
          </select>
        </div>
        <div className="field field-full">
          <label htmlFor="ag-desc">描述</label>
          <input
            id="ag-desc"
            className="input"
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            placeholder="这个 Agent 配置的用途或特点（可选）"
            maxLength={200}
          />
        </div>
        <div className="field field-full">
          <label htmlFor="ag-command">启动命令 *</label>
          <input
            id="ag-command"
            className="input input-mono"
            value={command}
            onChange={(e) => setCommand(e.target.value)}
            placeholder="例如：npx 或 C:\Tools\agent-acp.exe"
          />
          <div className="hint">ACP Agent 的可执行入口：可以是 PATH 中的命令名，也可以是本机绝对路径。</div>
        </div>
        <div className="field field-full">
          <label htmlFor="ag-args">启动参数（每行一个）</label>
          <textarea
            id="ag-args"
            className="textarea input-mono"
            rows={3}
            value={argsText}
            onChange={(e) => setArgsText(e.target.value)}
            placeholder={'例如：\n-y\n@zed-industries/claude-code-acp@latest'}
          />
          <div className="hint">每行会作为一个独立参数按顺序传给启动命令；含空格的参数不需要额外加引号。</div>
        </div>
        <div className="field field-full">
          <label htmlFor="ag-env">环境变量（每行一个 KEY=VALUE）</label>
          <textarea
            id="ag-env"
            className="textarea input-mono"
            rows={3}
            value={envText}
            onChange={(e) => setEnvText(e.target.value)}
            placeholder={'例如：\nANTHROPIC_API_KEY=sk-...\nHTTP_PROXY=http://127.0.0.1:7890'}
          />
          <div className="hint">以 # 开头的行会被忽略；值可以留空（KEY=）。环境变量只保存在本机。</div>
        </div>
      </form>
      {error ? <ErrorBanner message={error} /> : null}
    </Modal>
  );
}

/* ------------------------------- 管理 Agent 可用模型 ------------------------------- */

function AgentModelsModal({
  agent,
  onClose,
  onSaved,
}: {
  agent: AgentProfile;
  onClose: () => void;
  onSaved: () => void | Promise<void>;
}) {
  const toast = useToast();
  const detectedModels = agentDetectedModels(agent);
  const initialDisabled = agentDisabledModels(agent).filter((m) => detectedModels.includes(m));
  const initialDisabledSet = new Set(initialDisabled);
  const initialDefault = (agent.default_model || '').trim();
  const [disabled, setDisabled] = useState<Set<string>>(() => new Set(initialDisabledSet));
  const [defaultModel, setDefaultModel] = useState(() => {
    if (initialDefault && !initialDisabledSet.has(initialDefault)) return initialDefault;
    if (!initialDefault) return '';
    return detectedModels.find((m) => !initialDisabledSet.has(m)) || '';
  });
  const [query, setQuery] = useState('');
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const enabledModels = detectedModels.filter((m) => !disabled.has(m));
  const normalizedQuery = query.trim().toLowerCase();
  const filteredModels = normalizedQuery
    ? detectedModels.filter((m) => m.toLowerCase().includes(normalizedQuery))
    : detectedModels;
  const dirtyDisabled =
    initialDisabled.length !== disabled.size || initialDisabled.some((m) => !disabled.has(m));
  const dirty = dirtyDisabled || defaultModel !== initialDefault;

  const toggleModel = (model: string) => {
    if (pending) return;
    const currentlyDisabled = disabled.has(model);
    if (currentlyDisabled) {
      const next = new Set(disabled);
      next.delete(model);
      setDisabled(next);
      setError(null);
      return;
    }
    const remaining = detectedModels.filter((m) => m !== model && !disabled.has(m));
    if (remaining.length === 0) {
      toast('至少保留一个启用的模型', 'error');
      return;
    }
    const next = new Set(disabled);
    next.add(model);
    setDisabled(next);
    if (defaultModel === model) {
      setDefaultModel(remaining[0] || '');
    }
    setError(null);
  };

  const enableAll = () => {
    if (pending) return;
    setDisabled(new Set());
    setError(null);
  };

  const save = async () => {
    if (pending) return;
    setPending(true);
    setError(null);
    try {
      const disabledModels = detectedModels.filter((m) => disabled.has(m));
      const enabledCount = detectedModels.length - disabledModels.length;
      await api.patch(`/agents/${encodeURIComponent(agent.id)}`, {
        disabled_models: disabledModels,
        default_model: defaultModel.trim(),
      });
      toast(`已更新「${agent.name}」可用模型：启用 ${enabledCount} 个，禁用 ${disabledModels.length} 个`);
      await onSaved();
    } catch (err) {
      setError(errorMessage(err));
      setPending(false);
    }
  };

  const fallbackOption =
    defaultModel && !enabledModels.includes(defaultModel) ? defaultModel : '';

  return (
    <Modal
      title={`管理「${agent.name}」可用模型`}
      subtitle="选择启用或禁用检测到的模型；被禁用的模型不会出现在团队角色与 Domo 的模型选择中，也不会用于执行。"
      size="lg"
      onClose={() => {
        if (!pending) onClose();
      }}
      closeDisabled={pending}
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={onClose} disabled={pending}>
            取消
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => void save()}
            disabled={pending || !dirty}
          >
            {pending ? <Spinner size={14} /> : <Icon name="check" size={15} />}
            保存
          </button>
        </>
      }
    >
      <div className="model-manager-toolbar">
        <div className="field model-manager-default">
          <label htmlFor="agent-manage-default-model">默认模型</label>
          <select
            id="agent-manage-default-model"
            className="input"
            value={defaultModel}
            onChange={(e) => setDefaultModel(e.target.value)}
            disabled={pending}
          >
            <option value="">不指定（跟随 Agent 自身默认）</option>
            {enabledModels.map((m) => (
              <option key={m} value={m}>
                {m}
              </option>
            ))}
            {fallbackOption ? (
              <option value={fallbackOption}>{fallbackOption}（当前不可用）</option>
            ) : null}
          </select>
          <div className="hint">角色与 Domo 留空选择时使用此默认模型。</div>
        </div>
        <div className="model-manager-summary">
          <span className="model-manager-count">
            已启用 <strong>{enabledModels.length}</strong> / {detectedModels.length}
          </span>
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={enableAll}
            disabled={pending || disabled.size === 0}
          >
            全部启用
          </button>
        </div>
      </div>

      <div className="model-manager-search">
        <input
          className="input"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder="搜索模型…"
          aria-label="搜索模型"
          disabled={pending}
        />
      </div>

      {filteredModels.length === 0 ? (
        <div className="model-manager-empty muted small">没有匹配的模型</div>
      ) : (
        <div className="model-toggle-list">
          {filteredModels.map((m) => {
            const on = !disabled.has(m);
            return (
              <div key={m} className={cx('model-toggle-row', !on && 'is-disabled')}>
                <div className="model-toggle-name">
                  <code className="inline-code">{m}</code>
                  {m === defaultModel ? <Chip tone="primary">默认</Chip> : null}
                  {!on ? <Chip tone="neutral">已禁用</Chip> : null}
                </div>
                <label
                  className="model-toggle-switch"
                  title={on ? '点击禁用该模型' : '点击启用该模型'}
                >
                  <input
                    type="checkbox"
                    checked={on}
                    disabled={pending}
                    onChange={() => toggleModel(m)}
                    aria-label={`${on ? '禁用' : '启用'}模型 ${m}`}
                  />
                  <span className="model-toggle-track" aria-hidden="true" />
                  <span className="model-toggle-text">{on ? '启用' : '禁用'}</span>
                </label>
              </div>
            );
          })}
        </div>
      )}
      {error ? <ErrorBanner message={error} /> : null}
    </Modal>
  );
}
