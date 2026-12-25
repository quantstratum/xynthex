// @vitest-environment jsdom
// QA N38 to N42 (live 1.2.26). N38: under 760 px the preferences opened
// from the rail were painted under the content. N39: the ticket said a
// limit beyond the price band "fills like a market order"; the venue
// rejects it (GTC) or clips it (IOC, FOK, market). N40: Max was not the
// Max size the ticket shows. N41: Max of a reduce only order was the
// opening size. N42: the run change notice never said that stops and take
// profits were cancelled too. And the chain opened on the greeks on a
// narrow screen. The venue's figures are in vectors/preview.json.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { bandEdge, beyondBand, MARKET_COLLAR, priceBand } from '../src/store/priceBand';
import type { PreviewAccount, PreviewEnv, PreviewSpec } from '../src/store/preview';
import { exact, publishedFromWire, type Ticks } from '../src/units';
import { accountTimeline } from '../src/ui/AccountTimeline';
import { scrollPricesIntoView } from '../src/ui/OptionsChain';
import { cancelledText, carriedText, heldText, RunChangeNotice } from '../src/ui/RunStates';
import { marketBandNote, marginNote } from '../src/ui/TicketNote';
import { marketMaxSize } from '../src/ui/TicketPreview';
import { farPriceNote, TicketPanel } from '../src/ui/Trading';
import styles from '../src/ui/Trading.module.css';
import { decodeServer } from '../src/wire/decode';
import { definition, FakeNet, FakeTimers, released, SEND } from './fake';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const read = (p: string) => readFileSync(join(process.cwd(), p), 'utf8');

interface Vectors {
  maxQty: string;
  index: string;
  marks: [number, string][];
  economics: { m2v4: object };
  instruments: {
    id: number;
    kind: string;
    tick: string;
    lot: string;
    contractSize: string;
    strike: string | null;
    putCall: string | null;
  }[];
  admission: {
    name: string;
    rule: string;
    view: Record<'cash' | 'xyz' | 'collateral' | 'equity' | 'mm', string>;
    order: { instrument: number; side: 'buy' | 'sell'; price: string };
    maxSize: string;
  }[];
  collarTicks: string;
  market: {
    name: string;
    view: Record<'cash' | 'xyz' | 'collateral' | 'equity' | 'mm', string>;
    positions: [number, string][];
    instrument: number;
    side: 'buy' | 'sell';
    best: string;
    maxSize: string;
  }[];
  bands: {
    kind: string;
    mark: string;
    index: string;
    tick: string;
    band: { low: string; high: string } | null;
  }[];
}
const v = JSON.parse(read('test/vectors/preview.json')) as Vectors;

const welcome = (runId = 'aaaa1111-0000') => ({
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId,
  cashDecimals: 6,
  xyzQuantum: '0.001',
  economics: v.economics.m2v4,
});

const PERP = 6;
const OPT = 100;
const E = '1806048000000000000';
interface Level {
  side: 'bid' | 'ask';
  price: string;
  qty: string;
}

/** A ticket under xynthex-m2/4 on a perpetual (the mark at 100) or a call (at 5), the index at 100. */
function ticket({
  kind = 'Perpetual',
  levels = [
    { side: 'bid', price: '9999', qty: '500' },
    { side: 'ask', price: '10001', qty: '500' },
  ],
  collateral = '1000000000',
  maxQty = '1000000',
  minQty = '1',
  lots = '0',
  orders: open = [],
}: {
  kind?: 'Perpetual' | 'Option';
  levels?: readonly Level[];
  collateral?: string;
  maxQty?: string;
  minQty?: string;
  lots?: string;
  orders?: readonly { side: 'buy' | 'sell'; price: string; leaves: string }[];
} = {}) {
  const net = new FakeNet();
  const options = { url: 'u', token: 't', socket: net.factory, timers: new FakeTimers() };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  const os = net.last();
  const id = kind === 'Perpetual' ? PERP : OPT;
  ms.open();
  ms.emit(welcome());
  ms.emit(
    definition(id, kind === 'Option' ? 'XYZ-20270105-100-C' : 'XYZ-PERP', kind, 1, {
      tick: '0.01',
      lot: '1',
      minQty,
      maxQty,
      ...(kind === 'Option'
        ? { contractSize: '0.1', expiry: E, strike: '100', putCall: 'Call' }
        : {}),
    }),
  );
  market.watchInstrument(id);
  market.watch('reference');
  let seq = 0;
  const at = () => {
    seq += 1;
    return { ...released(seq + 1), instrument: id, instSeq: String(seq) };
  };
  ms.emit({ type: 'bookSnapshot', ...at(), part: 0, lastPart: true, levels });
  const mark = (value: string) => {
    ms.emit({ type: 'mark', ...at(), eventT: '1', value });
  };
  mark(kind === 'Option' ? '5' : '100');
  ms.emit({
    type: 'refSnapshot',
    ...released(90),
    refSeq: '4',
    index: { eventT: '1', value: '100', stale: false },
    forwards: [],
    fixings: [],
  });
  os.open();
  os.emit(welcome());
  os.emit({
    type: 'accountSnapshot',
    id: 1,
    seq: '1',
    t: E,
    orders: open.map((o, n) => ({
      orderId: String(n + 1),
      clOrdId: String(n + 1),
      session: 3,
      instrument: id,
      cumQty: '0',
      status: 'new',
      ...o,
    })),
    positions: lots === '0' ? [] : [{ instrument: id, lots }],
    collateral: {
      seq: '1',
      t: E,
      cash: collateral,
      xyz: '0',
      equity: collateral,
      collateral,
      im: '0',
      mm: '0',
    },
    liquidation: null,
  });
  orders.openSession('on');
  os.emit({
    type: 'sessionInfo',
    session: 3,
    account: 7,
    cod: 'on',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  const instrument = market.store.instrument(id) as Instrument;
  render(<TicketPanel orders={orders} instrument={instrument} market={market.store} />);
  fireEvent.click(screen.getByText('IM · Fee'));
  return { market: market.store, orders, os, mark, instrument };
}

const cell = (label: string) => screen.getByText(label).parentElement?.lastElementChild;
const typed = (label: string, value: string) => {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
};
const quantity = () => screen.getByLabelText<HTMLInputElement>('quantity').value;
const chip = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const press = (name: string) => {
  fireEvent.click(chip(name));
  return quantity();
};
const note = () =>
  screen
    .getByRole('form', { name: 'order ticket' })
    .querySelector(`.${styles.sendNote}`)
    ?.textContent.trim();
/** TIF and Reduce only are under the ticket's More (QA 57): open them. */
const more = () => {
  const b = screen.queryByRole('button', { name: /^More options/ });
  if (b !== null) fireEvent.click(b);
};
/** "1,234 · margin" as the quantity field writes it. */
const sizeOf = (label: string) => cell(label)?.textContent.split(' ')[0]?.replaceAll(',', '');

describe('N38: the preferences open over the panels under 760 px', () => {
  it('the sticky rail, a stacking context, is over the panels and under the top bar popovers', () => {
    const css = read('src/ui/App.module.css').replace(/\/\*[\s\S]*?\*\//g, '');
    const rail = /\.body > :nth-child\(1\) \{([^}]*)\}/.exec(css)?.[1] ?? '';
    expect(rail).toMatch(/position: sticky;/);
    const level = /z-index: (\d+);/.exec(rail)?.[1] ?? '0';
    // The panels' own layers go up to 4 (the chain's sticky header); the
    // instrument picker and the account menu are at 10.
    expect(level).toBe('9');
    expect(/\.popover \{[^}]*z-index: (\d+);/.exec(css)?.[1]).toBe('10');
  });
});

describe('N38: the other popovers of the top bar', () => {
  it("the chart's pane separators (z-index 50) stay in the chart, under the instrument picker", () => {
    const css = read('src/ui/chart/CandleChart.module.css').replace(/\/\*[\s\S]*?\*\//g, '');
    expect(/\n\.canvas \{([^}]*)\}/.exec(css)?.[1]).toMatch(/isolation: isolate;/);
  });

  it('the instrument picker fits a 320 px window', () => {
    const css = read('src/ui/App.module.css');
    expect(/\n\.popover \{([^}]*)\}/.exec(css)?.[1]).toMatch(/max-width: calc\(100vw - 12px\);/);
  });
});

describe('N39: a limit beyond the price band says what the venue does', () => {
  it('the band has the edges of the venue (PriceBand)', () => {
    expect(v.bands.length).toBeGreaterThan(10);
    for (const c of v.bands) {
      const b = priceBand(
        c.kind,
        exact(publishedFromWire(c.mark)),
        exact(publishedFromWire(c.index)),
        publishedFromWire(c.tick),
      );
      expect(b === null ? null : { low: String(b.low), high: String(b.high) }, c.mark).toEqual(
        c.band,
      );
    }
  });

  it('only the side that takes is banded', () => {
    const b = { low: 95n, high: 105n };
    expect(beyondBand(b, 'buy', 105n)).toBe(false);
    expect(beyondBand(b, 'buy', 106n)).toBe(true);
    expect(beyondBand(b, 'buy', 1n)).toBe(false);
    expect(beyondBand(b, 'sell', 94n)).toBe(true);
    expect(beyondBand(b, 'sell', 1000n)).toBe(false);
    expect([bandEdge(b, 'buy'), bandEdge(b, 'sell')]).toEqual([105n, 95n]);
  });

  it('per time in force, with the edge: the QA case', () => {
    ticket();
    more();
    typed('price', '105.51');
    typed('quantity', '1');
    expect(note()).toBe('Rejected above 105.00, where the price band ends');
    const tif = (value: string) => {
      fireEvent.change(screen.getByLabelText('time in force'), { target: { value } });
    };
    tif('ioc');
    expect(note()).toBe('Fills only up to 105.00, where the price band ends');
    tif('fok');
    expect(note()).toBe('Fills whole up to 105.00 or not at all: the price band ends there');
    fireEvent.click(screen.getByText('Sell / Short'));
    typed('price', '94.99');
    expect(note()).toBe('Fills whole down to 95.00 or not at all: the price band ends there');
    tif('gtc');
    expect(note()).toBe('Rejected below 95.00, where the price band ends');
    // It still asks before it goes; the band's edge itself does not.
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(screen.getByRole('alertdialog').textContent).toContain('Beyond the price band (95.00).');
  });

  it('inside the band: from 1% through on it says it fills like a market order, and sends', () => {
    const { os } = ticket();
    typed('quantity', '1');
    typed('price', '101');
    expect(note()).toBe('');
    typed('price', '101.01');
    expect(note()).toBe('Limit 1.0% through the market: fills like a market order');
    typed('price', '105');
    expect(note()).toBe('Limit 5.0% through the market: fills like a market order');
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(os.sent.at(-1)).toMatchObject({ type: 'newOrder', price: '10500' });
  });

  it('an option: 5% of the index around the mark, and a mark of 0 still has a band', () => {
    const { market, mark, instrument } = ticket({ kind: 'Option' });
    const far = (p: bigint, side: 'buy' | 'sell') =>
      farPriceNote(instrument, p as Ticks, side, market)?.text;
    expect(far(1000n, 'buy')).toMatch(/fills like a market order$/);
    expect(far(1001n, 'buy')).toBe('Rejected above 10.00, where the price band ends');
    act(() => {
      mark('0');
    });
    expect(far(501n, 'buy')).toBe('Rejected above 5.00, where the price band ends');
    expect(far(500n, 'buy')).toBeUndefined();
  });

  it('a market order that needs a level beyond the band says where it stops', () => {
    ticket({
      levels: [
        { side: 'ask', price: '10001', qty: '5' },
        { side: 'ask', price: '10600', qty: '5' },
      ],
    });
    fireEvent.click(screen.getByText('Market'));
    typed('quantity', '5');
    expect(note()).toBe('');
    typed('quantity', '6');
    expect(note()).toBe(
      'Fills only up to 105.00, where the price band ends: the rest is cancelled',
    );
    expect(marketBandNote(null, [], 1n, {} as Instrument, 'buy')).toBeNull();
  });
});

describe('N40: Max is the Max size, and the shares are fractions of it', () => {
  it("the collar is the live presets'", () => {
    const rfull = read('../crates/xynthex-scenarios/src/rfull.rs');
    const collars = [...rfull.matchAll(/^\s*collar: Ticks\(([\d_]+)\),/gm)].map((m) =>
      m[1]?.replaceAll('_', ''),
    );
    expect(collars).toEqual([String(MARKET_COLLAR)]);
    expect(v.collarTicks).toBe(String(MARKET_COLLAR));
  });

  it('a market max size is the largest the venue admits (it reserves at the collar limit)', () => {
    const w = decodeServer(JSON.stringify(welcome()));
    if (w.type !== 'welcome' || w.economics === undefined) throw new Error('no economics');
    const specs = new Map(v.instruments.map((i) => [i.id, i as unknown as PreviewSpec]));
    const marks = new Map(v.marks);
    const env: PreviewEnv = {
      economics: w.economics,
      cashDecimals: 6,
      spec: (id) => specs.get(id) ?? null,
      prices: {
        index: exact(publishedFromWire(v.index)),
        mark: (id) => exact(publishedFromWire(marks.get(id) ?? '0')),
      },
    };
    expect(v.market.length).toBeGreaterThan(4);
    for (const c of v.market) {
      const acct: PreviewAccount = {
        cash: BigInt(c.view.cash),
        xyz: BigInt(c.view.xyz),
        collateral: BigInt(c.view.collateral),
        equity: BigInt(c.view.equity),
        mm: BigInt(c.view.mm),
        im: 0n,
        positions: new Map(c.positions.map(([id, q]) => [id, BigInt(q)])),
        resting: [],
      };
      const i = { ...specs.get(c.instrument), maxQty: BigInt(v.maxQty) } as unknown as Instrument;
      const m = marketMaxSize(env, acct, [{ price: BigInt(c.best), qty: 1n }], i, c.side);
      expect(typeof m === 'object' && m !== null ? String(m.admitted) : m, c.name).toBe(c.maxSize);
    }
  });

  /** Max against the venue's exact limit: 1% of the margin kept (QA N44), and it says so. */
  const keepsCushion = (exactly: string | undefined): bigint => {
    const max = press('Max');
    const limit = BigInt(exactly ?? '0');
    expect(sizeOf('Max size')).toBe(max);
    expect(cell('Max size')?.textContent).toMatch(/ · 1% kept$/);
    expect(chip('Max').title).toMatch(/1% of your available margin is left free/);
    expect(BigInt(max) < limit).toBe(true);
    expect(BigInt(max) * 1000n >= limit * 989n).toBe(true);
    // A size typed above it is the venue's to admit, up to its exact limit.
    const refused = 'Needs more margin than you have: the venue refuses it';
    typed('quantity', String(limit));
    expect(note()).not.toBe(refused);
    typed('quantity', String(limit + 1n));
    expect(note()).toBe(refused);
    return BigInt(max);
  };

  it('XYZ-PERP Buy Limit at the mark with 10 M USDC: the size the venue admits, not 1x notional', () => {
    const c = v.admission.find((a) => a.name === 'm2/4 perp at the mark with 10 M USDC');
    ticket({ collateral: c?.view.cash ?? '' });
    typed('price', '100');
    const whole = keepsCushion(c?.maxSize);
    expect(press('25%')).toBe(String(whole / 4n));
    expect(press('50%')).toBe(String(whole / 2n));
    expect(press('75%')).toBe(String((whole * 3n) / 4n));
    expect(chip('75%').title).toMatch(/of the max size/);
  });

  it('an option Sell Limit: its margin, not the max order size', () => {
    const c = v.admission.find((a) => a.name === 'm2/4 short call with 1 M USDC');
    ticket({ kind: 'Option', collateral: c?.view.cash ?? '' });
    fireEvent.click(screen.getByText('Sell'));
    typed('price', '5.02');
    keepsCushion(c?.maxSize);
    expect(c?.maxSize).not.toBe('1000000');
  });

  it('an option Buy Market: what the book holds', () => {
    ticket({ kind: 'Option', levels: [{ side: 'ask', price: '505', qty: '1' }] });
    fireEvent.click(screen.getByText('Market'));
    expect(cell('Max size (est.)')?.textContent).toBe('1 · book depth');
    expect(press('Max')).toBe('1');
  });

  it('follows the mark with the row, without a render of the ticket', () => {
    const { mark } = ticket();
    typed('price', '100');
    const before = press('Max');
    act(() => {
      mark('90');
    });
    expect(press('Max')).not.toBe(before);
    expect(quantity()).toBe(sizeOf('Max size'));
  });

  it('a max size under the minimum is not offered', () => {
    ticket({ minQty: '10', collateral: '50000000' });
    typed('price', '100');
    expect(sizeOf('Max size')).toBe('4');
    expect(chip('Max').disabled).toBe(true);
    expect(chip('Max').title).toBe('The max size is under the min order size');
  });

  it('at Max the ticket says the margin is used up; at half it does not', () => {
    ticket();
    typed('price', '100');
    press('Max');
    expect(note()).toMatch(/^Uses 9\d\.\d% of your margin: little is left/);
    press('50%');
    expect(note()).toBe('');
    typed('quantity', '900');
    expect(note()).toBe('Needs more margin than you have: the venue refuses it');
    expect(marginNote(null)).toBeNull();
  });
});

describe('N41: Max of a reduce only order is what it can reduce', () => {
  const reduceOnly = () => {
    more();
    fireEvent.click(screen.getByRole('checkbox', { name: 'Reduce only' }));
  };

  it('the position, less the open orders on that side', () => {
    ticket({
      lots: '10',
      orders: [
        { side: 'sell', price: '10100', leaves: '3' },
        { side: 'buy', price: '9900', leaves: '2' },
      ],
    });
    reduceOnly();
    typed('price', '100');
    // A long: a buy reduces nothing.
    expect(chip('Max').disabled).toBe(true);
    expect(chip('Max').title).toBe('Reduce only: no position left to reduce on this side');
    fireEvent.click(screen.getByText('Sell / Short'));
    expect(press('Max')).toBe('7');
    expect(cell('Max size')?.textContent).toBe('7 · position');
    expect(press('50%')).toBe('3');
  });

  it('at market the position, whatever the book holds, and under the minimum as a dust close', () => {
    ticket({ lots: '-4', minQty: '5', levels: [{ side: 'ask', price: '10001', qty: '1' }] });
    reduceOnly();
    fireEvent.click(screen.getByText('Market'));
    expect(press('Max')).toBe('4');
    expect(cell('Max size (est.)')?.textContent).toBe('4 · position');
  });
});

describe('N42: the run change notice counts the stops and take profits', () => {
  const held = { positions: 2, orders: 1, stops: 1, takeProfits: 0, unprotected: 1 };

  it('says what was cancelled and which positions lost their stop', () => {
    expect(carriedText(held)).toBe(
      'your 1 order and 1 stop were cancelled, so 1 position carries on without its stop; your balances and 2 positions carry on into run',
    );
    expect(cancelledText({ ...held, orders: 0, takeProfits: 2, unprotected: 0 })).toBe(
      'your 1 stop and 2 take profits were cancelled',
    );
    expect(cancelledText({ ...held, orders: 0, unprotected: 0 })).toBe('your 1 stop was cancelled');
    expect(cancelledText({ ...held, stops: 2, unprotected: 2 })).toMatch(
      /, so 2 positions carry on without their stops$/,
    );
    // Some were settled: which is not known here, so no count.
    expect(cancelledText(held, 1)).toMatch(
      /, so any position they protected carries on without its stop$/,
    );
    expect(cancelledText(held, 2)).toBe('your 1 order and 1 stop were cancelled');
    expect(cancelledText({ positions: 1, orders: 0 })).toBeNull();
    expect(heldText({ ...held, positions: 0, orders: 0 })).toBe('1 stop');
  });

  it('from the account view at the end of the run, and in Account events after Dismiss', () => {
    const net = new FakeNet();
    const orders = new OrdersClient({
      url: 'u',
      token: 't',
      socket: net.factory,
      timers: new FakeTimers(),
    });
    orders.start();
    net.last().open();
    net.last().emit(welcome());
    const trigger = {
      triggerId: '4',
      clOrdId: '77',
      session: 3,
      instrument: 6,
      side: 'sell',
      qty: '3',
      source: 'mark',
      op: 'atOrBelow',
      level: '9000',
      ordType: 'market',
      price: '0',
      tif: '',
      reduceOnly: true,
      oco: '0',
    };
    net.last().emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '50',
      t: E,
      orders: [],
      triggers: [
        trigger,
        { ...trigger, triggerId: '5', clOrdId: '78', op: 'atOrAbove', level: '12000' },
        // A buy stop over a long opens more: it protected nothing.
        { ...trigger, triggerId: '6', clOrdId: '79', instrument: 7, side: 'buy', op: 'atOrAbove' },
      ],
      positions: [
        { instrument: 6, lots: '3' },
        { instrument: 7, lots: '2' },
      ],
      collateral: null,
      liquidation: null,
    });
    render(<RunChangeNotice orders={orders} />);
    act(() => {
      orders.newRun('bbbb2222-0000');
    });
    const ended =
      'your 2 stops and 1 take profit were cancelled, so 1 position carries on without its stop';
    expect(screen.getByRole('status', { name: 'run changed' }).textContent).toContain(
      `Run aaaa·1111 ended: ${ended}; your balances and 2 positions carry on into run bbbb·2222`,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(screen.queryByRole('status', { name: 'run changed' })).toBeNull();
    const market = {
      instrument: () => undefined,
      runStatus: () => ({ startT: 5n }),
    } as unknown as MarketStore;
    expect(accountTimeline(orders, market)).toMatchObject([
      { t: 5n, kind: 'Run change', tone: 'sealing', detail: `run aaaa·1111 ended: ${ended}` },
    ]);
  });
});

describe('the chain opens on its prices when it is wider than its panel', () => {
  /** A 912 px table (greeks of 300 px a side, prices of 312) in a panel of `width`, scrolled to `from`. */
  function chain(width: number, from = 0) {
    const wrap = document.createElement('div');
    wrap.innerHTML =
      '<table><thead><tr><th aria-label="call bid"></th><th aria-label="put bid"></th></tr></thead></table>';
    Object.defineProperties(wrap, {
      clientWidth: { value: width },
      scrollWidth: { value: 912 },
    });
    wrap.scrollLeft = from;
    const box = (left: number, w: number) => () =>
      ({ left: left - wrap.scrollLeft, right: left + w - wrap.scrollLeft }) as DOMRect;
    wrap.getBoundingClientRect = () => ({ left: 0, right: width }) as DOMRect;
    const [bid, last] = [...wrap.querySelectorAll('th')] as unknown as [HTMLElement, HTMLElement];
    bid.getBoundingClientRect = box(300, 50);
    last.getBoundingClientRect = box(562, 50);
    return wrap;
  }

  it('narrow: the call Bid is the first column; wider: both sides centred on the strike', () => {
    expect(scrollPricesIntoView(chain(290))).toBe(300);
    expect(scrollPricesIntoView(chain(290, 120))).toBe(300);
    expect(scrollPricesIntoView(chain(712))).toBe(100);
    expect(scrollPricesIntoView(chain(912))).toBeNull();
    expect(scrollPricesIntoView(null)).toBeNull();
  });
});
