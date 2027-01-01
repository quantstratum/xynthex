import {
  memo,
  useEffect,
  useLayoutEffect,
  useReducer,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import { Book, groupLevels, type BookLevel } from '../store/book';
import { contractHint, underlyingStep } from './contract';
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
import { Press } from './press';
import { focusInPlace } from './reveal';
import { StreamBadge } from './StreamBadge';
import styles from './Book.module.css';
import ui from './ui.module.css';

/**
 * Levels shown per side where the ladder does not scroll (the book is held
 * at full depth, gateway.md 13.2). The fitted ladder scrolls through all.
 */
export const LADDER_DEPTH = 20;

/**
 * The widest bar, in percent of the row: the scale's reference level draws
 * this wide, so a bar never reaches the price column and a book of equal
 * levels does not read as one solid block.
 */
export const BAR_MAX_PERCENT = 70n;

/** The fewest levels a side the fitted ladder shows (QA 37, 57): one, so a pane never shows a cut row. */
export const FIT_MIN_LEVELS = 1;

/**
 * The levels drawn past each end of what a pane shows, so a scroll meets
 * rows and not a blank: fewer at the best levels, where it starts and the
 * book is read most; and how many levels it scrolls between two renders.
 */
export const OVERSCAN = 8;
export const OVERSCAN_AT_BEST = 4;
export const SCROLL_STEP = 4;

/** How long after its last move a side is taken to be still scrolling, in ms, where no `scrollend` says so. */
export const SCROLL_REST_MS = 150;

/**
 * The whole levels a side that fit a pane `pane` px tall, rows `row` px
 * tall, at least `FIT_MIN_LEVELS`. With the tabs (36),
 * the heads (24), the spread row (40) and the imbalance row (26) around
 * the two panes, a book panel `h` px tall gives (h - 126) / 40 a side.
 * The layout keeps the panel 290 px tall at least (four levels a side).
 */
export function fitLevels(pane: number, row: number): number {
  const n = row > 0 ? Math.floor(pane / row) : FIT_MIN_LEVELS;
  return Math.max(FIT_MIN_LEVELS, n);
}

/**
 * The levels to draw of a side of `count`, by rank from the best, `from`
 * the first one shown: those its pane shows and a few at each end.
 * However deep the book is, a pane draws no more.
 */
export function windowOf(
  count: number,
  from: number,
  shown: number,
): { readonly start: number; readonly end: number } {
  const first = Math.max(0, Math.min(from, count - shown));
  return {
    start: Math.max(0, first - OVERSCAN),
    end: Math.min(count, first + shown + (first === 0 ? OVERSCAN_AT_BEST : OVERSCAN)),
  };
}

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
 * change re-renders its row and the drawn rows behind it on its side, and a
 * change of the largest visible level re-renders every drawn row: at most 40
 * where the ladder does not scroll, and in the fitted one the rows its panes
 * show with `OVERSCAN` at each end (`windowOf`), whatever the book holds.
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
  /**
   * Fitted (the Trade screen's book, at every size; QA 37, 57): each side
   * shows the whole levels its pane fits (`fitLevels`, measured) and scrolls
   * through the rest of the book away from the middle row, which stays; the
   * bar mode switch is the Size and Total heads themselves, with no row of
   * its own.
   */
  readonly fit?: boolean;
  /** The bars' clock, in ms (tests give their own). */
  readonly now?: () => number;
}

/** What scrolls in a side's box: in the fitted ladder only. */
const scrollerOf = (pane: HTMLElement | null): HTMLElement | null =>
  pane?.querySelector<HTMLElement>('[data-scrolls]') ?? null;

/**
 * The levels a pane shows whole, in order: a pane clips the levels past its
 * height (`overflow: hidden`), and a hidden level must not be reached and
 * picked from the keyboard. A pane that scrolls shows all it draws (focus
 * scrolls a level into view, and the next ones are drawn).
 */
function shownPicks(pane: HTMLElement | null): HTMLButtonElement[] {
  if (pane === null) return [];
  const all = [...pane.querySelectorAll<HTMLButtonElement>('button[data-level]')];
  if (scrollerOf(pane) !== null || getComputedStyle(pane).overflowY !== 'hidden') return all;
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

/** The best level drawn of `side`, as `data-level` names it. */
function bestPick(
  side: Side | null,
  asks: HTMLElement | null,
  bids: HTMLElement | null,
): string | undefined {
  if (side === null) return undefined;
  const picks = (side === 'ask' ? asks : bids)?.querySelectorAll<HTMLElement>('button[data-level]');
  return picks?.[side === 'ask' ? picks.length - 1 : 0]?.dataset.level;
}

/** The side whose way back to the best level `el` is. */
function sideOfBack(el: HTMLElement): Side | null {
  const side = el.dataset.best;
  return side === 'ask' || side === 'bid' ? side : null;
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

/** The levels from rank `start` to before `end`, each with the total from the best one. */
function withTotals(levels: readonly BookLevel[], start: number, end: number): readonly Shown[] {
  let total = 0n;
  const out: Shown[] = [];
  for (const [rank, level] of levels.slice(0, end).entries()) {
    total += level.qty;
    if (rank >= start) out.push({ level, total: total as Lots });
  }
  return out;
}

/** What the panes of the fitted ladder measure. */
interface Fitted {
  /** Whole levels a side. */
  readonly levels: number;
  /** A row's height, in px. */
  readonly row: number;
  /** The width a scrollbar takes from the rows, in px: 0 where it floats. */
  readonly gutter: number;
}

/**
 * The level the keyboard went to: its side and price, the one the focus is
 * on (the nearest, while that one is not there), and whether its pane shows it.
 */
interface Watched {
  readonly side: Side;
  readonly price: Ticks;
  on: Ticks;
  seen: boolean;
}

/**
 * Where a side of the fitted ladder is scrolled. Off the best level it is
 * held by price: the first level shown (the nearest the best) keeps its
 * place while others come and go, so no row moves under the pointer because
 * the best price did. At the best level it follows the best. All distances
 * are from the best level, in px.
 *
 * It writes the scroll only when a level changed rank, and not while the
 * user scrolls: then the rows go with the scroll, and the level it comes to
 * rest on is the one held.
 */
class Place {
  /** The price held and how far past its row's edge the scroll is; null: at the best level. */
  private held: { readonly price: Ticks; readonly past: number } | null = null;
  /** Where the scroller is, as last written or told by it, and where it has to be. */
  private top = 0;
  private want = 0;
  private movedAt = -Infinity;
  private finger = false;
  private dragged = false;
  /** The user began to scroll and no move of it came yet. */
  private begun = false;
  /** It rests on a level not drawn yet: the next drawing takes the place from the scroll. */
  private loose = false;
  /** What is drawn: the rank of the first level shown, and the rows. */
  private at = 0;
  private rows: readonly Shown[] = [];
  private start = 0;
  private count = 0;
  private shown = 1;
  private row = 20;

  constructor(private readonly side: Side) {}

  /** The user is scrolling it. */
  moving(now: number): boolean {
    return (this.finger && this.dragged) || now - this.movedAt < SCROLL_REST_MS;
  }

  /** The distance from the best level: the asks scroll up from their foot, below zero. */
  private read(pane: HTMLElement): number {
    return Math.max(0, this.side === 'ask' ? -pane.scrollTop : pane.scrollTop);
  }

  private write(pane: HTMLElement, top: number): void {
    pane.scrollTop = this.side === 'ask' ? -top : top;
  }

  /** The rank of the first level shown at `top`. */
  private rankAt(top: number): number {
    return Math.min(Math.floor((top + 1) / this.row), Math.max(0, this.count - this.shown));
  }

  /** The rank of the level of `all` nearest `price`, as `nearestShown` picks it. */
  private nearest(all: readonly BookLevel[], price: Ticks): number {
    const i = Book.search(all, price, this.side);
    if (i >= 0) return i;
    const next = all[-i - 1];
    const before = all[-i - 2];
    if (next === undefined || before === undefined) return next === undefined ? -i - 2 : 0;
    const [far, near] =
      this.side === 'bid'
        ? [price - next.price, before.price - price]
        : [next.price - price, price - before.price];
    return near < far || (near === far && this.side === 'bid') ? -i - 2 : -i - 1;
  }

  /**
   * The rank of the first level to show of `all`. A level held that went
   * leaves its place to the one before it, so those after it stay; and the
   * level `watched`, if its pane showed it, is still shown.
   */
  put(
    all: readonly BookLevel[],
    { levels: shown, row }: Fitted,
    watched: Watched | null,
    now: number,
  ): number {
    [this.count, this.shown, this.row] = [all.length, shown, row];
    if (all.length === 0) return (this.at = 0);
    const last = Math.max(0, all.length - shown);
    const hold = (rank: number, past: number) => {
      const level = all[rank];
      this.held = rank === 0 || level === undefined ? null : { price: level.price, past };
    };
    let at = 0;
    if (this.loose || this.moving(now)) {
      this.loose = false;
      at = this.rankAt(this.top);
      hold(at, this.top - at * row);
      this.want = this.top;
      return (this.at = at);
    }
    if (this.held !== null) {
      const i = Book.search(all, this.held.price, this.side);
      at = Math.max(0, Math.min(i >= 0 ? i : -i - 2, last));
      if (at === 0) this.held = null;
    }
    if (watched?.side === this.side && watched.seen) {
      const rank = this.nearest(all, watched.price);
      const to = Math.max(0, Math.min(rank, Math.max(at, rank - shown + 1)));
      if (to !== at) hold((at = to), 0);
    }
    if (this.held !== null) this.want = Math.min(at * row + this.held.past, last * row);
    else this.want = this.top < row - 1 ? this.top : 0;
    return (this.at = at);
  }

  /** The rows drawn, the first one of rank `start`. */
  drew(rows: readonly Shown[], start: number): void {
    [this.rows, this.start] = [rows, start];
  }

  /** What the view is held to, for the bars' scale. */
  get key(): string {
    return this.held === null ? 'best' : this.held.price.toString();
  }

  /** Scrolls the drawn pane to its place. True if it has to be drawn again. */
  commit(pane: HTMLElement, watched: Watched | null, now: number): boolean {
    if (Math.abs(this.want - this.top) < 0.5) return false;
    // The user scrolled and its event is still to come: that is the place.
    const is = this.read(pane);
    const end = Math.max(0, this.count - this.shown) * this.row;
    if (Math.abs(is - this.top) > 1 && Math.abs(is - Math.min(this.top, end)) > 1)
      return this.told(is, watched, now);
    this.write(pane, this.want);
    this.top = this.want;
    return false;
  }

  private told(top: number, watched: Watched | null, now: number): boolean {
    // Its own write, or the browser's stop at the end of a shorter book.
    if (Math.abs(top - this.top) <= 1) return false;
    this.top = top;
    this.begun = false;
    this.movedAt = now;
    this.dragged = this.finger;
    const rank = this.rankAt(top);
    const level = this.rows[rank - this.start]?.level;
    this.loose = rank > 0 && level === undefined;
    if (rank === 0) this.held = null;
    else if (level !== undefined) this.held = { price: level.price, past: top - rank * this.row };
    if (watched?.side === this.side) {
      const i = this.rows.findIndex((r) => r.level.price === watched.on);
      const y = (this.start + i) * this.row;
      watched.seen = i >= 0 && y >= top - 1 && y + this.row <= top + this.shown * this.row + 1;
    }
    return Math.abs(rank - this.at) >= SCROLL_STEP || (rank === 0) !== (this.at === 0);
  }

  /** The pane scrolled. True if it has to be drawn again. */
  scrolled(pane: HTMLElement, watched: Watched | null, now: number): boolean {
    return this.told(this.read(pane), watched, now);
  }

  /** The scroll ended: it comes to rest on whole rows, no level stays cut. */
  ended(pane: HTMLElement, watched: Watched | null, now: number): boolean {
    const is = this.read(pane);
    const whole = Math.round(is / this.row) * this.row;
    if (Math.abs(whole - is) > 0.5) this.write(pane, whole);
    const again = this.told(whole, watched, now);
    // The end of its own write, as the user begins: theirs goes on.
    if (this.begun) return again;
    this.movedAt = -Infinity;
    this.dragged = false;
    return again;
  }

  touch(down: boolean): void {
    this.finger = down;
    this.dragged = false;
  }

  /** The user's scroll begins: a write before its first event would end it (Firefox, the wheel). */
  begins(now: number): void {
    this.movedAt = now;
    this.dragged = this.finger;
    this.begun = true;
  }

  /** Back to the best level. */
  best(): void {
    this.held = null;
    this.movedAt = -Infinity;
    this.dragged = false;
    this.want = 0;
  }
}

/**
 * The places of both sides in one view, new ones in another view: its panes
 * are new too. Kept for the component's life, as `BarScale`.
 */
class Places {
  private key = '';
  ask = new Place('ask');
  bid = new Place('bid');
  watched: Watched | null = null;
  private next: string | null = null;
  /** The last input in the ladder was the keyboard's, not a pointer's. */
  keys = true;
  /** The side whose way back to the best level has the keyboard's focus: it stays while it does. */
  back: Side | null = null;

  of(key: string): this {
    if (key !== this.key) {
      this.key = key;
      this.ask = new Place('ask');
      this.bid = new Place('bid');
      this.watched = this.back = null;
    }
    return this;
  }

  input(keys: boolean): void {
    this.keys = keys;
    if (!keys) this.watched = null;
  }

  /** The focus goes to `level`, drawn by the next render. */
  go(level: string): void {
    this.next = level;
    this.watch(level);
  }

  going(): string | null {
    const to = this.next;
    this.next = null;
    return to;
  }

  /** The focus is on `level` (`"<side> <ticks>"`), or on none. Only the keyboard's is kept in view. */
  watch(level: string | null, seen = true): void {
    const [side = '', text = ''] = (level ?? '').split(' ');
    const price = ticksFromText(text);
    this.watched =
      this.keys && price !== null && (side === 'ask' || side === 'bid')
        ? { side, price, on: price, seen }
        : null;
  }

  /** The focus is on the way back of `side`, or on none. True if one that stayed may go. */
  onBack(side: Side | null): boolean {
    const was = this.back;
    this.back = this.keys ? side : null;
    return was !== null && was !== this.back;
  }

  /** The side at its best level with the focus on its way back. */
  get atBest(): Side | null {
    return this.back !== null && this[this.back].key === 'best' ? this.back : null;
  }

  /** The level watched, as `data-level` names it. */
  get wanted(): string | null {
    const w = this.watched;
    return w === null ? null : `${w.side} ${w.price.toString()}`;
  }

  /** The focus is on `level` in place of the one watched, and back on that one once it is there. */
  stand(watched: Watched | null, level: string): void {
    this.watch(level);
    const on = this.watched;
    if (watched !== null && on?.side === watched.side) this.watched = { ...watched, on: on.price };
  }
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
  fit = false,
  now = () => performance.now(),
}: LadderProps) {
  const [scale] = useState(() => new BarScale(now));
  useStoreKey(store, `book:${id}`);
  useStoreKey(store, `instrument:${id}`);
  const ready = store.instrument(id) !== undefined && store.heldBook(id) !== undefined;
  // The box of each side, whose height is the layout's: in the fitted ladder
  // with the scroller of its rows inside (`scrollerOf`).
  const asksPaneRef = useRef<HTMLDivElement>(null);
  const bidsPaneRef = useRef<HTMLDivElement>(null);
  // The level the keyboard is on (its side and price), for the roving tabindex.
  const currentRef = useRef<string | null>(null);
  // The level that has the keyboard focus, while the focus is in the
  // ladder: when it leaves the book or the panes' view, the focus moves to
  // the nearest shown level on its side instead of falling to the page.
  const focusedRef = useRef<string | null>(null);
  const sectionRef = useRef<HTMLElement>(null);
  // Where the key that is down was pressed.
  const keyOnRef = useRef<EventTarget | null>(null);
  const [places] = useState(() => new Places());
  const [, redraw] = useReducer((n: number) => n + 1, 0);
  const [press] = useState(() => new Press());
  const pickRef = useRef(onPick);
  useLayoutEffect(() => {
    pickRef.current = onPick;
  });
  const follow = () => {
    const to = places.going();
    if (to !== null) currentRef.current = focusedRef.current = to;
    // At the best level by its button, Tab goes back to the best there is.
    const best = bestPick(places.atBest, asksPaneRef.current, bidsPaneRef.current);
    if (to === null && best !== undefined) currentRef.current = best;
    const picks = rove(asksPaneRef.current, bidsPaneRef.current, currentRef.current);
    const had = focusedRef.current;
    if (had === null) return;
    const active = document.activeElement;
    const inside = active !== null && (sectionRef.current?.contains(active) ?? false);
    // Only when the focus is still on a level or fell to the page because
    // the level went; never taken back from elsewhere, the heads and the
    // buttons of the ladder among them, unless a key sent it to a level.
    const on = inside ? (active as HTMLElement).dataset.level : undefined;
    if (to === null && (inside ? on === undefined : active !== null && active !== document.body))
      return;
    // The level the keyboard went to, back once it is there again; so the
    // focus does not wander from one neighbour to the next.
    const want = places.wanted ?? had;
    const next =
      picks.find((b) => b.dataset.level === want) ??
      (on === had ? picks.find((b) => b === active && places.wanted === null) : undefined) ??
      nearestShown(picks, want);
    const level = next?.dataset.level;
    if (next === null || level === undefined || next === active) return;
    currentRef.current = focusedRef.current = level;
    rove(asksPaneRef.current, bidsPaneRef.current, level);
    const watched = places.watched;
    // One the keys went to is in its pane by now, and comes into the window
    // too. One that stands for a level that went scrolls nothing.
    if (to !== null) next.focus({ preventScroll: true });
    else focusInPlace(next);
    places.stand(watched, level);
  };
  // After every render (a level came or went) and when a pane resizes.
  useLayoutEffect(() => {
    if (fit) {
      let again = false;
      for (const [place, box] of [
        [places.ask, asksPaneRef.current],
        [places.bid, bidsPaneRef.current],
      ] as const) {
        const pane = scrollerOf(box);
        if (pane !== null && place.commit(pane, places.watched, now())) again = true;
      }
      if (again) redraw();
    }
    follow();
  });
  useEffect(() => {
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(redraw);
    for (const p of [asksPaneRef.current, bidsPaneRef.current]) if (p !== null) ro.observe(p);
    return () => {
      ro.disconnect();
    };
  }, [show, ready]);
  // The fitted levels a side: measured from the boxes, which share
  // the ladder's height whatever they hold (flex 1 1 0), so no loop.
  const [fitted, setFitted] = useState<Fitted | null>(null);
  useEffect(() => {
    if (!fit || typeof ResizeObserver === 'undefined') return;
    const boxes = [asksPaneRef.current, bidsPaneRef.current].filter((b) => b !== null);
    const measure = () => {
      // A level's height as drawn (the dense row, 20 px), or that before any row is in.
      const tr = boxes.map((b) => b.querySelector('tbody tr')).find((r) => r !== null);
      const drawn = tr?.getBoundingClientRect().height ?? 0;
      const row = drawn > 0 ? drawn : 20;
      const levels = fitLevels(Math.min(...boxes.map((b) => b.clientHeight)), row);
      const pane = scrollerOf(boxes[0] ?? null);
      const gutter = pane === null ? 0 : pane.offsetWidth - pane.clientWidth;
      setFitted((was) =>
        was?.levels === levels && was.row === row && was.gutter === gutter
          ? was
          : { levels, row, gutter },
      );
    };
    // The observer reports each box once as it starts, then on every resize.
    const ro = new ResizeObserver(measure);
    for (const b of boxes) ro.observe(b);
    return () => {
      ro.disconnect();
    };
  }, [fit, show, ready]);
  // Another instrument, grouping or choice of sides starts at the best
  // levels, and so does a book that went away and is back (a new run).
  const view = `${id.toString()} ${group.toString()} ${show} ${ready ? 'held' : 'none'}`;
  places.of(view);
  // A press on a level of another view picks nothing in this one.
  useEffect(
    () => () => {
      press.drop();
    },
    [press, view],
  );
  const toBest = (side: Side, level: BookLevel | undefined) => {
    places[side].best();
    // By keyboard the focus stays on the button, which stays with it: no
    // level is watched, so the side follows the best, and a screen reader
    // has nothing to say as it moves. By pointer the button goes, and the
    // focus it had goes to the level it leads to.
    if (places.back !== side && level !== undefined) places.go(`${side} ${level.price.toString()}`);
    redraw();
  };
  useStoreKey(store, 'connection');
  const instrument = store.instrument(id);
  // The last book, live or stale: kept through a disconnect or the seal.
  const book = store.heldBook(id);
  const depth =
    rows ??
    (fit ? fitted?.levels : undefined) ??
    (show === 'both' ? LADDER_DEPTH : LADDER_DEPTH * 2);
  if (instrument === undefined || book === undefined) {
    return (
      <section className={styles.ladder} aria-label="depth ladder">
        <p className={styles.placeholder}>
          No book yet <StreamBadge state={store.instrumentState(id)} />
        </p>
      </section>
    );
  }
  // The fitted ladder scrolls through the whole book and draws what its
  // panes show, with a few more at each end.
  const sideOf = (side: Side) => {
    const hidden = show === (side === 'ask' ? 'bids' : 'asks');
    const held = side === 'ask' ? book.asks : book.bids;
    const all = hidden ? [] : groupLevels(held, side, group, fit ? Infinity : depth);
    const place = places[side];
    const at = fit && fitted !== null ? place.put(all, fitted, places.watched, now()) : 0;
    const drawn =
      fit && fitted !== null
        ? windowOf(all.length, at, depth)
        : { start: 0, end: Math.min(all.length, depth) };
    const levels = withTotals(all, drawn.start, drawn.end);
    place.drew(levels, drawn.start);
    return {
      levels,
      /** Those in view, at most: what the bars are measured against. */
      seen: levels.slice(at - drawn.start, at - drawn.start + depth + (at === 0 ? 0 : SCROLL_STEP)),
      at,
      best: all[0],
      /** The levels not drawn, nearer the best and farther from it. */
      nearer: drawn.start,
      farther: fit && fitted !== null ? all.length - drawn.end : 0,
    };
  };
  const ask = sideOf('ask');
  const bid = sideOf('bid');
  // Bars against the largest value shown on both sides (held, see
  // `holdScale`), so a thin book still shows them (the instrument's maxQty
  // is far above any level). Cumulative: the running totals, so the bars
  // step out from the best level.
  const measure = (r: Shown): Lots => (bars === 'cumulative' ? r.total : r.level.qty);
  let largest = 0n;
  for (const r of [...ask.seen, ...bid.seen]) if (measure(r) > largest) largest = measure(r);
  const reference = scale.reference(
    `${view} ${bars} ${depth.toString()} ${places.ask.key} ${places.bid.key}`,
    largest as Lots,
  );
  /** The top of the ladder (the farthest ask, or the best bid alone) or its foot. */
  const toEnd = (key: 'Home' | 'End') => {
    const side: Side =
      show === 'both' ? (key === 'Home' ? 'ask' : 'bid') : show === 'asks' ? 'ask' : 'bid';
    const all = groupLevels(side === 'ask' ? book.asks : book.bids, side, group);
    const level = (side === 'ask') === (key === 'Home') ? all.at(-1) : all[0];
    if (level === undefined) return;
    places.go(`${side} ${level.price.toString()}`);
    redraw();
  };
  const ownAt = (side: Side) => new Set((own?.[side] ?? []).map((p) => bucket(p, side, group)));
  const ownAsk = ownAt('ask');
  const ownBid = ownAt('bid');
  // Sizes in the underlying on every instrument (a future's contracts too).
  const step = underlyingStep(instrument);
  const row = (r: Shown, side: Side) => (
    <LadderRow
      key={`${side === 'ask' ? 'a' : 'b'}${r.level.price.toString()}`}
      level={r.level}
      side={side}
      tick={instrument.tick}
      lot={step}
      width={barWidth(measure(r), reference)}
      total={r.total}
      own={(side === 'ask' ? ownAsk : ownBid).has(r.level.price)}
      onPick={onPick}
    />
  );
  const quote = instrument.quote ?? '';
  // Sizes are in the underlying whatever the contract size, so the heads
  // name it on every instrument. Where the ticket counts contracts of
  // another size, the title says how one reads in the other ("1 = 0.01 XYZ").
  const hint = contractHint(instrument);
  const unit = instrument.underlying ?? '';
  const sizeTitle =
    hint === null
      ? undefined
      : `In ${unit === '' ? 'the underlying' : unit}; on the ticket ${instrument.kind === 'Option' ? 'Contracts' : 'Quantity'} counts contracts: ${hint}`;
  const unitOf = () => <span className={styles.unit}>{unit}</span>;
  // The scale in words: a bar this size spans 70% of the row.
  const scaleText = `max ${showQuantity(reference, step)} = ${BAR_MAX_PERCENT.toString()}%`;
  const barsTitle = (m: BarMode) =>
    m === 'level'
      ? "Each bar is its level's size"
      : 'Each bar is the running total from the best level';
  // The fitted ladder's switch: the Size and Total heads are its buttons,
  // the one pressed in the accent and underlined, the scale in its title.
  const headBars = fit && onBars !== undefined;
  const headCell = (m: BarMode, label: string) =>
    headBars ? (
      <button
        type="button"
        className={styles.headToggle}
        aria-pressed={bars === m}
        title={`${barsTitle(m)}${bars === m ? `: ${scaleText}` : ''}${sizeTitle === undefined ? '' : `. ${sizeTitle}`}`}
        onClick={() => {
          onBars(m);
        }}
      >
        {label} {unitOf()}
      </button>
    ) : (
      <>
        {label} {unitOf()}
      </>
    );
  const heads = (className?: string) => {
    const visible = className === undefined;
    return (
      <thead className={className}>
        <tr>
          <th scope="col">
            Price <span className={styles.unit}>{quote}</span>
          </th>
          <th scope="col" title={visible && headBars ? undefined : sizeTitle}>
            {visible ? headCell('level', 'Size') : <>Size {unitOf()}</>}
          </th>
          <th scope="col" title={visible && headBars ? undefined : sizeTitle}>
            {visible ? headCell('cumulative', 'Total') : <>Total {unitOf()}</>}
          </th>
        </tr>
      </thead>
    );
  };
  const pane = (side: Side) => {
    const isAsk = side === 'ask';
    const { levels, at, best, nearer, farther } = isAsk ? ask : bid;
    const drawn = levels.map((r) => row(r, side));
    const table = (
      <table className={styles.table}>
        <caption className={styles.srOnly}>
          {isAsk ? 'Asks (sell orders)' : 'Bids (buy orders)'}
        </caption>
        {heads(styles.srOnly)}
        <tbody>{isAsk ? drawn.reverse() : drawn}</tbody>
      </table>
    );
    const box = isAsk ? asksPaneRef : bidsPaneRef;
    const boxClass = isAsk ? styles.asksPane : styles.bidsPane;
    if (!fit)
      return (
        <div className={boxClass} ref={box}>
          {table}
        </div>
      );
    // The room of the levels not drawn, so the scroll is the whole book's.
    const px = (n: number) => `${(n * (fitted?.row ?? 20)).toString()}px`;
    const [above, below] = isAsk ? [farther, nearer] : [nearer, farther];
    return (
      <div className={boxClass} ref={box}>
        <div
          key={view}
          className={styles.sideScroll}
          data-side={side}
          data-scrolls="true"
          role="group"
          aria-label={isAsk ? 'asks' : 'bids'}
          // With no level to focus, the scroller itself takes the keyboard.
          tabIndex={onPick === undefined ? 0 : undefined}
          style={fitted === null ? undefined : { maxHeight: px(fitted.levels) }}
          onScroll={(e) => {
            if (places[side].scrolled(e.currentTarget, places.watched, now())) redraw();
            if (places[side].moving(now())) press.cancel();
          }}
          onScrollEnd={(e) => {
            if (places[side].ended(e.currentTarget, places.watched, now())) redraw();
          }}
          onWheel={() => {
            press.cancel();
            places[side].begins(now());
          }}
          onKeyDown={(e) => {
            if (e.target === e.currentTarget) places[side].begins(now());
          }}
          onTouchMove={() => {
            places[side].begins(now());
          }}
          onTouchStart={(e) => {
            const place = places[side];
            place.touch(true);
            // On the level touched: its touch ends there, also when it left the book.
            e.target.addEventListener(
              'touchend',
              () => {
                place.touch(false);
              },
              { once: true },
            );
          }}
        >
          <div
            className={styles.sideRows}
            // Its height is said, not added up from its rows: the browser may lay
            // the side out as a row with the focus goes, before the room for it
            // is there, and stop the scroll short at a height of that moment.
            style={{
              paddingTop: px(above),
              paddingBottom: px(below),
              height: fitted === null ? undefined : px(above + levels.length + below),
            }}
          >
            {table}
          </div>
        </div>
        {(at > 0 || places.back === side) && (
          <button
            type="button"
            data-best={side}
            className={`${ui.button} ${ui.secondaryButton} ${ui.small} ${styles.toBest}`}
            onClick={(e) => {
              // Safari and screen readers may press it without the focus.
              if (places.keys) e.currentTarget.focus({ preventScroll: true });
              toBest(side, best);
            }}
          >
            {isAsk ? 'Best ask' : 'Best bid'}
          </button>
        )}
      </div>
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
      data-fit={fit}
      style={{ ['--gutter' as string]: `${(fitted?.gutter ?? 0).toString()}px` }}
      onPointerDown={(e) => {
        places.input(false);
        // The level is the one pressed, though its row may be another by the release.
        const level = (e.target as HTMLElement).closest<HTMLElement>('button[data-level]');
        const key = level?.dataset.level ?? '';
        const price = ticksFromText(key.split(' ')[1] ?? '');
        if (price === null || !e.isPrimary || e.button !== 0 || e.ctrlKey) return;
        press.begin(e.nativeEvent, key, e.currentTarget, () => {
          pickRef.current?.(price);
        });
      }}
      onClickCapture={(e) => {
        const level = (e.target as HTMLElement).closest<HTMLElement>('button[data-level]');
        const key = level?.dataset.level;
        if (key !== undefined && press.took(e.nativeEvent, key)) e.stopPropagation();
      }}
      onFocus={(e) => {
        const level = e.target.dataset.level;
        places.watch(level ?? null);
        if (places.onBack(sideOfBack(e.target))) redraw();
        if (level === undefined) return;
        currentRef.current = level;
        focusedRef.current = level;
        rove(asksPaneRef.current, bidsPaneRef.current, level);
      }}
      onBlur={(e) => {
        const to = e.relatedTarget;
        const from = e.target;
        if (to !== null) {
          if (!(sectionRef.current?.contains(to) ?? false)) {
            focusedRef.current = null;
            places.input(true);
            places.watch(null);
            if (places.onBack(null)) redraw();
          }
          return;
        }
        // To nowhere: the user left (the level is still there), or the
        // level left the book (it is gone: keep it, the layout effect moves on).
        queueMicrotask(() => {
          if (!from.isConnected || document.activeElement === from) return;
          focusedRef.current = null;
          places.input(true);
          places.watch(null);
          if (places.onBack(null)) redraw();
        });
      }}
      onKeyUp={(e) => {
        // Space picks as it is let go: nothing, if the focus went to another price since.
        const on = keyOnRef.current;
        keyOnRef.current = null;
        if (e.key === ' ' && on !== null && on !== e.target) e.preventDefault();
      }}
      onKeyDown={(e) => {
        places.input(true);
        if (!e.repeat) keyOnRef.current = e.target;
        // A key held down picks once: the focus may be on another price by its next.
        if (e.key === 'Enter' && e.repeat) {
          e.preventDefault();
          return;
        }
        // From the button of a side at its best level: the best there is now.
        const back = places.atBest;
        if (back !== null && (e.key === 'ArrowUp' || e.key === 'ArrowDown')) {
          e.preventDefault();
          const level = (back === 'ask' ? ask : bid).best;
          if (level === undefined) return;
          places.go(`${back} ${level.price.toString()}`);
          redraw();
          return;
        }
        if (back !== null && (e.key === 'Home' || e.key === 'End')) {
          e.preventDefault();
          toEnd(e.key);
          return;
        }
        const at = (e.target as HTMLElement).dataset.level;
        if (at === undefined) return;
        const picks = rove(asksPaneRef.current, bidsPaneRef.current, at);
        // From a level no longer shown (clipped): the nearest shown one.
        const index = picks.findIndex((b) => b.dataset.level === at);
        const near = nearestShown(picks, at);
        const n = index >= 0 ? index : near === null ? 0 : picks.indexOf(near);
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
        // The fitted ladder's first and last levels may not be drawn yet:
        // it scrolls there, and the focus follows when they are.
        if (fit && (e.key === 'Home' || e.key === 'End')) {
          toEnd(e.key);
          return;
        }
        const next = picks[Math.max(0, Math.min(picks.length - 1, to))];
        if (!fit) {
          next?.focus();
          return;
        }
        // Its pane scrolls no more than it takes to show it, and the focus follows.
        if (next?.dataset.level !== undefined) places.go(next.dataset.level);
        redraw();
      }}
    >
      {onBars !== undefined && !headBars && (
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
                title={barsTitle(m)}
                onClick={() => {
                  onBars(m);
                }}
              >
                {m === 'level' ? 'Size' : 'Total'}
              </button>
            ))}
          </span>
          <span className={`${ui.num} ${styles.barsScale}`} data-testid="bars-scale">
            {scaleText}
          </span>
        </div>
      )}
      {/* The visible column heads; each side's table carries its own (hidden)
          heads for screen readers, so this one is hidden from them. With the
          bar mode switch in it (fitted) its buttons stay reachable: a
          layout table, not a hidden one. */}
      {headBars ? (
        <table className={styles.table} role="presentation" data-heads="bars">
          {heads()}
        </table>
      ) : (
        <table className={styles.table} aria-hidden="true">
          {heads()}
        </table>
      )}
      {show !== 'bids' && pane('ask')}
      {middle}
      {show !== 'asks' && pane('bid')}
    </section>
  );
}
