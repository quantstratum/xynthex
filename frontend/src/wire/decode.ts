// The one decode module (ADR 0015 decision 6): wire JSON to domain types.
// It fails loudly: a frame with a missing or malformed field throws
// `DecodeError`, and the client treats that as a protocol fault (it closes
// and resyncs), never as a value to guess.

import {
  lotsFromWire,
  publishedFromWire,
  ticksFromWire,
  u64FromWire,
  UnitsError,
  type Lots,
  type PublishedDecimal,
  type Ticks,
} from '../units';
import type {
  ClientMessage,
  Economics,
  FeeSchedule,
  Kind,
  Level,
  Phase,
  MarkGreeks,
  PredictedFunding,
  PreviousRun,
  PutCall,
  Released,
  ServerMessage,
  Side,
  Status,
  Unknown,
  Verification,
} from './messages';

export class DecodeError extends Error {
  override name = 'DecodeError';
}

type Obj = Readonly<Record<string, unknown>>;

function field(o: Obj, key: string): unknown {
  if (!(key in o)) throw new DecodeError(`missing field ${key}`);
  return o[key];
}

function str(o: Obj, key: string): string {
  const v = field(o, key);
  if (typeof v !== 'string') throw new DecodeError(`${key}: expected a string`);
  return v;
}

function bool(o: Obj, key: string): boolean {
  const v = field(o, key);
  if (typeof v !== 'boolean') throw new DecodeError(`${key}: expected a boolean`);
  return v;
}

/** A `u32` sent as a JSON number (13.3). */
function u32(o: Obj, key: string): number {
  const v = field(o, key);
  if (typeof v !== 'number' || !Number.isSafeInteger(v) || v < 0 || v > 0xffff_ffff) {
    throw new DecodeError(`${key}: expected a u32 number`);
  }
  return v;
}

function wrap<T>(key: string, f: () => T): T {
  try {
    return f();
  } catch (e) {
    if (e instanceof UnitsError) throw new DecodeError(`${key}: ${e.message}`);
    throw e;
  }
}

const u64 = (o: Obj, key: string): bigint => wrap(key, () => u64FromWire(str(o, key)));

/** Whether the optional field `key` is present: absent and `null` are both absent, as in Rust. */
const has = (o: Obj, key: string): boolean => key in o && o[key] !== null;

/** The optional `u64` fields `keys` present in `o` (XM8-BE1: absent from older servers). */
function optU64<K extends string>(o: Obj, keys: readonly K[]): Partial<Record<K, bigint>> {
  const out: Partial<Record<K, bigint>> = {};
  for (const k of keys) if (has(o, k)) out[k] = u64(o, k);
  return out;
}
const ticks = (o: Obj, key: string): Ticks => wrap(key, () => ticksFromWire(str(o, key)));
const lots = (o: Obj, key: string): Lots => wrap(key, () => lotsFromWire(str(o, key)));
const published = (o: Obj, key: string): PublishedDecimal =>
  wrap(key, () => publishedFromWire(str(o, key)));

const FEE_BASES = ['notional', 'underlyingCapped', 'premium'] as const;

function feeSchedule(o: Obj): FeeSchedule {
  const basis = str(o, 'basis');
  return {
    makerBps: published(o, 'makerBps'),
    takerBps: published(o, 'takerBps'),
    basis: (FEE_BASES as readonly string[]).includes(basis)
      ? (basis as FeeSchedule['basis'])
      : { unknown: basis },
    cap: has(o, 'cap') ? published(o, 'cap') : null,
  };
}

const decimals = (o: Obj, key: string): readonly PublishedDecimal[] =>
  arr(o, key).map((v, n) => {
    if (typeof v !== 'string') throw new DecodeError(`${key}[${String(n)}]: expected a string`);
    return wrap(key, () => publishedFromWire(v));
  });

/** The `economics` object of the welcome (XM8-14). */
function economics(o: Obj): Economics {
  const fees = obj(field(o, 'fees'), 'fees');
  const m = obj(field(o, 'margin'), 'margin');
  const pm = has(m, 'pm') ? obj(field(m, 'pm'), 'pm') : null;
  return {
    fees: {
      linear: feeSchedule(obj(field(fees, 'linear'), 'linear')),
      option: feeSchedule(obj(field(fees, 'option'), 'option')),
    },
    margin: {
      rule: str(m, 'rule'),
      imRate: published(m, 'imRate'),
      mmRate: published(m, 'mmRate'),
      optIm: published(m, 'optIm'),
      optFloor: published(m, 'optFloor'),
      pm:
        pm === null
          ? null
          : {
              imPriceMoves: decimals(pm, 'imPriceMoves'),
              mmPriceMoves: decimals(pm, 'mmPriceMoves'),
              volMoves: decimals(pm, 'volMoves'),
              shortOptionFloorIm: published(pm, 'shortOptionFloorIm'),
              shortOptionFloorMm: published(pm, 'shortOptionFloorMm'),
              linearSpreadFloorIm: published(pm, 'linearSpreadFloorIm'),
              linearSpreadFloorMm: published(pm, 'linearSpreadFloorMm'),
            },
    },
  };
}

/** A perpetual mark's `predictedFunding` (gateway.md 13.8.2). */
function predictedFunding(p: Obj): PredictedFunding {
  return {
    rate: published(p, 'rate'),
    premium: published(p, 'premium'),
    interest: published(p, 'interest'),
    nextFundingT: u64(p, 'nextFundingT'),
  };
}

function markGreeks(g: Obj): MarkGreeks {
  return {
    forward: published(g, 'forward'),
    ...(has(g, 'iv') ? { iv: published(g, 'iv') } : {}),
    delta: published(g, 'delta'),
    gamma: published(g, 'gamma'),
    vega: published(g, 'vega'),
    theta: published(g, 'theta'),
  };
}

function obj(v: unknown, what: string): Obj {
  if (typeof v !== 'object' || v === null || Array.isArray(v)) {
    throw new DecodeError(`${what}: expected an object`);
  }
  return v as Obj;
}

function arr(o: Obj, key: string): readonly unknown[] {
  const v = field(o, key);
  if (!Array.isArray(v)) throw new DecodeError(`${key}: expected an array`);
  return v;
}

/** An outbound enumerated field: an unknown name is kept as unknown (13.5). */
function known<T extends string>(o: Obj, key: string, values: readonly T[]): T | Unknown {
  const v = str(o, key);
  return (values as readonly string[]).includes(v) ? (v as T) : { unknown: v };
}

const VERIFICATIONS: readonly Verification[] = [
  'verifying',
  'verified',
  'mismatch',
  'unverifiable',
];

/** An optional count (XM8-21): a number of runs; anything else is no information. */
function count<K extends string>(o: Record<string, unknown>, k: K): Partial<Record<K, number>> {
  const v = o[k];
  return typeof v === 'number' && Number.isSafeInteger(v) && v >= 0
    ? ({ [k]: v } as Partial<Record<K, number>>)
    : {};
}

/** `runStatus.previous` (XM8-21). */
function previousRun(v: unknown): PreviousRun {
  if (typeof v !== 'object' || v === null || Array.isArray(v)) {
    throw new DecodeError('previous: not an object');
  }
  const p = v as Obj;
  return {
    runId: str(p, 'runId'),
    verification: known(p, 'verification', VERIFICATIONS),
    ...(has(p, 'outputHash') ? { outputHash: str(p, 'outputHash') } : {}),
    ...(has(p, 'reason') ? { reason: str(p, 'reason') } : {}),
  };
}

const SIDES: readonly Side[] = ['bid', 'ask'];
const KINDS: readonly Kind[] = ['Spot', 'Future', 'Perpetual', 'Option'];
const PUT_CALL: readonly PutCall[] = ['None', 'Call', 'Put'];
const STATUSES: readonly Status[] = ['Active', 'Halted', 'Settling', 'Expired'];
const PHASES: readonly Phase[] = ['starting', 'live', 'sealing', 'ended'];

function released(o: Obj): Released {
  return { feedSeq: u64(o, 'feedSeq'), releaseT: u64(o, 'releaseT') };
}

function level(v: unknown): Level {
  const o = obj(v, 'level');
  return { side: known(o, 'side', SIDES), price: ticks(o, 'price'), qty: lots(o, 'qty') };
}

/** Decode one server text frame. */
export function decodeServer(text: string): ServerMessage {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw new DecodeError('not JSON');
  }
  const o = obj(parsed, 'frame');
  const type = str(o, 'type');
  switch (type) {
    case 'welcome': {
      const account = field(o, 'account');
      return {
        type,
        protocol: u32(o, 'protocol'),
        feed: u32(o, 'feed'),
        heartbeatMs: u32(o, 'heartbeatMs'),
        account: account === null ? null : u32(o, 'account'),
        runId: str(o, 'runId'),
        cashDecimals: u32(o, 'cashDecimals'),
        xyzQuantum: published(o, 'xyzQuantum'),
        ...optU64(o, ['startT', 'endT'] as const),
        ...(has(o, 'economics')
          ? { economics: economics(obj(field(o, 'economics'), 'economics')) }
          : {}),
      };
    }
    case 'error':
      return {
        type,
        reason: str(o, 'reason'),
        id: 'id' in o ? u32(o, 'id') : null,
        instrument: 'instrument' in o ? u32(o, 'instrument') : null,
      };
    case 'subscribed':
      return { type, id: u32(o, 'id') };
    case 'definitionsEnd':
      return { type, id: u32(o, 'id'), defSeq: u64(o, 'defSeq') };
    case 'instrumentDefinition':
      return {
        type,
        ...released(o),
        defSeq: u64(o, 'defSeq'),
        eventT: u64(o, 'eventT'),
        instrument: u32(o, 'instrument'),
        symbol: str(o, 'symbol'),
        kind: known(o, 'kind', KINDS),
        underlying: str(o, 'underlying'),
        quote: str(o, 'quote'),
        settlement: str(o, 'settlement'),
        contractSize: published(o, 'contractSize'),
        tick: published(o, 'tick'),
        lot: published(o, 'lot'),
        minQty: lots(o, 'minQty'),
        maxQty: lots(o, 'maxQty'),
        feeSchedule: u32(o, 'feeSchedule'),
        expiry: u64(o, 'expiry'),
        listingTime: u64(o, 'listingTime'),
        ...(has(o, 'settlementWindow') ? { settlementWindow: u64(o, 'settlementWindow') } : {}),
        strike: published(o, 'strike'),
        putCall: known(o, 'putCall', PUT_CALL),
        status: known(o, 'status', STATUSES),
      };
    case 'instrumentStatus':
      return {
        type,
        ...released(o),
        defSeq: u64(o, 'defSeq'),
        eventT: u64(o, 'eventT'),
        instrument: u32(o, 'instrument'),
        status: known(o, 'status', STATUSES),
      };
    case 'bookSnapshot':
      return {
        type,
        ...released(o),
        instrument: u32(o, 'instrument'),
        instSeq: u64(o, 'instSeq'),
        part: u32(o, 'part'),
        lastPart: bool(o, 'lastPart'),
        levels: arr(o, 'levels').map(level),
      };
    case 'bookDelta':
      return {
        type,
        ...released(o),
        instrument: u32(o, 'instrument'),
        instSeq: u64(o, 'instSeq'),
        levels: arr(o, 'levels').map(level),
      };
    case 'trade':
      return {
        type,
        ...released(o),
        instrument: u32(o, 'instrument'),
        instSeq: u64(o, 'instSeq'),
        eventT: u64(o, 'eventT'),
        tradeId: u64(o, 'tradeId'),
        price: ticks(o, 'price'),
        qty: lots(o, 'qty'),
        takerSide: known(o, 'takerSide', SIDES),
      };
    case 'mark':
      return {
        type,
        ...released(o),
        instrument: u32(o, 'instrument'),
        instSeq: u64(o, 'instSeq'),
        eventT: u64(o, 'eventT'),
        value: published(o, 'value'),
        ...optU64(o, ['openInterest'] as const),
        ...(has(o, 'predictedFunding')
          ? { predictedFunding: predictedFunding(obj(o.predictedFunding, 'predictedFunding')) }
          : {}),
        ...(has(o, 'greeks') ? { greeks: markGreeks(obj(o.greeks, 'greeks')) } : {}),
      };
    case 'fundingRate':
      return {
        type,
        ...released(o),
        instrument: u32(o, 'instrument'),
        instSeq: u64(o, 'instSeq'),
        eventT: u64(o, 'eventT'),
        rate: published(o, 'rate'),
        premium: published(o, 'premium'),
        interest: published(o, 'interest'),
        mark: published(o, 'mark'),
      };
    case 'indexValue':
      return {
        type,
        ...released(o),
        refSeq: u64(o, 'refSeq'),
        eventT: u64(o, 'eventT'),
        value: published(o, 'value'),
        stale: bool(o, 'stale'),
      };
    case 'optionForward':
      return {
        type,
        ...released(o),
        refSeq: u64(o, 'refSeq'),
        eventT: u64(o, 'eventT'),
        expiry: u64(o, 'expiry'),
        value: published(o, 'value'),
      };
    case 'fixing':
      return {
        type,
        ...released(o),
        refSeq: u64(o, 'refSeq'),
        eventT: u64(o, 'eventT'),
        expiry: u64(o, 'expiry'),
        k: u64(o, 'k'),
        value: published(o, 'value'),
      };
    case 'settlement':
      return {
        type,
        ...released(o),
        refSeq: u64(o, 'refSeq'),
        eventT: u64(o, 'eventT'),
        expiry: u64(o, 'expiry'),
        price: published(o, 'price'),
      };
    case 'refSnapshot': {
      const index = field(o, 'index');
      return {
        type,
        ...released(o),
        refSeq: u64(o, 'refSeq'),
        index:
          index === null
            ? null
            : (() => {
                const i = obj(index, 'index');
                return {
                  eventT: u64(i, 'eventT'),
                  value: published(i, 'value'),
                  stale: bool(i, 'stale'),
                };
              })(),
        forwards: arr(o, 'forwards').map((v) => {
          const f = obj(v, 'forward');
          return {
            expiry: u64(f, 'expiry'),
            eventT: u64(f, 'eventT'),
            value: published(f, 'value'),
          };
        }),
        fixings: arr(o, 'fixings').map((v) => {
          const f = obj(v, 'fixing');
          return { expiry: u64(f, 'expiry'), k: u64(f, 'k'), value: published(f, 'value') };
        }),
      };
    }
    case 'releaseEnd':
      return { type, ...released(o) };
    case 'heartbeat':
      return { type, ...released(o) };
    case 'runStatus':
      return {
        type,
        k: published(o, 'k'),
        lagNs: u64(o, 'lagNs'),
        lateCount: u64(o, 'lateCount'),
        sealed: bool(o, 'sealed'),
        ...(has(o, 'phase') ? { phase: known(o, 'phase', PHASES) } : {}),
        ...optU64(o, ['t', 'startT', 'endT', 'startWall', 'endWall'] as const),
        ...(has(o, 'previous') ? { previous: previousRun(o['previous']) } : {}),
        ...count(o, 'verifyMismatch'),
        ...count(o, 'verifyUnverifiable'),
      };
    case 'runEnded':
      return { type, feedSeq: u64(o, 'feedSeq') };
    default:
      return { type: 'other', name: type, raw: o };
  }
}

/** Encode one client frame. */
export function encodeClient(message: ClientMessage): string {
  return JSON.stringify(message);
}
