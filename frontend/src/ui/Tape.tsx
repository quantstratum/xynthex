import { useId, memo, useState, useSyncExternalStore } from 'react';
import type { OrdersClient } from '../client/orders';
import type { MarketStore, TradeView } from '../store/market';
import { formatSimTime, type PublishedDecimal, showPrice, showQuantity } from '../units';
import type { InstrumentId } from '../wire/messages';
import { underlyingStep } from './contract';
import { useStoreKey } from './hooks';
import { onTabKeys, tabProps } from './tabs';
import styles from './Book.module.css';
import ui from './ui.module.css';
import { emptyReports, FILLS_UNSEEN } from './RunStates';

/** Trades shown (the store keeps `TRADES_KEPT`). */
export const TAPE_ROWS = 50;

/** The time of day of a simulated instant (UTC), to the millisecond where the column has room for it (QA N107). */
function Clock({ t }: { t: bigint }) {
  const text = formatSimTime(t).slice(11);
  return (
    <>
      {text.slice(0, 8)}
      <span className={styles.millis}>{text.slice(8)}</span>
    </>
  );
}

const TapeRow = memo(function TapeRow({
  trade,
  tick,
  lot,
}: {
  trade: TradeView;
  tick: PublishedDecimal;
  lot: PublishedDecimal;
}) {
  const buy = trade.takerSide === 'bid';
  return (
    <tr className={buy ? ui.buy : ui.sell}>
      <td>
        {buy ? '▲' : '▼'} {showPrice(trade.price, tick)}
      </td>
      <td className={ui.secondary}>{showQuantity(trade.qty, lot)}</td>
      <td className={ui.muted} title={formatSimTime(trade.eventT)}>
        <Clock t={trade.eventT} />
      </td>
    </tr>
  );
});

/** Your own fills on the instrument, newest first. */
function Mine({
  orders,
  id,
  tick,
  lot,
}: {
  orders: OrdersClient;
  id: InstrumentId;
  tick: PublishedDecimal;
  lot: PublishedDecimal;
}) {
  useSyncExternalStore(
    (l) => orders.account.subscribe('events', l),
    () => orders.account.version('events'),
  );
  // The replay's end (the history loaded) is a session change.
  useSyncExternalStore(
    (l) => orders.account.subscribe('session', l),
    () => orders.account.version('session'),
  );
  const fills = orders.account.runFills(id).slice(-TAPE_ROWS).reverse();
  if (fills.length === 0) {
    return (
      <tbody>
        <tr>
          <td colSpan={3} className={ui.muted}>
            {emptyReports(orders, 'No fills of yours on this instrument', FILLS_UNSEEN)}
          </td>
        </tr>
      </tbody>
    );
  }
  return (
    <tbody>
      {fills.map((f) => (
        <tr key={f.acctSeq.toString()} className={f.side === 'buy' ? ui.buy : ui.sell}>
          <td>
            {f.side === 'buy' ? '▲' : '▼'} {showPrice(f.price, tick)}
          </td>
          <td className={ui.secondary}>{showQuantity(f.qty, lot)}</td>
          <td className={ui.muted} title={formatSimTime(f.t)}>
            <Clock t={f.t} />
          </td>
        </tr>
      ))}
    </tbody>
  );
}

/** The trade tape of an instrument, newest first, simulated times (UTC). */
export function Tape({
  store,
  id,
  orders,
}: {
  store: MarketStore;
  id: InstrumentId;
  orders?: OrdersClient;
}) {
  useStoreKey(store, `trades:${id}`);
  useStoreKey(store, `instrument:${id}`);
  const [mine, setMine] = useState(false);
  const panel = useId();
  const instrument = store.instrument(id);
  const trades = store.trades(id).slice(0, TAPE_ROWS);
  // Quantities in the underlying, as the book shows them (a future's
  // contracts of 0.01 XYZ read in XYZ, not in contracts).
  const step = instrument === undefined ? undefined : underlyingStep(instrument);
  const tab = (on: boolean, label: string) => (
    <button
      type="button"
      className={ui.tab}
      {...tabProps(mine === on, panel)}
      onClick={() => {
        setMine(on);
      }}
    >
      {label}
    </button>
  );
  return (
    <section className={`${ui.panel} ${styles.tape}`} aria-label="trade tape">
      {/* The visible "Trades" is a tab, not a title: the heading is for screen readers. */}
      <h2 className={ui.srOnly}>Trade tape</h2>
      <div className={ui.tabs} role="tablist" aria-label="tape view" onKeyDown={onTabKeys}>
        {tab(false, 'Trades')}
        {orders !== undefined && tab(true, 'Mine')}
      </div>
      <div
        className={styles.tapeRows}
        id={panel}
        role="tabpanel"
        // It scrolls: a Tab stop of its own (Safari does not make one).
        tabIndex={0}
        aria-label={mine ? 'tape: mine' : 'tape: trades'}
      >
        {instrument === undefined ? (
          <p className={ui.empty}>No trades yet.</p>
        ) : (
          <table className={styles.table}>
            <thead>
              <tr>
                <th>
                  Price <span className={styles.unit}>{instrument.quote ?? ''}</span>
                </th>
                <th>
                  Qty <span className={styles.unit}>{instrument.underlying ?? ''}</span>
                </th>
                <th>Sim time</th>
              </tr>
            </thead>
            {mine && orders !== undefined ? (
              <Mine orders={orders} id={id} tick={instrument.tick} lot={step ?? instrument.lot} />
            ) : (
              <tbody>
                {trades.map((t) => (
                  <TapeRow
                    key={t.tradeId.toString()}
                    trade={t}
                    tick={instrument.tick}
                    lot={step ?? instrument.lot}
                  />
                ))}
              </tbody>
            )}
          </table>
        )}
        {instrument !== undefined && trades.length === 0 && !mine && (
          <p className={ui.empty}>No trades yet.</p>
        )}
      </div>
    </section>
  );
}
