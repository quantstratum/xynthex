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
}: {
  label: string;
  value: string;
  title?: string;
  /** A market order's estimate: "(est.)" after the label, kept on one line. */
  est?: boolean;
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
      </span>
    </div>
  );
}

/** The levels a market order walks: one side of the live book, best first. */
export type WalkLevels = readonly { readonly price: bigint; readonly qty: bigint }[];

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
 * A market order's max size (QA 85): the largest size the gate admits
 * with each size at its own walked average, up to what the side holds (a
 * market order's unfilled rest is cancelled) and the max order size.
 */
export function marketMaxSize(
  env: PreviewEnv,
  acct: PreviewAccount,
  levels: WalkLevels | undefined,
  i: Instrument,
  side: OrderSide,
): bigint | 'venue' | 'missing' | null {
  const depth = bookDepth(levels);
  if (depth === 0n) return null;
  const buy = side === 'buy';
  return maxSizeBy(
    env,
    acct,
    { instrument: i.id, side },
    depth < i.maxQty ? depth : i.maxQty,
    (n) => {
      const w = walkBook(levels, n, i);
      return w === null || w.filled !== n ? null : walkPrice(w, buy);
    },
  );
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
  const walked =
    terms === null
      ? ''
      : ` at the walked average price ${showExact(
          exactMul(exactInt(terms.price), exact(i.tick)),
          priceDecimals(i.tick),
        )} (to the tick against the order)${
          terms.walk.filled === terms.walk.wanted
            ? ''
            : `, for the ${showQuantity(terms.qty, i.lot)} of ${showQuantity(terms.walk.wanted as Lots, i.lot)} the book fills`
        }`;
  const fee = p === null || n === null ? null : maxFee(env, spec, p, n);
  const verdict =
    p === null || n === null || acct === null
      ? null
      : admission(env, acct, { instrument: i.id, side, price: p, qty: n });
  const most =
    acct === null
      ? null
      : atMarket
        ? marketMaxSize(env, acct, levels, i, side)
        : p === null
          ? null
          : maxSize(env, acct, { instrument: i.id, side, price: p }, i.maxQty);
  const venue = verdict === 'venue' || most === 'venue';
  // A cash-funded buy its cash refuses: the figures are cash, not margin.
  const cashCase = typeof verdict === 'object' && verdict !== null && verdict.cash === true;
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
            label={cashCase ? 'Cash needed' : 'Initial margin'}
            est={atMarket}
            {...(verdict === null || verdict === 'missing'
              ? dash
              : verdict.exempt
                ? { value: 'None', title: 'Risk reducing, or covered by cash or XYZ' }
                : {
                    value: usdc(verdict.required),
                    title: `${exactText(verdict.required)}${walked}`,
                  })}
          />
          <Row
            label={cashCase ? 'Cash' : 'Collateral after'}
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
                  title: atMarket
                    ? `The largest size the venue would admit now, each size at its average price walking the live ${buy ? 'asks' : 'bids'}, up to what they hold (${showQuantity(bookDepth(levels) as Lots, i.lot)}): a market order's unfilled rest is cancelled`
                    : 'The largest size the venue would admit now at this price',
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
