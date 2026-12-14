// The account's events, one list for both places that show them: the
// Portfolio side column and the Trade screen's Account events tab. They
// read the same source and show the same rows (Trade leaves out the fills,
// which its Fills tab beside it lists), so one cannot say "No account
// events yet" while the other lists the session.

import type { OrdersClient } from '../client/orders';
import type { MarketStore } from '../store/market';
import { formatSimTime, showPrice, showQuantity } from '../units';
import { adlText, liquidationText } from './liquidation';
import { noteText } from './OpenTriggers';
import { rejectLine } from './rejects';
import { HISTORY_NOT_LOADED } from './RunStates';
import { settledText } from './settledText';
import styles from './Portfolio.module.css';
import ui from './ui.module.css';

const nameOf = (v: string | { readonly unknown: string | number }): string =>
  typeof v === 'string' ? v : `unknown ${String(v.unknown)}`;

// Event kinds in words (the column is uppercased): "Order rejected", not
// a run-together enum name.
const REJECTED = {
  order: 'Order rejected',
  replace: 'Replace rejected',
  cancel: 'Cancel rejected',
  edge: 'Edge rejected',
  session: 'Session rejected',
} as const;

/** One line of the account timeline. */
export interface TimelineEvent {
  readonly t: bigint | null;
  readonly kind: string;
  readonly tone: 'buy' | 'sell' | 'neutral';
  readonly detail: string;
  /** A longer text for the detail's title (a reject's reason in plain words). */
  readonly title?: string | undefined;
  readonly key: string;
}

/** One line of the account timeline. */
export interface TimelineEvent {
  readonly t: bigint | null;
  readonly kind: string;
  readonly tone: 'buy' | 'sell' | 'neutral';
  readonly detail: string;
  /** A longer text for the detail's title (a reject's reason in plain words). */
  readonly title?: string | undefined;
  readonly key: string;
}

/**
 * The account's events, newest first: fills (unless left out), rejections,
 * settlements, ADL closes, session-closed trigger cancels, the liquidation
 * state and the open session.
 */
export function accountTimeline(
  orders: OrdersClient,
  market: MarketStore,
  kept = 50,
  { fills = true }: { fills?: boolean } = {},
): TimelineEvent[] {
  const a = orders.account;
  const d = a.decimals();
  const out: TimelineEvent[] = [];
  for (const f of fills ? a.fillList() : []) {
    const i = market.instrument(f.instrument);
    out.push({
      t: f.t,
      kind: 'Fill',
      tone: 'neutral',
      key: `f${f.acctSeq.toString()}`,
      detail: `${f.orderId.toString()} ${nameOf(f.side).toUpperCase()} ${i ? showQuantity(f.qty, i.lot) : f.qty.toString()} @ ${i ? showPrice(f.price, i.tick) : f.price.toString()}${f.liquidity === undefined ? '' : ` ${f.liquidity}`}`,
    });
  }
  // A rejection's key is its own fields, not its place in the list: a new
  // rejection does not shift the keys of the ones already shown.
  const seen = new Map<string, number>();
  for (const r of a.rejectionList()) {
    const base = `r${r.kind}:${r.clOrdId.toString()}:${r.orderId.toString()}:${r.t === null ? '-' : r.t.toString()}`;
    const n = seen.get(base) ?? 0;
    seen.set(base, n + 1);
    out.push({
      t: r.t,
      kind: REJECTED[r.kind],
      tone: 'sell',
      key: n === 0 ? base : `${base}#${String(n)}`,
      detail: `${typeof r.reason === 'string' ? rejectLine(r.reason, r.text) : `unknown ${r.reason.unknown}`}${r.orderId === 0n ? '' : ` · order ${r.orderId.toString()}`}`,
    });
  }
  for (const s of a.settlements()) {
    out.push({
      t: s.t,
      kind: 'Settled',
      tone: 'neutral',
      key: `st${s.seq.toString()}:${String(s.instrument)}`,
      detail: settledText(market, s, d),
    });
  }
  for (const x of a.adlCloses()) {
    const i = market.instrument(x.instrument);
    out.push({
      t: x.t,
      kind: 'ADL close',
      tone: 'sell',
      key: `a${x.acctSeq.toString()}`,
      detail: adlText(x, i, d),
    });
  }
  // Triggers the venue cancelled when their order session closed (a reconnect closes it).
  for (const n of a.triggerEvents()) {
    if (n.what !== 'cancelled' || n.reason !== 'sessionClosed') continue;
    out.push({
      t: n.t,
      kind: 'Trigger cancelled',
      tone: 'sell',
      key: `tc${n.acctSeq.toString()}`,
      detail: noteText(market, n),
    });
  }
  const liq = a.liquidationView();
  if (liq !== null) {
    out.push({
      t: liq.t,
      kind: 'Liquidation',
      tone: 'sell',
      key: 'liq',
      detail: liquidationText(liq),
    });
  }
  // The open session, at the simulated time it opened: it sorts with the
  // rest (it had no time, so its row's time column was empty).
  const session = a.currentSession();
  if (session !== null) {
    out.push({
      t: a.sessionOpenedAt(),
      kind: 'Session',
      tone: 'neutral',
      key: 's',
      detail: `session ${String(session)} · acct ${String(orders.accountId() ?? '—')} · COD ${nameOf(a.sessionCod() ?? 'none')}`,
    });
  }
  out.sort((x, y) => (x.t === y.t ? 0 : x.t === null ? 1 : y.t === null ? -1 : x.t > y.t ? -1 : 1));
  return out.slice(0, kept);
}

/** The timeline's rows (time, kind, detail), or why there are none. */
export function TimelineList({
  list,
  loaded,
}: {
  list: readonly TimelineEvent[];
  loaded: boolean;
}) {
  if (list.length === 0) {
    return <p className={ui.empty}>{loaded ? 'No account events yet.' : HISTORY_NOT_LOADED}</p>;
  }
  return (
    <ol className={styles.timeline}>
      {list.map((e) => (
        <li key={e.key}>
          <span
            className={styles.timelineTime}
            title={e.t === null ? undefined : formatSimTime(e.t)}
          >
            {e.t === null ? '' : formatSimTime(e.t).slice(11, 19)}
          </span>
          <span>
            <span className={styles.eventChip} data-tone={e.tone}>
              {e.kind}
            </span>
            <span className={styles.timelineDetail} title={e.title}>
              {e.detail}
            </span>
          </span>
        </li>
      ))}
    </ol>
  );
}
