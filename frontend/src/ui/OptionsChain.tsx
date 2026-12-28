// The Options Chain screen of the design: an expiry strip, calls left,
// strike in the middle, puts right, with toggled greek columns; the IV
// smile and the term structure below; the selected contract, its book and
// the ticket on the right.
//
// Data: bid and ask from the live books, the mark from `mark`, the
// forward from the reference scope's `optionForward`, the index from
// `index`. IV and greeks are DERIVED in the client (Black-76 on the mark
// and the forward, black76.ts): the protocol publishes neither. Open
// interest is not on the wire. Only the visible strikes of the chosen
// expiry are watched, plus the ATM call and put of each expiry for the
// term structure; the FIX1 watch set and LRU keep that bounded.

import {
  readChainPrefs,
  writeChainPrefs,
  type ChainColumn,
  type ChainPrefs,
  type ChainWindow,
} from './chainPrefs';
import { themeStorage } from './theme';
import {
  useId,
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
  type RefObject,
} from 'react';
import type { MarketClient } from '../client/market';
import type { OrdersClient } from '../client/orders';
import type { Derived } from '../store/black76';
import {
  deriveCached,
  derivedOf,
  otherLeg,
  shownOf,
  shownTitle,
  type Shown,
} from '../store/greeks';
import { formatAxis, skewPoints, skewRange, volChange, volPoints } from '../store/volMath';
import {
  atmIndex,
  atmWithBand,
  forwardAfter,
  inTheMoney,
  riskReversal,
  strikeWindow,
  type SmilePoint,
} from '../store/chainModel';
import type { Instrument, MarketStore } from '../store/market';
import {
  exact,
  exactDiv,
  exactInt,
  exactSub,
  formatDaysGeometry,
  formatDaysTo,
  formatExpiryShort,
  formatGeometry,
  formatPercentGeometry,
  formatPublished,
  formatSignedGeometry,
  formatSimTime,
  formatTimeLeft,
  showExact,
  showPrice,
  showPublished,
  showQuantity,
  type Lots,
  type PublishedDecimal,
  type Ticks,
  priceExact,
  priceDecimals,
  groupThousands,
  exactSign,
  decimalsOf,
} from '../units';
import type { InstrumentId } from '../wire/messages';
import type { OrderSide } from '../wire/orders';
import { chainRows, optionExpiries, type ChainRow } from './chainRows';
import { stableRows, useWatchSet } from './Chain';
import { exactGeometry } from './chart/geometry';
import { XYChart } from './chart/XYChart';
import { useCoarsePointer, useStackedChain, useStoreKey } from './hooks';
import { ChainTicketBar, type ChainPick } from './PhoneTradeBar';
import { Icon } from './Icon';
import { Ladder } from './Ladder';
import { MiniMiddle } from './OrderBook';
import { useAccount } from './Trading';
import { onTabKeys, tabProps } from './tabs';
import styles from './OptionsChain.module.css';
import ui from './ui.module.css';

/** The greek columns the user can toggle, in the design's order. */
export type Column = ChainColumn;
// Calls read POS DELTA GAMMA THETA VEGA IV from the left edge; puts mirror it.
const COLUMNS: readonly { id: Column; label: string }[] = [
  { id: 'delta', label: 'Delta' },
  { id: 'gamma', label: 'Gamma' },
  { id: 'theta', label: 'Theta' },
  { id: 'vega', label: 'Vega' },
  { id: 'iv', label: 'IV' },
  { id: 'oi', label: 'OI' },
  { id: 'position', label: 'Position' },
];

const WINDOWS: readonly { id: ChainWindow; label: string; n: number | null }[] = [
  { id: 'atm6', label: 'ATM ±6', n: 6 },
  { id: 'atm10', label: 'ATM ±10', n: 10 },
  { id: 'all', label: 'All strikes', n: null },
];

const NS_PER_MINUTE = 60_000_000_000n;

/** The least room between the term structure's y labels: three or more fit the plot. */
export const TERM_Y_SPACE = 22;

/**
 * A counter that moves when any mark of `ids` changed, at most once per
 * `everyMs`: a memoised chart redraws on it instead of on every release.
 */
export function useMarksTick(
  store: MarketStore,
  ids: readonly InstrumentId[],
  everyMs: number,
): number {
  const [tick, setTick] = useState(0);
  useEffect(() => {
    let due: ReturnType<typeof setTimeout> | null = null;
    const changed = () => {
      due ??= setTimeout(() => {
        due = null;
        setTick((n) => n + 1);
      }, everyMs);
    };
    const offs = ids.map((id) => store.subscribe(`mark:${id}`, changed));
    // Marks may have arrived between the render and this effect.
    changed();
    return () => {
      for (const off of offs) off();
      if (due !== null) clearTimeout(due);
    };
  }, [store, ids, everyMs]);
  return tick;
}

/**
 * The simulated time floored to the minute: the chain's `now` for IV,
 * greeks and time to expiry. The floor is deliberate. Within a minute the
 * time to expiry moves by at most a minute out of days (under 0.1% of the
 * shortest expiry's), far below the shown precision, while every strike's
 * solve stays cached and no row re-renders on the clock alone.
 */
export function useMinute(store: MarketStore): bigint | null {
  // The snapshot is the minute itself: a release that stays inside the
  // minute returns the same value, so React does not re-render.
  return useSyncExternalStore(
    (l) => store.subscribe('clock', l),
    () => {
      const t = store.simulatedTime();
      return t === null ? null : t - (t % NS_PER_MINUTE);
    },
  );
}

/** The shown columns from the outer edge inwards: position first, then the greeks in order. */
export const edgeOrder = (columns: readonly Column[]): Column[] => [
  ...columns.filter((c) => c === 'position'),
  ...columns.filter((c) => c !== 'position'),
];

const greek = (d: Shown | null, c: Column): string => {
  if (d === null) return '—';
  switch (c) {
    case 'delta':
      return formatGeometry(d.delta, 2);
    case 'gamma':
      return formatGeometry(d.gamma, 4);
    case 'theta':
      return formatGeometry(d.theta, 2);
    case 'vega':
      return formatGeometry(d.vega, 2);
    case 'iv':
      return formatPercentGeometry(d.iv, 1);
    default:
      return '';
  }
};

/** A contract's open interest (XM8-14): long lots of all accounts, as of the feed's release; `—` until the feed sends one. */
export function OiCell({ oi, lot }: { oi: bigint | null; lot: PublishedDecimal }) {
  return (
    <td
      className={styles.greek}
      title={
        oi === null
          ? 'No open interest from the feed yet'
          : "Open interest: contracts held long by all accounts, as of the feed's release"
      }
    >
      {oi === null ? '—' : showQuantity(oi as Lots, lot)}
    </td>
  );
}

interface RowProps {
  store: MarketStore;
  orders: OrdersClient;
  row: ChainRow;
  forward: PublishedDecimal | null;
  /**
   * The forward falls between this strike and the next one shown: the row
   * draws the forward line on its bottom edge (an overlay: no height).
   * Plain values, not an object, so the row's memo holds.
   */
  forwardBelow?: boolean;
  /** `forward` is the price the expiry settled at (QA N158). */
  settled?: boolean;
  /** With `forwardBelow`: the index the line's label shows (null elsewhere). */
  forwardIndex?: PublishedDecimal | null;
  /** With `forwardBelow`: the next strike shown, under the line (null after the last). */
  nextStrike?: PublishedDecimal | null;
  /**
   * The edge of this row the forward line runs along ('bottom' on the row
   * over it, 'top' on the row under it), or null: the ATM pill keeps 2 to
   * 3 px from the line's label (QA 74).
   */
  forwardEdge?: 'top' | 'bottom' | null;
  /**
   * The id of the node in the line's label whose text is the whole detail
   * (forward, index, the strikes around it), or null while no line is
   * drawn: the ATM strike cell is described by it (QA 74, 75), so the
   * detail is reachable without a pointer.
   */
  forwardDetail?: string | null;
  now: bigint | null;
  atm: boolean;
  columns: readonly Column[];
  selected: InstrumentId | null;
  onSelect: (id: InstrumentId) => void;
  onTrade: (id: InstrumentId, side: OrderSide, price: Ticks) => void;
}

/** One side's cells: greeks outside, bid, mark, ask next to the strike (mirrored for puts). */
function SideCells({
  store,
  orders,
  i,
  side,
  forward,
  now,
  strike,
  columns,
  selected,
  onSelect,
  onTrade,
}: Omit<
  RowProps,
  | 'row'
  | 'atm'
  | 'settled'
  | 'forwardBelow'
  | 'forwardIndex'
  | 'nextStrike'
  | 'forwardEdge'
  | 'forwardDetail'
> & {
  i: Instrument | null;
  side: 'call' | 'put';
  strike: PublishedDecimal;
}) {
  const itm = inTheMoney(side, strike, forward);
  const empty = columns.length + 3;
  if (i === null) {
    return (
      <td colSpan={empty} className={styles.none} data-itm={itm}>
        no {side}
      </td>
    );
  }
  // Values only from a live stream: otherwise the side says why (syncing,
  // disconnected, not watched, error), and there is no stale price to click.
  const state = store.instrumentState(i.id);
  if (state !== 'live') {
    return (
      <td colSpan={empty} className={styles.none} data-itm={itm} data-state={state}>
        {state}
      </td>
    );
  }
  const status = typeof i.status === 'string' ? i.status : i.status.unknown;
  const top = store.top(i.id);
  const mark = store.mark(i.id);
  // From the mark, or from the smile when the mark has no IV (QA 83).
  const d = shownOf(store, i, forward, now);
  const lots = orders.account.positionLots(i.id);
  const oi = store.openInterest(i.id);
  const isSelected = selected === i.id;
  const cell = (c: Column) =>
    c === 'oi' ? (
      <OiCell key={c} oi={oi} lot={i.lot} />
    ) : c === 'position' ? (
      <td key={c} className={lots > 0n ? ui.buy : lots < 0n ? ui.sell : ''}>
        {lots === 0n
          ? ''
          : `${lots > 0n ? '+' : '−'}${showQuantity((lots < 0n ? -lots : lots) as Lots, i.lot)}`}
      </td>
    ) : (
      <td
        key={c}
        className={`${c === 'iv' ? styles.iv : styles.greek}${d?.model ? ` ${ui.model}` : ''}`}
        title={shownTitle(d)}
        data-model={d?.model ? true : undefined}
      >
        {greek(d, c)}
      </td>
    );
  const price = (p: Ticks | undefined, label: string, s: OrderSide, cls: string) => (
    <td className={cls}>
      {p === undefined ? (
        <span className={styles.dash}>—</span>
      ) : status !== 'Active' ? (
        // Not trading (halted, closed): the price is shown, not offered.
        showPrice(p, i.tick)
      ) : (
        <button
          type="button"
          className={styles.priceButton}
          aria-label={`${s === 'buy' ? 'buy' : 'sell'} ${i.symbol} at ${label} ${showPrice(p, i.tick)}${itm ? ', in the money' : ''}`}
          // One tab stop per contract (its mark); the prices are reached by pointer.
          tabIndex={-1}
          onClick={() => {
            onSelect(i.id);
            onTrade(i.id, s, p);
          }}
          onDoubleClick={() => {
            onSelect(i.id);
            onTrade(i.id, s, p);
            openTicket();
          }}
        >
          {showPrice(p, i.tick)}
        </button>
      )}
    </td>
  );
  const bid = price(top?.bid?.price, 'bid', 'sell', styles.bid ?? '');
  const ask = price(top?.ask?.price, 'ask', 'buy', styles.ask ?? '');
  // The selection box is on the mark, the cell that selects the contract
  // (it was on the ask: a click on 13.22 boxed 13.48).
  const markCell = (
    <td className={`${styles.mark ?? ''} ${isSelected ? (styles.selectedCell ?? '') : ''}`}>
      <button
        type="button"
        className={styles.priceButton}
        // The visible mark is in the name (what a speech user says, what a
        // screen reader user hears on the chain's only Tab stops).
        aria-label={`select ${i.symbol}, mark ${mark === null ? 'none' : showPublished(mark, priceDecimals(i.tick))}${status === 'Active' ? '' : ` ${status}`}${itm ? ', in the money' : ''}; Enter opens the ticket`}
        aria-pressed={isSelected}
        data-mark-of={i.id}
        onClick={(e) => {
          onSelect(i.id);
          // From the keyboard (no pointer detail): what a double click does.
          if (e.detail === 0) openTicket();
        }}
        onDoubleClick={() => {
          onSelect(i.id);
          openTicket();
        }}
      >
        {mark === null ? '—' : showPublished(mark, priceDecimals(i.tick))}
        {status !== 'Active' && <span className={styles.dash}> {status}</span>}
        {itm && <span className={styles.srOnly}> in the money</span>}
      </button>
    </td>
  );
  const greeks = edgeOrder(columns).map(cell);
  // Calls: POS DELTA … IV BID MARK ASK | puts: ASK MARK BID IV … DELTA POS.
  const ordered =
    side === 'call' ? [...greeks, bid, markCell, ask] : [ask, markCell, bid, ...greeks.reverse()];
  return (
    <>
      {ordered.map((c, n) => (
        <SideCell key={n} itm={itm}>
          {c}
        </SideCell>
      ))}
    </>
  );
}

/** Open the ticket beside the chain: focus its quantity (the price is prefilled). */
function openTicket(): void {
  // After the prefill has rendered.
  setTimeout(() => {
    document
      .querySelector<HTMLInputElement>('[aria-label="order entry"] input[aria-label="quantity"]')
      ?.focus();
  }, 0);
}

/** Passes the ITM shading down to the cell it wraps. */
function SideCell({ itm, children }: { itm: boolean; children: ReactNode }) {
  if (typeof children !== 'object' || children === null || !('props' in children))
    return <>{children}</>;
  const el = children as React.ReactElement<{ 'data-itm'?: boolean }>;
  return <el.type {...el.props} data-itm={itm} />;
}

/** One strike: subscribes to its own call and put only (one update re-renders one row). */
const StrikeRow = memo(function StrikeRow(p: RowProps) {
  const { store, orders, row } = p;
  const c = row.call?.id;
  const q = row.put?.id;
  useStoreKey(store, c === undefined ? 'none' : `book:${c}`);
  useStoreKey(store, c === undefined ? 'none' : `mark:${c}`);
  useStoreKey(store, q === undefined ? 'none' : `book:${q}`);
  useStoreKey(store, q === undefined ? 'none' : `mark:${q}`);
  useStoreKey(store, c === undefined ? 'none' : `state:${c}`);
  useStoreKey(store, q === undefined ? 'none' : `state:${q}`);
  useStoreKey(store, 'connection');
  useAccount(orders.account, 'positions');
  const selected = p.selected !== null && (p.selected === c || p.selected === q);
  const {
    settled,
    forwardBelow,
    forwardIndex,
    nextStrike,
    forwardEdge: edge,
    forwardDetail,
    ...cells
  } = p;
  const fwd = forwardBelow === true ? p.forward : null;
  // The ATM strike cell names the forward line's detail when one is drawn.
  const detail = p.atm ? (forwardDetail ?? undefined) : undefined;
  return (
    <tr data-atm={p.atm} data-selected={selected} data-forward-below={fwd !== null}>
      <SideCells {...cells} i={row.call} side="call" strike={row.strike} />
      <td
        className={styles.strike}
        data-sticky="both"
        data-forward-edge={p.atm ? (edge ?? undefined) : undefined}
        aria-describedby={detail}
        // The forward label shows "F" and the forward only (QA 71): the whole
        // text is this cell's tooltip, and the label's own (QA 74).
        title={
          fwd === null
            ? undefined
            : forwardLabel(
                fwd,
                row.strike,
                { index: forwardIndex ?? null, next: nextStrike ?? null },
                settled,
              ).title
        }
      >
        {p.atm ? (
          <span className={styles.atmPill}>
            {showPublished(row.strike, decimalsOf(row.strike))}
            <span className={styles.atmLabel}>ATM</span>
          </span>
        ) : (
          showPublished(row.strike, decimalsOf(row.strike))
        )}
      </td>
      <SideCells {...cells} i={row.put} side="put" strike={row.strike} />
    </tr>
  );
});

/** The expiry strip: date and days to expiry, the chosen one pressed. */
function ExpiryStrip({
  expiries,
  chosen,
  now,
  onChoose,
  window,
  onWindow,
}: {
  expiries: readonly bigint[];
  chosen: bigint;
  now: bigint | null;
  onChoose: (e: bigint) => void;
  window: number;
  onWindow: (n: number) => void;
}) {
  return (
    <div className={styles.expiries} role="group" aria-label="expiry">
      <span className={styles.caption}>Expiry</span>
      {expiries.map((e) => (
        <button
          key={e.toString()}
          type="button"
          className={styles.expiry}
          aria-pressed={e === chosen}
          title={formatSimTime(e)}
          onClick={() => {
            onChoose(e);
          }}
        >
          <span>{formatExpiryShort(e)}</span>
          <span className={styles.days}>{now === null ? '—' : formatDaysTo(e, now)}</span>
        </button>
      ))}
      {/* Kept together, at the right; on a narrow panel the row wraps. */}
      <span className={styles.windowPick}>
        <label className={styles.caption} htmlFor="strike-window">
          Strikes
        </label>
        <span className={styles.select}>
          <select
            id="strike-window"
            value={window}
            onChange={(ev) => {
              onWindow(ev.target.selectedIndex);
            }}
          >
            {WINDOWS.map((w, n) => (
              <option key={w.label} value={n}>
                {w.label}
              </option>
            ))}
          </select>
          <Icon name="chevron-down" />
        </span>
      </span>
    </div>
  );
}

/** The chosen contract: its prices, derived greeks, terms and book. */
function ContractPanel({
  store,
  i,
  forward,
  now,
  onClose,
  onTrade,
}: {
  store: MarketStore;
  i: Instrument;
  forward: PublishedDecimal | null;
  now: bigint | null;
  onClose: () => void;
  onTrade: (id: InstrumentId, side: OrderSide, price: Ticks) => void;
}) {
  useStoreKey(store, `book:${i.id}`);
  useStoreKey(store, `mark:${i.id}`);
  // An in the money contract's IV is the one of the strike's other option.
  const other = otherLeg(store, i)?.id;
  useStoreKey(store, other === undefined ? 'none' : `mark:${other}`);
  const top = store.top(i.id);
  const mark = store.mark(i.id);
  // As the chain's cells: from the smile when the mark has no IV (QA 83).
  const d = shownOf(store, i, forward, now);
  const dp = priceDecimals(i.tick);
  const tile = (label: string, value: string, derived = true) => (
    <div
      className={styles.tile}
      title={derived ? shownTitle(d) : undefined}
      data-model={derived && d?.model ? true : undefined}
    >
      <span className={styles.tileLabel}>{label}</span>
      <span className={`${ui.num}${derived && d?.model ? ` ${ui.model}` : ''}`}>{value}</span>
    </div>
  );
  const status = typeof i.status === 'string' ? i.status : i.status.unknown;
  return (
    <section className={`${ui.panel} ${styles.contract}`} aria-label="contract">
      <div className={styles.contractHead}>
        <h2 className={ui.headingReset}>
          <span className={styles.contractSymbol}>{i.symbol}</span>
        </h2>
        <span
          className={`${ui.badge} ${i.putCall === 'Call' ? styles.callBadge : styles.putBadge}`}
        >
          {i.putCall === 'Call' ? 'Call' : 'Put'}
        </span>
        <button
          type="button"
          className={styles.iconButton}
          aria-label="close the contract"
          title="Close the contract"
          onClick={onClose}
        >
          ×
        </button>
      </div>
      <div className={styles.quote}>
        <span>
          <span className={styles.tileLabel}>Mark</span>
          <span className={styles.bigMark}>
            {(() => {
              // The direction of the last mark move, in a shape, not only colour.
              const h = store.markHistory(i.id);
              const a = h[h.length - 2]?.value;
              const b = h[h.length - 1]?.value;
              if (a === undefined || b === undefined) return null;
              const sgn = exactSign(exactSub(exact(b), exact(a)));
              return sgn === 0 ? null : (
                <span className={sgn > 0 ? ui.buy : ui.sell} aria-label={sgn > 0 ? 'up' : 'down'}>
                  {sgn > 0 ? '▲' : '▼'}
                </span>
              );
            })()}
            {mark === null ? '—' : showPublished(mark, dp)}
          </span>
        </span>
        <span>
          <span className={styles.tileLabel}>Bid</span>
          <span className={`${styles.quoteValue} ${ui.buy}`}>
            {top?.bid ? showPrice(top.bid.price, i.tick) : '—'}
          </span>
        </span>
        <span>
          <span className={styles.tileLabel}>Ask</span>
          <span className={`${styles.quoteValue} ${ui.sell}`}>
            {top?.ask ? showPrice(top.ask.price, i.tick) : '—'}
          </span>
        </span>
      </div>
      <div className={styles.tiles}>
        {tile('Delta', d === null ? '—' : formatGeometry(d.delta, 2))}
        {tile('Gamma', d === null ? '—' : formatGeometry(d.gamma, 4))}
        {tile('Theta / day', d === null ? '—' : formatGeometry(d.theta, 2))}
        {tile('Vega / vol', d === null ? '—' : formatGeometry(d.vega, 2))}
        {tile('IV', d === null ? '—' : formatPercentGeometry(d.iv, 1))}
        {tile(
          'Time',
          now === null ? '—' : formatTimeLeft(i.expiry, now).replace(/ \d+m$/, ''),
          false,
        )}
      </div>
      <dl className={styles.terms}>
        <div>
          <dt>Expiry</dt>
          <dd className={ui.num}>{formatSimTime(i.expiry).slice(0, 16)} UTC</dd>
        </div>
        <div>
          <dt>Tick · lot · contract</dt>
          <dd className={ui.num}>
            {formatPublished(i.tick)} · {formatPublished(i.lot)} · {formatPublished(i.contractSize)}{' '}
            {i.underlying ?? ''}
          </dd>
        </div>
        <div>
          <dt>Status</dt>
          <dd className={status === 'Active' ? ui.buy : ui.muted}>{status}</dd>
        </div>
      </dl>
      <div className={styles.miniBook}>
        <Ladder
          store={store}
          id={i.id}
          depth={3}
          middle={<MiniMiddle store={store} id={i.id} />}
          onPick={(price) => {
            const ask = top?.ask?.price;
            onTrade(i.id, ask !== undefined && price >= ask ? 'buy' : 'sell', price);
          }}
        />
      </div>
    </section>
  );
}

/** ATM IV of an expiry, as its chain row shows it: the out of the money option's, else the other's. */
export function atmIv(
  store: MarketStore,
  rows: readonly ChainRow[],
  forward: PublishedDecimal | null,
  now: bigint | null,
): number | null {
  const at = atmIndex(
    rows.map((r) => r.strike),
    forward,
  );
  const r = rows[at];
  if (r === undefined) return null;
  const call = derivedOf(store, r.call, forward, now)?.iv ?? null;
  const put = derivedOf(store, r.put, forward, now)?.iv ?? null;
  return inTheMoney('call', r.strike, forward) ? (put ?? call) : (call ?? put);
}

/**
 * A strike on the smile, skew and greeks x axes: whole, grouped by
 * thousands as the chain's Strike column ("1,000"). The comma is what a
 * clipped axis cut to read "1.000" (QA 39): the axis is now as tall as its
 * labels, and the lower panels fit a 757 px screen.
 */
export const strikeLabel = (v: number): string => groupThousands(formatGeometry(v, 0));

/** The y range of `values` with a tenth of their span on each side, or `null` with none. */
export function paddedRange(values: readonly (number | null)[]): [number, number] | null {
  const known = values.filter((v) => v !== null);
  if (known.length === 0) return null;
  const min = Math.min(...known);
  const max = Math.max(...known);
  const pad = (max - min) * 0.1 || Math.max(Math.abs(max) * 0.1, 0.1);
  return [min - pad, max + pad];
}

/** One strike of the smile: the out-of-the-money option's IVs (derived), as fractions. */
export interface SmileRow {
  readonly strike: PublishedDecimal;
  readonly side: 'call' | 'put';
  readonly option: Instrument | null;
  readonly mark: Derived | null;
  readonly bidIv: number | null;
  readonly askIv: number | null;
  readonly openIv: number | null;
  readonly callIv: number | null;
  readonly putIv: number | null;
  readonly call: Derived | null;
  readonly put: Derived | null;
}

/** IV at a price in ticks (the bid or the ask), or null. */
function ivAt(
  i: Instrument,
  forward: PublishedDecimal,
  ticks: bigint | undefined,
  ns: bigint,
): number | null {
  if (ticks === undefined || ticks <= 0n) return null;
  const d = deriveCached(
    forward,
    i.strike,
    priceExact(ticks, i.tick),
    `${ticks.toString()}t${i.tick}`,
    ns,
    i.putCall === 'Call',
  );
  return d?.iv ?? null;
}

/** The smile rows of one expiry: OTM calls above the forward, OTM puts below. */
export function smileRows(
  store: MarketStore,
  rows: readonly ChainRow[],
  forward: PublishedDecimal | null,
  now: bigint | null,
): SmileRow[] {
  return rows.map((r) => {
    const side: 'call' | 'put' = inTheMoney('call', r.strike, forward) ? 'put' : 'call';
    const option = side === 'call' ? r.call : r.put;
    const call = derivedOf(store, r.call, forward, now);
    const put = derivedOf(store, r.put, forward, now);
    const mark = side === 'call' ? call : put;
    let bidIv: number | null = null;
    let askIv: number | null = null;
    let openIv: number | null = null;
    if (option !== null && forward !== null && now !== null) {
      const top = store.top(option.id);
      bidIv = ivAt(option, forward, top?.bid?.price, option.expiry - now);
      askIv = ivAt(option, forward, top?.ask?.price, option.expiry - now);
      const first = store.firstMark(option.id);
      if (first !== null && first.forward !== null) {
        openIv =
          deriveCached(
            first.forward,
            option.strike,
            exact(first.value),
            first.value,
            option.expiry - first.t,
            side === 'call',
          )?.iv ?? null;
      }
    }
    return {
      strike: r.strike,
      side,
      option,
      mark,
      bidIv,
      askIv,
      openIv,
      callIv: call?.iv ?? null,
      putIv: put?.iv ?? null,
      call,
      put,
    };
  });
}

type SmileTab = 'smile' | 'skew' | 'greeks';
type GreekPick = 'delta' | 'gamma' | 'theta' | 'vega';

const pct = volPoints;

/** The main column's height, px, under which the charts fold: 276 of chain, a 4 gap, 280 of charts. */
const CHARTS_FIT = 560;

/** The IV smile, skew and greeks by strike of the chosen expiry. */
const Smile = memo(function Smile({
  store,
  rows,
  all,
  forward,
  now,
  expiry,
  selected,
  expiries,
  compare,
  compareRows,
  onCompare,
  folded,
  onFold,
}: {
  store: MarketStore;
  /** The strikes shown (the filter's), which the charts draw. */
  rows: readonly ChainRow[];
  /** Every strike of the expiry: its figures do not follow the filter (QA N121). */
  all: readonly ChainRow[];
  forward: PublishedDecimal | null;
  now: bigint | null;
  expiry: bigint;
  selected: InstrumentId | null;
  /** Moves when watched marks changed (useMarksTick): the memo's redraw signal. */
  marks: number;
  expiries: readonly bigint[];
  /** Another expiry drawn on the same axes, or `null`. */
  compare: bigint | null;
  compareRows: readonly ChainRow[];
  onCompare: (e: bigint | null) => void;
  /** Only the header is drawn: the window is too low for the chart (QA N122). */
  folded: boolean;
  /** Folds or unfolds the charts; `null` where they always fit. */
  onFold: ((folded: boolean) => void) | null;
}) {
  const [tab, setTab] = useState<SmileTab>('smile');
  const [pick, setPick] = useState<GreekPick>('delta');
  const [hover, setHover] = useState<number | null>(null);
  const panel = useId();
  const sr = smileRows(store, rows, forward, now);
  // The compared expiry's mark IV at the same strikes (its own forward).
  const compareForward = compare === null ? null : (store.forward(compare)?.value ?? null);
  const cr = smileRows(store, compareRows, compareForward, now);
  const compareIv = sr.map((r) => {
    const c = cr.find((x) => x.strike === r.strike);
    return pct(c?.mark?.iv ?? null);
  });
  const x = sr.map((r) => geometryOf(r.strike));
  const calls: SmilePoint[] = [];
  const puts: SmilePoint[] = [];
  for (const r of smileRows(store, all, forward, now)) {
    if (r.call) calls.push({ delta: r.call.delta, iv: r.call.iv });
    if (r.put) puts.push({ delta: r.put.delta, iv: r.put.iv });
  }
  const atm = atmIv(store, all, forward, now);
  const { rr, bf } = riskReversal(calls, puts, atm);
  // The selected contract, marked on the smile at its strike's IV.
  const selRow = sr.find((r) => {
    const c = rows.find((x) => x.strike === r.strike);
    return selected !== null && (c?.call?.id === selected || c?.put?.id === selected);
  });
  const selIv = selRow?.mark?.iv ?? null;
  const point =
    selRow !== undefined && selIv !== null
      ? { x: geometryOf(selRow.strike), y: volPoints(selIv) ?? 0 }
      : null;
  // Near expiry the far strikes have a bid and an ask but no mark IV: their
  // quotes' IVs took the axis and flattened the smile (QA D27). Only the
  // strikes with a mark IV are drawn, and the axis is fitted to them.
  const marked = (r: SmileRow) => (r.mark?.iv ?? null) !== null;
  const undrawn = sr.some(marked) ? sr.filter((r) => !marked(r)).length : 0;
  const undrawnText =
    undrawn === 1
      ? '1 strike without a mark IV is not drawn'
      : `${String(undrawn)} strikes without a mark IV are not drawn`;
  const markIvs = sr.map((r) => pct(r.mark?.iv ?? null));
  const openIvs = sr.map((r) => (marked(r) ? pct(r.openIv) : null));
  const smileRange = (min: number | null, max: number | null) =>
    paddedRange([...markIvs, ...openIvs, ...compareIv]) ??
    ([min ?? 0, max ?? 100] as [number, number]);
  const hovered = hover === null ? undefined : sr[hover];
  const openKnown = sr.some((r) => r.openIv !== null);
  const label = formatExpiryShort(expiry);
  const tabButton = (t: SmileTab, text: string) => (
    <button
      type="button"
      {...tabProps(tab === t, folded ? null : panel)}
      className={styles.panelTab}
      onClick={() => {
        setTab(t);
        // Folded, a chart's name opens it.
        if (folded) onFold?.(false);
      }}
    >
      {text}
    </button>
  );
  const greekOf = (d: Derived | null): number | null => (d === null ? null : d[pick]);
  // The greeks by strike as the chain shows them: a leg whose mark has no
  // IV takes the smile's (QA 83), so a deep ITM delta reads 1.00 here too.
  const shownGreeks =
    tab === 'greeks'
      ? rows.map((r) => ({
          call: shownOf(store, r.call, forward, now),
          put: shownOf(store, r.put, forward, now),
        }))
      : [];
  return (
    <section className={`${ui.panel} ${styles.smile}`} aria-label="IV smile">
      {/* The visible names are tabs: the heading names the chart shown. */}
      <h2 className={ui.srOnly}>
        {tab === 'smile' ? 'IV smile' : tab === 'skew' ? 'Skew' : 'Greeks by strike'}
      </h2>
      <div className={styles.panelTabs}>
        <span role="tablist" aria-label="chart" className={styles.tabGroup} onKeyDown={onTabKeys}>
          {tabButton('smile', 'IV smile')}
          {tabButton('skew', 'Skew')}
          {tabButton('greeks', 'Greeks by strike')}
        </span>
        <span className={ui.spacer} />
        {tab === 'greeks' && (
          <span className={styles.select}>
            <select
              aria-label="greek"
              value={pick}
              onChange={(e) => {
                const v = e.target.value;
                if (v === 'delta' || v === 'gamma' || v === 'theta' || v === 'vega') setPick(v);
              }}
            >
              <option value="delta">Delta</option>
              <option value="gamma">Gamma</option>
              <option value="theta">Theta / day</option>
              <option value="vega">Vega / vol</option>
            </select>
            <Icon name="chevron-down" />
          </span>
        )}
        <span className={styles.expiryChip}>{label}</span>
        {/* Only the IV smile draws a second expiry (QA N120). */}
        {tab === 'smile' && (
          <span className={`${styles.select} ${styles.compareSelect}`}>
            <select
              aria-label="compare with expiry"
              value={compare === null ? '' : compare.toString()}
              onChange={(e) => {
                const v = e.target.value;
                onCompare(expiries.find((x) => x.toString() === v) ?? null);
              }}
            >
              <option value="">+ compare</option>
              {expiries.map((e) =>
                e === expiry ? null : (
                  <option key={e.toString()} value={e.toString()}>
                    {formatExpiryShort(e)}
                  </option>
                ),
              )}
            </select>
            <Icon name="chevron-down" />
          </span>
        )}
        {onFold !== null && (
          <button
            type="button"
            className={`${ui.button} ${ui.ghostButton} ${ui.small}`}
            aria-expanded={!folded}
            aria-label={`${folded ? 'Expand' : 'Collapse'} the charts`}
            title={`${folded ? 'Expand' : 'Collapse'} the charts`}
            onClick={() => {
              onFold(!folded);
            }}
          >
            <span className={styles.foldIcon} data-up={folded}>
              <Icon name="chevron-down" />
            </span>
          </button>
        )}
      </div>
      {!folded && (
        <div className={styles.smileBody} id={panel} role="tabpanel" aria-label={`chart: ${tab}`}>
          <div className={styles.smileChart}>
            {tab === 'smile' && (
              <>
                <div className={styles.legend}>
                  <span>
                    <span className={styles.swatch} data-kind="mark" />
                    Mark IV
                  </span>
                  <span>
                    <span className={styles.swatch} data-kind="band" />
                    Bid-ask IV band
                  </span>
                  <span title="IV at the first mark this client saw of each contract (since connecting)">
                    <span className={styles.swatch} data-kind="open" />
                    Run open {openKnown ? '(first marks seen)' : ''}
                  </span>
                  <span>
                    <span className={styles.swatch} data-kind="calls" />
                    OTM calls
                  </span>
                  <span>
                    <span className={styles.swatch} data-kind="puts" />
                    OTM puts
                  </span>
                  {compare !== null && (
                    <span>
                      <span className={styles.swatch} data-kind="compare" />
                      Mark IV {formatExpiryShort(compare)}
                    </span>
                  )}
                </div>
                <div className={styles.chartHost}>
                  <XYChart
                    label={`IV smile for ${label}: mark IV by strike, with the bid-ask band`}
                    x={x}
                    height="fill"
                    markX={forward === null ? null : geometryOf(forward)}
                    xLabel={strikeLabel}
                    yLabel={(v, step) => `${formatAxis(v, step)}%`}
                    yRange={smileRange}
                    onHover={setHover}
                    point={point}
                    bands={[{ upper: 1, lower: 2, fill: 'var(--accent-subtle)' }]}
                    series={[
                      {
                        label: 'mark',
                        values: markIvs,
                        stroke: 'var(--chart-vwap)',
                        width: 1.5,
                      },
                      {
                        label: 'ask',
                        values: sr.map((r) => (marked(r) ? pct(r.askIv) : null)),
                        gaps: true,
                        stroke: 'var(--accent-subtle)',
                        width: 0.5,
                      },
                      {
                        label: 'bid',
                        values: sr.map((r) => (marked(r) ? pct(r.bidIv) : null)),
                        gaps: true,
                        stroke: 'var(--accent-subtle)',
                        width: 0.5,
                      },
                      {
                        label: 'open',
                        values: openIvs,
                        stroke: 'var(--text-muted)',
                        width: 1,
                        dash: [4, 4],
                      },
                      ...(compare === null
                        ? []
                        : [
                            {
                              label: `mark ${formatExpiryShort(compare)}`,
                              values: compareIv,
                              stroke: 'var(--text-secondary)',
                              width: 1.5,
                              dash: [2, 3],
                            },
                          ]),
                      {
                        label: 'calls',
                        values: sr.map((r) => (r.side === 'call' ? pct(r.mark?.iv ?? null) : null)),
                        stroke: 'var(--buy-default)',
                        width: 0,
                        points: true,
                      },
                      {
                        label: 'puts',
                        values: sr.map((r) => (r.side === 'put' ? pct(r.mark?.iv ?? null) : null)),
                        stroke: 'var(--sell-default)',
                        width: 0,
                        points: true,
                      },
                    ]}
                  />
                  {hovered !== undefined && (
                    <div className={styles.tooltip} role="status" aria-label="smile point">
                      <strong>
                        {showPublished(hovered.strike, decimalsOf(hovered.strike))}{' '}
                        {hovered.side === 'call' ? 'C' : 'P'}
                      </strong>
                      <span>IV {formatPercentGeometry(hovered.mark?.iv, 1)}</span>
                      <span>
                        bid {formatPercentGeometry(hovered.bidIv, 1)} · ask{' '}
                        {formatPercentGeometry(hovered.askIv, 1)}
                      </span>
                      <span>
                        Δ {hovered.mark === null ? '—' : formatGeometry(hovered.mark.delta, 2)}
                      </span>
                      <span>
                        mark{' '}
                        {hovered.option === null
                          ? '—'
                          : (() => {
                              const m = store.mark(hovered.option.id);
                              return m === null
                                ? '—'
                                : showPublished(m, priceDecimals(hovered.option.tick));
                            })()}
                      </span>
                    </div>
                  )}
                </div>
                {undrawn > 0 && (
                  <p className={`${ui.caption} ${ui.muted} ${styles.undrawn}`} title={undrawnText}>
                    {undrawnText}
                  </p>
                )}
              </>
            )}
            {tab === 'skew' && (
              <div className={styles.chartHost}>
                <XYChart
                  label={`IV skew for ${label}: call IV minus put IV by strike, each from its own mark, in vol points (as the risk reversal)`}
                  x={x}
                  height="fill"
                  markX={forward === null ? null : geometryOf(forward)}
                  xLabel={strikeLabel}
                  yLabel={(v, step) => formatAxis(v, step, 1)}
                  yRange={skewRange}
                  series={[
                    {
                      label: 'skew',
                      values: sr.map((r) => skewPoints(r.callIv, r.putIv)),
                      stroke: 'var(--chart-vwap)',
                      points: true,
                    },
                  ]}
                />
              </div>
            )}
            {tab === 'greeks' && (
              <div className={styles.chartHost}>
                <XYChart
                  label={`${pick} by strike for ${label}: calls and puts`}
                  x={x}
                  height="fill"
                  markX={forward === null ? null : geometryOf(forward)}
                  xLabel={strikeLabel}
                  yLabel={(v, step) => formatAxis(v, step, pick === 'gamma' ? 4 : 2)}
                  series={[
                    {
                      label: `calls-${pick}`,
                      values: shownGreeks.map((g) => greekOf(g.call)),
                      stroke: 'var(--buy-default)',
                      points: true,
                    },
                    {
                      label: `puts-${pick}`,
                      values: shownGreeks.map((g) => greekOf(g.put)),
                      stroke: 'var(--sell-default)',
                      points: true,
                    },
                  ]}
                />
              </div>
            )}
          </div>
          {/* Scrolls at the panel's floor with nothing to focus inside: in the tab order, as the term rows. */}
          <dl className={styles.smileStats} tabIndex={0} aria-label="smile figures">
            <div>
              <dt>ATM IV</dt>
              <dd className={styles.statValue}>{formatPercentGeometry(atm, 1)}</dd>
            </div>
            <div>
              <dt>25Δ risk reversal</dt>
              <dd className={styles.statValue}>
                {rr === null ? '—' : `${formatSignedGeometry(rr, 1)} vol`}
              </dd>
            </div>
            <div>
              <dt>25Δ butterfly</dt>
              <dd className={styles.statValue}>
                {bf === null ? '—' : `${formatSignedGeometry(bf, 1)} vol`}
              </dd>
            </div>
            <div>
              <dt title="ATM IV now against the ATM IV at the first marks this client saw">
                Change since run open
              </dt>
              <dd className={styles.statValue}>
                {(() => {
                  const at = atmIndex(
                    sr.map((r) => r.strike),
                    forward,
                  );
                  const o = sr[at]?.openIv ?? null;
                  const m = sr[at]?.mark?.iv ?? null;
                  return o === null || m === null
                    ? '—'
                    : `${formatSignedGeometry(volChange(m, o) ?? 0, 1)} vol`;
                })()}
              </dd>
            </div>
            {/* A definition list holds only dt and dd groups: the note is one. */}
            <div>
              <dt className={ui.srOnly}>How these are worked out</dt>
              <dd className={styles.note}>
                IV and greeks: inverted with Black-76 from the mark of each strike's out of the
                money option, using the forward price and time to expiry, until the venue publishes
                them. Run open: the first marks this client saw.
              </dd>
            </div>
          </dl>
        </div>
      )}
    </section>
  );
});

/** A published decimal as chart geometry (an axis position, never shown as a value). */
const geometryOf = (v: PublishedDecimal): number => exactGeometry(exact(v));

/** The term structure: ATM IV by expiry (chart), and forward, basis and ATM IV per expiry (table). */
export const TermStructure = memo(function TermStructure({
  store,
  list,
  expiries,
  chosen,
  now,
  folded = false,
}: {
  store: MarketStore;
  list: readonly Instrument[];
  expiries: readonly bigint[];
  chosen: bigint;
  now: bigint | null;
  /** The redraw signal, as the smile's. */
  marks: number;
  /** Only the header is drawn, as the smile beside it (QA N122). */
  folded?: boolean;
}) {
  useStoreKey(store, 'reference');
  const index = store.indexValue()?.value ?? null;
  const points = expiries.map((e) => {
    const f = store.strikeCentre(e);
    return {
      e,
      f,
      settled: store.settlement(e) !== null,
      iv: atmIv(store, chainRows(list, e), f, now),
    };
  });
  const days = (e: bigint) => {
    const d = now === null ? null : exactDiv(exactInt(e - now), exactInt(86_400_000_000_000n), 2);
    return d === null ? 0 : exactGeometry(d);
  };
  return (
    <section className={`${ui.panel} ${styles.term}`} aria-label="term structure">
      <h2 className={styles.panelTitle}>Term structure &amp; forwards</h2>
      {/* As tall as the panel lets it be (QA 55): the plot and its x axis are
          drawn in the space there is, never cut by the panel's edge. */}
      {!folded && (
        <>
          <div className={styles.termChart}>
            <XYChart
              label="ATM IV by days to expiry"
              x={points.map((p) => days(p.e))}
              height="fill"
              xSplits={points.map((p) => days(p.e))}
              xTicks={points.map((p) => ({
                x: days(p.e),
                label: now === null ? '—' : formatDaysTo(p.e, now),
                strong: p.e === chosen,
              }))}
              point={(() => {
                const c = points.find((p) => p.e === chosen);
                const v = c === undefined ? null : volPoints(c.iv);
                return c === undefined || v === null ? null : { x: days(c.e), y: v };
              })()}
              xLabel={formatDaysGeometry}
              ySpace={TERM_Y_SPACE}
              yLabel={(v, step) => `${formatAxis(v, step)}%`}
              series={[
                {
                  label: 'atm',
                  values: points.map((p) => volPoints(p.iv)),
                  stroke: 'var(--chart-vwap)',
                  points: true,
                },
              ]}
            />
          </div>
          {/* Scrolls on a short screen, with nothing to focus inside: the keys need it in the tab order. */}
          <div
            className={styles.termRows}
            tabIndex={0}
            role="group"
            aria-label="term structure rows"
          >
            <table className={styles.termTable}>
              <thead>
                <tr>
                  <th>Expiry</th>
                  <th>Forward</th>
                  <th>Basis</th>
                  <th>ATM IV</th>
                </tr>
              </thead>
              <tbody>
                {points.map((p) => (
                  <tr key={p.e.toString()} data-selected={p.e === chosen}>
                    <td className={ui.text}>{formatExpiryShort(p.e)}</td>
                    <td>
                      {p.settled && (
                        <>
                          <span className={styles.settledWord}>Settle</span>{' '}
                        </>
                      )}
                      {p.f === null ? '—' : showPublished(p.f, 2)}
                    </td>
                    <td aria-label={p.settled ? 'Not applicable after settlement' : undefined}>
                      {p.f === null || index === null || p.settled
                        ? '—'
                        : (() => {
                            const b = exactSub(exact(p.f), exact(index));
                            const t = showExact(b, 2);
                            return t.startsWith('-') ? t : `+${t}`;
                          })()}
                    </td>
                    <td>{formatPercentGeometry(p.iv, 1)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
    </section>
  );
});

/** The expiry shown: the one picked, else the selected option's, else the first listed. */
export function chainExpiry(
  store: MarketStore,
  selected: InstrumentId | null,
  picked: bigint | null,
  expiries: readonly bigint[],
): bigint | null {
  if (picked !== null && expiries.includes(picked)) return picked;
  const sel = selected === null ? undefined : store.instrument(selected);
  return sel?.kind === 'Option' ? sel.expiry : (expiries[0] ?? null);
}

/**
 * The watched ids: every strike of the expiry shown, whatever the strikes
 * filter (the smile and its 25Δ figures need them all, QA N121), and per expiry the ATM pair named in `atmKey`. */
function useWatchedIds(
  rows: readonly ChainRow[],
  list: readonly Instrument[],
  expiries: readonly bigint[],
  atmKey: string,
  compare: readonly ChainRow[],
): InstrumentId[] {
  return useMemo(() => {
    const out = new Set<InstrumentId>();
    // The compared expiry (XM8-16): its marks are watched while shown.
    for (const r of [...rows, ...compare]) {
      if (r.call) out.add(r.call.id);
      if (r.put) out.add(r.put.id);
    }
    const keys = atmKey.split('|');
    expiries.forEach((e, n) => {
      const a = chainRows(list, e).find((r) => r.strike === keys[n]);
      if (a?.call) out.add(a.call.id);
      if (a?.put) out.add(a.put.id);
    });
    return [...out].sort((a, b) => a - b);
  }, [rows, list, expiries, atmKey, compare]);
}

/** The chain rows of `expiry`, the same objects while the listing holds (each StrikeRow's memo holds). */
function useStableRows(
  cache: Map<string, ChainRow>,
  list: readonly Instrument[],
  expiry: bigint | null,
): ChainRow[] {
  return useMemo(
    () => (expiry === null ? [] : stableRows(cache, chainRows(list, expiry))),
    [cache, list, expiry],
  );
}

/**
 * The ATM row with the dead band of `atmWithBand`: the last ATM strike is
 * kept in state (adjusted during render, React's pattern for derived state).
 */
function useBandedAtm(
  strikes: readonly PublishedDecimal[],
  forward: PublishedDecimal | null,
): number {
  const [held, setHeld] = useState<PublishedDecimal | null>(null);
  const at = atmWithBand(strikes, forward, held);
  const strike = strikes[at] ?? null;
  if (strike !== held) setHeld(strike);
  return at;
}

/**
 * Brings the ATM row of the chain under `wrap` into view inside the
 * nearest element that scrolls vertically (the compact chain's rows, or
 * `wrap` itself), when it is not already whole in view under the sticky
 * header: as many rows above it as below, with a row's top just under the
 * header, so every row that fits shows whole. The page never scrolls.
 * Returns the scroller's new scrollTop, or null when nothing moved.
 */
export function scrollAtmIntoView(wrap: HTMLElement | null): number | null {
  const row = wrap?.querySelector<HTMLElement>('tr[data-atm="true"]');
  if (!row || !wrap) return null;
  let box: HTMLElement | null = wrap;
  while (box) {
    const y = getComputedStyle(box).overflowY;
    if ((y === 'auto' || y === 'scroll') && box.scrollHeight > box.clientHeight) break;
    box = box.parentElement;
  }
  if (!box) return null;
  const r = row.getBoundingClientRect();
  const b = box.getBoundingClientRect();
  const head = wrap.querySelector('thead')?.getBoundingClientRect().height ?? 0;
  if (r.top >= b.top + head && r.bottom <= b.bottom) return null;
  const fit = r.height > 0 ? Math.floor((b.height - head) / r.height) : 1;
  const above = Math.max(0, Math.floor((fit - 1) / 2));
  // The top lands on a strike row's edge `above` strikes over the ATM. Every
  // row is a strike row (the forward line is an overlay, QA 68); a shorter
  // row (none today) is not counted as a strike.
  let top = r.top;
  let n = 0;
  for (let e = row.previousElementSibling; e instanceof HTMLElement && n < above;) {
    const h = e.getBoundingClientRect();
    if (h.height >= r.height * 0.8) {
      top = h.top;
      n += 1;
    }
    e = e.previousElementSibling;
  }
  // Rows not laid out (or fewer above): a strike row's height each.
  box.scrollTop += top - (b.top + head) - (above - n) * r.height;
  return box.scrollTop;
}

/**
 * A chain wider than its panel opens on its prices, not on the calls'
 * greeks: scrolled sideways so the call's Bid, Mark and Ask and
 * the strike are the first columns seen, or both sides' prices centred on
 * the strike where they all fit. Returns the new scrollLeft, or null when
 * the whole table fits.
 */
export function scrollPricesIntoView(wrap: HTMLElement | null): number | null {
  if (wrap === null || wrap.scrollWidth <= wrap.clientWidth) return null;
  const head = (name: string) => wrap.querySelector(`thead th[aria-label="${name}"]`);
  const first = head('call bid')?.getBoundingClientRect();
  const last = head('put bid')?.getBoundingClientRect();
  if (first === undefined || last === undefined) return null;
  const start = first.left - wrap.getBoundingClientRect().left + wrap.scrollLeft;
  const spare = wrap.clientWidth - (last.right - first.left);
  wrap.scrollLeft = Math.max(0, Math.floor(start - Math.max(0, spare) / 2));
  return wrap.scrollLeft;
}

/**
 * {@link scrollPricesIntoView} when `of` changes (the expiry, the columns)
 * and as the panel or the table changes width, until the user scrolls or
 * touches the table.
 */
function usePricesInView(of: string): RefObject<HTMLDivElement | null> {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const wrap = ref.current;
    if (wrap === null) return;
    let byHand = false;
    const place = () => {
      if (byHand) return;
      scrollPricesIntoView(wrap);
      // Where the rows scroll in their own box (All strikes, QA N122), it
      // opens on the ATM; the page itself is never scrolled.
      if (wrap.scrollHeight > wrap.clientHeight) scrollAtmIntoView(wrap);
    };
    const hand = () => {
      byHand = true;
    };
    const kinds = ['wheel', 'touchstart', 'keydown', 'pointerdown'] as const;
    for (const k of kinds) wrap.addEventListener(k, hand, { passive: true });
    place();
    const ro = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(place);
    ro?.observe(wrap);
    if (wrap.firstElementChild !== null) ro?.observe(wrap.firstElementChild);
    return () => {
      for (const k of kinds) wrap.removeEventListener(k, hand);
      ro?.disconnect();
    };
  }, [of]);
  return ref;
}

/**
 * The chain beside an option on the Trade screen: the chain screen's
 * expiry strip, strike window and rows (bid, mark, ask; no greeks), with
 * the forward line, at the instrument's display precision.
 */
export function CompactChain({
  market,
  orders,
  expiry,
  selected,
  onSelect,
  onTrade,
}: {
  market: MarketClient;
  orders: OrdersClient;
  /** The selected option's expiry: the chain starts there. */
  expiry: bigint;
  selected: InstrumentId | null;
  onSelect: (id: InstrumentId) => void;
  onTrade: (id: InstrumentId, side: OrderSide, price: Ticks) => void;
}) {
  const store = market.store;
  // The forward label's detail id: the ATM strike cell is described by it (QA 74, 75).
  const detailId = useId();
  const version = useStoreKey(store, 'instruments');
  useStoreKey(store, 'reference');
  const now = useMinute(store);
  // eslint-disable-next-line react-hooks/exhaustive-deps -- `version` is the store's change signal
  const list = useMemo(() => store.instrumentList(), [store, version]);
  useStoreKey(store, 'connection');
  // Until the definitions are live, an empty list means "not in yet"; so
  // does no instrument at all, while a run starts (QA N76).
  const empty =
    store.definitionsState() === 'live' && list.length > 0
      ? 'No options listed in this run.'
      : 'Loading the instruments…';
  const expiries = useMemo(() => optionExpiries(list), [list]);
  const [picked, setPicked] = useState<bigint>(expiry);
  const chosen = expiries.includes(picked) ? picked : (expiries[0] ?? null);
  const [windowAt, setWindowAt] = useState(0);
  const settled = chosen !== null && store.settlement(chosen) !== null;
  const forward = chosen === null ? null : store.strikeCentre(chosen);
  useSettlement(market, chosen, now);
  const index = store.indexValue()?.value ?? null;
  const cache = useMemo(() => new Map<string, ChainRow>(), []);
  const rows = useStableRows(cache, list, chosen);
  const atm = useBandedAtm(
    rows.map((r) => r.strike),
    forward,
  );
  const w = WINDOWS[windowAt];
  const [from, to] = strikeWindow(rows.length, atm, w === undefined ? 6 : w.n);
  const shown = rows.slice(from, to);
  const fAfter = forwardAfter(
    shown.map((r) => r.strike),
    forward,
  );
  // The strike under the forward line (none when it is past the last shown).
  const underLine = shown[fAfter + 1]?.strike ?? null;
  const ids = useMemo(
    () => shown.flatMap((r) => [r.call?.id, r.put?.id]).filter((x) => x !== undefined),
    [shown],
  );
  useWatchSet(market, ids);
  const tableRef = useRef<HTMLDivElement>(null);
  // The ATM row is brought into view on load and on a new expiry or
  // window, then on a new ATM strike or a resize only while the user has
  // not scrolled the rows: a scroll by hand (or a click on a row far from
  // the ATM) is never undone. Selecting a row never scrolls.
  const userScrolled = useRef(false);
  const toAtm = useCallback(() => {
    if (!userScrolled.current) scrollAtmIntoView(tableRef.current);
  }, []);
  useEffect(() => {
    userScrolled.current = false;
  }, [chosen, windowAt]);
  useEffect(() => {
    const wrap = tableRef.current;
    if (!wrap) return;
    // The user's own input on the rows (a wheel, a touch, a key, the
    // scroll bar or a click), not a scroll event: the browser scrolls too
    // (its scroll anchoring as the rows update).
    const byHand = () => {
      userScrolled.current = true;
    };
    const kinds = ['wheel', 'touchstart', 'keydown', 'pointerdown'] as const;
    for (const k of kinds) wrap.addEventListener(k, byHand, { passive: true });
    return () => {
      for (const k of kinds) wrap.removeEventListener(k, byHand);
    };
  }, [chosen]);
  // After layout, so the rows' height is final.
  const shownCount = shown.length;
  useEffect(() => {
    if (atm < 0) return;
    const id = requestAnimationFrame(toAtm);
    return () => {
      cancelAnimationFrame(id);
    };
  }, [atm, shownCount, chosen, windowAt, toAtm]);
  // The panel resized (the window, or the column's split): the ATM row
  // back into view if the new height left it out.
  useEffect(() => {
    const wrap = tableRef.current;
    const panel = wrap?.closest('section')?.parentElement;
    if (!wrap || !panel || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(toAtm);
    ro.observe(panel);
    return () => {
      ro.disconnect();
    };
  }, [chosen, toAtm]);
  if (chosen === null) return <p className={ui.empty}>{empty}</p>;
  return (
    <section className={styles.compact} aria-label="option chain">
      <ExpiryStrip
        expiries={expiries}
        chosen={chosen}
        now={now}
        onChoose={setPicked}
        window={windowAt}
        onWindow={setWindowAt}
      />
      <div className={`${styles.tableWrap} ${styles.compactRows}`} ref={tableRef}>
        <table className={styles.table}>
          <caption className={styles.srOnly}>
            Calls on the left, strike in the middle, puts on the right; {formatExpiryShort(chosen)}{' '}
            expiry
          </caption>
          <thead>
            <tr>
              <th scope="col" aria-label="call bid">
                Bid
              </th>
              <th scope="col" aria-label="call mark">
                Mark
              </th>
              <th scope="col" aria-label="call ask">
                Ask
              </th>
              <th scope="col" className={styles.strikeHead} data-sticky="both" aria-label="Strike">
                Strike
                <ForwardTag
                  forward={fAfter < 0 ? null : forward}
                  settled={settled}
                  strike={shown[fAfter]?.strike ?? null}
                  index={index}
                  next={underLine}
                  detailId={detailId}
                />
              </th>
              <th scope="col" aria-label="put ask">
                Ask
              </th>
              <th scope="col" aria-label="put mark">
                Mark
              </th>
              <th scope="col" aria-label="put bid">
                Bid
              </th>
            </tr>
          </thead>
          <tbody>
            {shown.map((r, n) => (
              <StrikeRow
                key={r.strike}
                store={store}
                orders={orders}
                row={r}
                forward={forward}
                forwardBelow={n === fAfter}
                settled={settled}
                forwardIndex={n === fAfter ? index : null}
                nextStrike={n === fAfter ? underLine : null}
                forwardEdge={
                  fAfter < 0 ? null : n === fAfter ? 'bottom' : n === fAfter + 1 ? 'top' : null
                }
                forwardDetail={fAfter < 0 ? null : detailId}
                now={now}
                atm={from + n === atm}
                columns={NO_COLUMNS}
                selected={selected}
                onSelect={onSelect}
                onTrade={onTrade}
              />
            ))}
          </tbody>
        </table>
      </div>
      {shown.length === 0 && rows.length > 0 && (
        <p className={ui.empty}>{waitingText(chosen, now)}</p>
      )}
    </section>
  );
}

const NO_COLUMNS: readonly Column[] = [];

/** The whole screen. */
export function OptionsChain({
  market,
  orders,
  selected,
  onSelect,
  onTrade,
  ticket,
  picked,
  onPick,
}: {
  /** The expiry the user chose on the strip (the App keeps it, for the header too). */
  picked: bigint | null;
  onPick: (e: bigint) => void;
  market: MarketClient;
  orders: OrdersClient;
  selected: InstrumentId | null;
  onSelect: (id: InstrumentId) => void;
  onTrade: (id: InstrumentId, side: OrderSide, price: Ticks) => void;
  /** The ticket for the selected contract (the App's, prefilled). */
  ticket: ReactNode;
}) {
  const store = market.store;
  // The forward label's detail id: the ATM strike cell is described by it (QA 74, 75).
  const detailId = useId();
  const version = useStoreKey(store, 'instruments');
  useStoreKey(store, 'reference');
  const now = useMinute(store);
  // eslint-disable-next-line react-hooks/exhaustive-deps -- `version` is the store's change signal
  const list = useMemo(() => store.instrumentList(), [store, version]);
  useStoreKey(store, 'connection');
  // Until the definitions are live, an empty list means "not in yet"; so
  // does no instrument at all, while a run starts (QA N76).
  const empty =
    store.definitionsState() === 'live' && list.length > 0
      ? 'No options listed in this run.'
      : 'Loading the instruments…';
  const expiries = useMemo(() => optionExpiries(list), [list]);
  const sel = selected === null ? undefined : store.instrument(selected);
  const chosen = chainExpiry(store, selected, picked, expiries);
  // Kept across views and reloads (chainPrefs.ts).
  const [prefs, setPrefs] = useState(() => readChainPrefs(themeStorage()));
  const windowAt = Math.max(
    0,
    WINDOWS.findIndex((x) => x.id === prefs.window),
  );
  const columns = prefs.columns;
  const keep = (next: ChainPrefs) => {
    setPrefs(next);
    writeChainPrefs(themeStorage(), next);
  };
  const setWindowAt = (w: number) => {
    keep({ ...prefs, window: WINDOWS[w]?.id ?? 'atm6' });
  };
  const [contractOpen, setContractOpen] = useState(true);
  const settled = chosen !== null && store.settlement(chosen) !== null;
  const forward = chosen === null ? null : store.strikeCentre(chosen);
  useSettlement(market, chosen, now);
  const tableRef = usePricesInView(
    `${String(chosen)} ${columns.join(' ')} ${String(windowAt)} ${String(forward !== null)}`,
  );
  const index = store.indexValue()?.value ?? null;
  const cache = useMemo(() => new Map<string, ChainRow>(), []);
  // The same row objects while the listing holds, so each StrikeRow's memo holds.
  const rows = useStableRows(cache, list, chosen);
  // Another expiry on the smile's axes (XM8-16), cleared when it is the chosen one.
  const [compareWith, setCompare] = useState<bigint | null>(null);
  // Cleared when it is the chosen expiry, or no longer listed.
  const compare =
    compareWith === chosen || compareWith === null || !expiries.includes(compareWith)
      ? null
      : compareWith;
  const compareRows = useMemo(
    () => (compare === null ? [] : chainRows(list, compare)),
    [list, compare],
  );
  const stacked = useStackedChain();
  // Too low for the rows and the charts: the charts fold to their headers
  // until asked for (QA N122).
  const [low, setLow] = useState(false);
  const [chartsOpen, setChartsOpen] = useState(false);
  const watchHeight = useCallback((el: HTMLDivElement | null) => {
    if (el === null || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(() => {
      setLow(el.clientHeight > 0 && el.clientHeight < CHARTS_FIT);
    });
    ro.observe(el);
    return () => {
      ro.disconnect();
    };
  }, []);
  const foldable = low && !stacked;
  const folded = foldable && !chartsOpen;
  const setFolded = useCallback((f: boolean) => {
    setChartsOpen(!f);
  }, []);
  const tap = useCoarsePointer();
  const [pressed, setPressed] = useState<ChainPick | null>(null);
  const ticketSeen = useCallback(() => {
    setPressed(null);
  }, []);
  const prefill = useCallback(
    (id: InstrumentId, side: OrderSide, price: Ticks) => {
      setPressed({ side, price });
      onTrade(id, side, price);
    },
    [onTrade],
  );
  const choose = useCallback(
    (id: InstrumentId) => {
      setContractOpen(true);
      setPressed(null);
      onSelect(id);
    },
    [onSelect, setContractOpen],
  );
  const strikes = rows.map((r) => r.strike);
  const atm = useBandedAtm(strikes, forward);
  // "All strikes" is n = null: strikeWindow shows every row then.
  const w = WINDOWS[windowAt];
  const [from, to] = strikeWindow(rows.length, atm, w === undefined ? 6 : w.n);
  // The same array while the window holds: the smile's memo compares it.
  const shown = useMemo(() => rows.slice(from, to), [rows, from, to]);
  const fAfter = forwardAfter(
    shown.map((r) => r.strike),
    forward,
  );
  // The strike under the forward line (none when it is past the last shown).
  const underLine = shown[fAfter + 1]?.strike ?? null;
  // Watched: the expiry's strikes, and each expiry's ATM call and put at
  // that expiry's own forward (term structure). `atmKey` names those ATM
  // strikes, so the set changes when a forward moves the ATM, not on every mark.
  const atmRows = expiries.map((e) => {
    const er = chainRows(list, e);
    return er[
      atmIndex(
        er.map((r) => r.strike),
        store.strikeCentre(e),
      )
    ];
  });
  const atmKey = atmRows.map((r) => (r === undefined ? '-' : r.strike)).join('|');
  const ids = useWatchedIds(rows, list, expiries, atmKey, compareRows);
  useWatchSet(market, ids);
  // The smile and the term structure follow the watched marks at most once
  // a second (each redraw solves IV per strike), not on every release.
  const marks = useMarksTick(store, ids, 1_000);

  if (chosen === null) {
    return (
      <main className={styles.screen} aria-label="options chain">
        <h1 className={ui.srOnly}>Options chain</h1>
        <p className={ui.empty}>{empty}</p>
      </main>
    );
  }
  const contract = sel?.kind === 'Option' && contractOpen ? sel : undefined;
  const hasTicket = ticket !== null && ticket !== undefined && ticket !== false;
  return (
    <main className={styles.screen} aria-label="options chain">
      <div className={styles.mainColumn} ref={watchHeight}>
        <h1 className={ui.srOnly}>Options chain</h1>
        <section className={`${ui.panel} ${styles.chain}`} aria-labelledby="chain-table-title">
          <h2 id="chain-table-title" className={ui.srOnly}>
            Chain
          </h2>
          <ExpiryStrip
            expiries={expiries}
            chosen={chosen}
            now={now}
            onChoose={onPick}
            window={windowAt}
            onWindow={setWindowAt}
          />
          <div className={styles.toggles}>
            <span className={styles.sideLabel}>
              <span className={styles.calls}>Calls</span>
              <span className={styles.caption}>
                Underlying {rows[0]?.call?.underlying ?? 'XYZ'} · settles{' '}
                {rows[0]?.call?.quote ?? 'USDC'}
              </span>
            </span>
            <span className={ui.spacer} />
            <span className={styles.caption}>Columns</span>
            {COLUMNS.map((c) => (
              <label key={c.id} className={ui.checkbox}>
                <input
                  type="checkbox"
                  checked={columns.includes(c.id)}
                  onChange={(e) => {
                    keep({
                      ...prefs,
                      columns: e.target.checked
                        ? COLUMNS.map((x) => x.id).filter((x) => x === c.id || columns.includes(x))
                        : columns.filter((x) => x !== c.id),
                    });
                  }}
                />
                {c.label}
              </label>
            ))}
            <span
              className={`${ui.badge} ${styles.derivedBadge}`}
              title="IV and greeks are derived in the client (Black-76 on the mark of each strike's out of the money option; in italic, at the smile IV of the strike where the mark has none); open interest comes from the feed"
            >
              Greeks · IV: derived
            </span>
            <span className={ui.spacer} />
            <span className={styles.puts}>Puts</span>
          </div>
          <div className={`${styles.tableWrap} ${styles.wideRows}`} ref={tableRef}>
            <table className={styles.table}>
              <caption className={styles.srOnly}>
                Calls on the left, strike in the middle, puts on the right;{' '}
                {formatExpiryShort(chosen)} expiry
              </caption>
              <thead>
                {/* A phone's: each header names its side to screen readers already. */}
                <tr className={styles.sideRow} aria-hidden="true">
                  <th colSpan={columns.length + 3}>Calls</th>
                  <th className={styles.strikeHead} data-sticky="both" />
                  <th colSpan={columns.length + 3}>Puts</th>
                </tr>
                <tr>
                  {edgeOrder(columns).map((c) => (
                    <th key={`c${c}`} scope="col" aria-label={`call ${c}`}>
                      {c === 'position' ? 'Pos' : c}
                    </th>
                  ))}
                  <th scope="col" aria-label="call bid">
                    Bid
                  </th>
                  <th scope="col" aria-label="call mark">
                    Mark
                  </th>
                  <th scope="col" aria-label="call ask">
                    Ask
                  </th>
                  <th
                    scope="col"
                    className={styles.strikeHead}
                    data-sticky="both"
                    aria-label="Strike"
                  >
                    Strike
                    <ForwardTag
                      forward={fAfter < 0 ? null : forward}
                      settled={settled}
                      strike={shown[fAfter]?.strike ?? null}
                      index={index}
                      next={underLine}
                      detailId={detailId}
                    />
                  </th>
                  <th scope="col" aria-label="put ask">
                    Ask
                  </th>
                  <th scope="col" aria-label="put mark">
                    Mark
                  </th>
                  <th scope="col" aria-label="put bid">
                    Bid
                  </th>
                  {[...edgeOrder(columns)].reverse().map((c) => (
                    <th key={`p${c}`} scope="col" aria-label={`put ${c}`}>
                      {c === 'position' ? 'Pos' : c}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {shown.map((r, n) => (
                  <StrikeRow
                    key={r.strike}
                    store={store}
                    orders={orders}
                    row={r}
                    forward={forward}
                    forwardBelow={n === fAfter}
                    settled={settled}
                    forwardIndex={n === fAfter ? index : null}
                    nextStrike={n === fAfter ? underLine : null}
                    forwardEdge={
                      fAfter < 0 ? null : n === fAfter ? 'bottom' : n === fAfter + 1 ? 'top' : null
                    }
                    forwardDetail={fAfter < 0 ? null : detailId}
                    now={now}
                    atm={from + n === atm}
                    columns={columns}
                    selected={selected}
                    onSelect={choose}
                    onTrade={prefill}
                  />
                ))}
              </tbody>
            </table>
          </div>
          {shown.length === 0 && rows.length > 0 && (
            <p className={ui.empty}>{waitingText(chosen, now)}</p>
          )}
          <div className={styles.legendRow}>
            <span>
              <span className={styles.swatch} data-kind="itm" />
              In the money (vs {settled ? 'settlement' : 'forward'})
            </span>
            <span>
              <span className={styles.swatch} data-kind="atm" />
              At the money strike
            </span>
            <span>
              <span className={styles.swatch} data-kind="selected" />
              Selected contract
            </span>
            <span className={styles.caption}>
              {tap ? 'Tap' : 'Click'} Bid to sell, Ask to buy · double {tap ? 'tap' : 'click'} opens
              the ticket prefilled
            </span>
          </div>
        </section>
        <div className={styles.lower} data-folded={folded}>
          <Smile
            store={store}
            rows={shown}
            all={rows}
            forward={forward}
            now={now}
            expiry={chosen}
            selected={selected}
            marks={marks}
            expiries={expiries}
            compare={compare}
            compareRows={compareRows}
            onCompare={setCompare}
            folded={folded}
            onFold={foldable ? setFolded : null}
          />
          <TermStructure
            store={store}
            list={list}
            expiries={expiries}
            chosen={chosen}
            now={now}
            marks={marks}
            folded={folded}
          />
        </div>
      </div>
      {contract !== undefined && (
        <div className={styles.contractColumn}>
          <ContractPanel
            store={store}
            i={contract}
            forward={store.forward(contract.expiry)?.value ?? null}
            now={now}
            onClose={() => {
              setContractOpen(false);
              // The × goes with the panel: focus back to the contract's mark,
              // the control that opened it.
              const id = contract.id;
              requestAnimationFrame(() => {
                // Another expiry is shown: its row is not there, the expiry is (QA N110).
                (
                  document.querySelector<HTMLElement>(`[data-mark-of="${String(id)}"]`) ??
                  document.querySelector<HTMLElement>(
                    '[role="group"][aria-label="expiry"] [aria-pressed="true"]',
                  )
                )?.focus();
              });
            }}
            onTrade={onTrade}
          />
          {ticket}
        </div>
      )}
      {stacked && contract !== undefined && hasTicket && (
        <ChainTicketBar
          store={store}
          instrument={contract}
          ticketId="chain-ticket"
          picked={pressed}
          onSeen={ticketSeen}
        />
      )}
    </main>
  );
}

/** Asks for the settlement price of a past expiry the stream did not give (QA N158). */
function useSettlement(market: MarketClient, expiry: bigint | null, now: bigint | null): void {
  const missing =
    expiry !== null && now !== null && expiry <= now && market.store.settlement(expiry) === null;
  useEffect(() => {
    if (missing) market.readSettlement(expiry);
  }, [market, expiry, missing]);
}

/** Why no strike is shown yet: a past expiry waits for the price it settled at. */
const waitingText = (expiry: bigint | null, now: bigint | null): string =>
  expiry !== null && now !== null && expiry <= now
    ? 'Waiting for the settlement price to place the strikes.'
    : 'Waiting for the forward to place the strikes.';

/** What the forward line between two strikes says: the index, and the strike under the line. */
export interface ForwardLine {
  readonly index: PublishedDecimal | null;
  /** The next strike shown (the line is between it and the row's), or null after the last. */
  readonly next: PublishedDecimal | null;
}

/**
 * What the forward line's label says: on the line only "F" and the
 * forward (QA 71: with the index it was 152 px wide and covered the calls'
 * asks); the index and the strikes around the line are in the strike
 * cell's tooltip and the label's accessible name.
 */
export function forwardLabel(
  forward: PublishedDecimal,
  strike: PublishedDecimal,
  line: ForwardLine,
  /** The expiry has settled: the figure is its settlement price. */
  settled = false,
): { text: string; aria: string; title: string } {
  const f = showPublished(forward, 2);
  const index = line.index === null ? null : showPublished(line.index, 2);
  const k = showPublished(strike, decimalsOf(strike));
  const where =
    line.next === null
      ? `above strike ${k}`
      : `between strikes ${k} and ${showPublished(line.next, decimalsOf(line.next))}`;
  if (settled)
    return {
      text: `Settle ${f}`,
      aria: `settlement price ${f}, ${where}`,
      title: `Settlement price ${f}: the line ${where}`,
    };
  return {
    text: `F ${f}`,
    aria: `forward ${f}${index === null ? '' : `, index ${index}`}, ${where}`,
    title: `Forward ${f}${index === null ? '' : ` · index ${index}`}: the line ${where}`,
  };
}

/**
 * The forward, under "Strike" in the table's header: the line between the
 * rows says where it falls, and carries no text (it covered figures). Its
 * line is kept when there is no forward, so the rows never move.
 */
const ForwardTag = memo(function ForwardTag({
  forward,
  settled,
  strike,
  index,
  next,
  detailId,
}: {
  forward: PublishedDecimal | null;
  settled: boolean;
  /** The last strike shown before the line, or null with no line. */
  strike: PublishedDecimal | null;
  index: PublishedDecimal | null;
  /** The strike under the line, or null after the last. */
  next: PublishedDecimal | null;
  /** The id of the hidden detail: the ATM strike cell is described by it. */
  detailId: string;
}) {
  if (forward === null || strike === null)
    return <span className={styles.forwardTag} aria-hidden="true" />;
  const l = forwardLabel(forward, strike, { index, next }, settled);
  return (
    <span
      className={styles.forwardTag}
      role="note"
      aria-label={l.aria}
      title={l.title}
      data-testid="forward-line"
    >
      <span className={styles.forwardText} aria-hidden="true">
        {settled ? (
          <>
            <span className={styles.settledWord}>Settle</span> {showPublished(forward, 2)}
          </>
        ) : (
          l.text
        )}
      </span>
      {/* The node the ATM strike cell is described by, index included (QA 75).
          Hidden from the reading order, where the label's name says the same. */}
      <span className={styles.srOnly} id={detailId} aria-hidden="true">
        {l.aria}
      </span>
    </span>
  );
});
