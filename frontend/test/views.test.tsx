// @vitest-environment jsdom
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { decodeStatus } from '../src/client/status';
import { isSealFault } from '../src/ui/App';
import { Clock } from '../src/ui/Clock';
import { Reference } from '../src/ui/Reference';
import { Tape } from '../src/ui/Tape';
import { formatLagMs, formatSpeed, publishedFromWire } from '../src/units';
import { definition, FakeNet, FakeTimers, released, type FakeSocket } from './fake';

afterEach(cleanup);

const welcome = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 1000,
  account: 7,
  runId: 'r',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};

function connected(): { client: MarketClient; s: FakeSocket } {
  const net = new FakeNet();
  const client = new MarketClient({
    url: 'u',
    token: 't',
    socket: net.factory,
    timers: new FakeTimers(),
  });
  client.start();
  const s = net.last();
  s.open();
  s.emit(welcome);
  client.watch('all');
  s.emit({ type: 'definitionsEnd', id: (s.sent[1] as { id: number }).id, defSeq: '0' });
  return { client, s };
}

describe('tape, reference and clock', () => {
  it('shows trades newest first with simulated times', () => {
    const { client, s } = connected();
    s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    s.emit({
      type: 'trade',
      ...released(2),
      instrument: 42,
      instSeq: '1',
      eventT: '1806048000000000000',
      tradeId: '1',
      price: '3000',
      qty: '5',
      takerSide: 'bid',
    });
    s.emit({
      type: 'trade',
      ...released(3),
      instrument: 42,
      instSeq: '2',
      eventT: '1806048001000000000',
      tradeId: '2',
      price: '3001',
      qty: '1',
      takerSide: 'ask',
    });
    render(<Tape store={client.store} id={42} />);
    const rows = screen.getAllByRole('row').slice(1);
    // The tape shows the time of day; the full simulated instant is the cell's title.
    expect(rows[0]?.textContent).toContain('08:00:01.000');
    expect(rows[0]?.querySelectorAll('td')[2]?.getAttribute('title')).toBe(
      '2027-03-26 08:00:01.000',
    );
    expect(rows[0]?.textContent).toContain('1,500.5');
  });

  it('shows published values byte for byte, funding for the perpetual', () => {
    const { client, s } = connected();
    client.watch('reference');
    s.emit({
      type: 'refSnapshot',
      ...released(1),
      refSeq: '1',
      index: { eventT: '1', value: '1500.100000', stale: false },
      forwards: [],
      fixings: [],
    });
    s.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    s.emit({
      type: 'fundingRate',
      ...released(2),
      instrument: 42,
      instSeq: '1',
      eventT: '2',
      rate: '0.0001000000',
      premium: '0.000050',
      interest: '0.000050',
      mark: '1500.200000',
    });
    render(<Reference store={client.store} id={42} />);
    expect(screen.getByText('1500.100000')).toBeTruthy();
    expect(screen.getByText('0.0001000000')).toBeTruthy();
    expect(screen.getByText('1500.200000')).toBeTruthy();
  });

  it('shows simulated time and wall lag apart', () => {
    const { client, s } = connected();
    s.emit({ type: 'heartbeat', feedSeq: '9', releaseT: '1806048000123000000' });
    s.emit({ type: 'runStatus', k: '2', lagNs: '1500000000', lateCount: '3', sealed: false });
    render(<Clock store={client.store} />);
    expect(screen.getByTitle('simulated time (UTC)').textContent).toBe(
      'sim 2027-03-26 08:00:00.123',
    );
    expect(screen.getByTitle(/^Simulation speed against wall time/).textContent).toBe(
      'speed 2.00×  lag 1.50 s',
    );
    // The compact header hides the date: it is a part of its own.
    expect(
      screen.getByTitle('simulated time (UTC)').querySelector('[data-part="date"]')?.textContent,
    ).toBe('2027-03-26 ');
  });

  it('falls back to the public status with no runStatus (a page loaded during the seal)', () => {
    const { client } = connected();
    const status = decodeStatus({
      phase: 'sealing',
      k: '1',
      t: '1806048000123000000',
      sealed: false,
    });
    expect(status?.k).toBeDefined();
    render(<Clock store={client.store} fallback={status} />);
    expect(screen.getByTitle('simulated time (UTC)').textContent).toBe(
      'sim 2027-03-26 08:00:00.123',
    );
    expect(screen.getByTitle(/^Simulation speed against wall time/).textContent).toBe(
      'speed 1.00× · ended',
    );
  });

  it('warns when the venue is behind its wall schedule', () => {
    const { client, s } = connected();
    s.emit({ type: 'runStatus', k: '1', lagNs: '98700000000', lateCount: '3', sealed: false });
    render(<Clock store={client.store} />);
    // The live region says the warning; the figure is shown outside it,
    // so each new figure is not announced.
    expect(screen.getByRole('status').textContent).toBe('The venue is behind its wall schedule');
    expect(screen.getByText('behind by 98.70 s', { exact: false })).toBeTruthy();
    act(() => {
      s.emit({ type: 'runStatus', k: '1', lagNs: '99700000000', lateCount: '3', sealed: false });
    });
    expect(screen.getByRole('status').textContent).toBe('The venue is behind its wall schedule');
    act(() => {
      s.emit({ type: 'runStatus', k: '1', lagNs: '4000000000', lateCount: '3', sealed: false });
    });
    expect(screen.getByRole('status').textContent).toBe('');
    expect(screen.queryByText('behind by', { exact: false })).toBeNull();
  });

  it('reads a seal refusal as the run end, not a fault to show', () => {
    expect(isSealFault('server error: RunEnded:sealing')).toBe(true);
    expect(isSealFault('server error: RunEnded')).toBe(true);
    expect(isSealFault('server error: IngressFull:hub')).toBe(false);
  });

  it('formats k with two decimals and ×, and the lag in ms (XM8-17)', () => {
    expect(formatSpeed(publishedFromWire('1'))).toBe('1.00×');
    expect(formatSpeed(publishedFromWire('0.5'))).toBe('0.50×');
    expect(formatSpeed(publishedFromWire('0.004'))).toBe('<0.01×');
    expect(formatSpeed(publishedFromWire('0'))).toBe('0.00×');
    expect(formatLagMs(3_000_000n)).toBe('3 ms');
    expect(formatLagMs(1_500_000n)).toBe('2 ms');
    expect(formatLagMs(999_999n)).toBe('1 ms');
    expect(formatLagMs(999_400_000n)).toBe('999 ms');
    expect(formatLagMs(999_500_000n)).toBe('1.00 s');
  });
});
