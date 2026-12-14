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
  type PreviewAccount,
  type PreviewEnv,
  type PreviewSide,
  type PreviewSpec,
} from '../store/preview';
import {
  exact,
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

function Row({ label, value, title }: { label: string; value: string; title?: string }) {
  return (
    <div className={`${ui.row} ${styles.estimate}`}>
      <span className={ui.secondary}>{label}</span>
      <span className={ui.num} {...(title === undefined ? {} : { title })}>
        {value}
      </span>
    </div>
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
}: {
  account: AccountStore;
  market: MarketStore | undefined;
  i: Instrument;
  side: OrderSide;
  ordType: OrdType;
  price: string;
  qty: string;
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
  let p: bigint | null = null;
  let n: Lots | null = null;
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
  const dash = { value: '—', title: 'A limit price and a quantity give the estimate' };
  const fee = p === null || n === null ? null : maxFee(env, spec, p, n);
  const verdict =
    p === null || n === null || acct === null
      ? null
      : admission(env, acct, { instrument: i.id, side, price: p, qty: n });
  const most =
    p === null || acct === null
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
              title: `${exactText(fee)}, the larger of the maker and taker fee`,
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
            {...(verdict === null || verdict === 'missing'
              ? dash
              : verdict.exempt
                ? { value: 'None', title: 'Risk reducing, or covered by cash or XYZ' }
                : { value: usdc(verdict.required), title: exactText(verdict.required) })}
          />
          <Row
            label={cashCase ? 'Cash' : 'Collateral after'}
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
                      : `${exactText(verdict.available)}: collateral with the order filled at its limit, less its largest fee and the cash reserved`,
                  })}
          />
          <Row
            label="Max size"
            {...(most === null || most === 'missing'
              ? dash
              : {
                  value: showQuantity(most as Lots, i.lot),
                  title: 'The largest size the venue would admit now at this price',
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
