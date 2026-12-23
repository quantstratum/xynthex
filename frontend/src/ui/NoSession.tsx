// The app with no order session (QA N45): the ticket offers to open one
// where it is on screen, but the chain with no contract chosen and the
// portfolio have no ticket, and a live market there looked like one the
// user could trade. This notice says it there, with the same button.

import type { OrdersClient } from '../client/orders';
import type { RunPhase } from '../store/run';
import { Icon } from './Icon';
import { reconnectOffers, useAccountKey, useOrdersVersion } from './RunStates';
import styles from './RunStates.module.css';
import { busyCause, TAKE_OVER_NOTE, useRetryLeft } from './Trading';
import ui from './ui.module.css';

/** The account could trade now, but has no order session here and none is being opened. */
export function withoutSession(orders: OrdersClient, phase: RunPhase): boolean {
  const st = orders.account.sessionState();
  return (
    phase === 'live' &&
    orders.accountId() !== null &&
    orders.connectionState() === 'open' &&
    !orders.account.runEnded() &&
    !orders.reopening() &&
    (st === 'none' || st === 'closed')
  );
}

export function NoSessionNotice({
  orders,
  phase,
  ticket,
}: {
  orders: OrdersClient;
  phase: RunPhase;
  /** The order ticket is on screen: it says so and has the button. */
  ticket: boolean;
}) {
  useOrdersVersion(orders);
  useAccountKey(orders, 'session');
  const left = useRetryLeft(orders);
  // After a reconnect inside a run its own banner offers the reopen.
  if (ticket || !withoutSession(orders, phase) || reconnectOffers(orders)) return null;
  const refusal = orders.logonRefusal();
  const busy = orders.openRetryAt() !== null;
  const held = refusal === 'SessionLimit';
  const why = orders.takenOver()
    ? 'Your order session was taken over by another tab or device. Open it here again to trade from this tab.'
    : refusal !== null
      ? `It was refused (${refusal})${busy ? `: ${busyCause(refusal)}` : ''}.`
      : orders.hadSession()
        ? 'Prices are live, but orders cannot be sent until you reopen it.'
        : 'Prices are live, but orders cannot be sent until you open one.';
  const next =
    left === 0
      ? ''
      : orders.busyRetrying()
        ? ` Trying again in ${String(left)} s.`
        : ` It can be tried again in ${String(left)} s.`;
  return (
    <div className={styles.banner}>
      <span className={styles.bannerIcon} aria-hidden="true">
        <Icon name="warning" />
      </span>
      <span className={styles.bannerText}>
        {/* The countdown changes every second: it is not announced. */}
        <span role="status" aria-label="no order session" className={ui.heading}>
          No order session: you cannot trade
        </span>
        <span className={`${ui.caption} ${ui.secondary}`}>
          {why}
          {next}
        </span>
      </span>
      <button
        type="button"
        className={`${ui.button} ${ui.small}`}
        {...(held ? { title: TAKE_OVER_NOTE } : {})}
        onClick={() => {
          if (held) orders.takeOverSession(orders.preferredCod());
          else orders.retryOpenNow();
        }}
      >
        {held
          ? 'Take over session'
          : orders.hadSession()
            ? 'Reopen order session'
            : 'Open order session'}
      </button>
    </div>
  );
}
