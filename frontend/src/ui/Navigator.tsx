import { useId, useMemo, useRef, useState } from 'react';
import { defaultRangeExtractor, useVirtualizer } from '@tanstack/react-virtual';
import type { MarketStore } from '../store/market';
import type { InstrumentId } from '../wire/messages';
import { useStoreKey } from './hooks';
import { navigatorRows } from './navigatorRows';
import { StreamBadge } from './StreamBadge';
import styles from './Navigator.module.css';

/** Fixed row height in px, as `--row` (ADR 0015 decision 3). */
export const ROW_HEIGHT = 28;
/** A group's title row: 4 px more, between it and its first instrument. */
export const HEADER_HEIGHT = ROW_HEIGHT + 4;

export interface NavigatorProps {
  readonly store: MarketStore;
  readonly selected: InstrumentId | null;
  readonly onSelect: (id: InstrumentId) => void;
}

/** The rows to render: the virtual window, plus the active option wherever it is. */
export function withActive(shown: readonly number[], active: number | null): number[] {
  return active === null || shown.includes(active)
    ? [...shown]
    : [...shown, active].sort((a, b) => a - b);
}

/**
 * The scroll that shows a row whole: `start` and `size` are the row's in
 * the scroller's content, `head` the height of the search stuck over its
 * top and `view` the scroller's height. A row in view moves nothing.
 */
export function scrollToShow(
  scroll: number,
  view: number,
  head: number,
  start: number,
  size: number,
): number {
  if (start - head < scroll) return Math.max(0, start - head);
  return start + size > scroll + view ? start + size - view : scroll;
}

/** Every listed instrument of every product, windowed (about 650 rows). */
export function Navigator({ store, selected, onSelect }: NavigatorProps) {
  const version = useStoreKey(store, 'instruments');
  useStoreKey(store, 'connection');
  const [query, setQuery] = useState('');
  // eslint-disable-next-line react-hooks/exhaustive-deps -- `version` is the store's change signal
  const rows = useMemo(() => navigatorRows(store.instrumentList(), query), [store, version, query]);
  const parent = useRef<HTMLDivElement>(null);
  const search = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  // The listbox pattern: the focus stays in the search, ArrowUp and ArrowDown
  // move the active option (aria-activedescendant), Enter picks it. The
  // active option is an instrument, not a row: a list that changes while
  // open (definitions arriving) keeps it, or drops it if it is gone.
  const [activeId, setActiveId] = useState<InstrumentId | null>(null);
  const options = rows.flatMap((r, k) => (r.kind === 'instrument' ? [k] : []));
  const found =
    activeId === null
      ? -1
      : options.findIndex((k) => {
          const r = rows[k];
          return r?.kind === 'instrument' && r.instrument.id === activeId;
        });
  const active = found === -1 ? null : (options[found] as number);
  const listId = useId();
  const optionId = (id: InstrumentId) => `${listId}-i${String(id)}`;
  // TanStack Virtual returns functions the React Compiler cannot memoise;
  // the component is not memoised, which is what the library expects.
  // eslint-disable-next-line react-hooks/incompatible-library
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => parent.current,
    estimateSize: (k) => (rows[k]?.kind === 'header' ? HEADER_HEIGHT : ROW_HEIGHT),
    // The sizes follow the rows when the search changes which are titles.
    getItemKey: (k) => {
      const r = rows[k];
      return r === undefined ? k : r.kind === 'header' ? `h:${r.label}` : r.instrument.id;
    },
    overscan: 10,
    // The active option stays mounted, so aria-activedescendant names a real element.
    rangeExtractor: (range) => withActive(defaultRangeExtractor(range), active),
  });
  const listed = rows.filter((r) => r.kind === 'instrument').length;
  // The virtualizer's own scrollToIndex counts from the scroller's top: the
  // search and the count over the list left the row under its edge (QA N137).
  const reveal = (index: number) => {
    const nav = parent.current;
    const item = virtualizer.measurementsCache[index];
    if (nav === null || search.current === null || list.current === null || item === undefined)
      return;
    // The first instrument shows with its group's title and the count.
    const over = list.current.getBoundingClientRect().top - nav.getBoundingClientRect().top;
    nav.scrollTop =
      index === options[0]
        ? 0
        : scrollToShow(
            nav.scrollTop,
            nav.clientHeight,
            search.current.offsetHeight,
            over + nav.scrollTop + item.start,
            item.size,
          );
  };
  const move = (by: 1 | -1) => {
    if (options.length === 0) return;
    const next =
      found === -1
        ? by === 1
          ? 0
          : options.length - 1
        : (found + by + options.length) % options.length;
    const index = options[next] as number;
    const row = rows[index];
    if (row?.kind !== 'instrument') return;
    setActiveId(row.instrument.id);
    reveal(index);
  };

  return (
    <nav className={styles.nav} ref={parent} aria-label="instruments">
      <div className={styles.search} ref={search}>
        <input
          type="search"
          role="combobox"
          aria-expanded={rows.length > 0}
          {...(rows.length > 0 ? { 'aria-controls': listId } : {})}
          aria-autocomplete="list"
          {...(activeId === null || active === null
            ? {}
            : { 'aria-activedescendant': optionId(activeId) })}
          aria-label="search instruments"
          placeholder="Search symbol, e.g. PERP or 1500"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setActiveId(null);
          }}
          onKeyDown={(e) => {
            if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
              e.preventDefault();
              move(e.key === 'ArrowDown' ? 1 : -1);
              return;
            }
            // Enter takes the active option, or the first match.
            if (e.key !== 'Enter') return;
            // The pick moves the focus to the chooser during this keydown:
            // without this, the Enter's default activation would then click
            // the chooser and open the picker again.
            e.preventDefault();
            const picked = active === null ? undefined : rows[active];
            const row =
              picked?.kind === 'instrument' ? picked : rows.find((r) => r.kind === 'instrument');
            if (row?.kind === 'instrument') onSelect(row.instrument.id);
          }}
        />
      </div>
      <div className={styles.state}>
        <StreamBadge state={store.definitionsState()} /> <span>{listed} listed</span>
      </div>
      {rows.length === 0 ? (
        <div className={styles.empty}>
          {query.trim() === '' ? 'No instruments yet' : `No symbol contains "${query.trim()}"`}
        </div>
      ) : (
        <div
          id={listId}
          ref={list}
          role="listbox"
          aria-label="instruments found"
          style={{ height: virtualizer.getTotalSize(), position: 'relative' }}
        >
          {virtualizer.getVirtualItems().map((item) => {
            const row = rows[item.index];
            if (!row) return null;
            const top = { transform: `translateY(${item.start}px)` };
            if (row.kind === 'header') {
              return (
                <div
                  key={`h:${row.label}`}
                  className={styles.header}
                  style={top}
                  role="presentation"
                >
                  {row.label} ({row.count})
                </div>
              );
            }
            const i = row.instrument;
            const status = typeof i.status === 'string' ? i.status : `unknown ${i.status.unknown}`;
            return (
              <button
                key={i.id}
                id={optionId(i.id)}
                type="button"
                role="option"
                tabIndex={-1}
                aria-selected={item.index === active}
                aria-setsize={options.length}
                aria-posinset={options.indexOf(item.index) + 1}
                className={`${styles.row} ${i.id === selected ? styles.selected : ''} ${item.index === active ? styles.active : ''}`}
                style={top}
                onClick={() => {
                  onSelect(i.id);
                }}
                aria-current={i.id === selected}
              >
                <span>{i.symbol}</span>
                <span className={styles.status}>{status}</span>
              </button>
            );
          })}
        </div>
      )}
    </nav>
  );
}
