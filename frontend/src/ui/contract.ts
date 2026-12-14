// What one contract of an instrument is, in its underlying: the ticket's
// quantity hint and the ladder's size heads say it the same way.

import {
  compareDecimal,
  formatPublished,
  publishedFromWire,
  type PublishedDecimal,
} from '../units';

const ONE = publishedFromWire('1');

/** "1 = 0.01 XYZ" when a contract is not one unit of the underlying; `null` when it is. */
export function contractHint(i: {
  readonly contractSize: PublishedDecimal;
  readonly underlying?: string | undefined;
}): string | null {
  if (compareDecimal(i.contractSize, ONE) === 0) return null;
  const unit = i.underlying === undefined || i.underlying === '' ? '' : ` ${i.underlying}`;
  return `1 = ${formatPublished(i.contractSize)}${unit}`;
}
