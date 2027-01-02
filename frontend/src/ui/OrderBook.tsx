// The order book panel of the trading screen (XM8-02): the ladder with
// depth bars and grouping by tick, the spread and the mid, the bid and ask
// imbalance, and the cumulative depth chart.

import { useId, lazy, memo, Suspense, useState, useSyncExternalStore, type ReactNode } from 'react';
import type { OrdersClient } from '../client/orders';
import { bidShare, cumulative, groupLevels, spreadOf } from '../store/book';
import type { MarketStore } from '../store/market';
import {
  decimalsOf,
  exactDiv,
  exactInt,
  formatExact,
  ratioOf,
  formatPrice,
  priceExact,
  type PublishedDecimal,
  type Ticks,
  showPrice,
  showPublished,
  showExact,
  formatPublished,
  priceDecimals,
  showQuantity,
  showUnderlyingSize,
  type Lots,
} from '../units';
import { contractHint } from './contract';
import type { InstrumentId } from '../wire/messages';
import type { Instrument } from '../store/market';
import { useStoreKey } from './hooks';
import { underlyingStep } from './contract';
import { Ladder, LADDER_DEPTH } from './Ladder';
import { StaleBadge } from './RunStates';
import { StreamBadge } from './StreamBadge';
import { readBookPrefs, writeBookPrefs, type BarMode } from './bookPrefs';
import { themeStorage, useThemeName } from './theme';
import { onTabKeys, tabProps } from './tabs';
import styles from './Book.module.css';
import { browserReloadEnv, importPart, StalePart, takeReloadView } from './staleBuild';
import ui from './ui.module.css';

/** The Depth tab, kept across the reload its chunk may cause (QA 30a). */
export const DEPTH_VIEW = 'book:depth';

const DepthChart = lazy(() =>
  importPart(() => import('./chart/DepthChart')).then((m) => ({
    default: m.DepthChart,
  })),
);

/** Grouping choices, in ticks. */
export const GROUPS = [1n, 2n, 5n, 10n, 50n, 100n] as const;

/** The grouping select's options: each step as a price, or in ticks without an instrument. */
export function groupLabels(tick: Instrument['tick'] | undefined): readonly string[] {
  return GROUPS.map((g) =>
    tick === undefined ? `${g.toString()} ticks` : formatPrice(g as Ticks, tick),
  );
}

/**
 * The select's width: its longest option in `ch` (digits are 1 ch wide in
 * the mono numerals) plus the padding and the arrow, so `0.01` never reads
 * `0.0`.
 */
export function groupWidth(labels: readonly string[]): string {
  const n = labels.reduce((m, l) => Math.max(m, l.length), 1);
  return `calc(${String(n)}ch + 30px)`;
}

/** Spread, mid and the last trade between the two sides. */
/**
 * The contract panel's middle row (the chain frame): "Spread 1.00 · 2
 * ticks" and "Mid 50.50" on one line, no last price or mark.
 */
export function MiniMiddle({ store, id }: { store: MarketStore; id: InstrumentId }) {
  useStoreKey(store, `book:${id}`);
  const i = store.instrument(id);
  const top = store.heldTop(id);
  if (i === undefined || top === null) return null;
  const s = spreadOf(top.bid ?? undefined, top.ask ?? undefined);
  const mid =
    s === null
      ? null
      : exactDiv(priceExact(s.midTwice, i.tick), exactInt(2n), priceDecimals(i.tick));
  return (
    <div role="group" className={styles.miniMiddle} aria-label="spread and mid">
      <span className={ui.num}>
        <span className={ui.muted}>Spread</span> {s === null ? '—' : showPrice(s.spread, i.tick)}
        {s === null ? '' : ` · ${s.spread.toString()} tick${s.spread === 1n ? '' : 's'}`}
      </span>
      <span className={`${ui.num} ${ui.muted}`}>
        Mid {mid === null ? '—' : showExact(mid, mid.scale)}
      </span>
    </div>
  );
}

export function Middle({ store, id }: { store: MarketStore; id: InstrumentId }) {
  useStoreKey(store, `book:${id}`);
  useStoreKey(store, `trades:${id}`);
  useStoreKey(store, `mark:${id}`);
  const i = store.instrument(id);
  const top = store.heldTop(id);
  if (i === undefined || top === null) return null;
  const s = spreadOf(top.bid ?? undefined, top.ask ?? undefined);
  const last = store.trades(id)[0];
  const mark = store.mark(id);
  const mid =
    s === null
      ? null
      : exactDiv(priceExact(s.midTwice, i.tick), exactInt(2n), decimalsOf(i.tick) + 1);
  const bps = s === null || s.midTwice === 0n ? null : ratioOf(s.spread, s.midTwice, 20_000n, 1);
  return (
    <div role="group" className={styles.middle} aria-label="spread and mid">
      <span className={`${ui.num} ${styles.lastPrice}`}>
        {last ? showPrice(last.price, i.tick) : '—'}
      </span>
      <span className={styles.middleCol}>
        <span className={ui.num}>
          <span className={ui.muted}>Mark</span>{' '}
          {mark === null ? (
            '—'
          ) : (
            <span title={formatPublished(mark)}>{showPublished(mark, priceDecimals(i.tick))}</span>
          )}
        </span>
        <span className={ui.num}>
          <span className={ui.muted}>Mid</span> {mid === null ? '—' : showExact(mid, mid.scale)}
        </span>
      </span>
      <span className={`${styles.middleCol} ${styles.right}`}>
        <span className={ui.num}>
          <span className={ui.muted}>Spread</span> {s === null ? '—' : showPrice(s.spread, i.tick)}
        </span>
        <span className={`${ui.num} ${ui.muted}`}>
          {s === null
            ? ''
            : `${s.spread.toString()} ticks · ${bps === null ? '—' : formatExact(bps)} bps`}
        </span>
      </span>
    </div>
  );
}

/** A depth axis end: memoised, so a delta inside the book does not format it again. */
const AxisPrice = memo(function AxisPrice({
  price,
  tick,
}: {
  price: Ticks | undefined;
  tick: PublishedDecimal;
}) {
  return <span>{price === undefined ? '' : showPrice(price, tick)}</span>;
});

/** Bid share of the shown levels and the cumulative depth chart. */
function DepthFooter({
  store,
  id,
  group,
  large = false,
  chart = true,
  show = 'both',
}: {
  store: MarketStore;
  id: InstrumentId;
  group: bigint;
  /** The side toggles: the chart draws only the sides shown. */
  show?: 'both' | 'bids' | 'asks';
  /** Under the book: the depth strip too, not only the imbalance row. */
  chart?: boolean;
  /** The Depth tab: the chart fills the panel, without the imbalance row. */
  large?: boolean;
}) {
  const version = useStoreKey(store, `book:${id}`);
  const i = store.instrument(id);
  const book = store.heldBook(id);
  const theme = useThemeName();
  if (i === undefined || book === undefined) return null;
  const bids = groupLevels(book.bids, 'bid', group, LADDER_DEPTH * 2);
  const asks = groupLevels(book.asks, 'ask', group, LADDER_DEPTH * 2);
  const share = bidShare(bids, asks);
  const shownBids = show === 'asks' ? [] : cumulative(bids);
  const shownAsks = show === 'bids' ? [] : cumulative(asks);
  // The sizes in the underlying (a contract's size times the lots), as the ladder's heads.
  const sizeOf = (q: Lots) =>
    contractHint(i) === null
      ? showQuantity(q, i.lot)
      : showUnderlyingSize(q, i.lot, i.contractSize);
  const unit = i.underlying ?? '';
  const depthTitle = unit === '' ? 'Cumulative depth' : `Cumulative depth · ${unit}`;
  return (
    <>
      {share !== null && !large && (
        <div role="group" className={styles.imbalance} aria-label="bid and ask imbalance">
          <span className={`${ui.num} ${ui.buy}`}>B {share.toString()}%</span>
          <span
            className={styles.imbalanceBar}
            style={{ ['--b' as string]: `${share.toString()}%` }}
          />
          <span className={`${ui.num} ${ui.sell}`}>{(100n - share).toString()}% S</span>
        </div>
      )}
      {chart && (
        <div className={large ? `${styles.depth} ${styles.depthLarge}` : styles.depth}>
          {large ? (
            // The Depth tab: the title with the sizes' unit, and each
            // side's visible total.
            <div className={styles.depthHead}>
              <span className={`${ui.caption} ${styles.depthTitle}`}>{depthTitle}</span>
              <span className={`${ui.num} ${styles.depthLegend}`} data-testid="depth-legend">
                {shownBids.length > 0 && (
                  <span className={styles.legendBid}>
                    Bids {sizeOf(shownBids.at(-1)?.qty ?? (0n as Lots))}
                  </span>
                )}
                {shownAsks.length > 0 && (
                  <span className={styles.legendAsk}>
                    Asks {sizeOf(shownAsks.at(-1)?.qty ?? (0n as Lots))}
                  </span>
                )}
              </span>
            </div>
          ) : (
            <span className={`${ui.caption} ${ui.muted} ${styles.depthLabel}`}>{depthTitle}</span>
          )}
          <StalePart
            key={large ? 'tab' : 'strip'}
            what="The depth chart"
            view={DEPTH_VIEW}
            {...(large ? {} : { brief: 'Not loaded: the Depth tab says why' })}
          >
            <Suspense fallback={null}>
              <DepthChart
                key={theme}
                bids={shownBids}
                asks={shownAsks}
                tick={i.tick}
                lot={underlyingStep(i)}
                version={version}
                detail={large}
                contractSize={i.contractSize}
                unit={i.underlying ?? ''}
              />
            </Suspense>
          </StalePart>
          {/* The Depth tab's chart has its own price axis. */}
          {!large && (
            <span
              className={`${ui.num} ${ui.muted} ${styles.depthAxis}`}
              data-testid="depth-price-range"
            >
              <AxisPrice
                price={show === 'asks' ? asks[0]?.price : bids.at(-1)?.price}
                tick={i.tick}
              />
              <AxisPrice
                price={show === 'bids' ? bids[0]?.price : asks.at(-1)?.price}
                tick={i.tick}
              />
            </span>
          )}
        </div>
      )}
    </>
  );
}

/** Your resting orders' prices on `id`, per book side (the ladder's dots). */
function useOwnPrices(
  orders: OrdersClient | undefined,
  id: InstrumentId,
): { bid: readonly Ticks[]; ask: readonly Ticks[] } | undefined {
  useSyncExternalStore(
    (l) => orders?.account.subscribe('orders', l) ?? (() => undefined),
    () => orders?.account.version('orders') ?? 0,
  );
  if (orders === undefined) return undefined;
  const bid: Ticks[] = [];
  const ask: Ticks[] = [];
  for (const o of orders.account.openOrders()) {
    if (o.instrument !== id) continue;
    if (o.side === 'buy') bid.push(o.price);
    else if (o.side === 'sell') ask.push(o.price);
  }
  return { bid, ask };
}

export function OrderBook({
  store,
  id,
  onPick,
  orders,
  trades,
}: {
  store: MarketStore;
  id: InstrumentId;
  onPick?: (price: Ticks) => void;
  /** With a trading account: dots on the levels of your resting orders. */
  orders?: OrdersClient;
  /** The trade tape as a third tab (the compact layout), or none. */
  trades?: ReactNode;
}) {
  const own = useOwnPrices(orders, id);
  useStoreKey(store, `instrument:${id}`);
  useStoreKey(store, `state:${id}`);
  useStoreKey(store, 'connection');
  const [group, setGroup] = useState<bigint>(1n);
  const [show, setShow] = useState<'both' | 'bids' | 'asks'>('both');
  // What the bars measure: a display preference, kept across reloads.
  const [bars, setBars] = useState<BarMode>(() => readBookPrefs(themeStorage()).bars);
  const pickBars = (b: BarMode) => {
    setBars(b);
    writeBookPrefs(themeStorage(), { bars: b });
  };
  const [tab, setTab] = useState<'book' | 'trades' | 'depth'>(() =>
    takeReloadView(DEPTH_VIEW, browserReloadEnv()) ? 'depth' : 'book',
  );
  const tabs =
    trades === undefined ? (['book', 'depth'] as const) : (['book', 'trades', 'depth'] as const);
  const shown = trades === undefined && tab === 'trades' ? 'book' : tab;
  const stale = store.bookStale(id);
  const panel = useId();
  const i = store.instrument(id);
  const view = (v: typeof show, label: string, rows: readonly ('ask' | 'bid' | null)[]) => (
    <button
      type="button"
      className={`${styles.viewToggle} ${v === 'both' ? styles.viewFirst : ''}`}
      aria-pressed={show === v}
      aria-label={label}
      title={label.charAt(0).toUpperCase() + label.slice(1)}
      onClick={() => {
        setShow(v);
      }}
    >
      {rows.map((c, k) => (
        <span key={k} data-side={c ?? undefined} />
      ))}
    </button>
  );
  return (
    <section className={`${ui.panel} ${styles.panel}`} aria-label="order book">
      <div className={ui.tabs}>
        <span
          role="tablist"
          aria-label="book view"
          className={styles.bookTabs}
          onKeyDown={onTabKeys}
        >
          {tabs.map((t) => (
            <button
              key={t}
              type="button"
              className={ui.tab}
              {...tabProps(shown === t, panel)}
              onClick={() => {
                setTab(t);
              }}
            >
              {t === 'book' ? 'Book' : t === 'trades' ? 'Trades' : 'Depth'}
            </button>
          ))}
        </span>
        <StreamBadge state={store.instrumentState(id)} compact />
        <span className={ui.spacer} />
        <StaleBadge store={store} compact />
        {/* The trades have no sides to show nor levels to group (QA N106). */}
        {shown !== 'trades' && (
          <span className={styles.bookTools}>
            {/* Told apart by shape, not by colour alone (QA D28): the bars are
                where that side stands in the ladder. */}
            {view('both', 'show both sides', ['ask', 'ask', null, 'bid', 'bid'])}
            {view('bids', 'show bids', [null, null, null, 'bid', 'bid'])}
            {view('asks', 'show asks', ['ask', 'ask', null, null, null])}
            <select
              className={`${ui.select} ${styles.group}`}
              style={{ width: groupWidth(groupLabels(i?.tick)) }}
              aria-label="grouping"
              value={group.toString()}
              onChange={(e) => {
                setGroup(GROUPS[e.target.selectedIndex] ?? 1n);
              }}
            >
              {groupLabels(i?.tick).map((l, k) => (
                <option key={l} value={(GROUPS[k] ?? 1n).toString()}>
                  {l}
                </option>
              ))}
            </select>
          </span>
        )}
      </div>
      <div
        id={panel}
        role="tabpanel"
        aria-label={`book view: ${shown}`}
        className={styles.tabPanel}
      >
        {shown === 'trades' ? (
          trades
        ) : shown === 'book' ? (
          <>
            <div className={styles.scroll} data-stale={stale}>
              <Ladder
                store={store}
                id={id}
                group={group}
                show={show}
                {...(onPick === undefined || stale ? {} : { onPick })}
                {...(own === undefined ? {} : { own })}
                middle={<Middle store={store} id={id} />}
                bars={bars}
                onBars={pickBars}
                fit
              />
            </div>
            {/* With a Trades tab (compact) the depth strip goes: the Depth tab has it. */}
            <DepthFooter
              store={store}
              id={id}
              group={group}
              chart={trades === undefined}
              show={show}
            />
          </>
        ) : (
          <DepthFooter store={store} id={id} group={group} large show={show} />
        )}
      </div>
    </section>
  );
}
