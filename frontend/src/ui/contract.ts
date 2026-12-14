// What one contract of an instrument is, in its underlying: the ticket's
// quantity hint and the ladder's size heads say it the same way.

import {
  compareDecimal,
  exact,
  exactMul,
  formatExact,
  formatPublished,
  publishedFromWire,
  type PublishedDecimal,
} from '../units';

const ONE = publishedFromWire('1');

/**
 * One lot in the underlying (`lot x contractSize`): the step the book, the
 * tape and the depth chart show sizes in, so a perpetual and a future of
 * 0.01 XYZ contracts both read in XYZ (250 contracts are 2.50 XYZ).
 */
export function underlyingStep(i: {
  readonly lot: PublishedDecimal;
  readonly contractSize: PublishedDecimal;
}): PublishedDecimal {
  return publishedFromWire(formatExact(exactMul(exact(i.lot), exact(i.contractSize))));
}

/** "1 = 0.01 XYZ" when a contract is not one unit of the underlying; `null` when it is. */
export function contractHint(i: {
  readonly contractSize: PublishedDecimal;
  readonly underlying?: string | undefined;
}): string | null {
  if (compareDecimal(i.contractSize, ONE) === 0) return null;
  const unit = i.underlying === undefined || i.underlying === '' ? '' : ` ${i.underlying}`;
  return `1 = ${formatPublished(i.contractSize)}${unit}`;
}
