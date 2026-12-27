// The account's position mode (ADR 0028) in Account: one net position per
// instrument, or a long and a short leg at once in each derivative.
import { useId, useState } from 'react';
import type { OrdersClient } from '../client/orders';
import type { PositionMode } from '../wire/orders';
import { useAccountKey, useOrdersVersion } from './StopTab';
import styles from './AccountModal.module.css';
import ui from './ui.module.css';

const MODES: readonly { readonly mode: PositionMode; readonly text: string }[] = [
  { mode: 'oneWay', text: 'One way' },
  { mode: 'hedge', text: 'Hedge' },
];

export const POSITION_MODE_HELP =
  'One way: one net position per instrument. Hedge: a long and a short at once in each derivative, and each order opens or closes one of them. Margin is on the net of the two. Over FIX, SBE and the API each order on a derivative must say which one it opens or closes.';

/** Why the mode did not change, with what to do about it. */
const REFUSED: Readonly<Record<string, string>> = {
  OpenPosition: 'Not changed: close your derivative positions first.',
  LiveOrder: 'Not changed: cancel your open orders on derivatives first.',
  OpenTrigger: 'Not changed: cancel your open stops and TP/SL first.',
  UnknownAccount: 'Not changed: this account cannot set it.',
};

export function PositionModeSection({ orders }: { orders: OrdersClient }) {
  useOrdersVersion(orders);
  useAccountKey(orders, 'session');
  useAccountKey(orders, 'positions');
  const id = useId();
  const [asked, setAsked] = useState<string | null>(null);
  const [unsent, setUnsent] = useState(false);
  const mode = orders.account.positionMode();
  const live = orders.account.sessionState() === 'open' && !orders.account.runEnded();
  const request = asked === null ? undefined : orders.request(asked);
  const pending = orders.pending('setPositionMode');
  const problem = unsent
    ? 'Not sent: the connection failed. Try again.'
    : request?.state === 'rejected'
      ? (REFUSED[request.reason ?? ''] ?? `Not changed: ${request.reason ?? 'refused'}.`)
      : request?.state === 'unconfirmed'
        ? 'Not confirmed: the connection was lost before the answer.'
        : null;
  const note =
    problem ??
    (pending
      ? 'Changing…'
      : !live
        ? 'Open an order session to change it.'
        : request?.state === 'accepted'
          ? 'Changed. It stays from run to run.'
          : 'It can change while no derivative position, order or stop is open.');
  return (
    <section className={styles.section} aria-labelledby={`${id}-title`}>
      <h3 id={`${id}-title`} className={`${ui.label} ${ui.secondary} ${styles.h3}`}>
        Position mode
      </h3>
      <div
        className={ui.segment}
        role="group"
        aria-label="Position mode"
        aria-describedby={`${id}-help ${id}-note`}
      >
        {MODES.map((m) => (
          <button
            key={m.mode}
            type="button"
            className={ui.segmentTab}
            aria-pressed={mode === m.mode}
            disabled={!live}
            // Not disabled while the answer is pending: the focus stays on it.
            aria-disabled={!live || pending}
            onClick={() => {
              if (pending || mode === m.mode) return;
              const req = orders.setPositionMode(m.mode);
              setAsked(req);
              setUnsent(req === null);
            }}
          >
            {m.text}
          </button>
        ))}
      </div>
      <p id={`${id}-help`} className={`${ui.caption} ${ui.muted} ${styles.help}`}>
        {POSITION_MODE_HELP}
      </p>
      {/* One line, never empty: nothing under it moves with an answer. */}
      <p
        id={`${id}-note`}
        role="status"
        className={`${ui.caption} ${problem === null ? ui.secondary : ui.fieldError} ${styles.help}`}
      >
        {note}
      </p>
    </section>
  );
}
