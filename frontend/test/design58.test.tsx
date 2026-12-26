// @vitest-environment jsdom
// The 1.2.58 design batch: what each change says or keeps, and its styles.

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { RunStatePill } from '../src/ui/RunPill';
import { RunVerificationMark, verificationNote } from '../src/ui/PreviousRun';
import { useCoarsePointer } from '../src/ui/hooks';

const css = (f: string) => readFileSync(join(__dirname, '../src/ui', f), 'utf8');

beforeEach(() => {
  sessionStorage.clear();
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('the run pill menu', () => {
  const pill = () => {
    const note = verificationNote(undefined, 0, 3);
    if (note === null) throw new Error('no note');
    return (
      <RunStatePill phase="live" runId="7f3a0142" mark={<RunVerificationMark note={note} />} />
    );
  };

  it('is marked with a dot until it was opened once in the session', () => {
    const first = render(pill());
    expect(screen.getByTestId('run-notice-dot')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '3 earlier runs could not be verified' }));
    expect(screen.getByRole('tooltip')).toBeTruthy();
    expect(screen.queryByTestId('run-notice-dot')).toBeNull();
    first.unmount();
    render(pill());
    expect(screen.queryByTestId('run-notice-dot')).toBeNull();
    // The menu is still there.
    expect(
      screen.getByRole('button', { name: '3 earlier runs could not be verified' }),
    ).toBeTruthy();
  });
});

describe('Tap or Click', () => {
  function Word() {
    return <p>{useCoarsePointer() ? 'Tap' : 'Click'}</p>;
  }
  it('follows the main pointer', () => {
    render(<Word />);
    expect(screen.getByText('Click')).toBeTruthy();
    cleanup();
    vi.stubGlobal('matchMedia', (q: string) => ({
      matches: q === '(pointer: coarse)',
      addEventListener: () => undefined,
      removeEventListener: () => undefined,
    }));
    render(<Word />);
    expect(screen.getByText('Tap')).toBeTruthy();
  });
});

describe('styles', () => {
  it('the endpoints are whole on a phone', () => {
    expect(css('Endpoints.module.css')).toMatch(
      /@media \(width < 560px\)[\s\S]*overflow-wrap: anywhere;\s*white-space: normal;/,
    );
  });
  it('the chain takes the whole width with no contract', () => {
    expect(css('OptionsChain.module.css')).toMatch(
      /\.mainColumn:only-child \{\s*grid-column: 1 \/ -1;/,
    );
  });
});
