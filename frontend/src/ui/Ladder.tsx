import { memo, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { groupLevels, type BookLevel } from '../store/book';
import { contractHint } from './contract';
import type { MarketStore } from '../store/market';
import {
  lotsNineTenths,
  percentOfMax,
  showPrice,
  showQuantity,
  ticksFromText,
  type Lots,
  type PublishedDecimal,
  type Ticks,
} from '../units';
import type { InstrumentId, Side } from '../wire/messages';
import type { BarMode } from './bookPrefs';
import { useStoreKey } from './hooks';
import { StreamBadge } from './StreamBadge';
import styles from './Book.module.css';
import ui from './ui.module.css';

/** Levels shown per side (the book is held at full depth, gateway.md 13.2). */
export const LADDER_DEPTH = 20;

/**
 * The widest bar, in percent of the row: the scale's reference level draws
 * this wide, so a bar never reaches the price column and a book of equal
 * levels does not read as one solid block.
 */
export const BAR_MAX_PERCENT = 70n;

/** How long the bars' scale holds a larger level that left the view, before it steps down. */
export const BAR_SCALE_STEP_MS = 2_000;

/** The bars' reference and when it last moved (ms, on the clock it was given). */
export interface HeldScale {
  readonly lots: Lots;
  readonly at: number;
}

/**
 * The bars' reference: the largest value shown (a level's size, or the
 * deepest running total), held when that level shrinks or leaves the view
 * and let down a tenth every `BAR_SCALE_STEP_MS` towards the largest shown.
 * Against the largest visible level alone, every delta to it rescaled every
 * bar and a book of equal levels was all full bars; a held reference keeps
 * the widths steady between deltas. It is never below the largest shown, so
 * no bar is wider than `BAR_MAX_PERCENT`.
 */
export function holdScale(prev: HeldScale | null, largest: Lots, now: number): HeldScale {
  if (prev === null || largest >= prev.lots) return { lots: largest, at: now };
  let lots = prev.lots;
  let at = prev.at;
  while (now - at >= BAR_SCALE_STEP_MS && lots > largest) {
    lots = lotsNineTenths(lots);
    at += BAR_SCALE_STEP_MS;
  }
  if (lots <= largest) return { lots: largest, at: now };
  return lots === prev.lots ? prev : { lots, at };
}

/** A bar's CSS width: `value / reference` of `BAR_MAX_PERCENT`, whole percent. */
export function barWidth(value: Lots, reference: Lots): string {
  return percentOfMax(value, reference, BAR_MAX_PERCENT);
}

/**
 * One ladder's held scale, reset when what it measures changes (another
 * instrument, grouping, sides or bar mode). An object kept for the
 * component's life: reading it twice in one render gives the same reference.
 */
class BarScale {
  private key = '';
  private held: HeldScale | null = null;

  constructor(private readonly now: () => number) {}

  reference(key: string, largest: Lots): Lots {
    if (key !== this.key) {
      this.key = key;
      this.held = null;
    }
    this.held = holdScale(this.held, largest, this.now());
    return this.held.lots;
  }
}

interface RowProps {
  readonly level: BookLevel;
  readonly side: Side;
  readonly tick: PublishedDecimal;
  readonly lot: PublishedDecimal;
  /** The level's bar: its size, or its running total, against the bars' scale (`0%` to `70%`). */
  readonly width: string;
  /** The running total from the best level to this one. */
  readonly total: Lots;
  /** One of your resting orders is at this price. */
  readonly own: boolean;
  readonly onPick?: ((price: Ticks) => void) | undefined;
}

/**
 * One price level. The book replaces a level's object only when that level
 * changes (`Book.set`), and a memoised row re-renders only when one of its
 * props does: its level, its running total, or the bar scale. So a level
 * change re-renders its row and the visible rows behind it on its side (at
 * most `LADDER_DEPTH`, 20, or 40 when one side is shown), and a change of
 * the largest visible level re-renders every visible row (at most 40).
 * ADR 0015 states this bound; test/render-count.test.tsx holds it.
 */
export const LadderRow = memo(function LadderRow({
  level,
  side,
  tick,
  lot,
  width,
  total,
  own,
  onPick,
}: RowProps) {
  const price = showPrice(level.price, tick);
  return (
    <tr
      className={side === 'bid' ? styles.bid : styles.ask}
      style={{ ['--w' as string]: width }}
      data-own={own}
    >
      <td className={styles.price}>
        {own && (
          <span
            role="img"
            className={styles.own}
            title="Your resting order"
            aria-label="your order"
          />
        )}
        {onPick === undefined ? (
          price
        ) : (
          // A button, so the keyboard can pick a level too.
          <button
            type="button"
            className={styles.pick}
            aria-label={`${side} ${price}: use this price`}
            data-level={`${side} ${level.price.toString()}`}
            onClick={() => {
              onPick(level.price);
            }}
          >
            {price}
          </button>
        )}
      </td>
      <td>{showQuantity(level.qty, lot)}</td>
      <td className={styles.total}>{showQuantity(total, lot)}</td>
    </tr>
  );
});

export interface LadderProps {
  readonly store: MarketStore;
  readonly id: InstrumentId;
  /** Grouping in ticks (1: every level). */
  readonly group?: bigint;
  /** Which sides to show. */
  readonly show?: 'both' | 'bids' | 'asks';
  /** Click on a level: its price (the ticket takes it). */
  readonly onPick?: (price: Ticks) => void;
  /** Shown between the asks and the bids (spread and mid). */
  readonly middle?: ReactNode;
  /** Prices of your resting orders, per side, before grouping (the dots). */
  readonly own?: { readonly bid: readonly Ticks[]; readonly ask: readonly Ticks[] };
  /** Levels per side (default `LADDER_DEPTH`, twice that with one side). */
  readonly depth?: number;
  /** What the bars measure: each level's size (default) or the running total. */
  readonly bars?: BarMode;
  /** With it, the ladder shows the bar mode switch and the bars' scale above its heads. */
  readonly onBars?: (bars: BarMode) => void;
  /** The bars' clock, in ms (tests give their own). */
  readonly now?: () => number;
}

/**
 * The levels a pane shows whole, in order: a pane clips the levels past its
 * height (`overflow: hidden`), and a hidden level must not be reached and
 * picked from the keyboard. A pane that scrolls shows them all (focus
 * scrolls a level into view).
 */
function shownPicks(pane: HTMLElement | null): HTMLButtonElement[] {
  if (pane === null) return [];
  const all = [...pane.querySelectorAll<HTMLButtonElement>('button[data-level]')];
  if (getComputedStyle(pane).overflowY !== 'hidden') return all;
  const box = pane.getBoundingClientRect();
  return all.filter((b) => {
    const r = b.getBoundingClientRect();
    return r.top >= box.top - 0.5 && r.bottom <= box.bottom + 0.5;
  });
}

/**
 * The ladder is one Tab stop (a roving tabindex): the level last moved to,
 * while it is shown, else the best ask (else the best bid). Every other
 * level, and every hidden one, is out of the Tab order; the arrow keys,
 * Home and End move between the shown levels.
 */
function rove(
  asks: HTMLElement | null,
  bids: HTMLElement | null,
  current: string | null,
): HTMLButtonElement[] {
  const shownAsks = shownPicks(asks);
  const shownBids = shownPicks(bids);
  const picks = [...shownAsks, ...shownBids];
  const stop =
    picks.find((b) => b.dataset.level === current) ?? shownAsks.at(-1) ?? shownBids.at(0);
  for (const pane of [asks, bids])
    for (const b of pane?.querySelectorAll<HTMLButtonElement>('button[data-level]') ?? [])
      b.tabIndex = b === stop ? 0 : -1;
  return picks;
}

/**
 * The shown level nearest `key` (`"<side> <ticks>"`): on the same side, the
 * nearest price; else the first shown level. For a level that left the
 * book or the panes' view.
 */
function nearestShown(picks: readonly HTMLButtonElement[], key: string): HTMLButtonElement | null {
  const [side = '', text = ''] = key.split(' ');
  const at = ticksFromText(text);
  let best: HTMLButtonElement | null = null;
  let gap: bigint | null = null;
  for (const b of picks) {
    const [s2 = '', t2 = ''] = (b.dataset.level ?? '').split(' ');
    const p = ticksFromText(t2);
    if (s2 !== side || p === null || at === null) continue;
    const d = p > at ? p - at : at - p;
    if (gap === null || d < gap) {
      gap = d;
      best = b;
    }
  }
  return best ?? picks[0] ?? null;
}

/** The grouped level a price falls in (as `groupLevels`: asks round up, bids down). */
function bucket(price: Ticks, side: Side, group: bigint): bigint {
  if (group <= 1n) return price;
  const down = (price / group) * group;
  return side === 'bid' || down === price ? down : down + group;
}

interface Shown {
  readonly level: BookLevel;
  readonly total: Lots;
}

function withTotals(levels: readonly BookLevel[]): readonly Shown[] {
  let total = 0n;
  return levels.map((level) => {
    total += level.qty;
    return { level, total: total as Lots };
  });
}

/** The depth ladder of any instrument: asks above, bids below, best in the middle. */
export function Ladder({
  store,
  id,
  group = 1n,
  show = 'both',
  onPick,
  middle,
  own,
  depth: rows,
  bars = 'level',
  onBars,
  now = () => performance.now(),
}: LadderProps) {
  const [scale] = useState(() => new BarScale(now));
  useStoreKey(store, `book:${id}`);
  useStoreKey(store, `instrument:${id}`);
  const ready = store.instrument(id) !== undefined && store.heldBook(id) !== undefined;
  const asksPaneRef = useRef<HTMLDivElement>(null);
  const bidsPaneRef = useRef<HTMLDivElement>(null);
  // The level the keyboard is on (its side and price), for the roving tabindex.
  const currentRef = useRef<string | null>(null);
  // The level that has the keyboard focus, while the focus is in the
  // ladder: when it leaves the book or the panes' view, the focus moves to
  // the nearest shown level on its side instead of falling to the page.
  const focusedRef = useRef<string | null>(null);
  const sectionRef = useRef<HTMLElement>(null);
  const follow = () => {
    const picks = rove(asksPaneRef.current, bidsPaneRef.current, currentRef.current);
    const had = focusedRef.current;
    if (had === null) return;
    const active = document.activeElement;
    const inside = active !== null && (sectionRef.current?.contains(active) ?? false);
    // Only when the focus is still on that level (now clipped) or fell to
    // the page because the level went; never taken back from elsewhere.
    if (!(inside || active === null || active === document.body)) return;
    if (inside && picks.some((b) => b === active && b.dataset.level === had)) return;
    const next = nearestShown(picks, had);
    if (next === null) return;
    currentRef.current = next.dataset.level ?? null;
    focusedRef.current = currentRef.current;
    rove(asksPaneRef.current, bidsPaneRef.current, currentRef.current);
    next.focus({ preventScroll: true });
  };
  // After every render (a level came or went) and when a pane resizes.
  useLayoutEffect(follow);
  useEffect(() => {
    if (typeof ResizeObserver === 'undefined') return;
    const panes = [asksPaneRef.current, bidsPaneRef.current];
    const ro = new ResizeObserver(follow);
    for (const p of panes) if (p !== null) ro.observe(p);
    return () => {
      ro.disconnect();
    };
  }, [show, ready]);
  useStoreKey(store, 'connection');
  const instrument = store.instrument(id);
  // The last book, live or stale: kept through a disconnect or the seal.
  const book = store.heldBook(id);
  const depth = rows ?? (show === 'both' ? LADDER_DEPTH : LADDER_DEPTH * 2);
  if (instrument === undefined || book === undefined) {
    return (
      <section className={styles.ladder} aria-label="depth ladder">
        <p className={styles.placeholder}>
          No book yet <StreamBadge state={store.instrumentState(id)} />
        </p>
      </section>
    );
  }
  const asks =
    show === 'bids' ? [] : withTotals(groupLevels(book.asks, 'ask', group, depth).slice(0, depth));
  const bids =
    show === 'asks' ? [] : withTotals(groupLevels(book.bids, 'bid', group, depth).slice(0, depth));
  // Bars against the largest value shown on both sides (held, see
  // `holdScale`), so a thin book still shows them (the instrument's maxQty
  // is far above any level). Cumulative: the running totals, so the bars
  // step out from the best level.
  const measure = (r: Shown): Lots => (bars === 'cumulative' ? r.total : r.level.qty);
  let largest = 0n;
  for (const r of [...asks, ...bids]) if (measure(r) > largest) largest = measure(r);
  const reference = scale.reference(
    `${id.toString()} ${group.toString()} ${show} ${bars} ${depth.toString()}`,
    largest as Lots,
  );
  const ownAt = (side: Side) => new Set((own?.[side] ?? []).map((p) => bucket(p, side, group)));
  const ownAsk = ownAt('ask');
  const ownBid = ownAt('bid');
  const row = (r: Shown, side: Side) => (
    <LadderRow
      key={`${side === 'ask' ? 'a' : 'b'}${r.level.price.toString()}`}
      level={r.level}
      side={side}
      tick={instrument.tick}
      lot={instrument.lot}
      width={barWidth(measure(r), reference)}
      total={r.total}
      own={(side === 'ask' ? ownAsk : ownBid).has(r.level.price)}
      onPick={onPick}
    />
  );
  const quote = instrument.quote ?? '';
  // Sizes are the ticket's quantity: in the underlying only when a contract
  // is one unit of it. Otherwise the heads stay "Size" and "Total" (one
  // line), and the ticket's word for the instrument (Quantity, or Contracts
  // for an option) is in the title and the screen reader's heads.
  const hint = contractHint(instrument);
  const inUnderlying = hint === null;
  const word = instrument.kind === 'Option' ? 'contracts' : 'quantity';
  // The ticket's quantity hint, word for word ("1 = 0.01 XYZ").
  const sizeTitle =
    hint === null
      ? undefined
      : `${instrument.kind === 'Option' ? 'Contracts' : 'Quantity'}, as on the ticket: ${hint}`;
  const unitOf = (spoken: boolean) =>
    inUnderlying ? (
      <span className={styles.unit}>{instrument.underlying ?? ''}</span>
    ) : spoken ? (
      <span className={styles.unit}>{word}</span>
    ) : null;
  const heads = (className?: string) => {
    const spoken = className !== undefined;
    return (
      <thead className={className}>
        <tr>
          <th scope="col">
            Price <span className={styles.unit}>{quote}</span>
          </th>
          <th scope="col" title={sizeTitle}>
            Size {unitOf(spoken)}
          </th>
          <th scope="col" title={sizeTitle}>
            Total {unitOf(spoken)}
          </th>
        </tr>
      </thead>
    );
  };
  return (
    // Both sides: equal halves around the middle row, the best levels
    // nearest it, so a deep ask side never pushes the bids out of view.
    <section
      ref={sectionRef}
      className={styles.ladder}
      aria-label="depth ladder"
      data-show={show}
      onFocus={(e) => {
        const level = e.target.dataset.level;
        if (level === undefined) return;
        currentRef.current = level;
        focusedRef.current = level;
        rove(asksPaneRef.current, bidsPaneRef.current, level);
      }}
      onBlur={(e) => {
        const to = e.relatedTarget;
        const from = e.target;
        if (to !== null) {
          if (!(sectionRef.current?.contains(to) ?? false)) focusedRef.current = null;
          return;
        }
        // To nowhere: the user left (the level is still there), or the
        // level left the book (it is gone: keep it, the layout effect moves on).
        queueMicrotask(() => {
          if (from.isConnected && document.activeElement !== from) focusedRef.current = null;
        });
      }}
      onKeyDown={(e) => {
        const at = (e.target as HTMLElement).dataset.level;
        if (at === undefined) return;
        const picks = rove(asksPaneRef.current, bidsPaneRef.current, at);
        // From a level no longer shown (clipped): the nearest shown one.
        const from = picks.findIndex((b) => b.dataset.level === at);
        const near = nearestShown(picks, at);
        const n = from >= 0 ? from : near === null ? 0 : picks.indexOf(near);
        const to =
          e.key === 'ArrowUp'
            ? n - 1
            : e.key === 'ArrowDown'
              ? n + 1
              : e.key === 'Home'
                ? 0
                : e.key === 'End'
                  ? picks.length - 1
                  : null;
        if (to === null) return;
        e.preventDefault();
        const next = picks[Math.max(0, Math.min(picks.length - 1, to))];
        next?.focus();
      }}
    >
      {onBars !== undefined && (
        <div className={styles.barsRow}>
          <span className={styles.barsLabel} aria-hidden="true">
            Bars
          </span>
          <span role="group" aria-label="bars" className={styles.barsToggle}>
            {(['level', 'cumulative'] as const).map((m) => (
              <button
                key={m}
                type="button"
                className={ui.segmentTab}
                aria-pressed={bars === m}
                title={
                  m === 'level'
                    ? "Each bar is its level's size"
                    : 'Each bar is the running total from the best level'
                }
                onClick={() => {
                  onBars(m);
                }}
              >
                {m === 'level' ? 'Size' : 'Total'}
              </button>
            ))}
          </span>
          {/* The scale in words: a bar this size spans 70% of the row. */}
          <span className={`${ui.num} ${styles.barsScale}`} data-testid="bars-scale">
            max {showQuantity(reference, instrument.lot)} = {BAR_MAX_PERCENT.toString()}%
          </span>
        </div>
      )}
      {/* The visible column heads; each side's table carries its own (hidden)
          heads for screen readers, so this one is hidden from them. */}
      <table className={styles.table} aria-hidden="true">
        {heads()}
      </table>
      {show !== 'bids' && (
        <div className={styles.asksPane} ref={asksPaneRef}>
          <table className={styles.table}>
            <caption className={styles.srOnly}>Asks (sell orders)</caption>
            {heads(styles.srOnly)}
            <tbody>{[...asks].reverse().map((r) => row(r, 'ask'))}</tbody>
          </table>
        </div>
      )}
      {middle}
      {show !== 'asks' && (
        <div className={styles.bidsPane} ref={bidsPaneRef}>
          <table className={styles.table}>
            <caption className={styles.srOnly}>Bids (buy orders)</caption>
            {heads(styles.srOnly)}
            <tbody>{bids.map((r) => row(r, 'bid'))}</tbody>
          </table>
        </div>
      )}
    </section>
  );
}
