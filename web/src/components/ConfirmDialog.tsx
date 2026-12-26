import { useState } from 'react';
import type { ReactNode } from 'react';
import { Modal } from './Modal';
import { ErrorBanner, Spinner } from './ui';
import { errorMessage } from '../api';

export interface ConfirmDialogProps {
  title: string;
  children: ReactNode;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
  onConfirm: () => Promise<void> | void;
  onClose: () => void;
}

/** 通用确认对话框：确认按钮在异步操作期间禁用并展示错误 */
export function ConfirmDialog({
  title,
  children,
  confirmLabel = '确认',
  cancelLabel = '取消',
  danger,
  onConfirm,
  onClose,
}: ConfirmDialogProps) {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const handleConfirm = async () => {
    if (pending) return;
    setPending(true);
    setError(null);
    try {
      await onConfirm();
    } catch (e) {
      setError(errorMessage(e));
      setPending(false);
    }
  };

  return (
    <Modal
      title={title}
      size="sm"
      onClose={() => {
        if (!pending) onClose();
      }}
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={onClose} disabled={pending}>
            {cancelLabel}
          </button>
          <button
            type="button"
            className={danger ? 'btn btn-danger-solid' : 'btn btn-primary'}
            onClick={handleConfirm}
            disabled={pending}
            data-autofocus
          >
            {pending ? <Spinner size={14} /> : null}
            {confirmLabel}
          </button>
        </>
      }
    >
      <div className="confirm-body">
        <div className="confirm-text">{children}</div>
        {error ? <ErrorBanner message={error} /> : null}
      </div>
    </Modal>
  );
}
