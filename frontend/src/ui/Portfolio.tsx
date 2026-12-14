// The Portfolio screen of the design: summary cards from the collateral
// view, positions across instruments, open orders and fills (the same
// components and PnL logic as the trading screen's account tabs), and on
// the side the equity curve of this run, margin health and the
// account events. The curve, IM by instrument and the IM column come from
// the gateway (XM8-16); an option's delta is derived with Black-76.

import { useId, useMemo, useRef, useState } from 'react';
import type { MarketClient } from '../client/market';
import type { Instrument, MarketStore } from '../store/market';
import { entryClosed } from '../store/run';
import type { OrdersClient } from '../client/orders';
import {
  available,
  equityChange,
  showChangePercent,
  healthPosition,
  marginHealth,
  percentOfCollateral,
} from '../store/portfolio';
import type { RunPhase } from '../store/run';
import {
  exactDiv,
  exactInt,
  formatAmount,
  formatExact,
  showMoney,
  MONEY_DECIMALS,
  quantaExact,
  shownSign,
  showExact,
  showSignedMoney,
  type Exact,
  type Lots,
  type Quanta,
  formatSimTime,
  showPrice,
  showQuantity,
} from '../units';
import type { InstrumentId } from '../wire/messages';
import type { OrderSide, PositionMargin } from '../wire/orders';
import { PORTFOLIO_TITLE, portfolioMargined } from './Trading';
import { exactGeometry } from './chart/geometry';
import { XYChart } from './chart/XYChart';
import { HISTORY_NOT_LOADED, downloadFillsCsv, missingTitle, runRealized } from './RunStates';
import { PreviousRunNote, PROVISIONAL_EXPORT } from './PreviousRun';
import {
  closeAllPlan,
  ConfirmBar,
  Fills,
  isPosition,
  KeptNote,
  nothingToClose,
  OpenOrders,
  OrderHistory,
  Positions,
  totalUnrealized,
  useAccount,
} from './Trading';
import { onTabKeys, tabProps } from './tabs';
import { adlText, liquidationText } from './liquidation';
import { rejectLine } from './rejects';
import styles from './Portfolio.module.css';
import { noteText, OpenTriggers } from './OpenTriggers';
import { settledText } from './settledText';
import { signTone } from './tone';
import ui from './ui.module.css';
import { useStoreKey } from './hooks';
import { clockOf, formatGeometryShort } from '../store/volMath';

const nameOf = (v: string | { readonly unknown: string | number }): string =>
  typeof v === 'string' ? v : `unknown ${String(v.unknown)}`;

const signed = (t: string): string => (t.startsWith('-') ? t : `+${t}`);

function Card({
  label,
  value,
  note,
  noteLead,
  derived = false,
  tone,
  title,
}: {
  label: string;
  value: string;
  note?: string;
  /** Read before the note by screen readers only (no visible width). */
  noteLead?: string;
  derived?: boolean;
  /** The figure's sign as shown: its colour (`signTone`). */
  tone?: -1 | 0 | 1 | undefined;
  title?: string;
}) {
  return (
    <div className={styles.card} title={title}>
      <span className={styles.cardLabel} data-derived={derived}>
        <span className={styles.cardLabelText}>{label}</span>
        {derived && <span className={`${ui.badge} ${styles.derived}`}>Derived</span>}
      </span>
      <span
        className={`${styles.cardValue} ${tone === undefined ? '' : signTone(tone)}`}
        style={{ ['--chars' as string]: String(value.length) }}
      >
        {value}
      </span>
      {note !== undefined && (
        <span className={styles.cardNote} title={note}>
          {noteLead !== undefined && <span className={ui.srOnly}>{noteLead} </span>}
          {note}
        </span>
      )}
    </div>
  );
}

// From the money as shown (2 decimals, half to even): 0.00 is neither a gain nor a loss.
const toneOf = (e: Exact | null): -1 | 0 | 1 | undefined =>
  e === null ? undefined : shownSign(e, MONEY_DECIMALS);

function Summary({ market, orders }: { market: MarketClient; orders: OrdersClient }) {
  const store = market.store;
  useAccount(orders.account, 'collateral');
  useAccount(orders.account, 'positions');
  useAccount(orders.account, 'events');
  const c = orders.account.collateralView();
  const d = orders.account.decimals();
  const q = (v: Quanta | bigint) => (d === null ? '—' : showMoney(v as Quanta, d));
  const pct = (v: Exact | null) => (v === null ? '—' : `${formatExact(v)}% of collateral`);
  const upnl = totalUnrealized(orders, store);
  const rpnl = runRealized(orders, store);
  const positions = orders.account.positionList().filter((p) => isPosition(p, store)).length;
  const fills = orders.account.fillList().length;
  const xyz = market.welcomeMessage()?.xyzQuantum ?? null;
  return (
    <div className={styles.cards} role="group" aria-label="summary">
      <h2 className={ui.srOnly}>Summary</h2>
      <Card label="Equity (USDC)" value={c === null ? '—' : q(c.equity)} />
      <Card
        label="Collateral"
        value={c === null ? '—' : q(c.collateral)}
        note={
          c === null
            ? ''
            : // Cash plus the XYZ held, short enough for one line at 1600 px;
              // "cash" is read out, not shown (it wrapped the card).
              `${q(c.cash)} + ${xyz === null ? c.xyz.toString() : formatAmount(c.xyz, xyz)} XYZ`
        }
        noteLead="cash"
      />
      <Card
        label="Initial margin"
        value={c === null ? '—' : q(c.im)}
        note={c === null ? '' : pct(percentOfCollateral(c.im, c))}
      />
      <Card
        label="Maintenance margin"
        value={c === null ? '—' : q(c.mm)}
        note={c === null ? '' : pct(percentOfCollateral(c.mm, c))}
      />
      <Card label="Available" value={c === null ? '—' : q(available(c))} note="collateral − IM" />
      <Card
        label="Unrealized PnL"
        derived
        value={upnl === null ? '—' : showSignedMoney(upnl)}
        tone={toneOf(upnl)}
        note={`${String(positions)} position${positions === 1 ? '' : 's'}`}
        title={
          upnl === null ? 'a mark or part of the fills is missing' : `exact ${formatExact(upnl)}`
        }
      />
      <Card
        label="Realized this run"
        derived
        value={rpnl === null ? '—' : showSignedMoney(rpnl)}
        tone={toneOf(rpnl)}
        note={
          orders.account.historyLoaded()
            ? `from ${String(fills)} fill${fills === 1 ? '' : 's'}`
            : 'history not loaded'
        }
        title={rpnl === null ? missingTitle(orders) : `exact ${formatExact(rpnl)}`}
      />
    </div>
  );
}

const NS_PER_S = 1_000_000_000n;

/** Equity this run: the gateway's curve, then the collateral views seen. */
function EquityCurve({ orders }: { orders: OrdersClient }) {
  useAccount(orders.account, 'collateral');
  const h = orders.account.equityHistory();
  const d = orders.account.decimals();
  const last = h[h.length - 1];
  const change = equityChange(h);
  // The change as shown: under half a cent it reads 0.00, with no arrow or colour.
  const changeSign =
    change === null || d === null ? 0 : shownSign(quantaExact(change.delta, d), MONEY_DECIMALS);
  const geo = (v: bigint) => (d === null ? 0 : exactGeometry(quantaExact(v, d)));
  const secs = (t: bigint) => {
    const s = exactDiv(exactInt(t), exactInt(NS_PER_S), 3);
    return s === null ? 0 : exactGeometry(s);
  };
  const first = h[0];
  // Under ten minutes of curve the axis needs the seconds.
  const short = first !== undefined && last !== undefined && last.t - first.t < 600_000_000_000n;
  return (
    <section className={`${ui.panel} ${styles.side}`} aria-label="equity this run">
      <div className={ui.panelHeader}>
        <h2 className={styles.h2}>Equity this run</h2>
        <span className={ui.spacer} />
        <span
          className={ui.secondary}
          title="The gateway's curve since the run started, then each view"
        >
          Since run start
        </span>
      </div>
      <div className={styles.equityHead}>
        <span className={styles.equityValue}>
          {last === undefined || d === null ? '—' : showMoney(last.equity, d)}
        </span>
        {change !== null && d !== null && (
          <span className={signTone(changeSign)}>
            {changeSign > 0 ? '▲ ' : changeSign < 0 ? '▼ ' : ''}
            {changeSign === 0
              ? showMoney(change.delta as Quanta, d)
              : signed(showMoney(change.delta as Quanta, d))}
            {change.percent !== null && ` ${showChangePercent(change.delta, change.percent)}`}
          </span>
        )}
      </div>
      {h.length < 2 ? (
        <p className={ui.empty}>The curve starts with the next collateral update.</p>
      ) : (
        <XYChart
          label="equity this run, by simulated time"
          x={h.map((p) => secs(p.t))}
          height={140}
          xLabel={(v) => clockOf(v, short)}
          xSpace={short ? 90 : 64}
          yLabel={(v, step, largest) => formatGeometryShort(v, step, largest)}
          series={[
            {
              label: 'equity',
              values: h.map((p) => geo(p.equity)),
              stroke: 'var(--buy-default)',
              fill: 'var(--buy-subtle)',
            },
            {
              label: 'start',
              values: h.map(() => (first === undefined ? null : geo(first.equity))),
              stroke: 'var(--text-muted)',
              width: 1,
              dash: [3, 3],
            },
          ]}
        />
      )}
    </section>
  );
}

/** The positions' IM, largest first (XM8-16): the gateway's per-position margins. */
function ImByInstrument({
  margins,
  market,
  d,
  portfolio,
}: {
  margins: readonly PositionMargin[];
  market: MarketStore;
  d: number | null;
  portfolio: boolean;
}) {
  if (portfolio) {
    return <span title={PORTFOLIO_TITLE}>Portfolio margin</span>;
  }
  const shown = margins.filter((m) => m.im > 0n);
  if (shown.length === 0 || d === null) return <>—</>;
  const sorted = [...shown].sort((a, b) => (a.im === b.im ? 0 : a.im > b.im ? -1 : 1));
  return (
    <>
      {sorted.map((m, n) => (
        <span key={m.instrument}>
          {n > 0 && ' · '}
          {market.instrument(m.instrument)?.symbol ?? String(m.instrument)} {showMoney(m.im, d)}
        </span>
      ))}
    </>
  );
}

function MarginHealth({ market, orders }: { market: MarketStore; orders: OrdersClient }) {
  useAccount(orders.account, 'collateral');
  useAccount(orders.account, 'liquidation');
  const c = orders.account.collateralView();
  const d = orders.account.decimals();
  const liq = orders.account.liquidationView();
  const h = c === null ? null : marginHealth(c);
  const label =
    h === null
      ? '—'
      : h.zone === 'none'
        ? 'No margin used'
        : `${h.zone[0]?.toUpperCase() ?? ''}${h.zone.slice(1)} ${h.ratio === null ? '' : `${showExact(h.ratio, 1)}×`}`;
  return (
    <section className={`${ui.panel} ${styles.side}`} aria-label="margin health">
      <div className={ui.panelHeader}>
        <h2 className={styles.h2}>Margin health</h2>
        <span className={ui.spacer} />
        <span className={`${ui.caption} ${ui.muted}`}>Collateral / MM</span>
        <span className={styles.health} data-zone={h?.zone ?? 'none'}>
          {label}
        </span>
      </div>
      <div className={styles.healthBar} aria-hidden="true">
        <span data-zone="liquidation" />
        <span data-zone="warning" />
        <span data-zone="healthy" />
        {h !== null && (
          <i
            style={{
              left: `${markerLeft(h)}%`,
            }}
          />
        )}
      </div>
      <div className={styles.healthScale}>
        <span>Liquidation &lt;1×</span>
        <span>Warning 1× to 2×</span>
        <span>Healthy ≥2×</span>
      </div>
      <dl className={styles.rows}>
        <div>
          <dt>IM / MM</dt>
          <dd className={ui.num}>
            {c === null || d === null ? '—' : `${showMoney(c.im, d)} / ${showMoney(c.mm, d)}`}
          </dd>
        </div>
        <div>
          <dt>IM by instrument</dt>
          <dd className={ui.num}>
            <ImByInstrument
              margins={c?.margins ?? []}
              market={market}
              d={d}
              portfolio={portfolioMargined(orders.account)}
            />
          </dd>
        </div>
        <div>
          <dt>Liquidation status</dt>
          <dd className={ui.num}>{liquidationText(liq)}</dd>
        </div>
      </dl>
    </section>
  );
}

type Kinds = 'all' | 'linear' | 'options';

const kindMatch =
  (k: Kinds) =>
  (i: Instrument | undefined): boolean =>
    k === 'all' ||
    (k === 'options' ? i?.kind === 'Option' : i !== undefined && i.kind !== 'Option');

/** Close all or Cancel all, with the in-app confirm. */
function Bulk({
  orders,
  market,
  kind,
  phase,
  match,
}: {
  orders: OrdersClient;
  market: MarketStore;
  kind: 'close' | 'cancel';
  phase: RunPhase;
  match: (i: Instrument | undefined) => boolean;
}) {
  useAccount(orders.account, 'session');
  const [confirm, setConfirm] = useState(false);
  const openerRef = useRef<HTMLButtonElement>(null);
  const [note, setNote] = useState<string | null>(null);
  const a = orders.account;
  const positions = a
    .positionList()
    .filter((p) => isPosition(p, market) && match(market.instrument(p.instrument)));
  const open = a.openOrders();
  const plan = closeAllPlan(positions, market);
  const sessionOpen = a.sessionState() === 'open';
  const entry = entryClosed(phase, undefined);
  const n = kind === 'close' ? plan.tickets.length : open.length;
  const why = !sessionOpen
    ? 'Open the order session first'
    : kind === 'close'
      ? (entry ?? (n === 0 ? nothingToClose(plan) : undefined))
      : n === 0
        ? 'No open order'
        : undefined;
  const label = kind === 'close' ? 'Close all' : `Cancel all ${String(n)}`;
  return (
    <>
      <button
        type="button"
        className={`${ui.button} ${ui.small} ${kind === 'cancel' ? styles.danger : ui.secondaryButton}`}
        disabled={why !== undefined}
        title={why}
        onClick={(e) => {
          openerRef.current = e.currentTarget;
          setNote(null);
          setConfirm(true);
        }}
      >
        {label}
      </button>
      {note !== null && (
        <span className={`${ui.caption} ${ui.muted}`} role="status">
          {note}
        </span>
      )}
      {confirm && why === undefined && (
        <div className={styles.confirm}>
          <ConfirmBar
            openerRef={openerRef}
            action={kind === 'close' ? 'Close all' : 'Cancel all'}
            text={
              kind === 'close'
                ? `Close ${String(n)} position${n === 1 ? '' : 's'} at market (IOC)?`
                : `Cancel ${String(n)} open order${n === 1 ? '' : 's'}?`
            }
            detail={kind === 'close' ? plan.skipped : []}
            onCancel={() => {
              setConfirm(false);
            }}
            onConfirm={() => {
              setConfirm(false);
              if (kind === 'close') {
                setNote(
                  `${String(orders.newOrders(plan.tickets))} of ${String(n)} close orders sent`,
                );
              } else {
                let sent = 0;
                for (const o of open) if (orders.cancel(o.orderId) !== null) sent += 1;
                setNote(`${String(sent)} of ${String(n)} cancels sent`);
              }
            }}
          />
        </div>
      )}
    </>
  );
}

function Tab({
  on,
  label,
  count,
  onClick,
  panel,
}: {
  on: boolean;
  label: string;
  count: number;
  onClick?: () => void;
  /** The tab panel it shows (a real tab only). */
  panel?: string;
}) {
  // A panel's title with its count, or a real tab when it has a sibling.
  if (onClick === undefined || panel === undefined) {
    return (
      // Named "Positions, 4" (not "Positions4", nor "Positions , 4" from a
      // hidden comma laid out as its own box).
      <h2 className={`${ui.tab} ${ui.tabHeading}`} aria-label={`${label}, ${String(count)}`}>
        {label}
        <span className={ui.tabCount}>{count}</span>
      </h2>
    );
  }
  return (
    <button type="button" className={ui.tab} {...tabProps(on, panel)} onClick={onClick}>
      {label}
      <span className={ui.tabCount}>{count}</span>
    </button>
  );
}

function PositionsPanel({
  orders,
  market,
  phase,
  onClose,
}: {
  orders: OrdersClient;
  market: MarketStore;
  phase: RunPhase;
  onClose: (id: InstrumentId, side: OrderSide, qty: Lots) => void;
}) {
  useAccount(orders.account, 'positions');
  const [kinds, setKinds] = useState<Kinds>('all');
  const match = kindMatch(kinds);
  const count = orders.account
    .positionList()
    .filter((p) => isPosition(p, market) && match(market.instrument(p.instrument))).length;
  return (
    <section className={`${ui.panel} ${styles.panel}`} aria-label="positions panel">
      <div className={ui.tabs}>
        <Tab on label="Positions" count={count} />
        <span className={ui.spacer} />
        <span role="group" aria-label="kind" className={styles.chips}>
          {(['all', 'linear', 'options'] as const).map((k) => (
            <button
              key={k}
              type="button"
              className={ui.chip}
              aria-pressed={kinds === k}
              onClick={() => {
                setKinds(k);
              }}
            >
              {k === 'all' ? 'All' : k === 'linear' ? 'Linear' : 'Options'}
            </button>
          ))}
        </span>
        <Bulk orders={orders} market={market} kind="close" phase={phase} match={match} />
      </div>
      <Positions orders={orders} market={market} onClose={onClose} wide match={match} />
      <p className={styles.footnote}>
        IM is the gateway's per-position margin at the last collateral view under the M2 rule; under
        the scenario rule the account is margined as one portfolio, with no per-position split.
        Positions carry lots only: avg entry and PnL are derived from fills and mark, an option's
        delta with Black-76 on its mark and forward, and the liquidation price is estimated for a
        lone futures or perpetual position.
      </p>
    </section>
  );
}

function OrdersPanel({
  orders,
  market,
  phase,
}: {
  orders: OrdersClient;
  market: MarketStore;
  phase: RunPhase;
}) {
  useAccount(orders.account, 'orders');
  useAccount(orders.account, 'events');
  const [tab, setTab] = useState<'open' | 'history'>('open');
  const panel = useId();
  return (
    <section className={`${ui.panel} ${styles.panel}`} aria-label="orders">
      <h2 className={ui.srOnly}>Orders</h2>
      <div className={ui.tabs}>
        <span
          role="tablist"
          aria-label="orders view"
          className={styles.tabGroup}
          onKeyDown={onTabKeys}
        >
          <Tab
            on={tab === 'open'}
            label="Open orders"
            count={orders.account.openOrders().length}
            panel={panel}
            onClick={() => {
              setTab('open');
            }}
          />
          <Tab
            on={tab === 'history'}
            label="Order history"
            count={orders.account.orderHistory().length}
            panel={panel}
            onClick={() => {
              setTab('history');
            }}
          />
        </span>
        <span className={ui.spacer} />
        {tab === 'open' && (
          <Bulk orders={orders} market={market} kind="cancel" phase={phase} match={() => true} />
        )}
      </div>
      <div
        id={panel}
        role="tabpanel"
        className={styles.tableScroll}
        aria-label={tab === 'open' ? 'orders: open' : 'orders: history'}
      >
        {tab === 'open' ? (
          <>
            <OpenOrders orders={orders} market={market} phase={phase} wide />
            <OpenTriggers orders={orders} market={market} />
          </>
        ) : (
          <OrderHistory orders={orders} market={market} />
        )}
      </div>
    </section>
  );
}

function FillsPanel({ market, orders }: { market: MarketClient; orders: OrdersClient }) {
  useAccount(orders.account, 'events');
  // The run's fills, not the newest kept (the list says what it shows).
  const n = orders.account.ledgerCount();
  const provisionalId = useId();
  return (
    <section className={`${ui.panel} ${styles.panel}`} aria-label="fills panel">
      <div className={ui.tabs}>
        <Tab on label="Fills" count={n} />
        <span className={ui.spacer} />
        {/* What the list covers, not a filter: the client holds this run's fills only. */}
        <span className={ui.chip} title="Fills of this run, as reported to this client">
          This run
        </span>
        <button
          type="button"
          className={ui.chip}
          disabled={orders.account.ledgerCount() === 0}
          aria-describedby={provisionalId}
          onClick={() => {
            downloadFillsCsv(orders, market.store, market.welcomeMessage()?.runId ?? '');
          }}
        >
          Export CSV
        </button>
        {/* The file name says it too (`-provisional.csv`). */}
        <span id={provisionalId} className={`${ui.caption} ${ui.secondary}`}>
          Provisional
          <span className={ui.srOnly}>{`: ${PROVISIONAL_EXPORT}`}</span>
        </span>
      </div>
      <Fills orders={orders} market={market.store} wide />
    </section>
  );
}

// Event kinds in words (the column is uppercased): "Order rejected", not
// a run-together enum name.
const REJECTED = {
  order: 'Order rejected',
  replace: 'Replace rejected',
  cancel: 'Cancel rejected',
  edge: 'Edge rejected',
  session: 'Session rejected',
} as const;

/** One line of the account timeline. */
export interface TimelineEvent {
  readonly t: bigint | null;
  readonly kind: string;
  readonly tone: 'buy' | 'sell' | 'neutral';
  readonly detail: string;
  /** A longer text for the detail's title (a reject's reason in plain words). */
  readonly title?: string | undefined;
  readonly key: string;
}

/** The account's events, newest first: fills, rejections, settlements, ADL closes and the liquidation state. */
/**
 * The health marker's place, in percent of the bar: with no ratio (no
 * maintenance margin) but liquidation due, the left end; otherwise where the
 * ratio puts it, in every zone.
 */
export function markerLeft(h: { ratio: Exact | null; zone: string }): string {
  return h.zone === 'liquidation' && h.ratio === null
    ? '0'
    : formatExact(healthPosition(h.ratio), 1);
}

export function accountTimeline(
  orders: OrdersClient,
  market: MarketStore,
  kept = 50,
): TimelineEvent[] {
  const a = orders.account;
  const d = a.decimals();
  const out: TimelineEvent[] = [];
  for (const f of a.fillList()) {
    const i = market.instrument(f.instrument);
    out.push({
      t: f.t,
      kind: 'Fill',
      tone: 'neutral',
      key: `f${f.acctSeq.toString()}`,
      detail: `${f.orderId.toString()} ${nameOf(f.side).toUpperCase()} ${i ? showQuantity(f.qty, i.lot) : f.qty.toString()} @ ${i ? showPrice(f.price, i.tick) : f.price.toString()}${f.liquidity === undefined ? '' : ` ${f.liquidity}`}`,
    });
  }
  // A rejection's key is its own fields, not its place in the list: a new
  // rejection does not shift the keys of the ones already shown.
  const seen = new Map<string, number>();
  for (const r of a.rejectionList()) {
    const base = `r${r.kind}:${r.clOrdId.toString()}:${r.orderId.toString()}:${r.t === null ? '-' : r.t.toString()}`;
    const n = seen.get(base) ?? 0;
    seen.set(base, n + 1);
    out.push({
      t: r.t,
      kind: REJECTED[r.kind],
      tone: 'sell',
      key: n === 0 ? base : `${base}#${String(n)}`,
      detail: `${typeof r.reason === 'string' ? rejectLine(r.reason, r.text) : `unknown ${r.reason.unknown}`}${r.orderId === 0n ? '' : ` · order ${r.orderId.toString()}`}`,
    });
  }
  for (const s of a.settlements()) {
    out.push({
      t: s.t,
      kind: 'Settled',
      tone: 'neutral',
      key: `st${s.seq.toString()}:${String(s.instrument)}`,
      detail: settledText(market, s, d),
    });
  }
  for (const x of a.adlCloses()) {
    const i = market.instrument(x.instrument);
    out.push({
      t: x.t,
      kind: 'ADL close',
      tone: 'sell',
      key: `a${x.acctSeq.toString()}`,
      detail: adlText(x, i, d),
    });
  }
  // Triggers the venue cancelled when their order session closed (a reconnect closes it).
  for (const n of a.triggerEvents()) {
    if (n.what !== 'cancelled' || n.reason !== 'sessionClosed') continue;
    out.push({
      t: n.t,
      kind: 'Trigger cancelled',
      tone: 'sell',
      key: `tc${n.acctSeq.toString()}`,
      detail: noteText(market, n),
    });
  }
  const liq = a.liquidationView();
  if (liq !== null) {
    out.push({
      t: liq.t,
      kind: 'Liquidation',
      tone: 'sell',
      key: 'liq',
      detail: liquidationText(liq),
    });
  }
  out.sort((x, y) => (x.t === y.t ? 0 : x.t === null ? 1 : y.t === null ? -1 : x.t > y.t ? -1 : 1));
  const session = a.currentSession();
  if (session !== null) {
    out.push({
      t: null,
      kind: 'Session',
      tone: 'neutral',
      key: 's',
      detail: `session ${String(session)} · acct ${String(orders.accountId() ?? '—')} · COD ${nameOf(a.sessionCod() ?? 'none')}`,
    });
  }
  return out.slice(0, kept);
}

function Timeline({ orders, market }: { orders: OrdersClient; market: MarketStore }) {
  const events = useAccount(orders.account, 'events');
  const liq = useAccount(orders.account, 'liquidation');
  const session = useAccount(orders.account, 'session');
  const instruments = useStoreKey(market, 'instruments');
  // Built and sorted once per change of what it reads, not on every render.
  const list = useMemo(
    () => accountTimeline(orders, market),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- the versions are the stores' change signals
    [orders, market, events, liq, session, instruments],
  );
  return (
    <section className={`${ui.panel} ${styles.side}`} aria-label="account events">
      <h2 className={`${ui.panelHeader} ${styles.h2}`}>Account events</h2>
      <KeptNote
        shown={orders.account.rejectionList().length}
        total={orders.account.rejectionCount()}
      />
      {list.length === 0 ? (
        <p className={ui.empty}>
          {orders.account.historyLoaded() ? 'No account events yet.' : HISTORY_NOT_LOADED}
        </p>
      ) : (
        <ol className={styles.timeline}>
          {list.map((e) => (
            <li key={e.key}>
              <span className={styles.timelineTime}>
                {e.t === null ? '' : formatSimTime(e.t).slice(11, 19)}
              </span>
              <span>
                <span className={styles.eventChip} data-tone={e.tone}>
                  {e.kind}
                </span>
                <span className={styles.timelineDetail} title={e.title}>
                  {e.detail}
                </span>
              </span>
            </li>
          ))}
        </ol>
      )}
    </section>
  );
}

export function Portfolio({
  market,
  orders,
  phase,
  onClose,
}: {
  market: MarketClient;
  orders: OrdersClient;
  phase: RunPhase;
  onClose: (id: InstrumentId, side: OrderSide, qty: Lots) => void;
}) {
  const store = market.store;
  // The previous run's verification, as `runStatus` carries it.
  useStoreKey(store, 'run');
  if (orders.accountId() === null) {
    return (
      <main className={styles.screen}>
        <p className={ui.empty}>The operator token has no account: no portfolio.</p>
      </main>
    );
  }
  return (
    <main className={styles.screen} aria-label="portfolio">
      <div className={styles.mainColumn}>
        <h1 className={ui.srOnly}>Portfolio</h1>
        <PreviousRunNote previous={store.runStatus()?.previous} />
        <Summary market={market} orders={orders} />
        <PositionsPanel orders={orders} market={store} phase={phase} onClose={onClose} />
        <OrdersPanel orders={orders} market={store} phase={phase} />
        <FillsPanel market={market} orders={orders} />
      </div>
      {/* It scrolls on its own: a Tab stop with a name (Safari does not make one). */}
      <div
        className={styles.sideColumn}
        tabIndex={0}
        role="region"
        aria-label="account health and events"
      >
        <EquityCurve orders={orders} />
        <MarginHealth market={store} orders={orders} />
        <Timeline orders={orders} market={store} />
      </div>
    </main>
  );
}
