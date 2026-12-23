// The client's pre-trade preview against the venue (XM8-14): every figure
// of `vectors/preview.json` comes from the venue's ledger and gate
// (crates/xynthex-ws/tests/preview_vectors.rs).

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { decodeServer } from '../src/wire/decode';
import {
  admission,
  feeQuanta,
  kCash,
  ledgerRealised,
  liquidationPrice,
  M2_V2_RULE,
  M2_V3_RULE,
  M2_V4_RULE,
  maxSize,
  scheduleOf,
  type PreviewAccount,
  type PreviewEnv,
  type PreviewSide,
  type PreviewSpec,
} from '../src/store/preview';
import { exact, type PublishedDecimal } from '../src/units';
import type { Economics } from '../src/wire/messages';

interface Vectors {
  cashDecimals: number;
  maxQty: string;
  index: string;
  marks: [number, string][];
  economics: { m2: unknown; m2v3: unknown; m2v4: unknown; pm: unknown };
  instruments: {
    id: number;
    kind: string;
    tick: string;
    lot: string;
    contractSize: string;
    strike: string | null;
    putCall: string | null;
  }[];
  fees: {
    instrument: number;
    maker: boolean;
    price: string;
    qty: string;
    index: string;
    fee: string;
  }[];
  admission: {
    name: string;
    rule: 'm2' | 'm2v3' | 'm2v4' | 'pm';
    view: { cash: string; xyz: string; collateral: string; equity: string; mm: string };
    positions: [number, string][];
    resting: { instrument: number; side: PreviewSide; price: string; leaves: string }[];
    order: { instrument: number; side: PreviewSide; price: string; qty: string };
    admitted: boolean;
    verdict: 'admitted' | 'insufficientCollateral' | 'reduceOnly';
    figures: { required: string; available: string } | null;
    maxSize: string;
  }[];
  realised: {
    instrument: number;
    fills: { side: PreviewSide; price: string; qty: string; realised: string; fee: string }[];
  };
}

const v = JSON.parse(
  readFileSync(new URL('./vectors/preview.json', import.meta.url), 'utf8'),
) as Vectors;

/** The economics as the welcome decoder reads them off the wire. */
function economics(raw: unknown): Economics {
  const w = decodeServer(
    JSON.stringify({
      type: 'welcome',
      protocol: 1,
      feed: 1,
      heartbeatMs: 1000,
      account: 1,
      runId: 'r',
      cashDecimals: v.cashDecimals,
      xyzQuantum: '0.001',
      economics: raw,
    }),
  );
  if (w.type !== 'welcome' || w.economics === undefined) throw new Error('no economics');
  return w.economics;
}

const specs = new Map<number, PreviewSpec>(
  v.instruments.map((i) => [
    i.id,
    {
      id: i.id,
      kind: i.kind,
      tick: i.tick as PublishedDecimal,
      lot: i.lot as PublishedDecimal,
      contractSize: i.contractSize as PublishedDecimal,
      strike: i.strike as PublishedDecimal | null,
      putCall: i.putCall,
    },
  ]),
);
const marks = new Map(v.marks.map(([id, m]) => [id, exact(m as PublishedDecimal)]));

function env(rule: 'm2' | 'm2v3' | 'm2v4' | 'pm'): PreviewEnv {
  return {
    economics: economics(v.economics[rule]),
    cashDecimals: v.cashDecimals,
    spec: (id) => specs.get(id) ?? null,
    prices: {
      index: exact(v.index as PublishedDecimal),
      mark: (id) => marks.get(id) ?? null,
    },
  };
}

describe('the preview matches the venue', () => {
  it('decodes the published economics', () => {
    const e = env('pm').economics;
    expect(e.fees.linear).toEqual({ makerBps: '-1', takerBps: '5', basis: 'notional', cap: null });
    expect(e.fees.option.basis).toBe('underlyingCapped');
    expect(e.margin.rule).toBe('xynthex-scenario-pm/1');
    expect(env('m2').economics.margin.pm).toBeNull();
    expect(env('m2v3').economics.margin.rule).toBe(M2_V3_RULE);
    expect(env('m2v4').economics.margin.rule).toBe(M2_V4_RULE);
  });

  // QA N32: under the `serve` default a risk-reducing order that costs more
  // than the account has is refused, and the ticket shows the loss.
  it('refuses a reduction the account cannot pay under xynthex-m2/4', () => {
    const byName = (name: string) => v.admission.find((a) => a.name === name);
    const refused = byName('m2/4 perp sale the collateral cannot pay');
    expect(refused?.verdict).toBe('insufficientCollateral');
    // 2 lots 5 under the mark, and 5 bps of 190.
    expect(refused?.figures).toEqual({ required: '10095000', available: '7900000' });
    expect(refused?.maxSize).toBe('1');
    expect(byName('m2/4 perp sale the collateral pays')?.admitted).toBe(true);
    expect(byName('m2/4 perp sale at the mark with no collateral')?.admitted).toBe(true);
  });

  // QA N25: under the `serve` default a far limit never pays its own
  // initial margin; under the replayed `xynthex-m2/1` it does.
  it('charges a bid at half the mark its initial margin under xynthex-m2/3', () => {
    const byName = (name: string) => {
      const c = v.admission.find((a) => a.name === name);
      if (c === undefined) throw new Error(name);
      return c;
    };
    expect(byName('m2 perp bid at half the mark').admitted).toBe(true);
    expect(byName('m2/3 perp bid at half the mark').admitted).toBe(false);
    expect(byName('m2/3 perp bid at half the mark').figures?.required).toBe('100000000');
    expect(byName('m2/3 perp offer at 120 % of the mark').admitted).toBe(false);
    expect(byName('m2 short call far over its mark').admitted).toBe(true);
    expect(byName('m2/3 short call far over its mark').admitted).toBe(false);
  });

  it('computes every fee as the ledger charges it', () => {
    const e = env('m2');
    for (const f of v.fees) {
      const s = specs.get(f.instrument) as PreviewSpec;
      const fee = feeQuanta(
        scheduleOf(e.economics, s),
        f.maker,
        s,
        BigInt(f.price),
        BigInt(f.qty),
        exact(f.index as PublishedDecimal),
        v.cashDecimals,
      );
      expect([f.instrument, f.maker, f.price, fee?.toString()]).toEqual([
        f.instrument,
        f.maker,
        f.price,
        f.fee,
      ]);
    }
  });

  for (const c of v.admission) {
    it(`admits as the gate: ${c.name}`, () => {
      const e = env(c.rule);
      const account: PreviewAccount = {
        cash: BigInt(c.view.cash),
        xyz: BigInt(c.view.xyz),
        collateral: BigInt(c.view.collateral),
        equity: BigInt(c.view.equity),
        mm: BigInt(c.view.mm),
        im: 0n,
        positions: new Map(c.positions.map(([id, q]) => [id, BigInt(q)])),
        resting: c.resting.map((r) => ({
          instrument: r.instrument,
          side: r.side,
          price: BigInt(r.price),
          leaves: BigInt(r.leaves),
        })),
      };
      const order = {
        instrument: c.order.instrument,
        side: c.order.side,
        price: BigInt(c.order.price),
      };
      const a = admission(e, account, { ...order, qty: BigInt(c.order.qty) });
      if (c.verdict === 'reduceOnly') {
        expect(a).toBe('reduceOnly');
      } else {
        if (typeof a === 'string') throw new Error(`no figures: ${a}`);
        expect(a.admitted).toBe(c.admitted);
        // The two figures the gate compared, to the quantum; none for a
        // risk-reducing order, which the client marks exempt.
        if (c.figures === null) {
          expect(a.exempt).toBe(true);
        } else {
          expect({ required: String(a.required), available: String(a.available) }).toEqual(
            c.figures,
          );
        }
      }
      expect(maxSize(e, account, order, BigInt(v.maxQty))).toBe(BigInt(c.maxSize));
    });
  }

  it('leaves the scenario margin of an option to the venue', () => {
    const e = env('pm');
    const account: PreviewAccount = {
      cash: 10_000_000n,
      xyz: 0n,
      collateral: 10_000_000n,
      equity: 10_000_000n,
      mm: 0n,
      im: 0n,
      positions: new Map(),
      resting: [],
    };
    expect(admission(e, account, { instrument: 3, side: 'sell', price: 480n, qty: 1n })).toBe(
      'venue',
    );
  });

  it('leaves an unknown margin rule to the venue', () => {
    const base = env('m2');
    const e: PreviewEnv = {
      ...base,
      economics: {
        ...base.economics,
        margin: { ...base.economics.margin, rule: 'xynthex-other/9' },
      },
    };
    const account: PreviewAccount = {
      cash: 10_000_000n,
      xyz: 0n,
      collateral: 10_000_000n,
      equity: 10_000_000n,
      mm: 0n,
      im: 0n,
      positions: new Map(),
      resting: [],
    };
    const order = { instrument: 1, side: 'buy' as const, price: 10_000n };
    expect(admission(e, account, { ...order, qty: 1n })).toBe('venue');
    expect(maxSize(e, account, order, 10n)).toBe('venue');
    expect(
      liquidationPrice(e, specs.get(1) as PreviewSpec, 1n, 1n, exact('100' as PublishedDecimal)),
    ).toBeNull();
  });

  it('bounds resting buy and sell IM independently and avoids opposite-side netting under xynthex-m2/2', () => {
    const base = env('m2');
    const e: PreviewEnv = {
      ...base,
      economics: {
        ...base.economics,
        margin: { ...base.economics.margin, rule: M2_V2_RULE },
      },
    };
    const perp = specs.get(1) as PreviewSpec;
    const markTicks = 10_000n; // mark 100, tick 0.01 in preview.json
    const cashPerLotTick = kCash(perp, e.cashDecimals) as bigint;

    // q = 0, resting Buy 10 at mark, submitting Sell 10 at mark:
    // IM must be for 10 lots (not netted to 0).
    const accountBalanced: PreviewAccount = {
      cash: 1_000_000n,
      xyz: 0n,
      collateral: 1_000_000n,
      equity: 1_000_000n,
      mm: 0n,
      im: 0n,
      positions: new Map(),
      resting: [{ instrument: 1, side: 'buy', price: markTicks, leaves: 10n }],
    };
    const sell10 = admission(e, accountBalanced, {
      instrument: 1,
      side: 'sell',
      price: markTicks,
      qty: 10n,
    });
    expect(typeof sell10).toBe('object');
    if (typeof sell10 === 'object') {
      expect(sell10.required).toBeGreaterThan(0n);
      expect(sell10.admitted).toBe(sell10.available >= sell10.required);
    }

    // Disjoint worst IM (sell 20) and worst collateral loss (buy 10 above mark):
    // passive sell above mark must NOT offset the buy's mark-to-limit loss.
    const buyPrice = markTicks + 100n;
    const sellPrice = markTicks + 200n;
    const buyLoss = (buyPrice - markTicks) * 10n * cashPerLotTick;
    const accountDisjoint: PreviewAccount = {
      cash: 500_000_000n,
      xyz: 0n,
      collateral: 500_000_000n,
      equity: 500_000_000n,
      mm: 0n,
      im: 0n,
      positions: new Map(),
      resting: [{ instrument: 1, side: 'buy', price: buyPrice, leaves: 10n }],
    };
    const sell20 = admission(e, accountDisjoint, {
      instrument: 1,
      side: 'sell',
      price: sellPrice,
      qty: 20n,
    });
    const fee20 = feeQuanta(
      e.economics.fees.linear,
      false,
      perp,
      sellPrice,
      20n,
      e.prices.index,
      e.cashDecimals,
    ) as bigint;
    expect(typeof sell20).toBe('object');
    if (typeof sell20 === 'object') {
      expect(sell20.available).toBe(accountDisjoint.collateral - buyLoss - fee20);
      // IM for 20 lots > IM for 10 lots.
      if (typeof sell10 === 'object') {
        expect(sell20.required).toBe(sell10.required * 2n);
      }
    }
  });

  it("books each fill's realised amount as the ledger does", () => {
    const s = specs.get(v.realised.instrument) as PreviewSpec;
    const k = kCash(s, v.cashDecimals) as bigint;
    const fills = v.realised.fills.map((f, n) => ({
      key: BigInt(n),
      side: f.side,
      price: BigInt(f.price),
      qty: BigInt(f.qty),
    }));
    const got = ledgerRealised(fills, k);
    expect(v.realised.fills.map((_, n) => got.get(BigInt(n))?.toString())).toEqual(
      v.realised.fills.map((f) => f.realised),
    );
  });
});

describe('the liquidation price of a lone linear position', () => {
  const perp = specs.get(1) as PreviewSpec;
  it('is where collateral meets maintenance (M2)', () => {
    // Long 1 at mark 100 with 15 of collateral: 15 + (x - 100) = 0.05 x.
    const x = liquidationPrice(env('m2'), perp, 1n, 15_000_000n, exact('100' as PublishedDecimal));
    expect(x === null ? null : `${String(x.mantissa)}e-${String(x.scale)}`).toBe('894737e-4');
  });
  it('uses the worst mm move against the position (scenario rule)', () => {
    // Short 2 at 100 with 30: 30 - 2 (x - 100) = 0.05 * 2 x.
    const x = liquidationPrice(env('pm'), perp, -2n, 30_000_000n, exact('100' as PublishedDecimal));
    expect(x === null ? null : `${String(x.mantissa)}e-${String(x.scale)}`).toBe('1095238e-4');
  });
  it('is not shown for an option', () => {
    const call = specs.get(3) as PreviewSpec;
    expect(liquidationPrice(env('m2'), call, -1n, 1n, exact('5' as PublishedDecimal))).toBeNull();
  });
});
