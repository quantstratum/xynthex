// The one conversion site (gateway.md 13.3; ADR 0015 decision 5).
//
// Every price, quantity and amount stays an integer (`bigint` under a
// branded type) or a published decimal string from the wire to this
// module. Only this module turns them into display text, or ticket text
// into ticks and lots, and it does so by exact integer scaling: no
// `number` ever holds a price, a quantity or an amount.

declare const brand: unique symbol;
type Brand<T, B extends string> = T & { readonly [brand]: B };

/** A book price as a count of ticks (`Ticks(u128)` in the core). */
export type Ticks = Brand<bigint, 'Ticks'>;
/** A book quantity as a count of lots (`Lots(u64)`). */
export type Lots = Brand<bigint, 'Lots'>;
/** A signed position in lots (`i64`). */
export type PositionLots = Brand<bigint, 'PositionLots'>;
/** A signed cash amount in quanta (`i128`). */
export type Quanta = Brand<bigint, 'Quanta'>;
/** A published `Decimal`, kept exactly as received (ECON 2.2 rule 3). */
export type PublishedDecimal = Brand<string, 'PublishedDecimal'>;

const DIGITS = /^[0-9]+$/;
const SIGNED_DIGITS = /^-?[0-9]+$/;
const DECIMAL = /^-?[0-9]+(\.[0-9]+)?$/;

export class UnitsError extends Error {
  override name = 'UnitsError';
}

/** A quantity of whole lots, more of them than the wire carries. */
export class QuantityTooLarge extends UnitsError {
  override name = 'QuantityTooLarge';
}

const U64_MAX = (1n << 64n) - 1n;
const U128_MAX = (1n << 128n) - 1n;
const I64_MIN = -(1n << 63n);
const I64_MAX = (1n << 63n) - 1n;
const I128_MIN = -(1n << 127n);
const I128_MAX = (1n << 127n) - 1n;

function unsigned(text: string, max: bigint, what: string): bigint {
  if (!DIGITS.test(text)) throw new UnitsError(`${what}: not a digit string: ${text}`);
  const value = BigInt(text);
  if (value > max) throw new UnitsError(`${what}: out of range: ${text}`);
  return value;
}

function signed(text: string, min: bigint, max: bigint, what: string): bigint {
  if (!SIGNED_DIGITS.test(text))
    throw new UnitsError(`${what}: not a signed digit string: ${text}`);
  const value = BigInt(text);
  if (value < min || value > max) throw new UnitsError(`${what}: out of range: ${text}`);
  return value;
}

/** Wire string (13.3) to ticks. */
export const ticksFromWire = (text: string): Ticks => unsigned(text, U128_MAX, 'ticks') as Ticks;
/** Wire string to lots. */
export const lotsFromWire = (text: string): Lots => unsigned(text, U64_MAX, 'lots') as Lots;
/** Wire string to a signed position. */
export const positionFromWire = (text: string): PositionLots =>
  signed(text, I64_MIN, I64_MAX, 'position') as PositionLots;
/** Wire string to quanta. */
export const quantaFromWire = (text: string): Quanta =>
  signed(text, I128_MIN, I128_MAX, 'quanta') as Quanta;
/** Wire string to a `u64` id, sequence or simulated time. */
export const u64FromWire = (text: string): bigint => unsigned(text, U64_MAX, 'u64');
/** A sum of price times quantity (ticks times lots), a u128 on the wire. */
export const pqFromWire = (text: string): bigint => unsigned(text, U128_MAX, 'pq');

/** Wire string to a published decimal; the text is kept unchanged. */
export function publishedFromWire(text: string): PublishedDecimal {
  if (!DECIMAL.test(text)) throw new UnitsError(`not a decimal: ${text}`);
  return text as PublishedDecimal;
}

/** A decimal as `mantissa / 10^scale`. */
interface Scaled {
  readonly mantissa: bigint;
  readonly scale: number;
}

function parseDecimal(text: string): Scaled {
  if (!DECIMAL.test(text)) throw new UnitsError(`not a decimal: ${text}`);
  const negative = text.startsWith('-');
  const body = negative ? text.slice(1) : text;
  const [whole = '0', fraction = ''] = body.split('.');
  const mantissa = BigInt(whole + fraction);
  return { mantissa: negative ? -mantissa : mantissa, scale: fraction.length };
}

const pow10 = (n: number): bigint => 10n ** BigInt(n);

function formatScaled(value: Scaled): string {
  const negative = value.mantissa < 0n;
  const digits = (negative ? -value.mantissa : value.mantissa).toString();
  if (value.scale === 0) return (negative ? '-' : '') + digits;
  const padded = digits.padStart(value.scale + 1, '0');
  const cut = padded.length - value.scale;
  return `${negative ? '-' : ''}${padded.slice(0, cut)}.${padded.slice(cut)}`;
}

/** Display text of `ticks * tick`, written with the tick's scale. */
export function formatPrice(ticks: Ticks, tick: PublishedDecimal): string {
  const t = parseDecimal(tick);
  return formatScaled({ mantissa: ticks * t.mantissa, scale: t.scale });
}

/**
 * The sign of a typed decimal (`-1`, `0` or `1`), or `null` when the text
 * is not a plain decimal. Read on the digits: no rounding.
 */
export function textSign(text: string): -1 | 0 | 1 | null {
  const plain = plainDecimal(text);
  if (plain === null) return null;
  const m = /^\s*([+-]?)(\d*)(?:\.(\d*))?\s*$/.exec(plain);
  if (m === null) return null;
  const digits = `${m[2] ?? ''}${m[3] ?? ''}`;
  if (digits === '') return null;
  if (/^0+$/.test(digits)) return 0;
  return m[1] === '-' ? -1 : 1;
}

/** Display text of `lots * lot`, written with the lot's scale. */
export function formatQuantity(lots: Lots | PositionLots, lot: PublishedDecimal): string {
  const l = parseDecimal(lot);
  return formatScaled({ mantissa: lots * l.mantissa, scale: l.scale });
}

/** Display text of a published value: the value as published. */
export const formatPublished = (value: PublishedDecimal): string => value;

/** Display text of an amount in quanta of `10^-decimals`. */
export function formatQuanta(amount: Quanta, decimals: number): string {
  if (!Number.isSafeInteger(decimals) || decimals < 0 || decimals > 28) {
    throw new UnitsError(`cash decimals out of range: ${decimals}`);
  }
  return formatScaled({ mantissa: amount, scale: decimals });
}

/** Exact `value / step` when it is a whole number of steps, else an error. */
/**
 * Ticket text as a plain decimal: trimmed, and its thousands groups taken
 * out when they are whole groups of three, as the app writes numbers
 * (`1,002.2`); `null` when it is not a decimal number (`abc`, `1e3`,
 * `1,02`).
 */
export function plainDecimal(text: string): string | null {
  // The Unicode minus (U+2212) is a minus; then the rules below decide.
  const t = text.trim().replace(/^\u2212/, '-');
  // A number has a digit: "." and "-." are not numbers.
  if (!/\d/.test(t)) return null;
  let plain = /^[+-]?\d{1,3}(,\d{3})+(\.\d*)?$/.test(t) ? t.replaceAll(',', '') : t;
  // `+1`, `.5` and `1.` are numbers too ("+-1" is not: the + goes only
  // before a digit or a dot).
  plain = plain
    .replace(/^\+(?=[\d.])/, '')
    .replace(/^(-?)\./, '$10.')
    .replace(/\.$/, '');
  return DECIMAL.test(plain) ? plain : null;
}

function wholeSteps(text: string, step: PublishedDecimal, what: string): bigint {
  const trimmed = plainDecimal(text);
  if (trimmed === null) throw new UnitsError(`${what}: ${text.trim()} is not a number`);
  const v = parseDecimal(trimmed);
  const s = parseDecimal(step);
  if (s.mantissa <= 0n) throw new UnitsError(`${what}: step must be positive`);
  // v.m / 10^v.s divided by s.m / 10^s.s = v.m * 10^s.s / (s.m * 10^v.s)
  const numerator = v.mantissa * pow10(s.scale);
  const denominator = s.mantissa * pow10(v.scale);
  if (numerator % denominator !== 0n) {
    throw new UnitsError(`${what}: ${trimmed} is not a whole multiple of ${step}`);
  }
  return numerator / denominator;
}

/** Ticket text to ticks; refuses a price that is not a whole tick. */
export function parsePrice(text: string, tick: PublishedDecimal): Ticks {
  const ticks = wholeSteps(text, tick, 'price');
  if (ticks <= 0n || ticks > U128_MAX) throw new UnitsError(`price out of range: ${text}`);
  return ticks as Ticks;
}

/** Ticket text to lots; refuses a quantity that is not a whole lot. */
export function parseQuantity(text: string, lot: PublishedDecimal): Lots {
  const lots = wholeSteps(text, lot, 'quantity');
  if (lots > U64_MAX) throw new QuantityTooLarge(`quantity out of range: ${text}`);
  if (lots <= 0n) throw new UnitsError(`quantity out of range: ${text}`);
  return lots as Lots;
}

/** Exact order of two published decimals, with no `number`. */
export function compareDecimal(a: PublishedDecimal, b: PublishedDecimal): number {
  const x = parseDecimal(a);
  const y = parseDecimal(b);
  const scale = Math.max(x.scale, y.scale);
  const l = x.mantissa * pow10(scale - x.scale);
  const r = y.mantissa * pow10(scale - y.scale);
  return l === r ? 0 : l < r ? -1 : 1;
}

/** Ticks from their decimal text (a ladder level's `data-level`), or `null`. */
export function ticksFromText(text: string): Ticks | null {
  return /^[0-9]{1,39}$/.test(text) ? (BigInt(text) as Ticks) : null;
}

/** A `u32` id from decimal text (a URL fragment), or `null`. */
export function parseU32(text: string): number | null {
  if (!/^[0-9]{1,10}$/.test(text)) return null;
  // Ten digits at most, so the value stays far below 2^53: exact.
  let v = 0;
  for (let i = 0; i < text.length; i++) v = v * 10 + (text.charCodeAt(i) - 48);
  return v <= 0xffff_ffff ? v : null;
}

// ----- time (simulated), exact, with no `Date` and no `number` -----

const NS_PER_DAY = 86_400_000_000_000n;

/** Civil date of a day count since 1970-01-01 (H. Hinnant, `civil_from_days`). */
function civilFromDays(days: bigint): { y: bigint; m: bigint; d: bigint } {
  const z = days + 719_468n;
  const era = (z >= 0n ? z : z - 146_096n) / 146_097n;
  const doe = z - era * 146_097n;
  const yoe = (doe - doe / 1_460n + doe / 36_524n - doe / 146_096n) / 365n;
  const doy = doe - (365n * yoe + yoe / 4n - yoe / 100n);
  const mp = (5n * doy + 2n) / 153n;
  const d = doy - (153n * mp + 2n) / 5n + 1n;
  const m = mp < 10n ? mp + 3n : mp - 9n;
  return { y: yoe + era * 400n + (m <= 2n ? 1n : 0n), m, d };
}

const two = (v: bigint): string => v.toString().padStart(2, '0');

/** The UTC calendar date of a simulated instant (`SimTime` ns): `YYYYMMDD`, as in ECON 3.1 symbols. */
export function formatSimDate(ns: bigint): string {
  if (ns < 0n) throw new UnitsError(`negative simulated time: ${ns}`);
  const { y, m, d } = civilFromDays(ns / NS_PER_DAY);
  return `${y}${two(m)}${two(d)}`;
}

/**
 * Display text of a simulated instant (`SimTime`, ns since the Unix epoch,
 * UTC; CORE 3.1), to the millisecond: `YYYY-MM-DD HH:MM:SS.mmm`.
 */
export function formatSimTime(ns: bigint): string {
  if (ns < 0n) throw new UnitsError(`negative simulated time: ${ns}`);
  const days = ns / NS_PER_DAY;
  const rest = ns % NS_PER_DAY;
  const { y, m, d } = civilFromDays(days);
  const s = rest / 1_000_000_000n;
  const ms = (rest % 1_000_000_000n) / 1_000_000n;
  return `${y}-${two(m)}-${two(d)} ${two(s / 3600n)}:${two((s / 60n) % 60n)}:${two(s % 60n)}.${ms
    .toString()
    .padStart(3, '0')}`;
}

/**
 * The speed factor k with two decimals and ×, as `1.00×` (the header
 * clock), rounded half away from zero; a k above zero that would round to
 * 0.00 reads `<0.01×`, not a stopped clock.
 */
export function formatSpeed(k: PublishedDecimal): string {
  const v = parseDecimal(k);
  const r = exactRound(v, 2);
  if (r.mantissa === 0n && v.mantissa > 0n) return '<0.01×';
  return `${formatScaled(r)}×`;
}

/**
 * A wall lag (ns) for the header clock, rounded half away from zero as
 * `formatSpeed`: whole milliseconds (`3 ms`, 1.5 ms reads `2 ms`), and from
 * 1000 ms seconds with two decimals (`61.23 s`).
 */
export function formatLagMs(ns: bigint): string {
  if (ns < 0n) throw new UnitsError(`negative duration: ${ns}`);
  const ms = exactRound({ mantissa: ns, scale: 6 }, 0);
  if (ms.mantissa < 1000n) return `${ms.mantissa.toString()} ms`;
  return `${formatScaled(exactRound({ mantissa: ns, scale: 9 }, 2))} s`;
}

/**
 * How a dated instrument settles (ECON 7), from its settlement window in
 * simulated ns: in cash at the index TWAP of the fixings in the window
 * before expiry.
 */
export function settlementText(windowNs: bigint): string {
  return `Cash · index TWAP, last ${settlementSpan(windowNs)}`;
}

/** A settlement window's length as text: `5 min`, `30 s`, `1.5 s`. */
export function settlementSpan(windowNs: bigint): string {
  if (windowNs < 0n) throw new UnitsError(`negative duration: ${windowNs}`);
  const ms = windowNs / 1_000_000n;
  return ms % 60_000n === 0n
    ? `${(ms / 60_000n).toString()} min`
    : ms % 1_000n === 0n
      ? `${(ms / 1_000n).toString()} s`
      : `${formatScaled({ mantissa: ms, scale: 3 })} s`;
}

/** A wall clock duration in ms as `mm:ss` (minutes past 59 keep counting), for countdowns and elapsed time. */
export function formatClock(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(total / 60);
  const sec = total % 60;
  return `${String(m).padStart(2, '0')}:${String(sec).padStart(2, '0')}`;
}

/** The time of day of a simulated instant, `HH:MM:SS.mmm` (the banner and STALE badges). */
export function formatSimClock(ns: bigint): string {
  return formatSimTime(ns).slice(11);
}

/** A CSS width for `part / whole`, whole percent, capped at 100% (the ladder bars). */
export function percentOf(part: Lots, whole: Lots): string {
  const share = whole > 0n ? (part * 100n) / whole : 0n;
  return `${(share > 100n ? 100n : share).toString()}%`;
}

/**
 * A CSS width for `part / whole` of `max` percent, whole percent, capped
 * at `max` (the ladder bars: the scale's reference level draws `max`).
 */
export function percentOfMax(part: Lots, whole: Lots, max: bigint): string {
  if (whole <= 0n) return '0%';
  const share = (part * max) / whole;
  return `${(share > max ? max : share).toString()}%`;
}

/** A whole count of ticks from chart geometry (a depth axis mark), as `lotCount`. */
export function tickCount(n: number): Ticks {
  if (!Number.isSafeInteger(n)) throw new UnitsError(`not a tick count: ${String(n)}`);
  return BigInt(n) as Ticks;
}

/** A price at `decimals` places, grouped (an axis label: as many places as its step needs). */
export const showPriceAt = (ticks: Ticks, tick: PublishedDecimal, decimals: number): string =>
  showExact(priceExact(ticks, tick), decimals);

/**
 * A size in the underlying (lots x lot x contract size), grouped: the
 * ticket's quantity when a contract is one unit, else the exact product.
 */
export function showUnderlyingSize(
  lots: Lots,
  lot: PublishedDecimal,
  contractSize: PublishedDecimal,
): string {
  const size = exactMul(quantityExact(lots, lot), exact(contractSize));
  return showExact(size, size.scale);
}

/**
 * How far a price is from the mid (`midTwice`: twice the mid, in ticks),
 * at the price's decimals, and that distance in basis points of the mid at
 * one decimal: the depth chart's hover ("1.00 below mid · 10.0 bps").
 */
export function fromMid(
  price: Ticks,
  midTwice: bigint,
  tick: PublishedDecimal,
): { readonly away: string; readonly side: 'above' | 'below' | 'at'; readonly bps: string } {
  const twice = 2n * price - midTwice;
  const abs = twice < 0n ? -twice : twice;
  const away = exactDiv(priceExact(abs, tick), exactInt(2n), priceDecimals(tick) + 1);
  const bps = ratioOf(abs, midTwice, 10_000n, 1);
  return {
    away: away === null ? '—' : showExact(away, priceDecimals(tick)),
    side: twice > 0n ? 'above' : twice < 0n ? 'below' : 'at',
    bps: bps === null ? '—' : formatExact(bps, 1),
  };
}

/**
 * The mid of a bid and an ask, grouped: at the price's decimals, one more
 * when it falls between two of them (996.90 and 997.15: "997.025").
 */
export function showMidPrice(bid: Ticks, ask: Ticks, tick: PublishedDecimal): string {
  const d = priceDecimals(tick);
  const mid = exactDiv(priceExact(bid + ask, tick), exactInt(2n), d + 1);
  if (mid === null) return '—';
  return showExact(mid, mid.mantissa % 10n === 0n ? d : d + 1);
}

/** Nine tenths of `lots`, rounded down: the ladder's held scale stepping down (always less, from 1 lot). */
export function lotsNineTenths(lots: Lots): Lots {
  return ((lots * 9n) / 10n) as Lots;
}

/** Display text of an amount in quanta of a published quantum (the collateral view's `xyz`). */
export function formatAmount(amount: Quanta, quantum: PublishedDecimal): string {
  const q = parseDecimal(quantum);
  return formatScaled({ mantissa: amount * q.mantissa, scale: q.scale });
}

/** A field of ASCII digits as a whole count (a deposit amount), or `null` for anything else. */
export function wholeCount(text: string): bigint | null {
  return /^[0-9]+$/.test(text) ? BigInt(text) : null;
}

/** `whole` cash units (whole USDC) in quanta of `10^-decimals`. */
export function quantaOfWholeCash(whole: bigint, decimals: number): Quanta {
  if (!Number.isSafeInteger(decimals) || decimals < 0 || decimals > 28) {
    throw new UnitsError(`cash decimals out of range: ${decimals}`);
  }
  return (whole * pow10(decimals)) as Quanta;
}

/** The whole cash units in `amount` quanta of `10^-decimals`, rounded toward zero. */
export function wholeCashOf(amount: Quanta, decimals: number): bigint {
  return amount / quantaOfWholeCash(1n, decimals);
}

// ----- exact decimal arithmetic for derived values (XM8-02) -----
//
// Notional, average price and PnL are derived in the client. They are
// computed here, exactly, on `mantissa / 10^scale` values; only a division
// rounds, to a stated scale, half away from zero.

/** An exact decimal value: `mantissa / 10^scale`. */
export interface Exact {
  readonly mantissa: bigint;
  readonly scale: number;
}

/** A published decimal as an exact value. */
export const exact = (text: PublishedDecimal): Exact => parseDecimal(text);

/** An integer as an exact value. */
export const exactInt = (v: bigint): Exact => ({ mantissa: v, scale: 0 });

function align(a: Exact, b: Exact): [bigint, bigint, number] {
  const scale = Math.max(a.scale, b.scale);
  return [a.mantissa * pow10(scale - a.scale), b.mantissa * pow10(scale - b.scale), scale];
}

export function exactAdd(a: Exact, b: Exact): Exact {
  const [x, y, scale] = align(a, b);
  return { mantissa: x + y, scale };
}

export function exactSub(a: Exact, b: Exact): Exact {
  const [x, y, scale] = align(a, b);
  return { mantissa: x - y, scale };
}

export function exactMul(a: Exact, b: Exact): Exact {
  return { mantissa: a.mantissa * b.mantissa, scale: a.scale + b.scale };
}

/** `a / b` at `scale` decimals, rounded half away from zero; `null` for b = 0. */
export function exactDiv(a: Exact, b: Exact, scale: number): Exact | null {
  if (b.mantissa === 0n) return null;
  // a.m / 10^a.s / (b.m / 10^b.s) * 10^scale
  let num = a.mantissa * pow10(b.scale + scale);
  let den = b.mantissa * pow10(a.scale);
  if (den < 0n) {
    num = -num;
    den = -den;
  }
  const q = num / den;
  const r = num % den;
  const up = 2n * (r < 0n ? -r : r) >= den;
  return { mantissa: up ? q + (num < 0n ? -1n : 1n) : q, scale };
}

/** `a` rounded (half away from zero) to `scale` decimals. */
export function exactRound(a: Exact, scale: number): Exact {
  if (a.scale <= scale) return { mantissa: a.mantissa * pow10(scale - a.scale), scale };
  return exactDiv(a, exactInt(1n), scale) ?? a;
}

/**
 * `a` rounded half to even to `scale` decimals. The ledger books cash to
 * its quantum (1e-6 USDC), so an amount can be a tie at 2 decimals (0.085
 * shows 0.08); half to even is the one display rule for money on screen
 * (every panel through `showMoneyExact`), so a value reads the same
 * everywhere.
 */
export function exactRoundEven(a: Exact, scale: number): Exact {
  if (a.scale <= scale) return { mantissa: a.mantissa * pow10(scale - a.scale), scale };
  const den = pow10(a.scale - scale);
  const q = a.mantissa / den;
  const r = a.mantissa % den;
  const twice = 2n * (r < 0n ? -r : r);
  const away = twice > den || (twice === den && q % 2n !== 0n);
  return { mantissa: away ? q + (a.mantissa < 0n ? -1n : 1n) : q, scale };
}

/** Display text of an exact value, rounded to `scale` decimals when given. */
export function formatExact(a: Exact, scale?: number): string {
  return formatScaled(scale === undefined ? a : exactRound(a, scale));
}

/** Sign of an exact value. */
export const exactSign = (a: Exact): -1 | 0 | 1 =>
  a.mantissa === 0n ? 0 : a.mantissa < 0n ? -1 : 1;

/** The number of decimals of a published step (the tick or the lot). */
export const decimalsOf = (step: PublishedDecimal): number => parseDecimal(step).scale;

/** A price in ticks as an exact quote value. */
export const priceExact = (ticks: bigint, tick: PublishedDecimal): Exact =>
  exactMul(exactInt(ticks), exact(tick));

/** A quantity in lots as an exact base value. */
export const quantityExact = (lots: bigint, lot: PublishedDecimal): Exact =>
  exactMul(exactInt(lots), exact(lot));

/** Text for a fixed point integer: `mantissa / 10^scale` (chart readouts). */
export const formatFixed = (mantissa: bigint, scale: number): string =>
  formatScaled({ mantissa, scale });

/** `part * per / whole` to `scale` decimals (a percentage with `per` 100, basis points with 10000), or `null` when `whole` is zero. */
export function ratioOf(part: bigint, whole: bigint, per: bigint, scale: number): Exact | null {
  return exactDiv(exactInt(part * per), exactInt(whole), scale);
}

/** `part` of `whole` as a whole percent, rounded down; `null` when `whole` is zero. */
export function wholePercent(part: bigint, whole: bigint): bigint | null {
  return whole === 0n ? null : (part * 100n) / whole;
}

/** `part / whole` as a whole percent number in 0..100, for a range input (the quantity slider). */
export function sliderPercent(part: Lots, whole: Lots): number {
  if (whole <= 0n || part <= 0n) return 0;
  for (let n = 100; n > 0; n--) if (BigInt(n) * whole <= part * 100n) return n;
  return 0;
}

/** `percent` (0..100, rounded) of `whole` lots, rounded down (the quantity slider). */
export function lotsAtPercent(whole: Lots, percent: number): Lots {
  const p = BigInt(Math.max(0, Math.min(100, Math.round(percent))));
  return ((whole * p) / 100n) as Lots;
}

/** Whole seconds as nanoseconds (simulated time). */
export function secondsToNs(seconds: number): bigint {
  return BigInt(Math.trunc(seconds)) * 1_000_000_000n;
}

/** The mid of two prices in ticks, rounded down, or up with `up`. */
export function midTicks(a: Ticks, b: Ticks, up: boolean): Ticks {
  const sum = a + b;
  return (sum / 2n + (up && sum % 2n !== 0n ? 1n : 0n)) as Ticks;
}

/** Chart geometry as readout text with `d` decimals (an indicator, never a published value). */
export function formatGeometry(v: number | null | undefined, d: number): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return '—';
  return formatFixed(BigInt(Math.round(v * 10 ** d)), d);
}

// ----- display -----
//
// What the screen shows: grouped thousands and the field's display
// decimals (money at 2, a price at its tick's decimals, a quantity at its
// lot's). Rounding is exact (on the integer mantissa, half away from
// zero); computing always uses the exact values, and the views put the
// exact text in a title.

/** USDC amounts on screen (the run's `cashDecimals` is finer). */
export const MONEY_DECIMALS = 2;

/** `text` (a plain decimal) with its integer part grouped by thousands. */
export function groupThousands(text: string): string {
  const negative = text.startsWith('-') || text.startsWith('+');
  const sign = negative ? text.slice(0, 1) : '';
  const body = negative ? text.slice(1) : text;
  const dot = body.indexOf('.');
  const int = dot < 0 ? body : body.slice(0, dot);
  const frac = dot < 0 ? '' : body.slice(dot);
  let out = '';
  for (let n = int.length; n > 0; n -= 3) {
    const part = int.slice(Math.max(0, n - 3), n);
    out = out === '' ? part : `${part},${out}`;
  }
  return `${sign}${out}${frac}`;
}

/**
 * The decimals a price is shown with: the tick's, and at least two (the
 * design writes USDC prices as 161.00 even on a 0.5 tick). Exact: a tick
 * of 0.5 at two decimals only adds a zero.
 */
export const priceDecimals = (tick: PublishedDecimal): number =>
  Math.max(MONEY_DECIMALS, decimalsOf(tick));

/**
 * A chart price axis label: chart geometry at the price's decimals,
 * grouped like the legend (`1,005.00`). The geometry is rounded once at
 * those decimals, so no float digits show.
 */
export const showPriceGeometry = (v: number, tick: PublishedDecimal): string =>
  groupThousands(formatGeometry(v, priceDecimals(tick)));

/** A price on screen: `priceDecimals` of its tick, grouped. */
export const showPrice = (ticks: Ticks, tick: PublishedDecimal): string =>
  showExact(priceExact(ticks, tick), priceDecimals(tick));

/** A quantity on screen: the lot's decimals, grouped. */
export const showQuantity = (lots: Lots | PositionLots, lot: PublishedDecimal): string =>
  groupThousands(formatQuantity(lots, lot));

/** An exact value on screen, rounded to `scale` decimals and grouped. */
export const showExact = (a: Exact, scale: number): string => groupThousands(formatExact(a, scale));

const COMPACT_UNITS = ['k', 'M', 'B', 'T'] as const;

/**
 * `text` (a decimal as shown, grouped or not) in compact notation when it
 * is longer than `max` characters: two decimals of the largest unit (k, M,
 * B, T) its integer part reaches, rounded half away from zero on the exact
 * digits ("123,456,789.12" at 13 is "123.46M"). `null` when it fits, or
 * when it is not a plain decimal or has no thousands to drop.
 */
export function compactShown(text: string, max: number): string | null {
  if (text.length <= max) return null;
  const plain = text.replaceAll(',', '');
  const m = /^([-+]?)(\d+)(?:\.(\d+))?$/.exec(plain);
  if (m === null) return null;
  const sign = m[1] === '-' ? '-' : '';
  const whole = m[2] ?? '';
  const fraction = m[3] ?? '';
  const digits = whole.replace(/^0+/, '').length;
  if (digits < 4) return null;
  const mantissa = BigInt(whole + fraction);
  let unit = Math.min(COMPACT_UNITS.length - 1, Math.floor((digits - 1) / 3) - 1);
  for (;;) {
    const r = exactRound({ mantissa, scale: fraction.length + 3 * (unit + 1) }, 2);
    // 999,999.999 is 1000.00k: the next unit's 1.00M.
    if (r.mantissa >= 100_000n && unit < COMPACT_UNITS.length - 1) {
      unit += 1;
      continue;
    }
    return `${sign}${formatExact(r)}${COMPACT_UNITS[unit] ?? ''}`;
  }
}

/** As `showExact`, with a `+` on a positive value. */
export const showSigned = (a: Exact, scale: number): string =>
  `${exactSign(exactRound(a, scale)) > 0 ? '+' : ''}${showExact(a, scale)}`;

/** An amount in quanta as an exact value at the run's cash decimals. */
export const quantaExact = (amount: bigint, decimals: number): Exact => ({
  mantissa: amount,
  scale: decimals,
});

/** An amount of money on screen: 2 decimals, half to even (as booked), grouped. */
export const showMoneyExact = (a: Exact): string =>
  groupThousands(formatScaled(exactRoundEven(a, MONEY_DECIMALS)));

/**
 * The sign of a value as shown at `scale` decimals: money (2) half to
 * even as `showMoneyExact`, any other scale half away from zero as
 * `showExact`. A fee of -0.000004 USDC shows 0.00 and its sign is 0.
 */
export const shownSign = (a: Exact, scale: number): -1 | 0 | 1 =>
  exactSign(scale === MONEY_DECIMALS ? exactRoundEven(a, scale) : exactRound(a, scale));

/** As `showMoneyExact`, with a `+` on a positive value. */
export const showSignedMoney = (a: Exact): string => {
  const r = exactRoundEven(a, MONEY_DECIMALS);
  return `${exactSign(r) > 0 ? '+' : ''}${groupThousands(formatScaled(r))}`;
};

/** A USDC amount in quanta on screen: 2 decimals, half to even, grouped. */
export const showMoney = (amount: Quanta, decimals: number): string =>
  showMoneyExact({ mantissa: amount, scale: decimals });

/** A published price-like value (mark, index, forward) at `scale` decimals, grouped. */
export const showPublished = (value: PublishedDecimal, scale: number): string =>
  showExact(exact(value), scale);

/**
 * A published value on the tick grid: rounded down, or up with
 * `up`, to a whole number of ticks. The ticket rounds toward the passive
 * side: down for a buy, up for a sell. `null` for a value at or below 0.
 */
export function snapToTick(
  value: PublishedDecimal,
  tick: PublishedDecimal,
  up: boolean,
): Ticks | null {
  const v = parseDecimal(value);
  const t = parseDecimal(tick);
  if (t.mantissa <= 0n) return null;
  const num = v.mantissa * pow10(t.scale);
  const den = t.mantissa * pow10(v.scale);
  let q = num / den;
  if (num % den !== 0n && (up ? num > 0n : num < 0n)) q += up ? 1n : -1n;
  return q > 0n ? (q as Ticks) : null;
}

/** `sum(qty * price) / sum(qty)` in whole ticks, rounded half away from zero; `null` for no quantity (an order's average fill). */
export function averageTicks(qtyTimesTicks: bigint, qty: bigint): Ticks | null {
  const avg = exactDiv(exactInt(qtyTimesTicks), exactInt(qty), 0);
  return avg === null ? null : (avg.mantissa as Ticks);
}

// ----- the options chain -----

const MONTHS: readonly (readonly [bigint, string])[] = [
  [1n, 'Jan'],
  [2n, 'Feb'],
  [3n, 'Mar'],
  [4n, 'Apr'],
  [5n, 'May'],
  [6n, 'Jun'],
  [7n, 'Jul'],
  [8n, 'Aug'],
  [9n, 'Sep'],
  [10n, 'Oct'],
  [11n, 'Nov'],
  [12n, 'Dec'],
];

/** An expiry as the chain's tabs write it: `29 Jan`. */
export function formatExpiryShort(ns: bigint): string {
  if (ns < 0n) throw new UnitsError(`negative simulated time: ${ns}`);
  const { m, d } = civilFromDays(ns / NS_PER_DAY);
  return `${two(d)} ${MONTHS.find(([n]) => n === m)?.[1] ?? '?'}`;
}

/**
 * An expiry where there is no room for its date: `22 Jan`, with its year
 * (`25 Jun 28`) when it is neither of this year nor within 365 days.
 */
export function formatExpiryBrief(ns: bigint, now: bigint | null): string {
  const text = formatExpiryShort(ns);
  if (now === null || ns - now <= 365n * NS_PER_DAY) return text;
  const { y } = civilFromDays(ns / NS_PER_DAY);
  return y === civilFromDays(now / NS_PER_DAY).y ? text : `${text} ${two(y % 100n)}`;
}

/**
 * Whole days from `now` to `then`, rounded down (24 for 24d 22h), 0 once
 * past: the one rule for days to an expiry (the expiry strip and the term
 * structure's axis).
 */
export function daysTo(then: bigint, now: bigint): bigint {
  const left = then - now;
  return left <= 0n ? 0n : left / NS_PER_DAY;
}

/** `daysTo` as text: `24d`. */
export function formatDaysTo(then: bigint, now: bigint): string {
  return `${String(daysTo(then, now))}d`;
}

/** A day count on a chart axis (a number of days), by the same rule: `24d` for 24.9. */
export function formatDaysGeometry(days: number): string {
  return `${String(Math.max(0, Math.floor(days)))}d`;
}

/** Time left as `24d 22h 17m`, rounded down to the minute; `expired` once past. */
export function formatTimeLeft(then: bigint, now: bigint): string {
  const left = then - now;
  if (left <= 0n) return 'expired';
  const m = left / 60_000_000_000n;
  return `${String(m / 1440n)}d ${String((m / 60n) % 24n)}h ${String(m % 60n)}m`;
}

/**
 * The time from `now` to `then` (simulated ns) in whole minutes, as a
 * countdown: `7h 05m`, `1d 3h` from a day, `<1m` in the last minute and
 * `now` once it is reached (the funding countdown of the perpetual header).
 */
export function formatCountdown(then: bigint, now: bigint): string {
  const left = then - now;
  if (left <= 0n) return 'now';
  const m = left / 60_000_000_000n;
  if (m === 0n) return '<1m';
  if (m >= 1440n) return `${String(m / 1440n)}d ${String((m / 60n) % 24n)}h`;
  return `${String(m / 60n)}h ${String(m % 60n).padStart(2, '0')}m`;
}

/**
 * A dated instrument's expiry to the minute, as the futures header writes
 * it: `2027-01-08 08:00 UTC`.
 */
export const formatExpiryUtc = (ns: bigint): string => `${formatSimTime(ns).slice(0, 16)} UTC`;

/**
 * The time left to an expiry on the futures header, on the simulated
 * clock: the countdown (`3d 7h`, `7h 05m`, `<1m`), `expired` once reached.
 */
export const formatExpiryLeft = (then: bigint, now: bigint): string =>
  then - now <= 0n ? 'expired' : formatCountdown(then, now);

/**
 * A future's basis, mark minus index: signed at `dp` decimals, then in
 * basis points of the index to one decimal (`+1.25 · +12.5 bps`); `null`
 * without a positive index.
 */
export function formatBasis(
  mark: PublishedDecimal,
  index: PublishedDecimal,
  dp: number,
): string | null {
  const ix = exact(index);
  if (exactSign(ix) <= 0) return null;
  const d = exactSub(exact(mark), ix);
  const bps = exactDiv(exactMul(d, exactInt(10_000n)), ix, 1);
  if (bps === null) return null;
  return `${showSigned(d, dp)} · ${showSigned(bps, 1)} bps`;
}

/** A derived fraction (an implied volatility) as a percent with `d` decimals: `46.3%`. */
export function formatPercentGeometry(v: number | null | undefined, d: number): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return '—';
  return `${formatGeometry(v * 100, d)}%`;
}

/** A derived figure with its sign always shown (`+0.9`, `-1.8`). */
export function formatSignedGeometry(v: number | null | undefined, d: number): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return '—';
  const t = formatGeometry(v, d);
  return t.startsWith('-') ? t : `+${t}`;
}

/** How far `at` (wall ns) is ahead of `nowMs`, in ns (negative once past). */
export function wallAheadNs(at: bigint, nowMs: number): bigint {
  return at - BigInt(Math.trunc(nowMs)) * 1_000_000n;
}

/** The whole minutes of a span in ns, rounded down. */
export const wholeMinutes = (ns: bigint): bigint => ns / 60_000_000_000n;

/**
 * A wall instant in Unix ns against the wall clock (`wallNow()` ms):
 * whether it is still ahead, and the distance as `mm:ss`.
 */
export function wallCountdown(at: bigint, nowMs: number): { ahead: boolean; text: string } {
  const now = BigInt(Math.trunc(nowMs)) * 1_000_000n;
  const ahead = at > now;
  const s = (ahead ? at - now : now - at) / 1_000_000_000n;
  return { ahead, text: `${two(s / 60n)}:${two(s % 60n)}` };
}

/**
 * A run's trading window in whole minutes, from its simulated start and
 * end (ns), or `null` when either is unknown or the window is not whole
 * minutes.
 */
export function windowMinutes(startT: bigint | undefined, endT: bigint | undefined): bigint | null {
  if (startT === undefined || endT === undefined || endT <= startT) return null;
  const ns = endT - startT;
  return ns % 60_000_000_000n === 0n ? ns / 60_000_000_000n : null;
}

/** Simulated nanoseconds floored to the minute (`null` stays `null`). */
export const floorMinute = (t: bigint | null): bigint | null =>
  t === null ? null : t - (t % 60_000_000_000n);

/**
 * Whole lots that `available` pays for at `perLot` each, rounded down
 * (the ticket's Max where the margin rule is not known); 0 when either is not positive.
 */
export function affordableLots(available: Exact, perLot: Exact): bigint {
  if (available.mantissa <= 0n || perLot.mantissa <= 0n) return 0n;
  return (available.mantissa * pow10(perLot.scale)) / (perLot.mantissa * pow10(available.scale));
}

/**
 * A whole lot count from chart geometry (a size axis mark) as lots, for
 * `formatQuantity`; it throws on anything but a safe non-negative integer.
 */
export function lotCount(n: number): Lots {
  if (!Number.isSafeInteger(n) || n < 0) throw new UnitsError(`not a lot count: ${String(n)}`);
  return BigInt(n) as Lots;
}

// ----- the venue's rounding of exact amounts (XM8-14) -----
// The pre-trade preview and the ledger-exact fill cash (store/preview.ts)
// repeat the ledger's arithmetic; the scaling it needs lives here, at the
// one conversion site.

const absBig = (v: bigint): bigint => (v < 0n ? -v : v);

/** `10^n` as an exact amount. */
export const exactPow10 = (n: number): Exact => ({ mantissa: pow10(n), scale: 0 });

/** `a` against `b`: -1, 0 or 1. */
export const exactCmp = (a: Exact, b: Exact): -1 | 0 | 1 => exactSign(exactSub(a, b));

/** `a * 10^dp` as `num / den`, and its quotient truncated toward zero. */
function unitsOf(a: Exact, dp: number): { q: bigint; num: bigint; den: bigint } {
  const num = a.scale <= dp ? a.mantissa * pow10(dp - a.scale) : a.mantissa;
  const den = a.scale <= dp ? 1n : pow10(a.scale - dp);
  return { q: num / den, num, den };
}

/** `a` in units of `10^-dp`, truncated toward zero (ECON 2.2 rule 2, fees). */
export const quantaTowardZero = (a: Exact, dp: number): bigint => unitsOf(a, dp).q;

/** `a` in units of `10^-dp`, rounded up (rule 6, margins). */
export function quantaCeil(a: Exact, dp: number): bigint {
  const { q, num, den } = unitsOf(a, dp);
  return num % den !== 0n && num > 0n ? q + 1n : q;
}

/** `percent` hundredths of a positive amount in quanta, rounded down; 0 of a debt. */
export const percentOfQuanta = (amount: bigint, percent: bigint): bigint =>
  amount > 0n ? (amount * percent) / 100n : 0n;

/** `a / b` for integers, rounded half to even (rule 4). */
export function halfEvenDiv(a: bigint, b: bigint): bigint {
  const q = a / b;
  const r = a % b;
  if (r === 0n) return q;
  const twice = 2n * absBig(r);
  const away = twice > absBig(b) || (twice === absBig(b) && q % 2n !== 0n);
  return away ? q + (a < 0n !== b < 0n ? -1n : 1n) : q;
}

/** `a` in units of `10^-dp`, rounded half to even (rule 4, flows and values). */
export function quantaHalfEven(a: Exact, dp: number): bigint {
  const { num, den } = unitsOf(a, dp);
  return halfEvenDiv(num, den);
}

/**
 * `a` in whole steps of `tick` (over 0): rounded down, or up with `up`.
 * The price band's edges on the tick grid (`store/priceBand.ts`).
 */
export function wholeTicks(a: Exact, tick: Exact, up: boolean): bigint {
  const num = a.mantissa * pow10(tick.scale);
  const den = tick.mantissa * pow10(a.scale);
  const q = num / den;
  if (num % den === 0n || num > 0n !== up) return q;
  return up ? q + 1n : q - 1n;
}

/** `a` as an integer, or `null` if it is not one. */
export function exactInteger(a: Exact): bigint | null {
  const { q, num, den } = unitsOf(a, 0);
  return num % den === 0n ? q : null;
}

/** `a / b` at `scale` decimals, rounded half away from zero; `null` for `b = 0`. */
export function exactDivide(a: Exact, b: Exact, scale: number): Exact | null {
  if (b.mantissa === 0n) return null;
  let num = a.mantissa * pow10(b.scale + scale);
  let den = b.mantissa * pow10(a.scale);
  if (den < 0n) {
    num = -num;
    den = -den;
  }
  const q = num / den;
  const up = 2n * absBig(num % den) >= den;
  return { mantissa: up ? q + (num < 0n ? -1n : 1n) : q, scale };
}

/** The upper midpoint of `[lo, hi]`, for a bisection over sizes. */
export const upperMid = (lo: bigint, hi: bigint): bigint => lo + (hi - lo + 1n) / 2n;

/** A plain decimal text with its point moved `by` places to the right (to
 *  the left when negative), without zeros that say nothing. */
export function shiftPoint(text: string, by: number): string {
  const [whole = '', part = ''] = text.split('.');
  const pad = '0'.repeat(Math.abs(by));
  const digits = `${pad}${whole}${part}${pad}`;
  const at = pad.length + whole.length + by;
  const left = digits.slice(0, at).replace(/^0+/, '');
  const right = digits.slice(at).replace(/0+$/, '');
  return `${left === '' ? '0' : left}${right === '' ? '' : `.${right}`}`;
}

/** A text of up to 15 digits as a number: exact in a double. */
export function wholeNumber(text: string): number | null {
  if (!/^\d{1,15}$/.test(text)) return null;
  return Array.from(text).reduce((n, c) => n * 10 + c.charCodeAt(0) - 48, 0);
}
