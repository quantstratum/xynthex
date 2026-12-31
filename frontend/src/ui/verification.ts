// Why a run could not be verified, in words: for the trading app and the panel.

/** The reasons of `unverifiable.json` (crates/xynthex-scenarios/src/seal_async.rs). */
const WHY: Readonly<Record<string, string>> = {
  build: 'it was recorded by another build',
  inputs: 'its inputs do not read back',
  config: 'its configuration does not read back',
  replay: 'its replay failed',
  io: 'its files could not be read or written',
};

/** As a sentence part; an unknown reason as sent. */
export const unverifiableWhy = (reason: string | undefined): string =>
  reason === undefined ? 'no reason given' : (WHY[reason] ?? reason);
