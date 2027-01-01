import { useEffect, useRef, useState, type RefObject } from 'react';
import { onTabKeys, tabProps } from '../ui/tabs';
import ui from '../ui/ui.module.css';
import { grouped, messageOf, utc } from './api';
import { Drawer } from './Drawer';
import {
  accountsOf,
  activityFacts,
  count,
  hedgeFacts,
  liquidationFacts,
  money,
  netText,
  readAccount,
  rests,
  sideText,
  targetOf,
  whyIdle,
  xyz,
  type Account,
  type AccountDetail,
  type AccountState,
  type Live,
  type Position,
  type Reading,
  type User,
  type Venue,
  type VenueState,
} from './venue';
import { BetweenRuns, Facts, Net, Pnl, StateBadge, VenueHead, WithVenue } from './venueParts';
import styles from './Admin.module.css';

const PANEL = 'accounts-panel';
/** The rows shown at once, and how many each "Show more" adds. */
const PAGE = 50;

/** Each is in the address too: "#accounts/at-risk". */
type Tab = 'all' | 'google' | 'temporary' | 'connected' | 'at-risk';
/** Each with what it says while it has no account. */
const TABS: readonly {
  readonly id: Tab;
  readonly label: string;
  readonly none: string;
  readonly when: string;
}[] = [
  {
    id: 'all',
    label: 'All',
    none: 'No accounts yet',
    when: 'An account appears here when somebody signs in to the exchange.',
  },
  {
    id: 'google',
    label: 'Google',
    none: 'No Google accounts yet',
    when: 'An account appears here when somebody signs in with Google.',
  },
  {
    id: 'temporary',
    label: 'Temporary',
    none: 'No temporary accounts yet',
    when: 'An account appears here when somebody starts with a temporary one.',
  },
  {
    id: 'connected',
    label: 'Connected',
    none: 'No accounts connected',
    when: 'An account is here while its owner has the exchange open.',
  },
  {
    id: 'at-risk',
    label: 'At risk',
    none: 'No accounts at risk',
    when: "An account is here while it is in default or reduce only, an actor's too.",
  },
];

/** What the address asks for: a tab, or an account by its number. */
function askedOf(hash: string): { readonly tab: Tab; readonly number: string } {
  const target = targetOf(hash) ?? '';
  const tab = TABS.find((t) => t.id === target)?.id;
  return tab === undefined ? { tab: 'all', number: target } : { tab, number: '' };
}

interface Row {
  readonly id: number;
  /** `null`: an account of the deployment's configuration. */
  readonly user: User | null;
  /** The actor whose account it is; `null`: somebody's. */
  readonly actor: string | null;
  /** `undefined`: not in this run. */
  readonly account: Account | undefined;
}

/** Everyone's accounts but the actors', connected first and then the last seen. */
export function rowsOf(state: VenueState): readonly Row[] {
  const accounts = accountsOf(state.venue);
  const known = new Set((state.venue?.actors ?? []).map((a) => a.id));
  const rows: Row[] = state.users.map((user) => ({
    id: user.account,
    user,
    actor: null,
    account: accounts.get(user.account),
  }));
  for (const u of state.users) known.add(u.account);
  for (const account of accounts.values())
    if (!known.has(account.id)) rows.push({ id: account.id, user: null, actor: null, account });
  const on = (r: Row) => ((r.account?.sessions ?? 0) > 0 ? 1 : 0);
  return rows.sort(
    (a, b) => on(b) - on(a) || (b.user?.lastSeenAt ?? 0) - (a.user?.lastSeenAt ?? 0) || a.id - b.id,
  );
}

/** Every account of the state, the actors' last. */
function everyOf(state: VenueState): readonly Row[] {
  const names = new Map((state.venue?.actors ?? []).map((a) => [a.id, a.name]));
  const rows = [...rowsOf(state)];
  const known = new Set(rows.map((r) => r.id));
  for (const account of accountsOf(state.venue).values())
    if (!known.has(account.id))
      rows.push({ id: account.id, user: null, actor: names.get(account.id) ?? null, account });
  return rows;
}

/**
 * The accounts in default and then the reduce only ones, as they are now: one
 * liquidated and healthy again is not here. The actors' are, since the
 * overview counts them.
 */
export function atRiskOf(state: VenueState): readonly Row[] {
  const every = everyOf(state);
  const at = (s: AccountState) => every.filter((r) => r.account?.state === s);
  return [...at('default'), ...at('reduceOnly')];
}

const typeText = ({ user, actor }: Row) =>
  actor !== null
    ? 'Actor'
    : user === null
      ? 'Configured'
      : user.kind === 'google'
        ? 'Google'
        : 'Temporary';

/** Seconds since, in its largest unit. */
export function ago(secs: number): string {
  if (secs < 60) return 'now';
  if (secs < 3600) return `${String(Math.floor(secs / 60))} min`;
  if (secs < 86_400) return `${String(Math.floor(secs / 3600))} h`;
  return `${String(Math.floor(secs / 86_400))} d`;
}

export function Accounts({ live, onError }: { live: Live; onError: (e: unknown) => boolean }) {
  return (
    <>
      <VenueHead title="Accounts" live={live} />
      <WithVenue live={live}>{(r) => <Between reading={r} onError={onError} />}</WithVenue>
    </>
  );
}

/** Between two runs the last one's figures stay, and it says so. */
function Between({ reading, onError }: { reading: Reading; onError: (e: unknown) => boolean }) {
  const { now: state, at } = reading;
  const [last, setLast] = useState(state.venue);
  if (state.venue !== null && state.venue !== last) setLast(state.venue);
  const over = state.venue === null;
  return (
    <>
      {over && <BetweenRuns of={reading} figures={last !== null} />}
      <Body
        state={over ? { ...state, venue: last } : state}
        over={over}
        at={at}
        onError={onError}
      />
    </>
  );
}

function Body({
  state,
  over,
  at,
  onError,
}: {
  state: VenueState;
  /** No run is live. */
  over: boolean;
  at: number;
  onError: (e: unknown) => boolean;
}) {
  const all = rowsOf(state);
  const risky = atRiskOf(state);
  // Opened from an alert, on the account it is about: "#accounts/100001"; or
  // from the overview, on a tab.
  const [first] = useState(() => askedOf(location.hash));
  const [tab, setTab] = useState(first.tab);
  const [search, setSearch] = useState(first.number);
  const [limit, setLimit] = useState(PAGE);
  /** Its number, as the address has it. */
  const [chosen, setChosen] = useState<string | null>(first.number === '' ? null : first.number);
  /** The row's button that opened the drawer; none when the address did. */
  const opener = useRef<HTMLElement | null>(null);
  // Another address of this section: a link, or the browser's Back.
  useEffect(() => {
    const onHash = () => {
      if (location.hash.split('/')[0] !== '#accounts') return;
      const asked = askedOf(location.hash);
      opener.current = null;
      setTab(asked.tab);
      setSearch(asked.number);
      setLimit(PAGE);
      setChosen(asked.number === '' ? null : asked.number);
    };
    window.addEventListener('hashchange', onHash);
    return () => {
      window.removeEventListener('hashchange', onHash);
    };
  }, []);
  const rows = useRef<HTMLTableSectionElement>(null);
  /** The first row "Show more" brings, which the focus goes to. */
  const firstNew = useRef<number | null>(null);
  useEffect(() => {
    const at = firstNew.current;
    firstNew.current = null;
    if (at !== null) rows.current?.rows[at]?.querySelector('button')?.focus();
  }, [limit]);
  const wanted = search.trim();
  const inTab = (of: Tab): readonly Row[] =>
    of === 'at-risk'
      ? risky
      : of === 'all'
        ? all
        : all.filter((r) =>
            of === 'connected' ? (r.account?.sessions ?? 0) > 0 : r.user?.kind === of,
          );
  const here = inTab(tab);
  const found = here.filter((r) => String(r.id).includes(wanted));
  const isOpen = (r: Row) => String(r.id) === chosen;
  const open = everyOf(state).find(isOpen);
  // An empty tab is no search without a result.
  const empty = TABS.find((t) => t.id === (all.length === 0 && tab !== 'at-risk' ? 'all' : tab));
  const nothing = here.length === 0;
  // Before the first second of a run nobody knows: that is not "none".
  const unknown = state.venue?.accounts === undefined;
  const actors = new Map((state.venue?.actors ?? []).map((a) => [a.id, a]));
  return (
    <div className={styles.split}>
      <section className={styles.panel} aria-label="Accounts">
        <div
          className={`${ui.tabs} ${styles.tabs}`}
          role="tablist"
          aria-label="Accounts"
          onKeyDown={onTabKeys}
        >
          {TABS.map((t) => (
            <button
              key={t.id}
              type="button"
              className={ui.tab}
              {...tabProps(tab === t.id, PANEL)}
              onClick={() => {
                setTab(t.id);
                setLimit(PAGE);
                // In the address, to come back to; a tab is no step of the history.
                history.replaceState(
                  history.state,
                  '',
                  t.id === 'all' ? '#accounts' : `#accounts/${t.id}`,
                );
              }}
            >
              {t.label}
              <span className={ui.tabCount}>
                {t.id === 'at-risk' && unknown ? '—' : inTab(t.id).length}
              </span>
            </button>
          ))}
        </div>
        <div id={PANEL} role="tabpanel" className={styles.tabPanel}>
          <div className={styles.filters}>
            <span className={`${ui.inputBox} ${styles.textBox} ${styles.search}`}>
              <input
                className={styles.textInput}
                type="search"
                inputMode="numeric"
                aria-label="Account number"
                placeholder="Account number"
                value={search}
                onChange={(e) => {
                  setSearch(e.target.value);
                  setLimit(PAGE);
                }}
              />
            </span>
          </div>
          {found.length === 0 ? (
            <div className={styles.state}>
              <div className={ui.heading}>
                {!nothing
                  ? 'No accounts match'
                  : tab === 'at-risk' && unknown
                    ? 'Not known yet'
                    : empty?.none}
              </div>
              <p className={`${ui.label} ${ui.muted} ${styles.flat}`}>
                {!nothing
                  ? 'Look for another number or choose another tab.'
                  : tab === 'at-risk' && unknown
                    ? 'The margin of the accounts comes with the first second of a run.'
                    : empty?.when}
              </p>
            </div>
          ) : (
            <table className={`${ui.table} ${styles.table}`}>
              <thead>
                <tr>
                  <th className={ui.text}>Account</th>
                  <th className={ui.text}>Type</th>
                  <th className={ui.text}>Margin</th>
                  <th>Equity, USDC</th>
                  <th>Positions</th>
                  <th>Live orders</th>
                  <th>Trades, run</th>
                  <th>Sessions</th>
                  <th>Last seen</th>
                </tr>
              </thead>
              <tbody ref={rows}>
                {found.slice(0, limit).map((r) => (
                  <tr key={r.id} data-chosen={isOpen(r) || undefined}>
                    <td className={ui.text}>
                      <button
                        type="button"
                        className={`${styles.rowLink} ${ui.num}`}
                        aria-expanded={isOpen(r)}
                        onClick={(e) => {
                          opener.current = e.currentTarget;
                          setChosen(isOpen(r) ? null : String(r.id));
                        }}
                      >
                        {r.id}
                      </button>{' '}
                      <span className={`${ui.caption} ${ui.muted}`}>
                        {r.actor ?? r.user?.email ?? ''}
                      </span>
                    </td>
                    <td className={ui.text}>{typeText(r)}</td>
                    <td className={ui.text}>
                      {r.account === undefined ? (
                        <span className={ui.badge}>{over ? 'No run' : 'Not in this run'}</span>
                      ) : (
                        <span className={styles.status}>
                          <StateBadge of={r.account} />
                          {r.account.liquidated !== null && (
                            <span className={`${ui.caption} ${ui.secondary}`}>
                              {r.account.liquidated.outcome === null
                                ? 'In liquidation'
                                : 'Liquidated in this run'}
                            </span>
                          )}
                        </span>
                      )}
                    </td>
                    <td data-label="Equity">
                      {r.account === undefined ? '—' : money(r.account.equity)}
                    </td>
                    <td data-label="Positions">
                      {r.account?.hedge === true && (
                        <span className={`${ui.caption} ${ui.secondary}`}>Hedge </span>
                      )}
                      {r.account?.positions ?? '—'}
                    </td>
                    <td data-label="Live orders">
                      {r.account === undefined
                        ? '—'
                        : rests(actors.get(r.id))
                          ? count(r.account.openOrders)
                          : 'n/a'}
                    </td>
                    <td data-label="Trades">
                      {r.account?.trades === undefined ? '—' : count(r.account.trades)}
                    </td>
                    <td data-label="Sessions">{r.account?.sessions ?? '—'}</td>
                    <td data-label="Last seen">
                      {r.user === null
                        ? 'n/a'
                        : ago(Math.max(0, Math.floor(at / 1000) - r.user.lastSeenAt))}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {found.length > limit && (
            <div className={`${styles.note} ${styles.older}`}>
              <span className={`${ui.caption} ${ui.muted}`}>
                {`${grouped(limit)} of ${grouped(found.length)}`}
              </span>
              <button
                type="button"
                className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
                onClick={() => {
                  firstNew.current = limit;
                  setLimit(limit + PAGE);
                }}
              >
                Show more
              </button>
            </div>
          )}
        </div>
      </section>
      {open !== undefined && (
        <AccountDrawer
          key={open.id}
          row={open}
          venue={state.venue}
          over={over}
          at={at}
          onError={onError}
          openerRef={opener}
          onClose={() => {
            setChosen(null);
          }}
        />
      )}
    </div>
  );
}

/** A position's size, and under it what it was opened at and what it makes. */
const Held = ({ of }: { of: Position }) => (
  <>
    <Net of={of.quantity} />
    <div className={`${ui.caption} ${ui.muted}`}>
      {`Entry ${of.entryPrice === null ? '—' : money(of.entryPrice)}`}
    </div>
    <div className={`${ui.caption} ${ui.muted}`}>
      uPnL {of.upnl === null ? '—' : <Pnl of={of.upnl} />}
    </div>
  </>
);

function AccountDrawer({
  row,
  venue,
  over,
  at,
  onError,
  openerRef,
  onClose,
}: {
  row: Row;
  venue: Venue | null;
  /** No run is live. */
  over: boolean;
  /** The reading's instant: the positions are read again with each one. */
  at: number;
  onError: (e: unknown) => boolean;
  openerRef: RefObject<HTMLElement | null>;
  onClose: () => void;
}) {
  const { id, user, actor, account } = row;
  const here = account !== undefined;
  const of = venue?.actors.find((a) => a.id === id);
  const idle =
    over || of === undefined || account === undefined || venue?.off?.includes(id) === true
      ? null
      : whyIdle(of, account);
  const [detail, setDetail] = useState<AccountDetail | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  useEffect(() => {
    if (!here || over) return;
    let current = true;
    readAccount(id).then(
      (d) => {
        if (!current) return;
        setDetail(d);
        setFailed(null);
      },
      (e: unknown) => {
        if (current && !onError(e)) setFailed(messageOf(e));
      },
    );
    return () => {
      current = false;
    };
  }, [id, here, over, at, onError]);
  const about = [
    typeText(row),
    ...(user === null
      ? actor === null
        ? []
        : [actor]
      : [user.email ?? 'no email', `since ${utc(user.createdAt).slice(0, 10)}`]),
  ];
  return (
    <Drawer title={String(id)} caption={about.join(' · ')} openerRef={openerRef} onClose={onClose}>
      {account === undefined ? (
        <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
          {over
            ? 'No run is live now.'
            : 'This account is not in this run. It joins when its owner opens the exchange.'}
        </p>
      ) : (
        <>
          <Facts
            rows={[
              ['Balance', `${money(account.cash)} USDC`],
              ['XYZ held', `${xyz(account.base)} XYZ`],
              ['Equity', `${money(account.equity)} USDC`],
              ['Trading PnL, run', <Pnl key="trading" of={account.trading} />],
              ['Equity change, run', <Pnl key="pnl" of={account.change} />],
              ['Volume, run', `${xyz(account.volume)} XYZ`],
              ['Net delta, XYZ', <Net key="net" of={account.net} />],
              ...hedgeFacts(of, account),
              ...activityFacts(of, account),
              ...liquidationFacts(account.liquidated),
              ['Open sessions', grouped(account.sessions)],
              ['Position mode', account.hedge ? 'Hedge' : 'One way'],
            ]}
          />
          {idle !== null && <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>{idle}</p>}
          <p className={`${ui.caption} ${ui.muted} ${styles.flat}`}>
            Trading PnL leaves out what the price did to the XYZ the account started the run with;
            the equity change has it. {netText(account)}
          </p>
          <h3 className={`${ui.overline} ${ui.muted} ${styles.flat}`}>Positions, XYZ</h3>
          {detail !== null && failed !== null && (
            <p role="alert" className={`${ui.caption} ${styles.warn} ${styles.flat}`}>
              {`Not updating: these are the last ones read. ${failed}`}
            </p>
          )}
          {detail === null ? (
            <p
              className={`${ui.caption} ${ui.muted} ${styles.flat}`}
              role={failed === null ? 'status' : 'alert'}
            >
              {failed ?? 'Loading positions…'}
            </p>
          ) : detail.positions.length === 0 ? (
            <p className={`${ui.caption} ${ui.muted} ${styles.flat}`}>No open positions.</p>
          ) : (
            <Facts
              rows={detail.positions.map((p) => {
                const name = `${p.symbol} · ${sideText(p)}`;
                return [name, <Held key={name} of={p} />] as const;
              })}
            />
          )}
        </>
      )}
    </Drawer>
  );
}
