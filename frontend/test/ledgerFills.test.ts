// A fill's cash after its fee, as the ledger books it (XM8-14): a gross
// realised 0.085 with a 0.005042 fee moved the cash by 0.079958, shown
// +0.08, and not the gross figure rounded to +0.09.

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import type { FillEvent } from '../src/store/account';
import { ledgerFillCash, ledgerRealisedByFill, ledgerRealisedNet } from '../src/store/ledgerFills';
import { kCash, type PreviewSpec } from '../src/store/preview';
import {
  formatExact,
  type Lots,
  type PublishedDecimal,
  type Quanta,
  type Ticks,
} from '../src/units';

const v = JSON.parse(readFileSync(new URL('./vectors/preview.json', import.meta.url), 'utf8')) as {
  cashDecimals: number;
  instruments: { id: number; kind: string; tick: string; lot: string; contractSize: string }[];
  realised: {
    instrument: number;
    fills: { side: 'buy' | 'sell'; price: string; qty: string; realised: string; fee: string }[];
  };
};
const raw = v.instruments.find((i) => i.id === v.realised.instrument);
if (raw === undefined) throw new Error('no instrument');
const spec: PreviewSpec = {
  id: raw.id,
  kind: 'Perpetual',
  tick: raw.tick as PublishedDecimal,
  lot: raw.lot as PublishedDecimal,
  contractSize: raw.contractSize as PublishedDecimal,
  strike: null,
  putCall: null,
};
const fills: FillEvent[] = v.realised.fills.map((f, n) => ({
  acctSeq: BigInt(n + 1),
  t: BigInt(n),
  orderId: BigInt(n),
  instrument: raw.id,
  side: f.side,
  price: BigInt(f.price) as Ticks,
  qty: BigInt(f.qty) as Lots,
  fee: BigInt(f.fee) as Quanta,
  replayed: false,
}));
const d = v.cashDecimals;
const k = kCash(spec, d) as bigint;
const nth = <T>(xs: readonly T[], n: number): T => {
  const x = xs[n];
  if (x === undefined) throw new Error('missing');
  return x;
};

describe('the cash a fill moved', () => {
  it('is the realised amount less the fee, to the quantum', () => {
    const r = ledgerRealisedByFill(fills, k);
    const close = nth(fills, 1);
    const cash = ledgerFillCash(close, spec, r.get(close.acctSeq) ?? null, d);
    expect(cash === null ? null : formatExact(cash, d)).toBe('0.079958');
    // Shown at two decimals: +0.08, as the ledger's cash moved.
    expect(cash === null ? null : formatExact(cash, 2)).toBe('0.08');
  });
  it('gains a maker rebate (a negative fee)', () => {
    const r = ledgerRealisedByFill(fills, k);
    const close = { ...nth(fills, 1), fee: -5042n as Quanta };
    const cash = ledgerFillCash(close, spec, r.get(close.acctSeq) ?? null, d);
    expect(cash === null ? null : formatExact(cash, d)).toBe('0.090042');
  });
  it('sums to the realised PnL after fees', () => {
    const net = ledgerRealisedNet(fills, spec, d);
    const want = v.realised.fills.reduce((a, f) => a + BigInt(f.realised) - BigInt(f.fee), 0n);
    expect(net === null ? null : formatExact(net, d)).toBe(
      formatExact({ mantissa: want, scale: d }, d),
    );
  });
  it('is unknown from a server that sends no fee', () => {
    const old = fills.map((f): FillEvent => ({
      acctSeq: f.acctSeq,
      t: f.t,
      orderId: f.orderId,
      instrument: f.instrument,
      side: f.side,
      price: f.price,
      qty: f.qty,
      replayed: f.replayed,
    }));
    expect(ledgerRealisedNet(old, spec, d)).toBeNull();
    expect(ledgerFillCash(nth(old, 1), spec, 85_000n, d)).toBeNull();
  });
});
