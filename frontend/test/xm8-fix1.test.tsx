// @vitest-environment jsdom
// XM8-FIX1: the bug-hunt findings of rounds 01 and 02.
import { decodeStatus } from '../src/client/status';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Connection } from '../src/client/connection';
import { KEPT_UNWATCHED, MarketClient } from '../src/client/market';
import {
  CANCEL_ALL_KEPT_MS,
  CANCEL_ALL_TURN_MS,
  OrdersClient,
  refusalKind,
} from '../src/client/orders';
import { affordableSize } from '../src/ui/Trading';
import { markerLeft } from '../src/ui/Portfolio';
import { scrollAtmIntoView } from '../src/ui/OptionsChain';
import type { Instrument } from '../src/store/market';
import { runPhase } from '../src/store/run';
import { realizedByFill } from '../src/store/pnl';
import {
  formatClock,
  groupThousands,
  exact,
  publishedFromWire,
  showMoney,
  showPrice,
  showPublished,
  snapToTick,
  type Lots,
  type Quanta,
  type Ticks,
  formatExact,
  formatQuantity,
  lotCount,
  windowMinutes,
  showSignedMoney,
  exactRoundEven,
} from '../src/units';
import { App } from '../src/ui/App';
import { paneHeights, studyText } from '../src/ui/chart/CandleChart';
import { Dropdown } from '../src/ui/popover';
import { Clock } from '../src/ui/Clock';
import { Ladder } from '../src/ui/Ladder';
import { navigatorRows } from '../src/ui/navigatorRows';
import { OrderBook } from '../src/ui/OrderBook';
import {
  csvField,
  fillsCsv,
  ReconnectBanner,
  RunChangeNotice,
  SealingModal,
  AFTER_RELOAD,
  StartingOverlay,
} from '../src/ui/RunStates';
import { shortRunId, TopBar } from '../src/ui/Shell';
import { connectingProps, TokenGate } from '../src/ui/TokenGate';
import { tokenAction } from '../src/ui/tokenStore';
import {
  AccountTabs,
  averageFill,
  busyCause,
  closeAllPlan,
  fillTotals,
  sendPrice,
  ticketProblems,
  Collateral,
  isPosition,
  OpenOrders,
  OrderHistory,
  Fills,
  fillCash,
  fillNote,
  Positions,
  totalUnrealized,
  quantityAt,
  TicketPanel,
  ticketProblem,
  BULK_NOTE_MS,
} from '../src/ui/Trading';
import { depthAt, depthData, scaleOf } from '../src/ui/chart/geometry';
import { definition, FakeNet, FakeTimers, released, SEND } from './fake';

/** TIF and the COD choice are under the ticket's More (QA 57): open them. */
function moreOptions() {
  const more = screen.queryByRole('button', { name: /^More options/ });
  if (more !== null) fireEvent.click(more);
}

afterEach(cleanup);

const welcome = (runId = 'r', account: number | null = 7) => ({
  type: 'welcome',
  protocol: 1,
  feed: 1,
  heartbeatMs: 1000,
  account,
  runId,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});

/** A welcome without heartbeats: no stale timer fires while a test moves the clock. */
const quiet = (runId = 'r') => ({ ...welcome(runId), heartbeatMs: 0 });

const sessionInfo = (cod = 'on') => ({
  type: 'sessionInfo',
  session: 3,
  account: 7,
  cod,
  cashDecimals: 6,
  xyzQuantum: '0.001',
});

const instrument = {
  id: 42,
  symbol: 'XYZ-PERP',
  kind: 'Perpetual',
  tick: publishedFromWire('0.5'),
  lot: publishedFromWire('0.01'),
  contractSize: publishedFromWire('1'),
  minQty: 1n,
  maxQty: 1000n,
  expiry: 0n,
  strike: publishedFromWire('0'),
  putCall: 'None',
  status: 'Active',
} as unknown as Instrument;

function clients() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const options = { url: 'u', token: 't', socket: net.factory, timers };
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  market.start();
  const ms = net.last();
  orders.start();
  const os = net.last();
  return { net, timers, market, orders, ms, os };
}

/** An order report's common fields (`Stored` and `AsOf`). */
/** The `massCancelReport` answering the last `massCancel` sent (issue #22). */
const massCancelReport = (os: { sent: unknown[] }, acctSeq: number, orders: number) => ({
  type: 'massCancelReport',
  acctSeq: String(acctSeq),
  seq: String(acctSeq),
  index: 0,
  t: String(acctSeq * 1000),
  session: 3,
  replayed: false,
  reqRef:
    (os.sent as { type: string; reqId: string }[]).filter((m) => m.type === 'massCancel').at(-1)
      ?.reqId ?? '',
  reqSession: 3,
  instrument: null,
  side: null,
  triggers: false,
  orders,
  triggersCancelled: 0,
});

const report = (type: string, acctSeq: number, extra: object) => ({
  type,
  acctSeq: String(acctSeq),
  seq: String(acctSeq),
  index: 0,
  t: String(acctSeq * 1000),
  session: 3,
  replayed: false,
  orderId: '9',
  clOrdId: '1',
  instrument: 42,
  side: 'buy',
  cumQty: '0',
  cumCash: '0',
  leaves: '2',
  status: 'new',
  ...extra,
});

describe('a refused token is not kept', () => {
  it('keeps the token only after the welcome, and forgets it after a refusal', () => {
    expect(tokenAction(null, false, true)).toBe('wait');
    expect(tokenAction(null, true, true)).toBe('keep');
    expect(tokenAction(null, true, false)).toBe('forget');
    expect(tokenAction('NotAuthorized', false, true)).toBe('forget');
  });
});

describe('the login card', () => {
  it('has the design copy, the gateway select, both checkboxes and passes the choices', () => {
    const onToken = vi.fn();
    render(<TokenGate onToken={onToken} error={null} />);
    expect(screen.getByLabelText('API key')).toBeTruthy();
    expect(
      screen.getByText('Start with a temporary account, sign in with Google, or paste an API key.'),
    ).toBeTruthy();
    expect(screen.getByLabelText<HTMLSelectElement>('Gateway').value).toMatch(/· WS\/REST$/);
    expect(screen.getByText(/one perpetual, dated futures and eight option chains/)).toBeTruthy();
    // The seal's length depends on the host and the run: no fixed range.
    expect(screen.getByText('to verify a run, usually').nextSibling?.textContent).toBe(
      'under 30 min',
    );
    expect(document.body.textContent).not.toMatch(/25.40 min/);
    expect(screen.getByText('647')).toBeTruthy();
    fireEvent.change(screen.getByLabelText('API key'), { target: { value: ' tok ' } });
    fireEvent.click(screen.getByLabelText(/Remember the pasted key in this tab/));
    fireEvent.click(screen.getByText('Connect'));
    expect(onToken).toHaveBeenCalledWith('tok', { remember: false, cod: 'on' });
    fireEvent.click(screen.getByLabelText(/Cancel my orders if I disconnect/));
    fireEvent.click(screen.getByText('Connect'));
    expect(onToken).toHaveBeenLastCalledWith('tok', { remember: false, cod: 'off' });
  });

  it('Paste without the clipboard API (plain http) says how to paste and focuses the field', () => {
    const had = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
    Object.defineProperty(navigator, 'clipboard', { value: undefined, configurable: true });
    try {
      render(<TokenGate onToken={() => undefined} error={null} />);
      fireEvent.click(screen.getByText('Paste'));
      expect(screen.getByText(/clipboard needs HTTPS here/)).toBeTruthy();
      expect(document.activeElement).toBe(screen.getByLabelText('API key'));
    } finally {
      if (had) Object.defineProperty(navigator, 'clipboard', had);
    }
  });

  it('the connecting card has the four steps of the design, from the handshake', () => {
    render(<TokenGate onToken={() => undefined} error={null} connecting handshake="hello" />);
    // The steps only: the landing's endpoint rows are list items too.
    const steps = [...document.querySelectorAll<HTMLElement>('li[data-step]')].map((li) => [
      li.textContent,
      li.dataset.step,
    ]);
    expect(steps).toEqual([
      ['✓Connected (done)', 'done'],
      // The token is sent, not accepted yet.
      ['•Signed in (in progress)', 'now'],
      ['·Run found (to do)', 'todo'],
      ['·Instruments (to do)', 'todo'],
    ]);
  });

  it('a refused token: the focus is on the field, invalid and described by the error, until edited', () => {
    const { rerender } = render(<TokenGate onToken={() => undefined} error={null} />);
    const field = () => screen.getByLabelText<HTMLInputElement>('API key');
    fireEvent.change(field(), { target: { value: 'abc' } });
    rerender(<TokenGate onToken={() => undefined} error="NotAuthorized" connecting />);
    expect(document.activeElement).toBe(field());
    expect(field().getAttribute('aria-invalid')).toBe('true');
    const ids = field().getAttribute('aria-describedby')?.split(' ') ?? [];
    expect(ids).toContain('token-error');
    expect(document.getElementById('token-error')?.getAttribute('role')).toBe('alert');
    fireEvent.change(field(), { target: { value: 'abcd' } });
    expect(field().getAttribute('aria-invalid')).toBe('false');
    expect(field().getAttribute('aria-describedby')).toBe('token-note');
  });

  it('a refusal that is not about the token describes the field but does not mark it invalid', () => {
    const { rerender } = render(<TokenGate onToken={() => undefined} error={null} />);
    const field = () => screen.getByLabelText<HTMLInputElement>('API key');
    fireEvent.change(field(), { target: { value: 'abc' } });
    rerender(<TokenGate onToken={() => undefined} error="TooManySessions" connecting />);
    expect(document.activeElement).toBe(field());
    expect(field().getAttribute('aria-invalid')).toBe('false');
    expect(field().getAttribute('aria-describedby')).toBe('token-note token-error');
  });

  it('the rejected state uses the design copy', () => {
    render(<TokenGate onToken={() => undefined} error="NotAuthorized" />);
    expect(screen.getByRole('alert').textContent).toMatch(
      /API key not accepted.*The venue did not accept this API key\. Check it, or ask the operator/,
    );
  });
});

describe('transient refusals before the welcome retry', () => {
  function connection() {
    const net = new FakeNet();
    const timers = new FakeTimers();
    const events = {
      onWelcome: vi.fn(),
      onMessage: vi.fn(),
      onState: vi.fn(),
      onFatal: vi.fn(),
      onFaultChanged: vi.fn(),
    };
    const c = new Connection({ url: 'u', token: 't', socket: net.factory, timers }, events);
    c.start();
    net.last().open();
    return { net, timers, events, c };
  }

  it('SessionLimit before the welcome is a fault and a reconnect with backoff, not final', () => {
    const { net, timers, events, c } = connection();
    net.last().emit({ type: 'error', reason: 'SessionLimit' });
    expect(events.onFatal).not.toHaveBeenCalled();
    expect(c.lastFault()).toBe('refused before welcome: SessionLimit');
    expect(c.nextRetryAt()).not.toBeNull();
    timers.advance(60_000);
    expect(net.sockets.length).toBe(2);
  });

  it('NotAuthorized and Unsupported stay final', () => {
    for (const reason of ['NotAuthorized', 'Unsupported']) {
      const { net, timers, events } = connection();
      net.last().emit({ type: 'error', reason });
      expect(events.onFatal).toHaveBeenCalledWith(reason);
      timers.advance(60_000);
      expect(net.sockets.length).toBe(1);
    }
  });

  it('Retry now reconnects at once', () => {
    const { net, c } = connection();
    net.last().drop();
    expect(net.sockets.length).toBe(1);
    c.retryNow();
    expect(net.sockets.length).toBe(2);
  });

  it('the orders client keeps its final refusal reason for the UI', () => {
    const { orders, os } = clients();
    os.open();
    os.emit({ type: 'error', reason: 'NotAuthorized' });
    expect(orders.fatal()).toBe('NotAuthorized');
  });
});

describe('the order session opens from Connect, and only then', () => {
  it('sends openSession with the COD choice after the first welcome, never after a reconnect', () => {
    const { net, timers, orders, os } = clients();
    orders.openSessionOnWelcome('off');
    os.open();
    os.emit(welcome());
    expect(os.sent.at(-1)).toEqual({ type: 'openSession', id: 2, cod: 'off' });
    os.emit(sessionInfo('off'));
    os.drop();
    timers.advance(60_000);
    const again = net.last();
    again.open();
    again.emit(welcome());
    expect(again.sent.some((m) => (m as { type: string }).type === 'openSession')).toBe(false);
  });

  it('the ticket has no session panel; it reopens a session from the ticket with the shown COD', () => {
    const { orders, os } = clients();
    os.open();
    os.emit(welcome());
    render(<TicketPanel orders={orders} instrument={instrument} />);
    expect(screen.queryByLabelText('order session')).toBeNull();
    expect(screen.queryByRole('button', { name: SEND })).toBeNull();
    fireEvent.click(screen.getByText('Open order session'));
    expect(os.sent.at(-1)).toEqual({ type: 'openSession', id: 2, cod: 'on' });
    act(() => {
      os.emit(sessionInfo('on'));
    });
    moreOptions();
    const ticket = within(screen.getByRole('form', { name: 'order ticket' }));
    expect(ticket.getByLabelText<HTMLInputElement>(/Cancel on disconnect \(on\)/).disabled).toBe(
      true,
    );
    expect(screen.getByRole('button', { name: SEND })).toBeTruthy();
  });

  it('shows the order session refusal reason in the ticket', () => {
    const { orders, os } = clients();
    os.open();
    os.emit(welcome());
    orders.openSession('on');
    os.emit({ type: 'error', id: 2, reason: 'NotAuthorized' });
    render(<TicketPanel orders={orders} instrument={instrument} />);
    expect(screen.getByRole('alert').textContent).toBe('Order session refused: NotAuthorized');
  });
});

describe('a busy logon refusal is neutral, waits, and frees the socket', () => {
  it('the run ends: the busy note and its backoff go; only the run ended message remains', () => {
    const { net, timers, orders, os } = clients();
    os.open();
    os.emit(quiet());
    orders.openSession('on');
    os.emit({ type: 'error', id: 2, reason: 'SessionLimit' });
    timers.advance(0);
    const { rerender } = render(<TicketPanel orders={orders} instrument={instrument} />);
    expect(screen.getByRole('status', { name: 'session busy' })).toBeTruthy();
    // The seal seen by the market stream first: the phase alone hides the note.
    rerender(<TicketPanel orders={orders} instrument={instrument} phase="sealing" />);
    expect(screen.queryByRole('status', { name: 'session busy' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Close connection' })).toBeNull();
    expect(screen.getByText('The run has ended: no order can be sent.')).toBeTruthy();
    // Then the orders stream's seal: the refusal and its backoff are cleared.
    act(() => {
      const next = net.last();
      next.open();
      next.emit({ type: 'error', reason: 'RunEnded:sealing' });
    });
    expect(orders.logonRefusal()).toBeNull();
    expect(orders.openRetryAt()).toBeNull();
    expect(screen.getAllByRole('alert').map((e) => e.textContent)).toEqual([
      'The run has ended: no order can be sent.',
    ]);
  });

  it('a new run starts with no session note from the last one', () => {
    const { net, timers, orders, os } = clients();
    os.open();
    os.emit(quiet());
    orders.openSession('on');
    os.emit({ type: 'error', id: 2, reason: 'SessionLimit' });
    timers.advance(0);
    act(() => {
      const sealed = net.last();
      sealed.open();
      sealed.emit({ type: 'error', reason: 'RunEnded:sealing' });
    });
    // The next run's welcome on the orders stream.
    act(() => {
      orders.newRun('r2');
      timers.advance(0);
      const next = net.last();
      next.open();
      next.emit(quiet('r2'));
    });
    render(<TicketPanel orders={orders} instrument={instrument} />);
    expect(screen.queryByRole('status', { name: 'session busy' })).toBeNull();
    expect(screen.queryByRole('status', { name: 'connection closed' })).toBeNull();
    expect(screen.queryByRole('alert')).toBeNull();
    expect(orders.logonRefusal()).toBeNull();
    expect(orders.openRetryAt()).toBeNull();
  });

  it("a new run's welcome alone (no newRun call) also drops the last run's refusal", () => {
    const { net, timers, orders, os } = clients();
    os.open();
    os.emit(quiet());
    orders.openSession('on');
    os.emit({ type: 'error', id: 2, reason: 'SessionLimit' });
    timers.advance(0);
    act(() => {
      const next = net.last();
      next.open();
      next.emit(quiet('r2'));
    });
    expect(orders.logonRefusal()).toBeNull();
    expect(orders.openRetryAt()).toBeNull();
  });

  it('Close connection: the busy note goes, a neutral confirmation shows, the countdown stays', () => {
    const { timers, orders, os } = clients();
    os.open();
    os.emit(quiet());
    orders.openSession('on');
    // An unanswered logon (busy): `SessionLimit` offers the takeover instead.
    timers.advance(15_000);
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.click(screen.getByRole('button', { name: 'Close connection' }));
    expect(screen.queryByRole('status', { name: 'session busy' })).toBeNull();
    const note = screen.getByRole('status', { name: 'connection closed' });
    // The live region holds the state only; the countdown is beside it.
    expect(note.textContent).toBe('Connection closed: the server frees the slot once it notices.');
    expect(note.parentElement?.textContent).toBe(
      'Connection closed: the server frees the slot once it notices. Try again in 30 s.',
    );
    expect(orders.openRetryAt()).not.toBeNull();
    act(() => {
      timers.advance(30_000);
    });
    expect(screen.getByRole('status', { name: 'connection closed' }).textContent).toBe(
      'Connection closed: the server frees the slot once it notices.',
    );
  });

  it('SessionLimit: neutral note, Open back after the backoff, the socket reset', () => {
    const { net, timers, orders, os } = clients();
    os.open();
    os.emit(quiet());
    orders.openSession('on');
    os.emit({ type: 'error', id: 2, reason: 'SessionLimit' });
    // The socket that sent the logon is closed and a new one is opening.
    expect(os.closed).toBe(true);
    timers.advance(0);
    expect(net.last()).not.toBe(os);
    render(<TicketPanel orders={orders} instrument={instrument} />);
    expect(screen.queryByRole('alert')).toBeNull();
    const note = screen.getByRole('status', { name: 'session busy' });
    expect(note.textContent).toMatch(
      /^Session busy \(SessionLimit\): another session holds this account/,
    );
    expect(note.textContent).not.toContain('Try again');
    expect(note.parentElement?.textContent).toContain('Try again in 30 s.');
    // The slot is another tab's: closing this connection would not free it.
    expect(screen.getByRole('button', { name: 'Take over session' })).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Close connection' })).toBeNull();
    // Nothing reopens by itself; Open is refused until the backoff passes.
    const again = net.last();
    again.open();
    act(() => {
      again.emit(quiet());
    });
    expect(again.sent.some((m) => (m as { type: string }).type === 'openSession')).toBe(false);
    expect(orders.openSession('on')).toBe(false);
    act(() => {
      timers.advance(30_000);
    });
    expect(orders.openRetryAt()).toBeNull();
    expect(orders.openSession('on')).toBe(true);
  });

  it('an unanswered logon times out, as busy, and resets the socket', () => {
    const { net, timers, orders, os } = clients();
    os.open();
    os.emit(quiet());
    orders.openSession('on');
    timers.advance(15_000);
    expect(orders.logonRefusal()).toBe('Timeout');
    expect(os.closed).toBe(true);
    expect(net.sockets.length).toBe(3);
    expect(orders.openRetryAt()).not.toBeNull();
  });

  it('IngressFull:hub is busy; NotAuthorized stays a red refusal with no wait', () => {
    expect(refusalKind('IngressFull:hub')).toBe('busy');
    expect(refusalKind('SessionLimit')).toBe('busy');
    expect(refusalKind('NotAuthorized')).toBe('final');
    const { orders, os } = clients();
    os.open();
    os.emit(quiet());
    orders.openSession('on');
    os.emit({ type: 'error', id: 2, reason: 'NotAuthorized' });
    expect(orders.openRetryAt()).toBeNull();
  });
});

describe('run states', () => {
  it('a reconnect in a run that was live keeps the phase live (the banner, not the checklist)', () => {
    const base = {
      welcomed: true,
      definitions: 'disconnected' as const,
      sealed: null,
      ended: false,
    };
    expect(runPhase(base)).toBe('starting');
    expect(runPhase({ ...base, liveBefore: true })).toBe('live');
    expect(runPhase({ ...base, liveBefore: true, ended: true })).toBe('sealing');
  });

  it('the reconnect banner names the stream, the next try, the COD effect, and retries now', () => {
    const { net, market, orders, ms, os } = clients();
    ms.open();
    ms.emit(welcome());
    os.open();
    os.emit(welcome());
    orders.openSession('on');
    os.emit(sessionInfo('on'));
    render(<ReconnectBanner market={market} orders={orders} />);
    expect(screen.queryByRole('status')).toBeNull();
    act(() => {
      ms.drop();
    });
    // Only the state is announced; the countdown is beside it, not live.
    expect(screen.getByRole('status').textContent).toBe('Market data stream lost');
    const text = screen.getByText(/· reconnecting in/).parentElement?.textContent ?? '';
    expect(text).toMatch(/^Market data stream lost · reconnecting in \d+ s \(attempt 1\)/);
    expect(text).toMatch(/Prices are frozen at .* and shown dimmed\./);
    expect(text).toMatch(/Cancel on disconnect is ON for this session/);
    const before = net.sockets.length;
    act(() => {
      fireEvent.click(screen.getByText('Retry now'));
    });
    expect(net.sockets.length).toBe(before + 1);
  });

  it('the sealing modal has the title, the elapsed bar, the tiles and exports the fills', () => {
    const { market, orders, ms, os } = clients();
    ms.open();
    ms.emit(welcome('7f3a'));
    ms.emit({ type: 'runEnded', ...released(5) });
    os.open();
    os.emit(welcome('7f3a'));
    os.emit(report('fill', 1, { tradeId: '1', liquidity: 'maker', price: '3000', qty: '2' }));
    // Before the history replay is in, the run totals are unknown, not 0.
    const { unmount } = render(<SealingModal market={market} orders={orders} selected={null} />);
    const early = screen.getByRole('dialog');
    expect(within(early).getByText('Fills').nextSibling?.textContent).toBe('—');
    expect(within(early).getByText('Fills').parentElement?.getAttribute('title')).toBe(
      'History not loaded: open the order session to load it',
    );
    expect(within(early).getByText('rPnL').nextSibling?.textContent).toBe('n/a');
    unmount();
    orders.account.setReplaying(false); // the replay completed
    render(<SealingModal market={market} orders={orders} selected={null} />);
    const dialog = screen.getByRole('dialog');
    expect(within(dialog).getByText('Run 7f3a is sealing')).toBeTruthy();
    // No promised duration: the elapsed time and an indeterminate bar.
    expect(within(dialog).getByText('Sealing for 00:00')).toBeTruthy();
    expect(windowMinutes(1_000_000_000n, 1_200_000_000_000n + 1_000_000_000n)).toBe(20n);
    expect(windowMinutes(undefined, 1n)).toBeNull();
    expect(windowMinutes(0n, 90_000_000_000n)).toBeNull();
    const bar = within(dialog).getByRole('progressbar', { name: 'sealing' });
    expect(bar.hasAttribute('aria-valuenow')).toBe(false);
    expect(dialog.textContent).not.toMatch(/25|40 min|ETA/);
    expect(within(dialog).getByText('Fills').nextSibling?.textContent).toBe('1');
    expect(fillsCsv(orders, market.store).split('\n')[1]).toMatch(/^1,.*,42,buy,3000,2,no,/);
    expect(formatClock(770_000)).toBe('12:50');
  });

  it("the sealing time counts from the trading window's wall end when the backend sends it", () => {
    // A wall clock (Date), apart from the client's monotonic fake clock.
    vi.useFakeTimers({ toFake: ['Date'] });
    const wall = Date.UTC(2027, 0, 3, 9, 30, 0);
    vi.setSystemTime(wall);
    const { market, orders, ms } = clients();
    ms.open();
    ms.emit(quiet('7f3a'));
    // The window ended 18 min 30 s ago (Unix wall ns), per runStatus.endWall.
    const endWall = String(BigInt(wall - 1_110_000) * 1_000_000n);
    ms.emit({
      type: 'runStatus',
      k: '1',
      lagNs: '0',
      lateCount: '0',
      sealed: true,
      phase: 'sealing',
      endWall,
    });
    ms.emit({ type: 'runEnded', ...released(5) });
    render(<SealingModal market={market} orders={orders} selected={null} />);
    const dialog = screen.getByRole('dialog');
    expect(within(dialog).getByText('Sealing for 18:30').getAttribute('title')).toBe(
      'Since the trading window ended',
    );
    // No startT or endT on this runStatus: the window is named without a number.
    expect(dialog.textContent).toMatch(/The trading window is over/);
    vi.useRealTimers();
  });

  it('after a reload mid-seal: the public status gives the sealing time and the sim end; the cards say so', () => {
    vi.useFakeTimers({ toFake: ['Date', 'setInterval', 'clearInterval'] });
    const wall = Date.UTC(2027, 0, 3, 9, 30, 0);
    vi.setSystemTime(wall);
    const { market, orders, ms } = clients();
    ms.open();
    ms.emit(quiet('7f3a'));
    // The reloaded page sees no runStatus endWall and no runEnded of its own.
    const status = {
      phase: 'ended' as const,
      runId: '7f3a',
      sealed: false,
      startT: 1_000_000_000_000n,
      endT: 1_000_000_000_000n + 20n * 60_000_000_000n,
      // Trading ended 8 min 28 s ago.
      endWall: BigInt(wall - 508_000) * 1_000_000n,
    };
    render(<SealingModal market={market} orders={orders} selected={null} status={status} />);
    const dialog = screen.getByRole('dialog');
    expect(within(dialog).getByText('Sealing for 08:28').getAttribute('title')).toBe(
      'Since the trading window ended',
    );
    expect(dialog.textContent).toMatch(/Trading ended \d\d:\d\d:\d\d sim/);
    expect(dialog.textContent).toMatch(/The 20 minute trading window is over/);
    for (const label of ['Final mark', 'Fills', 'rPnL', 'Equity'])
      expect(within(dialog).getByText(label).nextSibling?.textContent).toBe(AFTER_RELOAD);
    // Five seconds on, it still counts from the run's end, not from the reload.
    act(() => {
      vi.advanceTimersByTime(5_000);
    });
    expect(within(dialog).getByText('Sealing for 08:33')).toBeTruthy();
    vi.useRealTimers();
  });

  it("another run's public status is no fallback", () => {
    vi.useFakeTimers({ toFake: ['Date'] });
    const wall = Date.UTC(2027, 0, 3, 9, 30, 0);
    vi.setSystemTime(wall);
    const { market, orders, ms } = clients();
    ms.open();
    ms.emit(quiet('7f3a'));
    const other = {
      phase: 'ended' as const,
      runId: 'beef',
      sealed: false,
      endT: 1_000_000_000_000n,
      endWall: BigInt(wall - 508_000) * 1_000_000n,
    };
    render(<SealingModal market={market} orders={orders} selected={null} status={other} />);
    expect(screen.getByText(/^Sealing for /).getAttribute('title')).toBe(
      'Since this page saw the seal',
    );
    expect(screen.queryByText(AFTER_RELOAD)).toBeNull();
    vi.useRealTimers();
  });

  it('with no welcome after a reload, the public status stands alone', () => {
    vi.useFakeTimers({ toFake: ['Date'] });
    const wall = Date.UTC(2027, 0, 3, 9, 30, 0);
    vi.setSystemTime(wall);
    const { market, orders } = clients();
    const status = {
      phase: 'ended' as const,
      runId: '7f3a',
      sealed: false,
      endWall: BigInt(wall - 60_000) * 1_000_000n,
    };
    render(<SealingModal market={market} orders={orders} selected={null} status={status} />);
    expect(screen.getByText('Sealing for 01:00')).toBeTruthy();
    vi.useRealTimers();
  });

  it('with neither source, the sealing time counts from when this page saw the seal', () => {
    const { market, orders, ms } = clients();
    ms.open();
    ms.emit(quiet('7f3a'));
    render(<SealingModal market={market} orders={orders} selected={null} status={null} />);
    expect(screen.getByText(/^Sealing for /).getAttribute('title')).toBe(
      'Since this page saw the seal',
    );
  });

  it("the sealing modal names the window's length when startT and endT are known", () => {
    const { market, orders, ms } = clients();
    ms.open();
    ms.emit(quiet('7f3a'));
    ms.emit({
      type: 'runStatus',
      k: '1',
      lagNs: '0',
      lateCount: '0',
      sealed: true,
      phase: 'sealing',
      startT: '1799053200000000000',
      endT: '1799054400000000000',
    });
    ms.emit({ type: 'runEnded', ...released(5) });
    render(<SealingModal market={market} orders={orders} selected={null} />);
    expect(screen.getByRole('dialog').textContent).toMatch(/The 20 minute trading window is over/);
  });

  it('the starting checklist ticks the handshake steps and shows the next one in progress', () => {
    const { market, orders, ms } = clients();
    ms.open();
    ms.emit(welcome('c91e'));
    render(<StartingOverlay market={market} orders={orders} selected={null} />);
    const steps = screen.getAllByRole('listitem').map((li) => li.dataset.step);
    expect(steps.slice(0, 4)).toEqual(['done', 'done', 'done', 'now']);
    expect(screen.getByText('run c91e')).toBeTruthy();
    const card = screen.getByRole('dialog').textContent;
    expect(card).toMatch(/Connected.*Signed in.*Run found.*Instruments.*Order books/);
    // Words of the market, not the protocol's messages.
    expect(card).not.toMatch(/hello|welcome|runId|cashDecimals|definitionsEnd|subscribe|protocol/);
  });

  it('the starting card says when the run waits for a verification (XM8-21)', () => {
    const { market, orders, ms } = clients();
    ms.open();
    ms.emit(welcome('c91e'));
    const status = decodeStatus({
      phase: 'starting',
      runId: 'r2',
      sealed: false,
      waitingFor: 'verification',
      waitingOn: '7f3a0142-aaaa-bbbb-cccc-000000000000',
    });
    render(<StartingOverlay market={market} orders={orders} selected={null} status={status} />);
    expect(screen.getByText('The next run starts once run 7f3a·0142 is verified.')).toBeTruthy();
    cleanup();
    render(<StartingOverlay market={market} orders={orders} selected={null} />);
    expect(screen.queryByText(/The next run starts once/)).toBeNull();
  });

  it('joining a run that is on says connecting; a start says so, and keeps its title (QA N50)', () => {
    const { market, orders, ms } = clients();
    const at = (phase: string) => decodeStatus({ phase, runId: 'r2', sealed: false });
    const card = (status: ReturnType<typeof at> | null) => (
      <StartingOverlay market={market} orders={orders} selected={null} status={status} />
    );
    const { rerender } = render(card(null));
    expect(screen.getByRole('dialog', { name: 'Connecting to the run' })).toBeTruthy();
    expect(screen.queryByText(/start/)).toBeNull();
    rerender(card(at('live')));
    expect(screen.getByRole('dialog', { name: 'Connecting to the run' })).toBeTruthy();
    rerender(card(at('starting')));
    expect(screen.getByRole('dialog', { name: 'Next run is starting' })).toBeTruthy();
    // The bar is out of the part that scrolls, which the keyboard reaches (QA N93, N94).
    const steps = screen.getByRole('group', { name: 'start progress' });
    expect(steps.tabIndex).toBe(0);
    expect(steps.contains(screen.getByRole('progressbar', { name: 'steps done' }))).toBe(false);
    act(() => {
      ms.open();
      ms.emit(welcome('c91e'));
    });
    rerender(card(null));
    expect(screen.getByRole('dialog', { name: 'Next run is starting' })).toBeTruthy();
  });
});

describe('the header and the account menu', () => {
  it('the account chip opens a menu that logs out', () => {
    const { market, orders, os } = clients();
    os.open();
    os.emit(welcome());
    const onLogout = vi.fn();
    render(
      <TopBar
        market={market}
        orders={orders}
        selected={null}
        onSelect={() => undefined}
        phase="live"
        onLogout={onLogout}
      />,
    );
    fireEvent.click(screen.getByText('Acct 7'));
    fireEvent.click(screen.getByRole('menuitem', { name: 'Log out or change token' }));
    expect(onLogout).toHaveBeenCalledTimes(1);
  });

  it('picking an instrument with Enter returns the focus to the chooser, not to body', () => {
    const { market, orders, ms } = clients();
    ms.open();
    ms.emit(welcome());
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    const onSelect = vi.fn();
    render(
      <TopBar market={market} orders={orders} selected={null} onSelect={onSelect} phase="live" />,
    );
    const chooser = screen.getByRole('button', { name: /choose instrument/ });
    fireEvent.click(chooser);
    const search = screen.getByRole('combobox', { name: 'search instruments' });
    // A browser's Enter: keydown, then (unless prevented) the activation of
    // whatever has the focus by then, then keyup. jsdom does not activate,
    // so do what a browser would.
    const notPrevented = fireEvent.keyDown(search, { key: 'Enter' });
    expect(notPrevented).toBe(false);
    if (notPrevented) fireEvent.click(document.activeElement as HTMLElement);
    fireEvent.keyUp(document.activeElement as HTMLElement, { key: 'Enter' });
    expect(onSelect).toHaveBeenCalledWith(42);
    expect(screen.queryByRole('dialog', { name: 'instruments' })).toBeNull();
    expect(chooser.getAttribute('aria-expanded')).toBe('false');
    expect(document.activeElement).toBe(chooser);
  });

  it('Escape in the picker closes it, returns the focus, and does not reopen it', () => {
    const { market, orders, ms } = clients();
    ms.open();
    ms.emit(welcome());
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    render(
      <TopBar
        market={market}
        orders={orders}
        selected={null}
        onSelect={() => undefined}
        phase="live"
      />,
    );
    const chooser = screen.getByRole('button', { name: /choose instrument/ });
    fireEvent.click(chooser);
    const search = screen.getByRole('combobox', { name: 'search instruments' });
    const notPrevented = fireEvent.keyDown(search, { key: 'Escape' });
    expect(notPrevented).toBe(false);
    fireEvent.keyUp(document.activeElement as HTMLElement, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'instruments' })).toBeNull();
    expect(document.activeElement).toBe(chooser);
  });

  it('the header stats say Run change and Run volume, with the since connect note', () => {
    const { market, orders, ms } = clients();
    ms.open();
    ms.emit(welcome());
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    render(
      <TopBar
        market={market}
        orders={orders}
        selected={42}
        onSelect={() => undefined}
        phase="live"
      />,
    );
    expect(screen.getByText('Run change').textContent).toBe(
      'Run change (since this client connected)',
    );
    expect(screen.getByText('Run volume')).toBeTruthy();
  });
});

describe('the account tabs', () => {
  function account() {
    const c = clients();
    c.ms.open();
    c.ms.emit(welcome());
    c.ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    c.ms.emit(definition(43, 'XYZ-20270326', 'Future', 2));
    c.os.open();
    c.os.emit(welcome());
    c.orders.openSession('on');
    c.os.emit(sessionInfo('on'));
    c.os.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '1',
      t: '1',
      orders: [],
      positions: [
        { instrument: 42, lots: '150' },
        { instrument: 43, lots: '-20' },
      ],
      collateral: null,
      liquidation: null,
    });
    return c;
  }

  it('counts follow "This instrument", and Order history lists ended orders', () => {
    const { market, orders, os } = account();
    os.emit(report('orderAccepted', 1, { limit: '3000', reqRef: '1', reqSession: 3 }));
    os.emit(
      report('orderDone', 2, {
        terminal: 'cancelled',
        cancelReason: 'requested',
        status: 'cancelled',
      }),
    );
    render(<AccountTabs orders={orders} market={market.store} selected={43} />);
    expect(screen.getByRole('tab', { name: /^Positions/ }).textContent).toBe('Positions2');
    expect(screen.getByRole('tab', { name: /^Order history/ }).textContent).toBe('Order history1');
    fireEvent.click(screen.getByLabelText('This instrument'));
    expect(screen.getByRole('tab', { name: /^Positions/ }).textContent).toBe('Positions1');
    expect(screen.getByRole('tab', { name: /^Order history/ }).textContent).toBe('Order history0');
    fireEvent.click(screen.getByLabelText('This instrument'));
    fireEvent.click(screen.getByRole('tab', { name: /^Order history/ }));
    const row = screen.getByLabelText('order history').querySelector('tbody tr');
    expect(row?.textContent).toMatch(/XYZ-PERP.*1,500\.0.*cancelled · on request/);
  });

  it('compact: Expand then Collapse: the focus moves to the other button each time, never to body', () => {
    const { market, orders } = account();
    render(<AccountTabs orders={orders} market={market.store} selected={42} collapsible />);
    const expand = screen.getByRole('button', { name: /^Expand/ });
    expand.focus();
    // Enter on a focused button is its click.
    fireEvent.click(expand);
    const collapse = screen.getByRole('button', { name: /^Collapse/ });
    expect(document.activeElement).toBe(collapse);
    expect(collapse.getAttribute('aria-expanded')).toBe('true');
    fireEvent.click(collapse);
    const again = screen.getByRole('button', { name: /^Expand/ });
    expect(document.activeElement).toBe(again);
    expect(again.getAttribute('aria-expanded')).toBe('false');
  });

  it('compact: no aria-controls names the panel while it is collapsed (QA N47)', () => {
    const { market, orders } = account();
    const { container } = render(
      <AccountTabs orders={orders} market={market.store} selected={42} collapsible />,
    );
    const controls = () =>
      [...container.querySelectorAll('[aria-controls]')].map((e) =>
        e.getAttribute('aria-controls'),
      );
    expect(screen.getAllByRole('tab')).toHaveLength(6);
    expect(controls()).toEqual([]);
    fireEvent.click(screen.getByRole('button', { name: /^Expand/ }));
    const { id } = screen.getByRole('tabpanel');
    // The six tabs and Collapse.
    expect(controls()).toEqual([id, id, id, id, id, id, id]);
    fireEvent.click(screen.getByRole('button', { name: /^Collapse/ }));
    expect(controls()).toEqual([]);
  });

  it('compact, printed: the position rows show, not the summary line (XM8-23)', () => {
    const { market, orders } = account();
    vi.stubGlobal(
      'matchMedia',
      (q: string) =>
        ({
          matches: q === 'print',
          media: q,
          addEventListener: () => undefined,
          removeEventListener: () => undefined,
        }) as unknown as MediaQueryList,
    );
    try {
      render(<AccountTabs orders={orders} market={market.store} selected={42} collapsible />);
      expect(screen.queryByRole('button', { name: /^Expand/ })).toBeNull();
      const panel = screen.getByRole('tabpanel');
      expect(panel.textContent).toMatch(/XYZ-PERP/);
      expect(panel.textContent).toMatch(/XYZ-20270326/);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('compact, a print dialog (beforeprint): the rows show, and the summary comes back after (XM8-23)', () => {
    const { market, orders } = account();
    render(<AccountTabs orders={orders} market={market.store} selected={42} collapsible />);
    expect(screen.getByRole('button', { name: /^Expand/ })).toBeTruthy();
    act(() => {
      window.dispatchEvent(new Event('beforeprint'));
    });
    expect(screen.queryByRole('button', { name: /^Expand/ })).toBeNull();
    expect(screen.getByRole('tabpanel').textContent).toMatch(/XYZ-PERP/);
    act(() => {
      window.dispatchEvent(new Event('afterprint'));
    });
    expect(screen.getByRole('button', { name: /^Expand/ })).toBeTruthy();
  });

  it("through App: after the settlement notice's Dismiss the focus is on the Trade heading (XM8-23)", () => {
    window.localStorage.clear();
    const { market, orders, os } = account();
    os.emit({
      type: 'settled',
      seq: '90',
      t: '1',
      instrument: 42,
      lots: '100',
      price: '1010.00',
      cash: '1000000',
    });
    location.hash = '#i=42';
    render(<App market={market} orders={orders} />);
    const dismiss = screen.getByRole('button', { name: 'Dismiss' });
    dismiss.focus();
    fireEvent.click(dismiss);
    expect(screen.queryByRole('button', { name: 'Dismiss' })).toBeNull();
    expect(document.activeElement?.id).toBe('trade-title');
    expect(document.activeElement?.tagName).toBe('H1');
  });

  it('Close all asks in the app (never window.confirm) and sends one market IOC per position', () => {
    const { market, orders, os } = account();
    const confirm = vi.spyOn(window, 'confirm');
    render(<AccountTabs orders={orders} market={market.store} selected={42} />);
    const before = os.sent.length;
    fireEvent.click(screen.getByText('Close all'));
    const dialog = screen.getByRole('alertdialog');
    expect(dialog.textContent).toMatch(/Close 2 positions at market \(IOC\)\?/);
    expect(dialog.textContent).toMatch(/Sell 1\.50 XYZ-PERP/);
    expect(dialog.textContent).toMatch(/Buy 0\.20 XYZ-20270326/);
    expect(os.sent.length).toBe(before);
    fireEvent.click(within(dialog).getByText('Close all'));
    expect(confirm).not.toHaveBeenCalled();
    expect(os.sent.slice(before)).toMatchObject([
      { type: 'newOrder', instrument: 42, side: 'sell', ordType: 'market', qty: '150', tif: 'ioc' },
      { type: 'newOrder', instrument: 43, side: 'buy', ordType: 'market', qty: '20', tif: 'ioc' },
    ]);
    expect(screen.getByText('2 of 2 close orders sent')).toBeTruthy();
    confirm.mockRestore();
  });

  it('Keep cancels the confirm and sends nothing', () => {
    const { market, orders, os } = account();
    render(<AccountTabs orders={orders} market={market.store} selected={42} />);
    const before = os.sent.length;
    fireEvent.click(screen.getByText('Close all'));
    fireEvent.click(screen.getByText('Keep'));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(os.sent.length).toBe(before);
  });
});

describe('the quantity slider', () => {
  it('a mark sets a share of a size in whole lots, at least the minimum', () => {
    expect(quantityAt(instrument, 25)).toBe('2.50');
    expect(quantityAt(instrument, 0)).toBe('0.01');
    expect(quantityAt(instrument, 100)).toBe('10.00');
    expect(quantityAt(instrument, 50, 400n)).toBe('2.00');
    expect(quantityAt({ ...instrument, maxQty: 0n } as Instrument, 50)).toBeNull();
  });

  it('with no margin rule published, 100% is what the available collateral pays for at the ticket price', () => {
    // 10,000 USDC available; at 2000 a lot (0.01) costs 20 USDC: 500 lots.
    expect(affordableSize(instrument, exact(publishedFromWire('10000')), 4000n as Ticks)).toBe(
      500n,
    );
    // Capped at the max order size (1000 lots) at a low price.
    expect(affordableSize(instrument, exact(publishedFromWire('10000')), 2n as Ticks)).toBe(1000n);
    // Floored to the lot: 10,019.99 still buys 500.
    expect(affordableSize(instrument, exact(publishedFromWire('10019.99')), 4000n as Ticks)).toBe(
      500n,
    );
    expect(affordableSize(instrument, null, 4000n as Ticks)).toBeNull();
    expect(affordableSize(instrument, exact(publishedFromWire('10000')), null)).toBeNull();

    const { orders, os } = clients();
    os.open();
    os.emit(welcome());
    os.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '0',
      t: '1',
      orders: [],
      positions: [],
      collateral: {
        seq: '1',
        t: '1',
        cash: '10000000000',
        xyz: '0',
        equity: '10000000000',
        collateral: '10000000000',
        im: '0',
        mm: '0',
      },
      liquidation: null,
    });
    render(<TicketPanel orders={orders} instrument={instrument} />);
    const slider = () =>
      screen.getByLabelText<HTMLInputElement>('quantity, percent of the max size');
    // No price yet: nothing to scale against.
    expect(slider().matches(':disabled')).toBe(true);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '2000' } });
    expect(slider().matches(':disabled')).toBe(false);
    fireEvent.click(screen.getByText('50%'));
    expect(screen.getByLabelText<HTMLInputElement>('quantity').value).toBe('2.50');
    expect(slider().value).toBe('50');
  });
});

describe('book Depth tab', () => {
  it('switches between the ladder and the depth view', () => {
    const { market, ms } = clients();
    ms.open();
    ms.emit(welcome());
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    render(<OrderBook store={market.store} id={42} />);
    expect(screen.getByRole('tab', { name: 'Book' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.click(screen.getByRole('tab', { name: 'Depth' }));
    expect(screen.getByRole('tab', { name: 'Depth' }).getAttribute('aria-selected')).toBe('true');
    expect(screen.queryByRole('table')).toBeNull();
  });
});

describe('one Cache-Control header on assets', () => {
  it('the assets location sends Cache-Control once and no expires', () => {
    const conf = readFileSync(join(process.cwd(), '..', 'Docker', 'nginx.conf.template'), 'utf8');
    const assets = (/location \/assets\/ \{([^}]*)\}/.exec(conf)?.[1] ?? '').replace(/#.*$/gm, '');
    expect(assets.match(/Cache-Control/g)?.length).toBe(1);
    expect(assets).not.toMatch(/expires/);
    expect(assets).toMatch(/max-age=31536000, immutable/);
  });
});

/** A market client under `all` with XYZ-PERP (42, tick 0.5, lot 0.01) live and an empty book. */
function allScope() {
  const net = new FakeNet();
  const timers = new FakeTimers();
  const market = new MarketClient({ url: 'u', token: 't', socket: net.factory, timers });
  market.start();
  const ms = net.last();
  ms.open();
  ms.emit(welcome());
  market.watch('all');
  const sub = (ms.sent as { type: string; id: number }[]).find((m) => m.type === 'subscribe');
  ms.emit({ type: 'definitionsEnd', id: sub?.id ?? 0, defSeq: '0' });
  ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
  let seq = 0;
  const next = () => String((seq += 1));
  return { net, timers, market, ms, next };
}
const lvl = (side: string, price: number, qty: number) => ({
  side,
  price: String(price),
  qty: String(qty),
});

describe('narrow panels wrap instead of spilling', () => {
  const css = (f: string) => readFileSync(join(process.cwd(), 'src/ui', f), 'utf8');
  it('a Portfolio card label puts the Derived badge under it rather than past the card', () => {
    expect(css('Portfolio.module.css')).toMatch(/\.cardLabel \{[^}]*flex-wrap: wrap/);
  });
  it('the smile legend and tab row wrap under 1440; the strike window shrinks with its column', () => {
    const c = css('OptionsChain.module.css');
    const under = c.split('@media (width < 1440px) {')[1]?.split('\n}')[0] ?? '';
    expect(under).toMatch(/\.legend \{[^}]*flex-wrap: wrap/);
    expect(under).toMatch(/\.panelTabs \{[^}]*flex-wrap: wrap/);
    expect(c).toMatch(/\.windowPick \{[^}]*flex-wrap: wrap[^}]*max-width: 100%/);
  });
  it('an option at 1280 x 800: the chain takes what is left, the account keeps its tabs', () => {
    // jsdom has no layout: the rules that hold it (measured by the sweep).
    const c = css('App.module.css');
    const wide = c.split('@media (width >= 760px) and (height >= 640px) {')[1] ?? '';
    // The chart and the chain share what is left (neither takes it all);
    // the account has a height of its own.
    expect(wide).toMatch(/\.column:has\(> \.optionChain\) > \.chartPanel \{[^}]*flex: 1 1 0;/);
    expect(wide).toMatch(
      /\.column:has\(> \.optionChain\) > \.optionChain \{[^}]*flex: 1 1 0;[^}]*min-height: 150px;[^}]*overflow: hidden;/,
    );
    expect(wide).toMatch(
      /\.column:has\(> \.optionChain\) > \.accountPanel \{[^}]*flex: none;[^}]*height: clamp\(120px, 50vh - 330px, 240px\);/,
    );
    expect(c).toMatch(/\.column \{[^}]*position: relative;/);
    // The tabs wrapped only where three columns left the centre under 896
    // px (1281 to 1399); the three columns now start at 1564 with 896 px.
    expect(c).not.toMatch(/@media \(1280px < width < 1400px\)/);
    expect(css('ui.module.css')).toMatch(/\.tabs \{[^}]*flex: none;/);
  });
  it('the compact chain brings its ATM row into view inside its panel, never the page', () => {
    // jsdom has no layout: the boxes are given.
    const panel = document.createElement('div');
    panel.style.overflowY = 'auto';
    const wrap = document.createElement('div');
    wrap.innerHTML =
      '<table><thead><tr><th>Strike</th></tr></thead><tbody><tr data-atm="false"><td>1</td></tr><tr data-atm="true"><td>2</td></tr></tbody></table>';
    panel.append(wrap);
    document.body.append(panel);
    const box = (top: number, height: number) =>
      ({
        top,
        bottom: top + height,
        height,
        left: 0,
        right: 100,
        width: 100,
        x: 0,
        y: top,
        toJSON: () => ({}),
      }) as DOMRect;
    Object.defineProperty(panel, 'scrollHeight', { value: 600 });
    Object.defineProperty(panel, 'clientHeight', { value: 200 });
    panel.getBoundingClientRect = () => box(100, 200);
    const atmRow = wrap.querySelector<HTMLElement>('tr[data-atm="true"]');
    const head = wrap.querySelector('thead');
    if (!atmRow || !head) throw new Error('no rows');
    head.getBoundingClientRect = () => box(100, 20);
    atmRow.getBoundingClientRect = () => box(480, 24);
    const pageScroll = vi.spyOn(window, 'scrollTo').mockImplementation(() => undefined);
    scrollAtmIntoView(wrap);
    // 7 rows of 24 fit under the 20 px header: 3 above the ATM row, a
    // row's top just under the header (480 - 120 - 72).
    expect(panel.scrollTop).toBe(288);
    // Already whole in view: nothing moves.
    panel.scrollTop = 0;
    atmRow.getBoundingClientRect = () => box(150, 24);
    scrollAtmIntoView(wrap);
    expect(panel.scrollTop).toBe(0);
    // Under the header: brought back.
    atmRow.getBoundingClientRect = () => box(105, 24);
    panel.scrollTop = 100;
    scrollAtmIntoView(wrap);
    expect(panel.scrollTop).toBe(13);
    expect(pageScroll).not.toHaveBeenCalled();
    pageScroll.mockRestore();
    panel.remove();
  });
  it('the expanded chart covers the window under 760 px and locks the page', () => {
    const c = css('chart/CandleChart.module.css');
    expect(c).toMatch(/:root:has\(\.panel\[data-expanded='true'\]\) \{\s*overflow: hidden;/);
    expect(c).toMatch(
      /@media \(width < 760px\), screen and \(height < 640px\) \{\s*\.panel\[data-expanded='true'\] \{\s*inset: 0 0 0 32px;/,
    );
  });
  it('Portfolio cards: one line labels, two across under 600 px', () => {
    const c = css('Portfolio.module.css');
    expect(c).not.toMatch(/@container \(width < 150/);
    expect(c).not.toMatch(/@media \(width < 1700px\)/);
    expect(c).toMatch(
      /@media \(width < 600px\) \{\s*\.cards \{\s*grid-template-columns: repeat\(2, minmax\(0, 1fr\)\);/,
    );
  });
  it('the Portfolio tables scroll inside their panel (Cancel and Close reachable)', () => {
    const c = css('Portfolio.module.css');
    // At every width since QA 38 N12 (under 1440 px before): a table wider
    // than its panel at 1440 px was clipped under Close.
    expect(c).toMatch(
      /\*\/\n\.tableScroll,\s*\.mainColumn \.panel > section \{\s*max-height: 60vh;\s*overflow: auto;/,
    );
    expect(c).not.toMatch(/@media \(width < 1440px\)/);
    expect(readFileSync(join(process.cwd(), 'src/ui/Portfolio.tsx'), 'utf8')).toMatch(
      /role="tabpanel"\s*className=\{styles\.tableScroll\}/,
    );
  });
});

describe('the header below 1024 px', () => {
  it('drops the stream words and the wordmark, then the stats and the account name', () => {
    const css = readFileSync(join(process.cwd(), 'src/ui/App.module.css'), 'utf8');
    const under = (w: number) =>
      css
        .split(`@media (width < ${String(w)}px) {`)
        .slice(1)
        .map((b) => b.split('\n}')[0] ?? '')
        .join('\n');
    // From 1563 px down (the compact layout; 1280 px before QA 62) the marks
    // and words give way to the "2/2" count; the status regions (srOnly, not
    // aria-hidden) stay. The wordmark goes there too (QA 84; 1024 px before).
    const compact = css
      .split('@media (max-width: 1563px) {')
      .slice(1)
      .map((b) => b.split('\n}')[0] ?? '')
      .join('\n');
    expect(compact).toMatch(/\.wordmark \{\s*display: none/);
    expect(under(1024)).not.toMatch(/\.wordmark/);
    expect(compact).toMatch(/\.stream > \[aria-hidden='true'\] \{\s*display: none/);
    expect(under(1024)).not.toMatch(/\.stream[^{]*\{\s*display: none/);
    expect(under(640)).toMatch(
      /\.ticker,\s*\.selector > :nth-child\(2\),\s*\.accountName \{\s*display: none/,
    );
    // The last price never shrinks below itself: the ticker keeps its widest
    // item, and the symbol gives way with an ellipsis.
    expect(under(1024)).not.toMatch(/min-content|text-overflow/);
    expect(under(640)).toMatch(/text-overflow: ellipsis/);
    // Only the name goes: the icon and the chevron are spans too.
    expect(under(640)).not.toMatch(/\.account > span/);
  });
});

describe('the Depth tab', () => {
  const lv = (price: bigint, qty: bigint) => ({ price: price as Ticks, qty: qty as never });
  const s = scaleOf(publishedFromWire('0.5'), publishedFromWire('0.01'));

  it('the side toggles reach the chart: "show asks" draws the asks only', () => {
    const { market, ms, next } = allScope();
    ms.emit({
      type: 'bookDelta',
      ...released(2),
      instrument: 42,
      instSeq: next(),
      levels: [
        lvl('bid', 2000, 100),
        lvl('bid', 1990, 50),
        lvl('ask', 2004, 300),
        lvl('ask', 2010, 10),
      ],
    });
    render(<OrderBook store={market.store} id={42} />);
    fireEvent.click(screen.getByRole('tab', { name: 'Depth' }));
    // The Depth tab's chart has its own price axis; its head gives each
    // drawn side's visible total.
    const legend = () => screen.getByTestId('depth-legend').textContent;
    expect(legend()).toBe('Bids 1.50Asks 3.10');
    fireEvent.click(screen.getByRole('button', { name: 'show asks' }));
    // No bid in the chart.
    expect(legend()).toBe('Asks 3.10');
    fireEvent.click(screen.getByRole('button', { name: 'show bids' }));
    expect(legend()).toBe('Bids 1.50');
    expect(screen.queryByTestId('depth-price-range')).toBeNull();
  });

  it('the hover readout: the level under the cursor, its running total, exact', () => {
    const bids = [lv(2000n, 100n), lv(1990n, 150n)];
    const asks = [lv(2004n, 300n), lv(2010n, 310n)];
    // Bid side: at or above the price, the deepest such level.
    expect(depthAt(bids, asks, 999, s)).toEqual({ side: 'bid', level: bids[0] });
    expect(depthAt(bids, asks, 995, s)).toEqual({ side: 'bid', level: bids[1] });
    expect(depthAt(bids, asks, 990, s)).toEqual({ side: 'bid', level: bids[1] });
    expect(depthAt(bids, asks, 1000, s)).toEqual({ side: 'bid', level: bids[0] });
    expect(depthAt(bids, asks, 1000.9, s)).toEqual({ side: 'bid', level: bids[0] });
    // Ask side past the mid (1001).
    expect(depthAt(bids, asks, 1001.5, s)).toEqual({ side: 'ask', level: asks[0] });
    expect(depthAt(bids, asks, 1004, s)).toEqual({ side: 'ask', level: asks[0] });
    expect(depthAt(bids, asks, 1005, s)).toEqual({ side: 'ask', level: asks[1] });
    expect(depthAt([], asks, 900, s)).toEqual({ side: 'ask', level: asks[0] });
    expect(depthAt([], [], 1000, s)).toBeNull();
  });

  it('a size axis label is exact from a whole lot count', () => {
    expect(formatQuantity(lotCount(200), publishedFromWire('0.01'))).toBe('2.00');
    expect(() => lotCount(1.5)).toThrow();
  });
});

describe('the seal: errors after the welcome', () => {
  it('RunEnded:sealing after the welcome is the run sealing (gateway.md 13.8.2): shown, no login bounce, retried until a new run', () => {
    const { net, timers, market, orders, ms, os } = clients();
    ms.open();
    ms.emit(quiet('1bce0674-aaaa'));
    os.open();
    os.emit(quiet('1bce0674-aaaa'));
    act(() => {
      ms.emit({ type: 'error', reason: 'RunEnded:sealing' });
      os.emit({ type: 'error', reason: 'RunEnded:sealing' });
    });
    // Sealing, with the reason, and nothing final.
    expect(market.store.runEnded()).toBe(true);
    expect(orders.account.runEnded()).toBe(true);
    expect(market.fatal()).toBeNull();
    expect(orders.fatal()).toBeNull();
    expect(market.lastFault()).toBe('server error: RunEnded:sealing');
    expect(
      runPhase({
        welcomed: true,
        definitions: 'live',
        sealed: null,
        ended: market.store.runEnded(),
      }),
    ).toBe('sealing');
    render(<SealingModal market={market} orders={orders} selected={null} />);
    // The dialog says the run is over: the reason would only repeat it.
    expect(screen.getByRole('dialog').textContent).not.toMatch(/The gateway answered/);
    // The server closes; the client retries with backoff.
    act(() => {
      ms.drop();
    });
    expect(market.nextRetryAt()).not.toBeNull();
    const before = net.sockets.length;
    act(() => {
      timers.advance(60_000);
    });
    expect(net.sockets.length).toBeGreaterThan(before);
    // The same run again: still sealing. A new run id: the store resets.
    // Only the market socket was lost: the newest socket is its reconnect.
    const again = net.last();
    act(() => {
      again.open();
      again.emit(quiet('1bce0674-aaaa'));
    });
    expect(market.store.runEnded()).toBe(true);
    // The gateway restarts on the next run: a new connection, a new run id.
    act(() => {
      again.drop();
      timers.advance(60_000);
    });
    const next = net.last();
    act(() => {
      next.open();
      next.emit(quiet('e02bf5c6-bbbb'));
    });
    expect(market.store.runEnded()).toBe(false);
  });

  it('IngressFull:hub is backpressure, not a seal: retried, and live again once a subscribe is answered', () => {
    const { net, timers, market, ms } = clients();
    ms.open();
    ms.emit(quiet('run-a'));
    market.watch('definitions');
    act(() => {
      ms.emit({ type: 'error', reason: 'IngressFull:hub' });
    });
    expect(market.store.runEnded()).toBe(false);
    expect(market.lastFault()).toBe('server error: IngressFull:hub');
    act(() => {
      ms.drop();
      timers.advance(60_000);
    });
    const again = net.last();
    expect(again).not.toBe(ms);
    act(() => {
      again.open();
      again.emit(quiet('run-a'));
    });
    const sub = again.sent.find((m) => (m as { type: string }).type === 'subscribe') as
      { id: number } | undefined;
    expect(sub).toBeDefined();
    act(() => {
      again.emit({ type: 'subscribed', id: sub?.id ?? 0 });
    });
    expect(market.store.runEnded()).toBe(false);
    expect(market.lastFault()).toBeNull();
    expect(
      runPhase({
        welcomed: true,
        definitions: 'live',
        sealed: null,
        ended: market.store.runEnded(),
      }),
    ).not.toBe('sealing');
  });

  it('a subscribe refused with RunEnded marks the run ended', () => {
    const { market, ms } = clients();
    ms.open();
    ms.emit(quiet());
    market.watch('definitions');
    const sub = ms.sent.find((m) => (m as { type: string }).type === 'subscribe') as { id: number };
    act(() => {
      ms.emit({ type: 'error', id: sub.id, reason: 'RunEnded' });
    });
    expect(market.store.runEnded()).toBe(true);
  });

  it('any other error after the welcome with no id is kept for the UI (it was dropped)', () => {
    const { market, ms } = clients();
    ms.open();
    ms.emit(welcome());
    ms.emit({ type: 'error', reason: 'SlowConsumer' });
    expect(market.lastFault()).toBe('server error: SlowConsumer');
    expect(market.store.runEnded()).toBe(false);
  });
});

describe('numbers on screen', () => {
  it('groups thousands and rounds for display from the exact integers, never through a float', () => {
    expect(groupThousands('10100463.789757')).toBe('10,100,463.789757');
    expect(groupThousands('-1234')).toBe('-1,234');
    expect(groupThousands('999')).toBe('999');
    expect(showMoney(10100463789757n as Quanta, 6)).toBe('10,100,463.79');
    expect(showMoney(-1780148n as Quanta, 6)).toBe('-1.78');
    // Past 2^53, exact: a float would lose the last digits.
    expect(showMoney(123456789012345678901235n as Quanta, 6)).toBe('123,456,789,012,345,678.90');
    expect(showPrice(2004n as Ticks, publishedFromWire('0.5'))).toBe('1,002.00');
    expect(showPublished(publishedFromWire('1004.229519'), 2)).toBe('1,004.23');
  });

  it('the margin panel shows money at 2 decimals with the exact value as the title', () => {
    const { orders, os } = clients();
    os.open();
    os.emit(welcome());
    orders.openSession('on');
    os.emit(sessionInfo('on'));
    os.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '1',
      t: '1',
      orders: [],
      positions: [],
      collateral: {
        seq: '1',
        t: '1',
        cash: '9999995745235',
        xyz: '0',
        equity: '10100463789757',
        collateral: '10000000000000',
        im: '4180000000',
        mm: '2090000000',
      },
      liquidation: null,
    });
    render(<Collateral orders={orders} xyzQuantum={publishedFromWire('0.001')} />);
    const equity = screen.getByText('10,100,463.79');
    expect(equity.getAttribute('title')).toBe('10100463.789757');
    expect(screen.getByText('9,999,995.75 USDC')).toBeTruthy();
    expect(screen.getByText('IM 4,180.00 · MM 2,090.00')).toBeTruthy();
  });
});

describe('the Mark shortcut is on the tick grid', () => {
  it('rounds toward the passive side: down for a buy, up for a sell', () => {
    const tick = publishedFromWire('0.01');
    expect(snapToTick(publishedFromWire('1003.074695'), tick, false)).toBe(100307n);
    expect(snapToTick(publishedFromWire('1003.074695'), tick, true)).toBe(100308n);
    expect(snapToTick(publishedFromWire('1003.07'), tick, true)).toBe(100307n);
    expect(snapToTick(publishedFromWire('0.001'), tick, false)).toBeNull();
  });

  it('the ticket fills the snapped mark, and it can be sent', () => {
    const { market, ms, next } = allScope();
    ms.emit({
      type: 'mark',
      ...released(3),
      instrument: 42,
      instSeq: next(),
      eventT: '3',
      value: '1003.274695',
    });
    const { orders, os } = clients();
    os.open();
    os.emit(welcome());
    orders.openSession('on');
    os.emit(sessionInfo('on'));
    render(
      <TicketPanel
        orders={orders}
        instrument={market.store.instrument(42)}
        market={market.store}
      />,
    );
    // The ticket's own Mark (the Stop tab's trigger source is under it, hidden).
    const ticket = within(screen.getByRole('form', { name: 'order ticket' }));
    fireEvent.click(ticket.getByText('Mark'));
    expect(screen.getByLabelText<HTMLInputElement>('price').value).toBe('1003.0');
    fireEvent.click(screen.getByText('Sell / Short'));
    fireEvent.click(ticket.getByText('Mark'));
    expect(screen.getByLabelText<HTMLInputElement>('price').value).toBe('1003.5');
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.10' } });
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(os.sent.at(-1)).toMatchObject({ type: 'newOrder', price: '2007', qty: '10' });
  });
});

describe('an empty or invalid ticket cannot be sent', () => {
  it('says what is missing in plain words', () => {
    const i = instrument;
    expect(ticketProblem(i, 'limit', '', '')).toBe('Enter a quantity');
    expect(ticketProblem(i, 'limit', '', '1')).toBe('Enter a price');
    expect(ticketProblem(i, 'market', '', '1')).toBeNull();
    expect(ticketProblem(i, 'limit', '1000.25', '1')).toBe(
      'Price must be a multiple of the tick 0.5',
    );
    expect(ticketProblem(i, 'limit', '1000', '0.005')).toBe(
      'Quantity must be a multiple of the lot 0.01',
    );
    expect(ticketProblem(i, 'limit', '1000', '20')).toBe('Quantity must be between 0.01 and 10.00');
    expect(ticketProblem(i, 'limit', '1000.5', '1')).toBeNull();
  });

  it('Send is disabled on an empty ticket and nothing is sent', () => {
    const { orders, os } = clients();
    os.open();
    os.emit(welcome());
    orders.openSession('on');
    os.emit(sessionInfo('on'));
    render(<TicketPanel orders={orders} instrument={instrument} />);
    const send = screen.getByRole<HTMLButtonElement>('button', { name: SEND });
    expect(send.disabled).toBe(true);
    expect(send.title).toBe('Enter a quantity');
    const before = os.sent.length;
    fireEvent.submit(send.closest('form') as HTMLFormElement);
    expect(os.sent.length).toBe(before);
    expect(screen.getByRole('status').textContent).toBe('Enter a quantity');
  });
});

describe('the ladder', () => {
  it('the ladder is one Tab stop; the arrows move between the shown levels only', () => {
    const { market, ms, next } = allScope();
    ms.emit({
      type: 'bookDelta',
      ...released(2),
      instrument: 42,
      instSeq: next(),
      levels: [0, 1, 2, 3, 4, 5].map((n) => lvl('bid', 2000 - n, 100)),
    });
    // Layout by hand: each pane 0 to 60 px and clipping; a row is 20 px.
    const realStyle = window.getComputedStyle.bind(window);
    const style = vi
      .spyOn(window, 'getComputedStyle')
      .mockImplementation((e, p) =>
        e.tagName === 'DIV'
          ? ({ overflowY: 'hidden' } as unknown as CSSStyleDeclaration)
          : realStyle(e, p),
      );
    const rect = vi
      .spyOn(HTMLElement.prototype, 'getBoundingClientRect')
      .mockImplementation(function (this: HTMLElement) {
        const rows = this.closest('tbody')?.rows;
        const tr = this.closest('tr');
        const at = rows && tr ? [...rows].indexOf(tr) : -1;
        const top = at < 0 ? 0 : at * 20;
        const bottom = at < 0 ? 60 : top + 20;
        return { top, bottom, left: 0, right: 100, width: 100, height: bottom - top } as DOMRect;
      });
    try {
      const onPick = vi.fn();
      render(<Ladder store={market.store} id={42} show="bids" onPick={onPick} />);
      const picks = screen.getAllByRole('button', { name: /use this price/ });
      expect(picks).toHaveLength(6);
      // One Tab stop: the best bid; the clipped levels (rows 4 to 6) never.
      expect(picks.map((b) => b.tabIndex)).toEqual([0, -1, -1, -1, -1, -1]);
      picks[0]?.focus();
      fireEvent.keyDown(picks[0] as HTMLElement, { key: 'ArrowDown' });
      expect(document.activeElement).toBe(picks[1]);
      expect(picks.map((b) => b.tabIndex)).toEqual([-1, 0, -1, -1, -1, -1]);
      fireEvent.keyDown(picks[1] as HTMLElement, { key: 'End' });
      expect(document.activeElement).toBe(picks[2]);
      // Past the last shown level: it stays there, never on a hidden one.
      fireEvent.keyDown(picks[2] as HTMLElement, { key: 'ArrowDown' });
      expect(document.activeElement).toBe(picks[2]);
      fireEvent.keyDown(picks[2] as HTMLElement, { key: 'Enter' });
      fireEvent.click(picks[2] as HTMLElement);
      expect(onPick).toHaveBeenCalledTimes(1);
      fireEvent.keyDown(picks[2] as HTMLElement, { key: 'Home' });
      expect(document.activeElement).toBe(picks[0]);
    } finally {
      style.mockRestore();
      rect.mockRestore();
    }
  });

  it('the focus follows the book: to the nearest shown level when its level goes or is clipped', async () => {
    const { market, ms, next } = allScope();
    const delta = (levels: ReturnType<typeof lvl>[]) => {
      act(() => {
        ms.emit({ type: 'bookDelta', ...released(2), instrument: 42, instSeq: next(), levels });
      });
    };
    delta([0, 1, 2, 3, 4, 5].map((n) => lvl('bid', 2000 - n, 100)));
    const realStyle = window.getComputedStyle.bind(window);
    const style = vi
      .spyOn(window, 'getComputedStyle')
      .mockImplementation((e, p) =>
        e.tagName === 'DIV'
          ? ({ overflowY: 'hidden' } as unknown as CSSStyleDeclaration)
          : realStyle(e, p),
      );
    const rect = vi
      .spyOn(HTMLElement.prototype, 'getBoundingClientRect')
      .mockImplementation(function (this: HTMLElement) {
        const rows = this.closest('tbody')?.rows;
        const tr = this.closest('tr');
        const at = rows && tr ? [...rows].indexOf(tr) : -1;
        const top = at < 0 ? 0 : at * 20;
        const bottom = at < 0 ? 60 : top + 20;
        return { top, bottom, left: 0, right: 100, width: 100, height: bottom - top } as DOMRect;
      });
    const focused = () => (document.activeElement as HTMLElement | null)?.dataset.level;
    try {
      render(<Ladder store={market.store} id={42} show="bids" onPick={() => undefined} />);
      const level = (p: bigint) =>
        screen.getByRole('button', {
          name: `bid ${showPrice(p as Ticks, publishedFromWire('0.5'))}: use this price`,
        });
      level(1999n).focus();
      // The focused level leaves the book: the focus goes to a neighbour, not the page.
      delta([lvl('bid', 1999, 0)]);
      expect(focused()).toBe('bid 2000');
      fireEvent.keyDown(level(2000n), { key: 'ArrowDown' });
      expect(focused()).toBe('bid 1998');
      fireEvent.keyDown(level(1998n), { key: 'ArrowDown' });
      expect(focused()).toBe('bid 1997');
      // Two better bids push 1997 out of view: the focus moves to the nearest shown bid.
      delta([lvl('bid', 2001, 100), lvl('bid', 2002, 100)]);
      expect(focused()).toBe('bid 2000');
      // And the arrows start from there, never from the top.
      fireEvent.keyDown(level(2000n), { key: 'ArrowUp' });
      expect(focused()).toBe('bid 2001');
      // Focus taken elsewhere is never taken back.
      (document.activeElement as HTMLElement).blur();
      await Promise.resolve();
      delta([lvl('bid', 2001, 0)]);
      expect(document.activeElement).toBe(document.body);
    } finally {
      style.mockRestore();
      rect.mockRestore();
    }
  });

  it('bars against the largest visible level, a TOTAL column, units in the headers, own-order dots', () => {
    const { market, ms, next } = allScope();
    ms.emit({
      type: 'bookDelta',
      ...released(2),
      instrument: 42,
      instSeq: next(),
      levels: [lvl('bid', 2000, 1000), lvl('bid', 1999, 500), lvl('ask', 2001, 250)],
    });
    render(<Ladder store={market.store} id={42} own={{ bid: [1999n as Ticks], ask: [] }} />);
    // Each side's table carries the heads (the visible row is hidden from readers).
    const headers = screen.getAllByRole('columnheader').map((h) => h.textContent);
    expect(headers).toEqual([
      ...['Price USDC', 'Size XYZ', 'Total XYZ'],
      ...['Price USDC', 'Size XYZ', 'Total XYZ'],
    ]);
    const rows = screen.getByLabelText('depth ladder').querySelectorAll('tbody tr');
    const cells = [...rows].map((r) => [...r.querySelectorAll('td')].map((td) => td.textContent));
    expect(cells).toEqual([
      ['1,000.50', '2.50', '2.50'],
      ['1,000.00', '10.00', '10.00'],
      ['999.50', '5.00', '15.00'],
    ]);
    const width = [...rows].map((r) => (r as HTMLElement).style.getPropertyValue('--w'));
    // The largest level draws 70% (Ladder.tsx BAR_MAX_PERCENT), the others in proportion.
    expect(width).toEqual(['17%', '70%', '35%']);
    expect(rows[2]?.querySelector('[aria-label="your order"]')).not.toBeNull();
    expect(rows[1]?.querySelector('[aria-label="your order"]')).toBeNull();
    // A thin book (10 lots a side against maxQty 1000 lots) still shows bars.
    expect(width).not.toContain('0%');
  });
});

describe('the logo, the run id and the navigator', () => {
  it('the logo is inline and follows the theme (no fixed light X)', () => {
    const { market, orders } = clients();
    const { container } = render(
      <TopBar
        market={market}
        orders={orders}
        selected={null}
        onSelect={() => undefined}
        phase="live"
      />,
    );
    expect(container.querySelector('img')).toBeNull();
    const strokes = [...container.querySelectorAll('svg path')].map((p) =>
      p.getAttribute('stroke'),
    );
    expect(strokes).toContain('var(--text-primary)');
    expect(strokes).not.toContain('#F5F6F8');
  });

  it('a UUID run id is shown short, without the trailing hyphen', () => {
    expect(shortRunId('1bce0674-5f2a-4c1e-9d3b-000000000000')).toBe('1bce·0674');
    expect(shortRunId('7f3a0142')).toBe('7f3a·0142');
    expect(shortRunId('c91e')).toBe('c91e');
  });

  it('the instrument list filters by symbol and labels option expiries as dates', () => {
    const list = [
      { ...instrument, id: 1, symbol: 'XYZ-PERP', kind: 'Perpetual' },
      {
        ...instrument,
        id: 2,
        symbol: 'XYZ-20270326-1500-C',
        kind: 'Option',
        expiry: 1806048000000000000n,
      },
    ] as unknown as Instrument[];
    const header = navigatorRows(list).find(
      (r) => r.kind === 'header' && r.label.startsWith('Options'),
    );
    expect(header?.kind === 'header' && header.label).toBe('Options · 2027-03-26');
    const found = navigatorRows(list, 'perp').flatMap((r) =>
      r.kind === 'instrument' ? [r.instrument.symbol] : [],
    );
    expect(found).toEqual(['XYZ-PERP']);
  });
});

describe('positions after a close', () => {
  it('a flat position is not listed; the run rPnL line keeps what it realised', () => {
    const c = clients();
    c.ms.open();
    c.ms.emit(welcome());
    c.ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    c.os.open();
    c.os.emit(welcome());
    c.orders.openSession('on');
    c.os.emit(sessionInfo('on'));
    c.os.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '1',
      t: '1',
      orders: [],
      positions: [{ instrument: 42, lots: '0' }],
      collateral: null,
      liquidation: null,
    });
    render(<Positions orders={c.orders} market={c.market.store} />);
    expect(screen.getByText('No positions.')).toBeTruthy();
    expect(screen.getByText(/Realized this run/)).toBeTruthy();
  });
});

describe('reopen after a reconnect, never by itself', () => {
  it('the ticket and the banner offer "Reopen order session"; nothing is sent until clicked', () => {
    const { timers, net, market, orders, ms, os } = clients();
    ms.open();
    ms.emit(quiet());
    os.open();
    os.emit(quiet());
    orders.openSession('off');
    os.emit(sessionInfo('off'));
    act(() => {
      os.drop();
    });
    act(() => {
      timers.advance(60_000);
    });
    const again = net.last();
    act(() => {
      again.open();
      again.emit(quiet());
    });
    render(
      <>
        <ReconnectBanner market={market} orders={orders} />
        <TicketPanel orders={orders} instrument={instrument} />
      </>,
    );
    // The same run, live: a reconnect inside a run reopens nothing by itself.
    act(() => {
      orders.runLive('r');
    });
    expect(orders.resumePending()).toBe(false);
    expect(again.sent.some((m) => (m as { type: string }).type === 'openSession')).toBe(false);
    const buttons = screen.getAllByRole('button', { name: 'Reopen order session' });
    expect(buttons.length).toBe(2);
    fireEvent.click(buttons[0] as HTMLElement);
    expect(again.sent.at(-1)).toMatchObject({ type: 'openSession', cod: 'off' });
  });
});

/** A trading client with an open session (session 3) and XYZ-PERP (42) defined on the market side. */
function trading() {
  const c = clients();
  c.ms.open();
  c.ms.emit(quiet());
  c.ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
  c.os.open();
  c.os.emit(quiet());
  c.orders.openSession('on');
  c.os.emit(sessionInfo('on'));
  return c;
}
const lastReq = (os: { sent: unknown[] }) => (os.sent.at(-1) as { reqId: string }).reqId;

describe('the ticket hint groups its quantities', () => {
  it('max 1,000,000 with separators, as the other quantities', () => {
    const { orders } = trading();
    render(
      <TicketPanel
        orders={orders}
        instrument={{ ...instrument, lot: publishedFromWire('1'), maxQty: 1_000_000n as Lots }}
      />,
    );
    expect(screen.getByText(/max 1,000,000/)).toBeTruthy();
    expect(screen.queryByText(/max 1000000/)).toBeNull();
  });
});

describe('Close is a one-step flatten', () => {
  it('a market IOC for the full size, whatever type, price and TIF the ticket held', () => {
    const { orders, os } = trading();
    const { rerender } = render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1001.5' } });
    moreOptions();
    fireEvent.change(screen.getByLabelText('time in force'), { target: { value: 'ioc' } });
    fireEvent.click(screen.getByText('Sell / Short'));
    rerender(
      <TicketPanel
        orders={orders}
        instrument={instrument}
        prefill={{ n: 1, side: 'buy', qty: 100n as never, close: true }}
      />,
    );
    expect(screen.getByText('Market').getAttribute('aria-pressed')).toBe('true');
    expect(screen.getByLabelText<HTMLSelectElement>('time in force').value).toBe('ioc');
    expect(screen.getByLabelText<HTMLInputElement>('price').value).toBe('');
    const send = screen.getByRole<HTMLButtonElement>('button', { name: SEND });
    expect(send.textContent).toMatch(/^Buy 1\.00 XYZ-PERP at market/);
    fireEvent.click(send);
    expect(os.sent.at(-1)).toMatchObject({
      type: 'newOrder',
      side: 'buy',
      ordType: 'market',
      tif: 'ioc',
      qty: '100',
    });
  });
});

describe('the Close prefill is for that one order', () => {
  const closeThen = () => {
    const { orders, os } = trading();
    const { rerender } = render(<TicketPanel orders={orders} instrument={instrument} />);
    rerender(
      <TicketPanel
        orders={orders}
        instrument={instrument}
        prefill={{ n: 1, side: 'buy', qty: 100n as never, close: true }}
      />,
    );
    moreOptions();
    return { orders, os };
  };

  it('after the flatten is sent, a Limit order goes out with the earlier TIF (GTC)', () => {
    const { orders, os } = closeThen();
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(os.sent.at(-1)).toMatchObject({ ordType: 'market', tif: 'ioc' });
    // Back to the user's own ticket: Limit and GTC, as shown.
    expect(screen.getByText('Limit').getAttribute('aria-pressed')).toBe('true');
    expect(screen.getByLabelText<HTMLSelectElement>('time in force').value).toBe('gtc');
    // The flatten's answer is not the point here: let the ticket send again.
    act(() => {
      orders.dismiss(lastReq(os));
    });
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '990' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(os.sent.at(-1)).toMatchObject({ ordType: 'limit', tif: 'gtc' });
  });

  it('switching to Limit before sending the flatten shows and sends the earlier TIF', () => {
    const { os } = closeThen();
    fireEvent.click(screen.getByText('Limit'));
    expect(screen.getByLabelText<HTMLSelectElement>('time in force').value).toBe('gtc');
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '990' } });
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(os.sent.at(-1)).toMatchObject({ ordType: 'limit', tif: 'gtc' });
  });
});

describe('the ticket result through the seal and into a new run', () => {
  it('sealing: dimmed and labelled from the ended run; a new run: cleared', () => {
    const { net, timers, orders, os } = trading();
    const { rerender } = render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '990' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    act(() => {
      os.emit(
        report('orderAccepted', 1, {
          limit: '1980',
          reqRef: lastReq(os),
          reqSession: 3,
          orderId: '20',
          clOrdId: '1',
        }),
      );
    });
    const note = () => screen.queryByText(/Accepted \(ClOrdId 1/);
    expect(note()?.textContent).not.toMatch(/^From the ended run/);
    rerender(
      <TicketPanel
        orders={orders}
        instrument={instrument}
        phase="sealing"
        closed="Market closed · sealing"
      />,
    );
    expect(note()?.textContent).toMatch(/^From the ended run: Accepted/);
    // The next run's welcome on the orders stream: the old result goes.
    act(() => {
      orders.newRun('r2');
      timers.advance(0);
      const next = net.last();
      next.open();
      next.emit(quiet('r2'));
    });
    rerender(<TicketPanel orders={orders} instrument={instrument} />);
    expect(note()).toBeNull();
  });
});

describe('Order history shows the type and the average fill, never the collar as a price', () => {
  it('the average fill is exact, never rounded to a whole tick; fills grouped by order once', () => {
    const f = (orderId: bigint, price: bigint, qty: bigint) => ({
      orderId,
      price: price as Ticks,
      qty: qty as never,
    });
    const totals = fillTotals([f(9n, 2000n, 100n), f(9n, 2001n, 300n), f(8n, 1n, 1n)]);
    expect(totals.get(9n)).toEqual({ pq: 800300n, q: 400n });
    // (2000·100 + 2001·300) / 400 = 2000.75 ticks of 0.5 = 1000.375 (not 1000.5)
    const avg = averageFill(totals.get(9n), publishedFromWire('0.5'));
    expect(avg === null ? null : formatExact(avg)).toMatch(/^1000\.375(0*)$/);
    expect(averageFill(totals.get(7n), publishedFromWire('0.5'))).toBeNull();
  });

  it('an order of unknown type: its price is dimmed and marked "limit?", with the reason in the title', () => {
    const { market, orders, os } = trading();
    act(() => {
      os.emit(
        report('orderAccepted', 1, {
          limit: '2023',
          reqRef: '99',
          reqSession: 1,
          orderId: '31',
          clOrdId: '9',
        }),
      );
      os.emit(
        report('orderDone', 2, {
          orderId: '31',
          clOrdId: '9',
          terminal: 'cancelled',
          cancelReason: 'requested',
          status: 'cancelled',
          cumQty: '0',
          leaves: '0',
        }),
      );
    });
    render(<OrderHistory orders={orders} market={market.store} />);
    const cells = [
      ...(screen
        .getByLabelText('order history')
        .querySelector('tbody tr')
        ?.querySelectorAll('td') ?? []),
    ];
    expect(cells[3]?.textContent).toBe('—');
    expect(cells[4]?.textContent).toBe('1,011.50 limit?');
    expect(cells[4]?.getAttribute('title')).toMatch(/protection limit/);
  });

  it('a market buy: Type Market, Price "Market" with the protection limit in the title, Avg fill', () => {
    const { market, orders, os } = trading();
    const reqId = orders.newOrder({
      instrument: 42,
      side: 'buy',
      ordType: 'market',
      price: 0n as Ticks,
      qty: 100n as never,
      tif: 'ioc',
    });
    act(() => {
      // The server's collar: fill + 10.00.
      os.emit(
        report('orderAccepted', 1, {
          limit: '2023',
          reqRef: reqId,
          reqSession: 3,
          orderId: '30',
          clOrdId: '1',
        }),
      );
      os.emit(
        report('fill', 2, {
          orderId: '30',
          clOrdId: '1',
          tradeId: '7',
          liquidity: 'taker',
          price: '2003',
          qty: '100',
          cumQty: '100',
          leaves: '0',
          status: 'filled',
        }),
      );
      os.emit(
        report('orderDone', 3, {
          orderId: '30',
          clOrdId: '1',
          terminal: 'filled',
          cancelReason: null,
          status: 'filled',
          cumQty: '100',
          leaves: '0',
        }),
      );
    });
    render(<OrderHistory orders={orders} market={market.store} />);
    const cells = [
      ...(screen
        .getByLabelText('order history')
        .querySelector('tbody tr')
        ?.querySelectorAll('td') ?? []),
    ];
    const text = cells.map((c) => c.textContent);
    expect(text.slice(2, 6)).toEqual(['buy', 'Market', 'Market', '1,001.50']);
    expect(cells[5]?.getAttribute('title')).toMatch(/^1001\.5/);
    expect(cells[4]?.getAttribute('title')).toBe('Protection limit 1,011.50');
    expect(text.join(' ')).not.toContain('1,011.50');
  });
});

describe('the depth chart draws a side with a single level', () => {
  const s = scaleOf(publishedFromWire('0.5'), publishedFromWire('0.01'));
  const lv = (price: bigint, qty: bigint) => ({ price: price as Ticks, qty: qty as never });
  const drawn = (series: (number | null)[]) => series.filter((v) => v !== null).length;
  const ascending = (x: number[]) => x.every((v, k) => k === 0 || v > (x[k - 1] as number));

  it('one level per side: each side is a step out to the edge and in to the mid', () => {
    const [x, b, a] = depthData([lv(2000n, 100n)], [lv(2004n, 300n)], s);
    expect(x).toEqual([998, 1000, 1001, 1002, 1004]);
    expect(b).toEqual([1, 1, 1, null, null]);
    expect(a).toEqual([null, null, 3, 3, 3]);
  });

  it('one level against three, and one side alone: every side has two points or more', () => {
    const bids = [lv(2000n, 100n)];
    const asks = [lv(2002n, 100n), lv(2004n, 300n), lv(2006n, 600n)];
    const [x, b, a] = depthData(bids, asks, s);
    expect(ascending(x)).toBe(true);
    expect(drawn(b)).toBeGreaterThanOrEqual(2);
    expect(drawn(a)).toBe(5);
    const [x1, b1, a1] = depthData([], [lv(2004n, 300n)], s);
    expect(ascending(x1)).toBe(true);
    expect(drawn(b1)).toBe(0);
    expect(drawn(a1)).toBe(3);
    expect(depthData([], [], s)).toEqual([[], [], []]);
  });
});

describe('a spot sell is capped by the XYZ balance', () => {
  const spot = {
    ...instrument,
    symbol: 'XYZ-USDC',
    kind: 'Spot' as const,
    maxQty: 100000n as never,
  };
  it('Available is the XYZ balance; above it the ticket says so and Send is off', () => {
    const { orders, os } = trading();
    act(() => {
      os.emit({
        type: 'accountSnapshot',
        id: 1,
        seq: '1',
        t: '1',
        orders: [],
        positions: [],
        collateral: {
          seq: '1',
          t: '1',
          cash: '10000000000',
          xyz: '100000',
          equity: '10000000000',
          collateral: '10000000000',
          im: '0',
          mm: '0',
        },
        liquidation: null,
      });
    });
    render(<TicketPanel orders={orders} instrument={spot} />);
    // Under the submit, on the ticket (the Stop tab's copy is hidden under it).
    const ticket = within(screen.getByRole('form', { name: 'order ticket' }));
    expect(ticket.queryByText(/100\.000 XYZ$/)).toBeNull();
    fireEvent.click(screen.getByText('Sell / Short'));
    expect(ticket.getByText('Available 100.000 XYZ')).toBeTruthy();
    fireEvent.click(screen.getByText('Market'));
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '150' } });
    expect(screen.getByText('Quantity is above your balance of 100.000 XYZ')).toBeTruthy();
    expect(screen.getByRole<HTMLButtonElement>('button', { name: SEND }).disabled).toBe(true);
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '100' } });
    expect(screen.queryByText(/above your balance/)).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(os.sent.at(-1)).toMatchObject({ type: 'newOrder', side: 'sell', qty: '10000' });
  });
});

describe('ticket validation, per field', () => {
  const tp = (price: string, qty: string) => ticketProblems(instrument, 'limit', price, qty);
  it('a non number says so; a grouped number is read as the app writes it', () => {
    expect(tp('abc', '1')).toEqual({ price: 'Price is not a number', qty: null });
    expect(tp('1,002.5', '1')).toEqual({ price: null, qty: null });
    expect(tp('1,02.5', '1').price).toBe('Price is not a number');
    expect(tp('1002.5', '1e3').qty).toBe('Quantity is not a number');
    for (const t of ['.', '-.', '+-1', '+', '-', '1e3', '1,02'])
      expect(tp(t, '1').price, t).toBe('Price is not a number');
    // The Unicode minus reads as a minus: then the sign rule speaks.
    expect(tp('\u22121', '1').price).toBe('Price must be above 0');
    expect(tp('1', '\u22121').qty).toBe('Quantity must be at least one lot (0.01)');
    expect(tp('1002.5', '1,000').qty).toMatch(/^Quantity must be between/);
    expect(tp('1002.25', '0.005')).toEqual({
      price: 'Price must be a multiple of the tick 0.5',
      qty: 'Quantity must be a multiple of the lot 0.01',
    });
  });
  it('each invalid field is marked and described by its own message; Send shows no raw text', () => {
    const { orders } = trading();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    const price = screen.getByLabelText<HTMLInputElement>('price');
    const qty = screen.getByLabelText<HTMLInputElement>('quantity');
    fireEvent.change(price, { target: { value: 'abc' } });
    fireEvent.change(qty, { target: { value: '0.005' } });
    expect(price.getAttribute('aria-invalid')).toBe('true');
    expect(qty.getAttribute('aria-invalid')).toBe('true');
    const said = (e: HTMLElement) =>
      document.getElementById(e.getAttribute('aria-describedby') ?? '')?.textContent;
    expect(said(price)).toBe('Price is not a number');
    expect(said(qty)).toBe('Quantity must be a multiple of the lot 0.01');
    const send = screen.getByRole<HTMLButtonElement>('button', { name: SEND });
    expect(send.disabled).toBe(true);
    expect(send.textContent).not.toMatch(/abc|0\.005/);
    expect(send.getAttribute('aria-describedby')?.split(' ')).toHaveLength(2);
    fireEvent.change(price, { target: { value: '1,003.5' } });
    fireEvent.change(qty, { target: { value: '1,000' } });
    expect(price.getAttribute('aria-invalid')).toBe('false');
    expect(qty.getAttribute('aria-invalid')).toBe('true');
    fireEvent.change(qty, { target: { value: '2' } });
    expect(qty.getAttribute('aria-invalid')).toBe('false');
    expect(send.disabled).toBe(false);
    expect(send.textContent).toMatch(/^Buy 2(\.00)? XYZ-PERP @ 1,003\.50$/);
  });
});

describe('the Send label shows the price as the ladder does', () => {
  it("grouped and at the tick's decimals; nothing while off the grid or not a number", () => {
    expect(sendPrice('1003.2', publishedFromWire('0.01'))).toBe('1,003.20');
    expect(sendPrice(' 1003.5 ', publishedFromWire('0.5'))).toBe('1,003.50');
    expect(sendPrice('1,003.5', publishedFromWire('0.5'))).toBe('1,003.50');
    expect(sendPrice('1003.2', publishedFromWire('0.5'))).toBe('');
    expect(sendPrice('abc', publishedFromWire('0.5'))).toBe('');
    const { orders } = trading();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1003.5' } });
    expect(screen.getByRole('button', { name: SEND }).textContent).toMatch(/@ 1,003\.50$/);
  });
});

describe('second delta review edges', () => {
  it('the health marker sits at 0 only with no ratio; 0.8x stays at its place', () => {
    expect(markerLeft({ ratio: null, zone: 'liquidation' })).toBe('0');
    expect(markerLeft({ ratio: exact(publishedFromWire('0.8')), zone: 'liquidation' })).not.toBe(
      '0',
    );
  });

  it('the busy note names the cause per reason', () => {
    expect(busyCause('SessionLimit')).toMatch(/another session holds this account/);
    expect(busyCause('IngressFull:hub')).toBe('the gateway is busy');
    expect(busyCause('Timeout')).toBe('no answer within 15 s');
  });

  it('an option sell with no margin rule known has no max size (QA N40: it was the max order size)', () => {
    const opt = { ...instrument, kind: 'Option' as const, maxQty: 500n as never };
    expect(affordableSize(opt, exact(publishedFromWire('1')), 4000n as Ticks, 'sell')).toBeNull();
    expect(affordableSize(opt, exact(publishedFromWire('1')), 4000n as Ticks, 'buy')).toBe(0n);
  });

  it('a manual TIF change during a Close prefill is kept, not replaced by the saved one', () => {
    const { orders } = trading();
    const { rerender } = render(<TicketPanel orders={orders} instrument={instrument} />);
    rerender(
      <TicketPanel
        orders={orders}
        instrument={instrument}
        prefill={{ n: 1, side: 'buy', qty: 100n as never, close: true }}
      />,
    );
    moreOptions();
    fireEvent.change(screen.getByLabelText('time in force'), { target: { value: 'fok' } });
    fireEvent.click(screen.getByText('Limit'));
    expect(screen.getByLabelText<HTMLSelectElement>('time in force').value).toBe('fok');
  });
});

describe('the account tab bar keeps its actions in the panel', () => {
  it('the checkbox and the bulk action sit in their own unshrinking group; the tabs give way', () => {
    const css = readFileSync(join(process.cwd(), 'src', 'ui', 'Trading.module.css'), 'utf8');
    const rule = (name: string) => new RegExp(`\\.${name} \\{([^}]*)\\}`).exec(css)?.[1] ?? '';
    // QA 61: the tabs that do not fit leave the row (the "+N" menu), none scrolls.
    expect(rule('accountTabs')).toContain('overflow: hidden;');
    expect(rule('accountTabs')).toContain('min-width: 0;');
    expect(rule('accountActions')).toContain('flex: none;');
    expect(rule('accountActions')).toContain('white-space: nowrap;');
  });
});

describe('the #i= hash selects the instrument', () => {
  it('a hashchange (an edited link, Back or Forward) switches the screen', async () => {
    const { market, orders, ms } = clients();
    ms.open();
    ms.emit(quiet());
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    ms.emit(definition(43, 'XYZ-20270326', 'Future', 2));
    history.replaceState(null, '', '#i=42');
    render(<App market={market} orders={orders} />);
    const chooser = await screen.findByRole('button', { name: /choose instrument/ });
    expect(chooser.textContent).toMatch(/XYZ-PERP/);
    expect(chooser.textContent).toMatch(/^XYZ-PERP PERP, choose instrument/);
    act(() => {
      history.replaceState(null, '', '#i=43');
      window.dispatchEvent(new HashChangeEvent('hashchange'));
    });
    expect(screen.getByRole('button', { name: /choose instrument/ }).textContent).toMatch(
      /XYZ-20270326/,
    );
    // The picker's name carries the visible symbol (label in name).
    expect(
      screen.getByRole('button', { name: /^XYZ-20270326 FUT\s*, choose instrument/ }).textContent,
    ).toMatch(/XYZ-20270326/);
    act(() => {
      history.replaceState(null, '', '#i=42');
      window.dispatchEvent(new PopStateEvent('popstate'));
    });
    expect(screen.getByRole('button', { name: /choose instrument/ }).textContent).toMatch(
      /XYZ-PERP/,
    );
    history.replaceState(null, '', '#');
  });
});

describe('the clock before any runStatus', () => {
  it('shows a dash, then the real lag once runStatus arrives', () => {
    const { market, ms } = clients();
    ms.open();
    ms.emit(quiet());
    render(<Clock store={market.store} />);
    expect(screen.getByText('speed — lag —')).toBeTruthy();
    expect(screen.queryByText(/wall lag none/)).toBeNull();
    act(() => {
      ms.emit({ type: 'runStatus', k: '1', lagNs: '3000000', lateCount: '0', sealed: false });
    });
    expect(screen.getByTitle(/^Simulation speed against wall time/).textContent).toBe(
      'speed 1.00×  lag 3 ms',
    );
  });
});

describe('the ticket says what happened', () => {
  it('a rejection with its sub-reason; a fill as Filled; a late answer after Dismiss still shows', () => {
    const { orders, os } = trading();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    const order = (price: string) => {
      fireEvent.change(screen.getByLabelText('price'), { target: { value: price } });
      fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
      fireEvent.click(screen.getByRole('button', { name: SEND }));
      return lastReq(os);
    };
    // 1: no answer, dismissed after the wait.
    const first = order('1500');
    act(() => {
      orders.dismiss(first);
    });
    // 2: accepted, then filled at once.
    const second = order('1500.5');
    act(() => {
      os.emit(
        report('orderAccepted', 10, {
          limit: '3001',
          reqRef: second,
          reqSession: 3,
          orderId: '20',
          clOrdId: '2',
        }),
      );
      os.emit(
        report('fill', 11, {
          orderId: '20',
          clOrdId: '2',
          tradeId: '1',
          liquidity: 'taker',
          price: '3001',
          qty: '100',
          cumQty: '100',
          leaves: '0',
          status: 'filled',
        }),
      );
      os.emit(
        report('orderDone', 12, {
          orderId: '20',
          clOrdId: '2',
          terminal: 'filled',
          cancelReason: null,
          cumQty: '100',
          leaves: '0',
          status: 'filled',
        }),
      );
    });
    expect(screen.getByRole('status').textContent).toMatch(/^Filled 1\.00 @ 1,500\.50 \(ClOrdId 2/);
    // The first order's late rejection, with its text, reaches the ticket's
    // history: the status line's title (one line on screen, QA 59).
    act(() => {
      os.emit(
        report('orderRejected', 13, {
          reqRef: first,
          reqSession: 3,
          orderId: '0',
          clOrdId: '1',
          reason: 'BookRefused',
          subCode: 4,
          text: 'InsufficientLiquidity',
          status: 'rejected',
          leaves: '0',
        }),
      );
    });
    const line = screen.getByRole('status');
    expect(line.textContent).toMatch(/^Filled 1\.00 @ 1,500\.50 \(ClOrdId 2/);
    expect(line.getAttribute('title')).toMatch(
      /\nEarlier: Rejected: Not enough resting liquidity to fill it now; try a smaller size or a limit order that can rest · BookRefused \(InsufficientLiquidity\) \(ClOrdId 1, session 3\)/,
    );
  });

  it('a collateral rejection reads in plain words, with the code beside it', () => {
    const { orders, os } = trading();
    render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    const req = lastReq(os);
    act(() => {
      os.emit(
        report('orderRejected', 10, {
          reqRef: req,
          reqSession: 3,
          orderId: '0',
          clOrdId: '1',
          reason: 'InsufficientCollateral',
          subCode: 0,
          text: '',
          status: 'rejected',
          leaves: '0',
        }),
      );
    });
    expect(screen.getByRole('status').textContent).toMatch(
      /^Rejected: Not enough collateral for this order if fully filled; reduce the size or close positions · InsufficientCollateral \(ClOrdId 1, session 3\)$/,
    );
  });
});

describe('a short size is unsigned beside SHORT', () => {
  it('shows 0.20 with the SHORT badge, not -0.20', () => {
    const c = trading();
    c.os.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '1',
      t: '1',
      orders: [],
      positions: [{ instrument: 42, lots: '-20' }],
      collateral: null,
      liquidation: null,
    });
    render(<Positions orders={c.orders} market={c.market.store} />);
    const row = screen.getByText('XYZ-PERP').closest('tr');
    const cells = [...(row?.querySelectorAll('td') ?? [])].map((td) => td.textContent);
    expect(cells[1]).toMatch(/short/i);
    expect(cells[2]).toBe('0.20');
  });
});

describe('the last book and mark stay through a disconnect or the seal', () => {
  it('shown dimmed and stale, not blanked; a new run id clears them', () => {
    const { market, ms, next } = allScope();
    ms.emit({
      type: 'bookDelta',
      ...released(2),
      instrument: 42,
      instSeq: next(),
      levels: [lvl('bid', 2000, 100), lvl('ask', 2001, 100)],
    });
    ms.emit({
      type: 'mark',
      ...released(3),
      instrument: 42,
      instSeq: next(),
      eventT: '3',
      value: '1000.25',
    });
    render(<OrderBook store={market.store} id={42} />);
    act(() => {
      ms.emit({ type: 'error', reason: 'IngressFull:hub' });
      ms.drop();
    });
    expect(screen.queryByText(/No book yet/)).toBeNull();
    expect(screen.getAllByRole('row').length).toBeGreaterThan(1);
    expect(screen.getAllByText('1,000.50').length).toBeGreaterThan(0);
    expect(
      screen.getByLabelText('depth ladder').closest('[data-stale]')?.getAttribute('data-stale'),
    ).toBe('true');
    expect(market.store.mark(42)).toBe('1000.25');
    expect(market.store.book(42)).toBeUndefined(); // orders still see no live book
  });

  it('the book header holds the stale state as a compact badge: its words in the title', () => {
    const { market, ms, next } = allScope();
    ms.emit({
      type: 'bookDelta',
      ...released(2),
      instrument: 42,
      instSeq: next(),
      levels: [lvl('bid', 2000, 100), lvl('ask', 2001, 100)],
    });
    render(<OrderBook store={market.store} id={42} />);
    act(() => {
      ms.drop();
    });
    const panel = screen.getByRole('region', { name: 'order book' });
    const badge = within(panel).getByText(/^Stale/).parentElement;
    expect(badge?.getAttribute('title')).toMatch(
      /^Stale.*: market data stopped, values are frozen$/,
    );
    // In the panel header the badge is a dot (its text visually hidden).
    expect(badge?.className).toMatch(/staleCompact/);
    expect(within(panel).getByRole('button', { name: 'show asks' })).toBeTruthy();
    expect(within(panel).getByLabelText('grouping')).toBeTruthy();
  });
});

describe('a closed market disables the whole ticket', () => {
  it('fields, side, type, TIF and the shortcuts are disabled, not only Send', () => {
    const { orders } = trading();
    const { market } = allScope();
    render(
      <TicketPanel
        orders={orders}
        instrument={instrument}
        market={market.store}
        closed="Market closed · sealing"
      />,
    );
    moreOptions();
    for (const name of ['price', 'quantity', 'time in force']) {
      expect(screen.getByLabelText<HTMLInputElement>(name).matches(':disabled'), name).toBe(true);
    }
    const ticket = within(screen.getByRole('form', { name: 'order ticket' }));
    for (const text of ['Buy / Long', 'Sell / Short', 'Limit', 'Market', 'Stop', 'Mark', '25%']) {
      expect(ticket.getByText(text).closest('button')?.matches(':disabled'), text).toBe(true);
    }
    expect(
      screen
        .getByLabelText<HTMLInputElement>('quantity, percent of the max size')
        .matches(':disabled'),
    ).toBe(true);
  });
});

/** A trading pair of clients with XYZ-PERP (42) at tick 0.1 and its book live, and an open session. */
function live(extra: object = {}) {
  const c = trading();
  c.ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 2, { tick: '0.1', ...extra }));
  c.market.watchInstrument(42);
  c.ms.emit({
    type: 'bookSnapshot',
    ...released(3),
    instrument: 42,
    instSeq: '1',
    part: 0,
    lastPart: true,
    levels: [lvl('bid', 10000, 100), lvl('ask', 10010, 50), lvl('ask', 10020, 100)],
  });
  c.ms.emit({
    type: 'mark',
    ...released(4),
    instrument: 42,
    instSeq: '2',
    eventT: '4',
    value: '1000.4567',
  });
  return c;
}

describe('review: the sealing tiles', () => {
  it('a positive rPnL shows one +, and every tile has its exact value as the title', () => {
    const { market, orders, ms, os } = clients();
    ms.open();
    ms.emit(welcome('7f3a'));
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    ms.emit({ type: 'runEnded', ...released(5) });
    os.open();
    os.emit(welcome('7f3a'));
    os.emit(report('fill', 1, { tradeId: '1', liquidity: 'maker', price: '3000', qty: '200' }));
    os.emit(
      report('fill', 2, {
        tradeId: '2',
        side: 'sell',
        liquidity: 'maker',
        price: '3010',
        qty: '200',
      }),
    );
    orders.account.setReplaying(false); // the replay completed
    render(<SealingModal market={market} orders={orders} selected={42} />);
    const tile = screen.getByText('rPnL').nextSibling;
    expect(tile?.textContent).toBe('+10.00');
    expect((tile?.firstChild as HTMLElement).title).toBe('10.000');
  });
});

describe('review: a stale book never fills the ticket', () => {
  it('a click on a stale ladder picks no price; Last and Mark wait for a live stream', () => {
    const { market, orders, ms } = live();
    ms.emit({
      type: 'trade',
      ...released(5),
      instrument: 42,
      instSeq: '3',
      eventT: '5',
      tradeId: '1',
      price: '10005',
      qty: '1',
      takerSide: 'bid',
    });
    const onPick = vi.fn();
    render(
      <>
        <OrderBook store={market.store} id={42} onPick={onPick} />
        <TicketPanel
          orders={orders}
          instrument={market.store.instrument(42) as Instrument}
          market={market.store}
        />
      </>,
    );
    expect(screen.getByTitle('Last 1,000.50').matches(':disabled')).toBe(false);
    act(() => {
      ms.drop();
    });
    fireEvent.click(screen.getAllByText('1,000.00')[0] as HTMLElement);
    expect(onPick).not.toHaveBeenCalled();
    const shortcuts = within(screen.getByRole('group', { name: 'price shortcuts' }));
    expect(shortcuts.getByText('Last').closest('button')?.matches(':disabled')).toBe(true);
    expect(shortcuts.getByText('Mark').closest('button')?.matches(':disabled')).toBe(true);
    // The stepper has no live price to start from: it starts from zero, not
    // from the held mid (1,000.5).
    fireEvent.click(screen.getByLabelText('price up'));
    expect(screen.getByLabelText<HTMLInputElement>('price').value).toBe('0.1');
  });
});

describe('review: the fills CSV', () => {
  it('quotes per RFC 4180 and defuses spreadsheet formulas', () => {
    expect(csvField('XYZ-PERP')).toBe('XYZ-PERP');
    expect(csvField('a,b')).toBe('"a,b"');
    expect(csvField('say "hi"')).toBe('"say ""hi"""');
    expect(csvField('=HYPERLINK("x")')).toBe(`"'=HYPERLINK(""x"")"`);
    expect(csvField('+1')).toBe("'+1");
    expect(csvField('-1')).toBe('-1');
    expect(csvField('-0.001234')).toBe('-0.001234');
    expect(csvField('-1+2')).toBe("'-1+2");
    expect(csvField('-A1')).toBe("'-A1");
    expect(csvField('@sum')).toBe("'@sum");
    expect(csvField('\tx')).toBe("'\tx");
  });
});

describe('review: the connecting card', () => {
  it('shows the last refusal, the attempt and the next try', () => {
    render(
      <TokenGate
        onToken={() => undefined}
        error={null}
        connecting
        handshake="hello"
        fault="refused before welcome: SessionLimit"
        attempt={3}
        retryAt={Date.now() + 4_000}
      />,
    );
    expect(screen.getByLabelText('retrying').textContent).toMatch(
      /^Retrying in [34] s · attempt 3The gateway gave the reason SessionLimit\.$/,
    );
  });

  it.each([
    ['refused before welcome: RunEnded:sealing', ''],
    ['no welcome', 'The gateway did not answer.'],
    ['gateway token not renewed', 'The connection failed: gateway token not renewed.'],
  ])('the cause of a retry: %s', (fault, cause) => {
    render(
      <TokenGate onToken={() => undefined} error={null} connecting fault={fault} attempt={2} />,
    );
    expect(screen.getByLabelText('retrying').textContent).toBe(`Retrying · attempt 2${cause}`);
    // Announced without the countdown.
    const said = `Retrying, attempt 2.${cause === '' ? '' : ` ${cause}`}`;
    expect(screen.getByText(said, { selector: '[role="status"]' })).toBeTruthy();
  });
});

describe('review: the overlays are modal', () => {
  it('sealing: the dialog has the focus and the app behind it is inert, the top bar is not', () => {
    const { market, orders, ms, os } = clients();
    ms.open();
    ms.emit(welcome('7f3a'));
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    os.open();
    os.emit(welcome('7f3a'));
    render(<App market={market} orders={orders} />);
    act(() => {
      ms.emit({ type: 'runEnded', ...released(5) });
    });
    const dialog = screen.getByRole('dialog');
    expect(document.activeElement).toBe(dialog);
    const body = document.querySelector('[inert]');
    expect(body).not.toBeNull();
    expect(body?.contains(screen.getByLabelText('positions'))).toBe(true);
    expect(body?.contains(screen.getByRole('banner'))).toBe(false);
    // The ticket is inert: no link offers to go there.
    expect(screen.queryByText('Skip to order ticket')).toBeNull();
    // The answers are out of the part that scrolls: in view on a low screen (QA N92).
    const summary = within(dialog).getByRole('group', { name: 'run summary' });
    expect(summary.contains(within(dialog).getByRole('button', { name: /notify me/i }))).toBe(
      false,
    );
  });
});

describe('the focus after the Starting overlay', () => {
  it('goes back to the top: the next Tab is the skip link, not the rail', async () => {
    const user = userEvent.setup();
    const { market, orders, ms, os } = clients();
    ms.open();
    ms.emit(welcome('7f3a'));
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    os.open();
    os.emit(welcome('7f3a'));
    history.replaceState(null, '', '#i=42');
    render(<App market={market} orders={orders} />);
    // The definitions are syncing: the Starting overlay has the focus.
    expect(screen.getByRole('dialog').contains(document.activeElement)).toBe(true);
    const subs = (ms.sent as { type: string; id: number; scope: string }[]).filter(
      (m) => m.type === 'subscribe' && m.scope === 'definitions',
    );
    act(() => {
      ms.emit({ type: 'definitionsEnd', id: subs.at(-1)?.id ?? 0, defSeq: '0' });
    });
    expect(screen.queryByRole('dialog')).toBeNull();
    // Nothing had the focus before it: the start is reset to the top of the app.
    expect(document.activeElement).toBe(document.body);
    // The root was focusable only for the reset.
    expect(document.querySelector('[data-focus-root]')?.hasAttribute('tabindex')).toBe(false);
    await user.tab();
    expect(document.activeElement?.textContent).toBe('Skip to order ticket');
  });

  it('Starting then Sealing: the second modal keeps the focus it took', () => {
    const { market, orders, ms, os } = clients();
    ms.open();
    ms.emit(welcome('7f3a'));
    os.open();
    os.emit(welcome('7f3a'));
    render(<App market={market} orders={orders} />);
    act(() => {
      ms.emit({ type: 'runEnded', ...released(5) });
    });
    expect(document.activeElement).toBe(screen.getByRole('dialog'));
  });
});

describe('review: the Connect intent', () => {
  it('a loss before the welcome drops it: the reconnect opens no session by itself', () => {
    const { net, timers, orders, os } = clients();
    orders.openSessionOnWelcome('on');
    os.open();
    act(() => {
      os.drop();
      timers.advance(60_000);
    });
    const again = net.sockets.filter((x) => x !== os).at(-1);
    act(() => {
      again?.open();
      again?.emit(quiet());
    });
    expect(again?.sent.some((m) => (m as { type: string }).type === 'openSession')).toBe(false);
  });

  it('Reopen only after a session really opened: a refused first open is not one', () => {
    const { net, timers, orders, os } = clients();
    os.open();
    os.emit(quiet());
    orders.openSession('on');
    const id = (os.sent.at(-1) as { id: number }).id;
    os.emit({ type: 'error', id, reason: 'NotAuthorized' });
    expect(orders.hadSession()).toBe(false);
    timers.advance(0);
    const again = net.last();
    again.open();
    again.emit(quiet());
    orders.openSession('on');
    again.emit(sessionInfo('on'));
    expect(orders.hadSession()).toBe(true);
  });
});

describe('review: Close all and the average entry', () => {
  it('Close all closes a size under the minimum whole (the dust close, XM8-18), and leaves spot', () => {
    const { market, ms } = allScope();
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 2, { minQty: '5' }));
    ms.emit(definition(44, 'XYZ-USDC', 'Spot', 3));
    const plan = closeAllPlan(
      [
        { instrument: 42, lots: 3n },
        { instrument: 44, lots: 100n },
      ] as never,
      market.store,
    );
    expect(plan.tickets).toEqual([
      {
        instrument: 42,
        side: 'sell',
        ordType: 'market',
        price: 0n,
        qty: 3n,
        tif: 'ioc',
        close: true,
      },
    ]);
    expect(plan.skipped).toEqual([]);
  });

  it('the average entry is rounded once, at the display scale: 1505.0496 shows 1,505.05', () => {
    const { market, orders, ms, os } = clients();
    ms.open();
    ms.emit(quiet());
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1, { tick: '0.1' }));
    os.open();
    os.emit(quiet());
    os.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '0',
      t: '1',
      orders: [],
      positions: [{ instrument: 42, lots: '1000' }],
      collateral: null,
      liquidation: null,
    });
    os.emit(report('fill', 1, { tradeId: '1', liquidity: 'maker', price: '15050', qty: '504' }));
    os.emit(report('fill', 2, { tradeId: '2', liquidity: 'maker', price: '15051', qty: '496' }));
    render(<Positions orders={orders} market={market.store} />);
    const cell = screen.getByText('1,505.05');
    expect(cell.title).toBe('1505.0496');
  });
});

describe('review: the held book, the ticket fieldset and the menus', () => {
  it('a gap keeps the last book, stale, until the new snapshot', () => {
    const { market, ms, next } = allScope();
    ms.emit({
      type: 'bookDelta',
      ...released(2),
      instrument: 42,
      instSeq: next(),
      levels: [lvl('bid', 2000, 100)],
    });
    ms.emit({
      type: 'bookDelta',
      ...released(3),
      instrument: 42,
      instSeq: '9',
      levels: [lvl('bid', 2000, 90)],
    });
    expect(market.store.book(42)).toBeUndefined();
    expect(market.store.heldBook(42)?.bids.at(0)?.qty).toBe(100n);
    expect(market.store.bookStale(42)).toBe(true);
  });

  it('a closed market leaves the Dismiss of the pending order usable', () => {
    const { orders, os, timers } = trading();
    const { rerender } = render(<TicketPanel orders={orders} instrument={instrument} />);
    fireEvent.change(screen.getByLabelText('price'), { target: { value: '1500' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    expect(os.sent.at(-1)).toMatchObject({ type: 'newOrder' });
    act(() => {
      timers.advance(11_000);
    });
    rerender(
      <TicketPanel orders={orders} instrument={instrument} closed="Market closed · sealing" />,
    );
    expect(screen.getByText('Dismiss').matches(':disabled')).toBe(false);
  });

  it('a menu moves with the arrows and closes on Tab out', () => {
    render(
      <>
        <Dropdown label="Type" title="chart type">
          {() => (
            <>
              <button type="button" role="menuitemradio" aria-checked>
                Candles
              </button>
              <button type="button" role="menuitemradio" aria-checked={false}>
                Line
              </button>
            </>
          )}
        </Dropdown>
        <button type="button">after</button>
      </>,
    );
    fireEvent.click(screen.getByLabelText('chart type'));
    expect(document.activeElement?.textContent).toBe('Candles');
    fireEvent.keyDown(document.activeElement as Element, { key: 'ArrowDown' });
    expect(document.activeElement?.textContent).toBe('Line');
    fireEvent.keyDown(document.activeElement as Element, { key: 'ArrowDown' });
    expect(document.activeElement?.textContent).toBe('Candles');
    fireEvent.keyDown(document.activeElement as Element, { key: 'End' });
    expect(document.activeElement?.textContent).toBe('Line');
    fireEvent.focusOut(document.activeElement as Element, {
      relatedTarget: screen.getByText('after'),
    });
    expect(screen.queryByRole('menu')).toBeNull();
  });

  it('the header Mark title is the text on screen, not the published digits', () => {
    const { market, orders } = live();
    render(
      <TopBar
        market={market}
        orders={orders}
        selected={42}
        onSelect={() => undefined}
        phase="live"
      />,
    );
    expect(screen.getByTitle('Mark 1,000.46')).toBeTruthy();
    expect(screen.queryByTitle('Mark 1000.4567')).toBeNull();
  });
});

describe('the Modify editor is keyboard first', () => {
  it('focus moves in; Enter saves; Escape keeps; focus goes back to Modify', () => {
    const { market, orders, os } = live();
    os.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '0',
      t: '1',
      orders: [
        {
          orderId: '9',
          clOrdId: '1',
          session: 3,
          instrument: 42,
          side: 'buy',
          price: '10000',
          leaves: '100',
          cumQty: '0',
          status: 'new',
        },
      ],
      positions: [],
      collateral: null,
      liquidation: null,
    });
    render(<OpenOrders orders={orders} market={market.store} />);
    fireEvent.click(screen.getByLabelText('modify 9'));
    const price = screen.getByLabelText<HTMLInputElement>('new price 9');
    expect(document.activeElement).toBe(price);
    fireEvent.keyDown(price, { key: 'Escape' });
    expect(screen.queryByLabelText('new price 9')).toBeNull();
    expect(document.activeElement).toBe(screen.getByLabelText('modify 9'));
    fireEvent.click(screen.getByLabelText('modify 9'));
    const again = screen.getByLabelText<HTMLInputElement>('new price 9');
    fireEvent.change(again, { target: { value: '1000.5' } });
    fireEvent.keyDown(again, { key: 'Enter' });
    expect(os.sent.at(-1)).toMatchObject({ type: 'replaceOrder', orderId: '9', price: '10005' });
    // Modify is disabled while the replace is pending; focus waits for it.
    const req = os.sent.at(-1) as { reqId: string };
    act(() => {
      os.emit(
        report('orderReplaced', 2, {
          reqRef: req.reqId,
          reqSession: 3,
          price: '10005',
          qty: '100',
          leaves: '100',
        }),
      );
    });
    expect(document.activeElement).toBe(screen.getByLabelText('modify 9'));
  });
});

describe('a market order shows an estimated notional', () => {
  it('walked through the live asks for a buy; what the book holds when thin (QA 81); "—" when stale', () => {
    const { market, orders, ms } = live();
    render(
      <TicketPanel
        orders={orders}
        instrument={market.store.instrument(42) as Instrument}
        market={market.store}
      />,
    );
    fireEvent.click(screen.getByText('Market'));
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
    const value = () => screen.getByText('Notional (est.)').nextSibling?.textContent;
    // 0.5 at 1,001.0 and 0.5 at 1,002.0.
    expect(value()).toBe('1,001.50 USDC');
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '2' } });
    // The asks hold 1.5: their notional, and how much of the 2 they fill.
    expect(value()).toMatch(
      /^1,502\.50 USDC {2}1\.50 of 2\.00\. The book's asks hold 1\.50 of 2\.00/,
    );
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '1' } });
    act(() => {
      ms.drop();
    });
    expect(value()).toBe('—');
  });
});

describe('spot is a balance, not a position', () => {
  it('a spot holding is not listed under Positions', () => {
    const c = trading();
    c.ms.emit(definition(44, 'XYZ-USDC', 'Spot', 2));
    c.os.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '1',
      t: '1',
      orders: [],
      positions: [
        { instrument: 44, lots: '1' },
        { instrument: 42, lots: '20' },
      ],
      collateral: null,
      liquidation: null,
    });
    render(<Positions orders={c.orders} market={c.market.store} />);
    expect(screen.queryByText('XYZ-USDC')).toBeNull();
    expect(screen.getByText('XYZ-PERP')).toBeTruthy();
  });
});

describe('instruments off screen keep their data', () => {
  it('the instrument of a position stays watched with its mark when another is shown', () => {
    const c = trading();
    c.ms.emit(definition(43, 'XYZ-20270326', 'Future', 2));
    c.os.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '1',
      t: '1',
      orders: [],
      positions: [{ instrument: 42, lots: '100' }],
      collateral: null,
      liquidation: null,
    });
    history.replaceState(null, '', '#i=43');
    render(<App market={c.market} orders={c.orders} />);
    const subs = c.ms.sent.filter((m) => (m as { scope?: string }).scope === 'instruments') as {
      instruments: number[];
    }[];
    expect(subs.flatMap((m) => m.instruments)).toEqual(expect.arrayContaining([42, 43]));
    act(() => {
      c.ms.emit({
        type: 'bookSnapshot',
        ...released(3),
        instrument: 42,
        instSeq: '1',
        part: 0,
        lastPart: true,
        levels: [],
      });
      c.ms.emit({
        type: 'mark',
        ...released(4),
        instrument: 42,
        instSeq: '2',
        eventT: '4',
        value: '1000',
      });
    });
    expect(screen.getByLabelText('positions').textContent).toMatch(/1,000\.0/);
    history.replaceState(null, '', '#');
  });

  it('switching away and back keeps the tape and candles; past the last few it is dropped', () => {
    const c = trading();
    const m = c.market;
    m.watchInstrument(42);
    c.ms.emit({
      type: 'bookSnapshot',
      ...released(3),
      instrument: 42,
      instSeq: '1',
      part: 0,
      lastPart: true,
      levels: [],
    });
    c.ms.emit({
      type: 'trade',
      ...released(5),
      instrument: 42,
      instSeq: '2',
      eventT: '5',
      tradeId: '1',
      price: '3000',
      qty: '1',
      takerSide: 'bid',
    });
    m.unwatchInstrument(42);
    expect(c.ms.sent.some((x) => (x as { type: string }).type === 'unsubscribe')).toBe(false);
    m.watchInstrument(42);
    expect(m.store.trades(42).length).toBe(1);
    m.unwatchInstrument(42);
    for (let k = 0; k < KEPT_UNWATCHED; k++) {
      m.watchInstrument(100 + k);
      m.unwatchInstrument(100 + k);
    }
    expect(c.ms.sent.at(-1)).toMatchObject({ type: 'unsubscribe', instruments: [42] });
    expect(m.store.trades(42).length).toBe(0);
  });
});

describe('indicators say how many bars they need', () => {
  it('"needs 20 bars (3)" until a value exists', () => {
    expect(studyText(undefined, 1, 20, 2)).toBe('needs 20 bars (3)');
    expect(studyText(1001.25, 1, 20, 30)).toBe('1,001.3');
    expect(studyText(null, 1, 20, 30)).toBe('—');
  });
});

describe('the indicator panes have readable heights', () => {
  it('110 px per oscillator, the price pane the rest, never under 240 while the room has it (QA 60)', () => {
    // 28 px of time axis are not a pane.
    expect(paneHeights(588, 2)).toEqual([340, 110, 110]);
    expect(paneHeights(588, 0)).toEqual([560]);
    // A short window: the price pane keeps 240, the oscillators share the rest.
    expect(paneHeights(413, 2)).toEqual([240, 72.5, 72.5]);
    expect(paneHeights(488, 2)).toEqual([240, 110, 110]);
    // Shorter still (panes the user expanded past the room, QA 69): each
    // oscillator keeps 60 px, the price pane the rest.
    expect(paneHeights(300, 2)).toEqual([152, 60, 60]);
    expect(paneHeights(300, 1)).toEqual([212, 60]);
    for (const t of [200, 300, 400, 588]) {
      const h = paneHeights(t, 2);
      expect(h.reduce((x, y) => x + y, 0)).toBe(t - 28);
      expect(h[0]).toBeGreaterThanOrEqual(Math.min(240, t - 28 - 120));
    }
  });
});

describe('delta review', () => {
  it('the connecting card counts down on the client clock (the main wiring)', () => {
    const { market, timers } = clients();
    timers.advance(1_000);
    const p = connectingProps(market);
    expect(p.now()).toBe(timers.now());
    render(
      <TokenGate
        onToken={() => undefined}
        error={null}
        connecting
        {...p}
        attempt={1}
        retryAt={timers.now() + 5_000}
      />,
    );
    expect(screen.getByLabelText('retrying').textContent).toMatch(/^Retrying in 5 s · attempt 1/);
  });

  it('spot is out of the Positions count and the total uPnL', () => {
    const c = trading();
    c.ms.emit(definition(44, 'XYZ-USDC', 'Spot', 2));
    c.os.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '1',
      t: '1',
      orders: [],
      positions: [{ instrument: 44, lots: '1' }],
      collateral: null,
      liquidation: null,
    });
    const p = c.orders.account.positionList().at(0);
    expect(p === undefined ? true : isPosition(p, c.market.store)).toBe(false);
    // No mark for spot, yet the total is known: spot is not in it.
    expect(totalUnrealized(c.orders, c.market.store)).not.toBeNull();
    render(<AccountTabs orders={c.orders} market={c.market.store} selected={null} />);
    expect(screen.getByText('Positions').parentElement?.textContent).toMatch(/^Positions0Open/);
  });

  it('fillsCsv quotes a symbol with a comma and defuses one that starts with =', () => {
    const { market, orders, ms, os } = clients();
    ms.open();
    ms.emit(quiet());
    ms.emit(definition(42, 'a,b', 'Perpetual', 1));
    ms.emit(definition(43, '=x', 'Perpetual', 2));
    os.open();
    os.emit(quiet());
    os.emit(report('fill', 1, { tradeId: '1', liquidity: 'maker', price: '3000', qty: '2' }));
    os.emit(
      report('fill', 2, {
        tradeId: '2',
        instrument: 43,
        liquidity: 'maker',
        price: '3000',
        qty: '2',
      }),
    );
    const rows = fillsCsv(orders, market.store).split('\n');
    expect(rows[1]).toMatch(/^1,[^,]*,"a,b",buy,/);
    expect(rows[2]).toMatch(/^2,[^,]*,'=x,buy,/);
  });

  it('after a drop the reconnect replays the lingering instruments, and a gap resyncs one', () => {
    const { net, timers, market, ms } = clients();
    ms.open();
    ms.emit(quiet());
    market.watchInstrument(42);
    market.watchInstrument(43);
    market.unwatchInstrument(43); // lingering
    act(() => {
      ms.drop();
      timers.advance(60_000);
    });
    const again = net.last();
    again.open();
    again.emit(quiet());
    const ids = (again.sent as { scope?: string; instruments?: number[] }[])
      .filter((m) => m.scope === 'instruments')
      .flatMap((m) => m.instruments ?? []);
    expect(ids).toEqual(expect.arrayContaining([42, 43]));
    again.emit({
      type: 'bookSnapshot',
      ...released(2),
      instrument: 43,
      instSeq: '1',
      part: 0,
      lastPart: true,
      levels: [],
    });
    const before = again.sent.length;
    again.emit({
      type: 'bookDelta',
      ...released(3),
      instrument: 43,
      instSeq: '5',
      levels: [lvl('bid', 1, 1)],
    });
    expect(again.sent.slice(before)).toEqual(
      expect.arrayContaining([expect.objectContaining({ type: 'subscribe', instruments: [43] })]),
    );
  });
});

describe('fills cash, ticket validation and partial fills', () => {
  it('a perp fill moves cash by its realised PnL: the column sums to the ledger cash change', () => {
    const { market, orders, ms, os } = clients();
    ms.open();
    ms.emit(quiet());
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    ms.emit(definition(44, 'XYZ-USDC', 'Spot', 3));
    os.open();
    os.emit(quiet());
    os.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '0',
      t: '1',
      orders: [],
      positions: [{ instrument: 42, lots: '500' }],
      collateral: null,
      liquidation: null,
    });
    // Open 15.00 at 1,000.00, close 10.00 at 995.00: realised (995 − 1,000) × 10 = −50.00.
    os.emit(report('fill', 1, { tradeId: '1', liquidity: 'taker', price: '2000', qty: '1500' }));
    os.emit(
      report('fill', 2, {
        tradeId: '2',
        liquidity: 'taker',
        side: 'sell',
        orderId: '10',
        price: '1990',
        qty: '1000',
      }),
    );
    // A spot buy pays its notional: 1.00 at 1,000.00.
    os.emit(
      report('fill', 3, {
        tradeId: '3',
        liquidity: 'taker',
        instrument: 44,
        orderId: '11',
        price: '2000',
        qty: '100',
      }),
    );
    render(<Fills orders={orders} market={market.store} wide />);
    const cash = [...screen.getByLabelText('fills').querySelectorAll('tbody tr')].map(
      (r) => r.querySelectorAll('td')[8]?.textContent,
    );
    // Newest first: the spot buy, the perp close, the perp open.
    expect(cash[0]).toMatch(/1,000\.00/);
    expect(cash[1]).toMatch(/50\.00/);
    expect(cash[1]).not.toMatch(/9,950|19,900/);
    expect(cash[2]).toMatch(/^[^1-9]*0\.00$/);
  });

  it('a price at or below 0 and a quantity of 0 name the sign, before the tick or lot', () => {
    const i = { ...instrument, tick: publishedFromWire('0.01'), lot: publishedFromWire('1') };
    expect(ticketProblem(i, 'limit', '0', '1')).toBe('Price must be above 0');
    expect(ticketProblem(i, 'limit', '-5', '1')).toBe('Price must be above 0');
    expect(ticketProblem(i, 'limit', '1000', '0')).toBe('Quantity must be at least one lot (1)');
    expect(ticketProblem(i, 'limit', '1000', '-1')).toBe('Quantity must be at least one lot (1)');
    expect(ticketProblem(i, 'limit', '1000.005', '1')).toBe(
      'Price must be a multiple of the tick 0.01',
    );
    expect(ticketProblem(i, 'limit', '1000', '1.5')).toBe(
      'Quantity must be a multiple of the lot 1',
    );
  });

  const ended = (orderId: string, clOrdId: string, cumQty: string) =>
    report('orderDone', 9, {
      orderId,
      clOrdId,
      terminal: 'cancelled',
      cancelReason: 'iocRemainder',
      status: 'cancelled',
      cumQty,
      leaves: '0',
    });

  it('an IOC of 15 that filled 10: partially filled, 5 cancelled; the history shows the 15', () => {
    const { market, orders, os } = trading();
    const reqId = orders.newOrder({
      instrument: 42,
      side: 'buy',
      ordType: 'limit',
      price: 2006n as Ticks,
      qty: 1500n as never,
      tif: 'ioc',
    });
    act(() => {
      os.emit(
        report('orderAccepted', 1, {
          limit: '2006',
          reqRef: reqId,
          reqSession: 3,
          orderId: '40',
          clOrdId: '1',
        }),
      );
      os.emit(
        report('fill', 2, {
          orderId: '40',
          clOrdId: '1',
          tradeId: '7',
          liquidity: 'taker',
          price: '2006',
          qty: '1000',
          cumQty: '1000',
          leaves: '500',
          status: 'partiallyFilled',
        }),
      );
      os.emit(ended('40', '1', '1000'));
    });
    const i = market.store.instrument(42);
    if (i === undefined) throw new Error('no instrument');
    expect(fillNote(orders, i, 40n, 1n, 3)).toBe(
      'Partially filled 10.00 of 15.00 @ avg 1,003.00, 5.00 cancelled (IOC)',
    );
    render(<OrderHistory orders={orders} market={market.store} />);
    const cells = [
      ...(screen
        .getByLabelText('order history')
        .querySelector('tbody tr')
        ?.querySelectorAll('td') ?? []),
    ].map((c) => c.textContent);
    // Filled, then the ordered quantity.
    expect(cells[6]).toBe('10.00');
    expect(cells[7]).toBe('15.00');
  });

  it('a Close of 15 that closed 10 says 5 remain open', () => {
    const { market, orders, os } = trading();
    const reqId = orders.newOrder({
      instrument: 42,
      side: 'sell',
      ordType: 'market',
      price: 0n as Ticks,
      qty: 1500n as never,
      tif: 'ioc',
      close: true,
    });
    act(() => {
      os.emit(
        report('orderAccepted', 1, {
          limit: '1900',
          reqRef: reqId,
          reqSession: 3,
          orderId: '41',
          clOrdId: '1',
          side: 'sell',
        }),
      );
      os.emit(
        report('fill', 2, {
          orderId: '41',
          clOrdId: '1',
          side: 'sell',
          tradeId: '8',
          liquidity: 'taker',
          price: '1995',
          qty: '1000',
        }),
      );
      os.emit(ended('41', '1', '1000'));
    });
    const i = market.store.instrument(42);
    if (i === undefined) throw new Error('no instrument');
    expect(fillNote(orders, i, 41n, 1n, 3)).toBe(
      '10.00 of 15.00 closed @ avg 997.50; 5.00 remain open',
    );
  });

  it('a rejected order keeps the type, price and quantity sent, and shows no order id', () => {
    const { market, orders, os } = trading();
    const reqId = orders.newOrder({
      instrument: 42,
      side: 'buy',
      ordType: 'limit',
      price: 2006n as Ticks,
      qty: 300n as never,
      tif: 'gtc',
    });
    act(() => {
      os.emit(
        report('orderRejected', 1, {
          reqRef: reqId,
          reqSession: 3,
          orderId: '0',
          clOrdId: '1',
          reason: 'BookRefused',
          subCode: 4,
          text: 'InsufficientLiquidity',
          status: 'rejected',
          leaves: '0',
        }),
      );
    });
    render(<OrderHistory orders={orders} market={market.store} />);
    const cells = [
      ...(screen
        .getByLabelText('order history')
        .querySelector('tbody tr')
        ?.querySelectorAll('td') ?? []),
    ].map((c) => c.textContent);
    expect(cells[3]).toBe('Limit');
    expect(cells[4]).toBe('1,003.00');
    expect(cells[7]).toBe('3.00');
    expect(cells[9]).toBe('');
  });
});

describe('the sent order is matched by session and ClOrdId', () => {
  const rows = () =>
    [
      ...(screen
        .getByLabelText('order history')
        .querySelector('tbody tr')
        ?.querySelectorAll('td') ?? []),
    ].map((c) => c.textContent);

  it("a reject from another session with the same ClOrdId is not this tab's order", () => {
    const { market, orders, os } = trading();
    orders.newOrder({
      instrument: 42,
      side: 'buy',
      ordType: 'limit',
      price: 2006n as Ticks,
      qty: 1500n as never,
      tif: 'gtc',
    });
    act(() => {
      // Another tab (session 9) also numbers its first order 1.
      os.emit(
        report('orderRejected', 1, {
          session: 9,
          reqRef: '0',
          reqSession: 9,
          orderId: '0',
          clOrdId: '1',
          side: 'sell',
          reason: 'BookRefused',
          subCode: 4,
          text: 'InsufficientLiquidity',
          status: 'rejected',
          leaves: '0',
        }),
      );
    });
    render(<OrderHistory orders={orders} market={market.store} />);
    const c = rows();
    expect(c[3]).toBe('—');
    expect(c[4]).toBe('—');
    expect(c[7]).toBe('—');
    // The rejected row says it in words; its title has the S1 name with the
    // book's own word (QA N128).
    const reason = [
      ...screen.getByLabelText('order history').querySelectorAll('tbody tr span'),
    ].find((e) => e.textContent.includes('Not enough resting liquidity to fill it now'));
    expect(reason?.getAttribute('title')).toBe('BookRefused (InsufficientLiquidity)');
  });

  it("a second session's ClOrdId 1 does not change the first session's row", () => {
    const { market, orders, os } = trading();
    orders.newOrder({
      instrument: 42,
      side: 'buy',
      ordType: 'limit',
      price: 2006n as Ticks,
      qty: 1500n as never,
      tif: 'gtc',
    });
    // The next session numbers from 1 again and sends 3.00.
    orders.account.noteSent(4, 1n, {
      ordType: 'market',
      price: 0n as Ticks,
      qty: 300n as never,
      tif: 'ioc',
      close: false,
    });
    act(() => {
      os.emit(
        report('orderDone', 2, {
          orderId: '40',
          clOrdId: '1',
          terminal: 'cancelled',
          cancelReason: 'requested',
          status: 'cancelled',
          cumQty: '1000',
          leaves: '0',
        }),
      );
    });
    render(<OrderHistory orders={orders} market={market.store} />);
    expect(rows()[7]).toBe('15.00');
  });
});

describe('fill cash on a flip', () => {
  it('a sell through the position credits the realised PnL of the closed part only', () => {
    const { market, orders, ms, os } = clients();
    ms.open();
    ms.emit(quiet());
    ms.emit(definition(42, 'XYZ-PERP', 'Perpetual', 1));
    os.open();
    os.emit(quiet());
    os.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '0',
      t: '1',
      orders: [],
      positions: [{ instrument: 42, lots: '-500' }],
      collateral: null,
      liquidation: null,
    });
    // +10.00 at 1,000.00, then sell 15.00 at 990.00: closes 10 (−100.00), opens −5.
    os.emit(report('fill', 1, { tradeId: '1', liquidity: 'taker', price: '2000', qty: '1000' }));
    os.emit(
      report('fill', 2, {
        tradeId: '2',
        liquidity: 'taker',
        side: 'sell',
        orderId: '10',
        price: '1980',
        qty: '1500',
      }),
    );
    render(<Fills orders={orders} market={market.store} wide />);
    const cash = [...screen.getByLabelText('fills').querySelectorAll('tbody tr')].map(
      (r) => r.querySelectorAll('td')[8]?.textContent ?? '',
    );
    // A loss on the closed part: a debit, signed.
    expect(cash[0]).toBe('▼ -100.00');
    expect(cash[1]).toMatch(/^[^1-9]*0\.00$/);
  });
});

describe('the account panel: filtered bulk actions, notes and headers', () => {
  /** The Cancel all note on screen (its announcement is apart). */
  const bulkNote = () => document.querySelector('p[aria-hidden]')?.textContent;
  function withOrders() {
    const c = trading();
    c.ms.emit(definition(43, 'XYZ-FUT', 'Future', 2));
    c.os.emit({
      type: 'accountSnapshot',
      id: 1,
      seq: '0',
      t: '1',
      orders: [
        {
          orderId: '40',
          clOrdId: '40',
          session: 3,
          instrument: 42,
          side: 'buy',
          price: '2000',
          leaves: '100',
          cumQty: '0',
          status: 'new',
        },
        {
          orderId: '41',
          clOrdId: '41',
          session: 3,
          instrument: 43,
          side: 'buy',
          price: '2000',
          leaves: '100',
          cumQty: '0',
          status: 'new',
        },
      ],
      positions: [],
      collateral: null,
      liquidation: null,
    });
    render(<AccountTabs orders={c.orders} market={c.market.store} selected={42} />);
    fireEvent.click(screen.getByRole('tab', { name: /^Open orders/ }));
    return c;
  }

  it('unfiltered: "Cancel all" and "Cancel 2 open orders?"', () => {
    withOrders();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel all' }));
    expect(screen.getByRole('alertdialog').textContent).toMatch(/^Cancel 2 open orders\?/);
  });

  it('under "This instrument": "Cancel all on XYZ-PERP" and "Cancel 1 open order on XYZ-PERP?"', () => {
    withOrders();
    fireEvent.click(screen.getByLabelText('This instrument'));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel all on XYZ-PERP' }));
    const dialog = screen.getByRole('alertdialog');
    expect(dialog.getAttribute('aria-label')).toBe('Cancel all on XYZ-PERP');
    expect(dialog.textContent).toMatch(/^Cancel 1 open order on XYZ-PERP\?/);
  });

  it('Esc or Keep on the confirm gives the focus back to the button that opened it', () => {
    withOrders();
    const opener = screen.getByRole('button', { name: 'Cancel all' });
    for (const close of ['escape', 'keep'] as const) {
      opener.focus();
      fireEvent.click(opener);
      const bar = screen.getByRole('alertdialog');
      expect(document.activeElement?.textContent).toBe('Keep');
      if (close === 'escape') fireEvent.keyDown(document.activeElement ?? bar, { key: 'Escape' });
      else fireEvent.click(within(bar).getByRole('button', { name: 'Keep' }));
      expect(screen.queryByRole('alertdialog')).toBeNull();
      expect(document.activeElement).toBe(opener);
    }
  });

  it('a click that does not focus the button (Safari, Firefox on macOS): the focus still goes back to it', () => {
    withOrders();
    const opener = screen.getByRole('button', { name: 'Cancel all' });
    (document.activeElement as HTMLElement | null)?.blur();
    // fireEvent.click does not focus, as those browsers do not.
    fireEvent.click(opener);
    expect(document.activeElement?.textContent).toBe('Keep');
    fireEvent.keyDown(document.activeElement ?? document.body, { key: 'Escape' });
    expect(document.activeElement).toBe(opener);
  });

  it('the Close all note expires after 10 s', () => {
    vi.useFakeTimers();
    try {
      const { os } = withOrders();
      act(() => {
        os.emit({
          type: 'accountSnapshot',
          id: 1,
          seq: '1',
          t: '1',
          orders: [],
          positions: [{ instrument: 42, lots: '100' }],
          collateral: null,
          liquidation: null,
        });
      });
      fireEvent.click(screen.getByRole('tab', { name: /^Positions/ }));
      fireEvent.click(screen.getByRole('button', { name: 'Close all' }));
      fireEvent.click(
        within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Close all' }),
      );
      expect(screen.getByText('1 of 1 close orders sent')).toBeTruthy();
      act(() => {
        vi.advanceTimersByTime(BULK_NOTE_MS);
      });
      expect(screen.queryByText('1 of 1 close orders sent')).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it('the Cancel all note goes 10 s after none of its orders is open', () => {
    const { os, timers } = withOrders();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel all' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Cancel all' }),
    );
    expect(screen.getByText('0 of 2 cancelled, 2 still open')).toBeTruthy();
    act(() => {
      for (const [k, id] of ['40', '41'].entries()) {
        os.emit(
          report('orderDone', 3 + k, {
            orderId: id,
            clOrdId: id,
            leaves: '0',
            status: 'cancelled',
            terminal: 'cancelled',
            cancelReason: 'massCancel',
          }),
        );
      }
      os.emit(massCancelReport(os, 5, 2));
      timers.advance(CANCEL_ALL_TURN_MS);
    });
    expect(bulkNote()).toBe('2 of 2 cancelled, none still open');
    act(() => {
      timers.advance(CANCEL_ALL_KEPT_MS);
    });
    expect(bulkNote()).toBeUndefined();
  });

  it('a later action clears the note of an answered Cancel all; Modify and a row Cancel say "sent" until answered', () => {
    const { orders, os, timers } = withOrders();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel all' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Cancel all' }),
    );
    expect(screen.getByText('0 of 2 cancelled, 2 still open')).toBeTruthy();
    // Rows a bulk cancel touched show it, unannounced: the bulk note speaks.
    const row = (id: string) => screen.getByLabelText(`cancel ${id}`).closest('tr') as HTMLElement;
    const rowNote = (id: string) => row(id).querySelector('td:last-child > span');
    expect(rowNote('40')?.textContent).toBe('Cancel sent ');
    // The live region stays (polite, constant); the text inside is hidden from it.
    expect(rowNote('40')?.getAttribute('role')).toBe('status');
    expect(rowNote('40')?.getAttribute('aria-live')).toBe('polite');
    expect(rowNote('40')?.querySelector('[aria-hidden="true"]')?.textContent).toBe('Cancel sent ');
    // The mass cancel's report answers it (issue #22): the rows' notes clear,
    // and the bulk note says what it left.
    act(() => {
      os.emit(massCancelReport(os, 3, 1));
      timers.advance(CANCEL_ALL_TURN_MS);
    });
    expect(rowNote('41')?.textContent).toBe('');
    expect(bulkNote()).toBe(
      '0 of 2 cancelled, 2 still open. Press Cancel all again to cancel the rest.',
    );
    // A new order is a later action: the bulk note goes.
    act(() => {
      orders.newOrder({
        instrument: 42,
        side: 'buy',
        ordType: 'limit',
        price: 1990n as never,
        qty: 100n as never,
        tif: 'gtc',
      });
    });
    expect(bulkNote()).toBeUndefined();
    // Modify says "Modify sent" while the replace is pending.
    fireEvent.click(screen.getByLabelText('modify 41'));
    fireEvent.change(screen.getByLabelText('new price 41'), { target: { value: '1001' } });
    fireEvent.click(screen.getByLabelText('save 41'));
    expect(rowNote('41')?.textContent).toBe('Modify sent ');
  });

  it('after a partial Cancel all, a later row Cancel is announced', () => {
    const { os, timers } = withOrders();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel all' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Cancel all' }),
    );
    // The mass cancel took 40 only (issue #22): 41 stays open, and its
    // Cancel can be sent again.
    act(() => {
      os.emit(massCancelReport(os, 3, 1));
      timers.advance(CANCEL_ALL_TURN_MS);
    });
    fireEvent.click(screen.getByLabelText('cancel 41'));
    expect(bulkNote()).toBeUndefined();
    const row = screen.getByLabelText('cancel 41').closest('tr') as HTMLElement;
    const note = within(row).getByRole('status');
    expect(note.textContent).toBe('Cancel sent ');
    expect(note.querySelector('[aria-hidden]')).toBeNull();
  });

  it("Cancel all sends one mass cancel on the filter and cancels another session's order by id (issue #22)", () => {
    const { os } = withOrders();
    act(() => {
      os.emit({
        type: 'openOrder',
        seq: '1',
        t: '1',
        orderId: '50',
        clOrdId: '50',
        session: 2,
        instrument: 42,
        side: 'sell',
        price: '2100',
        leaves: '1',
        cumQty: '0',
        status: 'new',
      });
    });
    fireEvent.click(screen.getByLabelText('This instrument'));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel all on XYZ-PERP' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', {
        name: 'Cancel all on XYZ-PERP',
      }),
    );
    const sent = os.sent as { type: string; instrument?: number; orderId?: string }[];
    expect(sent.filter((m) => m.type === 'massCancel')).toEqual([
      { type: 'massCancel', reqId: expect.any(String) as string, instrument: 42 },
    ]);
    expect(sent.filter((m) => m.type === 'cancelOrder').map((m) => m.orderId)).toEqual(['50']);
    expect(screen.getByText('0 of 2 cancelled, 2 still open')).toBeTruthy();
  });

  it("a row's own Cancel is announced politely", () => {
    withOrders();
    fireEvent.click(screen.getByLabelText('cancel 40'));
    const row = screen.getByLabelText('cancel 40').closest('tr') as HTMLElement;
    const note = within(row).getByRole('status');
    expect(note.textContent).toBe('Cancel sent ');
    expect(note.getAttribute('aria-live')).toBe('polite');
  });

  it("the history row titles the submit time from this browser's clock", () => {
    vi.useFakeTimers();
    vi.setSystemTime(Date.UTC(2026, 11, 5, 9, 30, 15));
    try {
      const { orders, os } = withOrders();
      orders.newOrder({
        instrument: 42,
        side: 'buy',
        ordType: 'limit',
        price: 1990n as never,
        qty: 100n as never,
        tif: 'gtc',
      });
      act(() => {
        os.emit(
          report('orderRejected', 5, {
            reqRef: lastReq(os),
            reqSession: 3,
            orderId: '0',
            clOrdId: '1',
            reason: 'NotActive',
            subCode: 0,
            text: '',
            status: 'rejected',
            leaves: '0',
          }),
        );
      });
      fireEvent.click(screen.getByRole('tab', { name: /^Order history/ }));
      const cell = screen.getByLabelText('order history').querySelector('tbody tr td');
      // The full sim date and time first (QA 51), then the browser's submit time.
      expect(cell?.getAttribute('title')).toBe(
        '1970-01-01 00:00:00.000 UTC; submitted 09:30:15 UTC (this browser’s clock)',
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it('the history time column is "Last update"; the table header row is sticky on the panel background', () => {
    const { os } = withOrders();
    act(() => {
      os.emit(
        report('orderDone', 2, {
          orderId: '40',
          clOrdId: '40',
          terminal: 'cancelled',
          cancelReason: 'requested',
          status: 'cancelled',
          leaves: '0',
        }),
      );
    });
    fireEvent.click(screen.getByRole('tab', { name: /^Order history/ }));
    expect(screen.getByLabelText('order history').querySelector('th')?.textContent).toBe(
      'Last update',
    );
    const css = readFileSync(join(process.cwd(), 'src', 'ui', 'ui.module.css'), 'utf8');
    const rule = /\.table th \{([^}]*)\}/.exec(css)?.[1] ?? '';
    expect(rule).toMatch(/position: sticky;/);
    expect(rule).toMatch(/top: 0;/);
    expect(rule).toMatch(/background: var\(--bg-panel\);/);
    const portfolio = readFileSync(
      join(process.cwd(), 'src', 'ui', 'Portfolio.module.css'),
      'utf8',
    );
    expect(portfolio).toMatch(/\.mainColumn \.panel \{\s*overflow: clip;/);
    const tokens = readFileSync(join(process.cwd(), 'src', 'ui', 'tokens.css'), 'utf8');
    // Dark and colour-blind share one block, light has its own: every theme sets it.
    expect(tokens.match(/--bg-panel: #/g)?.length).toBe(2);
    expect(tokens).toMatch(/:root\[data-theme='cvd'\] \{[^}]*--bg-panel/);
  });
});

describe('a modified order keeps its new quantity and price in Order history', () => {
  it('replaced to 3 at 1,012.00, then cancelled: history shows 0.03 and 1,012.00', () => {
    const { market, orders, os } = trading();
    act(() => {
      os.emit(report('orderAccepted', 1, { limit: '2023', reqRef: '99', reqSession: 3 }));
      os.emit(
        report('orderReplaced', 2, {
          reqRef: '100',
          reqSession: 3,
          price: '2024',
          qty: '3',
          leaves: '3',
        }),
      );
      os.emit(
        report('orderDone', 3, {
          terminal: 'cancelled',
          cancelReason: 'requested',
          status: 'cancelled',
          leaves: '0',
        }),
      );
    });
    render(<OrderHistory orders={orders} market={market.store} />);
    const cells = [
      ...(screen
        .getByLabelText('order history')
        .querySelector('tbody tr')
        ?.querySelectorAll('td') ?? []),
    ].map((c) => c.textContent);
    // Price 2024 ticks of 0.5; quantity 3 lots of 0.01.
    expect(cells).toContain('1,012.00 limit?');
    expect(cells).toContain('0.03');
    expect(cells).not.toContain('0.02');
  });
});

describe('money on screen is rounded half to even, on every panel', () => {
  it('a gross 0.085 shows +0.08, not +0.09', () => {
    const gross = { mantissa: 85n, scale: 3 };
    expect(showSignedMoney(gross)).toBe('+0.08');
    expect(showSignedMoney({ mantissa: -85n, scale: 3 })).toBe('-0.08');
    expect(showSignedMoney({ mantissa: 95n, scale: 3 })).toBe('+0.10');
    expect(showSignedMoney({ mantissa: 851n, scale: 4 })).toBe('+0.09');
    expect(exactRoundEven({ mantissa: 125n, scale: 3 }, 2)).toEqual({ mantissa: 12n, scale: 2 });
    expect(showMoney(85_000n as Quanta, 6)).toBe('0.08');
  });

  it('a round trip 985.00 to 993.50 of a 0.01 contract: Fills cash +0.08', () => {
    const i = {
      ...instrument,
      kind: 'Perpetual',
      tick: publishedFromWire('0.5'),
      lot: publishedFromWire('1'),
      contractSize: publishedFromWire('0.01'),
    } as Instrument;
    const f = (acctSeq: bigint, side: 'buy' | 'sell', price: bigint) =>
      ({ acctSeq, side, price: price as Ticks, qty: 1n as Lots, instrument: 42 }) as never;
    const fills = [f(1n, 'buy', 1970n), f(2n, 'sell', 1987n)];
    const realized = realizedByFill(fills).get(2n) ?? null;
    const cash = fillCash(fills[1] as never, i, realized);
    expect(cash === null ? null : formatExact(cash)).toBe('0.085');
    expect(cash === null ? null : showSignedMoney(cash)).toBe('+0.08');
  });
});

describe('a new run says so in the run change notice, not the reopen banner (QA 54)', () => {
  it('one notice that only informs; the session reopens with its COD once the run is live', () => {
    const { net, timers, market, orders, ms, os } = clients();
    ms.open();
    ms.emit(welcome());
    os.open();
    os.emit(welcome());
    orders.openSession('off');
    os.emit(sessionInfo('off'));
    render(
      <>
        <ReconnectBanner market={market} orders={orders} />
        <RunChangeNotice orders={orders} />
      </>,
    );
    act(() => {
      orders.newRun('r2');
      timers.advance(0);
    });
    act(() => {
      const next = net.last();
      next.open();
      next.emit(welcome('r2'));
    });
    // One status: the run change notice; the reconnect banner stays out.
    const banner = screen.getByRole('status');
    expect(banner.getAttribute('aria-label')).toBe('run changed');
    expect(document.body.textContent).not.toContain('A new run started');
    expect(document.body.textContent).not.toContain('closed by the reconnect');
    // The notice has no Reopen: the session reopens by itself, else the ticket offers it.
    expect(screen.queryByRole('button', { name: 'Reopen order session' })).toBeNull();
    expect(screen.getByRole('button', { name: 'Dismiss' })).toBeTruthy();
    const next = net.last();
    expect(next.sent.some((m) => (m as { type: string }).type === 'openSession')).toBe(false);
    act(() => {
      orders.runLive('r2');
    });
    expect(next.sent.at(-1)).toMatchObject({ type: 'openSession', cod: 'off' });
  });
});

describe('a seal stops the reconnect backoff', () => {
  function sealed(status: () => string | null) {
    const net = new FakeNet();
    const timers = new FakeTimers();
    let reads = 0;
    const events = {
      onWelcome: vi.fn(),
      onMessage: vi.fn(),
      onState: vi.fn(),
      onFatal: vi.fn(),
      onFaultChanged: vi.fn(),
    };
    const c = new Connection(
      {
        url: 'u',
        token: 't',
        socket: net.factory,
        timers,
        readStatus: () => {
          reads += 1;
          const phase = status();
          return Promise.resolve(
            phase === null
              ? { kind: 'retry' as const }
              : { kind: 'ok' as const, status: { phase } as never },
          );
        },
      },
      events,
    );
    c.start();
    net.last().open();
    net.last().emit({ type: 'error', reason: 'RunEnded:sealing' });
    return { net, timers, c, reads: () => reads };
  }
  // The server during a seal: every new socket opens and is refused.
  const flush = async (timers: FakeTimers, ms: number, net?: FakeNet, refuse = true) => {
    let seen = net?.sockets.length ?? 0;
    for (let t = 0; t < ms; t += 500) {
      timers.advance(500);
      await Promise.resolve();
      await Promise.resolve();
      if (net !== undefined && refuse && net.sockets.length > seen) {
        seen = net.sockets.length;
        net.last().open();
        net.last().emit({ type: 'error', reason: 'RunEnded:sealing' });
      }
    }
  };

  it('2 minutes of sealing: one attempt a minute, not one per backoff', async () => {
    const { net, timers, c } = sealed(() => 'sealing');
    expect(c.sealWait()).toBe(true);
    await flush(timers, 120_000, net);
    // The first attempt, then one at 60 s and one at 120 s (the cap).
    expect(net.sockets.length).toBe(3);
  });

  it('connects as soon as the status says starting', async () => {
    let phase = 'sealing';
    const { net, timers } = sealed(() => phase);
    await flush(timers, 10_000);
    expect(net.sockets.length).toBe(1);
    phase = 'starting';
    await flush(timers, 20_000);
    expect(net.sockets.length).toBe(2);
  });

  it('a status that does not answer: the 60 s cap alone', async () => {
    const { net, timers } = sealed(() => null);
    await flush(timers, 59_000);
    expect(net.sockets.length).toBe(1);
    await flush(timers, 2_000);
    expect(net.sockets.length).toBe(2);
  });

  it('the next welcome ends the seal wait: a later drop backs off as before', async () => {
    const { net, timers, c } = sealed(() => 'live');
    await flush(timers, 3_000);
    net.last().open();
    net.last().emit(welcome('r2'));
    expect(c.sealWait()).toBe(false);
    net.last().drop();
    expect(c.nextRetryAt()).toBeLessThan(timers.now() + 60_000);
  });
});

describe('a limit far from the mark asks before Send', () => {
  it('2,500 against a mark of 1,000.46: a warning, a confirm, then the order', () => {
    const { market, orders, os } = live();
    render(
      <TicketPanel
        orders={orders}
        instrument={market.store.instrument(42) as Instrument}
        market={market.store}
      />,
    );
    const price = screen.getByLabelText<HTMLInputElement>('price');
    fireEvent.change(price, { target: { value: '2,500' } });
    fireEvent.change(screen.getByLabelText('quantity'), { target: { value: '0.01' } });
    // Under Send (QA 64), on its kept line.
    expect(screen.getByText('Rejected above 1,050.40, where the price band ends')).toBeTruthy();
    const before = os.sent.length;
    fireEvent.click(screen.getByRole('button', { name: SEND }));
    // Nothing sent yet: the confirm asks first.
    expect(os.sent.length).toBe(before);
    // The detail is in the compact confirm's title (QA 66).
    expect(
      screen.getByTitle(
        /ends\.\s2,500\.00 against the mark 1,000\.46, 149\.9% through the market$/,
      ),
    ).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Send anyway' }));
    expect(os.sent.at(-1)).toMatchObject({ type: 'newOrder', price: '25000' });
    // A price near the mark sends at once.
    fireEvent.change(price, { target: { value: '1001' } });
    expect(screen.queryByText(/through the market|price band/)).toBeNull();
  });
});

describe("Portfolio's fills page past 50", () => {
  it('shows 50 at a time, with Newer and Older over every fill of the run', () => {
    const { market, orders, os } = trading();
    act(() => {
      for (let n = 1; n <= 60; n++) {
        os.emit(
          report('fill', n, {
            orderId: String(n),
            tradeId: String(n),
            liquidity: 'taker',
            price: '1970',
            qty: '1',
            cumQty: '1',
            leaves: '0',
            status: 'filled',
            fee: '1',
          }),
        );
      }
    });
    render(<Fills orders={orders} market={market.store} wide />);
    const rows = () => screen.getByRole('region', { name: 'fills' }).querySelectorAll('tbody tr');
    expect(rows()).toHaveLength(50);
    const pages = screen.getByRole('navigation', { name: 'fills pages' });
    expect(pages.textContent).toContain('1 to 50 of 60');
    fireEvent.click(screen.getByRole('button', { name: 'Older' }));
    expect(rows()).toHaveLength(10);
    expect(pages.textContent).toContain('51 to 60 of 60');
    // A new fill does not shift the older page under the reader.
    act(() => {
      os.emit(
        report('fill', 61, {
          orderId: '61',
          tradeId: '61',
          liquidity: 'taker',
          price: '1970',
          qty: '1',
          cumQty: '1',
          leaves: '0',
          status: 'filled',
          fee: '1',
        }),
      );
    });
    expect(rows()).toHaveLength(10);
    expect(pages.textContent).toContain('52 to 61 of 61');
    fireEvent.click(screen.getByRole('button', { name: 'Newer' }));
    expect(rows()).toHaveLength(50);
  });
});

describe('the fills CSV has the fee the server sent', () => {
  it('a fee column in USDC, and the cash after it when the history is complete', () => {
    const { market, orders, os } = trading();
    act(() => {
      os.emit(
        report('fill', 1, {
          orderId: '1',
          tradeId: '1',
          liquidity: 'taker',
          price: '1970',
          qty: '1',
          cumQty: '1',
          leaves: '0',
          status: 'filled',
          fee: '4968',
        }),
      );
    });
    const [head, row] = fillsCsv(orders, market.store).trim().split('\n');
    expect(head?.endsWith(',cash,fee')).toBe(true);
    expect(row?.endsWith(',0.004968')).toBe(true);
  });

  it('a maker rebate is a negative fee', () => {
    const { market, orders, os } = trading();
    act(() => {
      os.emit(
        report('fill', 1, {
          orderId: '1',
          tradeId: '1',
          liquidity: 'maker',
          price: '1970',
          qty: '1',
          cumQty: '1',
          leaves: '0',
          status: 'filled',
          fee: '-1234',
        }),
      );
    });
    const [, row] = fillsCsv(orders, market.store).trim().split('\n');
    // The fee column is a number: a rebate is not quoted as text.
    expect(row?.split(',').at(-1)).toBe('-0.001234');
  });
});
