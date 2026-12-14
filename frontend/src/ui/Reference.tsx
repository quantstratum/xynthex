import type { MarketStore } from '../store/market';
import { formatPublished, formatSimTime } from '../units';
import type { InstrumentId } from '../wire/messages';
import { useStoreKey } from './hooks';
import { StreamBadge } from './StreamBadge';
import styles from './Views.module.css';

/** Index, the instrument's mark, funding (perpetual) and forward (option), as published. */
export function Reference({ store, id }: { store: MarketStore; id: InstrumentId | null }) {
  useStoreKey(store, 'reference');
  useStoreKey(store, id === null ? 'none' : `mark:${id}`);
  useStoreKey(store, id === null ? 'none' : `funding:${id}`);
  useStoreKey(store, id === null ? 'none' : `state:${id}`);
  useStoreKey(store, 'connection');
  // Values show only from a live stream; otherwise the state says why.
  const refState = store.referenceState();
  const instState = id === null ? 'idle' : store.instrumentState(id);
  const refOff =
    refState !== 'live' ? <span className={styles.placeholder}>{refState}</span> : null;
  const instOff =
    instState !== 'live' ? <span className={styles.placeholder}>{instState}</span> : null;
  const index = store.indexValue();
  const instrument = id === null ? undefined : store.instrument(id);
  const mark = id === null ? null : store.mark(id);
  const funding = id === null ? null : store.funding(id);
  const predicted = id === null ? null : store.predictedFunding(id);
  const forward =
    instrument !== undefined && instrument.kind === 'Option' && refState === 'live'
      ? store.forward(instrument.expiry)
      : null;
  const dash = <span className={styles.placeholder}>none yet</span>;
  return (
    <section className={styles.panel} aria-label="reference prices">
      <h3 className={styles.title}>
        Reference <StreamBadge state={refState} />
        {id !== null && (
          <>
            {' '}
            instrument <StreamBadge state={instState} />
          </>
        )}
      </h3>
      <table className={styles.table}>
        <tbody>
          <tr>
            <th>Index</th>
            <td>
              {refOff ?? (index === null ? dash : formatPublished(index.value))}
              {refOff === null && index?.stale === true && ' (stale)'}
            </td>
            <td>{refOff !== null || index === null ? '' : formatSimTime(index.eventT)}</td>
          </tr>
          {instrument !== undefined && (
            <tr>
              <th>Mark</th>
              <td>{instOff ?? (mark === null ? dash : formatPublished(mark))}</td>
              <td />
            </tr>
          )}
          {forward !== null && (
            <tr>
              <th>Forward</th>
              <td>{formatPublished(forward.value)}</td>
              <td>{formatSimTime(forward.t)}</td>
            </tr>
          )}
          {instrument !== undefined && instrument.kind === 'Perpetual' && (
            <>
              <tr>
                <th>Funding rate</th>
                <td>{instOff ?? (funding === null ? dash : formatPublished(funding.rate))}</td>
                <td>{instOff !== null || funding === null ? '' : formatSimTime(funding.eventT)}</td>
              </tr>
              {predicted !== null && instOff === null && (
                <tr>
                  <th>Predicted rate</th>
                  <td title="The rate the next funding would publish at the current premium (gateway.md 13.8.2)">
                    {formatPublished(predicted.rate)}
                  </td>
                  <td>next {formatSimTime(predicted.nextFundingT)}</td>
                </tr>
              )}
              {funding !== null && instOff === null && (
                <>
                  <tr>
                    <th>Premium</th>
                    <td>{formatPublished(funding.premium)}</td>
                    <td />
                  </tr>
                  <tr>
                    <th>Interest</th>
                    <td>{formatPublished(funding.interest)}</td>
                    <td />
                  </tr>
                  <tr>
                    <th>Funding mark</th>
                    <td>{formatPublished(funding.mark)}</td>
                    <td />
                  </tr>
                </>
              )}
            </>
          )}
        </tbody>
      </table>
    </section>
  );
}
