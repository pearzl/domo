import { cx } from '../util';

export interface DomoAvatarProps {
  size?: number;
  /** 说话/思考中：启动轻量动画 */
  active?: boolean;
  /** 聆听中：麦克风光晕 */
  listening?: boolean;
  className?: string;
}

/** Domo 的拟人化头像：带天线的小机器人，使用纯 CSS 绘制 */
export function DomoAvatar({ size = 44, active, listening, className }: DomoAvatarProps) {
  return (
    <span
      className={cx('domo-avatar', active && 'is-active', listening && 'is-listening', className)}
      style={{ width: size, height: size }}
      aria-hidden="true"
    >
      <span className="domo-avatar-antenna" />
      <span className="domo-avatar-face">
        <span className="domo-avatar-eye" />
        <span className="domo-avatar-eye" />
        <span className="domo-avatar-smile" />
      </span>
    </span>
  );
}
