import { legText } from './legs';
import type { PositionSide } from '../wire/orders';
import ui from './ui.module.css';

/** A side as the tables draw it: buy and long green, sell and short red. */
export const sideBadge = (side: string) => (
  <span className={`${ui.badge} ${side === 'buy' || side === 'long' ? ui.badgeBuy : ui.badgeSell}`}>
    {side}
  </span>
);

/** An order's side and, when it names a leg (ADR 0028), what it does to it: "buy close short". */
export const orderSide = (side: string, leg: PositionSide | undefined) =>
  leg === undefined ? (
    sideBadge(side)
  ) : (
    <span className={ui.sideLeg}>
      {sideBadge(side)}{' '}
      <span className={`${ui.caption} ${ui.secondary}`}>{legText(side, leg)}</span>
    </span>
  );
