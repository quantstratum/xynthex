import { Fragment, useEffect, useRef, useState, type RefObject } from 'react';
import { Icon } from '../ui/Icon';
import ui from '../ui/ui.module.css';
import {
  auditCsvUrl,
  grouped,
  listAdministrators,
  messageOf,
  readAudit,
  sentence,
  utc,
  type AuditArea,
  type AuditEntry,
  type AuditFilter,
  type AuditPage,
  type RosterChange,
} from './api';
import { changedOf, cutText, movedOf, partsOf, summary } from './changes';
import { Drawer } from './Drawer';
import { LoadError, Loading } from './parts';
import { TYPES } from './roster';
import { Facts } from './venueParts';
import styles from './Admin.module.css';

const AREAS: readonly { readonly area: AuditArea | null; readonly label: string }[] = [
  { area: null, label: 'All' },
  { area: 'actors', label: 'Actors' },
  { area: 'administrators', label: 'Administrators' },
  { area: 'run', label: 'Run' },
  { area: 'sign_in', label: 'Sign in' },
];

const HOUR = 3600;
const PERIODS = [
  { id: 'day', label: 'Last 24 h', secs: 24 * HOUR },
  { id: 'week', label: 'Last 7 days', secs: 7 * 24 * HOUR },
  { id: 'month', label: 'Last 30 days', secs: 30 * 24 * HOUR },
  { id: 'all', label: 'All time', secs: null },
] as const;

const since = (id: string): number | null => {
  const secs = PERIODS.find((p) => p.id === id)?.secs ?? null;
  return secs === null ? null : Math.floor(Date.now() / 1000) - secs;
};

/** The look of a value: none, or one too long for a line. */
const cell = (text: string) => (text === '' ? styles.none : text.length > 30 ? styles.wrap : '');

function Result({ of }: { of: string }) {
  if (of === 'ok') return <span className={`${ui.badge} ${styles.badgeOk}`}>OK</span>;
  // Its answer would be here in its place: nobody recorded one.
  if (of === 'requested')
    return <span className={`${ui.badge} ${styles.badgeWarn}`}>Requested, no answer</span>;
  if (of === 'limited') return <span className={`${ui.badge} ${styles.badgeWarn}`}>Limited</span>;
  return <span className={`${ui.badge} ${styles.badgeError}`}>{of}</span>;
}

const titled = (...parts: readonly (string | undefined)[]) =>
  parts.filter((s) => s !== undefined && s !== '').join(' · ');

/** Everything a change of the actors changes. */
function ChangeDrawer({
  of: e,
  changes,
  openerRef,
  onClose,
}: {
  of: AuditEntry;
  changes: RosterChange;
  openerRef: RefObject<HTMLElement | null>;
  onClose: () => void;
}) {
  return (
    <Drawer
      title={e.action}
      caption={`${utc(e.at, 'second')} · by ${e.by}`}
      openerRef={openerRef}
      onClose={onClose}
    >
      {changes.cut > 0 && (
        <p
          className={`${ui.caption} ${styles.warn} ${styles.flat}`}
        >{`${cutText(changes.cut)}.`}</p>
      )}
      {partsOf(changes).map(({ actors, when }) => (
        <Fragment key={when}>
          {movedOf(actors).map((g) => (
            <Fragment key={g.label}>
              <h3 className={`${ui.heading} ${styles.flat}`}>
                {titled(g.label, grouped(g.names.length), when)}
              </h3>
              <p className={`${ui.label} ${ui.secondary} ${styles.flat} ${styles.names}`}>
                {g.names.join(', ')}
              </p>
            </Fragment>
          ))}
          {actors
            .map((c) => ({ c, rows: changedOf(c) }))
            .filter((a) => a.rows.length > 0)
            .map(({ c, rows }, n) => (
              // Two of a change may have had the same name.
              <Fragment key={`${String(n)} ${c.actor}`}>
                <h3 className={`${ui.heading} ${styles.flat} ${styles.names}`}>
                  {titled(c.actor, TYPES.find((t) => t.id === c.type)?.label, when)}
                </h3>
                <Facts rows={rows} />
              </Fragment>
            ))}
        </Fragment>
      ))}
    </Drawer>
  );
}

/** The names a filter offers: every administrator and who is none of them. */
const OTHERS = ['deployment', 'unknown'];

export function AuditLog({ onError }: { onError: (e: unknown) => boolean }) {
  const [period, setPeriod] = useState('day');
  const [filter, setFilter] = useState<AuditFilter>(() => ({
    area: null,
    by: null,
    since: since('day'),
  }));
  const [names, setNames] = useState<readonly string[]>([]);
  // The page and the filter it answers: another filter's is not shown.
  const [page, setPage] = useState<(AuditPage & { readonly of: AuditFilter }) | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [older, setOlder] = useState(false);
  // Older entries that did not load leave the ones on screen.
  const [olderFailed, setOlderFailed] = useState<{ of: AuditFilter; why: string } | null>(null);
  /** The entry whose whole change is shown. */
  const [open, setOpen] = useState<number | null>(null);
  /** Its row's button. */
  const opener = useRef<HTMLElement | null>(null);
  const rows = useRef<HTMLTableSectionElement>(null);
  const olderButton = useRef<HTMLButtonElement>(null);
  /** Where the entries just asked for start, when the focus goes to them. */
  const firstNew = useRef<number | null>(null);

  useEffect(() => {
    let current = true;
    readAudit(filter).then(
      (p) => {
        if (!current) return;
        setPage({ ...p, of: filter });
        setFailed(null);
      },
      (e: unknown) => {
        if (current && !onError(e)) setFailed(messageOf(e));
      },
    );
    return () => {
      current = false;
    };
  }, [filter, onError]);
  useEffect(() => {
    listAdministrators().then(
      (l) => {
        setNames(l.map((a) => a.username));
      },
      () => undefined,
    );
  }, []);

  useEffect(() => {
    const at = firstNew.current;
    firstNew.current = null;
    const row = at === null ? undefined : rows.current?.rows[at];
    if (row === undefined) return;
    row.tabIndex = -1;
    row.focus();
  }, [page]);

  const change = (f: Partial<AuditFilter>) => {
    setFailed(null);
    // The entry may not be in the next list: its detail does not come back.
    setOpen(null);
    setFilter((was) => ({ ...was, since: since(period), ...f }));
  };
  const loadOlder = async (last: AuditEntry, had: number) => {
    if (older) return;
    setOlder(true);
    setOlderFailed(null);
    try {
      const next = await readAudit(filter, last.id);
      if (document.activeElement === olderButton.current) firstNew.current = had;
      setPage((p) => (p?.of === filter ? { ...p, entries: [...p.entries, ...next.entries] } : p));
    } catch (e) {
      if (!onError(e)) setOlderFailed({ of: filter, why: messageOf(e) });
    } finally {
      setOlder(false);
    }
  };

  const shown = page?.of === filter ? page : null;
  const last = shown?.entries.at(-1);
  const opened = shown?.entries.find((e) => e.id === open);
  return (
    <>
      <header className={styles.head}>
        <h1 tabIndex={-1} className={`${ui.title} ${styles.flat}`}>
          Audit log
        </h1>
        <span className={`${ui.caption} ${ui.muted}`}>
          {shown !== null &&
            `${grouped(shown.total)} ${shown.total === 1 ? 'entry' : 'entries'} · `}
          kept for good, cannot be edited
        </span>
        <span className={ui.spacer} />
        <a
          className={`${ui.button} ${ui.secondaryButton} ${ui.small} ${styles.link}`}
          href={auditCsvUrl(filter)}
          download="xynthex-audit-log.csv"
        >
          Export CSV
        </a>
      </header>
      <div className={styles.split}>
        <section className={styles.panel} aria-label="Audit log">
          <div className={styles.filters}>
            <div role="group" aria-label="Area" className={styles.chips}>
              {AREAS.map((a) => (
                <button
                  key={a.label}
                  type="button"
                  className={`${ui.chip} ${ui.chipWord}`}
                  aria-pressed={filter.area === a.area}
                  onClick={() => {
                    change({ area: a.area });
                  }}
                >
                  {a.label}
                </button>
              ))}
            </div>
            <span className={ui.spacer} />
            <span className={`${ui.selectBox} ${styles.select}`}>
              <select
                aria-label="By"
                value={filter.by ?? ''}
                onChange={(e) => {
                  change({ by: e.target.value === '' ? null : e.target.value });
                }}
              >
                <option value="">By anyone</option>
                {/* An administrator of before may have one of those names. */}
                {[...new Set([...names, ...OTHERS])].map((n) => (
                  <option key={n} value={n}>
                    {`By ${n}`}
                  </option>
                ))}
              </select>
              <Icon name="chevron-down" size={12} />
            </span>
            <span className={`${ui.selectBox} ${styles.select}`}>
              <select
                aria-label="Period"
                value={period}
                onChange={(e) => {
                  setPeriod(e.target.value);
                  change({ since: since(e.target.value) });
                }}
              >
                {PERIODS.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.label}
                  </option>
                ))}
              </select>
              <Icon name="chevron-down" size={12} />
            </span>
          </div>
          {failed !== null ? (
            <LoadError
              what="the audit log"
              why={failed}
              onRetry={() => {
                change({});
              }}
            />
          ) : shown === null ? (
            <Loading what="the audit log" />
          ) : shown.entries.length === 0 ? (
            <div className={styles.state}>
              <div className={ui.heading}>No entries match</div>
              <p className={`${ui.label} ${ui.muted} ${styles.flat}`}>
                Choose a longer period or another filter.
              </p>
            </div>
          ) : (
            <>
              <table className={`${ui.table} ${styles.table}`}>
                <thead>
                  <tr>
                    <th className={ui.text}>Time</th>
                    <th className={ui.text}>By</th>
                    <th className={ui.text}>Action</th>
                    <th className={ui.text}>Before</th>
                    <th className={ui.text}>After</th>
                    <th className={ui.text}>Result</th>
                  </tr>
                </thead>
                <tbody ref={rows}>
                  {shown.entries.map(({ reason = '', changes = null, ...e }) => (
                    <tr key={e.id} data-chosen={e.id === open || undefined}>
                      <td className={`${ui.text} ${ui.num}`}>{utc(e.at, 'second')}</td>
                      <td className={ui.text} data-label="By">
                        {e.by}
                      </td>
                      <td className={`${ui.text} ${styles.wrap}`} data-label="Action">
                        {changes !== null && partsOf(changes).length > 0 ? (
                          <>
                            <button
                              type="button"
                              className={styles.rowLink}
                              aria-expanded={e.id === open}
                              onClick={(click) => {
                                opener.current = click.currentTarget;
                                setOpen(e.id === open ? null : e.id);
                              }}
                            >
                              {`${e.action} · ${e.target}`}
                            </button>
                            <ul className={`${ui.caption} ${ui.secondary} ${styles.lines}`}>
                              {summary(changes).map((line) => (
                                <li key={line}>{line}</li>
                              ))}
                            </ul>
                          </>
                        ) : e.target === '' ? (
                          e.action
                        ) : (
                          `${e.action} · ${e.target}`
                        )}
                      </td>
                      <td
                        className={`${ui.text} ${ui.secondary} ${cell(e.before)}`}
                        data-label="Before"
                      >
                        {e.before === '' ? '—' : e.before}
                      </td>
                      <td className={`${ui.text} ${cell(e.after)}`} data-label="After">
                        {e.after === '' ? '—' : e.after}
                      </td>
                      <td
                        className={`${ui.text} ${reason === '' ? '' : styles.wrap}`}
                        data-label="Result"
                      >
                        <span className={styles.status}>
                          <Result of={e.result} />
                          {reason !== '' && (
                            <span className={`${ui.caption} ${ui.secondary}`}>
                              {sentence(reason)}
                            </span>
                          )}
                        </span>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {last !== undefined && shown.entries.length < shown.total && (
                <div className={`${styles.note} ${styles.older}`}>
                  {olderFailed?.of === filter && (
                    <p role="alert" className={`${ui.notice} ${ui.noticeError} ${styles.flat}`}>
                      {`Could not load older entries. ${olderFailed.why}`}
                    </p>
                  )}
                  <button
                    ref={olderButton}
                    type="button"
                    className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
                    aria-disabled={older}
                    data-shut={older || undefined}
                    onClick={() => void loadOlder(last, shown.entries.length)}
                  >
                    {older ? 'Loading…' : 'Show older entries'}
                  </button>
                </div>
              )}
            </>
          )}
        </section>
        {opened?.changes != null && (
          <ChangeDrawer
            key={opened.id}
            of={opened}
            changes={opened.changes}
            openerRef={opener}
            onClose={() => {
              setOpen(null);
            }}
          />
        )}
      </div>
    </>
  );
}
