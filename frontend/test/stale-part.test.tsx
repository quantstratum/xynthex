// @vitest-environment jsdom
// A tab from before a deploy whose chart chunks are gone: on the trading
// screen it says so and waits. It reloaded by itself, which cleared the
// ticket and closed the order session.
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { App } from '../src/ui/App';
import { OrderBook } from '../src/ui/OrderBook';
import { CHUNK_RELOAD_KEY } from '../src/ui/staleBuild';
import { definition, FakeNet, FakeTimers, released } from './fake';

vi.mock('../src/ui/chart/DepthChart', () => {
  throw new TypeError('Failed to fetch dynamically imported module');
});
vi.mock('../src/ui/chart/CandleChart', () => {
  throw new TypeError('Failed to fetch dynamically imported module');
});

afterEach(() => {
  cleanup();
  sessionStorage.clear();
  vi.restoreAllMocks();
  history.replaceState(null, '', '#');
});

function connect() {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const s = net.last();
  s.open();
  s.emit({
    type: 'welcome',
    protocol: 1,
    feed: 1,
    heartbeatMs: 0,
    account: 7,
    runId: 'r',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  market.watch('definitions');
  s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
  return { market, orders, s };
}
const COST = 'A reload clears the ticket and closes your order session.';

describe('a chart chunk that is gone', () => {
  it('the depth chart: its tab says so, the page is not reloaded and the book goes on', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const { market, s } = connect();
    market.watchInstrument(42);
    s.emit({
      type: 'bookSnapshot',
      ...released(5),
      instrument: 42,
      instSeq: '1',
      part: 0,
      lastPart: true,
      levels: [
        { side: 'bid', price: '99990', qty: '5' },
        { side: 'ask', price: '100010', qty: '7' },
      ],
    });
    render(<OrderBook store={market.store} id={42} />);
    fireEvent.click(screen.getByRole('tab', { name: 'Depth' }));
    const said = await screen.findByRole('alert');
    expect(said.textContent).toContain('The depth chart did not load');
    expect(said.textContent).toContain(COST);
    // What an automatic reload leaves.
    expect(sessionStorage.getItem(CHUNK_RELOAD_KEY)).toBeNull();
    screen.getByRole('button', { name: 'Reload' });
    fireEvent.click(screen.getByRole('tab', { name: 'Book' }));
    // The strip under the book has no room for the sentence.
    expect(screen.queryByRole('alert')).toBeNull();
    screen.getByText('Not loaded: the Depth tab says why');
    expect(screen.getByLabelText('depth ladder').querySelectorAll('tbody tr').length).not.toBe(0);
  });

  it('the price chart: the rest of the screen stays', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    history.replaceState(null, '', '#i=42');
    const { market, orders } = connect();
    render(<App market={market} orders={orders} />);
    const said = await screen.findByRole('alert');
    expect(said.textContent).toContain('The chart did not load');
    expect(sessionStorage.getItem(CHUNK_RELOAD_KEY)).toBeNull();
    screen.getByRole('tab', { name: 'Depth' });
    screen.getByLabelText('trade tape');
  });
});
