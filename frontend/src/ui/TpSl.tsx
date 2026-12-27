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
  exact,
  exactInt,
  exactMul,
  exactSub,
  formatQuantity,
  formatSimClock,
  MONEY_DECIMALS,
  parsePrice,
  parseQuantity,
  priceDecimals,
  showExact,
  shownSign,
  showPrice,
  showQuantity,
  showSignedMoney,
  UnitsError,
  type Exact,
  type Lots,
  type Ticks,
} from '../units';
import { priceProblem, qtyShapeProblem, tpSlLevelsProblem } from './fieldProblems';
import { sizeProblem } from './sizeLimits';
import type { PositionSide, TriggerRow, TriggerSource } from '../wire/orders';
import { ConfirmBar } from './ConfirmBar';
import { triggerClosed } from '../store/run';
import { Icon } from './Icon';
import { useStoreKey } from './hooks';
import { rowName } from './legs';
import { loopTab, tabStops, usePopover } from './popover';
import { triggerOp, useAccountKey, useOrdersVersion } from './StopTab';
import { acrossText, showValue, sourceValue, triggerCrossed } from './triggerCross';
import {
  cancelName,
  protecting,
  protects,
  protectionLevels,
  protectionText,
  rejectText,
  triggerShort,
} from './triggerText';
import { signTone } from './tone';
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
  /** The leg `lots` are of, on a hedged account (ADR 0028): its close needs no reduce only. */
  positionSide?: PositionSide,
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
      reduceOnly: positionSide === undefined,
      ...(positionSide === undefined ? {} : { positionSide }),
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
  leg,
  source = 'mark',
  onSent,
  paired = false,
}: {
  orders: OrdersClient;
  market: MarketStore;
  instrument: Instrument;
  lots: bigint;
  /** The leg `lots` are of, on a hedged account. */
  leg?: PositionSide | undefined;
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
  // It follows the position until it is typed in (QA N100).
  const [typedQty, setQty] = useState<string | null>(null);
  const qty = typedQty ?? formatQuantity(tpSlDefaultQty(i, lots), i.lot);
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
  const t = tpSlTickets(i, lots, tp, sl, source, qty, leg);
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
        : a !== undefined && orders.placeLone(a) !== null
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
        Each closes up to {leg === undefined ? 'the position' : `your ${leg}`} at fire time, at most{' '}
        {capText(i, lots, qty)}.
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
        Place TP/SL{leg === undefined ? '' : ` on ${leg}`}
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

const TPSL_WIDTH = 266;
/** With the open pair to edit. */
const TPSL_EDIT_WIDTH = 420;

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
  width: number = TPSL_WIDTH,
): CSSProperties {
  const below = win.innerHeight - r.bottom - 12;
  const above = r.top - 12;
  const up = below < 280 && above > below;
  const box = {
    position: 'fixed',
    left: 'auto',
    // Its right edge under the button's, and its left inside the window.
    right: Math.max(8, Math.min(win.innerWidth - r.right, win.innerWidth - width - 8)),
    // The padding and border are in its size: on a phone its end was past the window.
    boxSizing: 'border-box',
    width,
    maxWidth: 'calc(100vw - 16px)',
    overflowY: 'auto',
    padding: 12,
  } as const;
  if (!up) {
    // Taller than the room under its button: up over the row, so its buttons are in view.
    const under = r.bottom + 4;
    const top =
      height === null ? under : Math.max(8, Math.min(under, win.innerHeight - 8 - height));
    return { ...box, top, bottom: 'auto', maxHeight: Math.max(120, win.innerHeight - top - 8) };
  }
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

const placeFor = (r: DOMRect, height: number | null, width: number): CSSProperties =>
  tpSlPlace(r, window, height, width);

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

/** Cancels one open trigger of the dialog; another session's is that session's to cancel. */
function CancelLeg({
  orders,
  market,
  t,
  children,
  tone,
}: {
  orders: OrdersClient;
  market: MarketStore;
  t: TriggerRow;
  children: string;
  tone: string | undefined;
}) {
  const own = t.session === orders.account.currentSession();
  const pending = orders.cancelTriggerPending(t.clOrdId);
  const listed = market.instrument(t.instrument);
  const level = listed === undefined ? t.level.toString() : showPrice(t.level, listed.tick);
  return (
    <button
      type="button"
      className={`${ui.button} ${tone ?? ''} ${ui.small}`}
      aria-disabled={!own || pending}
      disabled={!own}
      aria-label={
        children === 'Cancel'
          ? cancelName(market, t)
          : `${children}, ${listed?.symbol ?? String(t.instrument)} at ${level}`
      }
      title={
        own ? 'Cancel this trigger' : `Placed by session ${String(t.session)}: cancel it there`
      }
      onClick={() => {
        if (!pending) orders.cancelTrigger(t.clOrdId);
      }}
    >
      {children}
    </button>
  );
}

/**
 * The triggers that already protect the position when they are not one
 * pair to edit (several of a kind, a limit child, another session's), each
 * with its Cancel, over the fields of a new one.
 */
function Existing({
  orders,
  market,
  instrument: i,
  rows,
}: {
  orders: OrdersClient;
  market: MarketStore;
  instrument: Instrument;
  rows: readonly TriggerRow[];
}) {
  return (
    <div role="group" aria-label="open TP/SL" className={popover.existing}>
      <ul>
        {rows.map((t) => (
          <li key={t.triggerId.toString()}>
            <span className={ui.num}>
              {triggerShort(t)} {showPrice(t.level, i.tick)} × {showQuantity(t.qty, i.lot)}
            </span>
            <CancelLeg orders={orders} market={market} t={t} tone={ui.dangerOutline}>
              Cancel
            </CancelLeg>
          </li>
        ))}
      </ul>
      <span className={ui.caption}>
        A new TP/SL is added to these: cancel them to replace them.
      </span>
    </div>
  );
}

/** The open TP and SL as one pair to edit, or `null` when they are not. */
export function editablePair(
  rows: readonly TriggerRow[],
  session: number | null,
): { readonly tp: TriggerRow | null; readonly sl: TriggerRow | null } | null {
  const tps = rows.filter((t) => triggerShort(t) === 'TP');
  const sls = rows.filter((t) => triggerShort(t) === 'SL');
  if (rows.length === 0 || tps.length > 1 || sls.length > 1) return null;
  // A limit child would become a market one, and another session's cannot be cancelled.
  if (
    !rows.every(
      (t) => t.session === session && t.ordType === 'market' && typeof t.source === 'string',
    )
  )
    return null;
  return { tp: tps[0] ?? null, sl: sls[0] ?? null };
}

/**
 * What closing up to `qty` lots at `level` makes against the average entry,
 * before fees and slippage: the child fills at the book's price.
 */
export function legEstimate(
  i: Instrument,
  lots: bigint,
  qty: bigint,
  level: Ticks,
  entry: Exact,
): Exact {
  const size = lots < 0n ? -lots : lots;
  const closed = qty > size ? size : qty;
  const move = exactSub(exactMul(exactInt(level), exact(i.tick)), entry);
  const units = exactMul(
    exactMul(exactInt(lots < 0n ? -closed : closed), exact(i.lot)),
    exact(i.contractSize),
  );
  return exactMul(move, units);
}

/** One level's text: as typed since it opened on that trigger, else the trigger's level. */
interface Typed {
  readonly of: bigint | null;
  readonly text: string;
}

/** The position under the dialog's title: "Long 4.50 · entry 995.20 · mark 1,002.38". */
function PositionLine({
  market,
  instrument: i,
  lots,
  entry,
}: {
  market: MarketStore;
  instrument: Instrument;
  lots: bigint;
  entry: Exact | null;
}) {
  useStoreKey(market, `mark:${String(i.id)}`);
  const size = lots < 0n ? -lots : lots;
  const mark = sourceValue(market, i, 'mark');
  return (
    <p className={`${ui.caption} ${ui.secondary}`}>
      {lots > 0n ? 'Long' : 'Short'}{' '}
      <span className={ui.num}>{showQuantity(size as Lots, i.lot)}</span>
      {entry !== null && (
        <>
          {' '}
          · entry <span className={ui.num}>{showExact(entry, priceDecimals(i.tick))}</span>
        </>
      )}
      {mark !== null && (
        <>
          {' '}
          · mark <span className={ui.num}>{showValue(mark, i)}</span>
        </>
      )}
    </p>
  );
}

/**
 * The position's open pair, each level in its field: a new price places
 * new triggers and cancels these once the venue accepts them (it has no
 * change of a trigger). An empty side can be added.
 */
function EditFields({
  orders,
  market,
  instrument: i,
  lots,
  leg: positionSide,
  entry,
  pair,
  onClose,
}: {
  orders: OrdersClient;
  market: MarketStore;
  instrument: Instrument;
  lots: bigint;
  leg: PositionSide | undefined;
  entry: Exact | null;
  pair: { readonly tp: TriggerRow | null; readonly sl: TriggerRow | null };
  onClose: () => void;
}) {
  useStoreKey(market, `trades:${String(i.id)}`);
  useStoreKey(market, `mark:${String(i.id)}`);
  const ids = useId();
  const [typed, setTyped] = useState<{ readonly tp: Typed | null; readonly sl: Typed | null }>({
    tp: null,
    sl: null,
  });
  const [confirm, setConfirm] = useState<string[] | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const save = useRef<HTMLButtonElement>(null);
  const size = lots < 0n ? -lots : lots;
  const leg = (kind: 'tp' | 'sl') => {
    const t = pair[kind];
    const was = t === null ? '' : showPrice(t.level, i.tick);
    const own = typed[kind];
    const text = own !== null && own.of === (t?.triggerId ?? null) ? own.text : was;
    // A side being added closes as much as the other one.
    const asked = t?.qty ?? pair.tp?.qty ?? pair.sl?.qty ?? size;
    const qty = asked > size ? size : asked;
    const other = kind === 'tp' ? pair.sl : pair.tp;
    const source = (t?.source ?? other?.source ?? 'mark') as TriggerSource;
    const name = kind === 'tp' ? 'Take profit' : 'Stop loss';
    const problem =
      text.trim() === ''
        ? t === null
          ? null
          : `Enter a price, or Cancel ${kind.toUpperCase()}`
        : tpSlPriceProblem(i, text);
    const level = text.trim() === '' || problem !== null ? null : parsePrice(text, i.tick);
    return {
      kind,
      t,
      text,
      qty,
      source,
      name,
      problem,
      level,
      changed: level !== null && level !== t?.level,
    };
  };
  const legs = [leg('tp'), leg('sl')];
  const bad = legs.find((l) => l.problem !== null);
  const changed = legs.some((l) => l.changed);
  const tickets: TriggerTicket[] = [];
  let refused: string | null = null;
  if (bad === undefined && changed) {
    for (const l of legs) {
      if (l.level === null) continue;
      const q = formatQuantity(l.qty as Lots, i.lot);
      const t = tpSlTickets(
        i,
        lots,
        l.kind === 'tp' ? l.text : '',
        l.kind === 'sl' ? l.text : '',
        l.source,
        q,
        positionSide,
      );
      if (typeof t === 'string') refused = t;
      else tickets.push(...t);
    }
  }
  const shut = triggerClosed(i.status);
  const live =
    orders.account.sessionState() === 'open' && !orders.account.runEnded() && shut === null;
  const waiting = orders.pending('placeTrigger');
  const why = !live
    ? (shut ?? 'Open the order session first')
    : bad !== undefined
      ? (bad.problem?.replace(/^Price\b/, `${bad.name} price`) ?? null)
      : (refused ?? (changed ? null : 'Change a price to save'));
  const across = why === null ? legsAcross(market, i, tickets) : [];
  const old = [pair.tp, pair.sl].filter((t): t is TriggerRow => t !== null);
  const send = () => {
    setConfirm(null);
    if (
      orders.replaceTriggers(
        old.map((t) => t.clOrdId),
        tickets,
      )
    )
      onClose();
    else
      setNote('Not sent: no open session, or a placement is pending. Your TP/SL stays as it was');
  };
  const sources = [...new Set(legs.map((l) => l.source))].join(' or the ');
  return (
    <div
      role="group"
      aria-label={`edit TP/SL ${rowName(i.symbol, positionSide)}`}
      className={popover.edit}
      onKeyDown={(e) => {
        if (e.key !== 'Enter' || !(e.target instanceof HTMLInputElement)) return;
        e.preventDefault();
        save.current?.click();
      }}
    >
      {legs.map((l) => {
        const id = `${ids}-${l.kind}`;
        const set =
          l.t === null
            ? null
            : (orders.account
                .triggerEvents()
                .find((n) => n.what === 'accepted' && n.triggerId === l.t?.triggerId)?.t ?? null);
        const est =
          l.level === null || entry === null ? null : legEstimate(i, lots, l.qty, l.level, entry);
        return (
          <div key={l.kind} className={ui.field}>
            <label className={ui.fieldLabel} htmlFor={id}>
              <span>{l.name} · trigger</span>
              <span className={ui.fieldHint}>
                {l.t === null
                  ? 'Not set'
                  : set === null
                    ? 'Active'
                    : `Set at ${formatSimClock(set).slice(0, 8)} · active`}
              </span>
            </label>
            <span className={ui.inputBox}>
              <input
                id={id}
                aria-label={`${l.name.toLowerCase()} price`}
                inputMode="decimal"
                aria-invalid={l.problem !== null}
                aria-describedby={`${id}-line`}
                value={l.text}
                onChange={(e) => {
                  setNote(null);
                  setConfirm(null);
                  setTyped({
                    ...typed,
                    [l.kind]: { of: l.t?.triggerId ?? null, text: e.target.value },
                  });
                }}
              />
            </span>
            <span className={popover.legLine}>
              <span
                id={`${id}-line`}
                className={`${ui.caption} ${l.problem === null ? ui.secondary : ui.fieldError}`}
                aria-live="polite"
              >
                {l.problem ??
                  (l.level === null ? null : (
                    <>
                      Up to <span className={ui.num}>{showQuantity(l.qty as Lots, i.lot)}</span>
                      {est !== null && (
                        <>
                          {' '}
                          ·{' '}
                          <span
                            className={`${ui.num} ${signTone(shownSign(est, MONEY_DECIMALS))}`}
                            title="Estimated at the level, before fees and slippage"
                          >
                            ≈ {showSignedMoney(est)} USDC
                          </span>
                        </>
                      )}
                    </>
                  ))}
              </span>
              {l.t !== null && (
                <CancelLeg orders={orders} market={market} t={l.t} tone={ui.ghostButton}>
                  {l.kind === 'tp' ? 'Cancel TP' : 'Cancel SL'}
                </CancelLeg>
              )}
            </span>
          </div>
        );
      })}
      <p className={`${ui.caption} ${ui.secondary}`}>
        A trigger sends a market order that only closes, when the {sources} crosses its level. The
        fill is at the book price, before fees. Saving a new price places a new trigger and cancels
        this one.
      </p>
      {across.length > 0 && confirm === null && (
        <strong className={ui.noticeError} role="alert">
          <Icon name="warning" size={12} /> {acrossText(tickets[0]?.source ?? 'mark')}:{' '}
          {across.join('; ')}.
        </strong>
      )}
      {confirm !== null ? (
        <ConfirmBar
          text={acrossText(tickets[0]?.source ?? 'mark')}
          detail={confirm}
          action="Save anyway"
          openerRef={save}
          onConfirm={send}
          onCancel={() => {
            setConfirm(null);
          }}
        />
      ) : (
        <div className={popover.editFoot}>
          {old.length === 2 && (
            <button
              type="button"
              className={`${ui.button} ${ui.dangerOutline} ${ui.small}`}
              disabled={!live}
              onClick={() => {
                for (const t of old) orders.cancelTrigger(t.clOrdId);
              }}
            >
              Cancel both
            </button>
          )}
          <span className={ui.spacer} />
          <button
            type="button"
            className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
            onClick={onClose}
          >
            Close
          </button>
          <button
            ref={save}
            type="button"
            className={`${ui.button} ${ui.small}`}
            disabled={why !== null}
            aria-disabled={why !== null || waiting}
            title={why ?? undefined}
            onClick={() => {
              if (why !== null || waiting) return;
              if (across.length > 0) setConfirm(across);
              else send();
            }}
          >
            Save changes
          </button>
        </div>
      )}
      {note !== null && (
        <span className={ui.caption} role="status">
          {note}
        </span>
      )}
    </div>
  );
}

export function TpSl({
  orders,
  market,
  instrument: i,
  lots,
  leg,
  source = 'mark',
  entry = null,
  onGone,
}: {
  orders: OrdersClient;
  market: MarketStore;
  instrument: Instrument;
  lots: bigint;
  /** The leg the row is, on a hedged account (ADR 0028). */
  leg?: PositionSide | undefined;
  source?: TriggerSource;
  /** The average entry, for a level's estimate; `null` when not known. */
  entry?: Exact | null;
  /** The position closed while the open dialog held the focus. */
  onGone?: () => void;
}) {
  useOrdersVersion(orders);
  const [at, setAtState] = useState<CSSProperties | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const shutId = useId();
  const levelsId = useId();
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
  useAccountKey(orders, 'triggers');
  const named = rowName(i.symbol, leg);
  const isHere = (x: Pick<TriggerTicket, 'instrument' | 'positionSide'>): boolean =>
    x.instrument === i.id && x.positionSide === leg;
  const rows = protecting(i, lots, orders.account.openTriggers());
  const pair = editablePair(rows, orders.account.currentSession());
  // The levels that fired since it opened.
  const [since, setSince] = useState(0n);
  const fired =
    at === null
      ? []
      : orders.account
          .triggerEvents()
          .filter((n) => n.what === 'fired' && !n.replayed && n.acctSeq > since)
          .flatMap((n) => (n.row !== null && isHere(n.row) && protects(n.row) ? [n.row] : []));
  const levels = protectionLevels(i, rows)?.split(' / ') ?? null;
  const width = pair === null ? TPSL_WIDTH : TPSL_EDIT_WIDTH;
  const shape = useRef(width);
  useLayoutEffect(() => {
    shape.current = width;
  });
  useEffect(() => {
    if (open) panel.current?.querySelector('input')?.focus();
  }, [open]);
  // A Cancel leaves with its trigger: the focus stays in the dialog.
  useEffect(() => {
    if (open && document.activeElement === document.body) {
      panel.current?.querySelector('input')?.focus();
    }
  }, [open, rows.length]);
  // The height it opened with, above its button: its top stays where that
  // put it (`tpSlPlace`).
  const opened = useRef<number | null>(null);
  const measured = useRef(width);
  useLayoutEffect(() => {
    if (!open) {
      opened.current = null;
      return;
    }
    const p = panel.current;
    const b = button.current;
    // Again when the other form takes its place: it is of another size.
    if (p === null || b === null) return;
    if (opened.current !== null && measured.current === width) return;
    measured.current = width;
    // Its whole content, with its border, though it opened cut.
    opened.current = Math.max(p.offsetHeight, p.scrollHeight + 2);
    setAt(placeFor(b.getBoundingClientRect(), opened.current, width));
  }, [open, setAt, width]);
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
      setAt(placeFor(b.getBoundingClientRect(), opened.current, shape.current));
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
  const moveRefusal = orders.moveRefusal();
  const loneRefusal = orders.loneRefusal();
  if (lots === 0n) return null;
  return (
    <>
      <button
        ref={button}
        type="button"
        className={`${ui.button} ${ui.secondaryButton} ${ui.small} ${rows.length === 0 ? '' : popover.levels}`}
        aria-expanded={open}
        aria-haspopup="dialog"
        aria-label={
          // With levels, its own text and the words after it (QA N102).
          levels === null ? `TP/SL ${named} position` : undefined
        }
        // Shut by the instrument's status, it stays focusable and says why
        // (a disabled button can't be reached, nor its title read).
        aria-disabled={!live}
        disabled={!live && shut === null}
        aria-describedby={shut !== null ? shutId : rows.length === 0 ? undefined : levelsId}
        data-shut={shut === null ? undefined : ''}
        title="Take profit and stop loss: reduce-only market triggers, one cancels the other; each closes up to the position at fire time"
        onClick={(e) => {
          if (!live) return;
          setSince(orders.account.triggerEvents()[0]?.acctSeq ?? 0n);
          setAt(open ? null : placeFor(e.currentTarget.getBoundingClientRect(), null, width));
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
        {levels === null ? (
          'TP/SL'
        ) : (
          <>
            {levels[0]}
            <span className={popover.slash} data-slash="">
              {' / '}
            </span>
            {levels[1]}
            <span className={ui.srOnly}>, TP/SL {named} position</span>
          </>
        )}
      </button>
      {/* Always there, so a pair just placed is announced. */}
      <span id={levelsId} className={ui.srOnly} aria-live="polite">
        {protectionText(i, lots, rows)}
      </span>
      {moveRefusal !== null && isHere(moveRefusal) && (
        <span className={`${ui.caption} ${popover.refusal}`} role="status">
          TP/SL not changed: {rejectText(moveRefusal.reason)}. The earlier levels stay
        </span>
      )}
      {refusal !== null && isHere(refusal) && (
        <span className={`${ui.caption} ${popover.refusal}`} role="status">
          {pairRefusalText(refusal.reason)}
        </span>
      )}
      {loneRefusal !== null && isHere(loneRefusal) && (
        <span className={`${ui.caption} ${popover.refusal}`} role="status">
          TP/SL not placed: {rejectText(loneRefusal.reason)}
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
            aria-label={`TP/SL ${named} position`}
            className={popover.menu}
            style={at}
            onKeyDown={(e) => {
              // A dialog focus loop: Tab from the last control to the first, and back.
              loopTab(e, panel.current);
            }}
          >
            <GoneWatch closing={closing} onGone={onGone} />
            <div className={popover.head}>
              <p className={`${ui.heading} ${ui.headingReset}`}>TP/SL · {named}</p>
              <PositionLine market={market} instrument={i} lots={lots} entry={entry} />
              {/* Always there, so a level that fires while it is open is announced (QA N100). */}
              <span className={ui.caption} role="status">
                {fired.length === 0
                  ? null
                  : `${fired
                      .map((r) => `${triggerShort(r)} ${showPrice(r.level, i.tick)}`)
                      .join(' and ')} fired while this was open. Nothing you typed was sent.`}
              </span>
            </div>
            {pair !== null ? (
              <EditFields
                orders={orders}
                market={market}
                instrument={i}
                lots={lots}
                leg={leg}
                entry={entry}
                pair={pair}
                onClose={() => {
                  setAt(null);
                  button.current?.focus();
                }}
              />
            ) : (
              <>
                {rows.length > 0 && (
                  <Existing orders={orders} market={market} instrument={i} rows={rows} />
                )}
                <TpSlFields
                  orders={orders}
                  market={market}
                  instrument={i}
                  lots={lots}
                  leg={leg}
                  source={source}
                  onSent={() => {
                    setAt(null);
                    button.current?.focus();
                  }}
                />
              </>
            )}
          </div>,
          document.body,
        )}
    </>
  );
}
