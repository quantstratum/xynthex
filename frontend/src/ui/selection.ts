import { parseU32 } from '../units';
import type { InstrumentId } from '../wire/messages';

// The selected instrument and the screen survive a reload (ADR 0015
// decision 10) as the URL fragment `#i=<id>`, with `&v=chain` or
// `&v=portfolio` for the other screens: no storage, and a link names both.

export type Screen = 'trade' | 'chain' | 'portfolio';

const SCREENS: readonly Screen[] = ['trade', 'chain', 'portfolio'];

export interface Route {
  readonly id: InstrumentId | null;
  readonly screen: Screen;
}

/** Each part of the fragment on its own: a bad screen does not cost a good id, nor the reverse. */
export function readRoute(hash: string): Route {
  let id: InstrumentId | null = null;
  let screen: Screen = 'trade';
  for (const part of hash.replace(/^#/, '').split('&')) {
    const i = /^i=([0-9]{1,10})$/.exec(part);
    if (i?.[1] !== undefined) id = parseU32(i[1]);
    const v = /^v=(.*)$/.exec(part);
    if (v !== null) screen = SCREENS.find((s) => s === v[1]) ?? screen;
  }
  return { id, screen };
}

export function readSelection(hash: string): InstrumentId | null {
  return readRoute(hash).id;
}

export function writeRoute(id: InstrumentId | null, screen: Screen): string {
  const parts = [id === null ? '' : `i=${String(id)}`, screen === 'trade' ? '' : `v=${screen}`];
  return `#${parts.filter((p) => p !== '').join('&')}`;
}

export const writeSelection = (id: InstrumentId): string => `#i=${id}`;
