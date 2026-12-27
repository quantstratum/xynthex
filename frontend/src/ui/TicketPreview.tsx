// The order ticket's pre-trade estimates (XM8-14): the fee, the initial
// margin after the order, the collateral after it and the largest size
// the venue would admit, from the run's published fee schedules and margin
// rule (`store/preview.ts`). Estimates: the venue decides at its own
// instant, on its own marks.

import type { AccountStore } from '../store/account';
import type { Instrument, MarketStore } from '../store/market';
import {
  admission,
  cushioned,
  CUSHION_PERCENT,
  liquidationPrice,
  maxFee,
  SCENARIO_RULE,
  maxSize,
  maxSizeBy,
  reserveMoves,
  type NotHere,
  type PreviewAccount,
  type PreviewEnv,
  type PreviewSide,
  type PreviewSpec,
  type SizeTest,
} from '../store/preview';
import {
  exact,
  exactInt,
  exactMul,
  parsePrice,
  parseQuantity,
  priceDecimals,
  quantaExact,
  showExact,
  showMoneyExact,
  showQuantity,
  UnitsError,
  type Lots,
  type PublishedDecimal,
} from '../units';
import { bookDepth, walkBook, walkPrice, type BookWalk } from '../store/pnl';
import { collarLimit, MARKET_COLLAR } from '../store/priceBand';
import type { InstrumentId } from '../wire/messages';
import type { OrderSide, OrdType } from '../wire/orders';
import { useStoreKeys } from './hooks';
import { closable, type LegClose } from './legs';
import ui from './ui.module.css';
import styles from './Trading.module.css';

/** An instrument definition as the preview reads it. */
export const specOf = (i: Instrument): PreviewSpec => ({
  id: i.id,
  kind: typeof i.kind === 'string' ? i.kind : 'unknown',
  tick: i.tick,
  lot: i.lot,
  contractSize: i.contractSize,
  strike: i.strike,
  putCall: typeof i.putCall === 'string' ? i.putCall : null,
});

/** The preview's inputs from the stores, or `null` before the welcome's economics and the cash scale. */
export function previewEnv(account: AccountStore, market: MarketStore): PreviewEnv | null {
  const economics = account.economics();
  const cashDecimals = account.decimals();
  if (economics === null || cashDecimals === null) return null;
  const index = market.indexValue();
  return {
    economics,
    cashDecimals,
    spec: (id) => {
      const i = market.instrument(id);
      return i === undefined ? null : specOf(i);
    },
    prices: {
      index: index === null ? null : exact(index.value),
      mark: (id) => {
        const m = market.mark(id);
        return m === null ? null : exact(m);
      },
    },
  };
}

/** The account as the preview reads it: the collateral view, positions and open orders. */
export function previewAccount(account: AccountStore): PreviewAccount | null {
  const c = account.collateralView();
  if (c === null) return null;
  const sides = (s: unknown): s is PreviewSide => s === 'buy' || s === 'sell';
  return {
    cash: c.cash,
    xyz: c.xyz,
    collateral: c.collateral,
    equity: c.equity,
    mm: c.mm,
    im: c.im,
    positions: new Map(account.positionList().map((p) => [p.instrument, p.lots as bigint])),
    resting: account
      .openOrders()
      .filter((o) => sides(o.side))
      .map((o) => ({
        instrument: o.instrument,
        side: o.side as PreviewSide,
        price: o.price,
        leaves: o.leaves,
      })),
  };
}

function Badge({ what, label }: { what: string; label: string }) {
  return (
    <span className={`${ui.badge} ${ui.needsBackend}`} title={what}>
      {label}
    </span>
  );
}

function Row({
  label,
  value,
  title,
  est = false,
  why,
}: {
  label: string;
  value: string;
  title?: string;
  /** A market order's estimate: "(est.)" after the label, kept on one line. */
  est?: boolean;
  /** What binds the value, after it in the secondary colour: `100 · book depth`. */
  why?: string | undefined;
}) {
  return (
    <div className={`${ui.row} ${styles.estimate}`}>
      <span className={est ? `${ui.secondary} ${styles.estimateLabel}` : ui.secondary}>
        {est ? `${label} (est.)` : label}
      </span>
      <span
        className={est ? `${ui.num} ${styles.estimateValue}` : ui.num}
        {...(title === undefined ? {} : { title })}
      >
        {value}
        {why !== undefined && <span className={ui.secondary}> · {why}</span>}
      </span>
    </div>
  );
}

/** The levels a market order walks: one side of the live book, best first. */
export type WalkLevels = readonly { readonly price: bigint; readonly qty: bigint }[];

/**
 * What a market estimate says when the book holds less than the quantity
 * (QA 85, 86): `for the 1 of 5 the book fills`; `null` for a full fill.
 */
export function bookFills(walk: BookWalk, i: Pick<Instrument, 'lot'>): string | null {
  return walk.filled === walk.wanted
    ? null
    : `for the ${showQuantity(walk.filled as Lots, i.lot)} of ${showQuantity(walk.wanted as Lots, i.lot)} the book fills`;
}

/**
 * A market order's price and size for the estimates (QA 85): the book
 * walk's average as a whole tick against the order (`walkPrice`) and the
 * lots the levels fill; `null` while the quantity does not parse or the
 * side holds nothing.
 */
export function marketTerms(
  levels: WalkLevels | undefined,
  qty: string,
  i: Instrument,
  buy: boolean,
): { price: bigint; qty: Lots; walk: BookWalk } | null {
  let n: Lots;
  try {
    n = parseQuantity(qty, i.lot);
  } catch (e) {
    if (!(e instanceof UnitsError)) throw e;
    return null;
  }
  const walk = walkBook(levels, n, i);
  return walk === null ? null : { price: walkPrice(walk, buy), qty: walk.filled as Lots, walk };
}

/**
 * Which limit binds an order's max size (QA 87): what the side of
 * the book holds, the margin (for a cash-funded buy the cash, for a spot
 * sell the XYZ held), the instrument's max order size, or for a reduce
 * only order the position it can reduce (QA N41).
 */
export type MaxBound = 'book' | 'margin' | 'cash' | 'xyz' | 'order' | 'position';

/** How the ticket names each bound after the size. */
export const MAX_BOUND: Readonly<Record<MaxBound, string>> = {
  book: 'book depth',
  margin: 'margin',
  cash: 'cash',
  xyz: 'XYZ held',
  order: 'max order',
  position: 'position',
};

/** A market order's max size and the limit that binds it (QA 87). */
export interface MarketMax {
  /** The largest size the venue would admit now and the book can fill. */
  readonly qty: bigint;
  /** The limit that binds `qty`. */
  readonly bound: MaxBound;
  /** The largest size the account admits, the book aside (at most the max order size). */
  readonly admitted: bigint;
  /**
   * The check that refuses the next size past `admitted`: the margin, the
   * cash of a cash-funded buy or a spot sell's XYZ; `null` when the max
   * order size stops the search first.
   */
  readonly by: 'margin' | 'cash' | 'xyz' | null;
  /** The lots the side holds. */
  readonly depth: bigint;
  /** The limit in ticks the venue gives a market order now, which it reserves at. */
  readonly limit: bigint;
}

/**
 * What a reduce only order of `side` may still close (QA N41): the
 * position it reduces, less the account's open orders on that side, in
 * lots; 0 when the side does not reduce. The venue holds back only the
 * reduce only ones, which the account view does not tell apart, so this
 * is never more than the venue takes.
 */
export function reducible(
  position: bigint,
  resting: readonly {
    readonly instrument: number;
    readonly side: unknown;
    readonly leaves: bigint;
  }[],
  instrument: number,
  side: OrderSide,
): bigint {
  const held = side === 'sell' ? position : -position;
  const left = resting
    .filter((o) => o.instrument === instrument && o.side === side)
    .reduce((a, o) => a - o.leaves, held);
  return left > 0n ? left : 0n;
}

/**
 * A market order's max size (QA 85, 87): the smaller of what the side of
 * the book holds (a market order's unfilled rest is cancelled) and the
 * largest size the account admits, with the limit that binds. The venue
 * reserves a market order at its collar limit, not at the prices it fills
 * at (`collarLimit`), so the account's limit is searched there, up to the
 * max order size (QA N40: at the walked average it was a size the venue
 * refused). A size that only reduces the position is tested on its loss at
 * the prices it can fill at, as the venue does: its walked average, the
 * rest past the depth at the side's worst price. `null` when the side
 * holds nothing. `test` says what the account admits: the venue's test, or
 * the ticket's with its cushion (QA N44).
 */
export function marketMaxSize(
  env: PreviewEnv,
  acct: PreviewAccount,
  levels: WalkLevels | undefined,
  i: Instrument,
  side: OrderSide,
  test: SizeTest = admission,
): MarketMax | NotHere | null {
  const depth = bookDepth(levels);
  const all = walkBook(levels, depth, i);
  if (levels === undefined || all === null) return null;
  const buy = side === 'buy';
  let best: bigint | null = null;
  let last: bigint | null = null;
  for (const l of levels) {
    if (l.qty <= 0n) continue;
    if (best === null || (buy ? l.price < best : l.price > best)) best = l.price;
    if (last === null || (buy ? l.price > last : l.price < last)) last = l.price;
  }
  if (best === null || last === null) return null;
  const [limit, worst] = [collarLimit(best, side), last];
  const reduces =
    i.kind === 'Spot' ? 0n : reducible(acct.positions.get(i.id) ?? 0n, acct.resting, i.id, side);
  const priceOf = (n: bigint): bigint | null => {
    if (n > reduces) return limit;
    if (n > depth) return walkPrice({ ticks: all.ticks + (n - depth) * worst, filled: n }, buy);
    const w = walkBook(levels, n, i);
    return w === null || w.filled !== n ? null : walkPrice(w, buy);
  };
  const order = { instrument: i.id, side };
  const admitted = maxSizeBy(env, acct, order, i.maxQty, priceOf, test);
  if (typeof admitted !== 'bigint') return admitted;
  // The first size refused says which check refuses it.
  let by: MarketMax['by'] = null;
  if (admitted < i.maxQty) {
    const next = admitted + 1n;
    const p = priceOf(next);
    const a = p === null ? null : test(env, acct, { ...order, price: p, qty: next });
    by =
      typeof a === 'object' && a !== null && a.cash === true
        ? 'cash'
        : i.kind === 'Spot' && !buy
          ? 'xyz'
          : 'margin';
  }
  const cap = depth < i.maxQty ? depth : i.maxQty;
  if (admitted >= cap) {
    return { qty: cap, bound: depth <= i.maxQty ? 'book' : 'order', admitted, by, depth, limit };
  }
  return { qty: admitted, bound: by ?? 'margin', admitted, by, depth, limit };
}

/** The title of a market order's max size: both limits and the one that binds (QA 87). */
export function marketMaxTitle(m: MarketMax, i: Instrument, buy: boolean): string {
  const q = (n: bigint) => showQuantity(n as Lots, i.lot);
  const side = buy ? 'asks' : 'bids';
  const limit = showExact(exactMul(exactInt(m.limit), exact(i.tick)), priceDecimals(i.tick));
  const account =
    m.by === 'cash'
      ? 'the cash'
      : m.by === 'xyz'
        ? 'the XYZ held'
        : m.by === 'margin'
          ? 'the margin'
          : 'the account';
  const binds =
    m.bound === 'order'
      ? `the max order size (${q(i.maxQty)}) binds`
      : m.bound === 'book'
        ? `what the live ${side} hold binds`
        : `${account} binds`;
  const admits =
    m.admitted >= i.maxQty
      ? `${account} admits up to the max order size (${q(i.maxQty)})`
      : `${account} admits ${q(m.admitted)}`;
  return `The largest size the venue would admit now and the book can fill: ${binds}. The ${side} hold ${q(m.depth)}; ${admits}, at the limit the venue gives a market order now, ${limit} (the best ${buy ? 'ask plus' : 'bid less'} ${showQuantity(MARKET_COLLAR as Lots, ONE)} ticks). A market order's unfilled rest is cancelled`;
}

const ONE = '1' as PublishedDecimal;

/** An order's max size: what the ticket's Max size row shows and its Max button enters (QA N40). */
export interface TicketMax {
  readonly qty: bigint;
  /** The limit that binds it, when the row names one. */
  readonly bound: MaxBound | null;
  /** A market order's limits, for the title. */
  readonly market: MarketMax | null;
  /** It leaves `CUSHION_PERCENT` of the margin free: the reserve moves with the mark (QA N44). */
  readonly cushion: boolean;
}

const PERCENT = `${String(CUSHION_PERCENT)}%`;
/** What the Max size row says after a size that leaves the cushion. */
export const CUSHION_TEXT = `${PERCENT} kept`;
/** The cushion in the titles of the row and of the Max button. */
export const CUSHION_TITLE = `${PERCENT} of your available margin is left free, so a small move of the mark does not get the order refused; a larger size can be typed`;

/**
 * The one max size of the ticket (QA N40): at the limit price, the largest
 * size the venue would admit now; for a market order also at most what the
 * book fills; for a reduce only order what it can reduce (QA N41), whatever
 * the book holds. `null` with no price or an empty side. It leaves a
 * cushion of the margin when what the venue reserves moves with the mark
 * (QA N44): the exact limit was refused as soon as the mark moved.
 */
export function ticketMax(
  env: PreviewEnv,
  acct: PreviewAccount,
  i: Instrument,
  side: OrderSide,
  terms: {
    readonly ordType: OrdType;
    /** The limit in ticks; `null` while it does not parse. */
    readonly price: bigint | null;
    readonly levels: WalkLevels | undefined;
    readonly reduceOnly: boolean;
    /** A reduce only order's most, when it closes a leg (ADR 0028): what is left of the leg. */
    readonly room?: bigint | undefined;
  },
): TicketMax | NotHere | null {
  const { ordType, price, levels, reduceOnly } = terms;
  if (reduceOnly) {
    const net = reducible(acct.positions.get(i.id) ?? 0n, acct.resting, i.id, side);
    const room = terms.room ?? net;
    const cap = room < i.maxQty ? room : i.maxQty;
    // Closing a leg past the net position raises the exposure: it needs margin as an opening does.
    if (ordType === 'market' && net < cap) {
      const m = ticketMax(env, acct, i, side, { ordType, price, levels, reduceOnly: false });
      if (m === null || m === 'missing' || (m !== 'venue' && m.qty < cap)) return m;
    }
    // At market the venue clips a loss the account cannot pay, it does not refuse the size.
    const most =
      ordType === 'market' || price === null
        ? cap
        : maxSize(env, acct, { instrument: i.id, side, price }, cap);
    if (most === 'missing') return most;
    const qty = most === 'venue' ? cap : most;
    const bound = qty === room ? 'position' : qty === i.maxQty ? 'order' : 'margin';
    return { qty, bound, market: null, cushion: false };
  }
  const atMarket = ordType === 'market';
  const test: SizeTest = (e, a, o) => cushioned(e, a, o, atMarket);
  // The account binds, with an order whose reserve moves: at the size, or
  // at the next one (the size itself may only reduce the position).
  const cushion = (qty: bigint, at: bigint) =>
    qty < i.maxQty &&
    [qty, qty + 1n].some((n) =>
      reserveMoves(env, acct, { instrument: i.id, side, price: at, qty: n }, atMarket),
    );
  if (atMarket) {
    const m = marketMaxSize(env, acct, levels, i, side, test);
    if (typeof m !== 'object' || m === null) return m;
    const byAccount = m.bound === 'margin' || m.bound === 'cash';
    return { qty: m.qty, bound: m.bound, market: m, cushion: byAccount && cushion(m.qty, m.limit) };
  }
  if (price === null) return null;
  const most = maxSize(env, acct, { instrument: i.id, side, price }, i.maxQty, test);
  return typeof most === 'bigint'
    ? { qty: most, bound: null, market: null, cushion: cushion(most, price) }
    : most;
}

/** What the ticket's estimates and its Max read of the market, so they change together (QA N40). */
export const ticketKeys = (i: Pick<Instrument, 'id'>, atMarket: boolean): string[] => [
  `mark:${String(i.id)}`,
  'reference',
  ...(atMarket ? [`book:${String(i.id)}`, 'connection'] : []),
];

/** The estimate rows of the ticket. */
export function TicketPreview({
  account,
  market,
  i,
  side,
  ordType,
  price,
  qty,
  levels,
  reduceOnly = false,
  closes,
}: {
  account: AccountStore;
  market: MarketStore | undefined;
  i: Instrument;
  side: OrderSide;
  ordType: OrdType;
  price: string;
  qty: string;
  /**
   * A market order's side of the live book (asks for a buy, bids for a
   * sell); `undefined` while it is stale or missing: the estimates walk it.
   */
  levels?: WalkLevels | undefined;
  /** Reduce only: the max size is what the order can reduce. */
  reduceOnly?: boolean;
  /** The leg the order closes (ADR 0028), which bounds the max size. */
  closes?: LegClose | undefined;
}) {
  useStoreKeys(market, ticketKeys(i, ordType === 'market'));
  // Before the welcome nothing is known yet; after it, a server that
  // sends no `economics` does not publish them.
  if (market === undefined || account.decimals() === null) {
    return (
      <div className={`${ui.row} ${styles.estimate}`}>
        <span className={ui.secondary}>Fee · margin</span>
        <span className={ui.muted} title="The session has not been welcomed yet">
          Waiting for the session
        </span>
      </div>
    );
  }
  const env = previewEnv(account, market);
  if (env === null) {
    return (
      <div className={`${ui.row} ${styles.estimate}`}>
        <span className={ui.secondary}>Fee · margin</span>
        <Badge
          what="This server does not publish its fee schedules and margin rule"
          label="Not published"
        />
      </div>
    );
  }
  const d = env.cashDecimals;
  const usdc = (q: bigint) => `${showMoneyExact(quantaExact(q, d))} USDC`;
  const exactText = (q: bigint) => `${showExact(quantaExact(q, d), d)} USDC`;
  const atMarket = ordType === 'market';
  const buy = side === 'buy';
  const terms = atMarket ? marketTerms(levels, qty, i, buy) : null;
  let p: bigint | null = terms?.price ?? null;
  let n: Lots | null = terms?.qty ?? null;
  if (ordType === 'limit') {
    try {
      p = parsePrice(price, i.tick);
      n = parseQuantity(qty, i.lot);
    } catch (e) {
      if (!(e instanceof UnitsError)) throw e;
    }
  }
  const spec = specOf(i);
  const acct = previewAccount(account);
  const empty = bookDepth(levels) === 0n;
  const dash = {
    value: '—',
    title: !atMarket
      ? 'A limit price and a quantity give the estimate'
      : empty
        ? `The book's ${buy ? 'asks are' : 'bids are'} empty or not live: nothing to walk`
        : 'A quantity gives the estimate',
  };
  // Where a market estimate's figures come from: the walked average, and
  // how much of the quantity the book fills when it cannot fill it all.
  const fills = terms === null ? null : bookFills(terms.walk, i);
  const walked =
    terms === null
      ? ''
      : ` at the walked average price ${showExact(
          exactMul(exactInt(terms.price), exact(i.tick)),
          priceDecimals(i.tick),
        )} (to the tick against the order)${fills === null ? '' : `, ${fills}`}`;
  const fee = p === null || n === null ? null : maxFee(env, spec, p, n);
  const verdict =
    p === null || n === null || acct === null
      ? null
      : admission(env, acct, { instrument: i.id, side, price: p, qty: n });
  const most =
    acct === null
      ? null
      : ticketMax(env, acct, i, side, {
          ordType,
          price: atMarket ? null : p,
          levels,
          reduceOnly,
          room: closes && closable(account, i.id, closes.leg, closes.rests),
        });
  const venue = verdict === 'venue' || most === 'venue';
  // A cash-funded buy its cash refuses: the figures are cash, not margin.
  const cashCase = typeof verdict === 'object' && verdict !== null && verdict.cash === true;
  // A risk-reducing order whose loss the account cannot pay (QA N32).
  const lossCase = typeof verdict === 'object' && verdict !== null && verdict.loss === true;
  const scenario = env.economics.margin.rule === SCENARIO_RULE;
  return (
    <>
      <Row
        label="Est. fee"
        {...(fee === null
          ? dash
          : {
              value: usdc(fee),
              title: `${exactText(fee)}, the larger of the maker and taker fee${walked}`,
            })}
      />
      {venue ? (
        <div className={`${ui.row} ${styles.estimate}`}>
          <span className={ui.secondary}>Margin</span>
          <Badge
            what={
              scenario
                ? "Under the scenario rule a portfolio with options needs the venue's repricing: the venue computes the margin when the order arrives"
                : `This client does not repeat the margin rule ${env.economics.margin.rule}: the venue computes it when the order arrives`
            }
            label={
              scenario
                ? 'Margin: computed by the venue (portfolio holds options)'
                : 'Margin: computed by the venue'
            }
          />
        </div>
      ) : verdict === 'reduceOnly' ? (
        <div className={`${ui.row} ${styles.estimate}`}>
          <span className={ui.secondary}>Margin</span>
          <span
            className={ui.sell}
            title="Collateral is below maintenance margin: the venue admits only orders that reduce the position"
          >
            Reduce only
          </span>
        </div>
      ) : (
        <>
          <Row
            label={cashCase ? 'Cash needed' : lossCase ? 'Loss and fee' : 'Initial margin'}
            est={atMarket}
            {...(verdict === null || verdict === 'missing'
              ? dash
              : verdict.exempt
                ? { value: 'None', title: 'Risk reducing, or covered by cash or XYZ' }
                : {
                    value: usdc(verdict.required),
                    title: lossCase
                      ? `${exactText(verdict.required)}: what the order loses against the mark, with its largest fee${walked}`
                      : `${exactText(verdict.required)}${walked}`,
                  })}
          />
          <Row
            label={cashCase ? 'Cash' : lossCase ? 'Collateral' : 'Collateral after'}
            est={atMarket}
            {...(verdict === null || verdict === 'missing'
              ? dash
              : verdict.exempt
                ? {
                    value: '—',
                    title: cashCase
                      ? 'Risk reducing or covered: no cash check'
                      : 'Risk reducing: no margin check',
                  }
                : {
                    value: verdict.admitted
                      ? usdc(verdict.available)
                      : `${usdc(verdict.available)} · short`,
                    title: cashCase
                      ? `${exactText(verdict.available)}: the account's cash, short of the order's cost and largest fee with its resting buys`
                      : lossCase
                        ? `${exactText(verdict.available)}: what the account has to pay that loss, less the losses of its resting orders. A reducing order that costs more is refused; a market, IOC or FOK order trades only at prices the account can pay`
                        : `${exactText(verdict.available)}: collateral with the order filled ${atMarket ? walked.trimStart() : 'at its limit'}, less its largest fee and the cash reserved`,
                  })}
          />
          <Row
            label="Max size"
            est={atMarket}
            {...(most === null || most === 'missing'
              ? atMarket && !empty
                ? { value: '—', title: 'The margin data or a mark is not here yet' }
                : dash
              : {
                  value: showQuantity(most.qty as Lots, i.lot),
                  why:
                    [
                      ...(most.bound === null ? [] : [MAX_BOUND[most.bound]]),
                      ...(most.cushion ? [CUSHION_TEXT] : []),
                    ].join(', ') || undefined,
                  title: `${
                    most.market !== null
                      ? marketMaxTitle(most.market, i, buy)
                      : closes !== undefined
                        ? `What this order can close of your ${closes.leg} position${closes.rests ? ', less the resting orders that close it' : ''}`
                        : reduceOnly
                          ? 'Reduce only: the position this side can reduce, less your open orders on this side'
                          : 'The largest size the venue would admit now at this price'
                  }${most.cushion ? `. ${CUSHION_TITLE}` : ''}`,
                })}
          />
        </>
      )}
    </>
  );
}

/**
 * The estimated liquidation price (XM8-14), shown only for an account whose
 * one margined position is a future or perpetual (no option, no second
 * linear position): there the price is exact from the collateral view, the
 * mark and the maintenance rate. `only`, when given, limits it to that
 * instrument (a positions row).
 */
export function LiquidationPrice({
  account,
  market,
  only,
}: {
  account: AccountStore;
  market: MarketStore;
  only?: InstrumentId;
}) {
  const none = (why: string) => <span title={why}>—</span>;
  const env = previewEnv(account, market);
  const c = account.collateralView();
  if (env === null || c === null)
    return none('The fee and margin parameters or the margin data are not here yet');
  const margined = account
    .positionList()
    .filter((p) => p.lots !== 0n)
    .map((p) => ({ p, i: market.instrument(p.instrument) }))
    .filter(({ i }) => i === undefined || i.kind !== 'Spot');
  const lone = margined.length === 1 ? margined[0] : undefined;
  if (
    lone === undefined ||
    lone.i === undefined ||
    (lone.i.kind !== 'Future' && lone.i.kind !== 'Perpetual')
  ) {
    return none(
      'Shown for one futures or perpetual position held alone; with options or several positions the venue computes it on the whole portfolio',
    );
  }
  if (only !== undefined && lone.i.id !== only) return none('Another position is held');
  const mark = market.mark(lone.i.id);
  if (mark === null) return none('No mark yet');
  const x = liquidationPrice(env, specOf(lone.i), lone.p.lots, c.collateral, exact(mark));
  if (x === null) return none('This position does not reach maintenance at any positive price');
  // As the orders table writes a price: the tick's decimals, at least two, grouped.
  const scale = priceDecimals(lone.i.tick);
  return (
    <span
      className={ui.num}
      title={`est. ${showExact(x, exact(lone.i.tick).scale + 2)}: where collateral meets maintenance margin, from the latest margin data and mark`}
    >
      {showExact(x, scale)} est.
    </span>
  );
}
