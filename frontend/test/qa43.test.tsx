// @vitest-environment jsdom
// QA batch 83: what a run change left wrong on an open page. N74: the VWAP
// drew the earlier runs' bars as the new run's. N75: the sealing summary was
// emptied when the orders stream entered the next run first. N76: the Chain
// said the run lists no options while it was starting.
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { runBars, type Candle } from '../src/store/candles';
import { onlyLastBar, type Pushed } from '../src/ui/chart/CandleChart';
import { OptionsChain } from '../src/ui/OptionsChain';
import { ReconnectBanner, SealingModal } from '../src/ui/RunStates';
import type { Lots, Ticks } from '../src/units';
import { definition, FakeNet, FakeTimers } from './fake';

afterEach(cleanup);

const E = '1806048000000000000';
const welcome = (runId: string) => ({
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});
const refused = (reason: string) => ({ type: 'error', reason });

function pair() {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  ms.open();
  ms.emit(welcome('r1'));
  orders.start();
  const os = net.last();
  os.open();
  os.emit(welcome('r1'));
  os.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '9',
    t: E,
    orders: [],
    positions: [],
    collateral: {
      seq: '9',
      t: E,
      cash: '100000000000',
      xyz: '0',
      equity: '10123528270000',
      collateral: '100000000000',
      im: '0',
      mm: '0',
      positions: [],
    },
    liquidation: null,
  });
  return { market, orders, ms };
}

describe('N75: the sealing summary keeps the ended run', () => {
  it('the orders stream in the next run first: the figures stay', () => {
    const { market, orders, ms } = pair();
    act(() => {
      ms.emit(refused('RunEnded:sealing'));
    });
    render(<SealingModal market={market} orders={orders} selected={null} />);
    const equity = () => screen.getByText('Equity').nextSibling?.textContent;
    expect(equity()).toBe('10,123,528.27');
    act(() => {
      // The next run was seen live: the ended run's account goes now.
      orders.newRun('r2');
    });
    expect(orders.account.collateralView()).toBeNull();
    expect(equity()).toBe('10,123,528.27');
  });
});

describe('T6: the gateway reason in the sealing dialog', () => {
  it('another reason than the run end is said', () => {
    const { market, orders, ms } = pair();
    act(() => {
      ms.emit(refused('Unsupported'));
    });
    render(<SealingModal market={market} orders={orders} selected={null} />);
    expect(screen.getByText('The gateway answered: Unsupported.')).toBeTruthy();
  });
});

describe('T8: the last fault in the reconnect notice', () => {
  const lost = (reason: string) => {
    const { market, orders, ms } = pair();
    act(() => {
      ms.emit(refused(reason));
      ms.drop();
    });
    render(<ReconnectBanner market={market} orders={orders} />);
    expect(screen.getByRole('button', { name: 'Retry now' })).toBeTruthy();
  };
  it("the run's end is not a fault", () => {
    lost('RunEnded:sealing');
    expect(screen.queryByText(/Last fault/)).toBeNull();
  });
  it('another reason is said', () => {
    lost('Unsupported');
    expect(screen.getByText(/Last fault: server error: Unsupported\./)).toBeTruthy();
  });
});

describe('N76: the Chain while a run starts', () => {
  it('the definitions in with no instrument yet: loading, not "no options"', () => {
    const { market, orders, ms } = pair();
    market.watch('all');
    const sub = (ms.sent as { type: string; id: number }[]).find((m) => m.type === 'subscribe');
    act(() => {
      ms.emit({ type: 'definitionsEnd', id: sub?.id ?? 0, defSeq: '0' });
    });
    expect(market.store.definitionsState()).toBe('live');
    render(
      <OptionsChain
        market={market}
        orders={orders}
        selected={null}
        onSelect={() => {}}
        onTrade={() => {}}
        ticket={null}
        picked={null}
        onPick={() => {}}
      />,
    );
    expect(screen.getByText('Loading the instruments…')).toBeTruthy();
    expect(screen.queryByText(/No options listed/)).toBeNull();
    // QA N81: then the strikes with no forward yet, said outside the wide table.
    act(() => {
      ms.emit(
        definition(5, 'XYZ-20270326-2000-C', 'Option', 1, {
          expiry: String(BigInt(E) + 86_400_000_000_000n),
          strike: '2000',
          putCall: 'Call',
        }),
      );
    });
    const note = screen.getByText('Waiting for the forward to place the strikes.');
    expect(note.closest('table')).toBeNull();
  });
});

describe('N74: the VWAP at a run change', () => {
  const bar = (t: bigint): Candle => ({
    t,
    open: 1n as Ticks,
    high: 1n as Ticks,
    low: 1n as Ticks,
    close: 1n as Ticks,
    volume: 1n as Lots,
    pq: 1n,
    trades: 1,
  });
  it("before the run's first trade no bar is the run's", () => {
    const held = [bar(1_000_000_000n), bar(2_000_000_000n)];
    expect(runBars(held, undefined)).toEqual([]);
    expect(runBars(held, 2_000_000_000n)).toHaveLength(1);
  });
  it("the run's first trade draws every bar again, a later one the last only", () => {
    const was: Pushed = { tf: 15, shape: 1, first: 1, n: 4, panes: '', runFrom: undefined };
    expect(onlyLastBar(was, { ...was, n: 5, runFrom: 7n })).toBe(false);
    expect(onlyLastBar({ ...was, runFrom: 7n }, { ...was, n: 5, runFrom: 7n })).toBe(true);
    expect(onlyLastBar(null, was)).toBe(false);
  });
});
