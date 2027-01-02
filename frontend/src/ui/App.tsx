import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { isSealRefusal, persistentFault } from '../client/connection';
import type { MarketClient } from '../client/market';
import type { OrdersClient } from '../client/orders';
import { keepServerClock } from '../client/serverClock';
import { readStatus } from '../client/status';
import { entryClosed, runPhase } from '../store/run';
import { u64FromWire, type Lots, type Ticks } from '../units';
import type { InstrumentId } from '../wire/messages';
import type { OrderSide } from '../wire/orders';
import { useWatchSet } from './Chain';
import { chainExpiry, CompactChain, OptionsChain } from './OptionsChain';
import { optionExpiries } from './chainRows';
import { Portfolio } from './Portfolio';
import { AdlNotice } from './AdlNotice';
import { LostTriggers } from './OpenTriggers';
import {
  useCompact,
  usePhone,
  usePublicStatus,
  useReconnectOnStart,
  useStartingHold,
  useStoreKey,
} from './hooks';
import { OrderBook } from './OrderBook';
import { readRoute, writeRoute, type Route, type Screen } from './selection';
import { NavRail, TopBar, type View } from './Shell';
import { NoSessionNotice } from './NoSession';
import { installReveal } from './reveal';
import { Tape } from './Tape';
import {
  notifyIfLive,
  ReconnectBanner,
  RunChangeNotice,
  SealingModal,
  StaleBadge,
  StartingOverlay,
} from './RunStates';
import { byExpiry, settledKey, settledText, settledTotal } from './settledText';
import type { SettledRow } from '../wire/orders';
import type { AuthPublicConfig, AuthUser } from '../client/auth';
import { AccountModal } from './AccountModal';
import { SiteFooter } from './SiteFooter';
import { PhoneTradeBar } from './PhoneTradeBar';
import { AccountTabs, Collateral, TicketPanel, useAccount, type Prefill } from './Trading';
import styles from './App.module.css';
import { importPart, StalePart } from './staleBuild';
import ui from './ui.module.css';
import tradingStyles from './Trading.module.css';

// The charts load on their own (lightweight-charts and uPlot are most of
// the bundle): the login screen and the first paint do not wait for them.
const CandleChart = lazy(() =>
  importPart(() => import('./chart/CandleChart')).then((m) => ({
    default: m.CandleChart,
  })),
);

export interface AppProps {
  readonly market: MarketClient;
  readonly orders: OrdersClient;
  /** Close both connections, forget the token and go back to the login card. */
  readonly onLogout?: () => void;
  /** Cookie-authenticated public user profile, when signed in via `xynthex-auth`. */
  readonly authUser?: AuthUser | null;
  /** Public auth capabilities and protocol endpoints. */
  readonly authConfig?: AuthPublicConfig | null;
  /** Called when the user updates their profile inside the Account modal. */
  readonly onAuthUserChange?: (u: AuthUser) => void;
}

/** The connected application: the Trading frame of the design (XM8-02). */
export function App({
  market,
  orders,
  onLogout,
  authUser = null,
  authConfig = null,
  onAuthUserChange,
}: AppProps) {
  const store = market.store;
  const [accountModalOpen, setAccountModalOpen] = useState(false);
  // What the route names: a symbol, or an old link's run-local id until it resolves.
  const [chosen, setChosen] = useState<Pick<Route, 'symbol' | 'id'>>(() => {
    const r = readRoute(location.hash);
    return { symbol: r.symbol, id: r.id };
  });
  const [view, setViewState] = useState<View>(() => readRoute(location.hash).screen);
  // The route as last written (the hash), read by the navigation callbacks.
  const route = useRef<Route>({ ...chosen, screen: view });
  // Set by a move to another screen, until that screen is drawn.
  const moved = useRef(false);
  const [pickedExpiry, setPickedExpiry] = useState<bigint | null>(null);
  const [prefill, setPrefill] = useState<(Prefill & { id: InstrumentId }) | null>(null);
  useStoreKey(store, 'connection');
  useStoreKey(store, 'run');
  useStoreKey(store, 'instruments');
  const defaultId = store.instrumentList().find((i) => i.kind === 'Perpetual')?.id ?? null;
  // With nothing chosen yet, the perpetual (the design's default screen). A
  // symbol is this run's instrument of that name, or none until the run
  // lists it: never whatever now has the id it had in another run.
  const selected =
    chosen.symbol !== null
      ? (store.instrumentBySymbol(chosen.symbol)?.id ?? null)
      : (chosen.id ?? defaultId);
  // An old link's `#i=`, once this run defines the id: from then on the
  // route names its symbol (the entry is rewritten, not pushed).
  const linkedSymbol =
    chosen.symbol === null && chosen.id !== null ? store.instrument(chosen.id)?.symbol : undefined;
  if (linkedSymbol !== undefined) setChosen({ symbol: linkedSymbol, id: null });
  useEffect(() => {
    const r = route.current;
    if (chosen.symbol === null || r.symbol !== null || r.id === null) return;
    route.current = { ...r, symbol: chosen.symbol, id: null };
    history.replaceState(null, '', writeRoute(route.current));
  }, [chosen.symbol]);
  // A run change: an old link's id not yet resolved may name another
  // contract in the new run, so it is dropped; a pending prefill names an
  // id of the old run, so it goes too. A symbol stays: the new run's
  // instrument of that name is selected once it is listed.
  useEffect(
    () =>
      market.onNewRun(() => {
        setPrefill(null);
        if (route.current.symbol !== null || route.current.id === null) return;
        route.current = { ...route.current, id: null };
        history.replaceState(null, '', writeRoute(route.current));
        setChosen({ symbol: null, id: null });
      }),
    [market],
  );
  // The stream state only, not every delta of the selected book (one
  // update re-renders one row, plan row 18).
  useStoreKey(store, selected === null ? 'none' : `state:${selected}`);
  useStoreKey(store, selected === null ? 'none' : `instrument:${selected}`);

  // A focused table cell is never left under a sticky column or out of its box.
  useEffect(() => installReveal(document), []);
  useEffect(() => {
    market.watch('definitions');
    market.watch('reference');
  }, [market]);

  useEffect(() => {
    if (selected === null) return;
    market.watchInstrument(selected);
    return () => {
      market.unwatchInstrument(selected);
    };
  }, [market, selected]);

  // An edited link or Back / Forward changes `#s=` (or an old `#i=`): follow it.
  useEffect(() => {
    const follow = () => {
      const r = readRoute(location.hash);
      const named = r.symbol !== null || r.id !== null;
      route.current = named ? r : { ...route.current, screen: r.screen };
      if (named) setChosen({ symbol: r.symbol, id: r.id });
      setViewState(r.screen);
    };
    window.addEventListener('hashchange', follow);
    window.addEventListener('popstate', follow);
    return () => {
      window.removeEventListener('hashchange', follow);
      window.removeEventListener('popstate', follow);
    };
  }, []);

  // The screen and the instrument live in the hash: a reload or a link
  // opens the same screen (`#s=XYZ-20270105-1000-C&v=chain`).
  // One place writes the hash, once per move. A new screen is a history
  // entry (Back returns to the screen before); a new instrument on the same
  // screen replaces the entry.
  const navigate = useCallback(
    (id: InstrumentId | null, screen: Screen) => {
      const was = route.current;
      // The route keeps the symbol: the id is only this run's name for it.
      const symbol = id === null ? null : (store.instrument(id)?.symbol ?? null);
      const next: Route =
        id === null
          ? { ...was, screen }
          : symbol !== null
            ? { symbol, id: null, screen }
            : { symbol: null, id, screen };
      route.current = next;
      const hash = writeRoute(next);
      if (next.screen !== was.screen) {
        history.pushState(null, '', hash);
        moved.current = true;
      } else history.replaceState(null, '', hash);
      if (id !== null) setChosen({ symbol: next.symbol, id: next.id });
      setViewState(next.screen);
    },
    [store],
  );
  // A screen opens at its top (QA N151): on a phone the page itself scrolls,
  // and kept the screen before's place. Back and Forward are left to the
  // browser, which restores the entry's own.
  useLayoutEffect(() => {
    if (!moved.current) return;
    moved.current = false;
    document.documentElement.scrollTop = 0;
  }, [view]);
  const select = useCallback(
    (id: InstrumentId) => {
      navigate(id, route.current.screen);
    },
    [navigate],
  );
  const setView = useCallback(
    (v: Screen) => {
      navigate(null, v);
    },
    [navigate],
  );

  const input = {
    welcomed: market.welcomeMessage() !== null,
    definitions: store.definitionsState(),
    sealed: store.runStatus()?.sealed ?? null,
    ended: store.runEnded(),
  };
  // Between runs the stream is down or ended: the public status says when the next one starts.
  // While the run is starting it is read too: only it says what the start waits for
  // (`waitingFor`, a verification backlog), which the WS runStatus does not carry.
  const startingNow = runPhase({ ...input, runPhase: store.runStatus()?.phase }) === 'starting';
  const publicStatus = usePublicStatus(
    store.connectionState() !== 'open' || store.runEnded() || startingNow,
    undefined,
    undefined,
    market.welcomeMessage()?.runId ?? null,
  );
  // The status says the next run is up while the stream is still down: reconnect now.
  const retryNow = useCallback(() => {
    market.retryNow();
    orders.retryNow();
  }, [market, orders]);
  useReconnectOnStart(
    publicStatus?.phase,
    store.connectionState() !== 'open',
    retryNow,
    persistentFault(market.lastFault()),
  );
  const extra = { runPhase: store.runStatus()?.phase, publicPhase: publicStatus?.phase ?? null };
  const reached = runPhase({ ...input, ...extra });
  const phase = runPhase({ ...input, ...extra, liveBefore: market.liveBefore() });
  // A run's end or start covers the app with its dialog.
  const covered = phase === 'sealing' || phase === 'starting';
  const holding = useStartingHold(phase);
  const compact = useCompact();
  const phone = usePhone();
  useEffect(() => {
    if (reached === 'live') market.noteLive();
    notifyIfLive(phase);
  }, [market, reached, phase]);
  // The run's countdown is on the server's clock: this one may be set meanwhile.
  useEffect(() => keepServerClock(() => void readStatus()), []);
  // The order session the last run ended with reopens once this run is live.
  const liveRunId = phase === 'live' ? (market.welcomeMessage()?.runId ?? null) : null;
  useEffect(() => {
    if (liveRunId !== null) orders.runLive(liveRunId);
  }, [orders, liveRunId]);
  const stale = store.connectionState() !== 'open';
  const instrument = selected === null ? undefined : store.instrument(selected);
  const closed = entryClosed(phase, instrument?.status);
  // A linked symbol or id the run does not list (`#s=XYZ-OLD`, `#i=99999`),
  // once the definitions are in; before that the screen says it is loading,
  // not "no instrument".
  const defsLive = store.definitionsState() === 'live';
  const linkName = chosen.symbol ?? (chosen.id === null ? null : String(chosen.id));
  const unknownName = linkName !== null && instrument === undefined && defsLive ? linkName : null;
  const loading = instrument === undefined && !defsLive;
  // Set by "Go to <default>": once that instrument has resolved, focus the
  // order ticket (the skip link's target) or, with no ticket (no account, no
  // session), the Trade heading. Cleared either way, so it never fires later.
  const focusTicket = useRef(false);
  useEffect(() => {
    if (!focusTicket.current || instrument === undefined) return;
    focusTicket.current = false;
    (document.getElementById('order-ticket') ?? document.getElementById('trade-title'))?.focus();
  });
  // On arrival (Connect, or a reload): the login form that held focus is
  // gone, so focus goes to the view's heading, never the page. Once, and
  // only while nothing else took focus.
  // The heading may come a few renders later (the instruments load): it is
  // looked for each frame, for up to 5 s. Anything else taking focus first
  // ends the look: the Starting overlay, for one, sends focus back to the
  // top of the page itself when it closes (the next Tab is the skip link).
  useEffect(() => {
    let frame = 0;
    const started = Date.now();
    let done = false;
    const stop = () => {
      done = true;
    };
    document.addEventListener('focusin', stop, true);
    const look = () => {
      const active = document.activeElement;
      if (done || (active !== null && active !== document.body)) return;
      const heading = document.querySelector<HTMLElement>('main h1');
      if (heading !== null) {
        if (!heading.hasAttribute('tabindex')) heading.tabIndex = -1;
        heading.focus({ preventScroll: true });
        return;
      }
      if (Date.now() - started < 5000) frame = requestAnimationFrame(look);
    };
    look();
    return () => {
      cancelAnimationFrame(frame);
      document.removeEventListener('focusin', stop, true);
    };
  }, []);
  // The top bar's instrument picker, opened from the unknown-instrument card.
  const openPickerRef = useRef<(() => void) | null>(null);
  const missing = loading ? 'Loading the instruments…' : 'Select an instrument.';
  // Each prefill is one event: a fresh number, dropped once a ticket applies
  // it, so a remounted ticket (another instrument and back) never sees it again.
  const prefillSeq = useRef(0);
  const nextPrefill = useCallback(() => {
    prefillSeq.current += 1;
    return prefillSeq.current;
  }, []);
  const prefillApplied = useCallback((n: number) => {
    setPrefill((p) => (p !== null && p.n === n ? null : p));
  }, []);
  const pick = useCallback(
    (price: Ticks) => {
      if (selected !== null) setPrefill(() => ({ n: nextPrefill(), id: selected, price }));
    },
    [selected, nextPrefill],
  );
  const close = useCallback(
    (id: InstrumentId, side: OrderSide, qty: Lots) => {
      navigate(id, 'trade');
      setPrefill(() => ({ n: nextPrefill(), id, side, qty, close: true }));
    },
    [navigate, nextPrefill],
  );
  // A click on a chain price: select the contract, prefill side and price.
  const trade = useCallback(
    (id: InstrumentId, side: OrderSide, price: Ticks) => {
      setPrefill(() => ({ n: nextPrefill(), id, side, price }));
    },
    [nextPrefill],
  );
  // The phone's Buy and Sell: the ticket, on that side.
  const toTicket = useCallback(
    (side: OrderSide) => {
      if (selected !== null) setPrefill(() => ({ n: nextPrefill(), id: selected, side }));
      const ticket = document.getElementById('order-ticket');
      ticket?.focus({ preventScroll: true });
      ticket?.scrollIntoView({ block: 'start' });
    },
    [selected, nextPrefill],
  );
  const trading = orders.accountId() !== null;
  const shownExpiry = chainExpiry(
    store,
    selected,
    pickedExpiry,
    optionExpiries(store.instrumentList()),
  );

  return (
    <div className={styles.app} data-focus-root>
      {/* The first Tab stop on Trade: past the bars and the chart, to the ticket.
          Not under a run's dialog: the ticket is inert there. */}
      {view === 'trade' && trading && instrument !== undefined && !covered && (
        <a
          href="#order-ticket"
          className={ui.skipLink}
          onClick={(e) => {
            // The hash is the route: move the focus, not the location.
            e.preventDefault();
            document.getElementById('order-ticket')?.focus();
          }}
        >
          Skip to order ticket
        </a>
      )}
      <HeldWatch market={market} orders={orders} />
      <TopBar
        market={market}
        orders={orders}
        selected={selected}
        onSelect={select}
        openPickerRef={openPickerRef}
        phase={holding ? 'starting' : phase}
        screen={view}
        chainExpiry={view === 'chain' ? shownExpiry : null}
        publicStatus={publicStatus}
        {...(onLogout === undefined ? {} : { onLogout })}
        guest={authUser?.kind === 'guest'}
        {...(authUser === null
          ? {}
          : {
              onOpenAccount: () => {
                setAccountModalOpen(true);
              },
            })}
      />
      {accountModalOpen && authUser !== null && (
        <AccountModal
          user={authUser}
          authConfig={authConfig}
          orders={orders}
          xyzQuantum={market.welcomeMessage()?.xyzQuantum ?? null}
          onUserChange={(u) => {
            onAuthUserChange?.(u);
          }}
          onClose={() => {
            setAccountModalOpen(false);
          }}
        />
      )}
      {phase === 'sealing' && (
        <SealingModal market={market} orders={orders} selected={selected} status={publicStatus} />
      )}
      {phase === 'starting' && (
        <StartingOverlay
          market={market}
          orders={orders}
          selected={selected}
          status={publicStatus}
        />
      )}
      <div>
        {phase !== 'sealing' && <ReconnectBanner market={market} orders={orders} />}
        {phase !== 'sealing' && <RunChangeNotice orders={orders} />}
        <AdlNotice orders={orders} market={store} hidden={phase === 'sealing'} />
        <NoSessionNotice
          orders={orders}
          phase={phase}
          ticket={
            view === 'chain'
              ? instrument?.kind === 'Option'
              : view !== 'portfolio' && unknownName === null && instrument !== undefined
          }
        />
        {phase !== 'sealing' && <LostTriggers orders={orders} market={market.store} />}
      </div>
      {/* Under a modal overlay the app is inert: no focus, no clicks (the top bar stays, for logout). */}
      <div className={styles.body} inert={covered}>
        <NavRail view={view} onView={setView} />
        {view === 'chain' ? (
          <OptionsChain
            market={market}
            orders={orders}
            selected={selected}
            onSelect={select}
            onTrade={trade}
            picked={pickedExpiry}
            onPick={setPickedExpiry}
            ticket={
              trading && instrument?.kind === 'Option' ? (
                <section
                  className={tradingStyles.entry}
                  aria-label="order entry"
                  id="chain-ticket"
                  tabIndex={-1}
                >
                  <TicketPanel
                    key={instrument.id}
                    orders={orders}
                    instrument={instrument}
                    market={store}
                    closed={closed}
                    phase={phase}
                    prefill={prefill !== null && prefill.id === instrument.id ? prefill : undefined}
                    onPrefillApplied={prefillApplied}
                    variant="chain"
                  />
                </section>
              ) : null
            }
          />
        ) : view === 'portfolio' ? (
          <Portfolio market={market} orders={orders} phase={phase} onClose={close} />
        ) : unknownName !== null ? (
          <main className={`${ui.panel} ${styles.unknown}`} aria-label="trade">
            <h1 className={ui.title}>Instrument {unknownName} is not in this run</h1>
            <p className={ui.secondary}>
              The link names an instrument this run does not list. Pick one, or go to the default.
            </p>
            <span className={ui.dialogActions}>
              {defaultId !== null && (
                <button
                  type="button"
                  className={ui.button}
                  onClick={() => {
                    // The card goes with its button: the focus goes to the
                    // ticket, the skip link's target, once it is there.
                    focusTicket.current = true;
                    select(defaultId);
                  }}
                >
                  Go to {store.instrument(defaultId)?.symbol ?? 'the default'}
                </button>
              )}
              <button
                type="button"
                className={`${ui.button} ${ui.secondaryButton}`}
                onClick={() => {
                  openPickerRef.current?.();
                }}
              >
                Choose an instrument
              </button>
            </span>
          </main>
        ) : (
          <main className={styles.tradeMain} aria-label="trade">
            {/* The columns are the grid's items (nth-child in the compact layout): the headings sit inside them. */}
            <div className={styles.column}>
              <h1 id="trade-title" className={ui.srOnly} tabIndex={-1}>
                Trade
              </h1>
              <Notices market={market} />
              <SettledNotice
                orders={orders}
                market={market}
                returnFocus={() => document.getElementById('trade-title')?.focus()}
              />
              <div className={styles.chartPanel} data-stale={stale}>
                <h2 className={ui.srOnly}>Chart</h2>
                <span className={styles.staleAt}>
                  <StaleBadge store={store} />
                </span>
                {instrument === undefined ? (
                  <section className={ui.panel} style={{ height: '100%' }}>
                    <p className={ui.empty}>{missing}</p>
                  </section>
                ) : (
                  <StalePart what="The chart">
                    <Suspense fallback={<p className={ui.empty}>Loading the chart</p>}>
                      {/* Keyed by symbol (XM9-M1b): the chart stays across runs and
                        pages back into the earlier runs' stored bars. */}
                      <CandleChart
                        key={instrument.symbol}
                        store={store}
                        orders={orders}
                        id={instrument.id}
                      />
                    </Suspense>
                  </StalePart>
                )}
              </div>
              {instrument?.kind === 'Option' && (
                <section className={`${ui.panel} ${styles.optionChain}`}>
                  <CompactChain
                    key={instrument.expiry.toString()}
                    market={market}
                    orders={orders}
                    expiry={instrument.expiry}
                    selected={instrument.id}
                    onSelect={select}
                    onTrade={trade}
                  />
                </section>
              )}
              {trading && (
                <div className={styles.accountPanel}>
                  <h2 className={ui.srOnly}>Account</h2>
                  <AccountTabs
                    orders={orders}
                    market={store}
                    selected={selected}
                    onClose={close}
                    phase={phase}
                    collapsible={compact}
                  />
                </div>
              )}
            </div>
            <div className={styles.column}>
              {instrument === undefined ? (
                <section className={ui.panel}>
                  <p className={ui.empty}>
                    {loading ? 'Loading the instruments…' : 'No instrument.'}
                  </p>
                </section>
              ) : (
                <>
                  <h2 className={ui.srOnly}>Order book</h2>
                  <OrderBook
                    store={store}
                    id={instrument.id}
                    onPick={pick}
                    {...(trading ? { orders } : {})}
                    {...(compact
                      ? {
                          trades: (
                            <Tape
                              store={store}
                              id={instrument.id}
                              {...(trading ? { orders } : {})}
                            />
                          ),
                        }
                      : {})}
                  />
                  {!compact && (
                    <div className={styles.wideTape}>
                      <Tape store={store} id={instrument.id} {...(trading ? { orders } : {})} />
                    </div>
                  )}
                </>
              )}
            </div>
            <div className={`${styles.column} ${styles.ticketColumn}`}>
              {trading ? (
                <>
                  <section
                    className={tradingStyles.entry}
                    aria-label="order entry"
                    id="order-ticket"
                    tabIndex={-1}
                  >
                    <h2 className={ui.srOnly}>Order ticket</h2>
                    <TicketPanel
                      key={instrument?.id ?? -1}
                      orders={orders}
                      instrument={instrument}
                      market={store}
                      closed={closed}
                      phase={phase}
                      prefill={
                        prefill !== null && prefill.id === instrument?.id ? prefill : undefined
                      }
                      onPrefillApplied={prefillApplied}
                    />
                  </section>
                  <Collateral
                    orders={orders}
                    market={store}
                    xyzQuantum={market.welcomeMessage()?.xyzQuantum ?? null}
                  />
                </>
              ) : (
                <section className={`${ui.panel} ${styles.noEntry}`}>
                  <p className={ui.empty}>The operator token has no account: no order entry.</p>
                </section>
              )}
            </div>
            {/* Last, after the three columns (the grid places them by position). */}
            <p className={styles.printOnly}>
              The order ticket and the stop form are not printed: this is a view of the market and
              the account.
            </p>
          </main>
        )}
      </div>
      <SiteFooter compact />
      {phone && view === 'trade' && trading && instrument !== undefined && phase !== 'sealing' && (
        <PhoneTradeBar ticketId="order-ticket" onSide={toTicket} />
      )}
    </div>
  );
}

/**
 * A kept market fault in words: what happened, the raw reason, then what
 * the client is doing about it. A decode or stale fault is kept for 10 s
 * after the stream is back, so `open` says "recovered" rather than
 * "reconnecting".
 */
export function faultText(fault: string, open = false): string {
  const doing = open ? 'recovered' : 'reconnecting with backoff';
  const frame = /^undecodable frame: (.*)$/s.exec(fault);
  if (frame !== null) {
    return `Market data: a message could not be read (${frame[1] ?? ''}); ${doing}.`;
  }
  if (/^stale\b/.test(fault)) {
    return `Market data: the stream went quiet (no message for 3 heartbeats); ${doing}.`;
  }
  return `fault: ${fault}`;
}

/** Where a dismissed settlement notice is remembered, per run and expiry. */
/** The newest settlement `seq` dismissed in a run: one key per run. */
const MARK = 'xynthex.settledSeen.';
/** XM8-18's keys, one per dismissed expiry: `<prefix><run>.<seq>`. */
const OLD = 'xynthex.settledDismissed.';
/** The expiries the notice lists; older ones are counted (Account events has them). */
export const NOTICE_EXPIRIES = 5;

/**
 * The run's dismissed mark: its own key, or (once) the newest of XM8-18's
 * per expiry keys of the run, so an expiry seen then does not come back,
 * nor any older one. XM8-18's keys of every run are dropped as they are
 * read, and the marks of other runs on a Dismiss.
 */
export function readSettledMark(run: string): bigint | null {
  try {
    const ls = window.localStorage;
    const own = ls.getItem(MARK + run);
    let mark = own === null ? null : u64FromWire(own);
    const old: string[] = [];
    for (let i = 0; i < ls.length; i++) {
      const k = ls.key(i);
      if (k?.startsWith(OLD) === true) old.push(k);
    }
    for (const k of old) {
      const rest = k.slice(OLD.length);
      const dot = rest.lastIndexOf('.');
      if (rest.slice(0, dot) === run && /^\d+$/.test(rest.slice(dot + 1))) {
        const seq = u64FromWire(rest.slice(dot + 1));
        if (mark === null || seq > mark) mark = seq;
      }
      ls.removeItem(k);
    }
    if (mark !== null && own !== mark.toString()) ls.setItem(MARK + run, mark.toString());
    return mark;
  } catch {
    // Storage refused, or a value not ours: nothing dismissed.
    return null;
  }
}

function writeSettledMark(run: string, seq: bigint): void {
  try {
    const ls = window.localStorage;
    const others: string[] = [];
    for (let i = 0; i < ls.length; i++) {
      const k = ls.key(i);
      if (k?.startsWith(MARK) === true && k !== MARK + run) others.push(k);
    }
    for (const k of others) ls.removeItem(k);
    ls.setItem(MARK + run, seq.toString());
  } catch {
    // Storage refused (private mode, full): dismissed for this page only.
  }
}

/**
 * The account's settlements not yet dismissed (XM8-18, XM8-23), in one
 * notice: each expiry (one `seq`) newest first, an expiry that closed
 * several positions as its count and total cash over its rows. Dismiss
 * covers every expiry shown: the run's newest dismissed `seq` is kept in
 * `localStorage`, so a reload shows none of them again, nor any older one;
 * a later expiry shows anew. Nothing shows before the order session names
 * its run. The newest five expiries are listed, the rest counted. The
 * Account events keep the rows. After Dismiss the focus goes to
 * `returnFocus` (the notice is gone, and the page start is no place).
 */
export function SettledNotice({
  orders,
  market,
  returnFocus,
}: {
  orders: OrdersClient;
  market: MarketClient;
  returnFocus?: () => void;
}) {
  useAccount(orders.account, 'events');
  useAccount(orders.account, 'session');
  // The run the settlements belong to: the order session's, not the
  // market's (whose welcome may come later, or already be a new run's).
  const run = orders.runId();
  const stored = useMemo(() => (run === null ? null : readSettledMark(run)), [run]);
  const [local, setLocal] = useState<{ run: string; seq: bigint } | null>(null);
  if (run === null) return null;
  const own = local?.run === run ? local.seq : null;
  const mark = own === null ? stored : stored === null || own > stored ? own : stored;
  const groups = byExpiry(orders.account.settlements()).filter(
    (g) => mark === null || (g[0]?.seq ?? 0n) > mark,
  );
  const newest = groups[0]?.[0]?.seq;
  if (newest === undefined) return null;
  const shown = groups.slice(0, NOTICE_EXPIRIES);
  const earlier = groups.length - shown.length;
  const d = orders.account.decimals();
  const expiry = (rows: readonly SettledRow[]) =>
    rows.length === 1 ? (
      settledText(market.store, rows[0] as SettledRow, d)
    ) : (
      <>
        {settledTotal(rows, d)}
        <ul>
          {rows.map((s) => (
            <li key={settledKey(s)}>{settledText(market.store, s, d)}</li>
          ))}
        </ul>
      </>
    );
  return (
    <div className={`${ui.notice} ${styles.settledNotice}`} role="status">
      {shown.length === 1 && earlier === 0 ? (
        <div>{expiry(shown[0] as readonly SettledRow[])}</div>
      ) : (
        <ul>
          {shown.map((g) => (
            <li key={String(g[0]?.seq)}>{expiry(g)}</li>
          ))}
          {earlier > 0 && (
            <li>
              And {earlier} earlier {earlier === 1 ? 'expiry' : 'expiries'}, in Account events.
            </li>
          )}
        </ul>
      )}{' '}
      <button
        type="button"
        className={`${ui.button} ${ui.small}`}
        onClick={() => {
          // Everything up to the newest expiry listed: what is on screen.
          writeSettledMark(run, newest);
          setLocal({ run, seq: newest });
          returnFocus?.();
        }}
      >
        Dismiss
      </button>
    </div>
  );
}

/** A fault that only carries a seal refusal (`server error: RunEnded…`). */
export const isSealFault = (fault: string): boolean =>
  isSealRefusal(fault.replace(/^server error: /, ''));

/** The run ended, or the market client recovered from a fault. */
function Notices({ market }: { market: MarketClient }) {
  const store = market.store;
  useStoreKey(store, 'run');
  useStoreKey(store, 'connection');
  const last = market.lastFault();
  // A seal refusal is the run's end, which the notice and the sealing card
  // already say: not a fault to show raw.
  const fault = last !== null && isSealFault(last) ? null : last;
  const open = store.connectionState() === 'open';
  const text = fault === null ? '' : faultText(fault, open);
  return (
    <>
      {/* Always mounted and filled later, so a new fault is announced: a
          live region that arrives with its text is often skipped. */}
      <span className={ui.srOnly} role="status">
        {text}
      </span>
      {(store.runEnded() || fault !== null) && (
        <div className={ui.notice}>
          {store.runEnded() && (
            <strong role="alert">
              The run has ended: the market is closed; waiting for the next run.
            </strong>
          )}
          {fault !== null && (
            <span className={styles.error} aria-hidden="true" title="last protocol fault">
              {text}
            </span>
          )}
        </div>
      )}
    </>
  );
}

/**
 * Every instrument with a position or an open order stays watched, so its
 * row keeps a live mark, notional and uPnL whichever instrument is shown.
 * A child that renders nothing: an account report re-renders only it.
 */
function HeldWatch({ market, orders }: { market: MarketClient; orders: OrdersClient }) {
  useAccount(orders.account, 'positions');
  useAccount(orders.account, 'orders');
  const held = new Set<InstrumentId>();
  for (const p of orders.account.positionRows()) if (p.lots !== 0n) held.add(p.instrument);
  for (const o of orders.account.openOrders()) held.add(o.instrument);
  // Primary: a position or an open order is the user's own instrument.
  useWatchSet(
    market,
    [...held].sort((a, b) => a - b),
    'primary',
  );
  return null;
}
