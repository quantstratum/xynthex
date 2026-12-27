// @vitest-environment jsdom
// QA N125, N126 and N127: on a large phone the selected account tab and
// the instrument's name were cut, and a folded chart's tabs named a panel
// that is not in the page.

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { RunStatePill } from '../src/ui/RunPill';
import { wallNow } from '../src/client/serverClock';

const read = (f: string) => readFileSync(join(__dirname, '../src/ui', f), 'utf8');
const inSeconds = (s: number) => BigInt(Math.trunc(wallNow()) + s * 1000) * 1_000_000n;

afterEach(cleanup);

describe('the run pill of a phone', () => {
  const pill = (s: number) => (
    <RunStatePill
      phase="live"
      runId="7f3a0142"
      endWall={inSeconds(s)}
      mark={(run) => (
        <span data-testid="left" title={run.name}>
          {run.left ?? 'none'}
        </span>
      )}
    />
  );
  const root = () => screen.getByRole('status', { name: 'run live' }).parentElement;

  it('gives the time left to the popover of its mark', () => {
    render(pill(605));
    expect(screen.getByTestId('left').textContent).toMatch(/^10:0[45]$/);
    // In minutes: a name that ticks would be read every second (QA N131).
    expect(screen.getByTestId('left').title).toBe('Run 7f3a·0142, live, ends in 10 min');
    expect(root()?.getAttribute('data-final')).toBeNull();
  });

  it("is marked in the last minute, when the time takes the word's place", () => {
    render(pill(45));
    expect(root()?.getAttribute('data-final')).toBe('true');
  });

  it('drops the time under 540 px, but not in the last minute', () => {
    const css = read('App.module.css');
    expect(css).toMatch(
      /@media \(width < 540px\) \{\s*\.bar \.brand \{\s*display: none;\s*\}\s*\.bar \.countdown \{\s*display: none;/,
    );
    expect(css).toMatch(/\.runState\[data-final='true'\] \.countdown \{\s*display: inline;/);
  });
});

it('a dated contract has its short name until the whole one leaves the price its room (QA N133, N134)', () => {
  expect(read('App.module.css')).toMatch(
    /@media \(width < 720px\) \{[^@]*\.symbolName \+ \* \{\s*display: none;\s*\}\s*\.symbolFull \{/,
  );
});

it('the account actions take a second row up to 540 px (QA N125)', () => {
  expect(read('Trading.module.css')).toMatch(
    /@media \(width < 540px\), \(760px <= width < 900px\) \{\s*\.account > \.accountBar/,
  );
});

it('a folded chart names no panel (QA N126)', () => {
  expect(read('OptionsChain.tsx')).toMatch(/tabProps\(tab === t, folded \? null : panel\)/);
});
