// XM8-16: the data behind the last "Needs backend" marks: the equity curve
// before this client connected, each position's margin, and the settlement
// method on the instrument definition.
import { describe, expect, it } from 'vitest';
import { AccountStore, type TriggerNote } from '../src/store/account';
import type { Instrument, MarketStore } from '../src/store/market';
import { SCENARIO_RULE } from '../src/store/preview';
import { noteText } from '../src/ui/OpenTriggers';
import { portfolioMargined } from '../src/ui/Trading';
import type { Economics } from '../src/wire/messages';
import { publishedFromWire, settlementText, type Lots } from '../src/units';
import { decodeOrder, type OrderMessage } from '../src/wire/orders';

const msg = (frame: Record<string, unknown>): OrderMessage => {
  const m = decodeOrder(frame);
  if (m === null) throw new Error('not decoded');
  return m;
};

const snapshot = (equityHistory?: { t: string; equity: string }[]) =>
  msg({
    type: 'accountSnapshot',
    id: 1,
    seq: '9',
    t: '3000000000',
    orders: [],
    positions: [],
    collateral: null,
    liquidation: null,
    ...(equityHistory === undefined ? {} : { equityHistory }),
  });

const view = (seq: string, t: string, equity: string, margins?: unknown[]) =>
  msg({
    type: 'collateral',
    seq,
    t,
    cash: '0',
    xyz: '0',
    equity,
    collateral: equity,
    im: '0',
    mm: '0',
    ...(margins === undefined ? {} : { margins }),
  });

describe('XM8-16 equity history', () => {
  it('seeds the curve with the points before this client connected', () => {
    const a = new AccountStore();
    a.apply(
      snapshot([
        { t: '1000000000', equity: '100' },
        { t: '2000000000', equity: '90' },
      ]),
    );
    a.apply(view('10', '3000000000', '95'));
    expect(a.equityHistory().map((p) => [p.t, p.equity])).toEqual([
      [1_000_000_000n, 100n],
      [2_000_000_000n, 90n],
      [3_000_000_000n, 95n],
    ]);
  });

  it('a snapshot without history leaves the curve to the views', () => {
    const a = new AccountStore();
    a.apply(snapshot());
    a.apply(view('10', '3000000000', '95'));
    expect(a.equityHistory()).toHaveLength(1);
  });

  it('a reconnect fills the gap it missed, merged by t', () => {
    const a = new AccountStore();
    for (const n of [1, 2, 3, 4, 5]) a.apply(view(String(n), `${String(n)}000000000`, String(n)));
    a.apply(
      snapshot(
        [1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map((n) => ({
          t: `${String(n)}000000000`,
          equity: String(n * 10),
        })),
      ),
    );
    expect(a.equityHistory().map((p) => p.equity)).toEqual([
      1n,
      2n,
      3n,
      4n,
      5n,
      60n,
      70n,
      80n,
      90n,
      100n,
    ]);
  });

  it('a later snapshot keeps the points held for the same t', () => {
    const a = new AccountStore();
    a.apply(view('10', '3000000000', '95'));
    a.apply(
      snapshot([
        { t: '2000000000', equity: '90' },
        { t: '3000000000', equity: '1' },
      ]),
    );
    expect(a.equityHistory().map((p) => p.equity)).toEqual([90n, 95n]);
  });
});

describe('XM8-16 position margins', () => {
  it('decodes margins on a collateral view, absent when the frame has none', () => {
    const with_ = view('1', '1', '5', [{ instrument: 3, im: '100', mm: '50' }]);
    const without = view('2', '2', '5');
    expect(with_.type === 'collateral' && with_.margins).toEqual([
      { instrument: 3, im: 100n, mm: 50n },
    ]);
    expect(without.type === 'collateral' && without.margins).toBeUndefined();
  });
});

describe('XM8-16 settlement method', () => {
  it('names the cash settlement and its TWAP window without padding', () => {
    expect(settlementText(1_800_000_000_000n)).toBe('Cash · index TWAP, last 30 min');
    expect(settlementText(30_000_000_000n)).toBe('Cash · index TWAP, last 30 s');
    expect(settlementText(1_500_000_000n)).toBe('Cash · index TWAP, last 1.500 s');
  });
});

describe('the fired quantity in a trigger event', () => {
  const market = {
    instrument: () =>
      ({
        symbol: 'XYZ-PERP',
        tick: publishedFromWire('0.01'),
        lot: publishedFromWire('0.01'),
      }) as unknown as Instrument,
  } as unknown as MarketStore;
  const note = (firedQty?: bigint): TriggerNote => ({
    acctSeq: 1n,
    t: 1n,
    triggerId: 7n,
    clOrdId: 3n,
    session: 1,
    what: 'fired',
    reason: null,
    replayed: false,
    row: {
      instrument: 42,
      side: 'sell',
      qty: 500n as Lots,
      source: 'last',
      op: 'le',
      level: 99_000n,
      ordType: 'market',
      price: 0n,
      tif: '',
      reduceOnly: true,
      oco: 0n,
    } as unknown as TriggerNote['row'],
    ...(firedQty === undefined ? {} : { firedQty: firedQty as Lots }),
  });

  it('names a reduce-only clip with the trigger quantity', () => {
    expect(noteText(market, note(300n))).toMatch(/: fired 3\.00 of 5\.00 \(reduce-only clip\)$/);
  });

  it('does not call a short fire a reduce-only clip when the trigger is not reduce-only', () => {
    const n = note(300n);
    const plain = { ...n, row: n.row === null ? null : { ...n.row, reduceOnly: false } };
    expect(noteText(market, plain)).toMatch(/: fired 3\.00 of 5\.00$/);
  });

  it('shows the whole quantity plainly, and "fired" alone without it', () => {
    expect(noteText(market, note(500n))).toMatch(/: fired 5\.00$/);
    expect(noteText(market, note())).toMatch(/: fired$/);
  });

  it('decodes the fired quantity when the report carries it', () => {
    const m = msg({
      type: 'triggerFired',
      acctSeq: '2',
      seq: '5',
      index: 0,
      t: '5',
      session: 1,
      replayed: false,
      triggerId: '7',
      clOrdId: '3',
      qty: '300',
    });
    expect(m.type === 'triggerFired' && m.qty).toBe(300n);
  });
});

describe('IM under the scenario rule', () => {
  it('is a portfolio margin with no per-position split', () => {
    const a = new AccountStore();
    expect(portfolioMargined(a)).toBe(false);
    a.setEconomics({ margin: { rule: SCENARIO_RULE } } as unknown as Economics);
    expect(portfolioMargined(a)).toBe(true);
    a.setEconomics({ margin: { rule: 'xynthex-m2/1' } } as unknown as Economics);
    expect(portfolioMargined(a)).toBe(false);
  });
});
