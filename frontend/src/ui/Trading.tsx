import {
  useCallback,
  useId,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type KeyboardEvent,
  type ReactNode,
  type SyntheticEvent,
} from 'react';
import {
  NO_ANSWER_MS,
  OPEN_TIMEOUT_MS,
  BUSY_RETRIES,
  type ModifyEnd,
  type RequestEntry,
  type Ticket,
  refusalKind,
} from '../client/orders';
import type { ConnectionState } from '../client/connection';
import type { OrdersClient } from '../client/orders';
import type { AccountStore, FillEvent } from '../store/account';
import { reducesWithin, type DustContext } from './sizeLimits';
import type { Instrument, MarketStore } from '../store/market';
import {
  averagePrice,
  notional,
  walkBook,
  type BookWalk,
  historyComplete,
  positionStats,
  quoteOf,
  realizedByFill,
  unrealized,
} from '../store/pnl';
import { entryClosed, type RunPhase } from '../store/run';
import {
  exact,
  exactCmp,
  exactInt,
  exactMul,
  exactSign,
  exactSub,
  formatAmount,
  formatExact,
  formatPrice,
  formatPublished,
  formatQuanta,
  formatQuantity,
  formatSimTime,
  midTicks,
  parsePrice,
  ratioOf,
  parseQuantity,
  lotsAtPercent,
  sliderPercent,
  UnitsError,
  type Exact,
  type Lots,
  type PublishedDecimal,
  type Quanta,
  type Ticks,
  showMoney,
  showExact,
  showSigned,
  showSignedMoney,
  shownSign,
  showMoneyExact,
  showQuantity,
  showPublished,
  showPrice,
  MONEY_DECIMALS,
  snapToTick,
  exactAdd,
  formatSignedGeometry,
  formatSimClock,
  wholePercent,
  priceDecimals,
  priceExact,
  affordableLots,
  quantaExact,
  exactDiv,
  exactRound,
  plainDecimal,
  textSign,
  QuantityTooLarge,
} from '../units';
import { priceProblem, qtyProblem } from './fieldProblems';
import { shownNow, shownTitle } from '../store/greeks';
import { scaledDelta } from '../store/volMath';
import { fitTabs, onTabKeys, tabProps, useTabRoom } from './tabs';
import {
  optionPreview,
  optionPreviewOfPremium,
  contractBrief,
  openingLots,
  type OptionPreview,
} from '../store/optionTicket';
import { exactGeometry } from './chart/geometry';
import { closable, legFor, namesLeg, rowKey, rowName, type Effect, type LegClose } from './legs';
import type { InstrumentId, Unknown } from '../wire/messages';
import type {
  Cod,
  OpenOrder,
  OrderSide,
  OrdType,
  PositionEconomics,
  PositionSide,
  PositionView,
  Tif,
} from '../wire/orders';
import { bandEdge, beyondBand } from '../store/priceBand';
import { useCompact, useNarrowPositions, usePrinting, useStoreKey, useStoreKeys } from './hooks';
import { instrumentBand, TicketNote } from './TicketNote';
import { AdvancedOptions } from './AdvancedOptions';
import { ScrollBody } from './ScrollBody';
import { contractHint } from './contract';
import {
  emptyReports,
  EVENTS_UNSEEN,
  FILLS_UNSEEN,
  HISTORY_NOT_LOADED,
  NOT_KNOWN,
  OPEN_ONLY_TITLE,
  REPORTS_UNSEEN,
  runRealizedTotal,
} from './RunStates';
import { spreadOf } from '../store/book';
import { Icon } from './Icon';
import {
  bookFills,
  CUSHION_TITLE,
  LiquidationPrice,
  previewAccount,
  previewEnv,
  reducible,
  specOf,
  ticketKeys,
  ticketMax,
  TicketPreview,
  type WalkLevels,
} from './TicketPreview';
import { kCash, SCENARIO_RULE } from '../store/preview';
import { ledgerFillCash, ledgerRealisedByFill, ledgerRealisedNet } from '../store/ledgerFills';
import ui from './ui.module.css';
import { cancelAllText } from './cancelAllText';
import { cancelReasonText, endReason } from './endText';
import { rejectText } from './rejects';
import styles from './Trading.module.css';
import { OpenTriggers } from './OpenTriggers';
import { accountTimeline, TimelineList } from './AccountTimeline';
import { LIQUIDATION_ORDER_TITLE, liquidationNotice } from './liquidation';
import { StopTab, type StopKind } from './StopTab';
import { signTone } from './tone';
import { orderSide, sideBadge } from './sideBadge';
import { TpSl } from './TpSl';
import { ConfirmBar } from './ConfirmBar';
import { usePopover } from './popover';
import popStyles from './popover.module.css';
export { ConfirmBar } from './ConfirmBar';

export function useAccount(store: AccountStore, key: string): number {
  return useSyncExternalStore(
    (l) => store.subscribe(key, l),
    () => store.version(key),
  );
}

const name = (v: string | Unknown): string => (typeof v === 'string' ? v : `unknown ${v.unknown}`);

/** Re-render on the client's own changes (requests, connection). */
function useOrders(orders: OrdersClient): ConnectionState {
  useSyncExternalStore(
    (l) => orders.subscribe(l),
    () => orders.version(),
  );
  return orders.connectionState();
}

/** A value the wire does not carry yet: the design's NEEDS BACKEND mark. */
export function NeedsBackend({ what, label = 'Needs backend' }: { what: string; label?: string }) {
  return (
    <span className={`${ui.badge} ${ui.needsBackend}`} title={`Needs backend: ${what}`}>
      {label}
    </span>
  );
}

/**
 * What a panel's values are worth now (O4 of !103): with the orders
 * connection lost they are the last known, not live; while recovery runs
 * they may be catching up.
 */
function StreamNote({ orders }: { orders: OrdersClient }) {
  const state = useOrders(orders);
  useAccount(orders.account, 'session');
  if (state !== 'open') {
    return <p className={styles.note}>Disconnected: last known values, not live</p>;
  }
  const fault = orders.account.recoveryFault();
  if (fault !== null) return <p className={`${styles.note} ${ui.sell}`}>{fault}</p>;
  if (orders.account.isReplaying()) {
    return <p className={styles.note}>Recovering missed reports</p>;
  }
  return null;
}

/** Above the positions: the account's liquidation this run, if it has one. */
function LiquidationNotice({ orders }: { orders: OrdersClient }) {
  useAccount(orders.account, 'liquidation');
  const liq = orders.account.liquidationView();
  const text = liquidationNotice(liq);
  if (text === null) return null;
  return (
    <p className={`${styles.note} ${liq?.state === 'started' ? ui.sell : ''}`} role="status">
      {text}
    </p>
  );
}

/** Text of `ticks` steps of `tick` away from `text` (a stepper), or `null` when `text` is not a price. */
function stepPrice(
  text: string,
  tick: PublishedDecimal,
  by: bigint,
  start: Ticks | null = null,
): string | null {
  try {
    const t = text.trim() === '' ? (start ?? 0n) : parsePrice(text, tick);
    const next = t + by;
    return next > 0n ? formatPrice(next as Ticks, tick) : null;
  } catch (e) {
    if (e instanceof UnitsError) return null;
    throw e;
  }
}

/**
 * The quantity at `percent` of `whole` lots, rounded down to a lot (the %
 * chips): at least the minimum, and never over `whole`.
 */
export function quantityAt(
  i: Instrument,
  percent: number,
  whole: bigint = i.maxQty,
): string | null {
  if (whole <= 0n) return null;
  let lots: bigint = lotsAtPercent(whole as Lots, percent);
  if (lots < i.minQty) lots = i.minQty < whole ? i.minQty : whole;
  return lots > 0n ? formatQuantity(lots as Lots, i.lot) : null;
}

/**
 * Max where this client does not know the margin rule (a server that does
 * not publish it, or one the venue alone computes): the lots that the
 * available collateral pays for in full notional at `price`, 1x, floored
 * to the lot step and capped at the max order size. `null` with no price or
 * no account view, and for an option sell, whose premium says nothing of
 * its margin. Everywhere else Max is the ticket's Max size (`ticketMax`,
 * QA N40).
 */
export function affordableSize(
  i: Instrument,
  available: Exact | null,
  price: Ticks | null,
  side: OrderSide = 'buy',
): bigint | null {
  if (i.kind === 'Option' && side === 'sell') return null;
  if (available === null || price === null) return null;
  const lots = affordableLots(available, notional(price, 1n, i));
  return lots > i.maxQty ? i.maxQty : lots;
}

/** Where `text` sits on the slider, as a whole percent of `whole` (0 when not a quantity). */
function percentAt(text: string, i: Instrument, whole: bigint): number {
  if (whole <= 0n || text.trim() === '') return 0;
  try {
    return sliderPercent(parseQuantity(text, i.lot), whole as Lots);
  } catch (e) {
    if (e instanceof UnitsError) return 0;
    throw e;
  }
}

const COD_TEXT: Record<Cod, string> = {
  on: 'on',
  off: 'off',
  accountDefault: 'account default',
};

function stepQuantity(text: string, i: Instrument, by: bigint): string | null {
  try {
    const l = text.trim() === '' ? 0n : parseQuantity(text, i.lot);
    let next = l + by;
    if (next < i.minQty) next = i.minQty;
    if (i.maxQty > 0n && next > i.maxQty) next = i.maxQty;
    return next > 0n ? formatQuantity(next as Lots, i.lot) : null;
  } catch (e) {
    if (e instanceof UnitsError) return null;
    throw e;
  }
}

/** A prefill from elsewhere (a book level, a position's Close); `n` makes each one new. */
export interface Prefill {
  readonly n: number;
  readonly price?: Ticks;
  readonly side?: OrderSide;
  readonly qty?: Lots;
  /** A position's Close: a market IOC for the whole size, whatever the ticket held. */
  readonly close?: boolean;
}

/** The order ticket: text is converted only by `units.ts`, refused unless whole ticks and lots. */
export function TicketPanel({
  orders,
  instrument,
  market,
  closed = null,
  phase = 'live',
  prefill,
  onPrefillApplied,
  variant = 'full',
}: {
  orders: OrdersClient;
  instrument: Instrument | undefined;
  /**
   * `chain`: the Options Chain's ticket, as its frame draws it (no price
   * shortcuts, no slider, no Available row, the COD choice beside Open).
   * The Trade screen keeps the full ticket for every instrument.
   */
  variant?: 'full' | 'chain';
  /** The run phase, for the closed button's label. */
  phase?: RunPhase;
  /** The market store, for the price shortcuts and the notional. */
  market?: MarketStore;
  /** Why order entry is closed (run sealing, instrument halted), or `null`. */
  closed?: string | null;
  prefill?: Prefill | undefined;
  /** Told once the ticket has applied `prefill`, so the owner can drop it (it is one-shot). */
  onPrefillApplied?: ((n: number) => void) | undefined;
}) {
  useAccount(orders.account, 'session');
  useAccount(orders.account, 'collateral');
  // Fills and open orders: the note's "Filled" / "Partially filled".
  useAccount(orders.account, 'events');
  useAccount(orders.account, 'orders');
  // In liquidation, only orders that reduce a position: the size held.
  useAccount(orders.account, 'liquidation');
  useAccount(orders.account, 'positions');
  useOrders(orders);
  const compact = useCompact();
  // One ticket at every width and height (QA 37, 57): it keeps its own
  // height under the book, so it is laid out tight, and Stop is a tab
  // beside Limit and Market (the Stop form in place of the order's fields,
  // on this side).
  const [onStop, setStopTab] = useState(false);
  // The fee and margin estimates, opened from the preview's badge.
  const [estimates, setEstimates] = useState(false);
  const [side, setSide] = useState<OrderSide>('buy');
  // On a derivative of a hedged account (ADR 0028) the order opens or
  // closes one leg: its side and this name it.
  const [effect, setEffect] = useState<Effect>('open');
  const leg =
    instrument !== undefined && namesLeg(orders.account, instrument)
      ? legFor(side, effect)
      : undefined;
  const closesA = leg !== undefined && effect === 'close' ? leg : undefined;
  // The Stop tab's TP/SL is on a leg held, whatever the side (QA N147).
  const [stopKind, setStopKind] = useState<StopKind>('stopMarket');
  const [picked, setPicked] = useState<PositionSide>('long');
  const holds = (x: PositionSide) =>
    instrument !== undefined && orders.account.legLots(instrument.id, x) !== 0n;
  const other = picked === 'long' ? 'short' : 'long';
  const guarded =
    leg === undefined || stopKind !== 'tpsl'
      ? undefined
      : !holds(picked) && holds(other)
        ? other
        : picked;
  // While it shows, the side is the one that closes that leg.
  const protects = onStop ? guarded : undefined;
  const shownBuy = protects === undefined ? side === 'buy' : protects === 'short';
  const [ordType, setOrdType] = useState<OrdType>('limit');
  const [tif, setTif] = useState<Tif>('gtc');
  // Post only (issue #20), on a limit order: it rests or is rejected.
  const [postOnly, setPostOnly] = useState(false);
  // Reduce only (issue #21), on a limit or market order.
  const [reduceOnly, setReduceOnly] = useState(false);
  // Iceberg (ADR 0031), on a GTC limit order: what shows at a time; empty, the whole order.
  const [shown, setShown] = useState('');
  const hides = ordType === 'limit' && tif === 'gtc' && shown.trim() !== '';
  const [price, setPriceText] = useState('');
  // A far-price confirm asked about one price: an edit drops it.
  const [farAsk, setFarAsk] = useState<FarPrice | null>(null);
  // Each ask, counted: Send or Enter again while it is open (the focus back
  // in the price) asks anew, and the confirm takes the focus again (QA 67c).
  const [asks, setAsks] = useState(0);
  const setPrice = (v: string) => {
    setPriceText(v);
    setFarAsk(null);
  };
  const [qty, setQty] = useState('');
  const [message, setMessage] = useState<string | null>(null);
  // A capped Close: what stays open (see the prefill).
  const [closeNote, setCloseNote] = useState<string | null>(null);
  const [sent, setSent] = useState<string | null>(null);
  // The ticket's earlier orders, newest first: a late answer (after Dismiss)
  // still shows, in the status line's title.
  const [earlier, setEarlier] = useState<readonly string[]>([]);
  const [seen, setSeen] = useState<number | null>(null);
  useEffect(() => {
    if (seen !== null) onPrefillApplied?.(seen);
  }, [seen, onPrefillApplied]);
  const [cod, setCod] = useState<Cod>(() => orders.preferredCod());
  // Focus never falls to the page: Send is disabled while its order is
  // pending and "Open order session" gives way to the fields, so focus
  // waits on the ticket and goes to what comes next once it exists.
  const formRef = useRef<HTMLFormElement>(null);
  const sendRef = useRef<HTMLButtonElement>(null);
  const priceRef = useRef<HTMLInputElement>(null);
  const qtyRef = useRef<HTMLInputElement>(null);
  const focusNext = useRef<'send' | 'field' | 'close' | null>(null);
  // The Stop tab keeps the height the ticket had in Limit or Market (QA
  // 65): the ticket is pinned under the book at its own height, so a
  // shorter Stop form moved the side and type rows down (4 px). Measured
  // at the switch; a taller Stop form (a stop limit, TP/SL) still grows.
  const [orderHeight, setOrderHeight] = useState<number | null>(null);
  const stopRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const s = stopRef.current;
    const f = formRef.current;
    if (s === null || f === null) return;
    s.style.minHeight = '';
    if (!onStop || orderHeight === null) return;
    const room = orderHeight - f.getBoundingClientRect().height;
    if (room > 0) s.style.minHeight = `${String(room)}px`;
  }, [onStop, orderHeight]);
  // Bumped by a Close prefill (applied during render): the effect below
  // takes it as a request to focus the prefilled order.
  const [closeFocus, setCloseFocus] = useState(0);
  const closeFocusSeen = useRef(0);
  const holdFocus = (next: 'send' | 'field' | 'close') => {
    focusNext.current = next;
    const f = formRef.current;
    if (f !== null && !f.contains(document.activeElement)) return;
    f?.focus({ preventScroll: true });
  };
  useEffect(() => {
    if (closeFocus !== closeFocusSeen.current) {
      closeFocusSeen.current = closeFocus;
      focusNext.current = 'close';
    }
    const next = focusNext.current;
    if (next === null) return;
    const send = sendRef.current;
    if (next === 'field') {
      const field =
        priceRef.current !== null && !priceRef.current.disabled ? priceRef.current : qtyRef.current;
      if (field !== null && !field.disabled) {
        field.focus();
        focusNext.current = null;
      }
      return;
    }
    if (send !== null && !send.disabled) {
      send.focus();
      focusNext.current = null;
    } else if (next === 'close' && qtyRef.current !== null) {
      // A Close the ticket cannot send as it is (above the order maximum):
      // the quantity is what to change.
      qtyRef.current.focus();
      focusNext.current = null;
    }
  });
  // A spot sell is capped by the base balance (XYZ), not by USDC.
  // The position on the ticket's instrument: below `minQty` a market order
  // that reduces it is the dust close (CORE 8.3.5). Spot has no position
  // the venue reduces (its fills move balances), so no dust close.
  const dustOf = (i: Instrument): DustContext | null =>
    i.kind === 'Spot' || (leg !== undefined && closesA === undefined)
      ? null
      : {
          position:
            closesA === undefined
              ? orders.account.positionLots(i.id)
              : orders.account.legLots(i.id, closesA),
          side,
          atMarket: ordType === 'market',
        };
  // Only a GTC limit rests: the venue holds the other resting closes of the leg back for it.
  const closeProblem = (i: Instrument): string | null =>
    closesA === undefined
      ? null
      : legCloseProblem(orders.account, i, closesA, qty, ordType === 'limit' && tif === 'gtc');
  const spotBalance = (i: Instrument): { lots: bigint; text: string } | null => {
    if (i.kind !== 'Spot' || side !== 'sell') return null;
    const cv = orders.account.collateralView();
    const q = orders.xyzQuantum();
    if (cv === null || q === null) return null;
    return {
      lots: affordableLots(
        exactMul(exactInt(cv.xyz), exact(q)),
        exactMul(exact(i.lot), exact(i.contractSize)),
      ),
      text: `${formatAmount(cv.xyz, q)} XYZ`,
    };
  };
  // A new run: the last run's results are not this ticket's any more.
  const runId = orders.runId();
  const [runOf, setRunOf] = useState(runId);
  if (runId !== runOf) {
    setRunOf(runId);
    if (runOf !== null) {
      setSent(null);
      setEarlier([]);
      setMessage(null);
    }
  }
  // Sealing, or ended: what is shown is from the ended run, dimmed and said so.
  const endedRun = orders.account.runEnded() || phase === 'sealing';
  // The ticket from before a Close prefill: the flatten's market IOC is
  // for that one order, then the user's own ticket comes back after Send
  // (QA 38 N13): side, type, price, quantity, TIF, Reduce only and the
  // Stop tab. The Stop form stays mounted (hidden) under the Close, so
  // what was typed in it is there again; the Close never sends it (N8).
  const [before, setBefore] = useState<{
    side: OrderSide;
    ordType: OrdType;
    price: string;
    qty: string;
    tif: Tif;
    reduceOnly: boolean;
    onStop: boolean;
    effect: Effect;
  } | null>(null);
  const restore = () => {
    if (before === null) return;
    setSide(before.side);
    setOrdType(before.ordType);
    setPrice(before.price);
    setQty(before.qty);
    setTif(before.tif);
    setReduceOnly(before.reduceOnly);
    setStopTab(before.onStop);
    setEffect(before.effect);
    setBefore(null);
  };
  // In liquidation the ticket starts on the order that closes the shown
  // position: its side and size (at most the per-order maximum), market
  // IOC, since a resting order may be cancelled at the next pass. Once per
  // instrument and liquidation, whatever its passes, kept on the orders client (a remount
  // does not apply it again, and a position that arrives later still gets
  // it); the user may change any of it, and the venue decides.
  const liqView = orders.account.liquidationView();
  const inLiquidation = liqView?.state === 'started';
  const held = instrument === undefined ? 0n : orders.account.positionLots(instrument.id);
  if (inLiquidation && instrument !== undefined && held !== 0n && instrument.kind !== 'Spot') {
    const key = `${String(instrument.id)}:${String(orders.account.liquidationSince())}`;
    const done = liquidationPrefilled.get(orders) ?? new Set<string>();
    if (!done.has(key)) {
      done.add(key);
      liquidationPrefilled.set(orders, done);
      const size = held < 0n ? -held : held;
      setSide(held > 0n ? 'sell' : 'buy');
      setEffect('close');
      setQty(
        formatQuantity(
          (size > instrument.maxQty ? instrument.maxQty : size) as Lots,
          instrument.lot,
        ),
      );
      setOrdType('market');
      setTif('ioc');
      setPrice('');
    }
  }
  if (prefill !== undefined && instrument !== undefined && prefill.n !== seen) {
    // A prefill applies once (set during render: React's derived state pattern).
    setSeen(prefill.n);
    if (prefill.price !== undefined) {
      setPrice(
        formatExact(priceExact(prefill.price, instrument.tick), priceDecimals(instrument.tick)),
      );
      setOrdType('limit');
      if (before !== null) {
        setTif(before.tif);
        setReduceOnly(before.reduceOnly);
        setBefore(null);
      }
    }
    if (prefill.side !== undefined) {
      setSide(prefill.side);
      setEffect(prefill.close === true ? 'close' : 'open');
    }
    // A Close above the per-order maximum is one order of the maximum: the
    // rest stays open, and the ticket says so (a Close again sends the next).
    const closeQty = prefill.close === true ? prefill.qty : undefined;
    const capped = closeQty !== undefined && closeQty > instrument.maxQty;
    setCloseNote(
      capped
        ? `Close is limited to the per-order maximum of ${showQuantity(instrument.maxQty, instrument.lot)}: ${showQuantity((closeQty - instrument.maxQty) as Lots, instrument.lot)} of ${showQuantity(closeQty, instrument.lot)} stays open; Close again for the rest.`
        : null,
    );
    if (prefill.qty !== undefined)
      setQty(formatQuantity(capped ? instrument.maxQty : prefill.qty, instrument.lot));
    if (prefill.close === true) {
      // The prefilled order is what the user acts on next: focus goes to it.
      setCloseFocus((n) => n + 1);
      // A one-step flatten: never the last order's type, price or TIF, and
      // never the Stop tab's trigger (QA 37 N8). Reduce only, so a position
      // that changed before Send cannot open the other side (N9). What the
      // ticket held comes back after Send (QA 38 N13).
      setBefore((b) => b ?? { side, ordType, price, qty, tif, reduceOnly, onStop, effect });
      setStopTab(false);
      setOrdType('market');
      setTif('ioc');
      setReduceOnly(true);
      setPrice('');
      setMessage(null);
    }
  }
  const session = orders.account.sessionState();
  const open = session === 'open';
  // A reopen swaps the socket on purpose (QA 29): it reads as opening, not as a lost stream.
  const reopening = orders.reopening();
  const connected = orders.connectionState() === 'open' || reopening;
  // One order at a time from the ticket (O3): Send stays disabled from the
  // click until the response or the edge reject with its reqRef.
  const pendingReq = orders.pendingRequest('newOrder');
  const pending = pendingReq !== undefined;
  // The note is about this ticket's last order, or the pending one (sent
  // from another instrument's ticket: it says why Send is disabled).
  const answer = sent === null ? pendingReq : (orders.request(sent) ?? pendingReq);
  const waited = useWaited(orders, pendingReq);

  const fieldIds = useId();
  const shownId = `${fieldIds}-shown`;
  const shownProblemId = `${fieldIds}-shown-problem`;
  const submit = (e: SyntheticEvent | null, farOk = false) => {
    e?.preventDefault();
    if (instrument === undefined || closed !== null) return;
    const problem =
      ticketProblem(instrument, ordType, price, qty, spotBalance(instrument), dustOf(instrument)) ??
      closeProblem(instrument) ??
      (hides ? shownProblem(instrument, shown, qty) : null);
    if (problem !== null) {
      setMessage(problem);
      return;
    }
    if (!farOk && ordType !== 'market') {
      try {
        const far = farPriceNote(instrument, parsePrice(price, instrument.tick), side, market, tif);
        if (far?.ask === true) {
          setFarAsk(far);
          setAsks((n) => n + 1);
          return;
        }
      } catch (err) {
        if (!(err instanceof UnitsError)) throw err;
      }
    }
    setFarAsk(null);
    try {
      const lots = parseQuantity(qty, instrument.lot);
      const ticks = ordType === 'market' ? (0n as Ticks) : parsePrice(price, instrument.tick);
      const reqId = orders.newOrder({
        instrument: instrument.id,
        side,
        ordType,
        price: ticks,
        qty: lots,
        tif,
        // A position's Close still in the ticket (not yet the user's own again).
        close: before !== null,
        postOnly: ordType === 'limit' && postOnly,
        // A leg's close only reduces it by itself; an opening order may not say it.
        reduceOnly: leg === undefined && reduceOnly,
        positionSide: leg,
        displayQty: hides ? parseQuantity(shown, instrument.lot) : undefined,
      });
      if (reqId !== null) {
        holdFocus('send');
        setCloseNote(null);
      }
      if (reqId !== null && sent !== null) setEarlier((e) => [sent, ...e].slice(0, EARLIER_KEPT));
      setSent(reqId);
      // The flatten is out: the ticket is the user's own again.
      if (reqId !== null) restore();
      setMessage(reqId === null ? 'Not sent: no open session, or an order is pending' : null);
    } catch (err) {
      if (err instanceof UnitsError) setMessage(`Refused: ${err.message}`);
      else throw err;
    }
  };

  if (instrument === undefined) return null;
  const i = instrument;
  const buy = side === 'buy';
  const parsed = parsedTicket(i, ordType, price, qty);
  const isOption = i.kind === 'Option';
  const trim = variant === 'chain';
  const balance = spotBalance(i);
  const liqWarning = inLiquidation
    ? liquidationWarning(i, side, qty, orders.account.positionLots(i.id), leg !== undefined)
    : null;
  const dust = dustOf(i);
  const ofLeg = closeProblem(i);
  const legClose: LegClose | undefined =
    closesA === undefined
      ? undefined
      : { leg: closesA, rests: ordType === 'limit' && tif === 'gtc' };
  const problem = ticketProblem(i, ordType, price, qty, balance, dust) ?? ofLeg;
  const fields = ticketProblems(i, ordType, price, qty, balance, dust);
  const problems = { ...fields, qty: fields.qty ?? ofLeg };
  // A field is invalid once it holds text that is wrong (an empty field is
  // only a prompt, under Send).
  const priceBad = ordType !== 'market' && price.trim() !== '' ? problems.price : null;
  const qtyBad = qty.trim() !== '' ? problems.qty : null;
  const priceProblemId = `${fieldIds}-price-problem`;
  const priceFarId = `${fieldIds}-price-far`;
  const farNote = (() => {
    if (ordType === 'market' || priceBad !== null || price.trim() === '') return null;
    try {
      return farPriceNote(i, parsePrice(price, i.tick), side, market, tif);
    } catch (err) {
      if (err instanceof UnitsError) return null;
      throw err;
    }
  })();
  // Under Send, on its one kept line (QA 64): a refusal that is not a
  // field's own comes first (nothing can be sent), else the far price.
  const sendProblem =
    problem !== null && problem !== priceBad && problem !== qtyBad && message === null
      ? problem
      : null;
  // While the confirm asks, the line says what it asks about: one value
  // for both, not the mark of a later render (49.9% over 49.8%, QA 67a).
  const farShown = sendProblem === null ? (farAsk ?? farNote) : null;
  const qtyProblemId = `${fieldIds}-qty-problem`;
  const contractId = `${fieldIds}-contract`;
  const contract = contractHint(i);
  const liqWarningId = `${fieldIds}-liquidation`;
  const c = orders.account.collateralView();
  const d = orders.account.decimals();
  const available = c !== null && d !== null ? showMoney((c.collateral - c.im) as Quanta, d) : null;
  // The slider's price: the ticket's limit, or for a market order the side's best (else the mark).
  const sliderPrice: Ticks | null = (() => {
    if (ordType !== 'market') {
      try {
        return parsePrice(price, i.tick);
      } catch (e) {
        if (e instanceof UnitsError) return null;
        throw e;
      }
    }
    if (market === undefined) return null;
    const top = market.top(i.id);
    const best = buy ? top?.ask?.price : top?.bid?.price;
    return best ?? markTicks(market, i, buy);
  })();
  const imShare = c === null || c.collateral <= 0n ? null : ratioOf(c.im, c.collateral, 100n, 1);
  const sessionCod = orders.account.sessionCod();
  const sessionCodText =
    sessionCod === null
      ? 'unknown'
      : typeof sessionCod === 'string'
        ? COD_TEXT[sessionCod]
        : `unknown ${sessionCod.unknown}`;
  const codOn = open ? sessionCod === 'on' : cod === 'on';
  // Under More (the chain's ticket keeps it by its Open button, too).
  const codBox = (
    <label
      className={ui.checkbox}
      title={
        open
          ? "The open session's choice: it changes only with a new session"
          : 'Used when you open the order session'
      }
    >
      <input
        type="checkbox"
        checked={open ? sessionCod === 'on' : cod === 'on'}
        disabled={open}
        onChange={(e) => {
          setCod(e.target.checked ? 'on' : 'off');
        }}
      />
      Cancel on disconnect ({open ? sessionCodText : COD_TEXT[cod]})
    </label>
  );
  const tifRow = (
    <div className={ui.row}>
      {/* Under More on the COD box's line: its short name, the full one in its title. */}
      <span className={`${ui.caption} ${ui.secondary}`} title="Time in force">
        TIF
      </span>
      <select
        className={ui.select}
        aria-label="time in force"
        value={tif}
        onChange={(e) => {
          setTif(e.target.value as Tif);
          // What a limit beyond the band does depends on it: ask again.
          setFarAsk(null);
          // The user's own choice: nothing to restore over it.
          setBefore(null);
        }}
      >
        <option value="gtc">GTC</option>
        <option value="ioc">IOC</option>
        <option value="fok">FOK</option>
      </select>
    </div>
  );
  // Post only applies to a limit order (a market order always takes).
  const postOnlyBox = ordType === 'limit' && (
    <label
      className={ui.checkbox}
      title="Rest on the book or be rejected: the order never takes liquidity"
    >
      <input
        type="checkbox"
        checked={postOnly}
        onChange={(e) => {
          setPostOnly(e.target.checked);
        }}
      />
      Post only
    </label>
  );
  const reduceOnlyBox = (
    <label
      className={ui.checkbox}
      title="Only reduce the position: rejected if it would open, add to or flip it"
    >
      <input
        type="checkbox"
        checked={reduceOnly}
        onChange={(e) => {
          setReduceOnly(e.target.checked);
        }}
      />
      Reduce only
    </label>
  );
  const shownBad = hides ? shownProblem(i, shown, qty) : null;
  const shownRow = ordType === 'limit' && tif === 'gtc' && (
    <div className={ui.row}>
      <label
        className={`${ui.caption} ${ui.secondary}`}
        htmlFor={shownId}
        title="Iceberg order: the book shows this much at a time and hides the rest"
      >
        Show at a time
      </label>
      <input
        id={shownId}
        className={styles.shownInput}
        inputMode="decimal"
        placeholder="All"
        aria-invalid={shownBad !== null}
        aria-describedby={shownBad === null ? undefined : shownProblemId}
        value={shown}
        onChange={(e) => {
          setShown(e.target.value);
        }}
      />
    </div>
  );
  const flagsText =
    (ordType === 'limit' && postOnly ? ' · Post only' : '') +
    (leg === undefined && reduceOnly ? ' · Reduce only' : '') +
    (hides ? ` · Shows ${shown.trim()}` : '');
  // Available and the IM share, on one line under the submit (and under
  // the Stop tab's). A spot sell spends the base asset, not USDC.
  const availRow = (
    <div className={ui.row}>
      <span className={`${ui.caption} ${ui.secondary}`}>
        Available {balance !== null ? balance.text : (available ?? '—')}
      </span>
      <span className={`${ui.caption} ${ui.secondary}`}>
        IM {imShare === null ? '—' : `${formatExact(imShare)}%`}
      </span>
    </div>
  );
  // The ticket's one status line: a refusal before sending, a Close's
  // note, else the last order's state (QA 59).
  const fromEnded = (note: string) => (endedRun ? `From the ended run: ${note}` : note);
  const statusText =
    message ?? closeNote ?? (answer === undefined ? '' : fromEnded(requestNote(answer, orders, i)));
  const statusMuted = message === null && closeNote === null && endedRun;
  const noAnswer =
    message === null && closeNote === null && answer?.state === 'pending' && waited && !endedRun
      ? answer
      : undefined;
  const earlierNotes = earlier.flatMap((id) => {
    const r = orders.request(id);
    return r === undefined ? [] : [`Earlier: ${fromEnded(requestNote(r, orders, i))}`];
  });
  const statusTitle = [
    `${statusText}${noAnswer === undefined ? '' : ` ${NO_ANSWER_NOTE}`}`,
    ...earlierNotes,
  ]
    .filter((line) => line !== '')
    .join('\n');
  // Whole, never cut to a line: it is read before a second order is sent (QA N89).
  const noAnswerNotice = (className: string | undefined) =>
    noAnswer !== undefined && (
      <div className={`${ui.notice} ${className ?? ''}`} role="alert">
        <Icon name="warning" size={14} />
        <span className={styles.noAnswerText}>{NO_ANSWER_NOTE}</span>
        <button
          type="button"
          className={`${ui.button} ${ui.ghostButton} ${ui.small}`}
          onClick={() => {
            orders.dismiss(noAnswer.reqId);
          }}
        >
          Dismiss
        </button>
      </div>
    );
  // Read when clicked, so a stepper on an empty field starts from the market now.
  // Read at the click, not at render: the stream may have dropped since.
  const start = () => (market === undefined ? null : referencePrice(market, i, !buy));
  return (
    <>
      <form
        ref={formRef}
        tabIndex={-1}
        className={`${styles.ticket} ${styles.ticketShort}`}
        aria-label="order ticket"
        onSubmit={submit}
      >
        {/* While entry is closed every field and control is disabled, not only Send. */}
        <fieldset
          className={styles.ticketFields}
          disabled={closed !== null}
          aria-disabled={closed !== null}
          title={closed ?? undefined}
        >
          {/* The fields over the send bar (QA 88): when the column is shorter
              than the ticket (the IM · Fee rows open at 1440 x 757) they
              scroll in here, and the bar stays at its place under them; it
              never covers a row. */}
          <ScrollBody className={styles.ticketBody}>
            <div className={styles.side} role="group" aria-label="side">
              <button
                type="button"
                aria-pressed={shownBuy}
                className={shownBuy ? styles.buyOn : ''}
                onClick={() => {
                  if (protects === undefined) setSide('buy');
                  else setPicked('short');
                  setFarAsk(null);
                }}
              >
                {closesA !== undefined || protects !== undefined
                  ? 'Buy / Close short'
                  : isOption
                    ? 'Buy'
                    : 'Buy / Long'}
              </button>
              <button
                type="button"
                aria-pressed={!shownBuy}
                className={!shownBuy ? styles.sellOn : ''}
                onClick={() => {
                  if (protects === undefined) setSide('sell');
                  else setPicked('long');
                  setFarAsk(null);
                }}
              >
                {closesA !== undefined || protects !== undefined
                  ? 'Sell / Close long'
                  : isOption
                    ? 'Sell'
                    : 'Sell / Short'}
              </button>
            </div>
            <div className={leg === undefined ? styles.typeAlone : styles.typeRow}>
              {protects !== undefined ? (
                <div className={ui.segment} role="group" aria-label="position to protect">
                  {(['long', 'short'] as const).map((x) => (
                    <button
                      key={x}
                      type="button"
                      className={ui.segmentTab}
                      aria-pressed={protects === x}
                      disabled={!holds(x)}
                      title={
                        holds(x) ? `Take profit and stop loss on your ${x}` : `No ${x} position`
                      }
                      onClick={() => {
                        setPicked(x);
                      }}
                    >
                      {x === 'long' ? 'Long' : 'Short'}
                    </button>
                  ))}
                </div>
              ) : (
                leg !== undefined && (
                  <div className={ui.segment} role="group" aria-label="open or close">
                    {(['open', 'close'] as const).map((e) => (
                      <button
                        key={e}
                        type="button"
                        className={ui.segmentTab}
                        aria-pressed={effect === e}
                        title={
                          e === 'open'
                            ? 'Open or add to a position: a buy the long, a sell the short'
                            : 'Close a position: a sell the long, a buy the short; it never opens the other'
                        }
                        onClick={() => {
                          setEffect(e);
                          setFarAsk(null);
                        }}
                      >
                        {e === 'open' ? 'Open' : 'Close'}
                      </button>
                    ))}
                  </div>
                )
              )}
              <div className={ui.segment} role="group" aria-label="type">
                {(['limit', 'market'] as const).map((t) => (
                  <button
                    key={t}
                    type="button"
                    className={ui.segmentTab}
                    aria-pressed={ordType === t && !onStop}
                    onClick={() => {
                      setStopTab(false);
                      // Leaving the Close's market IOC: the user's own TIF and Reduce only are back, as shown.
                      if (before !== null) {
                        setTif(before.tif);
                        setReduceOnly(before.reduceOnly);
                        setBefore(null);
                      }
                      setOrdType(t);
                      setFarAsk(null);
                    }}
                  >
                    {t === 'limit' ? 'Limit' : 'Market'}
                  </button>
                ))}
                <button
                  type="button"
                  className={ui.segmentTab}
                  aria-pressed={onStop}
                  title="Stop and trigger orders: the venue holds them until the level is crossed"
                  onClick={() => {
                    if (!onStop)
                      setOrderHeight(formRef.current?.getBoundingClientRect().height ?? null);
                    setStopTab(true);
                    setFarAsk(null);
                  }}
                >
                  Stop
                </button>
              </div>
            </div>
            {!onStop && (
              <>
                <div className={styles.fieldPair}>
                  <div className={`${ui.field} ${styles.priceField}`}>
                    <span className={ui.fieldLabel}>
                      <span>Price</span>
                      <span className={ui.fieldHint}>
                        tick {showPublished(i.tick, priceDecimals(i.tick))}
                      </span>
                    </span>
                    <span className={ui.inputBox}>
                      <button
                        type="button"
                        className={ui.stepper}
                        aria-label="price down"
                        title="Lower the price by one tick"
                        disabled={ordType === 'market'}
                        onClick={() => {
                          const v = stepPrice(price, i.tick, -1n, start());
                          if (v !== null) setPrice(v);
                        }}
                      >
                        <Icon name="minus" />
                      </button>
                      <input
                        ref={priceRef}
                        aria-label="price"
                        placeholder={ordType === 'market' ? 'market' : 'price'}
                        inputMode="decimal"
                        aria-invalid={priceBad !== null}
                        aria-describedby={
                          priceBad !== null
                            ? priceProblemId
                            : farShown !== null
                              ? priceFarId
                              : undefined
                        }
                        value={ordType === 'market' ? '' : price}
                        disabled={ordType === 'market'}
                        onChange={(e) => {
                          setPrice(e.target.value);
                        }}
                      />
                      <span className={ui.unit}>USDC</span>
                      <button
                        type="button"
                        className={ui.stepper}
                        aria-label="price up"
                        title="Raise the price by one tick"
                        disabled={ordType === 'market'}
                        onClick={() => {
                          const v = stepPrice(price, i.tick, 1n, start());
                          if (v !== null) setPrice(v);
                        }}
                      >
                        <Icon name="plus" />
                      </button>
                    </span>
                    {/* Kept when empty, one line high (QA 77): nothing under the
                      fields moves as a problem comes and goes while typing. */}
                    <span
                      id={priceProblemId}
                      className={`${ui.caption} ${styles.fieldProblem} ${ui.fieldLine}`}
                      {...(priceBad === null ? {} : { title: priceBad })}
                    >
                      {priceBad}
                    </span>
                  </div>
                  {market !== undefined && !trim && !compact && (
                    <Shortcuts
                      market={market}
                      instrument={i}
                      up={!buy}
                      disabled={ordType === 'market'}
                      onPrice={setPrice}
                    />
                  )}
                  <div className={`${ui.field} ${styles.qtyField}`}>
                    <span className={ui.fieldLabel}>
                      <span>{isOption ? 'Contracts' : 'Quantity'}</span>
                      <span className={ui.fieldHint}>
                        lot {formatPublished(i.lot)} · min {showQuantity(i.minQty, i.lot)} · max{' '}
                        {showQuantity(i.maxQty, i.lot)}
                      </span>
                    </span>
                    <span className={ui.inputBox}>
                      <button
                        type="button"
                        className={ui.stepper}
                        aria-label="quantity down"
                        title="Lower the quantity by one lot"
                        onClick={() => {
                          const v = stepQuantity(qty, i, -1n);
                          if (v !== null) setQty(v);
                        }}
                      >
                        <Icon name="minus" />
                      </button>
                      <input
                        ref={qtyRef}
                        aria-label="quantity"
                        placeholder="quantity"
                        inputMode="decimal"
                        aria-invalid={qtyBad !== null}
                        aria-describedby={
                          [
                            qtyBad === null ? null : qtyProblemId,
                            contract === null ? null : contractId,
                          ]
                            .filter((x) => x !== null)
                            .join(' ') || undefined
                        }
                        value={qty}
                        onChange={(e) => {
                          setQty(e.target.value);
                        }}
                      />
                      <button
                        type="button"
                        className={ui.stepper}
                        aria-label="quantity up"
                        title="Raise the quantity by one lot"
                        onClick={() => {
                          const v = stepQuantity(qty, i, 1n);
                          if (v !== null) setQty(v);
                        }}
                      >
                        <Icon name="plus" />
                      </button>
                    </span>
                    {/* Its own line, so the compact ticket (which hides the
                  label's hint) still says what one unit is. */}
                    {contract !== null && (
                      <span id={contractId} className={`${ui.caption} ${styles.contractLine}`}>
                        {contract}
                      </span>
                    )}
                    <span
                      id={qtyProblemId}
                      className={`${ui.caption} ${styles.fieldProblem} ${ui.fieldLine}`}
                      {...(qtyBad === null ? {} : { title: qtyBad })}
                    >
                      {qtyBad}
                    </span>
                  </div>
                </div>
                {!trim && (
                  <TicketShares
                    account={orders.account}
                    market={market}
                    instrument={i}
                    side={side}
                    ordType={ordType}
                    price={price}
                    reduceOnly={legClose !== undefined || (leg === undefined && reduceOnly)}
                    closes={legClose}
                    dust={dust}
                    fallback={
                      balance !== null
                        ? balance.lots < i.maxQty
                          ? balance.lots
                          : i.maxQty
                        : affordableSize(
                            i,
                            c === null || d === null ? null : quantaExact(c.collateral - c.im, d),
                            sliderPrice,
                            side,
                          )
                    }
                    qty={qty}
                    onQty={(v) => {
                      setQty(v);
                    }}
                  />
                )}
                {/* The preview over the options: the options are one line until More opens them. */}
                <div
                  role="group"
                  className={`${styles.preview} ${styles.previewShort}`}
                  aria-label="pre-trade preview"
                  data-estimates={estimates}
                >
                  {isOption ? (
                    <OptionRows
                      i={i}
                      side={side}
                      ordType={ordType}
                      price={price}
                      qty={qty}
                      market={market}
                      held={leg === undefined ? held : 0n}
                      closesOnly={legClose !== undefined || (leg === undefined && reduceOnly)}
                    />
                  ) : ordType === 'market' && market !== undefined ? (
                    <MarketNotional market={market} instrument={i} buy={buy} qty={qty} />
                  ) : (
                    <div className={ui.row}>
                      <span className={ui.secondary}>Notional</span>
                      <span
                        className={ui.num}
                        {...(parsed.notional === null
                          ? {}
                          : { title: `${formatExact(parsed.notional)} USDC` })}
                      >
                        {parsed.notional === null ? '—' : `${showMoneyExact(parsed.notional)} USDC`}
                      </span>
                    </div>
                  )}
                  {ordType === 'market' && market !== undefined ? (
                    <MarketTicketPreview
                      account={orders.account}
                      market={market}
                      reduceOnly={legClose !== undefined || (leg === undefined && reduceOnly)}
                      closes={legClose}
                      i={i}
                      side={side}
                      ordType={ordType}
                      price={price}
                      qty={qty}
                    />
                  ) : (
                    <TicketPreview
                      account={orders.account}
                      market={market}
                      reduceOnly={legClose !== undefined || (leg === undefined && reduceOnly)}
                      closes={legClose}
                      i={i}
                      side={side}
                      ordType={ordType}
                      price={price}
                      qty={qty}
                    />
                  )}
                  <button
                    type="button"
                    className={`${ui.badge} ${styles.estimateBadge}`}
                    aria-expanded={estimates}
                    title={
                      estimates
                        ? 'Hide the estimates'
                        : 'Show the estimates: fee, initial margin, collateral after and max size'
                    }
                    onClick={() => {
                      setEstimates(!estimates);
                    }}
                  >
                    IM · Fee
                  </button>
                </div>
                <AdvancedOptions
                  summary={`${tif.toUpperCase()}${flagsText} · COD ${codOn ? 'on' : 'off'}`}
                >
                  {tifRow}
                  {shownRow}
                  {shownBad !== null && (
                    <p id={shownProblemId} className={`${ui.caption} ${ui.sell}`}>
                      {shownBad}
                    </p>
                  )}
                  {postOnlyBox}
                  {leg === undefined && reduceOnlyBox}
                  {!trim && codBox}
                </AdvancedOptions>
                {/* The one live region for it (the account events line is not). */}
                {inLiquidation && (
                  <p className={`${ui.notice} ${ui.caption}`} role="status">
                    {LIQUIDATION_NOTE}
                  </p>
                )}
              </>
            )}
          </ScrollBody>
          {!onStop && (
            <>
              {/* The submit and the line that says why it cannot send yet,
              under the fields' scroll box (QA 88): at one place whatever the
              fields hold; the line keeps its height when empty, so the
              button does not move when it goes. */}
              <div className={`${ui.stickySubmit} ${styles.sendBar}`}>
                {/* A busy or refused session says why over the button that answers
                it (Open, Retry, Take over session), so both stay in view. */}
                <SessionNotes orders={orders} phase={phase} cod={cod} />
                {closed !== null ? (
                  <button
                    type="button"
                    className={`${ui.button} ${ui.secondaryButton} ${ui.large} ${styles.closedButton}`}
                    disabled
                    title={closed}
                  >
                    {phase === 'sealing'
                      ? 'Market closed · sealing'
                      : phase === 'starting'
                        ? 'Waiting for the run'
                        : closed}
                  </button>
                ) : !connected ? (
                  <button
                    type="button"
                    className={`${ui.button} ${ui.secondaryButton} ${ui.large} ${styles.closedButton}`}
                    disabled
                  >
                    Reconnecting…
                  </button>
                ) : !open ? (
                  <>
                    {/* The chain's ticket: the choice is taped with the session, so it stays in view here. */}
                    {trim && codBox}
                    {/* Its own Reopen, after a run change too: the ticket is where the user trades. */}
                    <button
                      type="button"
                      className={`${ui.button} ${ui.block} ${ui.large}`}
                      disabled={
                        session === 'opening' ||
                        reopening ||
                        session === 'closing' ||
                        orders.account.runEnded() ||
                        orders.openRetryAt() !== null
                      }
                      title="Open order session: one per connection"
                      onClick={() => {
                        if (orders.openSession(cod)) holdFocus('field');
                      }}
                    >
                      {session === 'opening' || reopening
                        ? 'Opening the order session…'
                        : orders.hadSession()
                          ? 'Reopen order session'
                          : 'Open order session'}
                    </button>
                  </>
                ) : (
                  <button
                    type="submit"
                    ref={sendRef}
                    className={`${ui.button} ${ui.large} ${buy ? ui.buyButton : ui.sellButton}`}
                    disabled={pending || problem !== null}
                    title={problem ?? (isOption ? i.symbol : undefined)}
                    aria-describedby={
                      [
                        sendProblem === null ? null : 'ticket-problem',
                        qtyBad === null ? null : qtyProblemId,
                        priceBad === null ? null : priceProblemId,
                        liqWarning === null ? null : liqWarningId,
                      ]
                        .filter((x) => x !== null)
                        .join(' ') || undefined
                    }
                  >
                    {/* A value the ticket refuses, for any reason, is left out. */}
                    {/* One child of the button's flex row: the line breaks between words. */}
                    <span>
                      {leg !== undefined
                        ? `${effect === 'open' ? 'Open' : 'Close'} ${leg}`
                        : buy
                          ? 'Buy'
                          : 'Sell'}{' '}
                      {qtyBad === null ? sendQuantity(qty, i.lot) : ''}
                      {isOption ? (
                        <>
                          ·{' '}
                          <span className={styles.contract}>
                            {contractBrief(i, market?.simulatedTime() ?? null)}
                          </span>
                        </>
                      ) : (
                        i.symbol
                      )}{' '}
                      {ordType === 'market' ? (
                        'at market'
                      ) : priceBad !== null || sendPrice(price, i.tick) === '' ? (
                        ''
                      ) : (
                        <span className={styles.contract}>@ {sendPrice(price, i.tick)}</span>
                      )}
                    </span>
                  </button>
                )}
                {/* One line, kept when empty, so nothing under it moves when a
                warning comes or goes (QA 64); the whole text is in its title. */}
                {open && closed === null && connected && (
                  <p
                    className={`${ui.caption} ${ui.muted} ${styles.sendNote} ${styles.oneLine}`}
                    {...(sendProblem !== null
                      ? { title: sendProblem }
                      : farShown !== null
                        ? { title: `${farShown.text} (${farShown.detail})` }
                        : {})}
                  >
                    {sendProblem !== null ? (
                      <span id="ticket-problem">{sendProblem}</span>
                    ) : farShown === null ? (
                      market !== undefined && (
                        <TicketNote
                          account={orders.account}
                          market={market}
                          i={i}
                          side={side}
                          ordType={ordType}
                          price={price}
                          qty={qty}
                        />
                      )
                    ) : (
                      <span
                        id={priceFarId}
                        className={farShown.through ? ui.sell : styles.fieldWarn}
                      >
                        <Icon name="warning" size={12} /> {farShown.text}
                      </span>
                    )}
                  </p>
                )}
                {/* Over the rows above Send, as the confirm. */}
                {closed === null && noAnswerNotice(styles.noAnswerOver)}
                {/* Over the rows above Send, not in the flow: no control of the
                ticket moves when it comes or goes (QA 64), and Send stays where
                it was (a second click asks again, never sends). */}
                {farAsk !== null && open && closed === null && connected && (
                  <ConfirmBar
                    key={asks}
                    over
                    text={`${farAsk.text}.`}
                    short={`${farAsk.short}.`}
                    openerRef={sendRef}
                    detail={[farAsk.detail]}
                    // The safe answer (and Escape) goes back to the price to fix it.
                    cancel="Edit price"
                    action="Send anyway"
                    label="Send the order anyway"
                    onConfirm={() => {
                      submit(null, true);
                    }}
                    onCancel={() => {
                      setFarAsk(null);
                      priceRef.current?.focus();
                    }}
                  />
                )}
              </div>
              {availRow}
            </>
          )}
        </fieldset>
        {!onStop && (
          <>
            {/* The fieldset is disabled while entry is closed: Dismiss is out of it. */}
            {closed !== null && noAnswerNotice(undefined)}
            {liqWarning !== null && open && (
              <p id={liqWarningId} className={`${ui.caption} ${ui.sell}`}>
                {liqWarning}
              </p>
            )}
            {/* The last result in a room of its own, kept when empty, so no
            control of the ticket moves when an order is sent, accepted, filled,
            rejected or cancelled (QA 59): the ticket is pinned under the book
            at its own height, so a taller note pushed every control up. The
            full text, and the ticket's earlier orders, are in its title; the
            history is in Account events. */}
            <p
              role="status"
              className={`${styles.statusLine} ${statusMuted ? ui.muted : ''}`}
              {...(statusTitle === '' ? {} : { title: statusTitle })}
            >
              <span className={styles.statusText}>{statusText}</span>
            </p>
          </>
        )}
      </form>
      {/* The Stop form is its own form after the ticket: Enter in it never sends the ticket's order.
          It is the ticket's Stop tab, kept (hidden) under the other tabs so what was typed in it stays. */}
      <div ref={stopRef} className={styles.stopsTab} hidden={!onStop}>
        <StopTab
          orders={orders}
          instrument={i}
          market={market}
          embedded={{
            side,
            leg: guarded ?? leg,
            kind: stopKind,
            onKind: setStopKind,
            codOn,
            cod: trim ? null : codBox,
            foot: availRow,
          }}
        />
      </div>
    </>
  );
}

/** Why a busy refusal happened, in words, per reason. */
export function busyCause(reason: string): string {
  if (reason === 'SessionLimit')
    return 'another session holds this account, or the last one is still closing';
  if (reason.startsWith('IngressFull')) return 'the gateway is busy';
  if (reason === 'Timeout') return `no answer within ${String(OPEN_TIMEOUT_MS / 1_000)} s`;
  return 'the gateway cannot take a session now';
}

/** Seconds left before Open is offered again after a busy refusal (0 when none), ticking. */
export function useRetryLeft(orders: OrdersClient): number {
  const at = orders.openRetryAt();
  const [now, setNow] = useState(() => orders.now());
  useEffect(() => {
    if (at === null) return;
    const t = setInterval(() => {
      setNow(orders.now());
    }, 1_000);
    return () => {
      clearInterval(t);
    };
  }, [at, orders]);
  return at === null ? 0 : Math.max(0, Math.ceil((at - now) / 1_000));
}

/** After "Close connection": a neutral confirmation, the backoff kept. */
function ConnectionClosed({ orders }: { orders: OrdersClient }) {
  const left = useRetryLeft(orders);
  return (
    // Only the state is in the live region: the countdown beside it changes
    // every second and is not announced.
    <p>
      <span role="status" aria-label="connection closed">
        Connection closed: the server frees the slot once it notices.
      </span>
      {left > 0 && ` Try again in ${String(left)} s.`}
    </p>
  );
}

/** What "Take over session" does to the other tab or device, said beside the button. */
export const TAKE_OVER_NOTE =
  'Take over ends the order session of your other tab or device; if its cancel on disconnect is on, its open orders are cancelled.';

/**
 * A refused logon: a busy reason reads neutral, with the wait before Open
 * comes back; a final one stays red. The orders socket was reset already.
 * `SessionLimit` offers "Take over session" (gateway.md 5.2 step 2a): the
 * slot is held by another tab or device of the account, which closing this
 * tab's own connection does not free. Another busy reason offers "Close
 * connection", which resets the socket again on demand (any slot this
 * connection still holds is freed).
 */
function SessionRefusal({
  orders,
  reason,
  cod,
}: {
  orders: OrdersClient;
  reason: string;
  cod: Cod;
}) {
  const left = useRetryLeft(orders);
  const st = orders.account.sessionState();
  if (refusalKind(reason) === 'final') {
    return (
      <p className={ui.sell} role="alert">
        Order session refused: {reason}
      </p>
    );
  }
  return (
    // As ConnectionClosed: the state announced, the countdown not.
    <p>
      <span role="status" aria-label="session busy">
        {reason === 'UnknownAccount'
          ? 'New account: the venue is still opening it.'
          : `Session busy (${reason}): ${busyCause(reason)}.`}
      </span>{' '}
      {orders.busyRetrying() ? (
        // QA 52: retried by itself, with Retry as the manual fallback.
        <>
          {`Retrying in ${String(left)} s (attempt ${String(orders.busyRetryCount())} of ${String(BUSY_RETRIES)}).`}{' '}
          <button
            type="button"
            className={`${ui.button} ${ui.small}`}
            onClick={() => {
              orders.retryOpenNow();
            }}
          >
            Retry now
          </button>
        </>
      ) : left > 0 ? (
        `Try again in ${String(left)} s.`
      ) : (
        <button
          type="button"
          className={`${ui.button} ${ui.small}`}
          onClick={() => {
            orders.retryOpenNow();
          }}
        >
          Retry
        </button>
      )}{' '}
      {reason === 'SessionLimit' ? (
        <>
          <button
            type="button"
            className={`${ui.button} ${ui.small}`}
            disabled={st === 'opening' || orders.reopening()}
            title={TAKE_OVER_NOTE}
            aria-describedby="take-over-note"
            onClick={() => {
              orders.takeOverSession(cod);
            }}
          >
            Take over session
          </button>
          <span id="take-over-note" className={`${ui.caption} ${ui.muted}`}>
            {' '}
            {TAKE_OVER_NOTE}
          </span>
        </>
      ) : (
        <button
          type="button"
          className={styles.linkButton}
          onClick={() => {
            orders.resetConnection();
          }}
        >
          Close connection
        </button>
      )}
    </p>
  );
}

/** The order session's refusal, the run's end and a replay gap, beside the ticket (the panel the design does not have). */
function SessionNotes({
  orders,
  phase,
  cod,
}: {
  orders: OrdersClient;
  phase: RunPhase;
  /** The ticket's cancel on disconnect choice, for a takeover's open. */
  cod: Cod;
}) {
  const account = orders.account;
  useAccount(account, 'session');
  useOrders(orders);
  // Sealing or ended: only the run's end is said; a refusal or a closed
  // connection belongs to a session this run can no longer open.
  const over = account.runEnded() || phase === 'sealing';
  const refusal = over ? null : (account.sessionRefusal() ?? orders.logonRefusal());
  const fatal = orders.fatal();
  const gap = account.replayGap();
  const next = account.awaitingRun();
  const closed = !over && refusal === null && orders.connectionClosed();
  const st = account.sessionState();
  // Taken over by another tab or device: said until this tab opens again.
  const takenOver = !over && refusal === null && orders.takenOver() && st !== 'open';
  if (refusal === null && fatal === null && gap === null && !over && !next && !closed && !takenOver)
    return null;
  return (
    <div className={styles.sessionNotes}>
      {next && <p role="status">A new run is live: reconnecting the orders stream to it.</p>}
      {over && <p role="alert">The run has ended: no order can be sent.</p>}
      {fatal !== null && (
        <p className={ui.sell} role="alert">
          Orders connection refused: {fatal}
        </p>
      )}
      {refusal !== null && <SessionRefusal orders={orders} reason={refusal} cod={cod} />}
      {takenOver && (
        <p role="status" aria-label="session taken over">
          Your order session was taken over by another tab or device. Open it here again to trade
          from this tab.
        </p>
      )}
      {closed && <ConnectionClosed orders={orders} />}
      {gap !== null && (
        <p className={styles.note}>
          Reports before {gap.toString()} are no longer kept; the account view shows the current
          state.
        </p>
      )}
    </div>
  );
}

/**
 * The ticket's 25%, 50%, 75% and Max (QA N40, N41): shares of the Max size
 * the estimates show, from the same function on the same stores, and
 * rendered with them on every mark and, at market, every book change. With
 * no margin rule to compute it, `fallback`. A size under the instrument's
 * minimum is offered only where the venue takes it, as a dust close.
 */
function TicketShares({
  account,
  market,
  instrument: i,
  side,
  ordType,
  price,
  reduceOnly,
  closes,
  dust,
  fallback,
  qty,
  onQty,
}: {
  account: AccountStore;
  market: MarketStore | undefined;
  instrument: Instrument;
  side: OrderSide;
  ordType: OrdType;
  price: string;
  reduceOnly: boolean;
  /** The leg the order closes and whether it can rest (ADR 0028). */
  closes: LegClose | undefined;
  dust: DustContext | null;
  /** The size with no margin rule known (`affordableSize`, a spot sell's balance). */
  fallback: bigint | null;
  qty: string;
  onQty: (text: string) => void;
}) {
  const atMarket = ordType === 'market';
  useStoreKeys(market, ticketKeys(i, atMarket));
  const max = ((): { qty: bigint | null; cushion: boolean } => {
    const ofLeg = closes && closable(account, i.id, closes.leg, closes.rests);
    const room = ofLeg ?? reducible(account.positionLots(i.id), account.openOrders(), i.id, side);
    const known = reduceOnly ? (room < i.maxQty ? room : i.maxQty) : fallback;
    const env = market === undefined ? null : previewEnv(account, market);
    const acct = previewAccount(account);
    if (market === undefined || env === null || acct === null)
      return { qty: known, cushion: false };
    let ticks: bigint | null = null;
    if (!atMarket) {
      try {
        ticks = parsePrice(price, i.tick);
      } catch (e) {
        if (!(e instanceof UnitsError)) throw e;
      }
    }
    const book = atMarket && market.connectionState() === 'open' ? market.book(i.id) : undefined;
    const levels = side === 'buy' ? book?.asks : book?.bids;
    const most = ticketMax(env, acct, i, side, {
      ordType,
      price: ticks,
      levels,
      reduceOnly,
      room: ofLeg,
    });
    if (most === 'venue') return { qty: known, cushion: false };
    return most === null || most === 'missing' ? { qty: null, cushion: false } : most;
  })();
  const whole = max.qty;
  const sendable =
    whole !== null &&
    (whole >= i.minQty || (atMarket && dust !== null && reducesWithin(whole, dust)));
  return (
    <QuantitySlider
      instrument={i}
      whole={sendable ? whole : null}
      note={max.cushion ? CUSHION_TITLE : null}
      none={
        closes !== undefined
          ? `No ${closes.leg} position left to close`
          : reduceOnly
            ? 'Reduce only: no position left to reduce on this side'
            : whole === null
              ? 'Needs a price, the book or the account view'
              : 'The max size is under the min order size'
      }
      qty={qty}
      onQty={onQty}
      chips
    />
  );
}

/** The 0, 25, 50, 75 and Max slider under Quantity: a share of `whole`. */
function QuantitySlider({
  instrument: i,
  whole,
  none: why,
  note = null,
  qty,
  onQty,
  chips = false,
}: {
  instrument: Instrument;
  /** The max size in lots, or `null` when there is none to share. */
  whole: bigint | null;
  /** Why there is none, for the title. */
  none: string;
  /** What the max size leaves aside, for the Max title. */
  note?: string | null;
  qty: string;
  onQty: (text: string) => void;
  /** The shares as chips, without the range (the ticket's). */
  chips?: boolean;
}) {
  const none = whole === null || whole <= 0n;
  const top = whole ?? 0n;
  const at = percentAt(qty, i, top);
  return (
    <div className={`${styles.slider} ${chips ? styles.chips : ''}`}>
      <input
        hidden={chips}
        type="range"
        min={0}
        max={100}
        step={1}
        value={at}
        disabled={none}
        aria-label="quantity, percent of the max size"
        aria-valuetext={`${String(at)}% of ${showQuantity(top as Lots, i.lot)}`}
        title={none ? why : `Share of ${showQuantity(top as Lots, i.lot)}, the max size`}
        style={{ ['--p' as string]: `${String(at)}%` }}
        onChange={(e) => {
          const v = quantityAt(i, e.target.valueAsNumber, top);
          if (v !== null) onQty(v);
        }}
      />
      <span className={styles.sliderMarks}>
        {([0, 25, 50, 75, 100] as const).map((p) => (
          <button
            key={p}
            type="button"
            hidden={chips && p === 0}
            aria-pressed={chips ? !none && at === p : undefined}
            disabled={none}
            title={
              none
                ? why
                : p === 100
                  ? `Max size: ${showQuantity(top as Lots, i.lot)}${note === null ? '' : `. ${note}`}`
                  : `${String(p)}% of the max size, ${showQuantity(top as Lots, i.lot)}`
            }
            onClick={() => {
              const v = quantityAt(i, p, top);
              if (v !== null) onQty(v);
            }}
          >
            {p === 100 ? 'Max' : p === 0 ? '0' : `${String(p)}%`}
          </button>
        ))}
      </span>
    </div>
  );
}

/** The published mark on the tick grid, rounded toward the passive side; none while the market stream is down. */
function markTicks(market: MarketStore, i: Instrument, up: boolean): Ticks | null {
  if (market.connectionState() !== 'open') return null;
  const mark = market.mark(i.id);
  return mark === null ? null : snapToTick(mark, i.tick, up);
}

/** Where a price stepper starts on an empty field: the mid, else the last trade, else the mark. */
function referencePrice(market: MarketStore, i: Instrument, up: boolean): Ticks | null {
  const top = market.top(i.id);
  if (top?.bid && top.ask) return midTicks(top.bid.price, top.ask.price, up);
  // A held (stale) last trade or mark is not a price to start from.
  if (market.connectionState() !== 'open') return null;
  const last = market.trades(i.id)[0];
  if (last !== undefined) return last.price;
  return markTicks(market, i, up);
}

/** Bid, mid, ask, last and mark: subscribed to the book, the trades and the mark (a stale price is worse than none). */
function Shortcuts({
  market,
  instrument: i,
  up,
  disabled,
  onPrice,
}: {
  market: MarketStore;
  instrument: Instrument;
  up: boolean;
  disabled: boolean;
  onPrice: (text: string) => void;
}) {
  useStoreKey(market, `book:${i.id}`);
  useStoreKey(market, `trades:${i.id}`);
  useStoreKey(market, `mark:${i.id}`);
  useStoreKey(market, 'connection');
  const top = market.top(i.id);
  const last = market.connectionState() === 'open' ? market.trades(i.id)[0] : undefined;
  const mark = markTicks(market, i, up);
  const mid = top?.bid && top.ask ? midTicks(top.bid.price, top.ask.price, up) : null;
  // The title is in the display format (grouped, at the tick's decimals);
  // the click writes the field's format.
  const shown = (t: Ticks) => showPrice(t, i.tick);
  const rawMark = market.connectionState() === 'open' ? market.mark(i.id) : null;
  const item = (label: string, value: string | null, title: string | null = null) => (
    <button
      type="button"
      className={`${ui.chip} ${ui.chipWord}`}
      disabled={value === null || disabled}
      title={value === null ? `${label}: none yet` : (title ?? `${label} ${value}`)}
      onClick={() => {
        if (value !== null) onPrice(value);
      }}
    >
      {label}
    </button>
  );
  return (
    <div className={styles.shortcuts} role="group" aria-label="price shortcuts">
      {item(
        'Bid',
        top?.bid ? formatPrice(top.bid.price, i.tick) : null,
        top?.bid ? `Bid ${shown(top.bid.price)}` : null,
      )}
      {item(
        'Mid',
        mid === null ? null : formatPrice(mid, i.tick),
        mid === null ? null : `Mid ${shown(mid)} on the tick`,
      )}
      {item(
        'Ask',
        top?.ask ? formatPrice(top.ask.price, i.tick) : null,
        top?.ask ? `Ask ${shown(top.ask.price)}` : null,
      )}
      {item(
        'Last',
        last ? formatPrice(last.price, i.tick) : null,
        last ? `Last ${shown(last.price)}` : null,
      )}
      {item(
        'Mark',
        mark === null ? null : formatPrice(mark, i.tick),
        mark === null
          ? null
          : `Mark ${rawMark === null ? shown(mark) : showPublished(rawMark, priceDecimals(i.tick))} (${shown(mark)} on the tick)`,
      )}
    </div>
  );
}

/** Why an order cannot close `qty` of the leg (ADR 0028), or `null`. */
export function legCloseProblem(
  account: AccountStore,
  i: Instrument,
  leg: PositionSide,
  qty: string,
  rests: boolean,
): string | null {
  if (account.legLots(i.id, leg) === 0n) return `No ${leg} position to close`;
  const room = closable(account, i.id, leg, rests);
  if (room === 0n) return `Your resting orders already close the whole ${leg} position`;
  const lots = ticketLots(qty, i);
  if (lots === null || lots <= room) return null;
  const whole = closable(account, i.id, leg, false);
  // Short: the field's line is one line high.
  const most = showQuantity(room as Lots, i.lot);
  return room === whole ? `At most ${most} (your ${leg})` : `At most ${most} left to close`;
}

/** What is wrong with each field of the ticket, or `null` per field. */
export interface TicketProblems {
  readonly qty: string | null;
  readonly price: string | null;
}

/**
 * Each field's problem: the quantity (and the price of a limit order) must
 * be a number on the grid. A number may carry thousands separators, as the
 * app writes it (`1,002.2`).
 */
export function ticketProblems(
  i: Instrument,
  ordType: OrdType,
  price: string,
  qty: string,
  /** A spot sell's cap: the base balance in lots, and how to say it. */
  balance: { readonly lots: bigint; readonly text: string } | null = null,
  /** The position and the side, for the dust close below `minQty`. */
  dust: DustContext | null = null,
): TicketProblems {
  return {
    qty: qtyProblem(i, qty, balance, dust),
    price: ordType === 'market' ? null : priceProblem(i, price),
  };
}

/** The most times an iceberg order shows its part (ADR 0031): the venue refuses more. */
const MAX_TRANCHES = 100n;

/** Why the venue would refuse an iceberg order of `qty` that shows `shown`, or `null`. */
export function shownProblem(i: Instrument, shown: string, qty: string): string | null {
  if (plainDecimal(shown) === null) return 'Show at a time is not a number';
  const least = `Show at least ${showQuantity(i.minQty, i.lot)} at a time`;
  // The sign first: 0 or below is a multiple of any lot.
  const sign = textSign(shown);
  if (sign !== null && sign <= 0) return least;
  let part: bigint;
  try {
    part = parseQuantity(shown, i.lot);
  } catch (err) {
    if (err instanceof QuantityTooLarge) return 'Show at a time is more than the quantity';
    if (err instanceof UnitsError)
      return `Show at a time must be a multiple of the lot ${formatPublished(i.lot)}`;
    throw err;
  }
  if (part < i.minQty) return least;
  let whole: bigint;
  try {
    whole = parseQuantity(qty, i.lot);
  } catch (err) {
    // The quantity's own field says it.
    if (err instanceof UnitsError) return null;
    throw err;
  }
  if (part > whole) return 'Show at a time is more than the quantity';
  if (whole > part * MAX_TRANCHES)
    return `Show at least ${showQuantity(((whole + MAX_TRANCHES - 1n) / MAX_TRANCHES) as Lots, i.lot)} at a time: a hundredth of the quantity`;
  return null;
}

/**
 * Why the venue would refuse to change an iceberg order that shows `shown`
 * to `qty` (a quantity that parses), or `null`. Less than it shows is
 * fine: the book shows the whole order then.
 */
export function icebergQtyProblem(i: Instrument, shown: Lots, qty: string): string | null {
  const most = shown * MAX_TRANCHES;
  if (parseQuantity(qty, i.lot) <= most) return null;
  return `At most ${showQuantity(most as Lots, i.lot)}: it shows ${showQuantity(shown, i.lot)} at a time`;
}

/** The liquidation prefills a ticket applied, per orders client. */
const liquidationPrefilled = new WeakMap<OrdersClient, Set<string>>();

/** Said above the ticket while the account is in liquidation. */
export const LIQUIDATION_NOTE =
  'Your account is in liquidation: the venue accepts only orders that reduce its risk, and cancels resting orders at each pass that can close something, so close with a market or IOC order.';

/**
 * A warning for an order that would grow the position on this instrument
 * while the account is in liquidation, or `null`. The venue admits only
 * risk-reducing orders then (a ReduceOnly reject otherwise), but a hedge on
 * another instrument may reduce the account's risk, so the venue decides:
 * the ticket warns, it does not block. On spot, a buy of XYZ.
 */
export function liquidationWarning(
  i: Instrument,
  side: OrderSide,
  qty: string,
  position: bigint,
  /** On a hedged account the order names a leg: only the net exposure counts. */
  hedged = false,
): string | null {
  const refused = "the venue refuses it unless it reduces the account's risk.";
  if (i.kind === 'Spot') return side === 'sell' ? null : `This buys XYZ: ${refused}`;
  if (hedged) {
    const size = position < 0n ? -position : position;
    const reduces = position !== 0n && side === (position > 0n ? 'sell' : 'buy');
    if (reduces && (ticketLots(qty, i) ?? 0n) <= size) return null;
    return `This raises your net ${i.symbol} exposure: ${refused}`;
  }
  if (position === 0n) return `This opens a ${i.symbol} position: ${refused}`;
  const closing: OrderSide = position > 0n ? 'sell' : 'buy';
  const size = position < 0n ? -position : position;
  const grows = `This grows your ${i.symbol} ${position > 0n ? 'long' : 'short'}: ${refused}`;
  if (side !== closing) return grows;
  try {
    if (qty.trim() !== '' && parseQuantity(qty, i.lot) > size)
      return `This is more than your ${showQuantity(size as Lots, i.lot)} ${position > 0n ? 'long' : 'short'} and opens the other side: ${refused}`;
  } catch (e) {
    if (!(e instanceof UnitsError)) throw e;
  }
  return null;
}

/**
 * Why the ticket cannot be sent yet, in plain words, or `null`: an empty
 * field's prompt first (quantity, then price), then the quantity's
 * problem, then the price's.
 */
export function ticketProblem(
  i: Instrument,
  ordType: OrdType,
  price: string,
  qty: string,
  balance: { readonly lots: bigint; readonly text: string } | null = null,
  dust: DustContext | null = null,
): string | null {
  const p = ticketProblems(i, ordType, price, qty, balance, dust);
  if (qty.trim() === '') return p.qty;
  if (ordType !== 'market' && price.trim() === '') return p.price;
  return p.qty ?? p.price;
}

/** The ticket's quantity in lots, or `null` while it is empty or does not parse. */
function ticketLots(qty: string, i: Instrument): bigint | null {
  if (qty.trim() === '') return null;
  try {
    return parseQuantity(qty, i.lot);
  } catch (e) {
    if (!(e instanceof UnitsError)) throw e;
    return null;
  }
}

/**
 * A market order's quantity walked through the live book on its far side
 * (asks for a buy, bids for a sell): the one estimate of a market ticket,
 * its notional or an option's premium. `null` while the stream is not open
 * (the book would be stale), the quantity does not parse, or that side
 * holds nothing.
 */
function useBookWalk(
  market: MarketStore,
  i: Instrument,
  buy: boolean,
  qty: string,
): BookWalk | null {
  const levels = useBookSide(market, i, buy);
  const lots = ticketLots(qty, i);
  return lots === null ? null : walkBook(levels, lots, i);
}

/**
 * The live side of the book a market order walks (asks for a buy, bids
 * for a sell), `undefined` while the stream is not open or the book is
 * not live (it would be stale).
 */
function useBookSide(market: MarketStore, i: Instrument, buy: boolean): WalkLevels | undefined {
  useStoreKey(market, `book:${i.id}`);
  useStoreKey(market, 'connection');
  const book = market.connectionState() === 'open' ? market.book(i.id) : undefined;
  return buy ? book?.asks : book?.bids;
}

/**
 * A market ticket's fee, margin, collateral after and max size (QA 85):
 * `TicketPreview` on the live side of the book, walked as the notional
 * row walks it.
 */
function MarketTicketPreview(
  props: Omit<Parameters<typeof TicketPreview>[0], 'levels' | 'market'> & { market: MarketStore },
) {
  const levels = useBookSide(props.market, props.i, props.side === 'buy');
  return <TicketPreview {...props} levels={levels} />;
}

/**
 * What a market estimate adds when the far side holds less than the
 * quantity (QA 81): how much it fills, and that the rest is cancelled (a
 * market order's unfillable remainder is, as an IOC's); `null` otherwise.
 */
export function thinBookNote(walk: BookWalk | null, i: Instrument, buy: boolean): string | null {
  if (walk === null || walk.filled === walk.wanted) return null;
  return `The book's ${buy ? 'asks' : 'bids'} hold ${showQuantity(walk.filled as Lots, i.lot)} of ${showQuantity(
    walk.wanted as Lots,
    i.lot,
  )}: the estimate is for those; a market order's unfilled rest is cancelled`;
}

/**
 * A market order's estimate row: the walked notional or premium; "—" only
 * when there is nothing to walk; "n of m" and the note in its title when
 * the book cannot fill the whole quantity.
 */
function EstimateRow({
  label,
  walk,
  i,
  buy,
}: {
  label: string;
  walk: BookWalk | null;
  i: Instrument;
  buy: boolean;
}) {
  const note = thinBookNote(walk, i, buy);
  return (
    <div className={ui.row}>
      <span
        className={`${ui.secondary} ${styles.estimateLabel}`}
        title="Walked through the live book on the far side; the fill may differ"
      >
        {label}
      </span>
      <span
        className={`${ui.num} ${styles.estimateValue}`}
        {...(walk === null
          ? {}
          : {
              title:
                note === null
                  ? `${formatExact(walk.cash)} USDC`
                  : `${formatExact(walk.cash)} USDC. ${note}`,
            })}
      >
        {walk === null ? '—' : `${showMoneyExact(walk.cash)} USDC`}
        {walk !== null && note !== null && (
          <span className={styles.fieldWarn}>
            {' '}
            <Icon name="warning" size={12} />{' '}
            {`${showQuantity(walk.filled as Lots, i.lot)} of ${showQuantity(walk.wanted as Lots, i.lot)}`}
            <span className={ui.srOnly}>. {note}</span>
          </span>
        )}
      </span>
    </div>
  );
}

/** A market order's notional, estimated on the live book (`useBookWalk`). */
function MarketNotional({
  market,
  instrument: i,
  buy,
  qty,
}: {
  market: MarketStore;
  instrument: Instrument;
  buy: boolean;
  qty: string;
}) {
  const walk = useBookWalk(market, i, buy, qty);
  return <EstimateRow label="Notional (est.)" walk={walk} i={i} buy={buy} />;
}

/** The ticket's text as ticks and lots when it parses, for the notional only. */
function parsedTicket(
  i: Instrument,
  ordType: OrdType,
  price: string,
  qty: string,
): { notional: Exact | null } {
  if (ordType === 'market') return { notional: null };
  try {
    return { notional: notional(parsePrice(price, i.tick), parseQuantity(qty, i.lot), i) };
  } catch (e) {
    if (e instanceof UnitsError) return { notional: null };
    throw e;
  }
}

/** An option ticket's premium, max loss and break-even at expiry, exact from the price and strike. */
function OptionRows({
  i,
  side,
  ordType,
  price,
  qty,
  market,
  held,
  closesOnly,
}: {
  i: Instrument;
  side: OrderSide;
  ordType: OrdType;
  price: string;
  qty: string;
  market?: MarketStore | undefined;
  /** The signed lots this order would close first. */
  held: bigint;
  closesOnly: boolean;
}) {
  if (ordType === 'market' && market !== undefined)
    return (
      <OptionMarketRows
        market={market}
        i={i}
        side={side}
        qty={qty}
        held={held}
        closesOnly={closesOnly}
      />
    );
  let p: OptionPreview | null = null;
  let opens: OptionPreview | null = null;
  let part: string | null = null;
  if (ordType === 'limit') {
    try {
      const at = parsePrice(price, i.tick);
      const lots = parseQuantity(qty, i.lot);
      const n = openingLots(side, lots, held, closesOnly);
      p = optionPreview(i, side, at, lots);
      opens = n === 0n ? null : optionPreview(i, side, at, n);
      part = openingNote(n, lots, i);
    } catch (e) {
      if (!(e instanceof UnitsError)) throw e;
    }
  }
  return (
    <>
      <div className={ui.row}>
        <span className={ui.secondary}>{ordType === 'market' ? 'Premium (est.)' : 'Premium'}</span>
        <span className={ui.num} title={p === null ? undefined : formatExact(p.premium)}>
          {optionMoney(p?.premium)}
        </span>
      </div>
      <OptionOutcome
        i={i}
        side={side}
        p={opens}
        closes={p !== null && opens === null}
        note={part}
      />
    </>
  );
}

const optionMoney = (v: Exact | null | undefined) =>
  v === null || v === undefined ? '—' : `${showMoneyExact(v)} USDC`;

/**
 * A market option ticket (QA 81, 86): the premium walked through the live
 * book as the notional of a perpetual's is, and the max loss and break-even
 * of that premium for what the book fills: the whole quantity, or the part
 * the fee and margin estimates are for, with the same note in their title.
 */
function OptionMarketRows({
  market,
  i,
  side,
  qty,
  held,
  closesOnly,
}: {
  market: MarketStore;
  i: Instrument;
  side: OrderSide;
  qty: string;
  held: bigint;
  closesOnly: boolean;
}) {
  const levels = useBookSide(market, i, side === 'buy');
  const lots = ticketLots(qty, i);
  const walk = lots === null ? null : walkBook(levels, lots, i);
  const n = walk === null ? 0n : openingLots(side, walk.filled, held, closesOnly);
  // The best levels close first: what opens is the rest of the premium.
  const closing = walk === null || n === walk.filled ? null : walkBook(levels, walk.filled - n, i);
  const p =
    walk === null || n === 0n
      ? null
      : optionPreviewOfPremium(
          i,
          side,
          closing === null ? walk.cash : exactSub(walk.cash, closing.cash),
          n,
        );
  const note =
    walk === null
      ? null
      : [openingNote(n, walk.filled, i), bookFills(walk, i)].filter((x) => x !== null).join(', ');
  return (
    <>
      <EstimateRow label="Premium (est.)" walk={walk} i={i} buy={side === 'buy'} />
      <OptionOutcome i={i} side={side} p={p} closes={walk !== null && n === 0n} note={note} />
    </>
  );
}

/** `for the 1 of 3 that open`, for an order that closes a position and opens another. */
function openingNote(opens: bigint, lots: bigint, i: Instrument): string | null {
  if (opens === 0n || opens === lots) return null;
  return `for the ${showQuantity(opens as Lots, i.lot)} of ${showQuantity(lots as Lots, i.lot)} that open`;
}

/**
 * An option order's max loss and break-even at expiry, from the preview of
 * what it opens; none for one that only `closes` (QA N166). `note` (`for the
 * 1 of 3 that open`, `for the 1 of 5 the book fills`) ends their titles.
 */
function OptionOutcome({
  i,
  side,
  p,
  closes,
  note: part,
}: {
  i: Instrument;
  side: OrderSide;
  p: OptionPreview | null;
  closes: boolean;
  note: string | null;
}) {
  const dp = priceDecimals(i.tick);
  const note = part === null || part === '' ? '' : `, ${part}`;
  const none = closes ? 'The order only closes the position' : undefined;
  return (
    <>
      <div className={ui.row}>
        <span className={ui.secondary}>
          {closes ? 'Max loss' : `Max loss (${side === 'buy' ? 'long' : 'short'})`}
        </span>
        <span
          className={ui.num}
          title={
            p === null
              ? none
              : p.maxLoss === null
                ? `A short call's loss has no bound${note}`
                : `${formatExact(p.maxLoss)} USDC${note}`
          }
        >
          {p === null ? '—' : p.maxLoss === null ? 'Unbounded' : optionMoney(p.maxLoss)}
        </span>
      </div>
      <div className={ui.row}>
        <span className={ui.secondary}>Break-even at expiry</span>
        <span
          className={ui.num}
          title={p === null ? none : `${showExact(p.breakEven, dp)} USDC${note}`}
        >
          {p === null ? '—' : showExact(p.breakEven, dp)}
        </span>
      </div>
    </>
  );
}

/** Earlier orders kept under the ticket. */
const EARLIER_KEPT = 3;

/** What the ticket's status line adds to an order with no answer after the wait. */
const NO_ANSWER_NOTE =
  'The order may still be live. Check the open orders: sending again can create a second order.';

/**
 * An accepted order's fills as the ticket says them, from this run's fills
 * of its order id (the average at the tick, rounded) and the quantity this
 * client sent: `Filled 15 @ 1,006.20`; `Partially filled 10 of 15 @ …`
 * while it is open; once it ended short, `Partially filled 10 of 15 @ avg
 * …, 5 cancelled (IOC)`, or for a position's Close `10 of 15 closed @ avg
 * …; 5 remain open`.
 */
export function fillNote(
  orders: OrdersClient,
  i: Instrument,
  orderId: bigint,
  clOrdId: bigint | null = null,
  session: number | null = null,
): string | null {
  let qty = 0n;
  let cash = 0n;
  for (const f of orders.account.runFills(i.id)) {
    if (f.orderId !== orderId) continue;
    qty += f.qty;
    cash += f.qty * f.price;
  }
  if (qty === 0n) return null;
  const avg = averageFill({ pq: cash, q: qty }, i.tick);
  const at = avg === null ? '' : ` @ ${showExact(avg, priceDecimals(i.tick))}`;
  const open = orders.account.openOrders().some((o) => o.orderId === orderId);
  const q = showQuantity(qty as Lots, i.lot);
  const s = clOrdId === null ? undefined : orders.account.sentOrder(session, clOrdId);
  // Measured against the order as it is now: a Modify that changed the
  // quantity sets a new whole (filled then plus the new open quantity).
  const replaced = orders.account.orderQtyAfterReplace(orderId);
  const whole = replaced ?? s?.qty;
  const of = whole === undefined ? '' : ` of ${showQuantity(whole, i.lot)}`;
  const modified =
    replaced !== undefined && s !== undefined && replaced !== s.qty
      ? ` (modified from ${showQuantity(s.qty, i.lot)})`
      : '';
  if (open) return `Partially filled ${q}${of}${at}${modified}`;
  if (whole === undefined || qty >= whole) return `Filled ${q}${at}${modified}`;
  const rest = showQuantity((whole - qty) as Lots, i.lot);
  const avgAt = avg === null ? '' : ` @ avg ${showExact(avg, priceDecimals(i.tick))}`;
  if (s?.close === true) return `${q}${of} closed${avgAt}; ${rest} remain open`;
  return `Partially filled ${q}${of}${avgAt}, ${rest} cancelled${s?.tif === 'ioc' ? ' (IOC)' : ''}${modified}`;
}

/**
 * How an accepted order ended with nothing filled, from its history row
 * ("cancelled", "cancelled: its order session closed"), or `null` while it is open.
 */
function endedNote(orders: OrdersClient, orderId: bigint): string | null {
  if (!orders.orderEnded(orderId)) return null;
  const h = orders.account.orderHistory().find((e) => e.orderId === orderId);
  if (h === undefined) return 'ended';
  const why = h.reason === 'requested' ? null : endReason(h);
  return why === null ? h.status : `${h.status}: ${why.text}`;
}

/**
 * What a request's note says: its state, what to do about it, and last its
 * ClOrdId and session, which only a report needs (QA N132).
 */
function requestNote(r: RequestEntry, orders?: OrdersClient, i?: Instrument): string {
  const who = `ClOrdId ${r.clOrdId.toString()}, session ${r.session ?? 'none'}`;
  switch (r.state) {
    case 'pending':
      return `Sent (${who}): waiting for the answer`;
    case 'accepted': {
      const filled =
        orders !== undefined && i !== undefined && r.kind === 'newOrder' && r.orderId !== 0n
          ? fillNote(orders, i, r.orderId, r.clOrdId, r.session)
          : null;
      if (filled !== null) return `${filled} (${who})`;
      // An order that ended with nothing filled is no longer "Accepted": the
      // note says how it ended (it read Accepted after the order was cancelled).
      const ended = orders !== undefined && r.orderId !== 0n ? endedNote(orders, r.orderId) : null;
      return ended === null ? `Accepted (${who})` : `Accepted, then ${ended} (${who})`;
    }
    case 'rejected': {
      const { text, code } = rejectText(r.reason ?? '');
      return `Rejected: ${text}${code === null ? '' : ` · ${code}`} (${who})`;
    }
    case 'unconfirmed':
      return `Not confirmed: no answer before the session ended or it was dismissed; check the open orders (${who})`;
    case 'ended':
      return `Order ended: ${r.reason === 'filled' ? 'filled' : `cancelled, ${cancelReasonText(r.reason ?? '')}`}${r.detail === null ? '' : ` (then ${rejectText(r.detail).text})`} (${who})`;
  }
}

/** True once `r` has waited `NO_ANSWER_MS` (re-rendered by a one-second tick). */
function useWaited(orders: OrdersClient, r: RequestEntry | undefined): boolean {
  const [, tick] = useState(0);
  useEffect(() => {
    if (r === undefined) return;
    const handle = setInterval(() => {
      tick((n) => n + 1);
    }, 1000);
    return () => {
      clearInterval(handle);
    };
  }, [r]);
  return r !== undefined && orders.now() - r.sentAt >= NO_ANSWER_MS;
}

function lookup(market: MarketStore, id: number): Instrument | null {
  return market.instrument(id) ?? null;
}

/**
 * A full-width row's text kept inside the visible part of its scroll box:
 * the row's cell is as wide as the table, which may be wider than the box,
 * so the text holds to the box's left edge and wraps at its width.
 */
function InBox({ children }: { children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = ref.current;
    if (el === null || typeof ResizeObserver === 'undefined') return;
    let box: HTMLElement | null = null;
    for (let a = el.parentElement; a !== null && box === null; a = a.parentElement) {
      const x = getComputedStyle(a).overflowX;
      if (x === 'auto' || x === 'scroll') box = a;
    }
    if (box === null) return;
    const b = box;
    const fit = () => {
      el.style.maxWidth = `${String(Math.max(0, b.clientWidth - 24))}px`;
    };
    fit();
    const ro = new ResizeObserver(fit);
    ro.observe(b);
    return () => {
      ro.disconnect();
    };
  }, []);
  return (
    <div ref={ref} className={styles.inBox}>
      {children}
    </div>
  );
}

/** One open order, with Modify (`replaceOrder`) and Cancel. */
function OpenOrderRow({
  orders,
  market,
  o,
  open,
  phase,
  wide = false,
  silent = false,
}: {
  orders: OrdersClient;
  market: MarketStore;
  o: OpenOrder;
  open: boolean;
  phase: RunPhase;
  /** The Portfolio layout: ids first, original qty, leaves and status. */
  wide?: boolean;
  /** A bulk action touched it: the feedback shows but is not announced. */
  silent?: boolean;
}) {
  useStoreKey(market, `instrument:${o.instrument}`);
  const i = lookup(market, o.instrument);
  // Modify is order entry: closed while the run starts or seals, or the instrument is not Active.
  const closed = entryClosed(phase, i?.status);
  const [edit, setEdit] = useState<{ price: string; qty: string } | null>(null);
  const [note, setNote] = useState<string | null>(null);
  // Checked as it is typed, with the ticket's checks and sentences (QA 77):
  // a field holding text that is wrong is marked and its sentence, tied to
  // it, is on the row's line; a blank one is a prompt in Save's title. Save
  // waits until both are right, as the ticket's submit does.
  const typed =
    edit !== null && i !== null ? ticketProblems(i, 'limit', edit.price, edit.qty) : null;
  const icebergBad =
    edit !== null && i !== null && o.displayQty !== undefined && typed?.qty === null
      ? icebergQtyProblem(i, o.displayQty, edit.qty)
      : null;
  const saveProblem =
    edit !== null && i !== null
      ? (ticketProblem(i, 'limit', edit.price, edit.qty) ?? icebergBad)
      : null;
  const priceBad = edit !== null && edit.price.trim() !== '' ? (typed?.price ?? null) : null;
  const qtyBad = edit !== null && edit.qty.trim() !== '' ? (typed?.qty ?? icebergBad) : null;
  const fieldIds = useId();
  const priceErrId = `${fieldIds}-price`;
  const qtyErrId = `${fieldIds}-qty`;
  const noAnswerId = `${fieldIds}-no-answer`;
  // This row's last Modify: a rejection is said in the row (and announced).
  const [lastReplace, setLastReplace] = useState<string | null>(null);
  const replacing = orders.pendingRequest('replaceOrder', o.orderId);
  const lastAnswer = lastReplace === null ? undefined : orders.request(lastReplace);
  // A Modify the book refused ended the order: `ModifyEndNote` says so, as
  // this row goes away, and "Modify rejected" would read as still open (QA N160).
  const replaceRejected =
    lastAnswer?.state === 'rejected' && lastAnswer.reason?.startsWith('BookRefused') !== true
      ? (() => {
          const { text, code } = rejectText(lastAnswer.reason ?? '');
          return `Modify rejected: ${text}${code === null ? '' : ` · ${code}`} `;
        })()
      : null;
  const ended = orders.orderEnded(o.orderId);
  // Focus goes back to Modify when the editor closes (Save, Keep, Escape).
  const modify = useRef<HTMLButtonElement>(null);
  const editing = edit !== null;
  // After Save, Modify is disabled until the replace is answered: focus
  // waits for it to be enabled again, so it never falls to the body.
  const wasEditing = useRef(false);
  const refocus = useRef(false);
  const idle = replacing === undefined;
  useEffect(() => {
    if (wasEditing.current && !editing) refocus.current = true;
    wasEditing.current = editing;
    const b = modify.current;
    if (refocus.current && !editing && b !== null && !b.disabled) {
      b.focus();
      refocus.current = false;
    }
  }, [editing, idle]);
  // An order that ends takes its row, and the focus in it, away (QA N161):
  // focus goes on to the next row's Modify, never to its Cancel, which a
  // second Enter would send; from a field being typed in, to the panel.
  // Noted while the row still holds it: a disabled button loses it.
  const cell = useRef<HTMLTableCellElement>(null);
  const typing = useRef(false);
  useLayoutEffect(() => {
    const at = document.activeElement;
    if (!ended || at === null || cell.current?.closest('tr')?.contains(at) !== true) return;
    refocus.current = true;
    typing.current = at instanceof HTMLInputElement;
  }, [ended]);
  useLayoutEffect(() => {
    const td = cell.current;
    return () => {
      if (td === null) return;
      const at = document.activeElement;
      const here = at !== null && td.closest('tr')?.contains(at) === true;
      // The user has moved it elsewhere: it stays there.
      if (!here && !(refocus.current && (at === null || at === document.body))) return;
      const field = typing.current || at instanceof HTMLInputElement;
      const to = focusPastRow(td, field ? null : 'modify');
      // After React's commit, which puts the focus back where it was.
      queueMicrotask(() => {
        if (to?.isConnected === true) to.focus();
      });
    };
  }, []);
  // Enter saves and Escape keeps the order, as in the ticket form.
  const onKey = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      save();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      setEdit(null);
    }
  };
  const save = () => {
    if (i === null || edit === null || closed !== null || saveProblem !== null) return;
    // Both fields passed the checks above, so they parse.
    const r = orders.replace(
      o.orderId,
      parsePrice(edit.price, i.tick),
      parseQuantity(edit.qty, i.lot),
    );
    setNote(r === null ? 'Not sent: no open session, or a replace is pending' : null);
    if (r !== null) {
      setLastReplace(r);
      setEdit(null);
    }
  };
  const rowText =
    replacing !== undefined
      ? 'Modify sent '
      : orders.pendingRequest('cancelOrder', o.orderId) !== undefined
        ? 'Cancel sent '
        : (replaceRejected ?? '');
  const rowTone = replaceRejected !== null && rowText === replaceRejected ? ui.sell : ui.muted;
  // The sticky action cell holds its buttons only, so it never grows with
  // text and covers the inputs: the live region in it is visually hidden,
  // and what it says shows in a full-width row under the order.
  const actions = (
    <td ref={cell} className={styles.actions} data-sticky="end">
      {/* Short feedback of the row's own action; it clears when the report answers it. */}
      {/* The live region stays mounted and polite; while a bulk note speaks
          for the row, its text sits in an aria-hidden child. */}
      <span className={ui.srOnly} role="status" aria-live="polite">
        {silent ? <span aria-hidden="true">{rowText}</span> : rowText}
      </span>
      {edit === null ? (
        <button
          type="button"
          ref={modify}
          className={`${ui.button} ${ui.ghostButton} ${ui.small} ${styles.modifyButton}`}
          aria-label={`modify ${o.orderId.toString()}`}
          disabled={!open || ended || replacing !== undefined || i === null || closed !== null}
          title={closed ?? undefined}
          onClick={() => {
            if (i === null) return;
            setNote(null);
            setLastReplace(null);
            setEdit({
              price: formatPrice(o.price, i.tick),
              qty: formatQuantity(o.leaves, i.lot),
            });
          }}
        >
          Modify
        </button>
      ) : (
        <>
          <button
            type="button"
            className={`${ui.button} ${ui.small}`}
            aria-label={`save ${o.orderId.toString()}`}
            disabled={closed !== null || saveProblem !== null}
            title={closed ?? saveProblem ?? undefined}
            onClick={save}
          >
            Save
          </button>{' '}
          <button
            type="button"
            className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
            onClick={() => {
              setEdit(null);
            }}
          >
            Keep
          </button>
        </>
      )}{' '}
      <CancelCell orders={orders} orderId={o.orderId} open={open} noAnswerId={noAnswerId} />
    </td>
  );
  const priceCell = (
    <td>
      {edit === null ? (
        i ? (
          showPrice(o.price, i.tick)
        ) : (
          o.price.toString()
        )
      ) : (
        <input
          className={styles.cellInput}
          aria-label={`new price ${o.orderId.toString()}`}
          autoFocus
          aria-invalid={priceBad !== null}
          aria-describedby={priceBad === null ? undefined : priceErrId}
          onKeyDown={onKey}
          value={edit.price}
          onChange={(e) => {
            setNote(null);
            setEdit({ ...edit, price: e.target.value });
          }}
        />
      )}
    </td>
  );
  const leavesCell = (
    <td>
      {edit === null ? (
        <>
          {i ? showQuantity(o.leaves, i.lot) : o.leaves.toString()}
          {/* Once what is left fits in what it shows, nothing is hidden (QA N157). */}
          {o.displayQty !== undefined && o.displayQty < o.leaves && (
            <span className={`${ui.caption} ${ui.secondary}`}>
              {' '}
              shows {i ? showQuantity(o.displayQty, i.lot) : o.displayQty.toString()}
            </span>
          )}
        </>
      ) : (
        <input
          className={styles.cellInput}
          aria-label={`new quantity ${o.orderId.toString()}`}
          aria-invalid={qtyBad !== null}
          aria-describedby={qtyBad === null ? undefined : qtyErrId}
          onKeyDown={onKey}
          value={edit.qty}
          onChange={(e) => {
            setNote(null);
            setEdit({ ...edit, qty: e.target.value });
          }}
        />
      )}
    </td>
  );
  const lot = (v: Lots) => (i ? showQuantity(v, i.lot) : v.toString());
  const total = (o.cumQty + o.leaves) as Lots;
  const pct = wholePercent(o.cumQty, total);
  const statusCell = (
    <td>
      <span className={`${ui.badge} ${o.cumQty > 0n ? styles.partialBadge : ''}`}>
        {o.cumQty > 0n ? `Partial ${String(pct ?? 0n)}%` : 'New'}
      </span>
    </td>
  );
  const cancelPending = orders.pendingRequest('cancelOrder', o.orderId);
  const cancelWaited = useWaited(orders, cancelPending);
  const noAnswer = cancelPending !== undefined && cancelWaited;
  const said = (
    <>
      {note !== null && (
        <span className={ui.sell} title={note}>
          {note}{' '}
        </span>
      )}
      {priceBad !== null && (
        <span id={priceErrId} className={ui.sell} title={priceBad}>
          {priceBad}
        </span>
      )}
      {qtyBad !== null && (
        <span id={qtyErrId} className={ui.sell} title={qtyBad}>
          {qtyBad}
        </span>
      )}
      {noAnswer && <span id={noAnswerId}>No answer yet; the order may still be live. </span>}
      {/* Said by the action cell's live region; shown here. */}
      <span className={rowTone} aria-hidden="true">
        {rowText}
      </span>
    </>
  );
  // While the order is modified its line is kept, empty or not (QA 76): a
  // field's problem comes and goes as it is typed and the rows under it do
  // not move, unless the row is so narrow that its text wraps: a figure is
  // never cut, as a touch screen has no title to read it from.
  const problems =
    editing || note !== null || noAnswer || rowText.trim() !== '' ? (
      <tr className={styles.rowProblems}>
        <td colSpan={wide ? 11 : 9}>
          <InBox>{editing ? <div className={styles.editLine}>{said}</div> : said}</InBox>
        </td>
      </tr>
    ) : null;
  const row = wide ? (
    <tr>
      <td className={ui.text}>{i?.symbol ?? o.instrument}</td>
      <td>{orderSide(name(o.side), o.positionSide)}</td>
      {priceCell}
      <td>{lot(total)}</td>
      <td>{lot(o.cumQty)}</td>
      {leavesCell}
      {statusCell}
      <td>{o.orderId.toString()}</td>
      <td>{o.clOrdId.toString()}</td>
      <td>{o.session === 0 ? 'venue' : o.session}</td>
      {actions}
    </tr>
  ) : (
    <tr>
      <td className={ui.text}>{i?.symbol ?? o.instrument}</td>
      <td>{orderSide(name(o.side), o.positionSide)}</td>
      {priceCell}
      {leavesCell}
      <td>{i ? showQuantity(o.cumQty, i.lot) : o.cumQty.toString()}</td>
      <td>{o.orderId.toString()}</td>
      <td>{o.clOrdId.toString()}</td>
      <td>{o.session === 0 ? 'venue' : o.session}</td>
      {actions}
    </tr>
  );
  return (
    <>
      {row}
      {problems}
    </>
  );
}

/** What the end of an order by its own Modify says (QA N160). */
function modifyEndText(e: ModifyEnd, symbol: string): string {
  const which = `order ${e.orderId.toString()} on ${symbol}`;
  if (e.reason === null) {
    return `The rest of ${which} was cancelled: at the new price it would trade with your own order`;
  }
  const { text, code } = rejectText(e.reason);
  const why =
    e.reason === 'BookRefused (SelfTradePrevention)'
      ? 'the new price would trade with your own order'
      : `it could not move to the new price. ${text}`;
  return `O${which.slice(1)} was cancelled: ${why}${code === null ? '' : ` · ${code}`}`;
}

/**
 * Over the open orders, outside their scroll box: the order the last Modify
 * ended, whose row is gone. It stays until the next request. The live region
 * is always mounted, so the text is announced when it comes.
 */
export function ModifyEndNote({ orders, market }: { orders: OrdersClient; market: MarketStore }) {
  useOrders(orders);
  const e = orders.endedByModify();
  return (
    <div role="status">
      {e !== null && (
        <p className={`${styles.note} ${ui.sell}`}>
          {modifyEndText(e, lookup(market, e.instrument)?.symbol ?? String(e.instrument))}
        </p>
      )}
    </div>
  );
}

/**
 * How the last Cancel all goes (N270). The counts change several times a
 * second, so only its start and its result are announced.
 */
export function CancelAllNote({ orders }: { orders: OrdersClient }) {
  useOrders(orders);
  useAccount(orders.account, 'orders');
  useAccount(orders.account, 'session');
  const p = orders.cancelAllProgress();
  const text = p === null ? '' : cancelAllText(p, orders.account.sessionState() === 'open');
  const running = p?.phase === 'running' && p.open > 0;
  return (
    <>
      <div className={ui.srOnly} role="status">
        {running ? `Cancelling ${String(p.ids.size)} order${p.ids.size === 1 ? '' : 's'}` : text}
      </div>
      {p !== null && (
        <p className={styles.note} aria-hidden={!running}>
          {text}
        </p>
      )}
    </>
  );
}

/** Open orders of the account, every session's, each with modify and cancel by `OrderId`. */
export function OpenOrders({
  orders,
  market,
  only = null,
  phase = 'live',
  wide = false,
}: {
  orders: OrdersClient;
  market: MarketStore;
  only?: InstrumentId | null;
  /** The run phase: Modify is closed unless the run is live. */
  phase?: RunPhase;
  /** The Portfolio layout (see `OpenOrderRow`). */
  wide?: boolean;
}) {
  useAccount(orders.account, 'orders');
  useAccount(orders.account, 'session');
  useOrders(orders);
  const list = orders.account.openOrders().filter((o) => only === null || o.instrument === only);
  const open = orders.account.sessionState() === 'open';
  // Orders of a Cancel all: its note is announced (`CancelAllNote`), not each row's.
  const silent = orders.cancelAllProgress()?.ids;
  return (
    <section aria-label="open orders">
      <StreamNote orders={orders} />
      {list.length === 0 ? (
        <p className={ui.empty}>{emptyText('open orders', only, market)}</p>
      ) : (
        <table className={ui.table}>
          <thead>
            {wide ? (
              <tr>
                <th className={ui.text}>Instrument</th>
                <th className={styles.sideCell}>Side</th>
                <th>Price</th>
                <th>Qty</th>
                <th>Filled</th>
                <th>Leaves</th>
                <th className={styles.sideCell}>Status</th>
                <th>Order ID</th>
                <th>ClOrdId</th>
                <th>Session</th>
                <th data-sticky="end">
                  <span className={ui.srOnly}>Actions</span>
                </th>
              </tr>
            ) : (
              <tr>
                <th>Instrument</th>
                <th className={styles.sideCell}>Side</th>
                <th>Price</th>
                <th>Open</th>
                <th>Filled</th>
                <th>Order</th>
                <th>ClOrdId</th>
                <th>Session</th>
                <th data-sticky="end">
                  <span className={ui.srOnly}>Actions</span>
                </th>
              </tr>
            )}
          </thead>
          <tbody>
            {list.map((o) => (
              <OpenOrderRow
                key={o.orderId.toString()}
                orders={orders}
                market={market}
                o={o}
                open={open}
                phase={phase}
                wide={wide}
                silent={silent?.has(o.orderId) === true}
              />
            ))}
          </tbody>
        </table>
      )}
    </section>
  );
}

/**
 * A row's cancel: disabled while a cancel is pending or once the order's
 * done report arrived (before the view drops the row); a cancel with no
 * answer after `NO_ANSWER_MS` can be dismissed.
 */
function CancelCell({
  orders,
  orderId,
  open,
  noAnswerId,
}: {
  orders: OrdersClient;
  orderId: bigint;
  open: boolean;
  /** The row's "no answer yet" sentence, which Dismiss is about. */
  noAnswerId: string;
}) {
  const pending = orders.pendingRequest('cancelOrder', orderId);
  const waited = useWaited(orders, pending);
  const ended = orders.orderEnded(orderId);
  return (
    <>
      <button
        type="button"
        className={`${ui.button} ${ui.dangerOutline} ${ui.small}`}
        aria-label={`cancel ${orderId.toString()}`}
        disabled={!open || pending !== undefined || ended}
        onClick={(e) => {
          const b = e.currentTarget;
          if (orders.cancel(orderId) !== null && document.activeElement === b) focusAfterCancel(b);
        }}
      >
        {ended ? 'Ended' : pending !== undefined ? 'Cancelling' : 'Cancel'}
      </button>
      {pending !== undefined && waited && (
        <>
          {' '}
          <button
            type="button"
            className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
            aria-label={`dismiss cancel ${orderId.toString()}`}
            aria-describedby={noAnswerId}
            onClick={() => {
              orders.dismiss(pending.reqId);
            }}
          >
            Dismiss
          </button>
        </>
      )}
    </>
  );
}

/**
 * Where focus goes when a row goes with its order: the same action of the
 * next row (else of the one before), else the panel's selected tab or the
 * panel itself, never the page. With no `action`, straight to the panel.
 */
function focusPastRow(from: Element, action: 'cancel' | 'modify' | null): HTMLElement | null {
  const row = from.closest('tr');
  const step = (next: (r: Element) => Element | null): HTMLElement | null => {
    for (let r = row === null ? null : next(row); r !== null; r = next(r)) {
      const b = r.querySelector<HTMLElement>(
        `button[aria-label^="${action ?? ''} "]:not(:disabled)`,
      );
      if (b !== null) return b;
    }
    return null;
  };
  const beside =
    action === null
      ? null
      : (step((r) => r.nextElementSibling) ?? step((r) => r.previousElementSibling));
  if (beside !== null) return beside;
  const panel = from.closest('section');
  const tab = panel?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]');
  if (tab) return tab;
  if (panel?.hasAttribute('tabindex') === false) panel.tabIndex = -1;
  return panel;
}

/** A row's Cancel is disabled at once and its row goes with the order. */
function focusAfterCancel(button: HTMLButtonElement): void {
  focusPastRow(button, 'cancel')?.focus();
}

/**
 * An account list's empty state, as a sentence: with "This instrument"
 * ticked it names the instrument, so a filter hiding rows is not read as
 * none at all.
 */
function emptyText(
  what: string,
  only: InstrumentId | null,
  market: MarketStore,
  yet = false,
): string {
  const symbol = only === null ? null : (market.instrument(only)?.symbol ?? null);
  return symbol === null
    ? `No ${what}${yet ? ' yet' : ''}.`
    : `No ${what} on ${symbol}${yet ? ' yet' : ''}; untick This instrument to see every instrument.`;
}

/** Portfolio's fills per page. */
export const FILLS_PAGE = 50;

/** "Showing the latest 50 of 414" under a list that keeps the newest only. */
export function KeptNote({
  shown,
  total,
  csv = false,
}: {
  shown: number;
  total: number;
  csv?: boolean;
}) {
  if (total <= shown) return null;
  return (
    <p className={`${ui.caption} ${ui.muted}`}>
      Showing the latest {shown} of {total}
      {csv ? '; Export CSV has all.' : '.'}
    </p>
  );
}

/**
 * A PnL or cash figure: ▲ or ▼ and the sign, so it does not rely on colour
 * alone; money at 2 decimals, half to even (the display rule for money).
 */
const signed = (e: Exact, scale: number): string => {
  const money = scale === MONEY_DECIMALS;
  const s = shownSign(e, scale);
  return `${s > 0 ? '▲ ' : s < 0 ? '▼ ' : ''}${money ? showSignedMoney(e) : showSigned(e, scale)}`;
};
/**
 * The colour of a figure from the value as shown (`signed`): a loss
 * under half a cent reads 0.00 and is not painted as a loss.
 */
const tone = (e: Exact, scale: number): string => signTone(shownSign(e, scale));

const KIND_LABEL: Partial<Record<string, string>> = {
  Perpetual: 'Perp',
  Future: 'Future',
  Option: 'Option',
  Spot: 'Spot',
};

/**
 * A position's delta in the underlying: the size for a linear instrument;
 * for an option, its Black-76 delta (derived from the mark and the
 * forward, or from the smile when the mark has no IV: QA 83) times the
 * size and the contract size.
 */
export function positionDelta(market: MarketStore, i: Instrument, lots: bigint): string {
  const size = exactMul(exactMul(exactInt(lots), exact(i.lot)), exact(i.contractSize));
  if (i.kind !== 'Option') return showSigned(size, 2);
  const d = shownNow(market, i);
  return d === null ? '—' : formatSignedGeometry(scaledDelta(d.delta, exactGeometry(size)), 2);
}

function DeltaCell({ market, i, lots }: { market: MarketStore; i: Instrument; lots: bigint }) {
  const d = i.kind === 'Option' ? shownNow(market, i) : null;
  return (
    <td
      title={i.kind === 'Option' ? shownTitle(d) : undefined}
      className={d?.model ? ui.model : undefined}
      data-model={d?.model ? true : undefined}
    >
      {positionDelta(market, i, lots)}
    </td>
  );
}

/** A position's entry, uPnL and net rPnL, and where they came from. */
export interface PositionFigures {
  /** The average entry price: shown at the tick's scale, `fine` for the title. */
  readonly avg: { readonly shown: Exact; readonly fine: string } | null;
  /** Unrealised PnL at the mark, USDC. */
  readonly upnl: Exact | null;
  /** Realised PnL net of fees (the API's `realised` minus `fees`), USDC. */
  readonly rpnl: Exact | null;
  /** `rpnl` is gross: fills from an older server carry no fee. */
  readonly gross: boolean;
  /** `view`: the collateral view's row; `fills`: this run's fills; `none`: neither. */
  readonly source: 'view' | 'fills' | 'none';
}

/** The collateral view's economics row for `id`, if it holds this size (else it is older than the position). */
export function viewRow(
  account: AccountStore,
  id: InstrumentId,
  lots: bigint,
  leg?: PositionSide,
): PositionEconomics | null {
  const row = account
    .collateralView()
    ?.positions?.find((r) => r.instrument === id && r.positionSide === leg);
  return row !== undefined && row.lots === lots ? row : null;
}

/**
 * A position's figures (QA 37 N10): from the account view's collateral
 * row (ADR 0024), which needs no order session and no fill history; else
 * derived from this run's fills when they add up to the view's position.
 * uPnL is at the mark shown beside it (the row's basis at that mark), the
 * row's own `upnl` while no mark is known.
 */
export function positionFigures(
  account: AccountStore,
  i: Instrument,
  lots: bigint,
  mark: PublishedDecimal | null,
  /** The leg `lots` are of, on a hedged account (ADR 0028). */
  leg?: PositionSide,
): PositionFigures {
  const scale = priceDecimals(i.tick);
  const d = account.decimals();
  const row = d === null ? null : viewRow(account, i.id, lots, leg);
  if (row !== null && d !== null) {
    const atMark =
      mark === null
        ? null
        : exactMul(
            exactMul(exactMul(exact(mark), exactInt(lots)), exact(i.lot)),
            exact(i.contractSize),
          );
    const upnl =
      atMark !== null
        ? exactSub(atMark, quantaExact(row.basis, d))
        : row.upnl === undefined
          ? null
          : quantaExact(row.upnl, d);
    return {
      avg:
        row.entryPrice === undefined
          ? null
          : {
              shown: exactRound(exact(row.entryPrice), scale),
              fine: formatPublished(row.entryPrice),
            },
      upnl,
      rpnl: quantaExact(row.realised - row.fees, d),
      gross: false,
      source: 'view',
    };
  }
  const fills = leg === undefined ? account.runFills(i.id) : account.legFills(i.id, leg);
  const { stats, complete } = positionStats(account, i.id, lots, fills);
  if (!complete) return { avg: null, upnl: null, rpnl: null, gross: false, source: 'none' };
  const avg = averagePrice(stats, i, scale);
  const avgFine = averagePrice(stats, i, scale + 2);
  const net = d === null ? null : ledgerRealisedNet(fills, specOf(i), d);
  return {
    avg: avg === null ? null : { shown: avg, fine: avgFine === null ? '' : formatExact(avgFine) },
    upnl: mark === null ? null : unrealized(stats, mark, i),
    rpnl: net ?? quoteOf(stats.realized, i),
    gross: net === null,
    source: 'fills',
  };
}

/** The rPnL column's header title (QA 37 N11): net of fees, unlike the API's `realised`. */
export const RPNL_NET_TITLE = 'Realized PnL net of fees, before funding';

/**
 * One position: size from the account view; average entry and PnL from
 * the collateral view's row for it, else derived from this run's fills and
 * the mark, shown only when the fills the client saw add up to the view's
 * position (else part of the history is missing).
 */
function PositionRow({
  orders,
  market,
  instrument: id,
  leg,
  lots,
  onClose,
  wide = false,
  onTpSlGone,
  onRowFocus,
}: {
  orders: OrdersClient;
  market: MarketStore;
  instrument: InstrumentId;
  /** The leg the row is, on a hedged account (ADR 0028). */
  leg?: PositionSide | undefined;
  lots: bigint;
  onClose?: ((id: InstrumentId, side: OrderSide, qty: Lots) => void) | undefined;
  /** The Portfolio layout: kind, delta and liquidation price columns, arrows on PnL. */
  wide?: boolean;
  /** Its TP/SL dialog went with the position while it held the focus. */
  onTpSlGone?: (symbol: string) => void;
  /** The focus entered the row (or its TP/SL dialog, a portal child). */
  onRowFocus?: (key: string) => void;
}) {
  useStoreKey(market, `mark:${id}`);
  useStoreKey(market, wide ? 'reference' : 'none');
  useStoreKey(market, wide ? 'clock' : 'none');
  useStoreKey(market, `instrument:${id}`);
  // The figures come from the collateral view's row (QA 37 N10), in both layouts.
  useAccount(orders.account, 'collateral');
  const narrow = useNarrowPositions();
  // By the name where the table may be wider than its panel, so it is always in view.
  const tpSlFirst = narrow || wide;
  const i = lookup(market, id);
  if (i === null) {
    return (
      <tr>
        <td className={ui.text}>{id}</td>
        {wide && <td />}
        <td />
        <td>{lots.toString()}</td>
        <td colSpan={wide ? 10 : 7} />
      </tr>
    );
  }
  const scale = priceDecimals(i.tick);
  const mark = market.mark(id);
  const cash = MONEY_DECIMALS;
  // Shown rounded once, at the tick's scale; the title is finer.
  const { avg, upnl, rpnl, gross, source } = positionFigures(orders.account, i, lots, mark, leg);
  const named = rowName(i.symbol, leg);
  const complete = source !== 'none';
  const absLots = lots < 0n ? -lots : lots;
  const notionalAtMark =
    mark === null
      ? null
      : exactMul(
          exactMul(exactMul(exact(mark), exactInt(absLots)), exact(i.lot)),
          exact(i.contractSize),
        );
  const missing =
    'Not in the latest margin data, and fills before this client connected, or before a replay gap, are missing';
  const pnl = (v: Exact | null) => (v === null ? '—' : signed(v, cash));
  const tpSl = (
    <td className={styles.tpSlCell}>
      <TpSl
        orders={orders}
        market={market}
        instrument={i}
        lots={lots}
        leg={leg}
        entry={avg?.shown ?? null}
        onGone={() => onTpSlGone?.(named)}
      />
    </td>
  );
  return (
    <tr
      onFocus={() => {
        onRowFocus?.(
          rowKey({ instrument: id, ...(leg === undefined ? {} : { positionSide: leg }) }),
        );
      }}
    >
      <td className={ui.text}>{i.symbol}</td>
      {tpSlFirst && tpSl}
      {wide && (
        <td>
          <span className={`${ui.badge} ${styles.kindBadge}`}>
            {typeof i.kind === 'string' ? (KIND_LABEL[i.kind] ?? i.kind) : 'unknown'}
          </span>
        </td>
      )}
      <td className={styles.sideCell}>
        {lots === 0n ? '' : sideBadge(lots > 0n ? 'long' : 'short')}
      </td>
      <td>{showQuantity(absLots as Lots, i.lot)}</td>
      <td title={complete ? (avg === null ? undefined : avg.fine) : missing}>
        {avg === null ? '—' : showExact(avg.shown, scale)}
      </td>
      <td title={mark === null ? undefined : formatPublished(mark)}>
        {mark === null ? '—' : showPublished(mark, scale)}
      </td>
      <td title={notionalAtMark === null ? undefined : formatExact(notionalAtMark)}>
        {notionalAtMark === null ? '—' : showMoneyExact(notionalAtMark)}
      </td>
      <td
        className={upnl === null ? '' : tone(upnl, cash)}
        title={complete ? (upnl === null ? undefined : formatExact(upnl)) : missing}
      >
        {pnl(upnl)}
      </td>
      <td
        className={rpnl === null ? '' : tone(rpnl, cash)}
        title={
          complete
            ? rpnl === null
              ? undefined
              : `${formatExact(rpnl)} ${gross ? '(gross: the fills carry no fee)' : '(net of fees)'}`
            : missing
        }
      >
        {pnl(rpnl)}
      </td>
      {wide && <DeltaCell market={market} i={i} lots={lots} />}
      {wide && <ImCell account={orders.account} instrument={id} leg={leg} />}
      {wide && (
        <td>
          <LiquidationPrice account={orders.account} market={market} only={id} />
        </td>
      )}
      {!tpSlFirst && tpSl}
      <td className={styles.actions} data-sticky="end">
        {onClose !== undefined && lots !== 0n && (
          <button
            type="button"
            className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
            aria-label={`Close ${named} position`}
            title={`Close ${named} position: fill the ticket with the closing order (you still send it)`}
            onClick={() => {
              onClose(id, lots > 0n ? 'sell' : 'buy', absLots as Lots);
            }}
          >
            Close
          </button>
        )}
      </td>
    </tr>
  );
}

/** The scenario rule margins the account as one portfolio: the gateway lists no per-position IM. */
export const PORTFOLIO_TITLE =
  'The scenario rule margins the account as one portfolio, netted: there is no per-position split';

/** Whether the run's margin rule is the scenario (portfolio) rule, from the welcome's economics. */
export function portfolioMargined(account: AccountStore): boolean {
  return account.economics()?.margin.rule === SCENARIO_RULE;
}

/** A position's IM from the last collateral view (XM8-16); a dash when it is not listed. */
function ImCell({
  account,
  instrument,
  leg,
}: {
  account: AccountStore;
  instrument: InstrumentId;
  leg?: PositionSide | undefined;
}) {
  if (portfolioMargined(account)) {
    return <td title={PORTFOLIO_TITLE}>Portfolio margin</td>;
  }
  const c = account.collateralView();
  const d = account.decimals();
  const m = c?.margins?.find((x) => x.instrument === instrument);
  // On the net position (ADR 0028): it shows on the leg of its side, so the rows add up.
  const net = account.positionLots(instrument);
  if (
    leg !== undefined &&
    c !== null &&
    d !== null &&
    (net === 0n || net > 0n !== (leg === 'long'))
  )
    return (
      <td title="Margin is on the net position: the larger leg carries it">
        {showMoney(0n as Quanta, d)}
      </td>
    );
  if (m === undefined || d === null) {
    return (
      <td title="Not in the latest margin data: none yet, or a position it could not price">—</td>
    );
  }
  return <td title={`MM ${showMoney(m.mm, d)}`}>{showMoney(m.im, d)}</td>;
}

/** Positions: size from the account view, average entry and PnL from this run's fills. */
export function Positions({
  orders,
  market,
  only = null,
  onClose,
  wide = false,
  match,
}: {
  orders: OrdersClient;
  market: MarketStore;
  only?: InstrumentId | null;
  onClose?: (id: InstrumentId, side: OrderSide, qty: Lots) => void;
  /** The Portfolio layout (see `PositionRow`). */
  wide?: boolean;
  /** Keep only these instruments (the Portfolio's All / Linear / Options chips). */
  match?: (i: Instrument | undefined) => boolean;
}) {
  useAccount(orders.account, 'positions');
  useAccount(orders.account, 'events');
  const section = useRef<HTMLElement>(null);
  // The row that last held the focus (its instrument, its index), and a TP/SL
  // dialog that went with its row while it held the focus.
  const focused = useRef<{ key: string; index: number } | null>(null);
  const dialogGone = useRef<string | null>(null);
  const [notice, setNotice] = useState<{ text: string; n: number } | null>(null);
  const tpSlGone = useCallback((symbol: string) => {
    dialogGone.current = symbol;
  }, []);
  // A replay gap or the end of recovery changes whether the fills add up.
  useAccount(orders.account, 'session');
  // Flat rows are dropped; what they realised stays in the run's rPnL line
  // below, from the fills (after a reload, once they are replayed). Spot is
  // not a position, as in the design: what was bought or sold is in the XYZ
  // balance (Margin & risk), which counts the run's starting XYZ too.
  useStoreKey(market, 'instruments');
  const list = orders.account
    .positionRows()
    .filter(
      (p) =>
        isPosition(p, market) &&
        (only === null || p.instrument === only) &&
        (match === undefined || match(market.instrument(p.instrument))),
    );
  // The run's total from the rows' own figures plus the closed positions'
  // fills; else the open positions' (QA 39 N14); else not known (QA 41).
  useAccount(orders.account, 'collateral');
  const total = runRealizedTotal(orders, market);
  const ids = list.map(rowKey).join(',');
  // The focused row went (closed, filtered out, a new run) and the focus
  // fell to the page: to the row now at its place, else the last row, else
  // the panel. "Closed" is said only when the position went flat.
  useEffect(() => {
    const was = focused.current;
    const symbol = dialogGone.current;
    dialogGone.current = null;
    const s = section.current;
    if (was === null || s === null) return;
    if (ids.split(',').includes(was.key)) return;
    focused.current = null;
    const active = document.activeElement;
    if (active !== null && active !== document.body && document.contains(active)) return;
    const rows = [...s.querySelectorAll('tbody tr')];
    const row = rows[Math.min(was.index, rows.length - 1)];
    const target =
      row?.querySelector<HTMLButtonElement>('button:not(:disabled)') ??
      (row as HTMLElement | undefined);
    (target ?? s).focus({ preventScroll: true });
    const p = orders.account.positionRows().find((x) => rowKey(x) === was.key);
    if (p === undefined || p.lots !== 0n) return;
    const name = rowName(
      market.instrument(p.instrument)?.symbol ?? String(p.instrument),
      p.positionSide,
    );
    const text = `${name} position closed${symbol === null ? '' : '; TP/SL not placed'}`;
    setNotice((n) => ({ text, n: (n?.n ?? 0) + 1 }));
  }, [ids, orders, market]);
  const rowFocus = useCallback(
    (key: string) => {
      focused.current = { key, index: ids.split(',').indexOf(key) };
    },
    [ids],
  );
  const narrow = useNarrowPositions();
  const tpSlFirst = narrow || wide;
  const tpSlHead = (
    <th
      className={styles.tpSlCell}
      title="Take profit and stop loss: reduce-only market triggers, one cancels the other"
    >
      TP / SL
    </th>
  );
  return (
    <section aria-label="positions" ref={section} tabIndex={-1}>
      <p className={ui.srOnly} aria-live="polite">
        {/* A new node each time, so the same text is said again. */}
        {notice !== null && <span key={notice.n}>{notice.text}</span>}
      </p>
      <StreamNote orders={orders} />
      <LiquidationNotice orders={orders} />
      {list.length === 0 ? (
        <p className={ui.empty}>{emptyText('positions', only, market)}</p>
      ) : (
        <table className={`${ui.table} ${styles.positionsTable}`} data-wide={wide ? '' : undefined}>
          <thead>
            <tr>
              <th>Instrument</th>
              {/* In a narrow panel by the name: at the end it was under the Close column. */}
              {tpSlFirst && tpSlHead}
              {wide && <th className={styles.sideCell}>Kind</th>}
              <th className={styles.sideCell}>Side</th>
              <th>Size</th>
              <th title="Average entry price in the latest margin data (from the fills without it)">
                Avg entry
              </th>
              <th>Mark</th>
              <th>Notional</th>
              <th title="Unrealized PnL in the latest margin data (from the fills and the mark without it)">
                uPnL
              </th>
              <th title={RPNL_NET_TITLE}>rPnL net</th>
              {wide && (
                <th title="Options: Black-76 delta on the option's mark and forward (derived) times size; linear: the size">
                  Delta
                </th>
              )}
              {wide && (
                <th title="Initial margin of the position in the latest margin data (M2 rule); under the scenario rule the account is margined as one portfolio, with no split by position">
                  IM
                </th>
              )}
              {wide && (
                <th title="Estimated for a single futures or perpetual position, as if it were the account's only one">
                  Liq. price
                </th>
              )}
              {!tpSlFirst && tpSlHead}
              <th data-sticky="end">
                <span className={ui.srOnly}>Actions</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {list.map((p) => (
              <PositionRow
                key={rowKey(p)}
                orders={orders}
                market={market}
                instrument={p.instrument}
                leg={p.positionSide}
                lots={p.lots}
                onClose={onClose}
                wide={wide}
                onTpSlGone={tpSlGone}
                onRowFocus={rowFocus}
              />
            ))}
          </tbody>
        </table>
      )}
      {!wide && (
        <>
          {total.kind === 'open' ? (
            <p className={`${ui.caption} ${styles.runRealized}`} title={OPEN_ONLY_TITLE}>
              <span className={ui.secondary}>
                Realized this run, open positions only (closed positions need the run&apos;s
                fills):{' '}
              </span>
              <span
                className={`${ui.num} ${tone(total.value, MONEY_DECIMALS)}`}
                title={`${formatExact(total.value)}: ${OPEN_ONLY_TITLE}. ${total.why}`}
              >
                {`${signed(total.value, MONEY_DECIMALS)} USDC`}
              </span>
            </p>
          ) : (
            <p className={`${ui.caption} ${styles.runRealized}`}>
              <span className={ui.secondary}>Realized this run, every instrument: </span>
              {total.kind === 'unknown' ? (
                <span className={ui.num} title={total.why}>
                  {NOT_KNOWN}
                </span>
              ) : (
                <span
                  className={`${ui.num} ${tone(total.value, MONEY_DECIMALS)}`}
                  title={formatExact(total.value)}
                >
                  {`${signed(total.value, MONEY_DECIMALS)} USDC`}
                </span>
              )}
            </p>
          )}
          <p className={styles.footnote}>
            <Icon name="warning" size={12} /> Avg entry, uPnL and rPnL net come from the latest
            margin data (uPnL at the mark shown); rPnL net is realized PnL minus fees, before
            funding. Without that data they are derived from this run&apos;s fills, and show
            &quot;—&quot; while part of the fill history is missing.
          </p>
        </>
      )}
    </section>
  );
}

/** The usage bar's width: the percentage, clamped to 0..100 (the number beside it is not). */
function usageWidth(usage: Exact | null): string {
  if (usage === null || exactSign(usage) <= 0) return '0%';
  if (exactSign(exactSub(usage, exactInt(100n))) >= 0) return '100%';
  return `${formatExact(usage)}%`;
}

/** The margin panel: the collateral view, in the run's cash decimals, by its own seq. */
/** The sum of the positions' uPnL at the mark, or `null` while any is unknown (a mark or part of the fills missing). */
export function totalUnrealized(orders: OrdersClient, market: MarketStore): Exact | null {
  let sum: Exact = exactInt(0n);
  for (const p of orders.account.positionRows()) {
    if (!isPosition(p, market)) continue;
    const i = market.instrument(p.instrument);
    const mark = market.mark(p.instrument);
    if (i === undefined || mark === null) return null;
    const { upnl } = positionFigures(orders.account, i, p.lots, mark, p.positionSide);
    if (upnl === null) return null;
    sum = exactAdd(sum, upnl);
  }
  return sum;
}

/**
 * {@link totalUnrealized}, read again as each position's mark moves, as its
 * row is (QA N49): one figure for the total and the rows it adds up.
 */
export function useTotalUnrealized(orders: OrdersClient, market: MarketStore): Exact | null {
  useAccount(orders.account, 'positions');
  useAccount(orders.account, 'events');
  useAccount(orders.account, 'collateral');
  useStoreKeys(market, [
    'instruments',
    ...orders.account.positionList().map((p) => `mark:${String(p.instrument)}`),
  ]);
  return totalUnrealized(orders, market);
}

/** The margin panel's uPnL row. */
function UnrealizedRow({ orders, market }: { orders: OrdersClient; market: MarketStore }) {
  const u = useTotalUnrealized(orders, market);
  return (
    <div className={ui.row}>
      <span className={ui.secondary}>Unrealized PnL</span>
      <span
        className={`${ui.num} ${u === null ? '' : tone(u, MONEY_DECIMALS)}`}
        title={u === null ? "Needs every position's mark and this run's fills" : formatExact(u)}
      >
        {u === null ? '—' : `${signed(u, MONEY_DECIMALS)} USDC`}
      </span>
    </div>
  );
}

export function Collateral({
  orders,
  xyzQuantum,
  market,
}: {
  orders: OrdersClient;
  xyzQuantum: PublishedDecimal | null;
  /** For the uPnL row. */
  market?: MarketStore;
}) {
  useAccount(orders.account, 'collateral');
  useAccount(orders.account, 'liquidation');
  const c = orders.account.collateralView();
  const d = orders.account.decimals();
  const liq = orders.account.liquidationView();
  const header = (
    <div className={ui.panelHeader}>
      {/* The panel's visible title is its heading. */}
      <h2 className={ui.headingReset}>Margin &amp; risk</h2>
      <span className={ui.spacer} />
      {c !== null && (
        <span className={`${ui.num} ${ui.muted} ${ui.caption}`} title="simulated time of the view">
          {formatSimTime(c.t).slice(11)}
        </span>
      )}
    </div>
  );
  if (c === null || d === null) {
    return (
      <section className={`${ui.panel} ${styles.margin}`} aria-label="collateral">
        {header}
        <div className={styles.marginBody}>
          <StreamNote orders={orders} />
          <p className={ui.muted}>No margin data yet.</p>
        </div>
      </section>
    );
  }
  const q = (v: bigint) => showMoney(v as Quanta, d);
  const usage = c.collateral > 0n ? ratioOf(c.im, c.collateral, 100n, 1) : null;
  const row = (label: string, v: bigint, extra = '') => (
    <div className={ui.row}>
      <span className={ui.secondary}>{label}</span>
      <span className={`${ui.num} ${extra}`} title={formatQuanta(v as Quanta, d)}>
        {q(v)} USDC
      </span>
    </div>
  );
  return (
    <section className={`${ui.panel} ${styles.margin}`} aria-label="collateral">
      {header}
      {/* It may scroll (a short window): a Tab stop, so the keyboard reaches its rows. */}
      <div className={styles.marginBody} tabIndex={0} role="group" aria-label="collateral rows">
        <StreamNote orders={orders} />
        <div className={styles.equity}>
          <span className={`${ui.caption} ${ui.muted}`}>Equity</span>
          <span className={`${ui.num} ${styles.equityValue}`} title={formatQuanta(c.equity, d)}>
            {q(c.equity)}
          </span>
        </div>
        <div className={styles.usage}>
          <div className={ui.row}>
            <span className={`${ui.caption} ${ui.secondary}`}>IM / collateral</span>
            <span className={ui.num}>{usage === null ? '—' : `${formatExact(usage)}%`}</span>
          </div>
          <span className={styles.usageBar} style={{ ['--u' as string]: usageWidth(usage) }} />
          <span className={`${ui.caption} ${ui.muted} ${ui.num}`}>
            <span className={styles.legendDot} data-of="im" aria-hidden="true" />
            IM {q(c.im)} · <span className={styles.legendDot} data-of="mm" aria-hidden="true" />
            MM {q(c.mm)}
          </span>
        </div>
        {market !== undefined && <UnrealizedRow orders={orders} market={market} />}
        {row('Cash', c.cash)}
        {xyzQuantum !== null && (
          <div className={ui.row}>
            <span className={ui.secondary}>XYZ balance</span>
            <span className={ui.num}>{formatAmount(c.xyz, xyzQuantum)} XYZ</span>
          </div>
        )}
        {row('Collateral', c.collateral)}
        {row('Initial margin', c.im)}
        {row('Maintenance margin', c.mm)}
        {row('Available', c.collateral - c.im, c.collateral - c.im >= 0n ? ui.buy : ui.sell)}
        <div className={ui.row}>
          <span className={ui.secondary}>Liquidation</span>
          <span
            className={`${ui.badge} ${liq === null || name(liq.state) === 'ended' ? ui.badgeBuy : ui.badgeSell}`}
          >
            {liq === null ? 'none' : name(liq.state)}
          </span>
        </div>
        <div className={ui.row}>
          <span className={ui.secondary}>Liquidation price</span>
          {market === undefined ? (
            '—'
          ) : (
            <LiquidationPrice account={orders.account} market={market} />
          )}
        </div>
      </div>
    </section>
  );
}

/**
 * The account's events (`accountTimeline`), each with its time: the one
 * list the Trade screen's Account events tab and Portfolio's side column
 * both show, fills included (QA 79). With `only` ("This instrument") the
 * events of that instrument and the account's own, which name none.
 */
export function AccountEvents({
  orders,
  market,
  only = null,
  className = styles.events,
  heading = null,
}: {
  orders: OrdersClient;
  market: MarketStore;
  only?: InstrumentId | null;
  className?: string;
  /** Portfolio's panel title. */
  heading?: ReactNode;
}) {
  const liq = useAccount(orders.account, 'liquidation');
  const events = useAccount(orders.account, 'events');
  const triggers = useAccount(orders.account, 'triggers');
  // The replay's end (the history loaded) is a session change.
  const session = useAccount(orders.account, 'session');
  const instruments = useStoreKey(market, 'instruments');
  const a = orders.account;
  // Built and sorted once per change of what it reads, not on every render.
  const list = useMemo(
    () => accountTimeline(orders, market, 50, { only }),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- the versions are the stores' change signals
    [orders, market, only, events, triggers, liq, session, instruments],
  );
  const loaded = a.historyLoaded();
  const gap = a.replayGap();
  const symbol = only === null ? null : (market.instrument(only)?.symbol ?? String(only));
  return (
    <section className={className} aria-label="account events">
      {heading}
      <TimelineList
        list={list}
        empty={emptyReports(orders, 'No account events yet.', EVENTS_UNSEEN)}
      />
      {symbol !== null && (
        <p className={styles.note}>
          {symbol} events, with the account's own (session, liquidation); untick This instrument to
          see every instrument.
        </p>
      )}
      {list.length > 0 && !loaded && <p className={styles.note}>{HISTORY_NOT_LOADED}.</p>}
      {list.length > 0 && loaded && a.missesEnds(true) && (
        <p className={styles.note}>{EVENTS_UNSEEN}.</p>
      )}
      {gap !== null && (
        <p className={styles.note}>
          Reports before {gap.toString()} are no longer kept by the server: earlier events are not
          listed.
        </p>
      )}
      <KeptNote shown={a.rejectionList().length} total={a.rejectionCount()} />
    </section>
  );
}

/** Recent fills of the account, from the fill reports (13.8.4). */
/** A sim time cell's title: the full date and time, as the cell shows the time only (QA 51). */
export const simTimeTitle = (t: bigint): string => `${formatSimTime(t)} UTC`;

export function Fills({
  orders,
  market,
  only = null,
  wide = false,
}: {
  orders: OrdersClient;
  market: MarketStore;
  only?: InstrumentId | null;
  /** The Portfolio layout: liquidity, trade, order, cash and fee columns. */
  wide?: boolean;
}) {
  useAccount(orders.account, 'events');
  // The replay's end (the history loaded) is a session change.
  useAccount(orders.account, 'session');
  // The page is held by its first fill, not its number: new fills do not
  // shift an older page under the reader. `null` is the newest page.
  const [top, setTop] = useState<bigint | null>(null);
  const list = orders.account.fillList().filter((f) => only === null || f.instrument === only);
  if (wide) {
    // Every fill of the run, newest first, a page of FILLS_PAGE at a time.
    const all = orders.account
      .ledgerInstruments()
      .filter((id) => only === null || id === only)
      .flatMap((id) => orders.account.runFills(id))
      .slice()
      .sort((a, b) => (a.acctSeq > b.acctSeq ? -1 : a.acctSeq < b.acctSeq ? 1 : 0));
    const found = top === null ? 0 : all.findIndex((f) => f.acctSeq <= top);
    const start = found < 0 ? Math.max(0, all.length - FILLS_PAGE) : found;
    const shown = all.slice(start, start + FILLS_PAGE);
    const goTo = (n: number) => {
      setTop(n <= 0 ? null : (all[n]?.acctSeq ?? null));
    };
    return (
      <>
        <WideFills
          market={market}
          list={shown}
          realized={realizedOf(orders, shown)}
          ledger={ledgerRealisedOf(orders, market, shown)}
          decimals={orders.account.decimals()}
          total={shown.length}
          unseen={orders.account.missesReports()}
          empty={emptyReports(orders, 'No fills yet.', FILLS_UNSEEN)}
        />
        {all.length > FILLS_PAGE && (
          <nav className={ui.row} aria-label="fills pages">
            <button
              type="button"
              className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
              disabled={start === 0}
              onClick={() => {
                goTo(start - FILLS_PAGE);
              }}
            >
              Newer
            </button>
            <span className={`${ui.caption} ${ui.secondary}`} aria-live="polite">
              {start + 1} to {start + shown.length} of {all.length}
            </span>
            <button
              type="button"
              className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
              disabled={start + FILLS_PAGE >= all.length}
              onClick={() => {
                goTo(start + FILLS_PAGE);
              }}
            >
              Older
            </button>
          </nav>
        )}
      </>
    );
  }
  return (
    <section aria-label="fills">
      {list.length > 0 && orders.account.missesReports() && (
        <p className={styles.note}>{FILLS_UNSEEN}.</p>
      )}
      {list.length === 0 ? (
        <p className={ui.empty}>
          {emptyReports(orders, emptyText('fills', only, market, true), FILLS_UNSEEN)}
        </p>
      ) : (
        <table className={ui.table}>
          <thead>
            <tr>
              <th>Sim time</th>
              <th className={ui.text}>Instrument</th>
              <th className={styles.sideCell}>Side</th>
              <th>Price</th>
              <th>Qty</th>
              <th>
                <span className={ui.srOnly}>Actions</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {list.map((f) => {
              const i = lookup(market, f.instrument);
              return (
                <tr key={f.acctSeq.toString()}>
                  {/* The time only, as the tape, Portfolio and Order history; the date is in the title. */}
                  <td title={simTimeTitle(f.t)}>{formatSimClock(f.t)}</td>
                  <td className={ui.text}>{i?.symbol ?? f.instrument}</td>
                  <td>{orderSide(name(f.side), f.positionSide)}</td>
                  <td>{i ? showPrice(f.price, i.tick) : f.price.toString()}</td>
                  <td>{i ? showQuantity(f.qty, i.lot) : f.qty.toString()}</td>
                  <td
                    className={ui.muted}
                    title={f.liquidation === true ? LIQUIDATION_ORDER_TITLE : undefined}
                  >
                    {[f.liquidation === true ? 'liquidation' : '', f.replayed ? 'recovered' : '']
                      .filter((s) => s !== '')
                      .join(' · ')}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}
    </section>
  );
}

/**
 * A fill's cash effect before its fee: the fallback for a fill the server
 * sent no fee with; a fill with a fee is booked after it by the ledger. Spot and
 * options pay the notional or premium on a buy and receive it on a sell.
 * A perpetual or future is margined: cash moves only by the realised PnL
 * of the fill (`realized`, ticks times lots; 0 when it opens or adds), or
 * `null` when the fill history is incomplete.
 */
export function fillCash(f: FillEvent, i: Instrument, realized: bigint | null): Exact | null {
  if (i.kind === 'Perpetual' || i.kind === 'Future') {
    return realized === null ? null : quoteOf(realized, i);
  }
  const n = notional(f.price, f.qty, i);
  return f.side === 'buy' ? exactSub(exactInt(0n), n) : n;
}

/** Each fill's realised PnL by `acctSeq`, for the instruments whose history is complete. */
function realizedOf(
  orders: OrdersClient,
  list: readonly FillEvent[],
): (f: FillEvent) => bigint | null {
  // A lookup over the memoised per-instrument maps, not a copy of them.
  const maps = new Map<InstrumentId, ReadonlyMap<bigint, bigint>>();
  for (const id of new Set(list.map((f) => f.instrument))) {
    if (historyComplete(orders.account, id))
      maps.set(id, realizedByFill(orders.account.runFills(id)));
  }
  return (f) => maps.get(f.instrument)?.get(f.acctSeq) ?? null;
}

/** Each fill's realised amount in quanta, as the ledger books it (XM8-14), for the instruments whose history is complete. */
function ledgerRealisedOf(
  orders: OrdersClient,
  market: MarketStore,
  list: readonly FillEvent[],
): (f: FillEvent) => bigint | null {
  const d = orders.account.decimals();
  const maps = new Map<InstrumentId, ReadonlyMap<bigint, bigint>>();
  for (const id of new Set(list.map((f) => f.instrument))) {
    const i = lookup(market, id);
    const k = i === null || d === null ? null : kCash(specOf(i), d);
    if (k !== null && historyComplete(orders.account, id))
      maps.set(id, ledgerRealisedByFill(orders.account.runFills(id), k));
  }
  return (f) => maps.get(f.instrument)?.get(f.acctSeq) ?? null;
}

/** Why a fill's cash reads "—" (QA N55). */
const CASH_UNKNOWN_TITLE =
  "Not known per fill: the position came from the previous run, or part of this run's fills is missing. Realized this run counts it";

function WideFills({
  market,
  list,
  realized,
  ledger,
  decimals,
  total,
  unseen,
  empty,
}: {
  market: MarketStore;
  list: readonly FillEvent[];
  realized: (f: FillEvent) => bigint | null;
  ledger: (f: FillEvent) => bigint | null;
  decimals: number | null;
  /** The run's fills: the list keeps the newest only. */
  total: number;
  /** Fills of the run did not reach this page (QA N56): the list is not all of them. */
  unseen: boolean;
  /** What an empty list says: none, or why it is not known. */
  empty: string;
}) {
  return (
    // It scrolls sideways on a phone: a Tab stop (Safari does not make one, QA N111).
    <section aria-label="fills" tabIndex={0}>
      <KeptNote shown={list.length} total={total} csv />
      {list.length > 0 && unseen && <p className={styles.note}>{FILLS_UNSEEN}.</p>}
      {list.length === 0 ? (
        <p className={ui.empty}>{empty}</p>
      ) : (
        <table className={ui.table}>
          <thead>
            <tr>
              <th>Sim time</th>
              <th className={ui.text}>Instrument</th>
              <th className={styles.sideCell}>Side</th>
              <th>Price</th>
              <th>Qty</th>
              <th className={styles.sideCell}>Liquidity</th>
              <th>Trade ID</th>
              <th>Order ID</th>
              <th
                title={`The cash the fill moved, after its fee, as the ledger books it: the notional or premium for spot and options, the realized PnL for perpetuals and futures${list.some((f) => f.positionSide !== undefined) ? ' (of the long or short it closed; the balance moves with the net of the two)' : ''}; a fill sent with no fee shows its cash before fees`}
              >
                Cash
              </th>
              <th>Fee</th>
            </tr>
          </thead>
          <tbody>
            {list.map((f) => {
              const i = lookup(market, f.instrument);
              const booked =
                i === null || decimals === null
                  ? null
                  : ledgerFillCash(f, specOf(i), ledger(f), decimals);
              const cash =
                booked ?? (i === null || f.fee !== undefined ? null : fillCash(f, i, realized(f)));
              const fee =
                f.fee === undefined || decimals === null ? null : quantaExact(f.fee, decimals);
              return (
                <tr key={f.acctSeq.toString()}>
                  <td title={simTimeTitle(f.t)}>{formatSimClock(f.t)}</td>
                  <td className={ui.text}>{i?.symbol ?? f.instrument}</td>
                  <td>{orderSide(name(f.side), f.positionSide)}</td>
                  <td>{i ? showPrice(f.price, i.tick) : f.price.toString()}</td>
                  <td>{i ? showQuantity(f.qty, i.lot) : f.qty.toString()}</td>
                  <td>
                    {f.liquidity === undefined ? (
                      '—'
                    ) : (
                      <span className={ui.badge}>{f.liquidity}</span>
                    )}
                    {f.liquidation === true && (
                      <>
                        {' '}
                        <span className={ui.badge} title={LIQUIDATION_ORDER_TITLE}>
                          liquidation
                        </span>
                      </>
                    )}
                  </td>
                  <td>{f.tradeId?.toString() ?? '—'}</td>
                  <td>{f.orderId.toString()}</td>
                  <td
                    className={cash === null ? '' : tone(cash, MONEY_DECIMALS)}
                    title={cash === null ? CASH_UNKNOWN_TITLE : formatExact(cash)}
                  >
                    {cash === null ? '—' : signed(cash, MONEY_DECIMALS)}
                  </td>
                  <td
                    {...(fee === null
                      ? { title: 'This server sends no fee per fill' }
                      : {
                          title: `${formatExact(fee)} USDC${f.fee !== undefined && f.fee < 0n ? ' (rebate)' : ''}`,
                        })}
                  >
                    {fee === null ? '—' : showMoneyExact(fee)}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}
    </section>
  );
}

/** Orders that ended this run (filled, cancelled, rejected), newest first. */
export function OrderHistory({
  orders,
  market,
  only = null,
}: {
  orders: OrdersClient;
  market: MarketStore;
  only?: InstrumentId | null;
}) {
  useAccount(orders.account, 'events');
  // The replay's end (the history loaded) is a session change.
  useAccount(orders.account, 'session');
  const list = orders.account.orderHistory().filter((h) => only === null || h.instrument === only);
  // Grouped once per render, not scanned per row.
  const totals = fillTotals(orders.account.fillList());
  return (
    <section aria-label="order history">
      {list.length > 0 && orders.account.missesEnds(false) && (
        <p className={styles.note}>{REPORTS_UNSEEN}.</p>
      )}
      {only === null && (
        <KeptNote
          shown={orders.account.orderHistory().length}
          total={orders.account.historyCount()}
        />
      )}
      {list.length === 0 ? (
        <p className={ui.empty}>
          {emptyReports(orders, emptyText('ended orders', only, market, true))}
        </p>
      ) : (
        <table className={ui.table}>
          <thead>
            <tr>
              <th title="The time of the order's last event (sim time)">Last update</th>
              <th className={ui.text}>Instrument</th>
              <th className={styles.sideCell}>Side</th>
              <th className={styles.sideCell}>Type</th>
              <th>Price</th>
              <th>Avg fill</th>
              <th>Filled</th>
              <th title="The quantity sent, when this client sent the order">Qty</th>
              <th className={styles.sideCell}>Status</th>
              <th>Order</th>
            </tr>
          </thead>
          <tbody>
            {list.map((h) => {
              const i = lookup(market, h.instrument);
              const why = endReason(h);
              return (
                <tr key={h.acctSeq.toString()}>
                  {/* The time only, as Fills (QA 51); the date is in the title. */}
                  <td
                    title={
                      h.sentWall === null
                        ? simTimeTitle(h.t)
                        : `${simTimeTitle(h.t)}; submitted ${new Date(h.sentWall).toISOString().slice(11, 19)} UTC (this browser’s clock)`
                    }
                  >
                    {formatSimClock(h.t)}
                  </td>
                  <td className={ui.text}>{i?.symbol ?? h.instrument}</td>
                  <td>{orderSide(name(h.side), h.positionSide)}</td>
                  <td
                    className={ui.text}
                    title={h.liquidation === true ? LIQUIDATION_ORDER_TITLE : undefined}
                  >
                    {h.liquidation === true
                      ? 'Liquidation'
                      : h.ordType === null
                        ? '—'
                        : h.ordType === 'market'
                          ? 'Market'
                          : 'Limit'}
                  </td>
                  {h.ordType === 'market' ? (
                    // A market order's limit is the server's protection collar, not its price.
                    <td
                      className={ui.muted}
                      title={
                        h.price === null || !i
                          ? undefined
                          : `Protection limit ${showPrice(h.price, i.tick)}`
                      }
                    >
                      Market
                    </td>
                  ) : h.ordType === null && h.price !== null ? (
                    // Type unknown (sent from another tab, or before a reload): the
                    // reports carry no type, so this may be a market order's collar.
                    <td
                      className={ui.muted}
                      title="The limit, or a market order's protection limit: the report does not say which"
                    >
                      {i ? showPrice(h.price, i.tick) : h.price.toString()}{' '}
                      <span className={ui.caption}>limit?</span>
                    </td>
                  ) : (
                    <td>
                      {h.price === null ? '—' : i ? showPrice(h.price, i.tick) : h.price.toString()}
                    </td>
                  )}
                  {(() => {
                    const avg = i ? averageFill(totals.get(h.orderId), i.tick) : null;
                    return (
                      <td title={avg === null ? undefined : formatExact(avg)}>
                        {avg === null || !i ? '—' : showExact(avg, priceDecimals(i.tick))}
                      </td>
                    );
                  })()}
                  <td>{i ? showQuantity(h.cumQty, i.lot) : h.cumQty.toString()}</td>
                  <td>
                    {h.orderQty === null
                      ? '—'
                      : i
                        ? showQuantity(h.orderQty, i.lot)
                        : h.orderQty.toString()}
                  </td>
                  <td className={`${ui.text} ${styles.ended}`}>
                    {h.status}
                    {why !== null && (
                      <span className={ui.muted} title={why.code ?? undefined}>
                        {' '}
                        · {why.text}
                      </span>
                    )}
                    {h.replayed && <span className={ui.muted}> · recovered</span>}
                  </td>
                  {/* A rejected order got no order id (0 on the wire). */}
                  <td>{h.orderId === 0n ? '' : h.orderId.toString()}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}
    </section>
  );
}

/** The Send label's price: as the ladder shows it, or nothing while it is not a price on the tick grid. */
export function sendPrice(text: string, tick: PublishedDecimal): string {
  try {
    return showPrice(parsePrice(text, tick), tick);
  } catch (e) {
    if (e instanceof UnitsError) return '';
    throw e;
  }
}

/** The Send label's quantity and a space: grouped, or nothing while it is not a whole number of lots. */
export function sendQuantity(text: string, lot: PublishedDecimal): string {
  try {
    return `${showQuantity(parseQuantity(text, lot), lot)} `;
  } catch (e) {
    if (e instanceof UnitsError) return '';
    throw e;
  }
}

type FillLike = { readonly orderId: bigint; readonly price: Ticks; readonly qty: Lots };

/** Σ price·qty (ticks·lots) and Σ qty of each order's fills, in one pass over the ledger. */
export function fillTotals(fills: readonly FillLike[]): Map<bigint, { pq: bigint; q: bigint }> {
  const by = new Map<bigint, { pq: bigint; q: bigint }>();
  for (const f of fills) {
    const t = by.get(f.orderId) ?? { pq: 0n, q: 0n };
    t.pq += f.price * f.qty;
    t.q += f.qty;
    by.set(f.orderId, t);
  }
  return by;
}

/** Digits kept beyond the tick's in an average fill (its exact value, for the title). */
const AVG_EXTRA = 4;

/**
 * An average fill price as an exact value (Σ price·qty / Σ qty, to the
 * tick's decimals plus four), as Positions' avg entry is: never rounded to
 * a whole tick. `null` with no fill.
 */
export function averageFill(
  t: { readonly pq: bigint; readonly q: bigint } | undefined,
  tick: PublishedDecimal,
): Exact | null {
  if (t === undefined || t.q === 0n) return null;
  return exactDiv(priceExact(t.pq, tick), exactInt(t.q), priceDecimals(tick) + AVG_EXTRA);
}

/**
 * A row of Positions: not flat, and not spot (a spot holding is the XYZ
 * balance, as in the design). The tab count, the list, Close all and the
 * total uPnL all use it.
 */
export function isPosition(p: PositionView, market: MarketStore): boolean {
  return p.lots !== 0n && market.instrument(p.instrument)?.kind !== 'Spot';
}

export function closeAllPlan(
  positions: readonly PositionView[],
  market: MarketStore,
): { tickets: Ticket[]; skipped: string[] } {
  const tickets: Ticket[] = [];
  const skipped: string[] = [];
  // Of a hedged pair the larger leg first: the other way closing the
  // smaller one raises the net exposure, which can be refused for margin.
  const size = (p: PositionView): bigint => {
    const signed: bigint = p.lots;
    return signed < 0n ? -signed : signed;
  };
  const ordered = [...positions].sort((a, b) =>
    a.instrument !== b.instrument || size(a) === size(b) ? 0 : size(a) > size(b) ? -1 : 1,
  );
  for (const p of ordered) {
    if (!isPosition(p, market)) continue;
    if (p.lots === 0n) continue;
    const i = market.instrument(p.instrument);
    const signed: bigint = p.lots;
    const all = size(p);
    const label = rowName(i?.symbol ?? String(p.instrument), p.positionSide);
    if (i === undefined) {
      skipped.push(`${label}: unknown instrument`);
      continue;
    }
    if (i.maxQty > 0n && all > i.maxQty) {
      skipped.push(`${label}: larger than the max order size, close it from the ticket`);
      continue;
    }
    // A position below `minQty` closes at market: the venue admits that dust
    // close (CORE 8.3.5).
    tickets.push({
      instrument: p.instrument,
      side: signed > 0n ? 'sell' : 'buy',
      ordType: 'market',
      price: 0n as Ticks,
      qty: all as Lots,
      tif: 'ioc',
      close: true,
      ...(p.positionSide === undefined ? {} : { positionSide: p.positionSide }),
    });
  }
  return { tickets, skipped };
}

/** Why Close all has nothing to send: the plan's reasons, or no position at all. */
export function nothingToClose(plan: { readonly skipped: readonly string[] }): string {
  return plan.skipped.length === 0 ? 'No position to close' : plan.skipped.join('; ');
}

/** How long a Close all or Cancel all note stays, unless a later action clears it. */
export const BULK_NOTE_MS = 10_000;

/** The full name of a label shortened where space is tight. */
const FULL_NAME: Readonly<Record<string, string>> = {
  uPnL: 'Unrealized PnL',
  rPnL: 'Realized PnL',
};

/** A symbol up to this length goes in the filtered bulk button; a longer one is in its title. */
const SHORT_SYMBOL = 10;

/** The floor, in ticks, under which an option's limit is never "far" (see farPriceNote). */
export const OPTION_FAR_TICKS = 20n;

/** How far from the mark, in percent, a limit may be before the ticket asks (QA 64). */
export const FAR_PERCENT = 5n;

/**
 * How far through the market, in percent of the mark, a limit on a linear
 * book may be before the line under Send says it fills like a market order
 * (QA N39): about a market order's own collar (1,000 ticks), so past it the
 * limit protects less than Market does.
 */
export const THROUGH_PERCENT = 1n;

/** A limit far from the market: the ticket's warning and the confirm's detail. */
export interface FarPrice {
  /** "Limit 2.1% through the market: fills like a market order", or "Limit 30.0% away from the market". */
  readonly text: string;
  /**
   * The confirm's one line, whole in the narrowest ticket (276 px at 1920
   * wide; QA 66): "Limit 48.6% away from the market". What it means is on
   * the line under Send, and in the confirm's title.
   */
  readonly short: string;
  /** "1,500.00 against the mark 1,009.00". */
  readonly detail: string;
  /** On the side that takes: inside the price band it fills at once, like a market order. */
  readonly through: boolean;
  /** Far enough to ask before Send; else the line under Send says it and Send sends. */
  readonly ask: boolean;
}

/** What the venue does with a limit beyond the price band's `edge`, per time in force (ADR 0027). */
function beyondText(tif: Tif, buy: boolean, edge: string): string {
  if (tif === 'gtc')
    return `Rejected ${buy ? 'above' : 'below'} ${edge}, where the price band ends`;
  const to = `${buy ? 'up' : 'down'} to ${edge}`;
  return tif === 'fok'
    ? `Fills whole ${to} or not at all: the price band ends there`
    : `Fills only ${to}, where the price band ends`;
}

/**
 * A fat-finger guard (QA 64): a limit more than FAR_PERCENT from the mark
 * (or the mid when there is no mark) is said under Send and asks for a
 * confirm before it goes. On the side that takes (a buy above the market,
 * a sell under it) the price band comes first (ADR 0027, QA N39): beyond
 * it the venue rejects a GTC limit and clips an IOC or a FOK to its edge,
 * and the note says which and the edge. Inside it such a limit fills at
 * once like a market order, and says so from THROUGH_PERCENT on; on the
 * other side it rests far away. `null` when the price is near, or there is
 * nothing to compare it with.
 */
export function farPriceNote(
  i: Instrument,
  ticks: Ticks,
  side: OrderSide,
  market: MarketStore | undefined,
  tif: Tif = 'gtc',
): FarPrice | null {
  if (market === undefined) return null;
  const mark = market.mark(i.id);
  const [ref, what] = ((): [Exact | null, string] => {
    if (mark !== null) return [exact(mark), 'mark'];
    const top = market.top(i.id);
    const sp = top === null ? null : spreadOf(top.bid ?? undefined, top.ask ?? undefined);
    if (sp === null) return [null, 'mid'];
    return [
      exactDiv(priceExact(sp.midTwice, i.tick), exactInt(2n), priceDecimals(i.tick) + 1),
      'mid',
    ];
  })();
  if (ref === null) return null;
  const buy = side === 'buy';
  const against = `${showPrice(ticks, i.tick)} against the ${what} ${showExact(ref, priceDecimals(i.tick))}`;
  const d = exactSub(priceExact(ticks, i.tick), ref);
  const away = exactSign(d) < 0 ? exactSub(exactInt(0n), d) : d;
  const hundredth = exactMul(away, exactInt(100n));
  // An option's mark can be 0: no share of it.
  const share =
    exactSign(ref) <= 0 ? null : showExact(exactDiv(hundredth, ref, 1) ?? exactInt(0n), 1);
  const band = instrumentBand(market, i);
  if (band !== null && beyondBand(band, side, ticks)) {
    const edge = showPrice(bandEdge(band, side) as Ticks, i.tick);
    return {
      text: beyondText(tif, buy, edge),
      short: `Beyond the price band (${edge})`,
      detail: share === null ? against : `${against}, ${share}% through the market`,
      through: true,
      ask: true,
    };
  }
  if (share === null) return null;
  const through = buy ? exactSign(d) > 0 : exactSign(d) < 0;
  const past = (percent: bigint) => exactCmp(hundredth, exactMul(ref, exactInt(percent))) > 0;
  const ask = past(FAR_PERCENT);
  if (!ask && !(through && i.kind !== 'Option' && past(THROUGH_PERCENT))) return null;
  // An option's premium is small: 5% of a 0.10 mark is not a tick, and a
  // buy at the ask would ask every time. An option is far only when it is
  // also more than OPTION_FAR_TICKS ticks away.
  if (
    i.kind === 'Option' &&
    exactCmp(away, exactMul(exactInt(OPTION_FAR_TICKS), exact(i.tick))) <= 0
  ) {
    return null;
  }
  return {
    text: through
      ? `Limit ${share}% through the market: fills like a market order`
      : `Limit ${share}% away from the market`,
    short: `Limit ${share}% ${through ? 'through' : 'away from'} the market`,
    detail: against,
    through,
    ask,
  };
}

type Tab = 'positions' | 'orders' | 'triggers' | 'fills' | 'history' | 'events';

/** The account panel's tabs, in order. */
const ACCOUNT_TABS: readonly { readonly id: Tab; readonly label: string }[] = [
  { id: 'positions', label: 'Positions' },
  { id: 'orders', label: 'Open orders' },
  { id: 'triggers', label: 'Triggers' },
  { id: 'fills', label: 'Fills' },
  { id: 'history', label: 'Order history' },
  { id: 'events', label: 'Account events' },
];

/**
 * The account tab row's "+N" (QA 61): a menu of the tabs that do not fit
 * whole in the row. It opens over the page (fixed), below the button or
 * above it when the window has no room under it, so the short account
 * panel (which clips) never cuts it.
 */
function MoreTabs({
  tabs,
  onPick,
}: {
  tabs: readonly { readonly id: Tab; readonly label: string; readonly count: number | null }[];
  onPick: (t: Tab) => void;
}) {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const close = useCallback(() => {
    setOpen(false);
  }, []);
  usePopover(open, close, button, panel);
  useLayoutEffect(() => {
    const b = button.current;
    const p = panel.current;
    if (!open || b === null || p === null) return;
    const r = b.getBoundingClientRect();
    p.style.position = 'fixed';
    p.style.left = 'auto';
    p.style.right = `${String(Math.max(4, window.innerWidth - r.right))}px`;
    if (r.bottom + 4 + p.offsetHeight <= window.innerHeight) {
      p.style.top = `${String(r.bottom + 4)}px`;
      p.style.bottom = 'auto';
    } else {
      p.style.top = 'auto';
      p.style.bottom = `${String(window.innerHeight - r.top + 4)}px`;
    }
  }, [open]);
  const names = tabs.map((t) => t.label).join(', ');
  return (
    <span className={popStyles.wrap}>
      <button
        type="button"
        ref={button}
        className={styles.moreTabs}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={`${String(tabs.length)} more tabs: ${names}`}
        title={`More tabs: ${names}`}
        onClick={() => {
          setOpen((o) => !o);
        }}
      >
        +{tabs.length}
        <Icon name="chevron-down" size={12} />
      </button>
      {open && (
        <div ref={panel} className={popStyles.menu} role="menu" aria-label="more tabs">
          {tabs.map((t) => (
            <button
              key={t.id}
              type="button"
              role="menuitem"
              onClick={() => {
                close();
                onPick(t.id);
              }}
            >
              {t.label}
              {t.count !== null && <span className={ui.tabCount}>{t.count}</span>}
            </button>
          ))}
        </div>
      )}
    </span>
  );
}

/** The compact account panel's one line: counts, uPnL, equity, available, liquidation. */
function AccountSummary({ orders, market }: { orders: OrdersClient; market: MarketStore }) {
  const a = orders.account;
  const c = a.collateralView();
  const d = a.decimals();
  const upnl = useTotalUnrealized(orders, market);
  const liq = a.liquidationView();
  const item = (label: string, value: string, cls = '') => (
    <span className={styles.summaryItem}>
      {/* Short labels where space is tight: the full name in the title. */}
      <span className={`${ui.caption} ${ui.muted}`} title={FULL_NAME[label]}>
        {label}
      </span>
      <span className={`${ui.num} ${cls}`}>{value}</span>
    </span>
  );
  return (
    <div role="group" className={styles.summary} aria-label="account summary">
      {item('Positions', String(a.positionRows().filter((p) => isPosition(p, market)).length))}
      {item(
        'uPnL',
        upnl === null ? '—' : signed(upnl, MONEY_DECIMALS),
        upnl === null ? '' : tone(upnl, MONEY_DECIMALS),
      )}
      {item('Open orders', String(a.openOrders().length))}
      {item('Triggers', String(a.openTriggers().length))}
      {item('Equity', c === null || d === null ? '—' : showMoney(c.equity, d))}
      {item(
        'Available',
        c === null || d === null ? '—' : showMoney((c.collateral - c.im) as Quanta, d),
      )}
      {item(
        'Liquidation',
        liq === null ? 'none' : name(liq.state),
        liq === null ? ui.buy : ui.sell,
      )}
    </div>
  );
}

/** The account panel's tabs: positions, open orders, fills, account events. */
export function AccountTabs({
  orders,
  market,
  selected,
  onClose,
  phase = 'live',
  collapsible = false,
}: {
  orders: OrdersClient;
  market: MarketStore;
  selected: InstrumentId | null;
  phase?: RunPhase;
  onClose?: (id: InstrumentId, side: OrderSide, qty: Lots) => void;
  /** The compact layout: a summary row until the user expands the panel. */
  collapsible?: boolean;
}) {
  useAccount(orders.account, 'positions');
  useAccount(orders.account, 'orders');
  useAccount(orders.account, 'events');
  useAccount(orders.account, 'collateral');
  const [expanded, setExpanded] = useState(false);
  // Printed, the panel shows its rows: a summary line alone left the
  // printed Trade page without the positions.
  const printing = usePrinting();
  const panelId = useId();
  // The tab row shows whole tabs only; the rest are in a "+N" menu (QA 41, 61).
  const fitRef = useRef<HTMLSpanElement>(null);
  const tabsRef = useRef<HTMLSpanElement>(null);
  const [tab, setTab] = useState<Tab>('positions');
  const [only, setOnly] = useState(false);
  const filter = only ? selected : null;
  const a = orders.account;
  const [confirm, setConfirm] = useState(false);
  const bulkOpenerRef = useRef<HTMLButtonElement>(null);
  // The bulk note, with the requests sent when it was set: a later action
  // in the panel (a new order, a Modify, a row Cancel) clears it, and it
  // expires after BULK_NOTE_MS.
  const [bulkNote, setBulkNote] = useState<{ text: string; sent: number } | null>(null);
  const setNote = (text: string | null) => {
    setBulkNote(text === null ? null : { text, sent: orders.requestsSent() });
  };
  useOrders(orders);
  useAccount(a, 'session');
  useAccount(a, 'triggers');
  const note = bulkNote !== null && orders.requestsSent() === bulkNote.sent ? bulkNote.text : null;
  useEffect(() => {
    if (bulkNote === null) return;
    const t = setTimeout(() => {
      setBulkNote(null);
    }, BULK_NOTE_MS);
    return () => {
      clearTimeout(t);
    };
  }, [bulkNote]);
  const keep = <T extends { instrument: InstrumentId }>(xs: readonly T[]): T[] =>
    xs.filter((x) => filter === null || x.instrument === filter);
  const positions = keep(a.positionRows()).filter((p) => isPosition(p, market));
  const openOrders = keep(a.openOrders());
  const plan = closeAllPlan(positions, market);
  const sessionOpen = a.sessionState() === 'open';
  const entry = entryClosed(phase, undefined);
  // Under "This instrument" the bulk actions act on that instrument only, and say so.
  const on = filter === null ? null : (market.instrument(filter)?.symbol ?? String(filter));
  const scoped = (verb: string) =>
    on === null
      ? { label: verb, full: verb }
      : {
          label: on.length <= SHORT_SYMBOL ? `${verb} on ${on}` : `${verb} here`,
          full: `${verb} on ${on}`,
        };
  const closeAll = scoped('Close all');
  const cancelAll = scoped('Cancel all');
  // Cancel all is on the open orders tab and Close all on every other one,
  // so it is always in the tab row (QA 57: on Order history it was gone).
  const bulk =
    tab === 'orders'
      ? {
          kind: 'cancel' as const,
          verb: 'Cancel all',
          label: cancelAll.label,
          full: cancelAll.full,
          disabled: !sessionOpen || openOrders.length === 0,
          why: !sessionOpen
            ? 'Open the order session first'
            : openOrders.length === 0
              ? 'No open order'
              : undefined,
        }
      : {
          kind: 'close' as const,
          verb: 'Close all',
          label: closeAll.label,
          full: closeAll.full,
          disabled: !sessionOpen || entry !== null || plan.tickets.length === 0,
          why: !sessionOpen
            ? 'Open the order session first'
            : (entry ?? (plan.tickets.length === 0 ? nothingToClose(plan) : undefined)),
        };
  const collapsed = collapsible && !expanded && !printing;
  const count = (n: number) => <span className={ui.tabCount}>{n}</span>;
  const counts: Record<Tab, number | null> = {
    positions: positions.length,
    orders: openOrders.length,
    triggers: keep(a.openTriggers()).length,
    fills: keep(a.fillList()).length,
    history: keep(a.orderHistory()).length,
    events: null,
  };
  const item = (t: Tab, label: string, n: number | null, cutOut: boolean) => (
    <button
      key={t}
      type="button"
      className={ui.tab}
      {...tabProps(tab === t, collapsed ? null : panelId)}
      // Left out of the row: laid out off it (its width still measured), in the "+N" menu.
      {...(cutOut ? { 'data-cut': '' } : {})}
      onClick={() => {
        setTab(t);
        // A tab click on the collapsed panel shows that tab.
        if (collapsible) setExpanded(true);
      }}
    >
      {label}
      {n !== null && count(n)}
    </button>
  );
  const room = useTabRoom(fitRef, tabsRef);
  const shown =
    room === null
      ? null
      : fitTabs(
          room.widths,
          room.room,
          ACCOUNT_TABS.findIndex((t) => t.id === tab),
        );
  const cutTabs = ACCOUNT_TABS.filter((_, k) => shown?.[k] === false).map((t) => ({
    ...t,
    count: counts[t.id],
  }));
  // A tab picked in the "+N" menu is in the row once it is selected: the focus goes to it.
  const pickFocus = useRef(false);
  useEffect(() => {
    if (!pickFocus.current) return;
    pickFocus.current = false;
    tabsRef.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.focus();
  });
  return (
    // One height whatever the tab holds or says (QA 76: the layout's, or
    // the summary line's while collapsed); the rows scroll inside.
    <section
      className={`${ui.panel} ${styles.account}`}
      aria-label="account"
      {...(collapsed ? { 'data-collapsed': '' } : {})}
    >
      <div className={`${ui.tabs} ${styles.accountBar}`}>
        {/* Whole tabs only (QA 61): the ones that do not fit leave the row
            for the "+N" menu, the selected one always stays. */}
        <span ref={fitRef} className={styles.tabFit}>
          <span
            ref={tabsRef}
            role="tablist"
            aria-label="account view"
            className={`${styles.tabGroup} ${styles.accountTabs}`}
            onKeyDown={onTabKeys}
          >
            {ACCOUNT_TABS.map((t, k) => item(t.id, t.label, counts[t.id], shown?.[k] === false))}
          </span>
          {cutTabs.length > 0 && (
            // Outside the tablist (it holds tabs only).
            <MoreTabs
              tabs={cutTabs}
              onPick={(t) => {
                pickFocus.current = true;
                setTab(t);
                if (collapsible) setExpanded(true);
              }}
            />
          )}
        </span>
        {/* Never squeezed: the tabs leave the row first, the actions stay whole at the right. */}
        <span className={styles.accountActions}>
          <label className={ui.checkbox}>
            <input
              type="checkbox"
              checked={only}
              disabled={selected === null}
              onChange={(e) => {
                setOnly(e.target.checked);
              }}
            />
            This instrument
          </label>
          {/* Under 1280 px the verb alone shows ("Close all"); the scope ("on XYZ-PERP")
              stays in its name and its tooltip. */}
          <button
            type="button"
            className={`${ui.button} ${bulk.kind === 'cancel' ? ui.dangerOutline : ui.secondaryButton} ${ui.small}`}
            disabled={bulk.disabled}
            aria-label={bulk.label}
            title={bulk.why === undefined ? bulk.full : `${bulk.full}: ${bulk.why}`}
            onClick={(e) => {
              bulkOpenerRef.current = e.currentTarget;
              setNote(null);
              setConfirm(true);
              // The confirm is in the panel's body: a collapsed panel opens
              // (the summary line keeps its height, never a bar under it).
              if (collapsible) setExpanded(true);
            }}
          >
            <span>
              {bulk.verb}
              <span className={styles.bulkScope}>{bulk.label.slice(bulk.verb.length)}</span>
            </span>
          </button>
          {collapsible && (
            <button
              type="button"
              className={`${ui.button} ${ui.ghostButton} ${ui.small} ${styles.toggle}`}
              aria-expanded={!collapsed}
              aria-label={`${collapsed ? 'Expand' : 'Collapse'} account panel`}
              title={`${collapsed ? 'Expand' : 'Collapse'} account panel`}
              // The panel is not in the page while collapsed: no `aria-controls` (QA N47).
              {...(collapsed ? {} : { 'aria-controls': panelId })}
              onClick={() => {
                if (!collapsed) setConfirm(false);
                setExpanded(collapsed);
              }}
            >
              <span className={styles.toggleWord}>{collapsed ? 'Expand' : 'Collapse'}</span>
              <span className={styles.toggleIcon} data-up={collapsed}>
                <Icon name="chevron-down" />
              </span>
            </button>
          )}
        </span>
      </div>
      {!collapsed && confirm && !bulk.disabled && (
        <ConfirmBar
          openerRef={bulkOpenerRef}
          action={bulk.full}
          text={
            bulk.kind === 'close'
              ? `Close ${String(plan.tickets.length)} position${plan.tickets.length === 1 ? '' : 's'}${on === null ? '' : ` on ${on}`} at market (IOC)?`
              : `Cancel ${String(openOrders.length)} open order${openOrders.length === 1 ? '' : 's'}${on === null ? '' : ` on ${on}`}?`
          }
          detail={
            bulk.kind === 'close'
              ? [
                  ...plan.tickets.map((t) => {
                    const i = market.instrument(t.instrument);
                    return `${t.side === 'buy' ? 'Buy' : 'Sell'} ${i ? formatQuantity(t.qty, i.lot) : t.qty.toString()} ${i?.symbol ?? String(t.instrument)}`;
                  }),
                  ...plan.skipped,
                ]
              : []
          }
          onCancel={() => {
            setConfirm(false);
          }}
          onConfirm={() => {
            setConfirm(false);
            if (bulk.kind === 'close') {
              const sent = orders.newOrders(plan.tickets);
              setNote(`${String(sent)} of ${String(plan.tickets.length)} close orders sent`);
            } else {
              orders.cancelAll(openOrders, filter);
            }
          }}
        />
      )}
      {!collapsed && note !== null && (
        <p className={styles.note} role="status">
          {note}
        </p>
      )}
      {!collapsed && <CancelAllNote orders={orders} />}
      {!collapsed && <ModifyEndNote orders={orders} market={market} />}
      {collapsed ? (
        <AccountSummary orders={orders} market={market} />
      ) : (
        <div
          // A box per tab: a list opens at its newest row, not where the last
          // one was scrolled to (QA N149).
          key={tab}
          className={styles.accountBody}
          id={panelId}
          role="tabpanel"
          aria-label={`account: ${tab}`}
          // These lists scroll with no control inside: a Tab stop (Safari
          // does not make one, QA N148).
          {...(tab === 'fills' || tab === 'history' || tab === 'events' ? { tabIndex: 0 } : {})}
        >
          {tab === 'positions' && (
            <Positions
              orders={orders}
              market={market}
              only={filter}
              {...(onClose === undefined ? {} : { onClose })}
            />
          )}
          {tab === 'orders' && (
            <OpenOrders orders={orders} market={market} only={filter} phase={phase} />
          )}
          {tab === 'triggers' && (
            <OpenTriggers orders={orders} market={market} only={filter} inTab />
          )}
          {tab === 'fills' && <Fills orders={orders} market={market} only={filter} />}
          {tab === 'history' && <OrderHistory orders={orders} market={market} only={filter} />}
          {tab === 'events' && <AccountEvents orders={orders} market={market} only={filter} />}
        </div>
      )}
    </section>
  );
}
