// @vitest-environment jsdom
// QA 83: the wings of the chain. On live v1.0.13 (expiry 05 Jan) the deep
// ITM 940 call, marked at (below, by the discount) its intrinsic, showed
// "—" for every greek and the IV, while the 940 put with a mark of a few
// quanta showed an IV of 63.5% and a delta of 0.00; the 950 call showed a
// delta of 1.00. A mark with no implied volatility (at or below intrinsic,
// zero, or under the least time value) now takes the smile's IV at its
// strike: both legs of a strike show values, those from the smile set
// apart (italic, the smile title), in the chain, the contract panel, the
// greeks by strike and the positions' delta. The marks below are the
// engine's, read from the live run (6 decimals).
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import { impliedVol, MIN_TIME_VALUE } from '../src/store/black76';
import { derivedOf, MARK_TITLE, PAIR_TITLE, shownOf, SMILE_TITLE } from '../src/store/greeks';
import type { Instrument, MarketStore } from '../src/store/market';
import { ivAtStrike } from '../src/store/volMath';
import { atmIv, OptionsChain } from '../src/ui/OptionsChain';
import { positionDelta } from '../src/ui/Trading';
import { formatGeometry, publishedFromWire } from '../src/units';
import { definition, FakeNet, FakeTimers, released } from './fake';

const p = publishedFromWire;
/** The live run's clock, floored to the minute as the chain's, and the 05 Jan expiry. */
const NOW = 1_799_108_700_000_000_000n;
const EXPIRY = 1_799_136_000_000_000_000n;
const FORWARD = '1007.029208';
/** Strike: [call mark, put mark], live. */
const MARKS: Record<number, [string, string]> = {
  900: ['107.025509', '0.000000'],
  910: ['97.025855', '0.000000'],
  920: ['87.026203', '0.000003'],
  930: ['77.026589', '0.000043'],
  940: ['67.027395', '0.000504'],
  950: ['57.031632', '0.004395'],
  960: ['47.056561', '0.028978'],
  970: ['37.173939', '0.146011'],
  980: ['27.598554', '0.570280'],
  990: ['18.785340', '1.756721'],
  1000: ['11.388434', '4.359469'],
  1010: ['5.969560', '8.940249'],
  1020: ['2.633567', '15.603911'],
  1030: ['0.956305', '23.926303'],
  1040: ['0.280970', '33.250622'],
  1050: ['0.065965', '43.035272'],
  1060: ['0.012268', '52.981229'],
  1070: ['0.001797', '62.970412'],
  1080: ['0.000207', '72.968477'],
  1090: ['0.000019', '82.967943'],
  1100: ['0.000001', '92.967580'],
};
const STRIKES = Array.from({ length: 21 }, (_, n) => 900 + 10 * n);
const callId = (k: number) => 2 * k;
const putId = (k: number) => 2 * k + 1;

const option = (k: number, putCall: 'Call' | 'Put') =>
  ({
    id: putCall === 'Call' ? callId(k) : putId(k),
    symbol: `XYZ-20270105-${String(k)}-${putCall[0] ?? ''}`,
    kind: 'Option',
    putCall,
    strike: p(String(k)),
    expiry: EXPIRY,
    underlying: 'XYZ',
    tick: p('0.01'),
    lot: p('1'),
    contractSize: p('0.1'),
  }) as unknown as Instrument;
const LIST = STRIKES.flatMap((k) => [option(k, 'Call'), option(k, 'Put')]);

/** A market store with what the greeks read: the listing, the marks, the forward and the clock. */
function market(marks: Record<number, [string | null, string | null]> = MARKS): MarketStore {
  const list = LIST.filter((i) => marks[Math.floor(i.id / 2)] !== undefined);
  const markOf = (id: number) => {
    const m = marks[Math.floor(id / 2)];
    const v = id % 2 === 0 ? m?.[0] : m?.[1];
    return v === undefined || v === null ? null : p(v);
  };
  return {
    instrumentList: () => list,
    instrument: (id: number) => list.find((i) => i.id === id),
    mark: markOf,
    forward: () => ({ t: NOW, value: p(FORWARD) }),
    simulatedTime: () => NOW,
  } as unknown as MarketStore;
}
const at = (k: number, pc: 'Call' | 'Put') =>
  LIST.find((i) => i.strike === p(String(k)) && i.putCall === pc);
const shown = (s: MarketStore, k: number, pc: 'Call' | 'Put') =>
  shownOf(s, at(k, pc), p(FORWARD), NOW);

describe('the solver: a mark with too little time value has no IV', () => {
  // EXPIRY - NOW: 27,300 s.
  const t = 27_300 / (365 * 86_400);
  const f = 1007.029208;
  it('a far OTM mark of one quantum no longer solves to the first guess (50%)', () => {
    expect(impliedVol({ f, k: 1100, t, call: true }, 0.000001)).toBeNull();
  });
  it('the 940 call, marked under the undiscounted intrinsic, has none', () => {
    expect(impliedVol({ f, k: 940, t, call: true }, 67.027395)).toBeNull();
  });
  it("the threshold is the engine's book_vol default, relative to the forward", () => {
    expect(MIN_TIME_VALUE).toBe(1e-5);
    // 0.028978 of time value on 1,007: above it; 0.004395: under it.
    expect(impliedVol({ f, k: 960, t, call: false }, 0.028978)).not.toBeNull();
    expect(impliedVol({ f, k: 950, t, call: false }, 0.004395)).toBeNull();
  });
});

describe('the smile at a strike', () => {
  const nodes = [
    { strike: 960, iv: 0.63 },
    { strike: 1000, iv: 0.62 },
    { strike: 1060, iv: 0.61 },
  ];
  it('linear between strikes, flat beyond the ends, none without nodes', () => {
    expect(ivAtStrike(nodes, 980)).toBeCloseTo(0.625, 12);
    expect(ivAtStrike(nodes, 1000)).toBe(0.62);
    expect(ivAtStrike(nodes, 900)).toBe(0.63);
    expect(ivAtStrike(nodes, 1200)).toBe(0.61);
    expect(ivAtStrike([], 1000)).toBeNull();
  });
});

describe('the wings show smile values on both legs (QA 83)', () => {
  const s = market();
  it('940: both legs from the smile, the same IV, the call at its limit delta 1.00', () => {
    const c = shown(s, 940, 'Call');
    const q = shown(s, 940, 'Put');
    expect(c?.model).toBe(true);
    expect(q?.model).toBe(true);
    expect(c?.iv).toBe(q?.iv);
    expect(formatGeometry(c?.delta, 2)).toBe('1.00');
    expect(Math.abs(q?.delta ?? 1)).toBeLessThan(0.005);
    // Black-76 parity: call delta less put delta is one, the same gamma and vega.
    expect((c?.delta ?? 0) - (q?.delta ?? 0)).toBeCloseTo(1, 12);
    expect(c?.gamma).toBeCloseTo(q?.gamma ?? NaN, 12);
    expect(c?.vega).toBeCloseTo(q?.vega ?? NaN, 12);
  });
  it('the smile below the last invertible strike is flat at the 960 put (the OTM leg)', () => {
    const node = derivedOf(s, at(960, 'Put'), p(FORWARD), NOW)?.iv;
    expect(node).toBeDefined();
    for (const k of [900, 940, 950]) {
      expect(shown(s, k, 'Call')?.iv).toBe(node);
      expect(shown(s, k, 'Put')?.iv).toBe(node);
    }
  });
  it('950 and 900: the deep ITM call reads 1.00, as 940; the far OTM put about 0', () => {
    for (const k of [900, 950]) {
      expect(formatGeometry(shown(s, k, 'Call')?.delta, 2)).toBe('1.00');
      expect(shown(s, k, 'Call')?.model).toBe(true);
    }
    // The ITM puts above: -1.00, from the smile.
    const put = shown(s, 1100, 'Put');
    expect(put?.model).toBe(true);
    expect(formatGeometry(put?.delta, 2)).toBe('-1.00');
  });
  it("both legs of a strike show the out of the money option's IV", () => {
    // The forward is 1007.03: the put is out of the money at 1000, the call at 1010.
    for (const [k, otm, itm] of [
      [1000, 'Put', 'Call'],
      [1010, 'Call', 'Put'],
    ] as const) {
      const iv = derivedOf(s, at(k, otm), p(FORWARD), NOW)?.iv;
      expect(iv).toBeDefined();
      expect(derivedOf(s, at(k, itm), p(FORWARD), NOW)?.iv).not.toBe(iv);
      expect(shown(s, k, otm)).toMatchObject({ iv, model: false, paired: false });
      expect(shown(s, k, itm)).toMatchObject({ iv, model: false, paired: true });
      expect((shown(s, k, 'Call')?.delta ?? 0) - (shown(s, k, 'Put')?.delta ?? 0)).toBeCloseTo(
        1,
        12,
      );
    }
  });
  it('with no IV on the out of the money option, the other keeps its own', () => {
    const half = market({ ...MARKS, 1000: ['11.388434', null] });
    expect(shown(half, 1000, 'Call')).toMatchObject({
      iv: derivedOf(half, at(1000, 'Call'), p(FORWARD), NOW)?.iv,
      model: false,
      paired: false,
    });
  });
  it("the ATM IV is the ATM row's", () => {
    const rows = STRIKES.map((k) => ({
      strike: p(String(k)),
      call: at(k, 'Call') ?? null,
      put: at(k, 'Put') ?? null,
    }));
    const atm = atmIv(s, rows, p(FORWARD), NOW);
    // 1010 is the nearest strike to the forward.
    expect(atm).toBe(shown(s, 1010, 'Call')?.iv);
    expect(atm).toBe(shown(s, 1010, 'Put')?.iv);
  });
  it('no IV anywhere in the expiry: "—" on both legs, never one side only', () => {
    const none = market({ 940: ['67.027395', '0.000000'], 950: ['57.031632', null] });
    expect(shown(none, 940, 'Call')).toBeNull();
    expect(shown(none, 940, 'Put')).toBeNull();
  });
  it('a leg with no mark yet waits for it', () => {
    const half = market({ ...MARKS, 940: ['67.027395', null] });
    expect(shown(half, 940, 'Put')).toBeNull();
    expect(shown(half, 940, 'Call')?.model).toBe(true);
  });
  it('the positions table: a deep ITM call position has its delta, not "—"', () => {
    const c = at(940, 'Call');
    if (c === undefined) throw new Error('no 940 call');
    // 10 lots of 0.1: one unit of the underlying, delta 1.00.
    expect(positionDelta(s, c, 10n)).toBe('+1.00');
  });
});

describe('the chain cells (QA 83)', () => {
  afterEach(cleanup);
  beforeEach(() => {
    localStorage.clear();
  });

  it('the 940 row shows smile values in italic on both legs, as its contract panel; 990 shows mark values', () => {
    let feed = 1;
    const rel = () => ({ ...released((feed += 1)), releaseT: NOW.toString() });
    const net = new FakeNet();
    const timers = new FakeTimers();
    const options = { url: 'u', token: 't', socket: net.factory, timers };
    const client = new MarketClient(options);
    const orders = new OrdersClient(options);
    client.start();
    const ms = net.last();
    ms.open();
    ms.emit({
      type: 'welcome',
      protocol: 1,
      feed: 1,
      heartbeatMs: 0,
      account: 7,
      runId: 'r',
      cashDecimals: 6,
      xyzQuantum: '0.001',
    });
    client.watch('all');
    const sub = (ms.sent as { type: string; id: number }[]).find((m) => m.type === 'subscribe');
    ms.emit({ type: 'definitionsEnd', id: sub?.id ?? 0, defSeq: '0' });
    client.watch('reference');
    let defs = 0;
    for (const k of STRIKES) {
      for (const pc of ['Call', 'Put'] as const) {
        ms.emit(
          definition(
            pc === 'Call' ? callId(k) : putId(k),
            `XYZ-20270105-${String(k)}-${pc[0] ?? ''}`,
            'Option',
            (defs += 1),
            {
              expiry: EXPIRY.toString(),
              strike: String(k),
              putCall: pc,
              underlying: 'XYZ',
            },
          ),
        );
      }
    }
    ms.emit({
      type: 'refSnapshot',
      ...rel(),
      refSeq: '1',
      index: { eventT: '1', value: FORWARD, stale: false },
      forwards: [{ expiry: EXPIRY.toString(), eventT: '1', value: FORWARD }],
      fixings: [],
    });
    orders.start();
    const os = net.last();
    os.open();
    render(
      <OptionsChain
        market={client}
        orders={orders}
        selected={callId(940)}
        onSelect={() => {}}
        onTrade={() => {}}
        ticket={null}
        picked={null}
        onPick={() => {}}
      />,
    );
    fireEvent.change(screen.getByLabelText('Strikes'), { target: { value: '2' } });
    act(() => {
      for (const k of STRIKES) {
        for (const [n, id] of [callId(k), putId(k)].entries()) {
          ms.emit({
            type: 'bookSnapshot',
            ...rel(),
            instrument: id,
            instSeq: '1',
            part: 0,
            lastPart: true,
            levels: [],
          });
          ms.emit({
            type: 'mark',
            ...rel(),
            instrument: id,
            instSeq: '2',
            eventT: '2',
            value: MARKS[k]?.[n],
          });
        }
      }
    });
    const row = (k: string) => {
      const r = screen.getAllByRole('row').find((tr) =>
        within(tr)
          .queryAllByRole('cell')
          .some(
            (td) =>
              td.textContent.trim().startsWith(k) &&
              /^[\d,]+\s*(ATM)?$/.test(td.textContent.trim()),
          ),
      );
      if (r === undefined) throw new Error(`no row ${k}`);
      return within(r).getAllByRole('cell');
    };
    const wing = row('940');
    const model = wing.filter((td) => td.dataset.model === 'true');
    // Delta, gamma, theta, vega and IV on each leg.
    expect(model.length).toBe(10);
    for (const td of model) {
      expect(td.title).toBe(SMILE_TITLE);
      expect(td.className).toMatch(/model/);
    }
    const texts = model.map((td) => td.textContent.trim());
    expect(texts).toContain('1.00');
    expect(texts.some((t) => t === '—')).toBe(false);
    const ivs = texts.filter((t) => t.endsWith('%'));
    expect(ivs.length).toBe(2);
    expect(ivs[0]).toBe(ivs[1]);
    const atm = row('990');
    expect(atm.some((td) => td.dataset.model === 'true')).toBe(false);
    expect(atm.filter((td) => td.title === MARK_TITLE).length).toBe(5);
    expect(atm.filter((td) => td.title === PAIR_TITLE).length).toBe(5);
    // The contract panel of the 940 call: the same smile values, set apart.
    const panel = within(screen.getByRole('region', { name: 'contract' }));
    const tiles = panel.getAllByTitle(SMILE_TITLE);
    expect(tiles.length).toBe(5);
    expect(tiles.every((t) => t.dataset.model === 'true')).toBe(true);
    expect(panel.getByText('Delta').nextElementSibling?.textContent).toBe('1.00');
    expect(panel.getByText('IV').nextElementSibling?.textContent).toBe(ivs[0]);
    expect(panel.getByText('Time').parentElement?.title).toBe('');
  });
});
