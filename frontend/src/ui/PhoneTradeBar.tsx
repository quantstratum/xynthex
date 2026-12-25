import { useEffect, useState } from 'react';
import type { OrderSide } from '../wire/orders';
import styles from './PhoneTradeBar.module.css';
import ui from './ui.module.css';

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
  const [ticketShown, setTicketShown] = useState(false);
  useEffect(() => {
    const ticket = document.getElementById(ticketId);
    if (ticket === null || typeof IntersectionObserver === 'undefined') return;
    const seen = new IntersectionObserver((entries) => {
      const last = entries[entries.length - 1];
      if (last !== undefined) setTicketShown(last.isIntersecting);
    });
    seen.observe(ticket);
    return () => {
      seen.disconnect();
    };
  }, [ticketId]);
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
