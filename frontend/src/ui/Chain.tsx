// The chain's watch set and row identity, shared by the chain screen and
// the chain beside an option on the Trade screen.

import { useEffect, useRef } from 'react';
import type { MarketClient, WatchClass } from '../client/market';
import type { InstrumentId } from '../wire/messages';
import type { ChainRow } from './chainRows';

/**
 * Watch exactly the instruments in `ids`: a change of the list watches the
 * new ones and unwatches the gone ones, never the whole chain again (an
 * unrelated listing or a roll must not drop the chain's books).
 */
export function useWatchSet(
  market: MarketClient,
  ids: readonly InstrumentId[],
  /** Chain rows by default: they linger apart from, and never evict, the primary ones. */
  cls: WatchClass = 'chain',
): void {
  const watched = useRef(new Set<InstrumentId>());
  const key = ids.join(',');
  useEffect(() => {
    const next = new Set(ids);
    for (const id of next) if (!watched.current.has(id)) market.watchInstrument(id, cls);
    for (const id of watched.current) if (!next.has(id)) market.unwatchInstrument(id);
    watched.current = next;
    // `key` stands for `ids`: the effect runs only when the set changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [market, key, cls]);
  useEffect(
    () => () => {
      for (const id of watched.current) market.unwatchInstrument(id);
      watched.current = new Set();
    },
    [market],
  );
}

/**
 * Rows whose call and put are the same objects as before keep their
 * identity, so their memoised row does not re-render.
 */
export function stableRows(cache: Map<string, ChainRow>, fresh: readonly ChainRow[]): ChainRow[] {
  const next = fresh.map((r) => {
    const old = cache.get(r.strike);
    return old !== undefined && old.call === r.call && old.put === r.put ? old : r;
  });
  cache.clear();
  for (const r of next) cache.set(r.strike, r);
  return next;
}
