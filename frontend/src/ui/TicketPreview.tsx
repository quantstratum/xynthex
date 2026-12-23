// The order ticket's pre-trade estimates (XM8-14): the fee, the initial
// margin after the order, the collateral after it and the largest size
// the venue would admit, from the run's published fee schedules and margin
// rule (`store/preview.ts`). Estimates: the venue decides at its own
// instant, on its own marks.

import type { AccountStore } from '../store/account';
import type { Instrument, MarketStore } from '../store/market';
import {
  admission,
  liquidationPrice,
  maxFee,
  SCENARIO_RULE,
  maxSize,
  maxSizeBy,
  type NotHere,
  type PreviewAccount,
  type PreviewEnv,
  type PreviewSide,
  type PreviewSpec,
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
} from '../units';
import { bookDepth, walkBook, walkPrice, type BookWalk } from '../store/pnl';
import type { InstrumentId } from '../wire/messages';
import type { OrderSide, OrdType } from '../wire/orders';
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
 * Which limit binds a market order's max size (QA 87): what the side of
 * the book holds, the margin (for a cash-funded buy the cash, for a spot
 * sell the XYZ held), or the instrument's max order size.
 */
export type MaxBound = 'book' | 'margin' | 'cash' | 'xyz' | 'order';

/** How the ticket names each bound after the size. */
export const MAX_BOUND: Readonly<Record<MaxBound, string>> = {
  book: 'book depth',
  margin: 'margin',
  cash: 'cash',
  xyz: 'XYZ held',
  order: 'max order',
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
  /** The side's worst price in ticks: a size past the depth takes its rest there. */
  readonly worst: bigint;
}

/**
 * A market order's max size (QA 85, 87): the smaller of what the side of
 * the book holds (a market order's unfilled rest is cancelled) and the
 * largest size the account admits, with the limit that binds. The
 * account's limit is searched up to the max order size, each size at its
 * own walked average; a size past the depth is priced as if its rest
 * filled at the side's worst price (the client does not know the venue's
 * collar), so it is the margin the book's own prices allow. `null` when
 * the side holds nothing.
 */
export function marketMaxSize(
  env: PreviewEnv,
  acct: PreviewAccount,
  levels: WalkLevels | undefined,
  i: Instrument,
  side: OrderSide,
): MarketMax | NotHere | null {
  const depth = bookDepth(levels);
  const all = walkBook(levels, depth, i);
  if (levels === undefined || all === null) return null;
  const buy = side === 'buy';
  let worst: bigint | null = null;
  for (const l of levels) {
    if (l.qty > 0n && (worst === null || (buy ? l.price > worst : l.price < worst)))
      worst = l.price;
  }
  if (worst === null) return null;
  const last = worst;
  const priceOf = (n: bigint): bigint | null => {
    if (n > depth) return walkPrice({ ticks: all.ticks + (n - depth) * last, filled: n }, buy);
    const w = walkBook(levels, n, i);
    return w === null || w.filled !== n ? null : walkPrice(w, buy);
  };
  const order = { instrument: i.id, side };
  const admitted = maxSizeBy(env, acct, order, i.maxQty, priceOf);
  if (typeof admitted !== 'bigint') return admitted;
  // The first size refused says which check refuses it.
  let by: MarketMax['by'] = null;
  if (admitted < i.maxQty) {
    const next = admitted + 1n;
    const p = priceOf(next);
    const a = p === null ? null : admission(env, acct, { ...order, price: p, qty: next });
    by =
      typeof a === 'object' && a !== null && a.cash === true
        ? 'cash'
        : i.kind === 'Spot' && !buy
          ? 'xyz'
          : 'margin';
  }
  const cap = depth < i.maxQty ? depth : i.maxQty;
  if (admitted >= cap) {
    return { qty: cap, bound: depth <= i.maxQty ? 'book' : 'order', admitted, by, depth, worst };
  }
  return { qty: admitted, bound: by ?? 'margin', admitted, by, depth, worst };
}

/** The title of a market order's max size: both limits and the one that binds (QA 87). */
export function marketMaxTitle(m: MarketMax, i: Instrument, buy: boolean): string {
  const q = (n: bigint) => showQuantity(n as Lots, i.lot);
  const side = buy ? 'asks' : 'bids';
  const worst = showExact(exactMul(exactInt(m.worst), exact(i.tick)), priceDecimals(i.tick));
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
  return `The largest size the venue would admit now and the book can fill: ${binds}. The ${side} hold ${q(m.depth)}; ${admits}, each size at its average price walking the ${side} and, past what they hold, the rest at their worst price ${worst}. A market order's unfilled rest is cancelled`;
}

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
}) {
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
  const marketMost = acct === null || !atMarket ? null : marketMaxSize(env, acct, levels, i, side);
  const bound = typeof marketMost === 'object' ? marketMost : null;
  const most =
    acct === null
      ? null
      : atMarket
        ? (bound?.qty ?? (marketMost as NotHere | null))
        : p === null
          ? null
          : maxSize(env, acct, { instrument: i.id, side, price: p }, i.maxQty);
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
                ? { value: '—', title: 'The collateral view or a mark is not here yet' }
                : dash
              : {
                  value: showQuantity(most as Lots, i.lot),
                  why: bound === null ? undefined : MAX_BOUND[bound.bound],
                  title:
                    bound === null
                      ? 'The largest size the venue would admit now at this price'
                      : marketMaxTitle(bound, i, buy),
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
    return none('The fee and margin parameters or the collateral view are not here yet');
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
      title={`est. ${showExact(x, exact(lone.i.tick).scale + 2)}: where collateral meets maintenance margin, from the last collateral view and mark`}
    >
      {showExact(x, scale)} est.
    </span>
  );
}
