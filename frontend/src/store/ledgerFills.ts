// A fill's cash as the ledger books it (XM8-14, ECON 10.3 and 10.4): the
// fill reports carry each side's fee, so the client shows the cash that
// moved, to the quantum, and not a rounded gross figure.

import type { FillEvent } from './account';
import { fillsByLeg } from './pnl';
import { kCash, ledgerRealised, type PreviewSpec } from './preview';
import { quantaExact, type Exact } from '../units';

const memo = new WeakMap<
  readonly FillEvent[],
  { readonly n: number; readonly k: bigint; readonly out: ReadonlyMap<bigint, bigint> }
>();

/**
 * Each fill's realised amount in quanta by `acctSeq`, from the fills of one
 * instrument (oldest first) and its `k_cash`: the ledger's basis and
 * rounding. Memoised on the list and its length, as `realizedByFill`.
 */
export function ledgerRealisedByFill(
  fills: readonly FillEvent[],
  k: bigint,
): ReadonlyMap<bigint, bigint> {
  const hit = memo.get(fills);
  if (hit !== undefined && hit.n === fills.length && hit.k === k) return hit.out;
  const out = new Map<bigint, bigint>();
  for (const own of fillsByLeg(fills).values()) {
    const booked = ledgerRealised(
      own.map((f) => ({
        key: f.acctSeq,
        side: f.side === 'buy' || f.side === 'sell' ? f.side : 'unknown',
        price: f.price,
        qty: f.qty,
      })),
      k,
    );
    for (const [seq, realised] of booked) out.set(seq, realised);
  }
  memo.set(fills, { n: fills.length, k, out });
  return out;
}

/**
 * The cash a fill moved, after its fee, in USDC: a spot or option buy pays
 * the notional or premium, a sell receives it, a future or perpetual moves
 * by its realised amount (`realised`, quanta; `null` when the history is
 * incomplete). `null` without the fee (an older server) or the cash scale.
 */
export function ledgerFillCash(
  f: FillEvent,
  spec: PreviewSpec,
  realised: bigint | null,
  cashDecimals: number,
): Exact | null {
  if (f.fee === undefined) return null;
  const fee: bigint = f.fee;
  if (spec.kind === 'Perpetual' || spec.kind === 'Future') {
    return realised === null ? null : quantaExact(realised - fee, cashDecimals);
  }
  const k = kCash(spec, cashDecimals);
  if (k === null) return null;
  const cash = f.price * f.qty * k;
  return quantaExact((f.side === 'buy' ? -cash : cash) - fee, cashDecimals);
}

/**
 * An instrument's realised PnL after fees in USDC, from its fills (oldest
 * first) as the ledger books them: the sum of the realised amounts less
 * the fees. `null` when a fill has no fee (an older server) or `k_cash` is
 * not an integer; the caller then shows its gross figure.
 */
export function ledgerRealisedNet(
  fills: readonly FillEvent[],
  spec: PreviewSpec,
  cashDecimals: number,
): Exact | null {
  const k = kCash(spec, cashDecimals);
  if (k === null) return null;
  let fees = 0n;
  for (const f of fills) {
    if (f.fee === undefined) return null;
    fees += f.fee;
  }
  let realised = 0n;
  for (const r of ledgerRealisedByFill(fills, k).values()) realised += r;
  return quantaExact(realised - fees, cashDecimals);
}
