// @vitest-environment jsdom
// The run change's modals follow one another: the focus goes back to what had
// it before the first, not to the top of the page.

import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { useModalFocus } from '../src/ui/RunStates';

afterEach(cleanup);

function Modal({ name }: { name: string }) {
  const ref = useModalFocus();
  return <div ref={ref} role="dialog" aria-modal="true" aria-label={name} tabIndex={-1} />;
}

function App({ modal }: { modal: string | null }) {
  return (
    <div data-focus-root>
      <button type="button">Buy</button>
      <button type="button">Sell</button>
      {modal !== null && <Modal key={modal} name={modal} />}
    </div>
  );
}

describe('the focus after a run change', () => {
  it('goes back through two modals in a row to the button that had it', () => {
    const { rerender } = render(<App modal={null} />);
    const buy = screen.getByRole('button', { name: 'Buy' });
    buy.focus();
    rerender(<App modal="sealing" />);
    expect(document.activeElement).toBe(screen.getByRole('dialog', { name: 'sealing' }));
    rerender(<App modal="starting" />);
    expect(document.activeElement).toBe(screen.getByRole('dialog', { name: 'starting' }));
    rerender(<App modal={null} />);
    expect(document.activeElement).toBe(buy);
  });

  it('an earlier run change leaves nothing behind', () => {
    const { rerender } = render(<App modal={null} />);
    const buy = screen.getByRole('button', { name: 'Buy' });
    buy.focus();
    rerender(<App modal="sealing" />);
    rerender(<App modal={null} />);
    buy.blur();
    rerender(<App modal="sealing" />);
    rerender(<App modal={null} />);
    expect(document.activeElement).toBe(document.body);
  });
});
