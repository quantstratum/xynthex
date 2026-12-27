// QA N44 (live 1.2.27): Max was the exact limit, refused as soon as the
// mark moved: it keeps 1% of the available margin. The exact limit stays
// pinned by the venue's vectors (preview.test.ts). And the account tabs at
// 320 px.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  admission,
  cushioned,
  maxSize,
  reserveMoves,
  type PreviewAccount,
  type PreviewEnv,
  type PreviewSide,
  type PreviewSpec,
} from '../src/store/preview';
import { exact, publishedFromWire } from '../src/units';
import { decodeServer } from '../src/wire/decode';

const read = (p: string) => readFileSync(join(process.cwd(), p), 'utf8');

const welcome = {
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 0,
  account: 7,
  runId: 'aaaa1111-0000',
  cashDecimals: 6,
  xyzQuantum: '0.001',
};

interface Vectors {
  index: string;
  marks: [number, string][];
  economics: { m2v4: object };
  instruments: { id: number }[];
}
const v = JSON.parse(read('test/vectors/preview.json')) as Vectors;
const SPOT = 0;
const PERP = 1;
const CALL = 3;

/** The vectors' venue under xynthex-m2/4, the marks (and index) moved by `by` percent. */
function env(by = 0n): PreviewEnv {
  const w = decodeServer(JSON.stringify({ ...welcome, economics: v.economics.m2v4 }));
  if (w.type !== 'welcome' || w.economics === undefined) throw new Error('no economics');
  const specs = new Map(v.instruments.map((i) => [i.id, i as unknown as PreviewSpec]));
  const marks = new Map(v.marks);
  const moved = (text: string) => {
    const e = exact(publishedFromWire(text));
    return { mantissa: e.mantissa * (100n + by), scale: e.scale + 2 };
  };
  return {
    economics: w.economics,
    cashDecimals: 6,
    spec: (id) => specs.get(id) ?? null,
    prices: { index: moved(v.index), mark: (id) => moved(marks.get(id) ?? '0') },
  };
}
/** 1 M USDC, unless said. */
const account = (
  positions: [number, bigint][] = [],
  im = 0n,
  cash = 1_000_000_000_000n,
): PreviewAccount => ({
  cash,
  xyz: 0n,
  collateral: cash,
  equity: cash,
  mm: 0n,
  im,
  positions: new Map(positions),
  resting: [],
});
const CAP = 1_000_000n;

function sizes(
  instrument: number,
  side: PreviewSide,
  price: bigint,
  { atMarket = false, acct = account() }: { atMarket?: boolean; acct?: PreviewAccount } = {},
) {
  const order = { instrument, side, price };
  const limit = maxSize(env(), acct, order, CAP);
  const max = maxSize(env(), acct, order, CAP, (e, a, o) => cushioned(e, a, o, atMarket));
  if (typeof limit !== 'bigint' || typeof max !== 'bigint') throw new Error('not here');
  const fits = (qty: bigint, by = 0n) => {
    const a = admission(env(by), acct, { ...order, qty });
    return typeof a === 'object' && a.admitted;
  };
  return { limit, max, fits, order };
}

describe('N44: Max keeps a cushion of 1% of the available margin', () => {
  it.each([
    ['a perpetual limit at the mark', PERP, 'buy', 10_000n, false],
    ['a perpetual limit at 0.8 of the mark', PERP, 'buy', 8_000n, false],
    ['a perpetual sell at market', PERP, 'sell', 9_000n, true],
    ['a short option', CALL, 'sell', 502n, false],
  ] as const)('%s: under the exact limit, by about 1%%', (_, id, side, price, atMarket) => {
    const { limit, max, fits } = sizes(id, side, price, { atMarket });
    expect(limit < CAP).toBe(true);
    expect(max < limit).toBe(true);
    expect(max * 1000n >= limit * 980n).toBe(true);
    // The exact limit is what the venue takes now, and a typed size may use it.
    expect(fits(limit)).toBe(true);
    expect(fits(limit + 1n)).toBe(false);
    expect(fits(max + 1n)).toBe(true);
  });

  it('a small move of the mark refuses the exact limit, not Max', () => {
    // The mark up by 0.5%: the margin of the position grows with it.
    const { limit, max, order } = sizes(PERP, 'buy', 10_000n);
    const near = env();
    const up: PreviewEnv = {
      ...near,
      prices: {
        index: near.prices.index,
        mark: (id) => {
          const m = near.prices.mark(id);
          return m === null ? null : { mantissa: m.mantissa * 1005n, scale: m.scale + 3 };
        },
      },
    };
    const fits = (qty: bigint) => {
      const a = admission(up, account(), { ...order, qty });
      return typeof a === 'object' && a.admitted;
    };
    expect(fits(limit)).toBe(false);
    expect(fits(max)).toBe(true);
  });

  it('of the margin available, not of the whole collateral', () => {
    const lots = sizes(PERP, 'buy', 10_000n).limit / 2n;
    const { limit, max } = sizes(PERP, 'buy', 10_000n, {
      acct: account([[PERP, lots]], 500_000_000_000n),
    });
    expect(max < limit).toBe(true);
    expect(max * 1000n >= limit * 980n).toBe(true);
  });

  it('none for a size that only reduces the position', () => {
    const acct = account([[PERP, 5n]]);
    const order = { instrument: PERP, side: 'sell' as const, price: 10_000n, qty: 5n };
    expect(reserveMoves(env(), acct, order, true)).toBe(false);
    expect(cushioned(env(), acct, order, true)).toEqual(admission(env(), acct, order));
  });

  it('none for spot', () => {
    const { limit, max } = sizes(SPOT, 'buy', 10_000n, { acct: account([], 0n, 10_000_000n) });
    expect(limit < CAP).toBe(true);
    expect(max).toBe(limit);
  });

  it('an option bought with cash: none at its fee cap, one when the fee or the limit moves', () => {
    // At 0.05 the fee is its cap, a share of the premium.
    const acct = account([], 0n, 1_000_000_000n);
    const low = sizes(CALL, 'buy', 5n, { acct });
    expect(reserveMoves(env(), account(), { ...low.order, qty: 1n }, false)).toBe(false);
    expect(low.limit < CAP).toBe(true);
    expect(low.max).toBe(low.limit);
    // At 5.00 it is a share of the index.
    const high = sizes(CALL, 'buy', 500n, { acct });
    expect(reserveMoves(env(), account(), { ...high.order, qty: 100n }, false)).toBe(true);
    expect(high.max < high.limit).toBe(true);
    // At market the limit follows the book.
    expect(reserveMoves(env(), account(), { ...low.order, qty: 1n }, true)).toBe(true);
  });
});

describe('the account tabs at 320 px', () => {
  it('take the first row whole; the actions go under them', () => {
    const css = read('src/ui/Trading.module.css');
    const at = css.indexOf(
      '@media (width < 540px), (760px <= width < 900px) {\n  .account > .accountBar',
    );
    expect(at).toBeGreaterThan(0);
    const block = css.slice(at, css.indexOf('\n}\n', at));
    expect(block).toMatch(/\.accountBar \{\s*flex-wrap: wrap;/);
    expect(block).toMatch(/\.tabFit \{\s*flex-basis: 100%;/);
    expect(block).toMatch(/\.accountActions \{\s*flex: 1 1 100%;/);
  });
});
