import { useCallback, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { api, errorMessage } from '../api';
import { Icon } from './Icon';
import { Modal } from './Modal';
import { ErrorBanner, Spinner } from './ui';

export interface FsEntry {
  name: string;
  path: string;
}

interface FsListResponse {
  path: string;
  parent: string | null;
  entries: FsEntry[];
  roots: FsEntry[];
  home: string;
  separator: string;
}

export interface DirectoryPickerProps {
  initialPath?: string;
  onSelect: (path: string) => void;
  onClose: () => void;
}

/** 本机文件夹选择器：浏览目录、上一级、主目录、磁盘根目录、新建文件夹 */
export function DirectoryPicker({ initialPath, onSelect, onClose }: DirectoryPickerProps) {
  const [current, setCurrent] = useState(initialPath || '');
  const [data, setData] = useState<FsListResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [newFolderOpen, setNewFolderOpen] = useState(false);
  const [newFolderName, setNewFolderName] = useState('');
  const [creating, setCreating] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const requestSeq = useRef(0);

  const load = useCallback(async (target: string) => {
    const seq = ++requestSeq.current;
    setLoading(true);
    setError(null);
    try {
      const qs = target ? `?path=${encodeURIComponent(target)}` : '';
      const res = await api.get<FsListResponse>(`/api/fs/list${qs}`);
      if (seq !== requestSeq.current) return;
      setData(res);
      setCurrent(res.path || '');
    } catch (e) {
      if (seq !== requestSeq.current) return;
      setError(errorMessage(e));
      setLoading(false);
    } finally {
      if (seq === requestSeq.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    void load(initialPath || '');
    // 只在打开时加载一次，之后目录切换由组件内部控制
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (newFolderOpen) {
      const timer = window.setTimeout(() => inputRef.current?.focus(), 30);
      return () => window.clearTimeout(timer);
    }
    return undefined;
  }, [newFolderOpen]);

  const createFolder = async () => {
    const name = newFolderName.trim();
    if (!name || creating) return;
    if (/[\\/:]/.test(name) || name === '.' || name === '..') {
      setError('文件夹名称不能包含路径分隔符或冒号');
      return;
    }
    setCreating(true);
    setError(null);
    try {
      const parent = data?.path || current;
      const res = await api.post<{ path?: string }>('/api/fs/mkdir', { parent, name });
      setNewFolderOpen(false);
      setNewFolderName('');
      await load(res?.path || parent);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setCreating(false);
    }
  };

  return createPortal(
    <Modal
      title="选择项目工作区"
      subtitle="选择一个本机文件夹作为项目工作区，团队的文件和产物都会读写到该目录。"
      size="md"
      onClose={onClose}
      footer={
        <>
          <span className="dir-picker-selected" title={data?.path || current}>
            <Icon name="folder" size={14} />
            <span>{data?.path || '未选择'}</span>
          </span>
          <button type="button" className="btn btn-secondary" onClick={onClose}>
            取消
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={!data?.path || loading}
            onClick={() => {
              if (data?.path) onSelect(data.path);
            }}
          >
            <Icon name="check" size={15} />
            选择此文件夹
          </button>
        </>
      }
    >
      <div className="dir-picker-toolbar">
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          disabled={!data?.parent || loading}
          onClick={() => {
            if (data?.parent) void load(data.parent);
          }}
          title="上一级"
        >
          <Icon name="arrow-left" size={14} />
          上一级
        </button>
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          disabled={loading}
          onClick={() => void load(data?.home || '')}
          title="主目录"
        >
          <Icon name="user" size={14} />
          主目录
        </button>
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          disabled={loading}
          onClick={() => void load(data?.path || current)}
          title="刷新当前目录"
        >
          <Icon name="refresh" size={14} />
        </button>
        <button
          type="button"
          className="btn btn-secondary btn-sm"
          disabled={loading || !data?.path || creating}
          onClick={() => {
            setNewFolderName('');
            setNewFolderOpen((v) => !v);
          }}
        >
          <Icon name="plus" size={14} />
          新建文件夹
        </button>
      </div>

      {data && data.roots.length > 0 ? (
        <div className="dir-picker-roots">
          {data.roots.map((root) => (
            <button
              key={root.path}
              type="button"
              className={`dir-root-chip${root.path === data.path ? ' is-active' : ''}`}
              onClick={() => void load(root.path)}
              title={root.path}
            >
              {root.name}
            </button>
          ))}
        </div>
      ) : null}

      <div className="dir-picker-path" title={data?.path || current}>
        {data?.path || current || '…'}
      </div>

      {newFolderOpen ? (
        <div className="dir-picker-new">
          <input
            ref={inputRef}
            className="input"
            value={newFolderName}
            onChange={(e) => setNewFolderName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault();
                void createFolder();
              } else if (e.key === 'Escape') {
                e.preventDefault();
                e.stopPropagation();
                setNewFolderOpen(false);
              }
            }}
            placeholder="输入新文件夹名称"
            maxLength={120}
          />
          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={!newFolderName.trim() || creating}
            onClick={() => void createFolder()}
          >
            {creating ? <Spinner size={13} /> : <Icon name="check" size={14} />}
            创建
          </button>
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            onClick={() => {
              setNewFolderOpen(false);
              setNewFolderName('');
            }}
          >
            取消
          </button>
        </div>
      ) : null}

      {error ? <ErrorBanner message={error} onRetry={() => void load(current)} /> : null}

      <div className="dir-picker-list" role="listbox" aria-label="文件夹列表">
        {loading && !data ? (
          <div className="dir-picker-loading">
            <Spinner size={18} />
            <span>正在读取目录…</span>
          </div>
        ) : data && data.entries.length === 0 ? (
          <div className="dir-picker-empty">
            <Icon name="folder" size={20} />
            <span>这个文件夹里没有子文件夹。可以直接选择当前文件夹，或在上方新建文件夹。</span>
          </div>
        ) : (
          (data?.entries || []).map((entry) => (
            <button
              key={entry.path}
              type="button"
              role="option"
              aria-selected={false}
              className="dir-picker-row"
              onClick={() => void load(entry.path)}
              title={entry.path}
            >
              <span className="dir-picker-row-icon">
                <Icon name="folder" size={17} />
              </span>
              <span className="dir-picker-row-name">{entry.name}</span>
              <Icon name="chevron-right" size={15} className="dir-picker-row-arrow" />
            </button>
          ))
        )}
      </div>
    </Modal>,
    document.body,
  );
}
