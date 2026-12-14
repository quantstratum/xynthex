import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { decodeServer, DecodeError } from '../src/wire/decode';

interface Vectors {
  valid: { name: string; frame: object; expect: unknown }[];
  invalid: { name: string; frame: object }[];
}

const vectors = JSON.parse(
  readFileSync(new URL('./vectors/ws-market.json', import.meta.url), 'utf8'),
) as Vectors;

/** The vectors' form of a decoded value: every bigint as its digit string. */
function normal(v: unknown): unknown {
  if (typeof v === 'bigint') return v.toString();
  if (Array.isArray(v)) return v.map(normal);
  if (v !== null && typeof v === 'object') {
    return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, normal(x)]));
  }
  return v;
}

describe('decode: the golden vectors decode to their expected values', () => {
  for (const v of vectors.valid) {
    it(v.name, () => {
      expect(normal(decodeServer(JSON.stringify(v.frame)))).toEqual(v.expect);
    });
  }

  for (const v of vectors.invalid) {
    it(`refuses ${v.name}`, () => {
      expect(() => decodeServer(JSON.stringify(v.frame))).toThrow(DecodeError);
    });
  }

  it('keeps integers above 2^53 exact as bigint', () => {
    const v = vectors.valid.find((x) => x.name === 'snapshot_u128_price');
    const m = decodeServer(JSON.stringify(v?.frame));
    if (m.type !== 'bookSnapshot') throw new Error(m.type);
    expect(m.levels[0]?.price).toBe(340282366920938463463374607431768211455n);
    expect(m.levels[0]?.qty).toBe(18446744073709551615n);
  });

  it('covers every message type of the protocol', () => {
    const types = new Set(vectors.valid.map((v) => (v.frame as { type: string }).type));
    for (const t of [
      'welcome',
      'error',
      'subscribed',
      'definitionsEnd',
      'instrumentDefinition',
      'instrumentStatus',
      'bookSnapshot',
      'bookDelta',
      'trade',
      'mark',
      'fundingRate',
      'indexValue',
      'optionForward',
      'fixing',
      'settlement',
      'refSnapshot',
      'releaseEnd',
      'heartbeat',
      'runStatus',
      'runEnded',
    ]) {
      expect(types.has(t), t).toBe(true);
    }
  });

  it('refuses a frame that is not JSON', () => {
    expect(() => decodeServer('{')).toThrow(DecodeError);
  });
});
