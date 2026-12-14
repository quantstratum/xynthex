// The Add funds form of the Account modal (QA 72): what its two amount
// fields keep of what is typed or pasted, and the rule that xynthex-auth's
// POST /auth/deposit enforces, checked before the request is sent.
import {
  formatAmount,
  groupThousands,
  quantaOfWholeCash,
  wholeCashOf,
  wholeCount,
  type PublishedDecimal,
  type Quanta,
} from '../units';

/**
 * xynthex-auth `MAX_DEPOSIT_AMOUNT` (core `MAX_EXTERNAL_ENDOWMENT`): each
 * amount of one deposit, in quanta, is at most this. Above it the service
 * answers 400 "deposit exceeds limit".
 */
export const MAX_DEPOSIT_QUANTA = 1_000_000_000_000_000n;
/** The decimals of the cash quanta (`DepositBody.cash`: 10^-6 USDC on the public venue). */
export const USDC_DECIMALS = 6;
/** The most whole USDC one deposit takes. */
export const MAX_DEPOSIT_USDC = wholeCashOf(MAX_DEPOSIT_QUANTA as Quanta, USDC_DECIMALS);
/** The most XYZ lots one deposit takes: a lot is one base quantum (the run's `xyzQuantum`). */
export const MAX_DEPOSIT_LOTS = MAX_DEPOSIT_QUANTA;

/** What an amount field keeps of typed or pasted text: its ASCII digits, no leading zeros. */
export function digitsOnly(raw: string): string {
  return raw.replace(/[^0-9]/g, '').replace(/^0+(?=[0-9])/, '');
}

/** A field's amount moved by `by`, never below 0; an empty field counts as 0. */
export function stepAmount(text: string, by: bigint): string {
  const next = (wholeCount(text) ?? 0n) + by;
  return (next < 0n ? 0n : next).toString();
}

/** A whole count, grouped ("1,000,000"). */
const grouped = (n: bigint): string => groupThousands(n.toString());

export const USDC_LIMIT_TEXT = `At most ${grouped(MAX_DEPOSIT_USDC)} USDC per deposit`;
export const LOTS_LIMIT_TEXT = `At most ${grouped(MAX_DEPOSIT_LOTS)} lots per deposit`;
export const USDC_EMPTY_TEXT = 'Enter a whole USDC amount (0 for none)';
export const LOTS_EMPTY_TEXT = 'Enter a whole number of lots (0 for none)';
export const ZERO_TEXT = 'Enter an amount above 0 here or in XYZ';
/** The USDC field's note while it has no problem. */
export const USDC_NOTE = `Whole USDC; up to ${grouped(MAX_DEPOSIT_USDC)} per deposit`;

/** The form's state: each field's problem, and the request body when there is none. */
export interface DepositCheck {
  readonly usdc: string | null;
  readonly lots: string | null;
  /** Both fields read 0: nothing to send (said under USDC once a field was edited). */
  readonly zero: boolean;
  /** What to send when both fields are good and one is above 0: whole USDC, and both amounts in quanta. */
  readonly send: { readonly usdc: bigint; readonly cash: bigint; readonly base: bigint } | null;
}

/** The fields' text against the rule of POST /auth/deposit. */
export function checkDeposit(usdcText: string, lotsText: string): DepositCheck {
  const usdc = wholeCount(usdcText);
  const lots = wholeCount(lotsText);
  const usdcProblem =
    usdc === null ? USDC_EMPTY_TEXT : usdc > MAX_DEPOSIT_USDC ? USDC_LIMIT_TEXT : null;
  const lotsProblem =
    lots === null ? LOTS_EMPTY_TEXT : lots > MAX_DEPOSIT_LOTS ? LOTS_LIMIT_TEXT : null;
  const zero = usdc === 0n && lots === 0n;
  return {
    usdc: usdcProblem,
    lots: lotsProblem,
    zero,
    send:
      usdc === null || lots === null || usdcProblem !== null || lotsProblem !== null || zero
        ? null
        : { usdc, cash: quantaOfWholeCash(usdc, USDC_DECIMALS), base: lots },
  };
}

/** `lots` XYZ lots in XYZ, grouped ("1,500 lots" at 0.001: "1.500"). */
export function lotsInXyz(lots: bigint, quantum: PublishedDecimal): string {
  return groupThousands(formatAmount(lots as Quanta, quantum));
}

/** "1 lot" or "1,500 lots". */
const lotCount = (lots: bigint): string => `${grouped(lots)} ${lots === 1n ? 'lot' : 'lots'}`;

/**
 * The XYZ field's note: what a lot is and what the typed lots come to
 * ("1 lot = 0.001 XYZ · 1,500 lots = 1.500 XYZ"); before the run's quantum
 * is known, that it is still to come.
 */
export function lotsNote(lotsText: string, quantum: PublishedDecimal | null): string {
  if (quantum === null) return 'The lot size shows once the market stream connects';
  const each = `1 lot = ${lotsInXyz(1n, quantum)} XYZ`;
  const lots = wholeCount(lotsText);
  return lots === null || lots <= 1n
    ? each
    : `${each} · ${lotCount(lots)} = ${lotsInXyz(lots, quantum)} XYZ`;
}

/** What an accepted deposit added, whole USDC and lots ("+1,000 USDC and +1,500 lots (1.500 XYZ)"). */
export function depositText(usdc: bigint, base: bigint, quantum: PublishedDecimal | null): string {
  const parts: string[] = [];
  if (usdc > 0n) parts.push(`+${grouped(usdc)} USDC`);
  if (base > 0n) {
    parts.push(
      quantum === null
        ? `+${lotCount(base)} of XYZ`
        : `+${lotCount(base)} (${lotsInXyz(base, quantum)} XYZ)`,
    );
  }
  return `Deposit accepted: ${parts.join(' and ')}.`;
}
