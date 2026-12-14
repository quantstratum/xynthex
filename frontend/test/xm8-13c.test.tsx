// @vitest-environment jsdom
// XM8-13: the compact chain scrolls to its ATM row only until the user
// scrolls it; a selection, a new ATM strike or a resize never undo that.
import { act, cleanup, render } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { CompactChain } from '../src/ui/OptionsChain';
import { definition, FakeNet, FakeTimers, released } from './fake';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const EXPIRY = '1806048000000000000';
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
const ROW = 24;
const HEAD = 20;

function chain() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const market = new MarketClient({ url: 'u', token: 't', socket: net.factory, timers });
  market.start();
  const s = net.last();
  s.open();
  s.emit(welcome);
  market.watch('all');
  const sub = (s.sent as { type: string; id: number }[]).find((m) => m.type === 'subscribe');
  s.emit({ type: 'definitionsEnd', id: sub?.id ?? 0, defSeq: '0' });
  market.watch('reference');
  let id = 10;
  let defs = 0;
  for (let k = 1000; k <= 2000; k += 50)
    for (const pc of ['Call', 'Put'] as const)
      s.emit(
        definition((id += 1), `XYZ-20270326-${String(k)}-${pc[0]}`, 'Option', (defs += 1), {
          expiry: EXPIRY,
          strike: String(k),
          putCall: pc,
          tick: '0.01',
        }),
      );
  const orders = new OrdersClient({ url: 'u', token: 't', socket: new FakeNet().factory, timers });
  let feed = 1;
  let ref = 0;
  const forward = (value: string) => {
    act(() => {
      ref += 1;
      s.emit(
        ref === 1
          ? {
              type: 'refSnapshot',
              ...released((feed += 1)),
              refSeq: '1',
              index: { eventT: '1', value, stale: false },
              forwards: [{ expiry: EXPIRY, eventT: '1', value }],
              fixings: [],
            }
          : {
              type: 'optionForward',
              ...released((feed += 1)),
              refSeq: String(ref),
              expiry: EXPIRY,
              eventT: String(ref),
              value,
            },
      );
    });
  };
  return { market, orders, forward };
}

/** jsdom has no layout: rows of 24 px under a 20 px header, in a 100 px scroller. */
function layout(wrap: HTMLElement) {
  wrap.style.overflowY = 'auto';
  Object.defineProperty(wrap, 'scrollHeight', { configurable: true, value: 2000 });
  Object.defineProperty(wrap, 'clientHeight', { configurable: true, value: 100 });
  const rect = (top: number, height: number) =>
    ({
      top,
      bottom: top + height,
      height,
      left: 0,
      right: 100,
      width: 100,
      x: 0,
      y: top,
    }) as DOMRect;
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    if (this === wrap) return rect(0, 100);
    if (this.tagName === 'THEAD') return rect(0, HEAD);
    if (this.tagName === 'TR') {
      const rows = [...wrap.querySelectorAll('tbody tr')];
      return rect(HEAD + rows.indexOf(this) * ROW - wrap.scrollTop, ROW);
    }
    return rect(0, 0);
  });
}

describe('the compact chain scrolls to ATM only until scrolled by hand', () => {
  it('a manual scroll is kept through a new ATM strike and a selection', () => {
    vi.stubGlobal('requestAnimationFrame', (f: FrameRequestCallback) => {
      f(0);
      return 0;
    });
    const c = chain();
    const props = {
      market: c.market,
      orders: c.orders,
      expiry: BigInt(EXPIRY),
      onSelect: () => undefined,
      onTrade: () => undefined,
    };
    const view = render(<CompactChain {...props} selected={11} />);
    const wrap = view.container.querySelector('table')?.parentElement;
    if (!wrap) throw new Error('no chain');
    layout(wrap);
    c.forward('1500');
    // Brought to the ATM row on load.
    expect(wrap.scrollTop).toBeGreaterThan(0);
    // The user scrolls back to the top with the wheel.
    wrap.dispatchEvent(new Event('wheel'));
    wrap.scrollTop = 0;
    // A new ATM strike, then a selection: nothing moves.
    c.forward('1800');
    expect(wrap.scrollTop).toBe(0);
    view.rerender(<CompactChain {...props} selected={13} />);
    expect(wrap.scrollTop).toBe(0);
  });
});
