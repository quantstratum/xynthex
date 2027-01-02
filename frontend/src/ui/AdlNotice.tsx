// The notice of an auto-deleveraging (ADL) close: the venue closed a
// position of this account, at a price it did not choose, and cancelled its
// orders there. It stays until it is dismissed (`store/adlBook.ts`), on
// every screen; the same closes are lines of Account events.

import { useEffect, useId, useState, useSyncExternalStore } from 'react';
import type { OrdersClient } from '../client/orders';
import {
  adlGroups,
  dismissAdl,
  onAdlChange,
  openCloses,
  readAdlText,
  recordAdl,
  type AdlGroup,
} from '../store/adlBook';
import type { MarketStore } from '../store/market';
import {
  exact,
  exactDiv,
  exactMul,
  priceDecimals,
  quantaExact,
  quantityExact,
  showExact,
  showQuantity,
  type Lots,
} from '../units';
import styles from './AdlNotice.module.css';
import { useStoreKey } from './hooks';
import { useOrdersVersion } from './RunStates';
import { useAccount } from './Trading';
import ui from './ui.module.css';

/** The positions the notice lists until "Show all". */
export const NOTICE_POSITIONS = 5;

/** "XYZ-PERP long": a position, or a leg of a hedged account. */
const positionName = (g: AdlGroup): string =>
  g.held === null ? `${g.symbol} position` : `${g.symbol} ${g.held}`;

/**
 * "at 1,003.42, the mark price". The report carries the cash and no price,
 * so this is the cash over the quantity, rounded as prices are shown.
 */
function priceText(g: AdlGroup): string {
  const { tick, lot, contractSize, decimals } = g.last;
  const price = exactDiv(
    quantaExact(g.cash, decimals),
    exactMul(quantityExact(g.lots, lot), exact(contractSize)),
    priceDecimals(tick),
  );
  if (price === null) return '';
  const average = g.count > 1 ? ' on average' : '';
  const mark =
    g.atMark === g.count
      ? ', the mark price'
      : g.atMark === 0
        ? ', not the mark price'
        : ', partly at the mark price';
  return ` at ${showExact(price, priceDecimals(tick))}${average}${mark}`;
}

const abs = (v: bigint): bigint => (v < 0n ? -v : v);

/** "; 2.00 left". A hedged account's report has the net only: nothing is said of the leg. */
function leftText(g: AdlGroup): string {
  const { position, lot, leg } = g.last;
  if (leg) return '';
  if (position === 0n) return '; none left';
  return `; ${showQuantity(abs(position) as Lots, lot)} left`;
}

const quantity = (g: AdlGroup): string => showQuantity(g.lots as Lots, g.last.lot);

/**
 * What was closed. Of several positions, how many and the last one: it is
 * what a screen reader hears of each new close, without the list.
 */
export function adlLead(groups: readonly AdlGroup[]): string {
  const [g] = groups;
  if (g === undefined) return '';
  if (groups.length > 1) {
    return `Auto-deleveraging (ADL) closed all or part of ${String(groups.length)} of your positions. Last: ${quantity(g)} of your ${positionName(g)}.`;
  }
  return `Auto-deleveraging (ADL) closed ${quantity(g)} of your ${positionName(g)}${priceText(g)}${leftText(g)}.`;
}

/** A position of the list: "XYZ-PERP long: 3.00 at 1,003.42, the mark price; 2.00 left". */
export const adlItem = (g: AdlGroup): string =>
  `${positionName(g)}: ${quantity(g)}${priceText(g)}${leftText(g)}`;

/** What else it did, and what to look at. */
export function adlEffect(groups: readonly AdlGroup[]): string {
  const symbols = new Set(groups.map((g) => g.symbol));
  const where = symbols.size === 1 ? String(groups[0]?.symbol) : 'these instruments';
  const hedge =
    groups.length === 1 ? 'If this position was a hedge' : 'If one of these positions was a hedge';
  return `Any open orders you had on ${where} were cancelled. ${hedge}, the rest of your portfolio may now be unhedged: check your positions.`;
}

export function AdlNotice({
  orders,
  market,
  hidden = false,
}: {
  orders: OrdersClient;
  market: MarketStore;
  /** Behind the sealing card: not shown, still kept. */
  hidden?: boolean;
}) {
  useOrdersVersion(orders);
  const events = useAccount(orders.account, 'events');
  const instruments = useStoreKey(market, 'instruments');
  const account = orders.accountId();
  const run = orders.runId();
  const decimals = orders.account.decimals();
  useEffect(() => {
    if (account === null || run === null || decimals === null) return;
    recordAdl(account, run, decimals, orders.account.adlCloses(), (id) => market.instrument(id));
  }, [account, run, decimals, orders, market, events, instruments]);
  const text = useSyncExternalStore(onAdlChange, () =>
    account === null ? '' : readAdlText(account),
  );
  const closes = hidden ? [] : openCloses(text);
  const groups = adlGroups(closes);
  const [all, setAll] = useState(false);
  const listId = useId();
  const folds = groups.length > NOTICE_POSITIONS;
  // Dismissed, here or in another tab: the next notice starts folded.
  if (all && !folds) setAll(false);
  const shown = all ? groups : groups.slice(0, NOTICE_POSITIONS);
  const any = account !== null && groups.length > 0;
  return (
    // Named only while there is one: a region of the page, not an empty one.
    <section
      className={any ? `${ui.notice} ${styles.adl}` : undefined}
      aria-label={any ? 'auto-deleveraging' : undefined}
    >
      <div className={styles.text}>
        {/* Always mounted and filled later, so a close is announced. Not atomic: of
            a later close only the sentence that changes is read. The list and the
            buttons stay out of it. */}
        <div
          className={styles.status}
          role="status"
          aria-atomic="false"
          aria-label="positions closed by auto-deleveraging"
        >
          {any && (
            <>
              <strong>{adlLead(groups)}</strong>
              <span>{adlEffect(groups)}</span>
            </>
          )}
        </div>
        {groups.length > 1 && any && (
          // Open, it scrolls on its own: the notice never takes the screen.
          <div
            id={listId}
            className={all ? styles.all : undefined}
            role="group"
            aria-label="closed positions"
            tabIndex={all ? 0 : undefined}
          >
            <ul>
              {shown.map((g) => (
                <li key={g.key}>{adlItem(g)}</li>
              ))}
            </ul>
          </div>
        )}
      </div>
      {any && (
        // Beside the words, so that neither moves as the list opens.
        <div className={styles.actions}>
          {folds && (
            <button
              type="button"
              className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
              aria-expanded={all}
              aria-controls={listId}
              onClick={() => {
                setAll(!all);
              }}
            >
              {all ? 'Show fewer' : `Show all ${String(groups.length)}`}
            </button>
          )}
          <button
            type="button"
            className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
            onClick={() => {
              dismissAdl(account, closes);
              // The button goes with the notice: the focus goes to the screen's
              // heading, not to the start of the page.
              const heading = document.querySelector<HTMLElement>('main h1');
              if (heading === null) return;
              if (!heading.hasAttribute('tabindex')) heading.tabIndex = -1;
              heading.focus();
            }}
          >
            Dismiss
          </button>
        </div>
      )}
    </section>
  );
}
