import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { decodeOrder, encodeOrder, OrderDecodeError, type OrderRequest } from '../src/wire/orders';

interface Vectors {
  valid: { name: string; frame: Record<string, unknown>; expect: unknown }[];
  invalid: { name: string; frame: Record<string, unknown> }[];
  requests: { name: string; message: OrderRequest }[];
}

const vectors = JSON.parse(
  readFileSync(new URL('./vectors/ws-orders.json', import.meta.url), 'utf8'),
) as Vectors;

function normal(v: unknown): unknown {
  if (typeof v === 'bigint') return v.toString();
  if (Array.isArray(v)) return v.map(normal);
  if (v !== null && typeof v === 'object') {
    return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, normal(x)]));
  }
  return v;
}

describe('order entry vectors decode to their expected values', () => {
  for (const v of vectors.valid) {
    it(v.name, () => {
      expect(
        normal(decodeOrder(JSON.parse(JSON.stringify(v.frame)) as Record<string, unknown>)),
      ).toEqual(v.expect);
    });
  }
  for (const v of vectors.invalid) {
    it(`refuses ${v.name}`, () => {
      expect(() => decodeOrder(v.frame)).toThrow(OrderDecodeError);
    });
  }
  for (const r of vectors.requests) {
    it(`encodes ${r.name}`, () => {
      expect(JSON.parse(encodeOrder(r.message))).toEqual(r.message);
    });
  }
  it('covers every order entry and account message', () => {
    const types = new Set(vectors.valid.map((v) => v.frame['type']));
    for (const t of [
      'sessionInfo',
      'orderAccepted',
      'orderRejected',
      'fill',
      'orderDone',
      'orderReplaced',
      'replaceRejected',
      'cancelRejected',
      'massCancelReport',
      'massCancelRejected',
      'edgeReject',
      'replayGap',
      'replayComplete',
      'sessionClosed',
      'adlClose',
      'liquidationStatus',
      'accountSnapshot',
      'openOrder',
      'position',
      'collateral',
    ]) {
      expect(types.has(t), t).toBe(true);
    }
  });
});
