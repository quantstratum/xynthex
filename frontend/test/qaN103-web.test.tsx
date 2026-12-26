// @vitest-environment jsdom
// QA N103 to N107 (1.2.56): the stacked chain answers a press on a price,
// Stop waits for its fields, the Trades tab has no book controls, and a TP
// or SL refused alone is said in its position's row.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { MarketClient } from '../src/client/market';
import { OrdersClient } from '../src/client/orders';
import type { Instrument, MarketStore } from '../src/store/market';
import { ChainTicketBar } from '../src/ui/PhoneTradeBar';
import { OrderBook } from '../src/ui/OrderBook';
import { stopProblems, StopTab } from '../src/ui/StopTab';
import { TpSl } from '../src/ui/TpSl';
import { publishedFromWire, type Ticks } from '../src/units';
import { FakeNet, FakeTimers } from './fake';

afterEach(cleanup);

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

const market = {
  instrument: () => instrument,
  subscribe: () => () => undefined,
  version: () => 0,
  connectionState: () => 'open',
  trades: () => [],
  mark: () => publishedFromWire('1500'),
  indexValue: () => null,
} as unknown as MarketStore;

function session() {
  const net = new FakeNet();
  const orders = new OrdersClient({
    url: 'u',
    token: 't',
    socket: net.factory,
    timers: new FakeTimers(),
  });
  orders.start();
  const s = net.last();
  s.open();
  s.emit({
    type: 'welcome',
    protocol: 1,
    feed: 1,
    heartbeatMs: 1000,
    account: 7,
    runId: 'r',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  orders.openSession('off');
  s.emit({
    type: 'sessionInfo',
    session: 3,
    account: 7,
    cod: 'off',
    cashDecimals: 6,
    xyzQuantum: '0.001',
  });
  return { orders, s };
}

describe('N103: the chain over its ticket', () => {
  it('says the contract and what the ticket holds, and leads to it', () => {
    const ticket = document.createElement('section');
    ticket.id = 'chain-ticket';
    ticket.tabIndex = -1;
    const scrolled = vi.fn();
    ticket.scrollIntoView = scrolled;
    document.body.append(ticket);
    const bar = (picked: { side: 'buy'; price: Ticks } | null) => (
      <ChainTicketBar
        store={market}
        instrument={instrument}
        ticketId="chain-ticket"
        picked={picked}
        onSeen={() => undefined}
      />
    );
    const view = render(bar({ side: 'buy', price: 3000n as Ticks }));
    const region = screen.getByRole('region', { name: 'selected contract' });
    expect(region.textContent).toContain('XYZ-PERPBuy at 1,500.0');
    fireEvent.click(screen.getByRole('button', { name: 'Open ticket' }));
    expect(document.activeElement).toBe(ticket);
    expect(scrolled).toHaveBeenCalledWith({ block: 'start' });
    view.rerender(bar(null));
    expect(region.textContent).toContain('Mark 1,500.0');
    ticket.remove();
  });
});

describe('N104: Stop with empty fields', () => {
  it('waits, says what is missing, and names the field that is wrong', () => {
    const { orders } = session();
    render(<StopTab orders={orders} instrument={instrument} market={market} />);
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    const place = screen.getByRole<HTMLButtonElement>('button', { name: 'Place stop market' });
    expect(place.disabled).toBe(true);
    expect(screen.getByText('Enter a trigger and a quantity')).toBeTruthy();
    fireEvent.change(screen.getByLabelText('trigger price'), { target: { value: '1400' } });
    expect(screen.getByText('Enter a quantity')).toBeTruthy();
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.001' } });
    expect(screen.getByText('Quantity must be a multiple of the lot 0.01')).toBeTruthy();
    expect(screen.getByLabelText('trigger quantity').getAttribute('aria-invalid')).toBe('true');
    expect(screen.getByLabelText('trigger price').getAttribute('aria-invalid')).toBeNull();
    fireEvent.change(screen.getByLabelText('trigger quantity'), { target: { value: '0.10' } });
    expect(place.disabled).toBe(false);
  });

  it('a stop limit asks for its limit too', () => {
    const form = {
      kind: 'stopLimit',
      side: 'sell',
      source: 'mark',
      level: '1400',
      price: '',
      tif: 'gtc',
      qty: '0.10',
      reduceOnly: false,
    } as const;
    expect(stopProblems(instrument, form).price).toBe('Enter a limit price');
    expect(stopProblems(instrument, { ...form, price: '1399.7' }).price).toBe(
      'Limit price must be a multiple of the tick 0.5',
    );
  });
});

describe('N105 to N107', () => {
  it('a chain price takes the press of its whole cell', () => {
    const css = readFileSync(join(__dirname, '../src/ui/OptionsChain.module.css'), 'utf8');
    expect(css).toMatch(/\.priceButton::after \{\s*position: absolute;\s*inset: 0;/);
  });

  it('the Trades tab has neither sides nor grouping', () => {
    const client = new MarketClient({
      url: 'u',
      token: 't',
      socket: new FakeNet().factory,
      timers: new FakeTimers(),
    });
    render(<OrderBook store={client.store} id={42} trades={<p>the tape</p>} />);
    expect(screen.getByLabelText('grouping')).toBeTruthy();
    fireEvent.click(screen.getByRole('tab', { name: 'Trades' }));
    expect(screen.queryByLabelText('grouping')).toBeNull();
    expect(screen.queryByRole('button', { name: 'show bids' })).toBeNull();
    fireEvent.click(screen.getByRole('tab', { name: 'Depth' }));
    expect(screen.getByLabelText('grouping')).toBeTruthy();
  });
});

describe('a TP or SL placed alone', () => {
  it('refused, it is said in the row, and gone with the next one placed', () => {
    const { orders, s } = session();
    render(<TpSl orders={orders} market={market} instrument={instrument} lots={10n} />);
    const place = () => {
      fireEvent.click(screen.getByRole('button', { name: 'TP/SL XYZ-PERP position' }));
      fireEvent.change(screen.getByLabelText('take profit price'), { target: { value: '1600' } });
      fireEvent.click(screen.getByRole('button', { name: 'Place TP/SL' }));
    };
    place();
    const m = (s.sent as Record<string, unknown>[]).filter((x) => x['type'] === 'placeTrigger')[0];
    act(() => {
      s.emit({
        type: 'triggerRejected',
        acctSeq: '4',
        seq: '104',
        index: 0,
        t: '2',
        session: 3,
        replayed: false,
        reqRef: m?.['reqId'],
        reqSession: 3,
        clOrdId: m?.['clOrdId'],
        reason: 'quantityOutOfRange',
      });
    });
    expect(screen.getByText(/^TP\/SL not placed: /)).toBeTruthy();
    act(place);
    expect(screen.queryByText(/^TP\/SL not placed: /)).toBeNull();
  });
});
