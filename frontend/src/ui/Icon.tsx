// The design's 16 px stroke icons (files in `icons/`, as exported). Each is
// drawn as a mask over `currentColor`, so it takes the text colour of its
// place, as the design recolours them ("recolor via stroke override").
// The mask is sized to the box (`mask-size: contain`), so `size` scales the
// drawing, not only the box around it.
import candles from './icons/candles.svg';
import chartLine from './icons/chart-line.svg';
import check from './icons/check.svg';
import clock from './icons/clock.svg';
import close from './icons/close.svg';
import chevronDown from './icons/chevron-down.svg';
import crosshair from './icons/crosshair.svg';
import expand from './icons/expand.svg';
import eye from './icons/eye.svg';
import fib from './icons/fib.svg';
import horizontalLine from './icons/horizontal-line.svg';
import info from './icons/info.svg';
import layout from './icons/layout.svg';
import list from './icons/list.svg';
import lock from './icons/lock.svg';
import magnet from './icons/magnet.svg';
import measure from './icons/measure.svg';
import menu from './icons/menu.svg';
import minus from './icons/minus.svg';
import plus from './icons/plus.svg';
import rectangle from './icons/rectangle.svg';
import seal from './icons/seal.svg';
import signal from './icons/signal.svg';
import sliders from './icons/sliders.svg';
import spinner from './icons/spinner.svg';
import star from './icons/star.svg';
import text from './icons/text.svg';
import trash from './icons/trash.svg';
import trendline from './icons/trendline.svg';
import user from './icons/user.svg';
import warning from './icons/warning.svg';
import styles from './ui.module.css';

const ICONS = {
  candles,
  'chart-line': chartLine,
  check,
  clock,
  close,
  'chevron-down': chevronDown,
  crosshair,
  expand,
  eye,
  fib,
  'horizontal-line': horizontalLine,
  info,
  layout,
  list,
  lock,
  magnet,
  measure,
  menu,
  minus,
  plus,
  rectangle,
  seal,
  signal,
  sliders,
  spinner,
  star,
  text,
  trash,
  trendline,
  user,
  warning,
} as const;

export type IconName = keyof typeof ICONS;

export function Icon({ name, size = 16 }: { name: IconName; size?: number }) {
  const url = `url("${ICONS[name]}")`;
  return (
    <span
      aria-hidden="true"
      className={styles.icon}
      style={{ width: size, height: size, maskImage: url, WebkitMaskImage: url }}
    />
  );
}
