import { useEffect, useState } from 'react';
import type { Instrument, MarketStore } from '../store/market';
import { priceDecimals, showPrice, showPublished, type Ticks } from '../units';
import type { OrderSide } from '../wire/orders';
import { useStoreKey } from './hooks';
import styles from './PhoneTradeBar.module.css';
import ui from './ui.module.css';

/** Whether any of the element `id` is on screen; read again for another `key`. */
function useOnScreen(id: string, key: string): boolean {
  const [shown, setShown] = useState(false);
  useEffect(() => {
    const el = document.getElementById(id);
    if (el === null || typeof IntersectionObserver === 'undefined') return;
    const seen = new IntersectionObserver((entries) => {
      const last = entries[entries.length - 1];
      if (last !== undefined) setShown(last.isIntersecting);
    });
    seen.observe(el);
    return () => {
      seen.disconnect();
    };
  }, [id, key]);
  return shown;
}

/** What a press on the chain asked for: the contract, and with Bid or Ask its side and price. */
export interface ChainPick {
  readonly side: OrderSide;
  readonly price: Ticks;
}

/**
 * Where the chain's ticket is under its table (QA N103), a press on a price
 * is answered here: the contract, what the ticket now holds, and the way to
 * it. The bar goes while the ticket is in view.
 */
export function ChainTicketBar({
  store,
  instrument: i,
  ticketId,
  picked,
  onSeen,
}: {
  store: MarketStore;
  instrument: Instrument;
  ticketId: string;
  /** The Bid or Ask pressed last, until the ticket has been in view. */
  picked: ChainPick | null;
  onSeen: () => void;
}) {
  useStoreKey(store, `mark:${String(i.id)}`);
  const shown = useOnScreen(ticketId, String(i.id));
  // In the ticket its side and price may change: the bar no longer says them.
  useEffect(() => {
    if (shown) onSeen();
  }, [shown, onSeen]);
  if (shown) return null;
  const mark = store.mark(i.id);
  return (
    <section className={`${styles.bar} ${styles.contractBar}`} aria-label="selected contract">
      <p className={styles.contract}>
        <span className={styles.symbol}>{i.symbol}</span>
        <span className={`${ui.caption} ${ui.secondary}`}>
          {picked === null ? (
            <>
              Mark{' '}
              <span className={ui.num}>
                {mark === null ? '—' : showPublished(mark, priceDecimals(i.tick))}
              </span>
            </>
          ) : (
            <span className={picked.side === 'buy' ? ui.buy : ui.sell}>
              {picked.side === 'buy' ? 'Buy' : 'Sell'} at{' '}
              <span className={ui.num}>{showPrice(picked.price, i.tick)}</span>
            </span>
          )}
        </span>
      </p>
      <button
        type="button"
        className={`${ui.button} ${ui.large}`}
        onClick={() => {
          const ticket = document.getElementById(ticketId);
          ticket?.focus({ preventScroll: true });
          ticket?.scrollIntoView({ block: 'start' });
        }}
      >
        Open ticket
      </button>
    </section>
  );
}

/**
 * A phone's Trade screen scrolls the chart, the account and the book
 * before the ticket: Buy and Sell stay at the bottom and lead to it. The
 * bar goes while the ticket is in view, whose own Send stands there.
 */
export function PhoneTradeBar({
  ticketId,
  onSide,
}: {
  ticketId: string;
  onSide: (side: OrderSide) => void;
}) {
  const ticketShown = useOnScreen(ticketId, '');
  // The room under the page stays, so nothing moves as the bar comes and goes.
  if (ticketShown) return <div className={styles.room} />;
  return (
    <>
      <div className={styles.room} />
      <section className={styles.bar} aria-label="go to the order ticket">
        <button
          type="button"
          className={`${ui.button} ${ui.large} ${ui.buyButton}`}
          onClick={() => {
            onSide('buy');
          }}
        >
          Buy
        </button>
        <button
          type="button"
          className={`${ui.button} ${ui.large} ${ui.sellButton}`}
          onClick={() => {
            onSide('sell');
          }}
        >
          Sell
        </button>
      </section>
    </>
  );
}
