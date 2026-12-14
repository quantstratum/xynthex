import type { MarketStore } from '../store/market';
import type { InstrumentId } from '../wire/messages';
import { SeriesChart } from './chart/SeriesChart';
import { useStoreKey } from './hooks';
import styles from './Views.module.css';

/** The three X-M4 series on the simulated time axis (ADR 0015 decision 4). */
export function Charts({ store, id }: { store: MarketStore; id: InstrumentId | null }) {
  const ref = useStoreKey(store, 'reference');
  const mark = useStoreKey(store, id === null ? 'none' : `mark:${id}`);
  const funding = useStoreKey(store, id === null ? 'none' : `funding:${id}`);
  const instrument = id === null ? undefined : store.instrument(id);
  return (
    <div className={styles.grid}>
      <SeriesChart title="Index" points={store.indexHistory()} version={ref} />
      {id !== null && instrument !== undefined && (
        <SeriesChart
          key={`mark:${id}`}
          title={`Mark ${instrument.symbol}`}
          points={store.markHistory(id)}
          version={mark}
        />
      )}
      {id !== null && instrument?.kind === 'Perpetual' && (
        <SeriesChart
          key={`funding:${id}`}
          title="Funding rate"
          points={store.fundingHistory(id)}
          version={funding}
        />
      )}
    </div>
  );
}
