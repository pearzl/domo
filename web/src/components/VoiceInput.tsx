import { Icon } from './Icon';
import { cx } from '../util';
import type { UseVoiceInputResult } from '../hooks/useVoiceInput';
import './voiceInput.css';

export interface VoiceMicButtonProps {
  voice: UseVoiceInputResult;
  className?: string;
  hint?: string;
}

/** 统一的按住说话麦克风按钮：按住录音，松开即停；短按/单击不触发录音。 */
export function VoiceMicButton({ voice, className, hint }: VoiceMicButtonProps) {
  const recording = voice.isRecording;
  const title = !voice.supported
    ? '当前浏览器不支持语音识别，可直接输入文字'
    : recording
      ? '松开即停止录音'
      : hint || '按住说话，松开即停（单击输入框可直接打字）';
  return (
    <button
      type="button"
      className={cx('voice-btn', 'voice-mic-btn', recording && 'is-listening', className)}
      {...voice.micProps}
      disabled={voice.micDisabled}
      title={title}
      aria-label={recording ? '松开停止录音' : '按住说话，松开停止'}
      aria-pressed={recording}
    >
      <Icon name={recording ? 'stop' : 'mic'} size={18} />
    </button>
  );
}

export interface VoiceFeedbackProps {
  voice: UseVoiceInputResult;
  className?: string;
  /** 转写完成后的提示文案（不同页面可定制发送/确认动作） */
  transcribedText?: string;
}

/** 统一的语音状态条：录音中状态、已转写提示、降级/错误提示。 */
export function VoiceFeedback({ voice, className, transcribedText }: VoiceFeedbackProps) {
  const recording = voice.isRecording;
  const statusText = voice.isStarting
    ? '正在请求麦克风权限…'
    : voice.isProcessing
      ? '正在整理语音…'
      : '正在聆听…松开鼠标/按键即停止（不会自动发送，Esc 取消）';
  const hasContent = recording || voice.transcribed || Boolean(voice.notice) || Boolean(voice.error);
  if (!hasContent) {
    return (
      <div className={cx('voice-feedback', className)} aria-live="polite">
        {!voice.supported ? (
          <div className="voice-degrade-hint" role="note">
            <Icon name="info" size={14} />
            <span>当前浏览器不支持语音识别，可直接输入文字；推荐使用 Chrome / Edge。</span>
          </div>
        ) : null}
      </div>
    );
  }
  return (
    <div className={cx('voice-feedback', className)} aria-live="polite">
      {recording ? (
        <div className="voice-status-bar" role="status">
          <span className="voice-rec-dot" aria-hidden="true" />
          <span className="voice-status-text">{statusText}</span>
          <button
            type="button"
            className="voice-cancel-btn"
            onClick={(e) => {
              e.stopPropagation();
              voice.cancel();
            }}
          >
            <Icon name="x" size={13} />
            取消
          </button>
        </div>
      ) : null}
      {!recording && voice.transcribed ? (
        <div className="voice-transcribed-row" role="status">
          <Icon name="check" size={14} />
          <span>{transcribedText || '语音已转写并填入输入框，可继续编辑；点击发送后才会发出。'}</span>
        </div>
      ) : null}
      {voice.notice ? (
        <div className="voice-notice-row" role="status">
          <Icon name="info" size={14} />
          <span>{voice.notice}</span>
          <button
            type="button"
            className="voice-row-close"
            onClick={voice.dismissNotice}
            title="关闭提示"
            aria-label="关闭提示"
          >
            <Icon name="x" size={13} />
          </button>
        </div>
      ) : null}
      {voice.error ? (
        <div className="voice-error-row" role="alert">
          <Icon name="alert" size={15} />
          <span>{voice.error} 你也可以直接输入文字。</span>
          <button
            type="button"
            className="voice-row-close"
            onClick={voice.clearError}
            title="关闭错误提示"
            aria-label="关闭错误提示"
          >
            <Icon name="x" size={13} />
          </button>
        </div>
      ) : null}
    </div>
  );
}
