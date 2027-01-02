// The application shell of the design (XM8-02): the top bar with the
// instrument header, the run state pill and the two connections, and the
// navigation rail with the theme switcher.

import {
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
import type { ConnectionState } from '../client/connection';
import type { PublicStatus } from '../client/status';
import type { MarketClient } from '../client/market';
import type { OrdersClient } from '../client/orders';
import type { Instrument } from '../store/market';
import type { RunPhase } from '../store/run';
import {
  formatExact,
  ratioOf,
  type Ticks,
  showPrice,
  showPublished,
  showQuantity,
  formatExpiryShort,
  formatPercentGeometry,
  formatTimeLeft,
  formatCountdown,
  formatSimTime,
  formatBasis,
  formatExpiryLeft,
  formatExpiryUtc,
  showSigned,
  exactMul,
  exact,
  exactInt,
  priceDecimals,
  settlementSpan,
  settlementText,
  type PublishedDecimal,
} from '../units';
import { contractBrief } from '../store/optionTicket';
import type { InstrumentId } from '../wire/messages';
import { chainRows, optionExpiries } from './chainRows';
import { Clock } from './Clock';
import { ConfirmBar } from './ConfirmBar';
import { underlyingStep } from './contract';
import { atmIv, useMinute } from './OptionsChain';
import { useStoreKey } from './hooks';
import { loopTab, usePopover } from './popover';
import { Icon } from './Icon';
import { Logo } from './Logo';
import { Navigator } from './Navigator';
import { RunStatePill } from './RunPill';
import { RunVerificationMark, verificationNote } from './PreviousRun';
import { applyTheme, isTheme, themeStorage, THEMES, useThemeName, type Theme } from './theme';
import type { Screen } from './selection';
export { RunStatePill, shortRunId } from './RunPill';
import styles from './App.module.css';
import ui from './ui.module.css';

const STREAM_TEXT: Record<ConnectionState, { mark: string; text: string }> = {
  open: { mark: '●', text: 'live' },
  connecting: { mark: '◐', text: 'connecting' },
  disconnected: { mark: '✕', text: 'down' },
};

/** A stream's state as both headers show it: the wide indicator and the compact count. */
export type StreamDisplay =
  | 'open'
  | 'connecting'
  | 'reconnecting'
  | 'sealing'
  | 'disconnected'
  /** Market: connected, but the run is not live (starting, sealing): no market yet. */
  | 'waiting'
  /** Orders: connected, no order session open. */
  | 'idle'
  /** Orders: the session is opening. */
  | 'opening'
  /** Orders: the open was refused busy (IngressFull) and is retried by itself. */
  | 'busy';

/**
 * The display state of one stream: a lost stream with a reconnect scheduled
 * is reconnecting, or waiting for the run's seal when that is why; with none
 * it is down.
 */
export function streamDisplay(
  state: ConnectionState,
  retryAt: number | null,
  sealWait: boolean,
): StreamDisplay {
  if (state !== 'disconnected' || retryAt === null) return state;
  return sealWait ? 'sealing' : 'reconnecting';
}

/** The market stream as the header shows it: live only while the run is (QA r8 b). */
export function marketDisplay(stream: StreamDisplay, phase: RunPhase): StreamDisplay {
  return stream === 'open' && phase !== 'live' ? 'waiting' : stream;
}

/**
 * The orders stream as the header shows it (QA 52): "live" only with an
 * order session open, amber while a busy open is retried, neutral when
 * connected with none. The operator token has no session: its stream state.
 * A reopen on a new socket (QA 29) is the user's open, not a lost stream:
 * "opening", not "reconnecting" (QA 30b).
 */
export function ordersDisplay(
  stream: StreamDisplay,
  account: number | null,
  session: string,
  busyRetrying: boolean,
  reopening = false,
): StreamDisplay {
  if (account === null) return stream;
  if (busyRetrying && stream !== 'disconnected') return 'busy';
  if (reopening) return 'opening';
  if (stream !== 'open') return stream;
  if (session === 'open') return 'open';
  return session === 'opening' ? 'opening' : 'idle';
}

const DISPLAY_TEXT: Record<StreamDisplay, { mark: string; text: string }> = {
  ...STREAM_TEXT,
  reconnecting: { mark: '◐', text: 'reconnecting' },
  sealing: { mark: '◐', text: 'waiting for the run' },
  waiting: { mark: '○', text: 'waiting' },
  idle: { mark: '○', text: 'no session' },
  opening: { mark: '◐', text: 'opening' },
  busy: { mark: '◐', text: 'busy, retrying' },
};

/** The colour of a display state: live, amber while it comes back, red when down. */
const DISPLAY_COLOUR: Record<StreamDisplay, 'open' | 'connecting' | 'disconnected' | 'waiting'> = {
  open: 'open',
  connecting: 'connecting',
  reconnecting: 'connecting',
  sealing: 'connecting',
  disconnected: 'disconnected',
  waiting: 'waiting',
  idle: 'waiting',
  opening: 'connecting',
  busy: 'connecting',
};

/**
 * One WS connection's state, from the client's state machine: in words and a
 * shape, not colour alone. A lost stream with a reconnect scheduled reads
 * amber with its countdown ("market 3s"); red "down" is for a lost stream
 * with none. Only the state is announced, not each second of the countdown.
 */
export function StreamIndicator({
  label,
  state,
  retryAt = null,
  now = Date.now,
  sealWait = false,
  display,
}: {
  label: string;
  state: ConnectionState;
  /**
   * Waiting for the run's seal to end: it reconnects when the status says
   * the next run starts, so no countdown (the timer is only a cap).
   */
  sealWait?: boolean;
  /** When the scheduled reconnect fires (client clock, ms), or `null`. */
  retryAt?: number | null;
  now?: () => number;
  /** The display state when more than the socket decides it (the run phase, the order session). */
  display?: StreamDisplay;
}) {
  const shown = display ?? streamDisplay(state, retryAt, sealWait);
  const retrying = shown === 'reconnecting' || shown === 'sealing';
  const [, setN] = useState(0);
  useEffect(() => {
    if (!retrying) return;
    const h = setInterval(() => {
      setN((n) => n + 1);
    }, 1_000);
    return () => {
      clearInterval(h);
    };
  }, [retrying]);
  const s = DISPLAY_TEXT[shown];
  const left = retryAt !== null && retrying ? Math.max(0, Math.ceil((retryAt - now()) / 1_000)) : 0;
  return (
    <span
      className={styles.stream}
      data-state={
        retrying
          ? 'reconnecting'
          : DISPLAY_COLOUR[shown] === 'waiting' || shown === 'busy' || shown === 'opening'
            ? DISPLAY_COLOUR[shown]
            : state
      }
      title={`${label} connection: ${s.text}`}
    >
      <span className={ui.srOnly} role="status">
        {label} {s.text}
      </span>
      <span aria-hidden="true">{s.mark}</span>
      <span className={`${ui.num} ${styles.streamWords}`} aria-hidden="true">
        {label}{' '}
        {shown === 'sealing' ? DISPLAY_TEXT.sealing.text : retrying ? `${String(left)}s` : s.text}
      </span>
    </span>
  );
}

/**
 * The compact header's stream status (at 1280 px and under): the signal
 * icon and "2/2" open, each stream's state in the title, from the same
 * display states as the wide indicators. Live when every stream is open,
 * red when any is down with no reconnect, amber otherwise. Screen readers
 * keep each stream's own status, so this one is hidden from them.
 */
export function StreamSummary({ streams }: { streams: readonly [string, StreamDisplay][] }) {
  const open = streams.filter(([, d]) => d === 'open').length;
  const colours = streams.map(([, d]) => DISPLAY_COLOUR[d]);
  const colour = colours.every((c) => c === 'open')
    ? 'open'
    : colours.includes('disconnected')
      ? 'disconnected'
      : colours.includes('connecting')
        ? 'connecting'
        : 'waiting';
  return (
    <span
      className={styles.streamSummary}
      data-state={colour}
      title={streams.map(([label, d]) => `${label} ${DISPLAY_TEXT[d].text}`).join(', ')}
      aria-hidden="true"
    >
      <Icon name="signal" size={14} />
      <span>{`${String(open)}/${String(streams.length)}`}</span>
    </span>
  );
}

function Stat({
  label,
  title,
  note = false,
  width,
  valueClass,
  dropped = false,
  children,
}: {
  label: string;
  title?: string | undefined;
  /** The label carries a note (dotted underline and the title): "since connect" values. */
  note?: boolean;
  /**
   * The value's least width in characters of the (monospaced) number font,
   * so a value that changes or a countdown that ticks moves no stat after it.
   */
  width?: number;
  /** A class for the value: a least width that changes with the layout (the expiry's). */
  valueClass?: string | undefined;
  /**
   * Out of the header's line (QA 84): kept in the DOM, out of the flow and
   * invisible, so its width is still measured; its value is in the "+n" popover.
   */
  dropped?: boolean;
  children: ReactNode;
}) {
  return (
    <span
      className={dropped ? `${styles.stat} ${styles.dropped}` : styles.stat}
      title={title}
      data-stat={label}
    >
      <span className={`${ui.caption} ${ui.muted} ${note ? styles.noted : ''}`}>
        {label}
        {note && <span className={styles.srOnly}> (since this client connected)</span>}
      </span>
      <span
        className={valueClass === undefined ? ui.num : `${ui.num} ${valueClass}`}
        {...(width === undefined ? {} : { style: { minWidth: `${String(width)}ch` } })}
      >
        {children}
      </span>
    </span>
  );
}

/**
 * The least widths of the instrument header's values, in characters (QA
 * 80): a price to 9,999 at the tick's decimals (XYZ trades near 1,000), a signed change with its
 * percent, the funding with its countdown, and a future's basis with its
 * basis points (its expiry's is in App.module.css: it changes at 1280 px).
 * Each has half a character more, so a text of the full length does not
 * pass it by a fraction of a pixel.
 */
export function statWidths(dp: number) {
  const fraction = dp > 0 ? dp + 1 : 0;
  const slack = 0.5;
  return {
    price: 5 + fraction + slack,
    change: 4 + fraction + 8 + slack,
    volume: 9 + slack,
    funding: 17 + slack,
    basis: 3 + fraction + 3 + 10 + slack,
  } as const;
}

/** A stat of the instrument header: its `Stat` props and value, in the order it is dropped last. */
export interface HeaderStat {
  readonly key: string;
  readonly label: string;
  readonly title?: string | undefined;
  readonly note?: boolean;
  readonly width?: number;
  readonly valueClass?: string | undefined;
  readonly value: ReactNode;
}

/**
 * How many of the stats, in priority order, fit on one line of `room` px
 * (QA 84): whole stats with `gap` px between them; when some do not fit,
 * the "+n" button (`more` px, after a gap) must fit too, so the last
 * shown stats give way to it. A stat is shown whole or not at all, and so
 * is the button: with no room even for it, it is not shown (`more` false).
 */
export function fitCount(
  widths: readonly number[],
  gap: number,
  room: number,
  more: number,
): { readonly shown: number; readonly more: boolean } {
  // Sub-pixel layout: a sum may pass the room by rounding only.
  const slack = 0.01;
  const ends: number[] = [];
  let used = 0;
  for (const [k, w] of widths.entries()) {
    used += (k > 0 ? gap : 0) + w;
    if (used > room + slack) break;
    ends.push(used);
  }
  if (ends.length === widths.length) return { shown: ends.length, more: false };
  let k = ends.length;
  while (k > 0 && (ends[k - 1] ?? 0) + gap + more > room + slack) k -= 1;
  return { shown: k, more: k > 0 || more <= room + slack };
}

/** The expiry in full (date, time and zone) or as its day, whichever keeps more stats (QA 84). */
type ExpiryForm = 'long' | 'short';

/**
 * The instrument header's stats on one line that never wraps (QA 84): the
 * line takes the free width up to the simulated clock, the stats that do
 * not fit drop whole from the end of `stats` (their priority order), and
 * a "+n" button opens them in a popover. Measured (ResizeObserver on the
 * line, each stat and the button), so it holds at any width; each value
 * has its fixed least width, so a tick moves nothing. A future's expiry
 * shows its date and time when that keeps as many stats as its day alone.
 */
function FitTicker({
  stats,
  name = 'more instrument stats',
  stacked = 0,
}: {
  stats: readonly HeaderStat[];
  /** The popover's accessible name. */
  name?: string;
  /** How many stats show where the styles stack them in a column (the chain's header on a phone). */
  stacked?: number;
}) {
  const line = useRef<HTMLSpanElement>(null);
  const moreButton = useRef<HTMLButtonElement>(null);
  const gapProbe = useRef<HTMLSpanElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const [fit, setFit] = useState<{ shown: number; more: boolean; form: ExpiryForm }>({
    shown: stats.length,
    more: false,
    form: 'long',
  });
  // The popover's left edge in the header's stats when open, under its button.
  const [openAt, setOpenAt] = useState<number | null>(null);
  const close = useCallback(() => {
    setOpenAt(null);
  }, []);
  usePopover(openAt !== null, close, moreButton, panel);
  const keys = stats.map((s) => s.key).join(' ');
  useLayoutEffect(() => {
    const el = line.current;
    if (el === null) return;
    const items = () => [...el.querySelectorAll<HTMLElement>(':scope > [data-stat]')];
    const measure = () => {
      if (getComputedStyle(el).flexDirection === 'column') {
        setFit((f) =>
          f.shown === stacked && f.more ? f : { shown: stacked, more: true, form: 'long' },
        );
        return;
      }
      const room = el.getBoundingClientRect().width;
      // The gap between stats, as laid out (a probe as wide as it).
      const gap = gapProbe.current?.getBoundingClientRect().width ?? 0;
      const more = moreButton.current?.getBoundingClientRect().width ?? 0;
      // Both forms of the expiry, measured in place; the form React
      // rendered is put back before the state is set.
      const rendered = el.dataset.expiryForm;
      const count = (form: ExpiryForm) => {
        el.dataset.expiryForm = form;
        return fitCount(
          items().map((s) => s.getBoundingClientRect().width),
          gap,
          room,
          more,
        );
      };
      const long = count('long');
      const short = count('short');
      if (rendered !== undefined) el.dataset.expiryForm = rendered;
      const next =
        long.shown >= short.shown
          ? { ...long, form: 'long' as const }
          : { ...short, form: 'short' as const };
      setFit((f) =>
        f.shown === next.shown && f.more === next.more && f.form === next.form ? f : next,
      );
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    for (const s of items()) ro.observe(s);
    if (moreButton.current !== null) ro.observe(moreButton.current);
    return () => {
      ro.disconnect();
    };
  }, [keys, stacked]);
  const shown = Math.min(fit.shown, stats.length);
  const hidden = stats.slice(shown);
  // Nothing hidden: the popover has nothing to show.
  const withMore = fit.more && hidden.length > 0;
  const isOpen = openAt !== null && withMore;
  const names = hidden.map((s) => s.label).join(', ');
  const stat = (s: HeaderStat, dropped: boolean) => (
    <Stat
      key={s.key}
      label={s.label}
      title={s.title}
      {...(s.note === undefined ? {} : { note: s.note })}
      {...(s.width === undefined ? {} : { width: s.width })}
      valueClass={s.valueClass}
      dropped={dropped}
    >
      {s.value}
    </Stat>
  );
  return (
    <>
      <span className={styles.ticker} ref={line} data-expiry-form={fit.form}>
        {stats.map((s, k) => stat(s, k >= shown))}
        <span ref={gapProbe} className={styles.gapProbe} aria-hidden="true" />
        {/* Kept in the DOM when nothing is hidden, out of the flow, so its
            width is known before it is needed. */}
        <button
          ref={moreButton}
          type="button"
          className={withMore ? styles.more : `${styles.more} ${styles.dropped}`}
          aria-expanded={isOpen}
          aria-haspopup="dialog"
          aria-label={`${String(hidden.length)} more: ${names}`}
          title={`Also: ${names}`}
          onClick={(e) => {
            const b = e.currentTarget;
            setOpenAt((at) =>
              at === null ? b.offsetLeft + (b.parentElement?.offsetLeft ?? 0) : null,
            );
          }}
        >
          +{String(hidden.length)}
        </button>
      </span>
      {isOpen && (
        <div
          ref={panel}
          className={styles.morePanel}
          role="dialog"
          aria-label={name}
          style={{ left: `${String(openAt)}px` }}
        >
          {hidden.map((s) => stat(s, false))}
        </div>
      )}
    </>
  );
}

const kindBadge = (i: Instrument): string =>
  typeof i.kind === 'string'
    ? { Spot: 'SPOT', Future: 'FUT', Perpetual: 'PERP', Option: 'OPT' }[i.kind]
    : 'UNKNOWN';

/** The instrument header: last, mark, index, change and volume since connecting, funding. */
/** The Options Chain header: the chain, its expiries, and the shown expiry's forward, ATM IV and time left. */
function ChainHeader({ market, expiry }: { market: MarketClient; expiry: bigint | null }) {
  const store = market.store;
  const version = useStoreKey(store, 'instruments');
  useStoreKey(store, 'reference');
  // The same minute as the chain, so both ATM IV readings agree.
  const now = useMinute(store);
  // eslint-disable-next-line react-hooks/exhaustive-deps -- `version` is the store's change signal
  const list = useMemo(() => store.instrumentList(), [store, version]);
  const expiries = useMemo(() => optionExpiries(list), [list]);
  const rows = expiry === null ? [] : chainRows(list, expiry);
  const index = store.indexValue();
  // A settled expiry has no forward: the price it settled at takes its place (QA N158).
  const settled = expiry !== null && store.settlement(expiry) !== null;
  const forward = expiry === null ? null : store.strikeCentre(expiry);
  const iv = expiry === null ? null : atmIv(store, rows, forward, now);
  const under = list.find((i) => i.kind === 'Option')?.underlying ?? 'XYZ';
  const label = expiry === null ? '' : ` ${formatExpiryShort(expiry)}`;
  const settleWindow =
    expiry === null
      ? undefined
      : list.find((i) => i.kind === 'Option' && i.expiry === expiry)?.settlementWindow;
  const indexText = index === null ? null : showPublished(index.value, 2);
  const forwardText = forward === null ? null : showPublished(forward, 2);
  const forwardLabel = `${settled ? 'Settled' : 'Forward'}${label}`;
  // In the order they are dropped last, as the instrument header's. Titles
  // as on screen (the accessible name).
  const stats: HeaderStat[] = [
    {
      key: 'index',
      label: 'Index',
      title: indexText === null ? undefined : `Index ${indexText}`,
      value: indexText ?? '—',
    },
    {
      key: 'forward',
      label: forwardLabel,
      title: forwardText === null ? undefined : `${forwardLabel} ${forwardText}`,
      value: forwardText ?? '—',
    },
    {
      key: 'iv',
      label: `ATM IV${label}`,
      title: 'Derived: Black-76 on the ATM marks and the forward',
      value: formatPercentGeometry(iv, 1),
    },
    {
      key: 'left',
      label: 'Time to expiry',
      value: expiry === null || now === null ? '—' : formatTimeLeft(expiry, now),
    },
    {
      key: 'settlement',
      label: 'Settlement',
      title:
        'In cash at the index TWAP of the fixings in the settlement window before expiry (ECON 7)',
      value: settleWindow === undefined ? '—' : settlementText(settleWindow),
    },
  ];
  return (
    <span className={`${styles.quote} ${styles.chainQuote}`}>
      <span className={styles.chainTitle}>
        <strong>{under} Options</strong>
        {list.length > 0 && (
          <span className={ui.badge}>
            {String(expiries.length)} expir{expiries.length === 1 ? 'y' : 'ies'}
          </span>
        )}
      </span>
      <FitTicker stats={stats} name="more chain stats" stacked={2} />
    </span>
  );
}

/** The Portfolio header: the title and the account and session in a chip. */
function PortfolioHeader({ orders }: { orders: OrdersClient }) {
  useSyncExternalStore(
    (l) => orders.subscribe(l),
    () => orders.version(),
  );
  const account = orders.accountId();
  const session = orders.account.currentSession();
  const chip = `Account ${account === null ? '—' : String(account)} · Session ${
    session === null ? '—' : String(session)
  }`;
  return (
    <span className={styles.screenHead}>
      <strong className={styles.screenTitle}>Portfolio</strong>
      <span className={`${ui.badge} ${styles.accountChip}`} title={chip}>
        <span className={styles.chipWord}>Account </span>
        {account === null ? '—' : String(account)} ·{' '}
        <span className={styles.chipWord}>Session </span>
        {session === null ? '—' : String(session)}
      </span>
    </span>
  );
}

function InstrumentHeader({ market, id }: { market: MarketClient; id: InstrumentId }) {
  const store = market.store;
  useStoreKey(store, `trades:${id}`);
  useStoreKey(store, `mark:${id}`);
  useStoreKey(store, `funding:${id}`);
  useStoreKey(store, 'reference');
  // A future's time to expiry on the simulated clock, to the minute, as the
  // options chain counts it (useMinute).
  const minute = useMinute(store);
  const i = store.instrument(id);
  // The header's room is kept (it takes the free width) until the definition arrives.
  if (i === undefined) return <span className={styles.quote} />;
  const trades = store.trades(id);
  const last = trades[0];
  const prev = trades[1];
  const dir =
    last && prev
      ? last.price > prev.price
        ? 'up'
        : last.price < prev.price
          ? 'down'
          : 'flat'
      : 'flat';
  // The change since the run's oldest bar held (the run's start once the
  // history is loaded, at most two hours back), not the bars shown; never
  // an earlier run's bar (XM9-M1b).
  const totals = store.candleSeries(id)?.totals() ?? null;
  const open = totals?.first;
  const change = totals === null ? null : totals.last - totals.first;
  const pct =
    change !== null && open !== undefined && open > 0n ? ratioOf(change, open, 100n, 2) : null;
  const mark = store.mark(id);
  const index = store.indexValue();
  const funding = store.funding(id);
  const predicted = store.predictedFunding(id);
  const tone = (v: bigint) => (v > 0n ? ui.buy : v < 0n ? ui.sell : '');
  // A stat's title is its accessible name: the text on screen, at the
  // tick's decimals, never the published value's full digits (996.548502).
  const dp = priceDecimals(i.tick);
  const widths = statWidths(dp);
  const markText = mark === null ? null : showPublished(mark, dp);
  const indexText = index === null ? null : showPublished(index.value, dp);
  // A dated future: its expiry with the time left, its basis (mark minus
  // index) and how it settles (ECON 7 and 9: in cash at A_T, the index
  // TWAP of the fixings in the window before expiry, as its options).
  const future = i.kind === 'Future';
  const expiryText = future ? formatExpiryUtc(i.expiry) : null;
  const leftText = future && minute !== null ? formatExpiryLeft(i.expiry, minute) : null;
  const basisText =
    future && mark !== null && index !== null ? formatBasis(mark, index.value, dp) : null;
  const settleText =
    future && i.settlementWindow !== undefined ? settlementText(i.settlementWindow) : null;
  const settleTitle = `Settles in cash in ${i.quote ?? 'USDC'} at expiry, at the index TWAP of the fixings${
    i.settlementWindow === undefined
      ? ' in the settlement window'
      : ` in the last ${settlementSpan(i.settlementWindow)}`
  } before it (ECON 7, 9); the options of this expiry settle at the same price`;
  const pctText = (rate: PublishedDecimal) =>
    `${showSigned(exactMul(exact(rate), exactInt(100n)), 4)}%`;
  // The predicted rate of the next funding with its countdown (13.8.2),
  // as venues show it; else the last published rate; a dash only before
  // the first mark of a server that sends neither.
  const now = store.simulatedTime() ?? predicted?.releaseT ?? null;
  const countdown =
    predicted === null || now === null ? null : formatCountdown(predicted.nextFundingT, now);
  const fundingText =
    predicted !== null ? pctText(predicted.rate) : funding === null ? null : pctText(funding.rate);
  const fundingTitle =
    predicted !== null
      ? `Funding ${fundingText ?? ''}: predicted for the next funding at ${formatSimTime(
          predicted.nextFundingT,
        )}, in ${countdown ?? ''}, from the current premium${
          funding === null ? '' : `; last published ${pctText(funding.rate)}`
        }`
      : `Funding ${fundingText ?? ''}: the last published rate`;
  // In priority order (QA 84): the narrow header drops the last first,
  // whole. Funding, and a future's expiry and basis, next to Mark.
  const stats: HeaderStat[] = [
    {
      key: 'mark',
      label: 'Mark',
      width: widths.price,
      title: markText === null ? undefined : `Mark ${markText}`,
      value: markText ?? '—',
    },
  ];
  if (i.kind === 'Perpetual') {
    stats.push({
      key: 'funding',
      label: 'Funding',
      width: widths.funding,
      title: fundingText === null ? undefined : fundingTitle,
      value: (
        <>
          {fundingText ?? '—'}
          {countdown !== null && <span className={ui.muted}> · {countdown}</span>}
        </>
      ),
    });
  }
  if (future) {
    stats.push(
      {
        key: 'expiry',
        label: 'Expiry',
        valueClass: styles.expiryValue,
        title: `Expiry ${expiryText ?? ''}${
          leftText === null ? '' : leftText === 'expired' ? ', expired' : `, in ${leftText}`
        } on the simulated clock. ${settleTitle}`,
        value: (
          <>
            {/* The date and time in UTC, or the day alone (08 Jan) when the
                full form would cost a stat (FitTicker). */}
            <span className={styles.expiryLong} data-expiry="long">
              {expiryText}
            </span>
            <span className={styles.expiryShort} data-expiry="short">
              {formatExpiryShort(i.expiry)}
            </span>
            {leftText !== null && <span className={ui.muted}> · {leftText}</span>}
          </>
        ),
      },
      {
        key: 'basis',
        label: 'Basis',
        width: widths.basis,
        title:
          basisText === null
            ? 'Basis: mark minus index, with its basis points of the index'
            : `Basis ${basisText}: mark ${markText ?? ''} minus index ${indexText ?? ''}, with its basis points of the index`,
        value: basisText ?? '—',
      },
    );
  }
  stats.push(
    {
      key: 'index',
      label: 'Index',
      width: widths.price,
      title: indexText === null ? undefined : `Index ${indexText}`,
      value: indexText ?? '—',
    },
    {
      key: 'change',
      label: 'Run change',
      note: true,
      width: widths.change,
      title: "Since this client connected: the run's earlier trades are not on the wire",
      value:
        change === null ? (
          '—'
        ) : (
          <span className={tone(change)}>
            {change > 0n ? '+' : ''}
            {showPrice(change as Ticks, i.tick)}{' '}
            {pct === null ? '' : `${change > 0n ? '+' : ''}${formatExact(pct)}%`}
          </span>
        ),
    },
  );
  const volume: HeaderStat = {
    key: 'volume',
    label: 'Run volume',
    note: true,
    width: widths.volume,
    title: `In ${i.underlying ?? 'the underlying'}, since this client connected: the run's earlier trades are not on the wire`,
    value: totals === null ? '—' : showQuantity(totals.volume, underlyingStep(i)),
  };
  // A future's settlement before the run's volume: how it settles is
  // about the contract, the volume about this connection.
  if (future) {
    stats.push(
      {
        key: 'settlement',
        label: 'Settlement',
        title: settleTitle,
        value: settleText ?? 'Cash · index TWAP',
      },
      volume,
    );
  } else {
    stats.push(volume);
  }
  return (
    <span className={styles.quote}>
      <span
        role="group"
        className={`${styles.last} ${dir === 'down' ? ui.sell : dir === 'up' ? ui.buy : ''}`}
        aria-label="last price"
      >
        <span className={styles.arrow} aria-hidden="true">
          {dir === 'down' ? '▼' : dir === 'up' ? '▲' : '•'}
        </span>
        <span
          className={`${ui.num} ${styles.price}`}
          style={{ minWidth: `${String(widths.price)}ch` }}
        >
          {last ? showPrice(last.price, i.tick) : '—'}
        </span>
      </span>
      <FitTicker stats={stats} />
    </span>
  );
}

/** The status shown beside the symbol when it is not trading, else `null`. */
export function statusLabel(i: Pick<Instrument, 'status'>): string | null {
  if (i.status === 'Active') return null;
  return typeof i.status === 'string' ? i.status : `unknown ${i.status.unknown}`;
}

/**
 * The picker's instrument. Under 720 px a dated contract takes its short
 * name ("XYZ 25 Jun", "XYZ 22 Jan 1300-C", QA N127, N130): cut at its end
 * or by its digits, contracts read the same. The whole name stays the
 * text read aloud and the button's title.
 */
function SymbolName({ i, now }: { i: Instrument; now: bigint | null }) {
  const brief = contractBrief(i, now);
  if (brief === null) return <span className={ui.title}>{i.symbol}</span>;
  return (
    <span className={`${ui.title} ${styles.symbolName}`}>
      <span className={styles.symbolFull}>{i.symbol}</span>
      <span className={styles.symbolBrief} aria-hidden="true">
        {/* The narrowest phones have no room for an option's underlying too. */}
        <span data-option={i.kind === 'Option' || undefined}>{i.symbol.split('-')[0]} </span>
        {brief}
      </span>
    </span>
  );
}

/** The instrument selector: the full navigator in a popover. */
function InstrumentSelector({
  market,
  selected,
  onSelect,
  openerRef,
}: {
  market: MarketClient;
  selected: InstrumentId | null;
  onSelect: (id: InstrumentId) => void;
  /** Set to a function that opens the picker, for a caller elsewhere in the app. */
  openerRef?: RefObject<(() => void) | null> | undefined;
}) {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    if (openerRef === undefined) return;
    openerRef.current = () => {
      setOpen(true);
    };
    return () => {
      openerRef.current = null;
    };
  }, [openerRef]);
  const button = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const close = useCallback(() => {
    setOpen(false);
  }, []);
  usePopover(open, close, button, panel);
  useStoreKey(market.store, selected === null ? 'none' : `instrument:${selected}`);
  const i = selected === null ? undefined : market.store.instrument(selected);
  return (
    <div className={styles.selectorWrap}>
      {/* Print hides the picker: the page still names its instrument. */}
      {i !== undefined && (
        <span className={styles.printName} aria-hidden="true">
          {i.symbol}
        </span>
      )}
      <button
        type="button"
        ref={button}
        className={styles.selector}
        aria-expanded={open}
        aria-haspopup="dialog"
        title={i?.symbol}
        onClick={() => {
          setOpen((o) => !o);
        }}
      >
        {/* The name is the visible text and what the button does (WCAG 2.5.3, label in name). */}
        {i === undefined ? (
          <span className={ui.title}>Instruments</span>
        ) : (
          <SymbolName i={i} now={market.store.simulatedTime()} />
        )}{' '}
        {i !== undefined && <span className={ui.badge}>{kindBadge(i)}</span>}
        {/* Not trading: the status as the picker lists it (Halted, Settling, Expired). */}
        {i !== undefined && statusLabel(i) !== null && (
          <span className={`${ui.badge} ${styles.statusBadge}`}>{statusLabel(i)}</span>
        )}
        <span className={ui.srOnly}>, choose instrument</span>
        <Icon name="chevron-down" />
      </button>
      {open && (
        <div className={styles.popover} ref={panel} role="dialog" aria-label="instruments">
          <Navigator
            store={market.store}
            selected={selected}
            onSelect={(id) => {
              setOpen(false);
              onSelect(id);
              // As Escape does: the focus goes back to the trigger, not to body.
              button.current?.focus();
            }}
          />
        </div>
      )}
    </div>
  );
}

export function TopBar({
  market,
  orders,
  selected,
  onSelect,
  phase,
  onLogout,
  screen = 'trade',
  chainExpiry = null,
  openPickerRef,
  publicStatus = null,
  onOpenAccount,
  guest = false,
}: {
  market: MarketClient;
  orders: OrdersClient;
  selected: InstrumentId | null;
  onSelect: (id: InstrumentId) => void;
  phase: RunPhase;
  onLogout?: () => void;
  /** Open the account & API keys modal (when signed in via `xynthex-auth`). */
  onOpenAccount?: () => void;
  /** Signed in with a temporary account: logging out deletes it, so it asks first. */
  guest?: boolean;
  /** Which screen's header: the instrument (trade), the option chain, or the portfolio. */
  screen?: Screen;
  /** The chain's shown expiry (its header's forward, ATM IV and time to expiry). */
  chainExpiry?: bigint | null;
  /** Receives the instrument picker's opener. */
  openPickerRef?: RefObject<(() => void) | null> | undefined;
  /** The public run status, read while the stream is down or the run ended. */
  publicStatus?: PublicStatus | null;
}) {
  const store = market.store;
  useStoreKey(store, 'connection');
  useStoreKey(store, 'run');
  const ordersState = useSyncExternalStore(
    (l) => orders.subscribe(l),
    () => orders.connectionState(),
  );
  useSyncExternalStore(
    (l) => orders.account.subscribe('session', l),
    () => orders.account.version('session'),
  );
  const account = orders.accountId();
  // Past runs that failed or could not be verified: a mark on the run pill
  // (QA 55), from the stream's runStatus, else the public status.
  const rs = store.runStatus();
  const note = verificationNote(
    rs?.previous ?? publicStatus?.previous,
    rs?.verifyMismatch ?? publicStatus?.verifyMismatch,
    rs?.verifyUnverifiable ?? publicStatus?.verifyUnverifiable,
  );
  const marketShown = marketDisplay(
    streamDisplay(store.connectionState(), market.nextRetryAt(), market.sealWait()),
    phase,
  );
  const ordersShown = ordersDisplay(
    streamDisplay(ordersState, orders.nextRetryAt(), orders.sealWait()),
    account,
    orders.account.sessionState(),
    orders.busyRetrying(),
    orders.reopening(),
  );
  return (
    <header className={styles.bar}>
      <span className={styles.brand}>
        <Logo size={22} />
        <strong className={styles.wordmark}>XYNTHEX</strong>
      </span>
      <span className={styles.divider} />
      {screen === 'trade' && (
        <>
          <InstrumentSelector
            market={market}
            selected={selected}
            onSelect={onSelect}
            openerRef={openPickerRef}
          />
          {selected !== null && <InstrumentHeader market={market} id={selected} />}
        </>
      )}
      {screen === 'chain' && <ChainHeader market={market} expiry={chainExpiry} />}
      {screen === 'portfolio' && <PortfolioHeader orders={orders} />}
      {/* The instrument and chain headers take the free width themselves (QA 84). */}
      {!((screen === 'trade' && selected !== null) || screen === 'chain') && (
        <span className={ui.spacer} />
      )}
      <span className={styles.clock}>
        <Clock store={store} fallback={publicStatus} />
      </span>
      <RunStatePill
        phase={phase}
        runId={market.welcomeMessage()?.runId ?? null}
        endWall={store.runStatus()?.endWall}
        mark={(run) =>
          note === null && run.left === null ? null : <RunVerificationMark note={note} run={run} />
        }
      />
      <span className={styles.streams}>
        <StreamIndicator
          label="market"
          state={store.connectionState()}
          retryAt={market.nextRetryAt()}
          sealWait={market.sealWait()}
          now={() => market.now()}
          display={marketShown}
        />
        <StreamIndicator
          label="orders"
          state={ordersState}
          retryAt={orders.nextRetryAt()}
          sealWait={orders.sealWait()}
          now={() => orders.now()}
          display={ordersShown}
        />
        <StreamSummary
          streams={[
            ['market', marketShown],
            ['orders', ordersShown],
          ]}
        />
      </span>
      <AccountMenu
        orders={orders}
        account={account}
        {...(onLogout ? { onLogout } : {})}
        {...(onOpenAccount ? { onOpenAccount } : {})}
        guest={guest}
      />
    </header>
  );
}

const COD_LABEL: Record<string, string> = {
  on: 'on',
  off: 'off',
  accountDefault: 'account default',
};

/** What the logout confirm of a temporary account says will go. */
export const GUEST_LOGOUT_DETAIL =
  'Logging out deletes this temporary account with its balances, orders and API keys; it cannot be undone. To keep it, close the tab instead: this browser stays signed in to it, and opening the app again within 24 hours goes straight back to it.';

/** The account chip's menu: the session, and the way out (log out or change the token). */
function AccountMenu({
  orders,
  account,
  onLogout,
  onOpenAccount,
  guest,
}: {
  orders: OrdersClient;
  account: number | null;
  onLogout?: () => void;
  onOpenAccount?: () => void;
  guest: boolean;
}) {
  const [open, setOpen] = useState(false);
  // A temporary account's logout deletes it: it asks first, under the item.
  const [confirmLogout, setConfirmLogout] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const logoutItem = useRef<HTMLButtonElement>(null);
  const close = useCallback(() => {
    setOpen(false);
    setConfirmLogout(false);
  }, []);
  usePopover(open, close, button, panel);
  useSyncExternalStore(
    (l) => orders.account.subscribe('session', l),
    () => orders.account.version('session'),
  );
  const state = orders.account.sessionState();
  const cod = orders.account.sessionCod();
  const codText =
    cod === null ? null : typeof cod === 'string' ? COD_LABEL[cod] : `unknown ${cod.unknown}`;
  return (
    <div className={styles.selectorWrap}>
      <button
        type="button"
        ref={button}
        className={styles.account}
        // The name stays when a narrow header shows the icon only.
        aria-label={account === null ? 'Operator' : `Acct ${account}`}
        title={account === null ? 'Operator' : `Acct ${account}`}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => {
          setOpen((o) => !o);
        }}
      >
        <Icon name="user" />
        <span className={styles.accountName}>
          {account === null ? 'Operator' : `Acct ${account}`}
        </span>
        <Icon name="chevron-down" />
      </button>
      {open && (
        <div className={styles.accountMenu} ref={panel}>
          <span className={styles.menuHead}>
            <span className={ui.heading}>
              {account === null ? 'Operator token' : `Account ${account}`}
            </span>
            <span className={`${ui.caption} ${ui.muted}`}>
              Order session{' '}
              {orders.account.currentSession() !== null && `${orders.account.currentSession()} `}
              {state}
              {codText !== null && ` · Orders cancel on disconnect: ${codText}`}
            </span>
          </span>
          <div className={styles.menuItems} role="menu" aria-label="account">
            {state === 'open' && (
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  orders.closeSession();
                  setOpen(false);
                }}
              >
                Close order session
              </button>
            )}
            {onOpenAccount !== undefined && (
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  setOpen(false);
                  // The modal gives the focus back to what held it: Acct, not the gone menu item.
                  button.current?.focus();
                  onOpenAccount();
                }}
              >
                Manage account &amp; API keys
              </button>
            )}
            <button
              ref={logoutItem}
              type="button"
              role="menuitem"
              disabled={onLogout === undefined}
              aria-expanded={guest ? confirmLogout : undefined}
              onClick={() => {
                if (guest) {
                  setConfirmLogout(true);
                  return;
                }
                setOpen(false);
                onLogout?.();
              }}
            >
              {guest ? 'Log out and delete account' : 'Log out or change token'}
            </button>
          </div>
          {/* Beside the menu, not in it: a menu holds items only (QA N69). */}
          {confirmLogout && (
            <ConfirmBar
              text="Delete this temporary account?"
              detail={[GUEST_LOGOUT_DETAIL]}
              action="Log out and delete"
              label="Log out and delete the temporary account"
              onConfirm={() => {
                close();
                onLogout?.();
              }}
              onCancel={() => {
                setConfirmLogout(false);
              }}
              openerRef={logoutItem}
            />
          )}
          {/* The confirm says what its log out does. */}
          {!confirmLogout && (
            <span className={`${ui.caption} ${ui.muted} ${styles.menuNote}`}>
              Logging out closes both connections and forgets the token in this tab.
              {cod === 'on' &&
                ' With cancel on disconnect on, the venue cancels your resting orders.'}
            </span>
          )}
        </div>
      )}
    </div>
  );
}

export type View = Screen;

/** The navigation rail: trading, the options chain, the portfolio, and preferences (the theme). */
export function NavRail({ view, onView }: { view: View; onView: (v: View) => void }) {
  const [prefs, setPrefs] = useState(false);
  const prefsButton = useRef<HTMLButtonElement>(null);
  const prefsPanel = useRef<HTMLDivElement>(null);
  const closePrefs = useCallback(() => {
    setPrefs(false);
  }, []);
  usePopover(prefs, closePrefs, prefsButton, prefsPanel);
  // The root's theme, so a change from another tab shows here too.
  const shown = useThemeName();
  const theme: Theme = isTheme(shown) ? shown : 'dark';
  const item = (v: View, icon: 'candles' | 'layout' | 'user', label: string, screen = label) => (
    <button
      type="button"
      className={styles.navItem}
      // The rail's short label first (it is what is seen), then the screen it opens.
      aria-label={screen === label ? undefined : `${label}: ${screen}`}
      title={screen === label ? undefined : screen}
      aria-current={view === v ? 'page' : undefined}
      onClick={() => {
        onView(v);
      }}
    >
      <Icon name={icon} />
      <span className={styles.navLabel}>{label}</span>
    </button>
  );
  return (
    <nav className={styles.rail} aria-label="views">
      {item('trade', 'candles', 'Trade')}
      {item('chain', 'layout', 'Chain')}
      {item('portfolio', 'user', 'Acct', 'Portfolio')}
      <span className={ui.spacer} />
      <div className={styles.prefsWrap}>
        <button
          type="button"
          ref={prefsButton}
          className={styles.navItem}
          aria-expanded={prefs}
          aria-haspopup="dialog"
          onClick={() => {
            setPrefs((p) => !p);
          }}
        >
          <Icon name="sliders" />
          <span className={styles.navLabel}>Prefs</span>
        </button>
        {prefs && (
          // A dialog, as the button's aria-haspopup says, and kept like TP/SL's:
          // the focus moves in when it opens, Tab loops inside it, and Escape
          // closes it and gives the focus back to Prefs (usePopover).
          <div
            className={styles.prefs}
            ref={prefsPanel}
            role="dialog"
            aria-label="preferences"
            onKeyDown={(e) => {
              loopTab(e, prefsPanel.current);
            }}
          >
            <fieldset className={styles.prefsSet}>
              <legend className={`${ui.overline} ${ui.muted}`}>Theme</legend>
              {THEMES.map((t) => (
                <label key={t.id} className={ui.checkbox}>
                  <input
                    type="radio"
                    name="theme"
                    checked={theme === t.id}
                    onChange={() => {
                      applyTheme(t.id, document.documentElement, themeStorage());
                    }}
                  />
                  {t.label}
                </label>
              ))}
            </fieldset>
            {/* Escape closes it too; this says so to a keyboard user who
                doesn't know it. */}
            <button
              type="button"
              className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
              onClick={() => {
                setPrefs(false);
                prefsButton.current?.focus();
              }}
            >
              Done
            </button>
          </div>
        )}
      </div>
    </nav>
  );
}
