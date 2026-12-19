// `GET /api/v1/candles/{symbol|id}` (XM8-24, gateway.md 13.8.3): one page
// of an instrument's bars of one timeframe and the cut at which live
// trades continue. Figures are decimal strings on the wire, bigints here.
import type { Candle, HistoryPage } from '../store/candles';
import { lotsFromWire, pqFromWire, ticksFromWire, u64FromWire } from '../units';

type Obj = Record<string, unknown>;

/** `parse` of a decimal string field, or `null`. */
function digits<T>(o: Obj, key: string, parse: (text: string) => T): T | null {
  const v = o[key];
  if (typeof v !== 'string') return null;
  try {
    return parse(v);
  } catch {
    return null;
  }
}

const isObj = (v: unknown): v is Obj => typeof v === 'object' && v !== null;

function bar(v: unknown): Candle | null {
  if (!isObj(v)) return null;
  const t = digits(v, 't', u64FromWire);
  const open = digits(v, 'open', ticksFromWire);
  const high = digits(v, 'high', ticksFromWire);
  const low = digits(v, 'low', ticksFromWire);
  const close = digits(v, 'close', ticksFromWire);
  const volume = digits(v, 'volume', lotsFromWire);
  const pq = digits(v, 'pq', pqFromWire);
  const trades = v['trades'];
  if (
    t === null ||
    open === null ||
    high === null ||
    low === null ||
    close === null ||
    volume === null ||
    pq === null ||
    typeof trades !== 'number' ||
    !Number.isSafeInteger(trades) ||
    trades < 1
  ) {
    return null;
  }
  return { t, open, high, low, close, volume, pq, trades };
}

/**
 * A candles answer for instrument `id` (of timeframe `tf` when given, as
 * the server names it), or `null` when it is not one.
 */
export function decodeCandlePage(v: unknown, id: number, tf?: string): HistoryPage | null {
  if (!isObj(v) || v['instrument'] !== id) return null;
  if (tf !== undefined && v['tf'] !== undefined && v['tf'] !== tf) return null;
  const raw = v['bars'];
  const cut = digits(v, 'instSeq', u64FromWire);
  const viewSeq = digits(v, 'viewSeq', u64FromWire);
  const sinceT = digits(v, 'sinceT', u64FromWire);
  const volume = digits(v, 'totalVolume', lotsFromWire);
  const pq = digits(v, 'totalPq', pqFromWire);
  const runId = v['runId'];
  if (
    !Array.isArray(raw) ||
    cut === null ||
    viewSeq === null ||
    sinceT === null ||
    volume === null ||
    pq === null ||
    typeof runId !== 'string'
  ) {
    return null;
  }
  const bars: Candle[] = [];
  for (const r of raw) {
    const b = bar(r);
    if (b === null) return null;
    bars.push(b);
  }
  return { bars, older: v['older'] === true, cut, viewSeq, sinceT, volume, pq, runId };
}
