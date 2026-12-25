// Take profit and stop loss on a position (XM8-15b): two reduce-only
// market triggers on the closing side in one OCO group, so the venue
// cancels the other when one fires.
import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type RefObject,
} from 'react';
import { createPortal } from 'react-dom';
import type { OrdersClient, TriggerTicket } from '../client/orders';
import type { Instrument, MarketStore } from '../store/market';
import {
  formatQuantity,
  parsePrice,
  parseQuantity,
  showPrice,
  showQuantity,
  UnitsError,
  type Lots,
  type Ticks,
} from '../units';
import { priceProblem, qtyShapeProblem, tpSlLevelsProblem } from './fieldProblems';
import { sizeProblem } from './sizeLimits';
import type { TriggerSource } from '../wire/orders';
import { ConfirmBar } from './ConfirmBar';
import { triggerClosed } from '../store/run';
import { Icon } from './Icon';
import { useStoreKey } from './hooks';
import { loopTab, tabStops, usePopover } from './popover';
import { triggerOp, useAccountKey, useOrdersVersion } from './StopTab';
import { acrossText, showValue, sourceValue, triggerCrossed } from './triggerCross';
import { cancelName, protecting, rejectText, triggerShort } from './triggerText';
import popover from './popover.module.css';
import ui from './ui.module.css';

/**
 * The quantity a pair protects by default: the whole position, or the max
 * order size when the position is larger (protected in parts).
 */
export function tpSlDefaultQty(i: Instrument, lots: bigint): Lots {
  const size = lots > 0n ? lots : -lots;
  return (size > i.maxQty ? i.maxQty : size) as Lots;
}

/**
 * The most a leg closes, as the app writes a quantity: the quantity field,
 * never more than the position (QA 47: "at most 2", not the 10,052 typed
 * on a position of 2); "the quantity" while the field is not one.
 */
export function capText(i: Instrument, lots: bigint, qty: string): string {
  const size = (lots < 0n ? -lots : lots) as Lots;
  try {
    const q = parseQuantity(qty, i.lot);
    return showQuantity(q > size ? size : q, i.lot);
  } catch (e) {
    if (e instanceof UnitsError) return 'the quantity';
    throw e;
  }
}

/**
 * Why the quantity field can't be sent for a position of `lots` (signed),
 * or `null`: blank, not a multiple of the lot, more than the position
 * (QA 47), or outside the size limits.
 */
export function tpSlQtyProblem(i: Instrument, lots: bigint, qtyText: string): string | null {
  if (qtyText.trim() === '') return 'Enter a quantity';
  // The ticket's checks and sentences first (QA 77): not a number, 0 or
  // below, off the lot.
  const shape = qtyShapeProblem(i, qtyText);
  if (shape !== null) return shape;
  const qty = parseQuantity(qtyText, i.lot);
  const size = (lots < 0n ? -lots : lots) as Lots;
  if (qty > size) return `Quantity must be at most the position (${showQuantity(size, i.lot)})`;
  // The venue checks the size limits at placement (CORE 8.3.5): the
  // popover never sends a pair it would refuse.
  return sizeProblem(i, qty, { position: lots, side: lots > 0n ? 'sell' : 'buy', atMarket: false });
}

/**
 * Why a TP or SL price field can't be sent, or `null`: blank is no leg;
 * otherwise the ticket's price check and sentence (QA 77), the text read
 * exactly as typed (thousands separators only as the app writes them,
 * "1,000.50"; never a sign, an exponent or a comma decimal).
 */
export function tpSlPriceProblem(i: Instrument, text: string): string | null {
  return text.trim() === '' ? null : priceProblem(i, text);
}

/** Whether a TP or SL price field can be sent: blank (no leg) or a price on the tick above 0. */
export function tpSlPriceOk(i: Instrument, text: string): boolean {
  return tpSlPriceProblem(i, text) === null;
}

/** Said when the venue refused one leg of a TP/SL pair: the other leg is cancelled. */
export const pairRefusalText = (reason: string): string =>
  `TP/SL not placed: the venue refused one leg (${rejectText(reason)}), so the other leg is cancelled`;

/** The note for a position above the max order size, or `null`. */
export function tpSlPartsNote(i: Instrument, lots: bigint): string | null {
  const size = (lots > 0n ? lots : -lots) as Lots;
  if (size <= i.maxQty) return null;
  return `The position (${showQuantity(size, i.lot)}) is larger than the max order size (${showQuantity(i.maxQty, i.lot)}): protect it in parts, up to ${showQuantity(i.maxQty, i.lot)} per pair.`;
}

/**
 * The pair for a position of `lots` (signed), or why not: the closing side,
 * reduce only, for `qty` (the whole position by default; at most the max
 * order size, and below the min only for the whole position). A blank
 * price leaves its leg out.
 */
export function tpSlTickets(
  i: Instrument,
  lots: bigint,
  tp: string,
  sl: string,
  source: TriggerSource,
  qtyText: string | null = null,
): TriggerTicket[] | string {
  if (lots === 0n) return 'No position to protect';
  const side = lots > 0n ? 'sell' : 'buy';
  const whole = formatQuantity((lots > 0n ? lots : -lots) as Lots, i.lot);
  const problem = tpSlQtyProblem(i, lots, qtyText ?? whole);
  if (problem !== null) return problem;
  const none = tpSlLevelsProblem(tp, sl);
  if (none !== null) return none;
  const qty = parseQuantity(qtyText ?? whole, i.lot);
  const leg = (text: string, kind: 'stop' | 'takeProfit'): TriggerTicket | string | null => {
    if (text.trim() === '') return null;
    const problem = priceProblem(i, text);
    if (problem !== null) return problem;
    // On the tick and above 0: checked just above.
    const level: Ticks = parsePrice(text, i.tick);
    return {
      instrument: i.id,
      side,
      qty,
      source,
      op: triggerOp(kind, side),
      level,
      ordType: 'market',
      price: 0n as Ticks,
      tif: 'gtc',
      reduceOnly: true,
    };
  };
  const out: TriggerTicket[] = [];
  for (const l of [leg(tp, 'takeProfit'), leg(sl, 'stop')]) {
    if (typeof l === 'string') return l;
    if (l !== null) out.push(l);
  }
  return out;
}

/**
 * The legs of a pair that are already across their level: they fire at
 * the source's next value. Each as "Take profit 1600: mark 1650 now".
 */
export function legsAcross(
  market: MarketStore,
  i: Instrument,
  legs: readonly TriggerTicket[],
): string[] {
  const out: string[] = [];
  for (const t of legs) {
    const now = sourceValue(market, i, t.source);
    if (now === null || !triggerCrossed(t.op, t.level, i, now)) continue;
    const kind = t.op === triggerOp('takeProfit', t.side) ? 'Take profit' : 'Stop loss';
    out.push(
      `${kind} ${showPrice(t.level, i.tick)}: ${t.source} ${showValue(now, i, t.level)} now`,
    );
  }
  return out;
}

/** The pair's fields, their check and Place: in the row's popover and in the Stop tab. */
export function TpSlFields({
  orders,
  market,
  instrument: i,
  lots,
  source = 'mark',
  onSent,
  paired = false,
}: {
  orders: OrdersClient;
  market: MarketStore;
  instrument: Instrument;
  lots: bigint;
  source?: TriggerSource;
  onSent?: () => void;
  /** Take profit and Stop loss side by side (the Stop tab). */
  paired?: boolean;
}) {
  useOrdersVersion(orders);
  useStoreKey(market, `trades:${i.id}`);
  useStoreKey(market, `mark:${i.id}`);
  useStoreKey(market, 'connection');
  const [tp, setTp] = useState('');
  const [sl, setSl] = useState('');
  const [qty, setQty] = useState(() => formatQuantity(tpSlDefaultQty(i, lots), i.lot));
  const qtyId = useId();
  const qtyProblemId = useId();
  const tpProblemId = useId();
  const slProblemId = useId();
  const formLineId = useId();
  const parts = tpSlPartsNote(i, lots);
  const [note, setNote] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<string[] | null>(null);
  const place = useRef<HTMLButtonElement>(null);
  const tpId = useId();
  const slId = useId();
  // Closed on a settling or expired instrument, as the ticket says it.
  const shut = triggerClosed(i.status);
  const live =
    orders.account.sessionState() === 'open' && !orders.account.runEnded() && shut === null;
  const t = tpSlTickets(i, lots, tp, sl, source, qty);
  const across = typeof t === 'string' ? [] : legsAcross(market, i, t);
  // Each field is checked as it is typed, with the ticket's checks and
  // sentences, and its problem said on its own line under it (QA 77); a
  // blank field waits for Place. A price is kept as typed (QA 73: "-5.5e3"
  // or "1,0.5" is refused, never read as another number).
  const qtyBad = qty.trim() === '' ? null : tpSlQtyProblem(i, lots, qty);
  const tpBad = tpSlPriceProblem(i, tp);
  const slBad = tpSlPriceProblem(i, sl);
  // Place waits while a field holds text that is wrong, as the ticket's submit does.
  const fieldBad = tpBad ?? slBad ?? qtyBad;
  // And while both levels are blank (QA 78): nothing to place. Said on the
  // form's own line, kept when empty, and as Place's title.
  const empty = tpSlLevelsProblem(tp, sl);
  const blocked = fieldBad ?? empty;
  // Why Place waits, said whole on the form's line under it and in its
  // title, the field named (QA 39 N16): a field's own line is one line
  // high and cut with an ellipsis where the field is narrow (the Stop
  // tab's pair), which lost "the tick 0.01".
  const named = (field: string, problem: string) => problem.replace(/^Price\b/, `${field} price`);
  const why =
    tpBad !== null
      ? named('Take profit', tpBad)
      : slBad !== null
        ? named('Stop loss', slBad)
        : (qtyBad ?? empty);
  // A field's line, kept when empty: one line high, so nothing under it
  // moves as a problem comes and goes; the whole sentence is its title.
  const line = (id: string, problem: string | null) => (
    <span
      id={id}
      className={`${ui.caption} ${ui.fieldError} ${ui.fieldLine}`}
      aria-live="polite"
      {...(problem === null ? {} : { title: problem })}
    >
      {problem}
    </span>
  );
  const send = () => {
    setConfirm(null);
    if (typeof t === 'string') {
      setNote(t);
      return;
    }
    const [a, b] = t;
    const sent =
      a !== undefined && b !== undefined
        ? orders.placeOco(a, b)
        : a !== undefined && orders.placeTrigger(a) !== null
          ? 1
          : 0;
    setNote(
      sent === t.length
        ? 'Sent'
        : 'Not sent: no open session, a placement is pending, or the connection failed (a first leg sent is cancelled)',
    );
    if (sent === t.length) onSent?.();
  };
  // The two prices: stacked in the row's popover; side by side in the
  // Stop tab (`paired`), where each keeps its problem line and the form
  // still fits the ticket at 1440 x 757.
  const prices = (
    <>
      <div className={ui.field}>
        <label className={ui.fieldLabel} htmlFor={tpId}>
          <span>Take profit</span>
          <span className={ui.fieldHint}>{source}</span>
        </label>
        <span className={ui.inputBox}>
          <input
            id={tpId}
            aria-label="take profit price"
            inputMode="decimal"
            aria-invalid={tpBad !== null}
            aria-describedby={tpBad === null ? undefined : tpProblemId}
            value={tp}
            onChange={(e) => {
              setTp(e.target.value);
            }}
          />
        </span>
        {line(tpProblemId, tpBad)}
      </div>
      <div className={ui.field}>
        <label className={ui.fieldLabel} htmlFor={slId}>
          <span>Stop loss</span>
          <span className={ui.fieldHint}>{source}</span>
        </label>
        <span className={ui.inputBox}>
          <input
            id={slId}
            aria-label="stop loss price"
            inputMode="decimal"
            aria-invalid={slBad !== null}
            aria-describedby={slBad === null ? undefined : slProblemId}
            value={sl}
            onChange={(e) => {
              setSl(e.target.value);
            }}
          />
        </span>
        {line(slProblemId, slBad)}
      </div>
    </>
  );
  return (
    <div
      role="group"
      className={ui.field}
      aria-label={`TP/SL fields ${i.symbol}`}
      onKeyDown={(e) => {
        // Enter in a price places the pair (no nested form inside the Stop form).
        if (e.key !== 'Enter' || !(e.target instanceof HTMLInputElement)) return;
        e.preventDefault();
        e.stopPropagation();
        place.current?.click();
      }}
    >
      {paired ? <div className={ui.fieldRow}>{prices}</div> : prices}
      <div className={ui.field}>
        <label className={ui.fieldLabel} htmlFor={qtyId}>
          <span>Quantity</span>
        </label>
        <span className={ui.inputBox}>
          <input
            id={qtyId}
            aria-label="TP/SL quantity"
            inputMode="decimal"
            aria-invalid={qtyBad !== null}
            aria-describedby={qtyBad === null ? undefined : qtyProblemId}
            value={qty}
            onChange={(e) => {
              setQty(e.target.value);
            }}
          />
        </span>
        {line(qtyProblemId, qtyBad)}
      </div>
      {parts !== null && (
        <span className={ui.caption} role="status">
          {parts}
        </span>
      )}
      <span className={ui.caption}>
        Each leg closes up to the position at fire time, at most {capText(i, lots, qty)}.
      </span>
      {across.length > 0 && confirm === null && (
        <strong className={ui.noticeError} role="alert">
          <Icon name="warning" size={12} /> {acrossText(source)}: {across.join('; ')}.
        </strong>
      )}
      <button
        ref={place}
        type="button"
        className={`${ui.button} ${ui.small}`}
        aria-disabled={!live || orders.pending('placeTrigger') || blocked !== null}
        disabled={!live || blocked !== null}
        title={why ?? undefined}
        aria-describedby={why === null ? undefined : formLineId}
        onClick={() => {
          if (orders.pending('placeTrigger') || blocked !== null) return;
          if (across.length > 0) setConfirm(across);
          else send();
        }}
      >
        Place TP/SL
      </button>
      {/* The form's line under Place, kept when empty (QA 78): why Place
          waits, in full; a field's problem may wrap to a second line (N16). */}
      <span
        id={formLineId}
        className={`${ui.caption} ${fieldBad === null ? ui.muted : `${ui.fieldError} ${ui.fieldLineWrap}`} ${ui.fieldLine}`}
        aria-live="polite"
        {...(why === null ? {} : { title: why })}
      >
        {why}
      </span>
      {shut !== null && (
        <p className={ui.muted} role="status">
          {shut}
        </p>
      )}
      {confirm !== null && (
        <ConfirmBar
          text={acrossText(source)}
          detail={confirm}
          action="Place anyway"
          openerRef={place}
          onConfirm={send}
          onCancel={() => {
            setConfirm(null);
          }}
        />
      )}
      {note !== null && (
        <span className={ui.caption} role="status">
          {note}
        </span>
      )}
    </div>
  );
}

/**
 * Where the popover goes for its button: below, or above near the bottom;
 * never past the window. Above, it is first laid out from its bottom edge
 * (its height unknown); once measured (`height`) its top is pinned, so a
 * line that comes or goes inside it (the "Already across" warning, a
 * field's problem) grows it downward and never moves the fields under the
 * pointer (QA 47).
 */
export function tpSlPlace(
  r: Pick<DOMRect, 'top' | 'bottom' | 'right'>,
  win: { readonly innerWidth: number; readonly innerHeight: number },
  height: number | null = null,
): CSSProperties {
  const below = win.innerHeight - r.bottom - 12;
  const above = r.top - 12;
  const up = below < 280 && above > below;
  const box = {
    position: 'fixed',
    left: 'auto',
    right: Math.max(8, win.innerWidth - r.right),
    // The padding and border are in its size: on a phone its end was past the window.
    boxSizing: 'border-box',
    width: 266,
    maxWidth: 'calc(100vw - 16px)',
    overflowY: 'auto',
    padding: 12,
  } as const;
  if (!up) return { ...box, top: r.bottom + 4, bottom: 'auto', maxHeight: Math.max(120, below) };
  if (height === null)
    return {
      ...box,
      top: 'auto',
      bottom: win.innerHeight - r.top + 4,
      maxHeight: Math.max(120, above),
    };
  const top = Math.max(8, r.top - 4 - Math.min(height, above));
  return { ...box, top, bottom: 'auto', maxHeight: Math.max(120, win.innerHeight - top - 8) };
}

const placeFor = (r: DOMRect, height: number | null = null): CSSProperties =>
  tpSlPlace(r, window, height);

/** True when `el` is in the window and not scrolled out of a clipping ancestor. */
function inView(el: HTMLElement): boolean {
  const r = el.getBoundingClientRect();
  if (r.bottom <= 0 || r.top >= window.innerHeight || r.width === 0) return false;
  for (let a = el.parentElement; a !== null && a !== document.body; a = a.parentElement) {
    const o = getComputedStyle(a).overflowY;
    if (o === 'visible') continue;
    const c = a.getBoundingClientRect();
    if (r.bottom <= c.top || r.top >= c.bottom) return false;
  }
  return true;
}

/**
 * TP/SL on a position's row: a button that opens the fields in a dialog
 * anchored to it, drawn over the page so the table never widens. It
 * follows its button on a scroll or a resize, and closes when the row
 * scrolls out of view. Tab stays inside it; Escape or closing returns the
 * focus to the button.
 */
/** A ref's value when called: the cleanup wants the latest, not the first. */
const now = <T,>(r: RefObject<T>): T => r.current;

/**
 * Inside the open dialog: when it goes with its position (the row unmounts,
 * or the size reaches 0) while it holds the focus, `onGone` is told, so the
 * caller can say so and move the focus. A close by the user is not that.
 */
function GoneWatch({
  closing,
  onGone,
}: {
  closing: RefObject<boolean>;
  onGone: (() => void) | undefined;
}) {
  // The latest callback, so a new one each render does not end the watch.
  const told = useRef(onGone);
  useLayoutEffect(() => {
    told.current = onGone;
  });
  // Its own marker: the dialog's ref is not set yet when this mounts, and
  // already cleared when this unmounts.
  const mark = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const el = mark.current?.parentElement;
    return () => {
      // The dialog's nodes are still in place while this runs.
      if (!now(closing) && el?.contains(document.activeElement) === true) told.current?.();
    };
  }, [closing]);
  return <span ref={mark} hidden />;
}

/**
 * The triggers that already protect the position, each with its Cancel:
 * without them a second pair was placed over the first by mistake.
 */
function Existing({
  orders,
  market,
  instrument: i,
  lots,
  panel,
}: {
  orders: OrdersClient;
  market: MarketStore;
  instrument: Instrument;
  lots: bigint;
  panel: RefObject<HTMLDivElement | null>;
}) {
  useAccountKey(orders, 'triggers');
  const rows = protecting(i, lots, orders.account.openTriggers());
  const list = useRef<HTMLUListElement>(null);
  // A cancelled row leaves with its focused Cancel: the focus stays in the dialog.
  const had = useRef(false);
  useEffect(() => {
    if (!had.current || document.activeElement !== document.body) return;
    had.current = false;
    (
      list.current?.querySelector<HTMLElement>('button:not(:disabled)') ??
      panel.current?.querySelector('input')
    )?.focus();
  }, [rows.length, panel]);
  if (rows.length === 0) return null;
  return (
    <div role="group" aria-label="open TP/SL" className={popover.existing}>
      <ul
        ref={list}
        onFocus={() => {
          had.current = true;
        }}
        onBlur={(e) => {
          if (e.relatedTarget !== null) had.current = false;
        }}
      >
        {rows.map((t) => {
          const own = t.session === orders.account.currentSession();
          const pending = orders.cancelTriggerPending(t.clOrdId);
          return (
            <li key={t.triggerId.toString()}>
              <span className={ui.num}>
                {triggerShort(t)} {showPrice(t.level, i.tick)} × {showQuantity(t.qty, i.lot)}
              </span>
              <button
                type="button"
                className={`${ui.button} ${ui.dangerOutline} ${ui.small}`}
                aria-disabled={!own || pending}
                disabled={!own}
                aria-label={cancelName(market, t)}
                title={
                  own
                    ? 'Cancel this trigger'
                    : `Placed by session ${String(t.session)}: cancel it there`
                }
                onClick={() => {
                  if (!pending) orders.cancelTrigger(t.clOrdId);
                }}
              >
                Cancel
              </button>
            </li>
          );
        })}
      </ul>
      <span className={ui.caption}>
        A new TP/SL is added to these: cancel them to replace them.
      </span>
    </div>
  );
}

export function TpSl({
  orders,
  market,
  instrument: i,
  lots,
  source = 'mark',
  onGone,
}: {
  orders: OrdersClient;
  market: MarketStore;
  instrument: Instrument;
  lots: bigint;
  source?: TriggerSource;
  /** The position closed while the open dialog held the focus. */
  onGone?: () => void;
}) {
  useOrdersVersion(orders);
  const [at, setAtState] = useState<CSSProperties | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const shutId = useId();
  // Set when the user (or a scroll) closes it; a dialog that goes without
  // it went with its position.
  const closing = useRef(false);
  const setAt = useCallback((v: CSSProperties | null) => {
    closing.current = v === null;
    setAtState(v);
  }, []);
  const close = useCallback(() => {
    setAt(null);
  }, [setAt]);
  usePopover(at !== null, close, button, panel);
  const open = at !== null;
  // The first price, not the Cancel of an open trigger above it.
  useEffect(() => {
    if (open) panel.current?.querySelector('input')?.focus();
  }, [open]);
  // The height it opened with, above its button: its top stays where that
  // put it (`tpSlPlace`).
  const opened = useRef<number | null>(null);
  useLayoutEffect(() => {
    if (!open) {
      opened.current = null;
      return;
    }
    const p = panel.current;
    const b = button.current;
    if (p === null || b === null || opened.current !== null) return;
    opened.current = p.offsetHeight;
    setAt(placeFor(b.getBoundingClientRect(), opened.current));
  }, [open, setAt]);
  useEffect(() => {
    if (!open) return;
    const follow = () => {
      const b = button.current;
      if (b === null || !inView(b)) {
        const had = panel.current?.contains(document.activeElement) === true;
        setAt(null);
        if (had) b?.focus({ preventScroll: true });
        return;
      }
      setAt(placeFor(b.getBoundingClientRect(), opened.current));
    };
    // Capture: a scroll of any panel moves the row.
    window.addEventListener('scroll', follow, true);
    window.addEventListener('resize', follow);
    return () => {
      window.removeEventListener('scroll', follow, true);
      window.removeEventListener('resize', follow);
    };
  }, [open, setAt]);
  // Closed on a settling or expired instrument, as the ticket says it.
  const shut = triggerClosed(i.status);
  const live =
    orders.account.sessionState() === 'open' && !orders.account.runEnded() && shut === null;
  const refusal = orders.pairRefusal();
  if (lots === 0n) return null;
  return (
    <>
      <button
        ref={button}
        type="button"
        className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
        aria-expanded={open}
        aria-haspopup="dialog"
        aria-label={`TP/SL ${i.symbol} position`}
        // Shut by the instrument's status, it stays focusable and says why
        // (a disabled button can't be reached, nor its title read).
        aria-disabled={!live}
        disabled={!live && shut === null}
        aria-describedby={shut === null ? undefined : shutId}
        data-shut={shut === null ? undefined : ''}
        title="Take profit and stop loss: reduce-only market triggers, one cancels the other; each closes up to the position at fire time"
        onClick={(e) => {
          if (!live) return;
          setAt(open ? null : placeFor(e.currentTarget.getBoundingClientRect()));
        }}
        onKeyDown={(e) => {
          // Open, the dialog is next in the tab order (it is drawn at the end of the page).
          if (!open || e.key !== 'Tab' || e.shiftKey || panel.current === null) return;
          const first = tabStops(panel.current)[0];
          if (first === undefined) return;
          e.preventDefault();
          first.focus();
        }}
      >
        TP/SL
      </button>
      {refusal !== null && refusal.instrument === i.id && (
        <span className={ui.caption} role="status">
          {pairRefusalText(refusal.reason)}
        </span>
      )}
      {shut !== null && (
        <span id={shutId} className={ui.srOnly}>
          {shut}
        </span>
      )}
      {at !== null &&
        createPortal(
          <div
            ref={panel}
            role="dialog"
            // The row's name, as its button; the visible title names the instrument.
            aria-label={`TP/SL ${i.symbol} position`}
            className={popover.menu}
            style={at}
            onKeyDown={(e) => {
              // A dialog focus loop: Tab from the last control to the first, and back.
              loopTab(e, panel.current);
            }}
          >
            <GoneWatch closing={closing} onGone={onGone} />
            <p className={`${ui.heading} ${ui.headingReset}`}>TP/SL {i.symbol}</p>
            <Existing orders={orders} market={market} instrument={i} lots={lots} panel={panel} />
            <TpSlFields
              orders={orders}
              market={market}
              instrument={i}
              lots={lots}
              source={source}
              onSent={() => {
                setAt(null);
                button.current?.focus();
              }}
            />
          </div>,
          document.body,
        )}
    </>
  );
}
