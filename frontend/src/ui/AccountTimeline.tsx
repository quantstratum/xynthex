// The account's events, one list for both places that show them: the
// Portfolio side column and the Trade screen's Account events tab. They
// read the same source and show the same rows, fills included (QA 79: Trade
// left the fills out, so after four fills it listed the session alone), so
// one cannot say "No account events yet" while the other lists the session.
//
// The source is the account store: live reports, and after a reload the
// replay the order session asks for when it opens (the gateway keeps the
// run's reports; a replay gap says where the kept ones start).
//
// "This instrument" keeps the events of that instrument and the account's
// own, which name none (the session, the liquidation state, an edge
// rejection): they concern every instrument, so they stay listed, and the
// panel says so under the list.

import type { OrdersClient } from '../client/orders';
import type { FillEvent } from '../store/account';
import type { MarketStore } from '../store/market';
import { formatSimTime, showPrice, showQuantity } from '../units';
import type { InstrumentId } from '../wire/messages';
import { legText } from './legs';
import { adlText, LIQUIDATION_ORDER_TITLE, liquidationText } from './liquidation';
import { noteText } from './OpenTriggers';
import { rejectLine } from './rejects';
import { cancelledText } from './RunStates';
import { settledAtRunStart, settledKey, settledText } from './settledText';
import { shortRunId } from './Shell';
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
  readonly tone: 'error' | 'sealing' | 'neutral';
  readonly detail: string;
  /** A longer text for the detail's title (a reject's reason in plain words). */
  readonly title?: string | undefined;
  readonly key: string;
  /** The instrument it is about; `null` for the account's own (the session, the liquidation). */
  readonly instrument: InstrumentId | null;
}

/**
 * A fill as a line that names its instrument (QA 82): "BUY 100
 * XYZ-20270108 @ 1,003.42 taker". Its order and trade are in the line's
 * title (`fillTitle`), so the line fits Portfolio's narrow column.
 */
export function fillText(market: MarketStore, f: FillEvent): string {
  const i = market.instrument(f.instrument);
  const qty = i ? showQuantity(f.qty, i.lot) : f.qty.toString();
  const price = i ? showPrice(f.price, i.tick) : f.price.toString();
  const symbol = i?.symbol ?? `instrument ${String(f.instrument)}`;
  const liq = f.liquidity === undefined ? '' : ` ${f.liquidity}`;
  const leg = f.positionSide === undefined ? '' : ` ${legText(f.side, f.positionSide)}`;
  return `${nameOf(f.side).toUpperCase()} ${qty} ${symbol}${leg} @ ${price}${liq}`;
}

/** A fill line's title: its order, its trade when the report names it, and the venue when it sent the order. */
export function fillTitle(f: FillEvent): string {
  const trade = f.tradeId === undefined ? '' : `, trade ${f.tradeId.toString()}`;
  const by = f.liquidation === true ? `. ${LIQUIDATION_ORDER_TITLE}` : '';
  return `Order ${f.orderId.toString()}${trade}${by}`;
}

/**
 * The account's events, newest first: fills, rejections, settlements, ADL
 * closes, cancelled triggers, what the last run's end cancelled,
 * the liquidation state and the open session. With `only`, the events of that instrument and the
 * account's own (no instrument), which stay listed.
 */
export function accountTimeline(
  orders: OrdersClient,
  market: MarketStore,
  kept = 50,
  { only = null }: { only?: InstrumentId | null } = {},
): TimelineEvent[] {
  const a = orders.account;
  const d = a.decimals();
  const out: TimelineEvent[] = [];
  for (const f of a.fillList()) {
    out.push({
      t: f.t,
      kind: f.liquidation === true ? 'Liquidation fill' : 'Fill',
      tone: 'neutral',
      key: `f${f.acctSeq.toString()}`,
      instrument: f.instrument,
      detail: fillText(market, f),
      title: fillTitle(f),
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
      tone: 'error',
      key: n === 0 ? base : `${base}#${String(n)}`,
      instrument: r.instrument ?? null,
      detail: `${typeof r.reason === 'string' ? rejectLine(r.reason, r.text) : `unknown ${r.reason.unknown}`}${r.orderId === 0n ? '' : ` · order ${r.orderId.toString()}`}`,
    });
  }
  for (const s of a.settlements()) {
    out.push({
      t: s.t,
      kind: 'Settled',
      tone: 'neutral',
      key: `st${settledKey(s)}`,
      // Settled at the run change: this run does not list it (ADR 0026).
      instrument: s.atRunStart === undefined ? s.instrument : null,
      detail: settledText(market, s, d),
    });
  }
  for (const x of a.adlCloses()) {
    const i = market.instrument(x.instrument);
    out.push({
      t: x.t,
      kind: 'ADL close',
      tone: 'error',
      key: `a${x.acctSeq.toString()}`,
      instrument: x.instrument,
      detail: adlText(x, i, d),
    });
  }
  // Every cancelled trigger with its reason (QA N60); one the owner asked for is not a warning.
  for (const n of a.triggerEvents()) {
    if (n.what !== 'cancelled') continue;
    out.push({
      t: n.t,
      kind: 'Trigger cancelled',
      tone: n.reason === 'requested' ? 'neutral' : 'error',
      key: `tc${n.acctSeq.toString()}`,
      instrument: n.row?.instrument ?? null,
      detail: noteText(market, n),
    });
  }
  // The orders, stops and take profits that ended with the last run (QA
  // N42), at this run's start: its reports are gone with that run.
  const change = orders.carriedFrom();
  const ended =
    change === null || change.held === null
      ? null
      : cancelledText(change.held, settledAtRunStart(a.settlements()));
  if (change !== null && ended !== null) {
    out.push({
      t: market.runStatus()?.startT ?? null,
      kind: 'Run change',
      tone: 'sealing',
      key: `rc${change.from}`,
      instrument: null,
      detail: `run ${shortRunId(change.from)} ended: ${ended}`,
    });
  }
  const liq = a.liquidationView();
  if (liq !== null) {
    out.push({
      t: liq.t,
      kind: 'Liquidation',
      tone: 'error',
      key: 'liq',
      instrument: null,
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
      instrument: null,
      detail: `session ${String(session)} · acct ${String(orders.accountId() ?? '—')} · COD ${nameOf(a.sessionCod() ?? 'none')}`,
    });
  }
  const shown =
    only === null ? out : out.filter((e) => e.instrument === null || e.instrument === only);
  shown.sort((x, y) =>
    x.t === y.t ? 0 : x.t === null ? 1 : y.t === null ? -1 : x.t > y.t ? -1 : 1,
  );
  return shown.slice(0, kept);
}

/** The timeline's rows (time, kind, detail), or why there are none. */
export function TimelineList({
  list,
  empty,
}: {
  list: readonly TimelineEvent[];
  /** What an empty list says. */
  empty: string;
}) {
  if (list.length === 0) {
    return <p className={ui.empty}>{empty}</p>;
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
