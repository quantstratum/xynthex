// @vitest-environment jsdom
// Order history and the ticket say why an order ended in words, with the
// report's own name in the title ("cancelled · replaceRejected" was shown).
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { OrderHistory } from '../src/ui/Trading';
import { definition, FakeNet, FakeTimers } from './fake';

afterEach(cleanup);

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

function history(...reports: object[]) {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  const os = net.last();
  ms.open();
  ms.emit(welcome);
  market.watch('definitions');
  ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
  os.open();
  os.emit(welcome);
  render(<OrderHistory orders={orders} market={market.store} />);
  act(() => {
    reports.forEach((r, n) => {
      os.emit({
        acctSeq: String(n + 1),
        seq: String(n + 1),
        index: 0,
        t: '1000',
        session: 3,
        replayed: false,
        orderId: String(9 + n),
        clOrdId: String(1 + n),
        instrument: 42,
        side: 'buy',
        cumQty: '0',
        cumCash: '0',
        leaves: '0',
        status: 'cancelled',
        ...r,
      });
    });
  });
}
const done = (cancelReason: string) => ({
  type: 'orderDone',
  terminal: 'cancelled',
  cancelReason,
});
/** The Status cell of the newest order, and the title of its reason. */
function status() {
  const cell = screen.getByLabelText('order history').querySelector('tbody tr td:nth-child(9)');
  return [cell?.textContent, cell?.querySelector('span')?.title];
}

describe('why an order ended', () => {
  it.each([
    ['requested', 'on request'],
    ['iocRemainder', 'the rest could not trade at once'],
    ['engineAbort', 'the book stopped it after some fills'],
    ['residualRefused', 'the book refused the rest after some fills'],
    ['selfTradePrevention', 'it would trade with your own order'],
    ['massCancel', 'with all your orders there, on request or by a halt'],
    ['liquidation', 'your account is in liquidation'],
    ['autoDeleverage', 'auto-deleveraging (ADL) closed your position'],
    ['replaceRejected', 'the book refused its Modify'],
    ['sessionClose', 'its order session closed'],
    ['reduceOnly', 'it would no longer reduce your position or your risk'],
    ['expired', 'the instrument expired'],
    ['priceBand', 'the rest was outside the allowed price range'],
  ])('%s', (reason, words) => {
    history(done(reason));
    expect(status()).toEqual([`cancelled · ${words}`, reason]);
  });

  it('a reason this client does not know is shown as it came', () => {
    history(done('constructor'));
    expect(status()).toEqual(['cancelled · unknown constructor', '']);
  });

  it('a rejection too, with the reason the book gave', () => {
    history({
      type: 'orderRejected',
      reqRef: '0',
      reqSession: 3,
      orderId: '0',
      status: 'rejected',
      reason: 'BookRefused',
      subCode: 4,
      text: 'SelfTradePrevention',
    });
    expect(status()).toEqual([
      'rejected · It would trade with your own order; cancel or move that one first',
      'BookRefused (SelfTradePrevention)',
    ]);
  });
});
