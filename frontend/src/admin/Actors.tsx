import { useState } from 'react';
import { onTabKeys, tabProps } from '../ui/tabs';
import ui from '../ui/ui.module.css';
import { grouped } from './api';
import { Drawer } from './Drawer';
import {
  accountsOf,
  count,
  FAMILIES,
  xyz,
  type Account,
  type Actor,
  type Family,
  type Live,
  type Venue,
} from './venue';
import { Facts, Net, NoRun, Pnl, StateBadge, VenueHead, WithVenue } from './venueParts';
import styles from './Admin.module.css';

const PANEL = 'actors-panel';

/** The books a family's actors can be narrowed to, by the words of `book`. */
const BOOKS: readonly { readonly label: string; readonly has: (a: Actor) => boolean }[] = [
  { label: 'All', has: () => true },
  { label: 'Spot', has: (a) => /spot/i.test(a.book) },
  { label: 'Futures', has: (a) => /future/i.test(a.book) },
  { label: 'Perp', has: (a) => /perp/i.test(a.book) },
  { label: 'Options', has: (a) => /option/i.test(a.book) },
];

export function Actors({ live }: { live: Live }) {
  return (
    <>
      <VenueHead title="Actors" live={live} />
      <WithVenue live={live}>
        {(r) => (r.now.venue === null ? <NoRun /> : <Body venue={r.now.venue} />)}
      </WithVenue>
    </>
  );
}

function Body({ venue }: { venue: Venue }) {
  const [family, setFamily] = useState<Family>('marketMaker');
  const [book, setBook] = useState('All');
  const [chosen, setChosen] = useState<number | null>(null);
  const accounts = accountsOf(venue);
  const inFamily = venue.actors.filter((a) => a.family === family);
  const has = BOOKS.find((b) => b.label === book)?.has ?? (() => true);
  const shown = inFamily.filter(has);
  const open = shown.find((a) => a.id === chosen);
  return (
    <div className={styles.split}>
      <section className={styles.panel} aria-label="Actors">
        <div className={ui.tabs} role="tablist" aria-label="Family" onKeyDown={onTabKeys}>
          {FAMILIES.map((f) => (
            <button
              key={f.id}
              type="button"
              className={ui.tab}
              {...tabProps(family === f.id, PANEL)}
              onClick={() => {
                setFamily(f.id);
                setBook('All');
                setChosen(null);
              }}
            >
              {f.label}
              <span className={ui.tabCount}>
                {venue.actors.filter((a) => a.family === f.id).length}
              </span>
            </button>
          ))}
        </div>
        <div id={PANEL} role="tabpanel" className={styles.tabPanel}>
          <div role="group" aria-label="Book" className={`${styles.filters} ${styles.chips}`}>
            {BOOKS.map((b) => (
              <button
                key={b.label}
                type="button"
                className={`${ui.chip} ${ui.chipWord}`}
                aria-pressed={book === b.label}
                onClick={() => {
                  setBook(b.label);
                }}
              >
                {`${b.label} ${grouped(inFamily.filter(b.has).length)}`}
              </button>
            ))}
          </div>
          {shown.length === 0 ? (
            <div className={styles.state}>
              <div className={ui.heading}>No actors here</div>
              <p className={`${ui.label} ${ui.muted} ${styles.flat}`}>
                No actor of this family works on that book in this run.
              </p>
            </div>
          ) : (
            <table className={`${ui.table} ${styles.table}`}>
              <thead>
                <tr>
                  <th className={ui.text}>Actor</th>
                  <th className={ui.text}>Type</th>
                  <th className={ui.text}>Book</th>
                  <th className={ui.text}>Margin</th>
                  <th>Live orders</th>
                  <th>Net position, XYZ</th>
                  <th>PnL, run</th>
                  <th>Volume, XYZ</th>
                </tr>
              </thead>
              <tbody>
                {shown.map((a) => {
                  const of = accounts.get(a.id);
                  return (
                    <tr key={a.id} data-chosen={a.id === chosen || undefined}>
                      <td className={ui.text}>
                        <button
                          type="button"
                          className={styles.rowLink}
                          aria-expanded={a.id === chosen}
                          onClick={() => {
                            setChosen(a.id === chosen ? null : a.id);
                          }}
                        >
                          {a.name}
                        </button>
                      </td>
                      <td className={`${ui.text} ${ui.secondary}`}>{a.kind}</td>
                      <td className={ui.text} data-label="Book">
                        {a.book}
                      </td>
                      <td className={ui.text}>
                        <StateBadge of={of} />
                      </td>
                      <td data-label="Live orders">
                        {of === undefined ? '—' : count(of.openOrders)}
                      </td>
                      <td data-label="Net position">
                        {of === undefined ? '—' : <Net of={of.net} />}
                      </td>
                      <td data-label="PnL">{of === undefined ? '—' : <Pnl of={of.change} />}</td>
                      <td data-label="Volume">{of === undefined ? '—' : xyz(of.volume)}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
          <p className={`${ui.caption} ${ui.muted} ${styles.note}`}>
            Net position adds futures, perpetual and options; XYZ held as spot is not in it. PnL is
            the equity since the run opened, in USDC.
          </p>
        </div>
      </section>
      {open !== undefined && (
        <ActorDrawer
          key={open.id}
          of={open}
          account={accounts.get(open.id)}
          onClose={() => {
            setChosen(null);
          }}
        />
      )}
    </div>
  );
}

function ActorDrawer({
  of,
  account,
  onClose,
}: {
  of: Actor;
  account: Account | undefined;
  onClose: () => void;
}) {
  return (
    <Drawer
      title={of.name}
      caption={`${of.kind} · ${of.book} · account ${String(of.id)}`}
      onClose={onClose}
    >
      <Facts
        rows={
          account === undefined
            ? [['Account', 'No data yet']]
            : [
                ['Live orders', count(account.openOrders)],
                ['Orders, run', count(account.orders)],
                ['Rejected, run', count(account.rejected)],
                ['Open positions', grouped(account.positions)],
                ['PnL, run', <Pnl key="pnl" of={account.change} />],
              ]
        }
      />
      <h3 className={`${ui.overline} ${ui.muted} ${styles.flat}`}>Parameters</h3>
      {of.params.length === 0 ? (
        <p className={`${ui.caption} ${ui.muted} ${styles.flat}`}>
          It uses the exchange's built in settings.
        </p>
      ) : (
        <Facts
          rows={of.params.map(
            (p) => [p.name, p.unit === '' ? p.value : `${p.value} ${p.unit}`] as const,
          )}
        />
      )}
      <p className={`${ui.caption} ${ui.muted} ${styles.flat}`}>
        Read only: the parameters of this run, as it started.
      </p>
    </Drawer>
  );
}
