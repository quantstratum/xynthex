// The Run States page of the design: the sealing modal, the
// starting checklist, the reconnect banner and the STALE badges. Each
// reads only what the wire carries; what it does not carry is marked
// NEEDS BACKEND, as in the design.

import {
  useCallback,
  useEffect,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from 'react';
import { isRunEndFault, isSealRefusal } from '../client/connection';
import type { MarketClient } from '../client/market';
import type { HeldAtEnd, OrdersClient } from '../client/orders';
import { wallNow } from '../client/serverClock';
import type { PublicStatus } from '../client/status';
import type { Instrument, MarketStore } from '../store/market';
import {
  fillsByLeg,
  groupLots,
  historyComplete,
  notional,
  positionStats,
  quoteOf,
  realizedByFill,
} from '../store/pnl';
import type { RunPhase } from '../store/run';
import {
  exactAdd,
  exactSub,
  quantaExact,
  exactInt,
  formatClock,
  MONEY_DECIMALS,
  shownSign,
  formatPrice,
  formatQuantity,
  formatSimClock,
  formatSimTime,
  type Exact,
  showPublished,
  showMoney,
  showSignedMoney,
  formatPublished,
  formatExact,
  formatQuanta,
  wallCountdown,
  windowMinutes,
  priceDecimals,
} from '../units';
import type { InstrumentId, Unknown } from '../wire/messages';
import type { Cod, PositionSide } from '../wire/orders';
import { useStoreKey } from './hooks';
import { Icon } from './Icon';
import { rowKey } from './legs';
import { specOf } from './TicketPreview';
import { ledgerFillCash, ledgerRealisedByFill, ledgerRealisedNet } from '../store/ledgerFills';
import { kCash } from '../store/preview';
import { shortRunId } from './Shell';
import { waitingText } from './PreviousRun';
import { settledAtRunStart } from './settledText';
import styles from './RunStates.module.css';
import ui from './ui.module.css';

export function useOrdersVersion(orders: OrdersClient): void {
  useSyncExternalStore(
    (l) => orders.subscribe(l),
    () => orders.version(),
  );
}

export function useAccountKey(orders: OrdersClient, key: string): void {
  useSyncExternalStore(
    (l) => orders.account.subscribe(key, l),
    () => orders.account.version(key),
  );
}

/** Re-render every `ms` while `on` (countdowns and elapsed time). */
function useTick(on: boolean, ms: number): void {
  const [, setN] = useState(0);
  useEffect(() => {
    if (!on) return;
    const h = setInterval(() => {
      setN((n) => n + 1);
    }, ms);
    return () => {
      clearInterval(h);
    };
  }, [on, ms]);
}

/** Notification after a seal, armed by "Notify me when live". */
const notifier = { armed: false };

/** True when the browser can show a notification (a secure context, with permission asked). */
export function canNotify(): boolean {
  return typeof window !== 'undefined' && 'Notification' in window && window.isSecureContext;
}

/** Called by the app on each phase: shows the armed notification once the next run is live. */
export function notifyIfLive(phase: RunPhase): void {
  if (phase !== 'live' || !notifier.armed) return;
  notifier.armed = false;
  if (canNotify()) new Notification('Xynthex: the next run is live');
}

/** The element the app resets the Tab start to: its root (`data-focus-root`). */
const FOCUS_ROOT = '[data-focus-root]';
/** What had the focus before the modals now open, kept from one to the next. */
const focusReturn: { to: Element | null } = { to: null };

/**
 * A modal that takes the focus when it appears and gives it back when it
 * goes: to the element that had it, if that is still there and not inert,
 * else to the top of the app (its root focused and blurred), so the next
 * Tab is the skip link. The overlay was not opened by the user, so nothing
 * else would put the focus back. When one modal follows another in the same
 * commit (the end of a run, then the start of the next), the second takes
 * over what had the focus before the first. Returns the dialog's ref.
 */
export function useModalFocus(): (el: HTMLElement | null) => void {
  const before = useRef<Element | null>(null);
  useEffect(
    () => () => {
      // Runs after the commit that removed the overlay and the body's inert.
      // Another modal that took the focus in that commit (Starting, then
      // Sealing) keeps it.
      const now = document.activeElement;
      if (now !== null && now !== document.body) {
        if (now.closest('[aria-modal="true"]') === null) focusReturn.to = null;
        return;
      }
      focusReturn.to = null;
      const was = before.current;
      if (
        was instanceof HTMLElement &&
        was.isConnected &&
        was !== document.body &&
        was.closest('[inert]') === null
      ) {
        was.focus({ preventScroll: true });
        return;
      }
      const root = document.querySelector<HTMLElement>(FOCUS_ROOT);
      if (root === null) return;
      // Focusable only for the reset: a click on empty space and a popover's
      // outside click behave as before.
      root.tabIndex = -1;
      root.focus({ preventScroll: true });
      root.blur();
      root.removeAttribute('tabindex');
    },
    [],
  );
  return useCallback((el: HTMLElement | null) => {
    if (el === null || el.contains(document.activeElement)) return;
    const now = document.activeElement;
    // On the page itself: the modal this one follows has just gone.
    before.current = now === null || now === document.body ? focusReturn.to : now;
    focusReturn.to = before.current;
    el.focus();
  }, []);
}

/**
 * One CSV field (RFC 4180): quoted when it holds a comma, a quote or a line
 * break, quotes doubled; a field a spreadsheet would read as a formula
 * (starting with = + - @, a tab or a carriage return) gets a leading `'`;
 * a plain negative number (a cash or a rebate) stays a number.
 */
export function csvField(v: string): string {
  const number = /^-\d+(\.\d+)?$/.test(v);
  const safe = !number && /^[=+\-@\t\r]/.test(v) ? `'${v}` : v;
  return /[",\r\n]/.test(safe) ? `"${safe.replaceAll('"', '""')}"` : safe;
}

export function fillsCsv(orders: OrdersClient, market: MarketStore): string {
  // The leg each fill's order named (ADR 0028), a column of a hedged account's file only.
  const hedged = orders.account
    .ledgerInstruments()
    .some((id) => orders.account.runFills(id).some((f) => f.positionSide !== undefined));
  // Likewise which fills a liquidation made (QA N162): a column only when there is one.
  const liquidated = orders.account
    .ledgerInstruments()
    .some((id) => orders.account.runFills(id).some((f) => f.liquidation === true));
  const lines = [
    `acct_seq,sim_time,instrument,side,price,qty,recovered,liquidity,trade_id,order_id,cash,fee${hedged ? ',position_side' : ''}${liquidated ? ',liquidation' : ''}`,
  ];
  // Each fill's cash, exact, as the Fills table: after its fee as the
  // ledger books it when the fill carries its fee, else before fees (an
  // older server). The notional or premium for spot and options, the
  // realised amount for perpetuals and futures (empty when that
  // instrument's fill history is incomplete). The fee: the server's, in USDC.
  const d = orders.account.decimals();
  const booked = new Map<InstrumentId, ReadonlyMap<bigint, bigint> | null>();
  const bookedOf = (id: InstrumentId) => {
    if (!booked.has(id)) {
      const i = market.instrument(id);
      const k = i === undefined || d === null ? null : kCash(specOf(i), d);
      booked.set(
        id,
        k !== null && historyComplete(orders.account, id)
          ? ledgerRealisedByFill(orders.account.runFills(id), k)
          : null,
      );
    }
    return booked.get(id) ?? null;
  };
  const realized = new Map<InstrumentId, ReadonlyMap<bigint, bigint> | null>();
  const realizedOf = (id: InstrumentId) => {
    if (!realized.has(id)) {
      realized.set(
        id,
        historyComplete(orders.account, id) ? realizedByFill(orders.account.runFills(id)) : null,
      );
    }
    return realized.get(id) ?? null;
  };
  const all = orders.account
    .ledgerInstruments()
    .flatMap((id) => orders.account.runFills(id))
    .slice()
    .sort((a, b) => (a.acctSeq < b.acctSeq ? -1 : a.acctSeq > b.acctSeq ? 1 : 0));
  for (const f of all) {
    const i = market.instrument(f.instrument);
    const side = typeof f.side === 'string' ? f.side : `unknown ${f.side.unknown}`;
    const cashText = (): string => {
      if (i === undefined) return '';
      if (f.fee !== undefined) {
        if (d === null) return '';
        const net = ledgerFillCash(f, specOf(i), bookedOf(f.instrument)?.get(f.acctSeq) ?? null, d);
        return net === null ? '' : formatExact(net);
      }
      if (i.kind === 'Perpetual' || i.kind === 'Future') {
        const r = realizedOf(f.instrument)?.get(f.acctSeq);
        return r === undefined ? '' : formatExact(quoteOf(r, i));
      }
      const n = notional(f.price, f.qty, i);
      return formatExact(f.side === 'buy' ? exactSub(exactInt(0n), n) : n);
    };
    lines.push(
      [
        f.acctSeq.toString(),
        formatSimTime(f.t),
        i?.symbol ?? String(f.instrument),
        side,
        i ? formatPrice(f.price, i.tick) : f.price.toString(),
        i ? formatQuantity(f.qty, i.lot) : f.qty.toString(),
        f.replayed ? 'yes' : 'no',
        f.liquidity ?? '',
        f.tradeId?.toString() ?? '',
        f.orderId.toString(),
        cashText(),
        f.fee === undefined || d === null ? '' : formatExact(quantaExact(f.fee, d)),
        ...(hedged ? [f.positionSide ?? ''] : []),
        ...(liquidated ? [f.liquidation === true ? 'yes' : 'no'] : []),
      ]
        .map(csvField)
        .join(','),
    );
  }
  return `${lines.join('\n')}\n`;
}

/**
 * The export's file name: `fills-provisional.csv` before a welcome names
 * the run. Always provisional: the run it covers is the live one, verified
 * only after it ends (`docs/design/seal-async.md` 3).
 */
export const fillsFileName = (runId: string): string =>
  runId === '' ? 'fills-provisional.csv' : `fills-${runId}-provisional.csv`;

/** Download this run's fills as CSV (fields through `csvField`). */
export function downloadFillsCsv(orders: OrdersClient, market: MarketStore, runId: string): void {
  saveFillsCsv(fillsCsv(orders, market), runId);
}

function saveFillsCsv(csv: string, runId: string): void {
  const blob = new Blob([csv], { type: 'text/csv' });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = fillsFileName(runId);
  a.click();
  // Revoked after the download has started, not before.
  setTimeout(() => {
    URL.revokeObjectURL(url);
  }, 30_000);
}

/** Why a run total reads "—" before the account history is in. */
export const HISTORY_NOT_LOADED = 'History not loaded: open the order session to load it';

/** Why the run's total is not known after a position moved with no order session open (QA 41). */
export const FILLS_UNSEEN =
  'Some fills of this run did not reach this page: open its order session again to load them';

/**
 * The same of Order history (QA N56). It names no cause (QA N60): REST, another
 * tab, or the session of this page closing and cancelling its own orders.
 */
export const REPORTS_UNSEEN =
  'Some orders of this run did not reach this page: open its order session again to load them';

/** The same of the account events, which list the cancelled triggers too. */
export const EVENTS_UNSEEN =
  'Some account events of this run did not reach this page: open its order session again to load them';

/** What an empty list of the run's reports says: why it is not known to be empty, else `none`. */
export function emptyReports(orders: OrdersClient, none: string, unseen = REPORTS_UNSEEN): string {
  const a = orders.account;
  if (!a.historyLoaded()) return HISTORY_NOT_LOADED;
  const misses =
    unseen === FILLS_UNSEEN ? a.missesReports() : a.missesEnds(unseen === EVENTS_UNSEEN);
  return misses ? `${unseen}.` : none;
}

/**
 * Why the run's fills seen here do not add up to the run, or `null` when
 * they do: the history not loaded, fills made while no order session of
 * this page was open (QA 41), or part of the history missing.
 */
export function fillsMissingWhy(orders: OrdersClient): string | null {
  const a = orders.account;
  if (!a.historyLoaded()) return HISTORY_NOT_LOADED;
  if (a.fillsUnseen()) return FILLS_UNSEEN;
  return null;
}

/** The title of a run total that is not known: why the fills do not add up. */
export const missingTitle = (orders: OrdersClient): string =>
  fillsMissingWhy(orders) ?? 'Part of the fill history is missing';

/**
 * A position's rPnL net, as its Positions row shows it (QA 37 N10): the
 * collateral view's row when it holds this size (realised minus fees),
 * else this run's fills when they add up to it; `null` with neither.
 */
export function positionRealizedNet(
  orders: OrdersClient,
  i: Instrument,
  lots: bigint,
  leg?: PositionSide,
): Exact | null {
  const a = orders.account;
  const d = a.decimals();
  const row = a
    .collateralView()
    ?.positions?.find((r) => r.instrument === i.id && r.positionSide === leg);
  if (d !== null && row !== undefined && row.lots === lots) {
    return quantaExact(row.realised - row.fees, d);
  }
  const fills = leg === undefined ? a.runFills(i.id) : a.legFills(i.id, leg);
  const p = positionStats(a, i.id, lots, fills);
  if (!p.complete) return null;
  const net = d === null ? null : ledgerRealisedNet(fills, specOf(i), d);
  return net ?? quoteOf(p.stats.realized, i);
}

/**
 * This run's realized PnL net of fees, every instrument, as the server
 * counts it in the collateral view: the open positions' rows and the closed
 * positions' counters (QA N55). It needs no fill of this page: a position
 * carried from the previous run, a REST order and an expiry are in it.
 *
 * From an older server, whose view has no closed counters: the open positions'
 * rPnL net as their rows show it, plus what the instruments with no open
 * position (closed in the run, spot) realised by this run's fills. `null`
 * when it is not known: the fills seen here do not add up to the run (the
 * history not loaded, fills made while no order session was open, part of
 * the history missing) or a position has no figure. Never 0 for a run
 * whose fills this page did not see.
 */
export function runRealized(orders: OrdersClient, market: MarketStore): Exact | null {
  const a = orders.account;
  const d = a.decimals();
  const view = a.collateralView();
  if (d !== null && view?.closed !== undefined) {
    let net: bigint = view.closed.realised - view.closed.fees;
    for (const r of view.positions ?? []) net += r.realised - r.fees;
    return quantaExact(net, d);
  }
  if (fillsMissingWhy(orders) !== null) return null;
  let sum: Exact = exactInt(0n);
  const open = new Set<string>();
  for (const p of a.positionRows()) {
    if (p.lots === 0n) continue;
    const i = market.instrument(p.instrument);
    if (i === undefined) return null;
    // Spot is not a position (its row is the XYZ balance): by its fills below.
    if (i.kind === 'Spot') continue;
    const r = positionRealizedNet(orders, i, p.lots, p.positionSide);
    if (r === null) return null;
    sum = exactAdd(sum, r);
    open.add(rowKey(p));
  }
  for (const id of a.ledgerInstruments()) {
    for (const [leg, fills] of fillsByLeg(a.runFills(id))) {
      if (open.has(leg === null ? String(id) : rowKey({ instrument: id, positionSide: leg })))
        continue;
      const i = market.instrument(id);
      if (i === undefined) return null;
      const p = positionStats(a, id, groupLots(a, id, leg), fills);
      if (!p.complete) return null;
      // After fees, as the ledger books it, when the fills carry their fee (XM8-14).
      const net = d === null ? null : ledgerRealisedNet(fills, specOf(i), d);
      sum = exactAdd(sum, net ?? quoteOf(p.stats.realized, i));
    }
  }
  return sum;
}

/**
 * The run's realized total wherever it is shown (QA 41: the Positions
 * line, the Portfolio card, the sealing tile): the whole run when it is
 * known; else the open positions' rPnL net, said as such (QA 39 N14);
 * else not known, with why. Never a 0 made of fills this page missed.
 */
export type RunRealizedTotal =
  | { readonly kind: 'run'; readonly value: Exact }
  | { readonly kind: 'open'; readonly value: Exact; readonly why: string }
  | { readonly kind: 'unknown'; readonly why: string };

export function runRealizedTotal(orders: OrdersClient, market: MarketStore): RunRealizedTotal {
  const run = runRealized(orders, market);
  if (run !== null) return { kind: 'run', value: run };
  const why = missingTitle(orders);
  const open = openPositionsRealized(orders, market);
  return open === null ? { kind: 'unknown', why } : { kind: 'open', value: open, why };
}

/** A run total that is not known (QA 41), with its `why` as the title. */
export const NOT_KNOWN = 'n/a';

/**
 * Without the run's fills (after the order session reopened, or a new run
 * started) the run's realized total is unknown; the collateral view still
 * has each open position's realised and fees (QA 39 N14). The sum of their
 * rPnL net (realised minus fees, as the Positions rows show it), or `null`
 * when there is no open position or one has no row for its size in the
 * view (the sum would leave it out without saying so). Closed positions
 * are not in it.
 */
export function openPositionsRealized(orders: OrdersClient, market: MarketStore): Exact | null {
  const d = orders.account.decimals();
  const rows = orders.account.collateralView()?.positions ?? [];
  const open = orders.account
    .positionRows()
    .filter((p) => p.lots !== 0n && market.instrument(p.instrument)?.kind !== 'Spot');
  if (d === null || open.length === 0) return null;
  let sum: Exact = exactInt(0n);
  for (const p of open) {
    // A row for another size is older than the position (as `viewRow`).
    const row = rows.find(
      (r) => r.instrument === p.instrument && r.positionSide === p.positionSide,
    );
    if (row === undefined || row.lots !== p.lots) return null;
    sum = exactAdd(sum, quantaExact(row.realised - row.fees, d));
  }
  return sum;
}

/** What the open positions' total covers (QA 39 N14), said wherever it is shown. */
export const OPEN_ONLY_TITLE =
  "Open positions only, from the latest margin data (rPnL net: realized PnL minus fees, before funding): closed positions need the run's fills";

/** A summary card's value the stream gave before a reload and does not give again. */
export const AFTER_RELOAD = 'n/a after reload';
const AFTER_RELOAD_TITLE =
  'Not available after a reload: this page did not see the run end, and the stream does not send it again';

/** What the sealing modal says of the account in the ended run. */
interface EndedAccount {
  readonly trading: boolean;
  readonly loaded: boolean;
  readonly fills: number;
  readonly total: RunRealizedTotal;
  readonly view: ReturnType<OrdersClient['account']['collateralView']>;
  readonly decimals: number | null;
}

/**
 * The ended run's account while the modal is open (QA N75): the orders
 * stream may enter the next run before the market stream, and its account
 * is emptied then. What was last held of `runId` is kept, its fills too.
 */
function useEndedAccount(
  orders: OrdersClient,
  store: MarketStore,
  runId: string,
): EndedAccount & { readonly csv: () => string } {
  const a = orders.account;
  const theirs = orders.runId();
  const left = runId !== '' && theirs !== null && (theirs !== runId || a.awaitingRun());
  const now: EndedAccount = {
    trading: orders.accountId() !== null,
    loaded: a.historyLoaded(),
    fills: a.ledgerCount(),
    total: runRealizedTotal(orders, store),
    view: a.collateralView(),
    decimals: a.decimals(),
  };
  const [kept, setKept] = useState<(EndedAccount & { readonly text: string }) | null>(null);
  useEffect(() => {
    if (left) return;
    // eslint-disable-next-line react-hooks/set-state-in-effect -- a copy of an outside store, before it is emptied
    setKept({ ...now, text: now.fills === 0 ? '' : fillsCsv(orders, store) });
    // The copy follows what the figures and the fills come from.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [left, now.fills, now.view, now.loaded, orders, store]);
  return left && kept !== null
    ? { ...kept, csv: () => kept.text }
    : { ...now, csv: () => fillsCsv(orders, store) };
}

/** The sealing modal (Figma Run state · Sealing). */
export function SealingModal({
  market,
  orders,
  selected,
  status: statusIn = null,
}: {
  market: MarketClient;
  orders: OrdersClient;
  selected: InstrumentId | null;
  /**
   * The public status the app polls while the run is ended: after a reload
   * mid-seal the stream's runStatus is gone, and this still has the run's
   * times (endWall, endT).
   */
  status?: PublicStatus | null;
}) {
  const focusRef = useModalFocus();
  const store = market.store;
  useStoreKey(store, 'run');
  // Another run's status is no fallback: it must name this page's run, or
  // stand alone when no welcome came (a reload with the stream down).
  const welcomeRun = market.welcomeMessage()?.runId ?? null;
  const status =
    statusIn !== null && (welcomeRun === null || statusIn.runId === welcomeRun) ? statusIn : null;
  useStoreKey(store, selected === null ? 'none' : `mark:${selected}`);
  useAccountKey(orders, 'events');
  useStoreKey(store, 'connection');
  const fault = market.lastFault() ?? orders.lastFault();
  const answer = fault?.startsWith('server error: ') ? fault.slice('server error: '.length) : null;
  // The run's end is what this dialog says already: only another reason is news.
  const refusal = answer === null || isSealRefusal(answer) ? null : answer;
  useAccountKey(orders, 'collateral');
  // Elapsed since the trading window's wall end (runStatus.endWall) when the
  // backend sends it, else since this client saw the seal. No duration is
  // promised: it depends on the host and the run.
  const [since] = useState(() => market.now());
  const [wallMs, setWallMs] = useState(wallNow);
  useEffect(() => {
    const t = setInterval(() => {
      setWallMs(wallNow());
    }, 1_000);
    return () => {
      clearInterval(t);
    };
  }, []);
  const rs = store.runStatus();
  const endWall = rs?.endWall ?? status?.endWall;
  // The window's length from the run's own times; no number when unknown.
  const tradingMinutes = windowMinutes(rs?.startT ?? status?.startT, rs?.endT ?? status?.endT);
  useTick(true, 1000);
  const [armed, setArmed] = useState(notifier.armed);
  const runId = market.welcomeMessage()?.runId ?? '';
  // The sim end: as this page saw it, else the run's own end time.
  const endedAt = store.runEndedAt() ?? status?.endT ?? null;
  // This page did not see the run end (a reload mid-seal): what the stream
  // gave before is gone, and the cards say so rather than a bare dash.
  // The public status standing in for the stream is the sign of it.
  const reloaded = store.runEndedAt() === null && rs?.endWall === undefined && status !== null;
  const none = reloaded ? <span title={AFTER_RELOAD_TITLE}>{AFTER_RELOAD}</span> : '—';
  // endWall is Unix wall time: compare it with wallNow(), as the run pill
  // does (market.now() is a monotonic clock, performance.now() in a browser).
  const fromEnd = endWall === undefined ? null : wallCountdown(endWall, wallMs);
  const sealingFor =
    fromEnd !== null && !fromEnd.ahead ? fromEnd.text : formatClock(market.now() - since);
  const mark = selected === null ? null : store.mark(selected);
  const account = useEndedAccount(orders, store, runId);
  // The total: the run's, else the open positions' (QA 39 N14), else not known (QA 41).
  const { trading, total, view: c, decimals: d } = account;
  const rpnl = total.kind === 'unknown' ? null : total.value;
  // Painted by the value as shown (QA 40 N17), as the Positions rows and the
  // Portfolio card: a loss under half a cent reads 0.00 and is not red.
  const rpnlSign = rpnl === null ? 0 : shownSign(rpnl, MONEY_DECIMALS);
  const i = selected === null ? undefined : store.instrument(selected);
  return (
    <div className={styles.overlay}>
      <section
        className={`${styles.card} ${styles.sealing}`}
        role="dialog"
        aria-modal="true"
        tabIndex={-1}
        ref={focusRef}
        aria-labelledby="sealing-title"
      >
        <div className={styles.head}>
          <span className={styles.headText}>
            <span id="sealing-title" className={ui.title}>
              Run {shortRunId(runId)} is sealing
            </span>
            <span className={`${ui.num} ${styles.headSub} ${styles.sealingText}`}>
              Trading ended{endedAt === null ? '' : ` ${formatSimClock(endedAt).slice(0, 8)} sim`} ·
              market closed
            </span>
          </span>
        </div>
        {/* It scrolls on a low screen: a Tab stop with a name (Safari does not make one). */}
        <div className={styles.scroll} tabIndex={0} role="group" aria-label="run summary">
          <p className={styles.body}>
            {tradingMinutes === null
              ? 'The trading window'
              : `The ${String(tradingMinutes)} minute trading window`}{' '}
            is over and the run is being sealed. No orders are accepted until the next run starts;
            this page reconnects to it by itself.
          </p>
          {refusal !== null && (
            <p className={`${ui.caption} ${ui.secondary} ${styles.refusal}`}>
              The gateway answered: {refusal}.
            </p>
          )}
          <div className={styles.progress}>
            <div className={ui.row}>
              <span
                className={`${ui.num} ${styles.elapsed}`}
                title={
                  fromEnd !== null && !fromEnd.ahead
                    ? 'Since the trading window ended'
                    : 'Since this page saw the seal'
                }
              >
                Sealing for {sealingFor}
              </span>
            </div>
            {/* How long a seal takes depends on the host and the run: no scale, no value. */}
            <span className={styles.sealBar} role="progressbar" aria-label="sealing">
              <span className={styles.sealSweep} />
            </span>
          </div>
          <div className={styles.tiles}>
            <Tile label="Final mark">
              {mark === null || i === undefined ? (
                none
              ) : (
                <span title={formatPublished(mark)}>
                  {showPublished(mark, priceDecimals(i.tick))}
                </span>
              )}
            </Tile>
            <Tile
              label="Fills"
              {...(trading && !account.loaded ? { title: HISTORY_NOT_LOADED } : {})}
            >
              {trading && account.loaded ? String(account.fills) : none}
            </Tile>
            <Tile
              label={total.kind === 'open' ? 'rPnL, open positions only' : 'rPnL'}
              title={
                total.kind === 'open'
                  ? OPEN_ONLY_TITLE
                  : total.kind === 'unknown'
                    ? total.why
                    : "Net of fees, before funding; 'n/a' when this page missed part of the run's fills"
              }
            >
              {total.kind === 'unknown' ? (
                reloaded ? (
                  none
                ) : (
                  <span title={total.why}>{NOT_KNOWN}</span>
                )
              ) : (
                <span
                  className={rpnlSign > 0 ? ui.buy : rpnlSign < 0 ? ui.sell : ''}
                  title={formatExact(total.value)}
                >
                  {showSignedMoney(total.value)}
                </span>
              )}
            </Tile>
            <Tile label="Equity">
              {c === null || d === null ? (
                none
              ) : (
                <span title={formatQuanta(c.equity, d)}>{showMoney(c.equity, d)}</span>
              )}
            </Tile>
          </div>
        </div>
        <div className={ui.dialogActions}>
          <button
            type="button"
            className={`${ui.button} ${ui.secondaryButton}`}
            disabled={!trading || account.fills === 0}
            onClick={() => {
              saveFillsCsv(account.csv(), runId);
            }}
          >
            Export fills CSV
          </button>
          <button
            type="button"
            className={`${ui.button} ${ui.ghostButton} ${styles.ghost}`}
            aria-pressed={armed}
            disabled={!canNotify()}
            title={
              canNotify()
                ? 'A browser notification when the next run is live'
                : 'Browser notifications need HTTPS here'
            }
            onClick={() => {
              void Notification.requestPermission().then((p) => {
                notifier.armed = p === 'granted';
                setArmed(notifier.armed);
              });
            }}
          >
            {armed ? 'You will be notified' : 'Notify me when live'}
          </button>
        </div>
      </section>
    </div>
  );
}

function Tile({ label, title, children }: { label: string; title?: string; children: ReactNode }) {
  return (
    <span className={styles.tile} title={title}>
      <span className={`${ui.caption} ${ui.muted}`}>{label}</span>
      <span className={ui.num}>{children}</span>
    </span>
  );
}

type Step = 'done' | 'now' | 'todo';

/** "45 s", "3 min 05 s": a wait so far. */
export function elapsedText(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${String(s)} s`;
  return `${String(Math.floor(s / 60))} min ${s % 60 < 10 ? '0' : ''}${String(s % 60)} s`;
}

/**
 * The Starting card's time line. No planned start time is on the wire: the
 * gateway sets `startWall` only when the run starts taking inputs, so
 * before that the card waits, and after it shows the time since.
 */
export function startCountdown(
  status: PublicStatus | null,
  nowMs: number,
  /** Since when this client has seen the run wait for a verification (ms), if it does. */
  waitingSince: number | null = null,
): string {
  if (status?.waitingFor === 'verification' && status.startWall === undefined) {
    // The status gives no ETA, so none is made up: the time waited so far.
    const run =
      status.waitingOn === undefined ? 'a past run' : `run ${shortRunId(status.waitingOn)}`;
    const waited = waitingSince === null ? '' : ` · ${elapsedText(nowMs - waitingSince)}`;
    return `Waiting for ${run} to finish verifying${waited}`;
  }
  if (status?.startWall === undefined) return 'Waiting for the run to start';
  const c = wallCountdown(status.startWall, nowMs);
  return c.ahead ? 'Starting now' : `Started ${c.text} ago`;
}

/**
 * The starting checklist (the design's Run state · Starting): the handshake,
 * then each snapshot. Shown while the next run starts and while this client
 * joins a run.
 */
export function StartingOverlay({
  market,
  orders,
  selected,
  status = null,
}: {
  market: MarketClient;
  orders: OrdersClient;
  selected: InstrumentId | null;
  /** The public run status (`/api/v1/status`), while the stream is down or the run ended. */
  status?: PublicStatus | null;
}) {
  const focusRef = useModalFocus();
  const [nowMs, setNowMs] = useState(wallNow);
  useEffect(() => {
    const t = setInterval(() => {
      setNowMs(wallNow());
    }, 500);
    return () => {
      clearInterval(t);
    };
  }, []);
  // When this client first saw the run wait for a verification, by the run it waits on.
  const waitKey =
    status?.waitingFor === 'verification' ? `verification ${status.waitingOn ?? ''}` : null;
  const [since, setSince] = useState<{ key: string; at: number } | null>(null);
  if (waitKey !== null && since?.key !== waitKey) setSince({ key: waitKey, at: nowMs });
  const store = market.store;
  // Joining a run that is already on is not a start (QA N50); once this card
  // has said the next run is starting, it keeps its title.
  const startingNow = status?.phase === 'starting' || store.runStatus()?.phase === 'starting';
  const [next, setNext] = useState(startingNow);
  if (startingNow && !next) setNext(true);
  useStoreKey(store, 'connection');
  useStoreKey(store, 'instruments');
  useStoreKey(store, selected === null ? 'none' : `state:${selected}`);
  useOrdersVersion(orders);
  useAccountKey(orders, 'session');
  useAccountKey(orders, 'orders');
  const w = market.welcomeMessage();
  const hs = market.handshake();
  const socket = hs !== 'idle';
  // The welcome is what accepts the token.
  const welcomed = hs === 'welcomed';
  const defs = store.definitionsState() === 'live';
  const book = selected !== null && store.instrumentState(selected) === 'live';
  const trading = orders.accountId() !== null;
  const account = trading && orders.account.hasSnapshot();
  const listed = store.instrumentList().length;
  // What each step found, in words of the market and not of the protocol.
  const order: [boolean, string, string | null][] = [
    [socket, 'Connected', null],
    [
      welcomed,
      'Signed in',
      w === null ? null : w.account === null ? 'operator' : `acct ${String(w.account)}`,
    ],
    [welcomed, 'Run found', w === null ? null : shortRunId(w.runId)],
    // The stream does not say how many will come: only those in are counted.
    [defs, 'Instruments', listed === 0 ? null : String(listed)],
    [book, 'Order books', null],
  ];
  if (trading) order.push([account, 'Account', null]);
  const firstOpen = order.findIndex(([d]) => !d);
  const steps = order.map(([d, label, detail], n): [Step, string, string | null] => [
    d ? 'done' : n === firstOpen ? 'now' : 'todo',
    label,
    detail,
  ]);
  const done = steps.filter(([s]) => s === 'done').length;
  return (
    <div className={`${styles.overlay} ${styles.clear}`}>
      <section
        className={`${styles.card} ${styles.starting}`}
        role="dialog"
        aria-modal="true"
        tabIndex={-1}
        ref={focusRef}
        aria-labelledby="starting-title"
      >
        <div className={styles.head}>
          <span className={styles.spinner} aria-hidden="true">
            <Icon name="spinner" size={36} />
          </span>
          <span className={styles.headText}>
            <span id="starting-title" className={ui.title}>
              {next ? 'Next run is starting' : 'Connecting to the run'}
            </span>
            <span className={`${ui.num} ${styles.headSub} ${styles.startingText}`}>
              run {w === null ? '…' : shortRunId(w.runId)}
            </span>
          </span>
        </div>
        {/* As the sealing dialog's: it scrolls on a low screen, the title and the bar stay (QA N93, N94). */}
        <div className={styles.scroll} tabIndex={0} role="group" aria-label="start progress">
          <p className={`${ui.num} ${styles.headSub}`} role="timer" aria-label="start countdown">
            {next || status?.startWall !== undefined
              ? startCountdown(
                  status,
                  nowMs,
                  since !== null && since.key === waitKey ? since.at : null,
                )
              : 'Loading the market'}
          </p>
          {status?.waitingFor === 'verification' && (
            <p className={`${ui.caption} ${ui.secondary}`}>{waitingText(status.waitingOn)}</p>
          )}
          <ol className={styles.checklist} aria-label="start steps">
            {steps.map(([state, label, detail]) => (
              <li key={label} data-step={state}>
                <span className={styles.mark} aria-hidden="true">
                  {state === 'done' ? '✓' : state === 'now' ? '•' : '·'}
                </span>
                <span className={`${ui.label} ${styles.stepLabel}`}>{label}</span>
                {detail !== null && (
                  <span className={`${ui.num} ${styles.stepDetail}`}>{detail}</span>
                )}
                <span className={styles.srOnly}>
                  {state === 'done' ? ' (done)' : state === 'now' ? ' (in progress)' : ' (to do)'}
                </span>
              </li>
            ))}
          </ol>
        </div>
        <span
          className={styles.startBar}
          role="progressbar"
          aria-valuemin={0}
          aria-valuemax={steps.length}
          aria-valuenow={done}
          aria-label="steps done"
          style={{ ['--fill' as string]: `${String((done / steps.length) * 100)}%` }}
        />
      </section>
    </div>
  );
}

const codText = (cod: Cod | Unknown | null): string | null => {
  if (cod === 'on')
    return 'Cancel on disconnect is ON for this session: the venue cancels your resting orders when the orders session closes.';
  if (cod === 'off')
    return 'Cancel on disconnect is OFF for this session: your resting orders stay on the book.';
  if (cod === 'accountDefault')
    return "Cancel on disconnect follows the account default for this session: the account's setting decides whether your resting orders are cancelled.";
  return null;
};

/** What Reopen does about cancel on disconnect: your last choice, kept. */
const codOnReopen = (cod: Cod): string =>
  cod === 'on'
    ? '; it reopens with Cancel on disconnect on, as you chose last.'
    : cod === 'off'
      ? '; it reopens with Cancel on disconnect off, as you chose last.'
      : "; it reopens with the account's Cancel on disconnect default, as you chose last.";

/** What {@link heldText} and {@link carriedText} count; the triggers absent for none. */
export type Held = Pick<HeldAtEnd, 'positions' | 'orders'> & Partial<HeldAtEnd>;

const counted = (count: number, word: string): string[] =>
  count > 0 ? [`${String(count)} ${word}${count === 1 ? '' : 's'}`] : [];

/** "a", "a and b", "a, b and c". */
const listed = (xs: readonly string[]): string =>
  xs.length < 2 ? xs.join('') : `${xs.slice(0, -1).join(', ')} and ${xs.at(-1) ?? ''}`;

/** "1 order, 1 stop and 1 take profit": what ended with the run. */
const endedText = (held: Held): string =>
  listed([
    ...counted(held.orders, 'order'),
    ...counted(held.stops ?? 0, 'stop'),
    ...counted(held.takeProfits ?? 0, 'take profit'),
  ]);

/** "1 position, 1 order and 1 stop": what the account held when the run ended, pluralised; `null` for nothing. */
export function heldText(held: Held | null): string | null {
  if (held === null) return null;
  const text = listed([
    ...counted(held.positions, 'position'),
    ...counted(held.orders, 'order'),
    ...counted(held.stops ?? 0, 'stop'),
    ...counted(held.takeProfits ?? 0, 'take profit'),
  ]);
  return text === '' ? null : text;
}

/**
 * The order session can be reopened here: one was opened in this tab, the
 * account is known, the run goes on, and no session is open. Not by itself
 * (ADR 0015 decision 11, gateway.md 13.8.4): the user clicks.
 */
export function canReopen(orders: OrdersClient): boolean {
  const st = orders.account.sessionState();
  return (
    orders.hadSession() &&
    orders.accountId() !== null &&
    !orders.account.runEnded() &&
    (st === 'none' || st === 'closed' || st === 'opening')
  );
}

/**
 * The run changed while signed in (QA 46, QA 54): one notice under the top
 * bar, in place of a reopen banner and a run change banner that said the
 * same twice. Balances and open positions carry on from one run to the
 * next; open orders and triggers end with their run (ADR 0026). With what
 * the client knew the account held: "Run d404·494f ended: your 1 order
 * and 1 stop were cancelled, so 1 position carries on without its stop;
 * your balances and 1 position carry on into run 7e1c·0a2b", and Dismiss. With nothing known held it says "New run
 * started: your balances and positions carry on; open orders, stops and
 * take profits end with each run", and goes once the session is open again
 * (docs/user/web-accounts.md, Runs). It only informs: a session open at
 * the run's end reopens by itself in the new run, and when it does not
 * the order ticket offers "Reopen order session", where the user trades.
 * A held position whose expiry passed between the runs does not carry on: it is settled at the run change,
 * and the notice says how many ("1 position settled at the run change";
 * the settlement itself is in Account events).
 */
export function carriedText(held: Held, settled = 0): string {
  const cancelled = cancelledText(held, settled);
  const kept = Math.max(0, held.positions - settled);
  const positions = kept > 0 ? ` and ${counted(kept, 'position').join('')}` : '';
  return `${cancelled === null ? '' : `${cancelled}; `}your balances${positions} carry on into run`;
}

/**
 * "your 1 order and 1 stop were cancelled, so 1 position carries on without
 * its stop" (QA N42), or `null` when nothing was: a user who had a stop must
 * not think it still protects the position. When some positions were
 * settled at the change the client cannot tell which, so it does not count.
 */
export function cancelledText(held: Held, settled = 0): string | null {
  const ended = endedText(held);
  if (ended === '') return null;
  const many = held.orders + (held.stops ?? 0) + (held.takeProfits ?? 0) > 1;
  const bare = held.unprotected ?? 0;
  const without =
    bare === 0 || held.positions <= settled
      ? ''
      : settled > 0
        ? ', so any position they protected carries on without its stop'
        : bare === 1
          ? ', so 1 position carries on without its stop'
          : `, so ${String(bare)} positions carry on without their stops`;
  return `your ${ended} ${many ? 'were' : 'was'} cancelled${without}`;
}

/** "; 1 position settled at the run change", or nothing when none was (ADR 0026). */
export function settledAtChangeText(settled: number): string {
  if (settled === 0) return '';
  return `; ${String(settled)} position${settled === 1 ? '' : 's'} settled at the run change`;
}

/** The run change notice: see {@link carriedText}. */
export function RunChangeNotice({ orders }: { orders: OrdersClient }) {
  useOrdersVersion(orders);
  useAccountKey(orders, 'session');
  useAccountKey(orders, 'events');
  const change = orders.runChange();
  if (change === null) return null;
  const held = heldText(change.held);
  // The new run's settlements of carried positions whose expiry passed
  // between the runs (ADR 0026).
  const settled = settledAtRunStart(orders.account.settlements());
  // Nothing was closed or settled and the session is open again (or there
  // is none to reopen in this run): nothing left to say or do.
  if (held === null && settled === 0 && !canReopen(orders) && orders.hadSession()) return null;
  return (
    <div className={styles.runChange} role="status" aria-label="run changed">
      <span className={styles.runChangeIcon} aria-hidden="true">
        <Icon name="info" />
      </span>
      <span className={styles.runChangeText}>
        {held === null ? (
          <>
            <span className={styles.runChangeLead}>New run started:</span>
            <span className={ui.secondary}>
              {
                ' your balances and positions carry on; open orders, stops and take profits end with each run'
              }
              {settledAtChangeText(settled)}
            </span>
          </>
        ) : (
          <>
            <span className={styles.runChangeLead}>
              Run <span className={ui.num}>{shortRunId(change.from)}</span> ended:
            </span>
            <span className={ui.secondary}>
              {` ${carriedText(change.held ?? { positions: 0, orders: 0 }, settled)} `}
              <span className={ui.num}>{shortRunId(change.to)}</span>
              {settledAtChangeText(settled)}
            </span>
          </>
        )}
      </span>
      <button
        type="button"
        className={`${ui.button} ${ui.small} ${ui.ghostButton}`}
        onClick={() => {
          orders.dismissRunChange();
        }}
      >
        Dismiss
      </button>
    </div>
  );
}

/**
 * After a reconnect inside a run the session is not reopened by itself (ADR
 * 0015 decision 11, gateway.md 13.8.4): the reconnect banner offers it. Not
 * for a session taken over by another tab or device, which no reconnect
 * closed, nor after a run change, where it reopens by itself.
 */
export const reconnectOffers = (orders: OrdersClient): boolean =>
  canReopen(orders) &&
  !orders.newRunSinceSession() &&
  orders.runChange() === null &&
  !orders.takenOver();

/** The reconnect banner (Figma Run state · Reconnecting): which stream, the next try, and what COD does. */
export function ReconnectBanner({
  market,
  orders,
}: {
  market: MarketClient;
  orders: OrdersClient;
}) {
  const store = market.store;
  useStoreKey(store, 'connection');
  useOrdersVersion(orders);
  useAccountKey(orders, 'session');
  const marketLost = store.connectionState() !== 'open' && market.fatal() === null;
  // A reopen swaps the socket on purpose (QA 29): not a lost stream.
  const ordersLost = orders.connectionState() !== 'open' && !orders.reopening();
  useTick(marketLost || ordersLost, 250);
  if (!marketLost && !ordersLost) {
    const st = orders.account.sessionState();
    if (!reconnectOffers(orders)) return null;
    return (
      <div className={styles.banner} role="status" aria-live="polite">
        <span className={styles.bannerIcon} aria-hidden="true">
          <Icon name="warning" />
        </span>
        <span className={styles.bannerText}>
          <span className={ui.heading}>Order session closed by the reconnect</span>
          <span className={`${ui.caption} ${ui.secondary}`}>
            Prices are live again. No session is opened without you: reopen it to send orders
            {codOnReopen(orders.preferredCod())} The venue cancelled the session&apos;s stops and
            TP/SL when it closed; once it reopens they are listed to place again.
          </span>
        </span>
        <button
          type="button"
          className={`${ui.button} ${ui.small}`}
          disabled={st === 'opening' || orders.reopening()}
          onClick={() => {
            orders.openSession(orders.preferredCod());
          }}
        >
          {st === 'opening' || orders.reopening() ? 'Reopening…' : 'Reopen order session'}
        </button>
      </div>
    );
  }
  const ordersRefused = orders.fatal();
  const what =
    marketLost && ordersLost
      ? 'Market data and orders streams lost'
      : marketLost
        ? 'Market data stream lost'
        : 'Orders stream lost';
  // The delay and the attempt of one socket: the one that retries first
  // (else the one still lost), never one's delay with the other's count.
  const lost = [
    marketLost ? { at: market.nextRetryAt(), attempt: market.attempts() } : null,
    ordersLost ? { at: orders.nextRetryAt(), attempt: orders.attempts() } : null,
  ].filter((x) => x !== null);
  const first =
    lost
      .filter((x): x is { at: number; attempt: number } => x.at !== null)
      .sort((a, b) => a.at - b.at)[0] ?? lost[0];
  const next = first?.at ?? undefined;
  const attempt = first?.attempt ?? 0;
  const when =
    next === undefined
      ? 'reconnecting'
      : `reconnecting in ${String(Math.max(0, Math.ceil((next - market.now()) / 1000)))} s`;
  const t = store.simulatedTime();
  const fault = market.lastFault() ?? orders.lastFault();
  const cod = codText(orders.account.sessionCod());
  const session = orders.account.currentSession();
  const ownTriggers = orders.account.openTriggers().filter((x) => x.session === session).length;
  // Only the state is announced (lost, refused): the countdown and the
  // attempt tick every second and stay out of the live region.
  const said =
    ordersRefused !== null && !marketLost ? `Orders stream refused: ${ordersRefused}` : what;
  return (
    <div className={styles.banner}>
      <span className={ui.srOnly} role="status" aria-live="polite">
        {said}
      </span>
      <span className={styles.bannerIcon} aria-hidden="true">
        <Icon name="warning" />
      </span>
      <span className={styles.bannerText}>
        <span className={ui.heading}>
          {ordersRefused !== null && !marketLost
            ? `Orders stream refused: ${ordersRefused}`
            : `${what} · ${when} (attempt ${String(Math.max(1, attempt))})`}
        </span>
        <span className={`${ui.caption} ${ui.secondary}`}>
          {marketLost &&
            `Prices are frozen at ${t === null ? 'the last update' : `${formatSimClock(t)} sim`} and shown dimmed. `}
          {cod ?? ''}
          {ownTriggers > 0 &&
            ` The order session's ${String(ownTriggers)} stops and TP/SL are cancelled when it closes; they are listed to place again after the reconnect.`}
          {fault !== null && !isRunEndFault(fault) && ` Last fault: ${fault}.`}
        </span>
      </span>
      <button
        type="button"
        className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
        onClick={() => {
          market.retryNow();
          orders.retryNow();
        }}
      >
        Retry now
      </button>
    </div>
  );
}

/** "STALE · time" on a panel whose market data stopped (the chart and the book). */
export function StaleBadge({ store, compact = false }: { store: MarketStore; compact?: boolean }) {
  useStoreKey(store, 'connection');
  if (store.connectionState() === 'open') return null;
  const t = store.simulatedTime();
  const text = `Stale${t === null ? '' : ` · ${formatSimClock(t).slice(0, 8)}`}`;
  // `compact` (a panel header): a dot, its words in the title and for
  // screen readers, as the stream badge.
  return (
    <span
      className={`${ui.badge} ${styles.stale} ${compact ? styles.staleCompact : ''}`}
      title={`${text}: market data stopped, values are frozen`}
    >
      <span className={styles.staleText}>{text}</span>
    </span>
  );
}
