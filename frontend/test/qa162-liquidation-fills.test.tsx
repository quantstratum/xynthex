// @vitest-environment jsdom
// QA N162: a fill of a liquidation (owner session 0, the venue) read as the
// account's own in Account events, Fills, Order history and the CSV.
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { LIQUIDATION_ORDER_TITLE } from '../src/ui/liquidation';
import { fillsCsv } from '../src/ui/RunStates';
import { AccountEvents, Fills, OrderHistory } from '../src/ui/Trading';
import { definition, FakeNet, FakeTimers } from './fake';

afterEach(cleanup);

const E = '1806048000000000000';
const PERP = 1;
const welcome = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId: 'r',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};

const order = (acctSeq: number, session: number, orderId: number) => ({
  acctSeq: String(acctSeq),
  seq: String(100 + acctSeq),
  index: 0,
  t: String(BigInt(E) + BigInt(acctSeq) * 1_000_000_000n),
  session,
  replayed: false,
  orderId: String(orderId),
  clOrdId: session === 0 ? '0' : String(acctSeq),
  instrument: PERP,
  side: 'sell',
  cumQty: '1',
  cumCash: '0',
  leaves: '0',
  status: 'filled',
});

/** A sale of session 3, and one the venue made (`venue`), each filled and ended. */
function sales(venue: boolean) {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  ms.open();
  ms.emit(welcome);
  ms.emit(definition(PERP, 'XYZ-PERP', 'Perpetual', 1));
  orders.start();
  const os = net.last();
  os.open();
  os.emit(welcome);
  orders.openSession('on');
  os.emit({
    type: 'sessionInfo',
    session: 3,
    account: 7,
    cod: 'on',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  const send = (at: number, session: number, id: number) => {
    os.emit({
      type: 'fill',
      ...order(at, session, id),
      tradeId: String(500 + at),
      liquidity: 'taker',
      price: '2000',
      qty: '1',
      fee: null,
    });
    os.emit({
      type: 'orderDone',
      ...order(at + 1, session, id),
      terminal: 'filled',
      cancelReason: null,
    });
  };
  send(1, 3, 41);
  if (venue) send(3, 0, 42);
  os.emit({ type: 'replayComplete', through: '4', latest: '4' });
  return { market, orders };
}

/** The table's rows, newest first: the venue's, then the owner's. */
const rows = () => screen.getAllByRole('row').slice(1);

describe('QA N162: the fills of a liquidation say so', () => {
  it('Account events', () => {
    const { market, orders } = sales(true);
    render(<AccountEvents orders={orders} market={market.store} />);
    const fills = screen.getAllByRole('listitem').filter((li) => /fill/i.test(li.textContent));
    expect(fills).toHaveLength(2);
    expect(fills[0]?.textContent).toContain('Liquidation fill');
    expect(fills[0]?.innerHTML).toContain(`Order 42, trade 503. ${LIQUIDATION_ORDER_TITLE}`);
    expect(fills[1]?.textContent).not.toMatch(/liquidation/i);
    expect(fills[1]?.innerHTML).not.toContain(LIQUIDATION_ORDER_TITLE);
  });

  it.each([false, true])('Fills (wide: %s)', (wide) => {
    const { market, orders } = sales(true);
    render(<Fills orders={orders} market={market.store} wide={wide} />);
    const [venue, own] = rows();
    expect(venue?.textContent).toContain('liquidation');
    expect(own?.textContent).not.toContain('liquidation');
    expect(screen.getAllByTitle(LIQUIDATION_ORDER_TITLE)).toHaveLength(1);
  });

  it('Order history: its type', () => {
    const { market, orders } = sales(true);
    render(<OrderHistory orders={orders} market={market.store} />);
    const [venue, own] = rows();
    expect(venue?.querySelectorAll('td')[3]?.textContent).toBe('Liquidation');
    expect(own?.querySelectorAll('td')[3]?.textContent).toBe('—');
  });

  it('the CSV: a column, only when a liquidation made a fill', () => {
    const { market, orders } = sales(true);
    const [head, own, venue] = fillsCsv(orders, market.store).split('\n');
    expect(head).toMatch(/,fee,liquidation$/);
    expect(own).toMatch(/,no$/);
    expect(venue).toMatch(/,yes$/);
    const plain = sales(false);
    expect(fillsCsv(plain.orders, plain.market.store).split('\n')[0]).toMatch(/,fee$/);
  });
});
