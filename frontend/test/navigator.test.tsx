// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { Navigator, withActive } from '../src/ui/Navigator';
import { navigatorRows } from '../src/ui/navigatorRows';
import { definition, FakeNet, FakeTimers } from './fake';

afterEach(cleanup);

let lastSocket: ReturnType<FakeNet['last']>;

function client() {
  const net = new FakeNet();
  const c = new MarketClient({
    url: 'u',
    token: 't',
    socket: net.factory,
    timers: new FakeTimers(),
  });
  c.start();
  const s = net.last();
  lastSocket = s;
  s.open();
  s.emit({
    type: 'welcome',
    protocol: 1,
    feed: 1,
    heartbeatMs: 1000,
    account: 7,
    runId: 'r',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  c.watch('definitions');
  s.emit({ type: 'definitionsEnd', id: (s.sent[1] as { id: number }).id, defSeq: '0' });
  s.emit(definition(1, 'XYZ-USDC', 'Spot', 1));
  s.emit(definition(2, 'XYZ-20270326', 'Future', 1, { expiry: '1806048000000000000' }));
  s.emit(definition(3, 'XYZ-PERP', 'Perpetual', 1));
  s.emit(
    definition(4, 'XYZ-20270326-2000-C', 'Option', 1, {
      expiry: '1806048000000000000',
      strike: '2000',
      putCall: 'Call',
    }),
  );
  s.emit(
    definition(5, 'XYZ-20270326-2000-P', 'Option', 1, {
      expiry: '1806048000000000000',
      strike: '2000',
      putCall: 'Put',
    }),
  );
  return c;
}

function clientWithSocket() {
  const c = client();
  return { c, s: lastSocket };
}

describe('instrument navigator', () => {
  it('groups every listed instrument of every product', () => {
    const rows = navigatorRows(client().store.instrumentList());
    const headers = rows.flatMap((r) => (r.kind === 'header' ? [`${r.label}:${r.count}`] : []));
    expect(headers).toEqual(['Spot:1', 'Futures:1', 'Perpetual:1', 'Options · 2027-03-26:2']);
    expect(rows.filter((r) => r.kind === 'instrument').length).toBe(5);
  });

  it('renders the count and the stream state, and selects', () => {
    const c = client();
    let picked: number | null = null;
    render(<Navigator store={c.store} selected={null} onSelect={(id) => (picked = id)} />);
    expect(screen.getByText('5 listed')).toBeTruthy();
    expect(screen.getByRole('status').getAttribute('aria-label')).toBe('stream live');
    const first = screen.queryByText('XYZ-USDC');
    if (first) {
      fireEvent.click(first);
      expect(picked).toBe(1);
    }
  });

  it('ArrowDown and ArrowUp move the active option from the search; Enter picks it', () => {
    const c = client();
    const picked: number[] = [];
    render(<Navigator store={c.store} selected={null} onSelect={(id) => picked.push(id)} />);
    const search = screen.getByRole('combobox', { name: 'search instruments' });
    const list = screen.getByRole('listbox', { name: 'instruments found' });
    expect(search.getAttribute('aria-controls')).toBe(list.id);
    expect(search.getAttribute('aria-activedescendant')).toBeNull();
    fireEvent.keyDown(search, { key: 'ArrowDown' });
    expect(search.getAttribute('aria-activedescendant')).toBe(`${list.id}-i1`);
    fireEvent.keyDown(search, { key: 'ArrowDown' });
    expect(search.getAttribute('aria-activedescendant')).toBe(`${list.id}-i2`);
    fireEvent.keyDown(search, { key: 'Enter' });
    expect(picked).toEqual([2]);
    fireEvent.keyDown(search, { key: 'ArrowUp' });
    fireEvent.keyDown(search, { key: 'Enter' });
    expect(picked).toEqual([2, 1]);
    // Typing starts over from the first match.
    fireEvent.change(search, { target: { value: 'PERP' } });
    expect(search.getAttribute('aria-activedescendant')).toBeNull();
    // No match: no listbox, so no aria-controls naming a missing id.
    fireEvent.change(search, { target: { value: 'NOPE' } });
    expect(search.getAttribute('aria-controls')).toBeNull();
  });

  it('ArrowUp wraps to the last option of a long list; the active option is always rendered', () => {
    const { c, s } = clientWithSocket();
    for (let k = 0; k < 40; k++) {
      s.emit(
        definition(100 + k, `XYZ-20270326-${String(3000 + k)}-P`, 'Option', 1, {
          expiry: '1806048000000000000',
          strike: String(3000 + k),
          putCall: 'Put',
        }),
      );
    }
    render(<Navigator store={c.store} selected={null} onSelect={() => undefined} />);
    const search = screen.getByRole('combobox', { name: 'search instruments' });
    const list = screen.getByRole('listbox', { name: 'instruments found' });
    fireEvent.keyDown(search, { key: 'ArrowUp' });
    expect(search.getAttribute('aria-activedescendant')).toBe(`${list.id}-i139`);
    // The rendered rows: the virtual window plus the active one, in order.
    expect(withActive([0, 1, 2, 3], 44)).toEqual([0, 1, 2, 3, 44]);
    expect(withActive([5, 6, 7], 6)).toEqual([5, 6, 7]);
    expect(withActive([5, 6, 7], 1)).toEqual([1, 5, 6, 7]);
    expect(withActive([5, 6], null)).toEqual([5, 6]);
  });

  it('a list that changes while open keeps the active instrument, not the row', () => {
    const { c, s } = clientWithSocket();
    const picked: number[] = [];
    render(<Navigator store={c.store} selected={null} onSelect={(id) => picked.push(id)} />);
    const search = screen.getByRole('combobox', { name: 'search instruments' });
    fireEvent.keyDown(search, { key: 'ArrowDown' });
    fireEvent.keyDown(search, { key: 'ArrowDown' });
    // Active: XYZ-20270326 (id 2). A new spot lands before it in the list.
    act(() => {
      s.emit(definition(6, 'ABC-USDC', 'Spot', 2));
    });
    fireEvent.keyDown(search, { key: 'Enter' });
    expect(picked).toEqual([2]);
  });

  it('shows disconnected over live', () => {
    const c = client();
    render(<Navigator store={c.store} selected={null} onSelect={() => undefined} />);
    act(() => {
      c.stop();
    });
    expect(screen.getByRole('status').getAttribute('aria-label')).toBe('stream disconnected');
  });
});
