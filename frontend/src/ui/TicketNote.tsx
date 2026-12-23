// What the line under Send says when nothing stops the order and its limit
// is not far from the market: a market order the price band stops (QA N39),
// or an order that takes the margin whole, as Max does (QA N40). It follows
// the mark and the book by itself, so the ticket does not render with them.

import type { AccountStore } from '../store/account';
import type { Instrument, MarketStore } from '../store/market';
import { admission } from '../store/preview';
import { bandEdge, beyondBand, priceBand, type PriceBand } from '../store/priceBand';
import {
  exact,
  exactCmp,
  exactInt,
  parsePrice,
  parseQuantity,
  ratioOf,
  showExact,
  showPrice,
  UnitsError,
  type Ticks,
} from '../units';
import type { OrderSide, OrdType } from '../wire/orders';
import { useStoreKeys } from './hooks';
import { Icon } from './Icon';
import {
  marketTerms,
  previewAccount,
  previewEnv,
  ticketKeys,
  type WalkLevels,
} from './TicketPreview';
import styles from './Trading.module.css';

/** The band of `i` at its last mark, or `null` while there is none. */
export function instrumentBand(market: MarketStore, i: Instrument): PriceBand | null {
  const mark = market.mark(i.id);
  if (mark === null) return null;
  const index = market.indexValue();
  return priceBand(
    typeof i.kind === 'string' ? i.kind : 'unknown',
    exact(mark),
    index === null ? null : exact(index.value),
    i.tick,
  );
}

/** A market order that needs a level beyond the band: where it stops. `null` when it does not. */
export function marketBandNote(
  band: PriceBand | null,
  levels: WalkLevels | undefined,
  lots: bigint,
  i: Instrument,
  side: OrderSide,
): string | null {
  if (band === null || levels === undefined) return null;
  let left = lots;
  for (const l of levels) {
    if (left <= 0n) return null;
    if (l.qty > 0n && beyondBand(band, side, l.price)) {
      const edge = showPrice(bandEdge(band, side) as Ticks, i.tick);
      return `Fills only ${side === 'buy' ? 'up' : 'down'} to ${edge}, where the price band ends: the rest is cancelled`;
    }
    left -= l.qty;
  }
  return null;
}

/** The share of the margin, in percent, from which an order is said to take it whole. */
export const MARGIN_WARN_PERCENT = 90n;

/**
 * An order whose initial margin takes MARGIN_WARN_PERCENT of the collateral
 * left after it, or more than there is. `null` for an order that needs no
 * margin (a reduction, a buy paid in cash), or one that leaves some.
 */
export function marginNote(verdict: ReturnType<typeof admission> | null): string | null {
  if (verdict === null || typeof verdict === 'string') return null;
  const { admitted, exempt, required, available } = verdict;
  if (exempt || required <= 0n || verdict.cash === true || verdict.loss === true) return null;
  if (!admitted) return 'Needs more margin than you have: the venue refuses it';
  const share = ratioOf(required, available, 100n, 1);
  if (share === null || exactCmp(share, exactInt(MARGIN_WARN_PERCENT)) < 0) return null;
  return `Uses ${showExact(share, 1)}% of your margin: little is left if the price moves against it`;
}

export function TicketNote({
  account,
  market,
  i,
  side,
  ordType,
  price,
  qty,
}: {
  account: AccountStore;
  market: MarketStore;
  i: Instrument;
  side: OrderSide;
  ordType: OrdType;
  price: string;
  qty: string;
}) {
  const atMarket = ordType === 'market';
  useStoreKeys(market, ticketKeys(i, atMarket));
  const book = atMarket && market.connectionState() === 'open' ? market.book(i.id) : undefined;
  const levels = side === 'buy' ? book?.asks : book?.bids;
  const text = ((): string | null => {
    let p: bigint;
    let n: bigint;
    if (atMarket) {
      const terms = marketTerms(levels, qty, i, side === 'buy');
      if (terms === null) return null;
      const stops = marketBandNote(instrumentBand(market, i), levels, terms.walk.wanted, i, side);
      if (stops !== null) return stops;
      [p, n] = [terms.price, terms.qty];
    } else {
      try {
        [p, n] = [parsePrice(price, i.tick), parseQuantity(qty, i.lot)];
      } catch (e) {
        if (e instanceof UnitsError) return null;
        throw e;
      }
    }
    const env = previewEnv(account, market);
    const acct = previewAccount(account);
    if (env === null || acct === null) return null;
    return marginNote(admission(env, acct, { instrument: i.id, side, price: p, qty: n }));
  })();
  if (text === null) return null;
  return (
    <span className={styles.fieldWarn} title={text}>
      <Icon name="warning" size={12} /> {text}
    </span>
  );
}
