import ui from './ui.module.css';

/** A side as the tables draw it: buy and long green, sell and short red. */
export const sideBadge = (side: string) => (
  <span className={`${ui.badge} ${side === 'buy' || side === 'long' ? ui.badgeBuy : ui.badgeSell}`}>
    {side}
  </span>
);
