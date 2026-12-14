// @vitest-environment jsdom
// QA item 10 (reopened): on XYZ-PERP the header kept a dash for the funding.
// A live run is far shorter than the funding interval (8 h), so no funding
// record is ever published; the server now adds the predicted funding to
// the perpetual's mark (gateway.md 13.8.2) and the header shows that rate
// with the time to the next funding.
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { formatCountdown } from '../src/units';
import { TopBar } from '../src/ui/Shell';
import { definition, FakeNet, FakeTimers, released } from './fake';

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

const PERP = 6;
const H = 3_600_000_000_000n;
const M = 60_000_000_000n;

/** A market stream with the perpetual subscribed, its book at instSeq 1. */
function perp() {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  ms.open();
  ms.emit(welcome);
  ms.emit(definition(PERP, 'XYZ-PERP', 'Perpetual', 1, { tick: '0.01', lot: '1' }));
  market.watchInstrument(PERP);
  ms.emit({
    type: 'bookSnapshot',
    ...released(2),
    instrument: PERP,
    instSeq: '1',
    part: 0,
    lastPart: true,
    levels: [
      { side: 'bid', price: '99357', qty: '5' },
      { side: 'ask', price: '99377', qty: '5' },
    ],
  });
  return { market, orders, ms };
}

/** A mark of the perpetual at `instSeq`, released at `feedSeq`, maybe with a prediction. */
function mark(feedSeq: number, instSeq: number, predicted?: { rate: string; next: bigint }) {
  return {
    type: 'mark',
    ...released(feedSeq),
    instrument: PERP,
    instSeq: String(instSeq),
    eventT: String(feedSeq * 1000),
    value: '993.666745',
    openInterest: '692',
    ...(predicted === undefined
      ? {}
      : {
          predictedFunding: {
            rate: predicted.rate,
            premium: '0',
            interest: '0.0000456621004566210045662100',
            nextFundingT: String(predicted.next),
          },
        }),
  };
}

function header(market: MarketClient, orders: OrdersClient) {
  act(() => {
    render(
      <TopBar
        market={market}
        orders={orders}
        selected={PERP}
        onSelect={() => undefined}
        phase="live"
      />,
    );
  });
}

const fundingStat = () => screen.getByText('Funding').parentElement;

describe('10: the perpetual header shows a funding rate before the first funding', () => {
  it("shows the mark's predicted rate and the countdown, never a dash", () => {
    const { market, orders, ms } = perp();
    // The snapshot's mark, at the book's instSeq: no funding record yet.
    ms.emit(mark(3, 1, { rate: '0.0000456621', next: 3000n + 5n * H + 43n * M }));
    header(market, orders);
    const stat = fundingStat();
    expect(stat?.textContent).toBe('Funding+0.0046% · 5h 43m');
    expect(stat?.textContent).not.toContain('—');
    expect(stat?.getAttribute('title')).toMatch(
      /^Funding \+0\.0046%: predicted for the next funding at .*, in 5h 43m, from the current premium$/,
    );
    // A live mark moves the rate and the countdown.
    act(() => {
      ms.emit(mark(4, 2, { rate: '-0.0075', next: 3000n + 5n * H + 43n * M }));
    });
    expect(fundingStat()?.textContent).toBe('Funding-0.7500% · 5h 42m');
  });

  it('keeps the last published rate in the title once a funding event happened', () => {
    const { market, orders, ms } = perp();
    ms.emit({
      type: 'fundingRate',
      ...released(3),
      instrument: PERP,
      instSeq: '2',
      eventT: '3000',
      rate: '0.0001000000',
      premium: '0.00005',
      interest: '0.00005',
      mark: '993.5',
    });
    header(market, orders);
    // A record alone (an older server): its rate, as before.
    expect(fundingStat()?.textContent).toBe('Funding+0.0100%');
    act(() => {
      ms.emit(mark(4, 3, { rate: '0.0000456621', next: 4000n + 8n * H }));
    });
    expect(fundingStat()?.textContent).toBe('Funding+0.0046% · 8h 00m');
    expect(fundingStat()?.getAttribute('title')).toMatch(/; last published \+0\.0100%$/);
  });

  it('a mark without a prediction keeps the last one; forgetting the instrument drops it', () => {
    const { market, ms } = perp();
    ms.emit(mark(3, 1, { rate: '0.0000456621', next: 9n * H }));
    expect(market.store.predictedFunding(PERP)).toEqual({
      rate: '0.0000456621',
      premium: '0',
      interest: '0.0000456621004566210045662100',
      nextFundingT: 9n * H,
      releaseT: 3000n,
    });
    ms.emit(mark(4, 2));
    expect(market.store.predictedFunding(PERP)?.rate).toBe('0.0000456621');
    market.store.forget(PERP);
    expect(market.store.predictedFunding(PERP)).toBeNull();
  });

  it('a duplicate mark (an older instSeq) moves nothing', () => {
    const { market, ms } = perp();
    ms.emit(mark(3, 2, { rate: '0.0001', next: 9n * H }));
    ms.emit(mark(4, 1, { rate: '0.0075', next: 9n * H }));
    expect(market.store.predictedFunding(PERP)?.rate).toBe('0.0001');
  });
});

describe('formatCountdown', () => {
  it('hours and minutes, days past a day, then <1m and now', () => {
    expect(formatCountdown(5n * H + 43n * M + 59_000_000_000n, 0n)).toBe('5h 43m');
    expect(formatCountdown(7n * M, 0n)).toBe('0h 07m');
    expect(formatCountdown(27n * H, 0n)).toBe('1d 3h');
    expect(formatCountdown(59_000_000_000n, 0n)).toBe('<1m');
    expect(formatCountdown(5n, 5n)).toBe('now');
    expect(formatCountdown(5n, 9n)).toBe('now');
  });
});
