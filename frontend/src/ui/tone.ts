// The colour of a signed figure (PnL, realised cash, an equity change),
// one rule for every panel: from the value as shown, so a figure that
// reads 0.00 is never painted as a gain or a loss.
import ui from './ui.module.css';

/** A gain in the buy colour, a loss in the sell colour, zero in the secondary text colour. */
export const signTone = (sign: -1 | 0 | 1): string =>
  (sign > 0 ? ui.buy : sign < 0 ? ui.sell : ui.secondary) ?? '';
