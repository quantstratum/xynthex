import { useState } from 'react';
import { formatSpeed, publishedFromWire, showExact } from '../units';
import ui from '../ui/ui.module.css';
import { grouped } from './api';
import {
  accountsOf,
  count,
  FAMILIES,
  liquidationOf,
  money,
  perSecond,
  phaseText,
  shortId,
  sum,
  timeLeft,
  total,
  verificationText,
  xyz,
  type BookKind,
  type Live,
  type Reading,
  type Run,
  type Venue,
} from './venue';
import { Facts, NoRun, VenueHead, Waiting, WithVenue } from './venueParts';
import styles from './Admin.module.css';

const BOOKS: Readonly<Record<BookKind, string>> = {
  spot: 'XYZ spot',
  perpetual: 'XYZ-PERP',
  future: 'Futures',
  option: 'Options',
};

export function Overview({ live }: { live: Live }) {
  return (
    <>
      <VenueHead title="Overview" live={live} />
      <WithVenue live={live}>
        {(r) =>
          r.now.run === null || r.now.venue === null ? (
            <NoRun of={r} />
          ) : (
            <Body reading={r} run={r.now.run} venue={r.now.venue} />
          )
        }
      </WithVenue>
    </>
  );
}

interface Item {
  readonly title: string;
  readonly why: string;
  readonly href: string;
  readonly go: string;
}
interface Alert extends Item {
  readonly bad: boolean;
}

/** The name of an account, and where its detail is. */
function subject(venue: Venue, id: number) {
  const name = venue.actors.find((a) => a.id === id)?.name;
  return {
    name: name ?? `Account ${String(id)}`,
    href: `#${name === undefined ? 'accounts' : 'actors'}/${String(id)}`,
    go: name === undefined ? 'Open account' : 'Open actor',
  };
}

/** Who was liquidated in the run, last first. It stays: one may take a second. */
export function liquidationsOf(venue: Venue): readonly Item[] {
  return (venue.accounts ?? [])
    .flatMap(({ id, liquidated }) => (liquidated === null ? [] : { id, liquidated }))
    .sort((a, b) => b.liquidated.at - a.liquidated.at)
    .map(({ id, liquidated }) => {
      const { name, href, go } = subject(venue, id);
      const { title, why } = liquidationOf(name, liquidated);
      const times =
        liquidated.count === 1 ? '' : ` It is the last of ${grouped(liquidated.count)}.`;
      return { title, why: `${why}${times}`, href, go };
    });
}

/** What an administrator should look at, worst first. */
export function alertsOf(run: Run, venue: Venue): readonly Alert[] {
  const out: Alert[] = [];
  for (const a of venue.accounts ?? []) {
    if (a.state === 'healthy') continue;
    const { name, href, go } = subject(venue, a.id);
    const bad = a.state === 'default';
    out.push({
      bad,
      title: `${name} is ${bad ? 'in default' : 'reduce only'}`,
      why: bad
        ? `Its cash or its equity is negative. Equity ${money(a.equity)} USDC.`
        : `Its collateral is under the maintenance margin. Equity ${money(a.equity)} USDC.`,
      href,
      go,
    });
  }
  const failed = run.verifyMismatch ?? 0;
  if (run.previous?.verification === 'mismatch' || failed > 0)
    out.push({
      bad: true,
      title: `${failed > 1 ? `${String(failed)} saved runs do` : 'A saved run does'} not replay to ${failed > 1 ? 'their' : 'its'} records`,
      why: 'The verification computed another result than the run recorded.',
      href: '#run',
      go: 'Open run control',
    });
  return out.sort((a, b) => (a.bad === b.bad ? 0 : a.bad ? -1 : 1));
}

/** The items shown at first. */
const SHOWN = 5;

/** What to look at, each with where; the kind is of an alert alone. */
function Items({ of }: { of: readonly (Item & { readonly bad?: boolean })[] }) {
  const [every, setEvery] = useState(false);
  return (
    <>
      <ul className={styles.alerts}>
        {of.slice(0, every ? undefined : SHOWN).map((a) => (
          <li key={a.title}>
            {a.bad !== undefined && (
              <span className={`${ui.badge} ${a.bad ? styles.badgeError : styles.badgeWarn}`}>
                {a.bad ? 'Error' : 'Warning'}
              </span>
            )}
            <span className={styles.alertText}>
              <span>{a.title}</span>
              <span className={`${ui.caption} ${ui.muted}`}>{a.why}</span>
            </span>
            <a
              className={`${ui.button} ${ui.secondaryButton} ${ui.small} ${styles.link}`}
              href={a.href}
            >
              {a.go}
            </a>
          </li>
        ))}
      </ul>
      {of.length > SHOWN && (
        <div className={styles.note}>
          <button
            type="button"
            className={`${ui.button} ${ui.ghostButton} ${ui.small}`}
            aria-expanded={every}
            onClick={() => {
              setEvery(!every);
            }}
          >
            {every ? 'Show fewer' : `Show ${String(of.length - SHOWN)} more`}
          </button>
        </div>
      )}
    </>
  );
}

/** How many accounts are in a state, and the way to them; none has no way. */
const Risky = ({ n, what }: { n: number; what: string }) =>
  n === 0 ? (
    '0'
  ) : (
    <a
      className={styles.figureLink}
      href="#accounts/at-risk"
      aria-label={`${grouped(n)} ${what}: open the accounts at risk`}
    >
      {grouped(n)}
    </a>
  );

function Body({ reading, run, venue }: { reading: Reading; run: Run; venue: Venue }) {
  const { before, now } = reading;
  const accounts = venue.accounts ?? [];
  const byId = accountsOf(venue);
  const actorIds = new Set(venue.actors.map((a) => a.id));
  const outside = accounts.filter((a) => !actorIds.has(a.id));
  const alerts = alertsOf(run, venue);
  const liquidated = liquidationsOf(venue);
  const books = venue.books ?? [];
  const state = (s: string) => accounts.filter((a) => a.state === s).length;
  const known = venue.accounts !== undefined;
  return (
    <>
      <Waiting run={run} />
      {alerts.length > 0 && (
        <section className={`${styles.panel} ${styles.attention}`} aria-label="Needs attention">
          <h2 className={`${ui.heading} ${styles.cardTitle}`}>
            Needs attention
            <span className={`${ui.badge} ${styles.badgeWarn}`}>
              {`${String(alerts.length)} ${alerts.length === 1 ? 'item' : 'items'}`}
            </span>
          </h2>
          <Items of={alerts} />
        </section>
      )}
      {liquidated.length > 0 && (
        <section className={styles.panel} aria-label="Liquidated in this run">
          <h2 className={`${ui.heading} ${styles.cardTitle}`}>Liquidated in this run</h2>
          <Items of={liquidated} />
        </section>
      )}
      <div className={styles.cards}>
        <section className={styles.panel}>
          <h2 className={`${ui.heading} ${styles.cardTitle}`}>Run</h2>
          <Facts
            rows={[
              ['Phase', phaseText(run)],
              ['Time left', timeLeft(run, reading.at) ?? '—'],
              ['Speed', run.k === undefined ? '—' : formatSpeed(publishedFromWire(run.k))],
              [
                'Previous run',
                run.previous === undefined ? '—' : verificationText(run.previous.verification),
              ],
              ['Run id', shortId(run.runId)],
            ]}
          />
        </section>
        <section className={styles.panel}>
          <h2 className={`${ui.heading} ${styles.cardTitle}`}>Accounts</h2>
          <Facts
            rows={[
              ['Registered', grouped(now.users.length)],
              ['In this run', known ? grouped(outside.length) : '—'],
              ['Connected', known ? grouped(outside.filter((a) => a.sessions > 0).length) : '—'],
              ['Open sessions', known ? grouped(outside.reduce((n, a) => n + a.sessions, 0)) : '—'],
              [
                'Their live orders',
                known ? count(String(total(outside.map((a) => a.openOrders)))) : '—',
              ],
            ]}
          />
        </section>
        <section className={styles.panel}>
          <h2 className={`${ui.heading} ${styles.cardTitle}`}>Risk</h2>
          <Facts
            rows={[
              [
                'In default',
                known ? <Risky key="default" n={state('default')} what="in default" /> : '—',
              ],
              [
                'Reduce only',
                known ? <Risky key="reduceOnly" n={state('reduceOnly')} what="reduce only" /> : '—',
              ],
              [
                'Liquidations, run',
                venue.liquidations === undefined ? '—' : count(venue.liquidations),
              ],
              [
                'Open interest',
                known
                  ? `${showExact(sum(books.flatMap((b) => b.openInterest ?? [])), 2)} XYZ`
                  : '—',
              ],
              [
                'Arbitrage packages',
                run.arbitrage === undefined
                  ? '—'
                  : `${count(run.arbitrage.executed)} of ${count(run.arbitrage.started)}`,
              ],
            ]}
          />
        </section>
      </div>
      <section className={styles.panel}>
        <h2 className={`${ui.heading} ${styles.cardTitle}`}>
          Market
          <span className={`${ui.caption} ${ui.muted}`}>
            {venue.index === undefined
              ? 'Waiting for the first second of the run'
              : `Index ${money(venue.index)} · ${grouped(books.reduce((n, b) => n + b.instruments, 0))} instruments`}
          </span>
        </h2>
        {books.length > 0 && (
          <table className={`${ui.table} ${styles.table}`}>
            <thead>
              <tr>
                <th className={ui.text}>Book</th>
                <th>Instruments</th>
                <th>Live orders</th>
                <th>Orders/s</th>
                <th>Trades, run</th>
                <th>Volume, run</th>
                <th>Open interest</th>
              </tr>
            </thead>
            <tbody>
              {books.map((b) => (
                <tr key={b.kind}>
                  <td className={ui.text}>{BOOKS[b.kind]}</td>
                  <td data-label="Instruments">{b.instruments}</td>
                  <td data-label="Live orders">{count(b.openOrders)}</td>
                  <td data-label="Orders/s">
                    {perSecond(venue, before, (v) =>
                      (v.books ?? []).filter((x) => x.kind === b.kind).map((x) => x.orders),
                    )}
                  </td>
                  <td data-label="Trades">{count(b.trades)}</td>
                  <td data-label="Volume">{`${xyz(b.volume)} XYZ`}</td>
                  <td data-label="Open interest">
                    {b.openInterest === null ? 'n/a' : `${xyz(b.openInterest)} XYZ`}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </section>
      <section className={styles.panel}>
        <h2 className={`${ui.heading} ${styles.cardTitle}`}>
          Actors
          <span className={`${ui.caption} ${ui.muted}`}>
            {`${grouped(venue.actors.length)} in this run`}
          </span>
          <span className={ui.spacer} />
          <a
            className={`${ui.button} ${ui.secondaryButton} ${ui.small} ${styles.link}`}
            href="#actors"
          >
            Open actors
          </a>
        </h2>
        <div className={styles.tiles}>
          {FAMILIES.map((f) => {
            const of = venue.actors.filter((a) => a.family === f.id);
            const ids = new Set(of.map((a) => a.id));
            const live = total(of.flatMap((a) => byId.get(a.id)?.openOrders ?? []));
            return (
              <div key={f.id} className={styles.tile}>
                <span className={`${ui.label} ${ui.secondary}`}>{f.label}</span>
                <span className={ui.num}>{of.length}</span>
                <span className={`${ui.caption} ${ui.muted}`}>
                  {known
                    ? `${perSecond(venue, before, (v) =>
                        (v.accounts ?? []).filter((a) => ids.has(a.id)).map((a) => a.orders),
                      )} orders/s · ${count(String(live))} live`
                    : '—'}
                </span>
              </div>
            );
          })}
        </div>
      </section>
    </>
  );
}
