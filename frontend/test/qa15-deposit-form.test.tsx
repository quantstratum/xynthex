// @vitest-environment jsdom
// QA round 15, item 72 (live 1.0.7): the Account modal's Add funds took
// "-500" USDC, 99999999999999999999 or "1.5" lots with no word, and its
// one complaint came as a banner on top that moved the modal 30 px. The
// fields now keep digits only, say their problem under them against the
// rule of xynthex-auth's POST /auth/deposit, keep Deposit disabled while
// there is one, and the result is said on a fixed line beside the button.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AuthUser } from '../src/client/auth';
import {
  publishedFromWire,
  quantaOfWholeCash,
  UnitsError,
  wholeCashOf,
  wholeCount,
  type Quanta,
} from '../src/units';
import { AccountModal } from '../src/ui/AccountModal';
import {
  checkDeposit,
  depositText,
  digitsOnly,
  LOTS_EMPTY_TEXT,
  LOTS_LIMIT_TEXT,
  lotsNote,
  MAX_DEPOSIT_LOTS,
  MAX_DEPOSIT_QUANTA,
  MAX_DEPOSIT_USDC,
  stepAmount,
  USDC_EMPTY_TEXT,
  USDC_LIMIT_TEXT,
  USDC_NOTE,
  ZERO_TEXT,
} from '../src/ui/deposit';
import styles from '../src/ui/AccountModal.module.css';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const Q = publishedFromWire('0.001');

const guest: AuthUser = {
  id: 'u1',
  accountId: 100027,
  senderCompId: 'ACC100027',
  kind: 'guest',
  email: null,
  displayName: null,
  role: 'retail',
  cancelOnDisconnect: true,
  isAdmin: false,
  expiresAt: null,
};

/** A fake auth service whose deposit answers what the test queues. */
function fakeAuth() {
  const deposits: unknown[] = [];
  const answers: { status: number; body: unknown }[] = [];
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string, init?: RequestInit) => {
      const json = (body: unknown, status = 200) =>
        Promise.resolve(new Response(JSON.stringify(body), { status }));
      if (url === '/auth/api-keys') return json({ keys: [] });
      if (url === '/auth/deposit') {
        deposits.push(typeof init?.body === 'string' ? JSON.parse(init.body) : null);
        const a = answers.shift() ?? { status: 200, body: { accepted: true } };
        return json(a.body, a.status);
      }
      return json({ error: 'unexpected' }, 404);
    }),
  );
  return {
    deposits,
    answer: (status: number, body: unknown) => {
      answers.push({ status, body });
    },
  };
}

const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');
const ruleOf = (src: string, selector: string): string => {
  const at = src.indexOf(`${selector} {`);
  return at < 0 ? '' : src.slice(at, src.indexOf('}', at));
};

describe('72: the rule of POST /auth/deposit, in the client', () => {
  it('the limit is xynthex-auth MAX_DEPOSIT_AMOUNT in quanta: 10^9 USDC, 10^15 lots', () => {
    // crates/xynthex-auth/src/db.rs MAX_DEPOSIT_AMOUNT, checked on each amount.
    const db = readFileSync(join(process.cwd(), '../crates/xynthex-auth/src/db.rs'), 'utf8');
    expect(db).toContain('pub const MAX_DEPOSIT_AMOUNT: i64 = 1_000_000_000_000_000;');
    expect(MAX_DEPOSIT_QUANTA).toBe(1_000_000_000_000_000n);
    expect(MAX_DEPOSIT_USDC).toBe(1_000_000_000n);
    expect(MAX_DEPOSIT_LOTS).toBe(MAX_DEPOSIT_QUANTA);
    expect(USDC_LIMIT_TEXT).toBe('At most 1,000,000,000 USDC per deposit');
    expect(LOTS_LIMIT_TEXT).toBe('At most 1,000,000,000,000,000 lots per deposit');
  });

  it('units.ts reads a field as a whole count and scales whole USDC to quanta and back', () => {
    expect(wholeCount('0')).toBe(0n);
    expect(wholeCount('99999999999999999999')).toBe(99_999_999_999_999_999_999n);
    expect(wholeCount('')).toBeNull();
    expect(wholeCount('-5')).toBeNull();
    expect(wholeCount('1.5')).toBeNull();
    expect(quantaOfWholeCash(1000n, 6)).toBe(1_000_000_000n);
    expect(wholeCashOf(1_999_999n as Quanta, 6)).toBe(1n);
    expect(() => quantaOfWholeCash(1n, -1)).toThrow(UnitsError);
  });

  it('a field keeps digits only: a sign, a point, letters and leading zeros are dropped', () => {
    expect(digitsOnly('-500')).toBe('500');
    expect(digitsOnly('1.5')).toBe('15');
    expect(digitsOnly(' 1,000 USDC ')).toBe('1000');
    expect(digitsOnly('1e5')).toBe('15');
    expect(digitsOnly('007')).toBe('7');
    expect(digitsOnly('000')).toBe('0');
    expect(digitsOnly('')).toBe('');
    expect(digitsOnly('-')).toBe('');
    // Only ASCII digits: full width ones are not read as an amount.
    expect(digitsOnly('１２')).toBe('');
  });

  it('steps in whole amounts, never below 0, exact past the safe integers', () => {
    expect(stepAmount('0', -1n)).toBe('0');
    expect(stepAmount('', 1000n)).toBe('1000');
    expect(stepAmount('99999999999999999999', 1n)).toBe('100000000000000000000');
  });

  it('each field: empty or above the limit is a problem; both at 0 sends nothing', () => {
    expect(checkDeposit('1000', '0')).toEqual({
      usdc: null,
      lots: null,
      zero: false,
      send: { usdc: 1000n, cash: 1_000_000_000n, base: 0n },
    });
    expect(checkDeposit('0', '1500').send).toEqual({ usdc: 0n, cash: 0n, base: 1500n });
    expect(checkDeposit('0', '0')).toEqual({ usdc: null, lots: null, zero: true, send: null });
    expect(checkDeposit('', '0')).toMatchObject({ usdc: USDC_EMPTY_TEXT, send: null });
    expect(checkDeposit('0', '')).toMatchObject({ lots: LOTS_EMPTY_TEXT, send: null });
    // At the limit is taken; one above it is not.
    expect(checkDeposit('1000000000', '0').send).toEqual({
      usdc: MAX_DEPOSIT_USDC,
      cash: MAX_DEPOSIT_QUANTA,
      base: 0n,
    });
    expect(checkDeposit('1000000001', '0')).toMatchObject({ usdc: USDC_LIMIT_TEXT, send: null });
    expect(checkDeposit('99999999999999999999', '0').usdc).toBe(USDC_LIMIT_TEXT);
    expect(checkDeposit('0', '1000000000000000').send).toEqual({
      usdc: 0n,
      cash: 0n,
      base: MAX_DEPOSIT_QUANTA,
    });
    expect(checkDeposit('5', '1000000000000001')).toMatchObject({
      usdc: null,
      lots: LOTS_LIMIT_TEXT,
      send: null,
    });
  });

  it('the XYZ note says what a lot is (the run quantum) and what the lots come to', () => {
    expect(lotsNote('0', Q)).toBe('1 lot = 0.001 XYZ');
    expect(lotsNote('1', Q)).toBe('1 lot = 0.001 XYZ');
    expect(lotsNote('1500', Q)).toBe('1 lot = 0.001 XYZ · 1,500 lots = 1.500 XYZ');
    expect(lotsNote('15', Q)).toBe('1 lot = 0.001 XYZ · 15 lots = 0.015 XYZ');
    expect(lotsNote('1500', null)).toBe('The lot size shows once the market stream connects');
    expect(depositText(1000n, 1500n, Q)).toBe(
      'Deposit accepted: +1,000 USDC and +1,500 lots (1.500 XYZ).',
    );
    expect(depositText(0n, 1n, Q)).toBe('Deposit accepted: +1 lot (0.001 XYZ).');
  });
});

describe('72: Add funds in the modal', () => {
  const fields = () => ({
    usdc: screen.getByLabelText<HTMLInputElement>('USDC to deposit (USDC)'),
    lots: screen.getByLabelText<HTMLInputElement>('XYZ to deposit (lots)'),
    deposit: screen.getByRole<HTMLButtonElement>('button', { name: 'Deposit into live market' }),
  });
  const noteOf = (input: HTMLInputElement) =>
    document.getElementById((input.getAttribute('aria-describedby') ?? '').split(' ')[0] ?? '');
  const modal = () =>
    render(
      <AccountModal
        user={guest}
        authConfig={null}
        xyzQuantum={Q}
        onUserChange={() => undefined}
        onClose={() => undefined}
      />,
    );

  it('"-", "." and letters are never taken; a paste keeps its digits', () => {
    fakeAuth();
    modal();
    const { usdc, lots } = fields();
    // A typed non digit is refused before it lands (the caret stays).
    expect(fireEvent.keyDown(usdc, { key: '-' })).toBe(false);
    expect(fireEvent.keyDown(lots, { key: '.' })).toBe(false);
    expect(fireEvent.keyDown(lots, { key: 'e' })).toBe(false);
    expect(fireEvent.keyDown(lots, { key: '5' })).toBe(true);
    expect(fireEvent.keyDown(lots, { key: 'Backspace' })).toBe(true);
    expect(fireEvent.keyDown(lots, { key: 'v', metaKey: true })).toBe(true);
    // What reaches the field anyway (a paste, a drop) keeps its digits.
    fireEvent.change(usdc, { target: { value: '-500' } });
    expect(usdc.value).toBe('500');
    fireEvent.change(lots, { target: { value: '1.5' } });
    expect(lots.value).toBe('15');
    expect(usdc.getAttribute('inputmode')).toBe('numeric');
    expect(lots.getAttribute('inputmode')).toBe('numeric');
    expect(noteOf(lots)?.textContent).toBe('1 lot = 0.001 XYZ · 15 lots = 0.015 XYZ');
  });

  it('a problem shows under its field, Deposit stays disabled, nothing is sent', () => {
    const auth = fakeAuth();
    modal();
    const { usdc, lots, deposit } = fields();
    // As it opens: both at 0, nothing to send, the notes are help not errors.
    expect(deposit.disabled).toBe(true);
    expect(noteOf(usdc)?.textContent).toBe(USDC_NOTE);
    expect(noteOf(usdc)?.dataset['tone']).toBeUndefined();
    expect(noteOf(lots)?.textContent).toBe('1 lot = 0.001 XYZ');

    fireEvent.change(usdc, { target: { value: '99999999999999999999' } });
    expect(noteOf(usdc)?.textContent).toBe(USDC_LIMIT_TEXT);
    expect(noteOf(usdc)?.dataset['tone']).toBe('error');
    expect(usdc.getAttribute('aria-invalid')).toBe('true');
    expect(deposit.disabled).toBe(true);

    fireEvent.change(usdc, { target: { value: '' } });
    expect(noteOf(usdc)?.textContent).toBe(USDC_EMPTY_TEXT);
    expect(deposit.disabled).toBe(true);

    fireEvent.change(usdc, { target: { value: '0' } });
    expect(noteOf(usdc)?.textContent).toBe(ZERO_TEXT);
    expect(deposit.disabled).toBe(true);

    fireEvent.change(lots, { target: { value: '1000000000000001' } });
    expect(noteOf(lots)?.textContent).toBe(LOTS_LIMIT_TEXT);
    expect(lots.getAttribute('aria-invalid')).toBe('true');
    expect(deposit.disabled).toBe(true);

    // Enter in a field with a problem sends nothing either.
    fireEvent.submit(deposit.form as HTMLFormElement);
    expect(auth.deposits).toEqual([]);

    fireEvent.change(lots, { target: { value: '1500' } });
    expect(lots.getAttribute('aria-invalid')).toBe('false');
    expect(deposit.disabled).toBe(false);
  });

  it('a refusal and an acceptance are said on the line beside the button, never in a banner', async () => {
    const auth = fakeAuth();
    const { container } = modal();
    const { usdc, lots, deposit } = fields();
    const line = screen.getByRole('status');
    expect(line.className).toContain(styles.depositStatus);
    expect(line.parentElement).toBe(deposit.parentElement);
    expect(line.textContent).toBe('');

    auth.answer(400, { error: 'deposit exceeds limit' });
    fireEvent.change(usdc, { target: { value: '1000' } });
    fireEvent.click(deposit);
    await waitFor(() => {
      expect(line.textContent).toBe('Deposit failed: deposit exceeds limit.');
    });
    expect(line.dataset['tone']).toBe('error');
    // The same element, and no banner above the form.
    expect(screen.getByRole('status')).toBe(line);
    expect(container.ownerDocument.querySelector(`.${styles.notice}`)).toBeNull();
    expect(screen.queryByRole('alert')).toBeNull();

    // Editing clears it; the next deposit is accepted.
    fireEvent.change(lots, { target: { value: '1500' } });
    expect(line.textContent).toBe('');
    fireEvent.click(deposit);
    await waitFor(() => {
      expect(line.textContent).toBe('Deposit accepted: +1,000 USDC and +1,500 lots (1.500 XYZ).');
    });
    expect(line.dataset['tone']).toBe('ok');
    expect(auth.deposits).toEqual([
      { cash: 1_000_000_000, base: 0 },
      { cash: 1_000_000_000, base: 1500 },
    ]);
  });

  it('the line and the field notes have a fixed height, so nothing moves with what they say', () => {
    const m = css('AccountModal.module.css');
    const status = ruleOf(m, '.depositStatus');
    expect(status).toMatch(/\n {2}height: 32px;/);
    expect(ruleOf(m, '.depositStatusText')).toMatch(/-webkit-line-clamp: 2;/);
    const note = ruleOf(m, '.fieldNote');
    expect(note).toMatch(/\n {2}height: 14px;/);
    expect(note).toMatch(/white-space: nowrap;/);
  });
});
