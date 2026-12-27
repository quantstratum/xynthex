// The account's open triggers (XM8-15b), from the account view: the
// snapshot and its `openTrigger` updates. A trigger of this session can be
// cancelled by its client id; another session's only from that session.
// The venue cancels a session's triggers when the session closes (a
// reconnect closes it): this client keeps what it knew and offers them again.
import { useEffect, useRef, useState } from 'react';
import type { OrdersClient, TriggerTicket } from '../client/orders';
import type { LostTrigger, TriggerNote, TriggerShape } from '../store/account';
import type { MarketStore } from '../store/market';
import { formatQuantity, showPrice } from '../units';
import type { TriggerRow } from '../wire/orders';
import type { InstrumentId, Unknown } from '../wire/messages';
import { ConfirmBar } from './ConfirmBar';
import { useStoreKey } from './hooks';
import { orderSide } from './sideBadge';
import { useAccountKey, useOrdersVersion } from './StopTab';
import { acrossText, sourceValue, triggerCrossed } from './triggerCross';
import { cancelName, cancelText, rejectText, triggerName } from './triggerText';
import ui from './ui.module.css';

const text = (v: string | Unknown): string => (typeof v === 'string' ? v : `unknown ${v.unknown}`);

const OP: Record<string, string> = { atOrAbove: '≥', atOrBelow: '≤' };

function Row({ orders, market, t }: { orders: OrdersClient; market: MarketStore; t: TriggerRow }) {
  const i = market.instrument(t.instrument);
  const own = t.session === orders.account.currentSession();
  const pending = orders.cancelTriggerPending(t.clOrdId);
  const price = (p: bigint) => (i === undefined ? p.toString() : showPrice(p as never, i.tick));
  const op = typeof t.op === 'string' ? (OP[t.op] ?? t.op) : text(t.op);
  const child =
    t.ordType === 'limit' ? `Limit ${price(t.price)} ${text(t.tif).toUpperCase()}` : 'Market';
  return (
    <tr>
      <td className={ui.text}>{i?.symbol ?? t.instrument}</td>
      <td>{orderSide(text(t.side), t.positionSide)}</td>
      <td className={ui.num}>
        {i === undefined ? t.qty.toString() : formatQuantity(t.qty, i.lot)}
      </td>
      <td className={ui.text}>
        {text(t.source)} {op} <span className={ui.num}>{price(t.level)}</span>
      </td>
      <td className={ui.text}>{child}</td>
      <td className={ui.text}>
        {[
          t.reduceOnly && t.positionSide === undefined ? 'reduce only' : null,
          t.oco === 0n ? null : `OCO ${t.oco.toString()}`,
        ]
          .filter((x) => x !== null)
          .join(', ')}
      </td>
      <td data-sticky="end">
        <button
          type="button"
          className={`${ui.button} ${ui.dangerOutline} ${ui.small}`}
          // Not disabled while pending: the focus stays on it until the row goes.
          aria-disabled={!own || pending}
          disabled={!own}
          title={own ? 'Cancel this trigger' : `Placed by session ${t.session}: cancel it there`}
          aria-label={cancelName(market, t)}
          onClick={() => {
            if (!pending) orders.cancelTrigger(t.clOrdId);
          }}
        >
          Cancel
        </button>
      </td>
    </tr>
  );
}

/** A trigger report in plain words, the trigger named by what it does. */
export function noteText(market: MarketStore, n: TriggerNote): string {
  const who =
    n.row !== null
      ? triggerName(market, n.row)
      : n.triggerId !== null
        ? `Trigger ${n.triggerId.toString()}`
        : `Trigger with client id ${n.clOrdId?.toString() ?? '?'}`;
  if (n.what === 'rejected') return `${who}: refused, ${rejectText(n.reason ?? '')}`;
  if (n.what === 'cancelled') return `${who}: ${cancelText(n.reason ?? '')}`;
  if (n.what === 'deferred') return `${who}: fired, its child waits for the market to open`;
  if (n.what === 'fired') return `${who}: ${firedText(market, n)}`;
  return `${who}: ${n.what}`;
}

/** "fired", with the child's quantity when known, and "of" the trigger's when clipped. */
function firedText(market: MarketStore, n: TriggerNote): string {
  const q = n.firedQty;
  if (q === undefined) return 'fired';
  const lot = n.row === null ? undefined : market.instrument(n.row.instrument)?.lot;
  if (n.row === null || lot === undefined) return `fired ${q.toString()} lots`;
  const shown = formatQuantity(q, lot);
  if (q >= n.row.qty) return `fired ${shown}`;
  const clip = n.row.reduceOnly ? ' (reduce-only clip)' : '';
  return `fired ${shown} of ${formatQuantity(n.row.qty, lot)}${clip}`;
}

export function OpenTriggers({
  orders,
  market,
  only = null,
  inTab = false,
}: {
  orders: OrdersClient;
  market: MarketStore;
  only?: InstrumentId | null;
  /** In a tab of its own, which names it: the heading is for screen readers. */
  inTab?: boolean;
}) {
  useOrdersVersion(orders);
  useAccountKey(orders, 'triggers');
  useAccountKey(orders, 'session');
  const rows = orders.account.openTriggers().filter((t) => only === null || t.instrument === only);
  const notes = orders.account.triggerEvents().slice(0, 5);
  const section = useRef<HTMLElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  // A cancelled row leaves with its focused Cancel: the focus goes to the
  // Cancel now in its place, else the one above, else the heading.
  const at = useRef<number | null>(null);
  useEffect(() => {
    const n = at.current;
    if (n === null) return;
    const now = document.activeElement;
    if (now !== null && now !== document.body) return;
    at.current = null;
    const cancels = [
      ...(section.current?.querySelectorAll<HTMLButtonElement>('tbody button:not(:disabled)') ??
        []),
    ];
    (cancels[Math.min(n, cancels.length - 1)] ?? heading.current)?.focus();
  }, [rows.length]);
  return (
    <section
      ref={section}
      aria-label="open triggers"
      onFocus={(e) => {
        const b = e.target.closest('tbody tr');
        at.current = b === null ? null : [...(b.parentElement?.children ?? [])].indexOf(b);
      }}
    >
      {/* The open triggers have their own h2, as each Portfolio panel. */}
      <div className={inTab ? ui.srOnly : `${ui.tabs} ${ui.flush}`}>
        <h2 ref={heading} tabIndex={-1} className={`${ui.tab} ${ui.tabHeading}`}>
          Open triggers
        </h2>
      </div>
      {rows.length === 0 ? (
        <p className={ui.empty}>No open triggers</p>
      ) : (
        <table className={ui.table}>
          <thead>
            <tr>
              <th className={ui.text}>Instrument</th>
              <th className={ui.text}>Side</th>
              <th>Qty</th>
              <th className={ui.text}>Trigger</th>
              <th className={ui.text}>Child</th>
              <th className={ui.text}>Flags</th>
              <th data-sticky="end" />
            </tr>
          </thead>
          <tbody>
            {rows.map((t) => (
              <Row key={t.triggerId.toString()} orders={orders} market={market} t={t} />
            ))}
          </tbody>
        </table>
      )}
      {/* Always in the page, so a new report is announced (a polite live region). */}
      <ul className={ui.caption} aria-label="trigger events" aria-live="polite">
        {notes.map((n) => (
          <li key={n.acctSeq.toString()}>{noteText(market, n)}</li>
        ))}
      </ul>
    </section>
  );
}

/** A lost trigger as a ticket to place again, or `null` when a field is unknown to this build. */
export function ticketOf(r: TriggerShape): TriggerTicket | null {
  if (
    typeof r.side !== 'string' ||
    typeof r.source !== 'string' ||
    typeof r.op !== 'string' ||
    typeof r.ordType !== 'string' ||
    typeof r.tif !== 'string'
  ) {
    return null;
  }
  return {
    instrument: r.instrument,
    side: r.side,
    qty: r.qty,
    source: r.source,
    op: r.op,
    level: r.level,
    ordType: r.ordType,
    price: r.price,
    tif: r.tif === '' ? 'gtc' : r.tif,
    reduceOnly: r.reduceOnly,
    ...(r.positionSide === undefined ? {} : { positionSide: r.positionSide }),
  };
}

/**
 * The lost triggers in groups to send: an OCO pair together, the others
 * alone. A group number is the first leg's client id, and client ids
 * restart in each session: the key is the session and the number.
 */
export function lostGroups(lost: readonly LostTrigger[]): LostTrigger[][] {
  const pairs = new Map<string, LostTrigger[]>();
  const out: LostTrigger[][] = [];
  for (const l of lost) {
    if (l.row.oco === 0n) {
      out.push([l]);
      continue;
    }
    const key = `${String(l.session)}:${l.row.oco.toString()}`;
    const g = pairs.get(key);
    if (g === undefined) {
      const fresh = [l];
      pairs.set(key, fresh);
      out.push(fresh);
    } else {
      g.push(l);
    }
  }
  return out;
}

/** How long the "Placed again" note stays, in ms. */
export const NOTE_MS = 6000;

/** A lost trigger's state beside its name. */
function lostState(l: LostTrigger): string {
  if (!l.sure)
    return ' (gone while disconnected: it may have fired, so it cannot be re-placed here; check the fills and place it again from the Stop form if it did not fire)';
  if (ticketOf(l.row) === null) return ' (not placeable by this build)';
  if (l.sending) return ' (sent again, waiting for the venue)';
  if (l.failed !== null && /^(Held|Not placed)/.test(l.failed)) return ` (${l.failed})`;
  if (l.unsettled)
    return ` (not placed again: ${rejectText(l.failed ?? '')}; held until its paired leg is gone)`;
  if (l.failed !== null) return ` (not placed again: ${rejectText(l.failed)})`;
  return '';
}

/**
 * The triggers the venue cancelled when one of this tab's order sessions
 * closed, with Re-place: fresh client ids, each OCO pair whole, a confirm
 * for any already across. Each leaves the list when the venue accepts it.
 */
export function LostTriggers({ orders, market }: { orders: OrdersClient; market: MarketStore }) {
  useOrdersVersion(orders);
  useAccountKey(orders, 'triggers');
  useAccountKey(orders, 'session');
  useStoreKey(market, 'connection');
  const [confirm, setConfirm] = useState<string[] | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const opener = useRef<HTMLButtonElement>(null);
  // The note goes after a few seconds.
  useEffect(() => {
    if (note === null) return;
    const t = setTimeout(() => {
      setNote(null);
    }, NOTE_MS);
    return () => {
      clearTimeout(t);
    };
  }, [note]);
  const lost = orders.account.lostTriggers();
  if (lost.length === 0 && note === null) return null;
  const live = orders.account.sessionState() === 'open' && !orders.account.runEnded();
  // Whole groups only: a pair goes out with both legs or not at all.
  const placeableGroups = lostGroups(lost).filter((g) =>
    g.every((l) => l.sure && !l.sending && !l.unsettled && ticketOf(l.row) !== null),
  );
  const placeable = placeableGroups.flat();
  const across = placeable.flatMap((l) => {
    const i = market.instrument(l.row.instrument);
    const t = ticketOf(l.row);
    if (i === undefined || t === null) return [];
    const now = sourceValue(market, i, t.source);
    if (now === null || !triggerCrossed(t.op, t.level, i, now)) return [];
    return [`${triggerName(market, l.row)}: ${acrossText(t.source)}`];
  });
  const send = () => {
    setConfirm(null);
    const groups = placeableGroups;
    const result = orders.placeAgain(
      groups.map((g) =>
        g.map((l) => ticketOf(l.row)).filter((t): t is TriggerTicket => t !== null),
      ),
    );
    const session = orders.account.currentSession() ?? 0;
    let sent = 0;
    groups.forEach((g, n) => {
      const r = result[n];
      if (r === undefined) return;
      if (typeof r === 'string') {
        for (const l of g) orders.account.notPlacedAgain(l.triggerId, r);
        return;
      }
      orders.account.placedAgain(
        session,
        g.flatMap((l, k) => {
          const clOrdId = r[k];
          return clOrdId === undefined ? [] : [{ lostId: l.triggerId, clOrdId }];
        }),
      );
      sent += g.length;
    });
    const all = groups.reduce((n, g) => n + g.length, 0);
    setNote(
      sent === all
        ? `Sent again: ${String(sent)}; each leaves this list when the venue accepts it`
        : `Sent again: ${String(sent)} of ${String(all)}; the reason is beside each one not sent`,
    );
  };
  const n = lost.length;
  return (
    <div className={ui.notice} role="status" aria-label="cancelled triggers">
      {n > 0 && (
        <>
          <strong>
            {n === 1
              ? '1 stop or TP/SL was cancelled when the order session closed'
              : `${String(n)} stops and TP/SL were cancelled when the order session closed`}
          </strong>
          <ul className={ui.caption}>
            {lost.map((l) => (
              <li key={l.triggerId.toString()}>
                {triggerName(market, l.row)}
                {lostState(l)}
              </li>
            ))}
          </ul>
          <span className={ui.row}>
            <button
              ref={opener}
              type="button"
              className={`${ui.button} ${ui.small}`}
              aria-disabled={!live || placeable.length === 0 || orders.pending('placeTrigger')}
              disabled={!live || placeable.length === 0}
              title={
                live ? 'Place them again with fresh client ids' : 'Reopen the order session first'
              }
              onClick={() => {
                if (orders.pending('placeTrigger')) return;
                setNote(null);
                if (across.length > 0) setConfirm(across);
                else send();
              }}
            >
              Re-place
            </button>
            <button
              type="button"
              className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
              onClick={() => {
                setNote(null);
                setConfirm(null);
                orders.account.dismissLost(lost.map((l) => l.triggerId));
              }}
            >
              Dismiss
            </button>
          </span>
          {confirm !== null && (
            <ConfirmBar
              text="Some are already across their level"
              detail={confirm}
              action="Re-place anyway"
              openerRef={opener}
              onConfirm={send}
              onCancel={() => {
                setConfirm(null);
              }}
            />
          )}
        </>
      )}
      {note !== null && <span className={ui.caption}>{note}</span>}
    </div>
  );
}
