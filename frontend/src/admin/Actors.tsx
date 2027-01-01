import { useCallback, useEffect, useRef, useState } from 'react';
import { onTabKeys, tabProps } from '../ui/tabs';
import ui from '../ui/ui.module.css';
import { ActorForm, type Draft, type Drafts, type KeptDraft } from './ActorForm';
import { AdminError, grouped, messageOf } from './api';
import { Drawer } from './Drawer';
import { Dialog } from './parts';
import {
  actorsOf,
  bookOf,
  cutBy,
  differences,
  freeNames,
  linesOf,
  newDesk,
  problemText,
  readRoster,
  saveRoster,
  toCut,
  TYPES,
  type Entry,
  type Line,
  type Roster,
} from './roster';
import {
  accountsOf,
  count,
  hedgeFacts,
  hedgesIn,
  targetOf,
  paramText,
  FAMILIES,
  liquidationFacts,
  timeLeft,
  xyz,
  type Account,
  type Family,
  type Live,
  type Run,
  type Venue,
} from './venue';
import {
  BetweenRuns,
  Facts,
  Net,
  NoRun,
  Pnl,
  StateBadge,
  VenueHead,
  WithVenue,
} from './venueParts';
import styles from './Admin.module.css';

const PANEL = 'actors-panel';

/** The bar of the selection opens over the window's foot: what has the focus comes out from under it. */
const clearOf = (bar: HTMLElement | null) => {
  const at = document.activeElement;
  if (bar === null || at === null || at === document.body) return;
  if (at.getBoundingClientRect().bottom > bar.getBoundingClientRect().top)
    at.scrollIntoView({ block: 'nearest' });
};

/** The books a family's actors can be narrowed to, by the words of `book`. */
const BOOKS: readonly { readonly label: string; readonly has: (book: string) => boolean }[] = [
  { label: 'All', has: () => true },
  { label: 'Spot', has: (b) => /spot/i.test(b) },
  { label: 'Futures', has: (b) => /future/i.test(b) },
  { label: 'Perp', has: (b) => /perp/i.test(b) },
  { label: 'Options', has: (b) => /option/i.test(b) },
];

export function Actors({
  live,
  drafts,
  onDrafts,
  onError,
}: {
  live: Live;
  /** What is typed and not saved: it outlives this page. */
  drafts: Drafts;
  onDrafts: (next: (was: Drafts) => Drafts) => void;
  onError: (e: unknown) => boolean;
}) {
  const now = live.reading?.now.venue ?? null;
  // Between two runs the last one stays on screen, with what is being typed.
  const [last, setLast] = useState(now);
  if (now !== null && now !== last) setLast(now);
  const venue = now ?? last;
  return live.reading === null || venue === null ? (
    <>
      <VenueHead title="Actors" live={live} />
      <WithVenue live={live}>{(r) => <NoRun of={r} />}</WithVenue>
    </>
  ) : (
    <Body
      live={live}
      venue={venue}
      over={now === null}
      run={live.reading.now.run}
      at={live.reading.at}
      drafts={drafts}
      onDrafts={onDrafts}
      onError={onError}
    />
  );
}

type Open =
  | { readonly kind: 'line'; readonly key: string; readonly entry: string | null }
  | {
      readonly kind: 'new';
      readonly key: string;
      readonly of: Entry;
      readonly from: string | null;
    }
  | { readonly kind: 'remove'; readonly ids: readonly string[] }
  | { readonly kind: 'factory' };

/** The entry of the roster a line is of, also once it is removed. */
const entryOf = (a: Line) => a.entry?.id ?? a.actor?.entry ?? null;

const changedMeanwhile = () =>
  new AdminError(
    'Another administrator changed the actors. They are up to date now: try again.',
    409,
  );
/** The draft of a new actor, or of a copy of `id`: no id has a "+". */
const newKey = (id: string | null) => `+${id ?? ''}`;
/** The drafts of actors that `of` does not have, or of copies of them. */
const goneOf = (drafts: Drafts, of: Roster) => {
  const ids = new Set(['', ...of.actors.map((e) => e.id)]);
  return Array.from(drafts).filter(([key]) => !ids.has(key.replace('+', '')));
};
const without = (drafts: Drafts, gone: readonly (readonly [string, unknown])[]): Drafts => {
  const keys = new Set(gone.map(([key]) => key));
  return new Map(Array.from(drafts).filter(([key]) => !keys.has(key)));
};
const namesOf = (gone: ReturnType<typeof goneOf>) =>
  [...new Set(gone.map(([, d]) => d.like?.from ?? d.name))].join(', ');

function Body({
  live,
  venue,
  over,
  run,
  at,
  drafts,
  onDrafts,
  onError,
}: {
  live: Live;
  venue: Venue;
  /** The run of `venue` ended and the next one is not there yet. */
  over: boolean;
  run: Run | null;
  at: number;
  drafts: Drafts;
  onDrafts: (next: (was: Drafts) => Drafts) => void;
  onError: (e: unknown) => boolean;
}) {
  // Opened from an alert, on the actor it is about: "#actors/1001".
  const [first] = useState(() => {
    const id = targetOf(location.hash);
    return venue.actors.find((a) => String(a.id) === id);
  });
  const [family, setFamily] = useState<Family>(first?.family ?? 'marketMaker');
  const [book, setBook] = useState('All');
  const [open, setOpen] = useState<Open | null>(
    first === undefined
      ? null
      : { kind: 'line', key: String(first.id), entry: first.entry ?? null },
  );
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  // The roster and the run it was read in: another run has another.
  const [kept, setKept] = useState<{ readonly runId: string; readonly of: Roster } | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [notice, setNotice] = useState<{ text: string; error: boolean } | null>(null);
  const [busy, setBusy] = useState(false);
  const said = useRef<HTMLParagraphElement>(null);
  const latest = useRef(drafts);
  useEffect(() => {
    latest.current = drafts;
  }, [drafts]);
  const { runId } = venue;
  // Another run: the roster is read again, and the last one is used meanwhile.
  const stale = kept?.runId !== runId;

  const load = useCallback(
    () =>
      readRoster().then(
        (of) => {
          // One saved in the meantime is newer.
          setKept((was) => (was?.runId === runId ? was : { runId, of }));
          setFailed(null);
          const gone = goneOf(latest.current, of);
          if (gone.length === 0) return;
          onDrafts((was) => without(was, gone));
          setNotice({
            text: `Not saved. Another administrator removed ${namesOf(gone)}.`,
            error: true,
          });
        },
        (e: unknown) => {
          if (!onError(e)) setFailed(messageOf(e));
        },
      ),
    [onError, onDrafts, runId],
  );
  // Again with each reading, until it answers.
  useEffect(() => {
    if (stale && !over) void load();
  }, [load, stale, over, at]);
  // The button that did it may be gone, and the focus with it.
  useEffect(() => {
    if (notice !== null && document.activeElement === document.body) said.current?.focus();
  }, [notice]);

  const roster = kept?.of ?? null;
  const accounts = accountsOf(venue);
  // What an older roster says of this run's changes is not so.
  const lines = linesOf(venue.actors, roster).map((a) => (stale ? { ...a, change: null } : a));
  const inFamily = lines.filter((a) => a.family === family);
  const has = BOOKS.find((b) => b.label === book)?.has ?? (() => true);
  const shown = inFamily.filter((a) => has(a.book));
  // By its entry: the accounts of the next run may be numbered otherwise.
  const same = open?.kind === 'line' ? shown.filter((a) => entryOf(a) === open.entry) : [];
  const chosen =
    open?.kind === 'line'
      ? (same.find((a) => a.key === open.key) ?? (open.entry === null ? undefined : same[0]))
      : undefined;
  const entries = (roster?.actors ?? []).filter((e) => picked.has(e.id));
  const changes = new Set(lines.filter((a) => a.change !== null).map((a) => entryOf(a) ?? a.key))
    .size;
  /** The orders a second too many of the saved actors, and those of the selection. */
  const cut = roster === null ? 0 : toCut(roster);
  const cuts = roster === null ? 0 : cutBy(roster, (e) => picked.has(e.id));
  const left = run === null ? null : timeLeft(run, at);
  const close = useCallback(() => {
    setOpen(null);
  }, []);
  const editing = open?.kind === 'line' ? open.entry : null;
  const onDraft = useCallback(
    (id: string, draft: Draft | null, like: KeptDraft['like'] = null) => {
      onDrafts((was) => {
        if (draft === null && !was.has(id)) return was;
        const now = new Map(was);
        if (draft === null) now.delete(id);
        else
          now.set(id, {
            ...draft,
            like,
            name: roster?.actors.find((e) => e.id === id)?.name ?? id,
            revision: was.get(id)?.revision ?? roster?.revision ?? '',
          });
        return now;
      });
    },
    [onDrafts, roster],
  );
  const adding = open?.kind === 'new' ? open : null;
  const onNewDraft = useCallback(
    (_id: string, draft: Draft | null) => {
      if (adding !== null) onDraft(adding.key, draft, { of: adding.of, from: adding.from });
    },
    [onDraft, adding],
  );
  /** What was typed of `id` is over the roster `to` from now on. */
  const rebase = useCallback(
    (id: string | null, to: string) => {
      onDrafts((was) => {
        const draft = id === null ? undefined : was.get(id);
        return id === null || draft === undefined
          ? was
          : new Map(was).set(id, { ...draft, revision: to });
      });
    },
    [onDrafts],
  );

  /** Keeps `actors`; throws what went wrong. */
  const save = useCallback(
    async (actors: readonly Entry[] | null, said: string) => {
      if (roster === null) return;
      setNotice(null);
      try {
        const of = await saveRoster(roster.revision, actors);
        setKept({ runId, of });
        // A new actor may get the id of one removed: not what was typed of it.
        // The others go on over what this one saved.
        onDrafts(
          (was) =>
            new Map(
              Array.from(without(was, goneOf(was, of)), ([id, d]) => [
                id,
                d.revision === roster.revision ? { ...d, revision: of.revision } : d,
              ]),
            ),
        );
      } catch (e) {
        // Another administrator was faster: what they saved, to start from it.
        if (e instanceof AdminError && e.status === 409) {
          const of = await readRoster().catch(() => null);
          // Refused for another reason: no run is live.
          if (of === null || of.revision === roster.revision) throw e;
          setKept({ runId, of });
          rebase(editing, of.revision);
          const gone = goneOf(latest.current, of);
          if (gone.length > 0) {
            onDrafts((was) => without(was, gone));
            setNotice({
              text: `Not saved. Another administrator removed ${namesOf(gone)}.`,
              error: true,
            });
          }
          throw changedMeanwhile();
        }
        throw e;
      }
      setPicked(new Set());
      setOpen(null);
      const fixed = roster.problem !== null && actors !== null;
      setNotice({
        text: fixed ? `${said} The next run starts with the saved actors.` : said,
        error: false,
      });
    },
    [roster, runId, editing, onDrafts, rebase],
  );
  /** What was typed of an actor: over the roster it was typed over only. */
  const saveDraft = useCallback(
    async (actors: readonly Entry[], said: string) => {
      const over = editing === null ? undefined : latest.current.get(editing)?.revision;
      if (roster !== null && over !== undefined && over !== roster.revision) {
        rebase(editing, roster.revision);
        throw changedMeanwhile();
      }
      await save(actors, said);
    },
    [roster, editing, rebase, save],
  );
  /** Adds actors, and shows them. */
  const add = useCallback(
    async (actors: readonly Entry[], text: string) => {
      await save(actors, text);
      const made = actors.at(-1)?.actor;
      const type = TYPES.find((t) => t.id === made?.type);
      if (made === undefined || type === undefined) return;
      setFamily(type.family);
      setBook((was) => (BOOKS.find((b) => b.label === was)?.has(bookOf(made)) ? was : 'All'));
    },
    [save],
  );
  /** A change from a button of the page: its failure goes to the notice. */
  const change = async (actors: readonly Entry[] | null, said: string) => {
    if (busy) return;
    setBusy(true);
    try {
      await save(actors, said);
    } catch (e) {
      close();
      if (!onError(e)) setNotice({ text: `Not saved. ${messageOf(e)}`, error: true });
    } finally {
      setBusy(false);
    }
  };
  const named = (list: readonly Entry[]) =>
    list.length === 1 ? (list[0]?.name ?? '') : `${String(list.length)} actors`;
  const turn = (on: boolean) =>
    void change(
      (roster?.actors ?? []).map((e) => (picked.has(e.id) ? { ...e, enabled: on } : e)),
      `${named(entries)} ${on ? 'on' : 'off'} from the next run.`,
    );
  const pick = (ids: readonly string[], on: boolean) => {
    setPicked((was) => {
      const now = new Set(was);
      for (const id of ids) {
        if (on) now.add(id);
        else now.delete(id);
      }
      return now;
    });
  };
  /** The form of a new actor like `e`, or the one not finished. */
  const like = (e: Entry, from: string | null): Open => {
    const key = newKey(from === null ? null : e.id);
    const of = { ...e, name: roster === null ? '' : (freeNames(roster, e.actor, 1)[0] ?? '') };
    return { kind: 'new', key, ...(drafts.get(key)?.like ?? { of, from }) };
  };
  const choose = (f: Family) => {
    setFamily(f);
    setBook('All');
    setPicked(new Set());
    setNotice(null);
    close();
  };
  const fault = roster?.problem?.actor;
  const whyNot =
    roster === null || roster.problem === null ? ['', ''] : problemText(roster, roster.problem);
  /** Opens the actor of the entry `id`, whichever family is on screen. */
  const show = (id: string) => {
    const line = lines.find((a) => entryOf(a) === id);
    if (line === undefined) return;
    if (line.family !== family) choose(line.family);
    setBook('All');
    setOpen({ kind: 'line', key: line.key, entry: id });
  };
  const pickable = [...new Set(shown.flatMap((a) => (a.entry === null ? [] : [a.entry.id])))];
  const allPicked = pickable.length > 0 && pickable.every((id) => picked.has(id));

  return (
    <>
      <VenueHead title="Actors" live={live}>
        <span className={ui.spacer} />
        {drafts.has(newKey(null)) && (
          <span className={`${ui.caption} ${ui.secondary}`}>New actor not added yet</span>
        )}
        {roster !== null && (roster.source === 'stored' || roster.problem !== null) && (
          <button
            type="button"
            className={`${ui.button} ${ui.ghostButton} ${ui.small}`}
            onClick={() => {
              setOpen({ kind: 'factory' });
            }}
          >
            Factory settings…
          </button>
        )}
        {roster !== null && (
          <button
            type="button"
            className={`${ui.button} ${ui.small}`}
            onClick={() => {
              // The factory has no maker of the options to start from.
              if (family === 'marketMaker' && book === 'Options') {
                setOpen(
                  like({ id: '', name: '', enabled: true, actor: newDesk(['option']) }, null),
                );
                return;
              }
              const type = TYPES.find((t) => t.family === family);
              const some = roster.factory.filter((e) => e.actor.type === type?.id);
              // Of the book on screen, when one of them is.
              const of = some.find((e) => has(bookOf(e.actor))) ?? some[0];
              if (of !== undefined) setOpen(like(of, null));
            }}
          >
            Add actor
          </button>
        )}
      </VenueHead>
      {roster !== null && roster.problem !== null && (
        <p role="alert" className={`${ui.notice} ${ui.noticeError} ${styles.flat}`}>
          {/* One child: the notice sets its own apart. */}
          <span>
            {whyNot[0]}
            {fault !== undefined && (
              <button
                type="button"
                className={styles.textLink}
                onClick={() => {
                  show(fault.id);
                }}
              >
                {fault.name}
              </button>
            )}
            {whyNot[1]}
          </span>
        </p>
      )}
      {over && live.reading !== null && <BetweenRuns of={live.reading} figures />}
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
                  choose(f.id);
                }}
              >
                {f.label}
                <span className={ui.tabCount}>{lines.filter((a) => a.family === f.id).length}</span>
              </button>
            ))}
          </div>
          <div id={PANEL} role="tabpanel" className={styles.tabPanel}>
            <div className={styles.filters}>
              <div role="group" aria-label="Book" className={styles.chips}>
                {BOOKS.map((b) => (
                  <button
                    key={b.label}
                    type="button"
                    className={`${ui.chip} ${ui.chipWord}`}
                    aria-pressed={book === b.label}
                    onClick={() => {
                      setBook(b.label);
                      setPicked(new Set());
                    }}
                  >
                    {`${b.label} ${grouped(inFamily.filter((a) => b.has(a.book)).length)}`}
                  </button>
                ))}
              </div>
            </div>
            <div role="status" className={styles.said}>
              {notice !== null && (
                <p
                  ref={said}
                  tabIndex={-1}
                  className={`${ui.notice} ${notice.error ? ui.noticeError : styles.noticeOk} ${styles.flat}`}
                >
                  {notice.text}
                </p>
              )}
            </div>
            {/* Not in the status: its time left would be read out every two seconds. */}
            {changes > 0 && roster?.problem === null && (
              <p className={`${ui.caption} ${ui.secondary} ${styles.note}`}>
                {`${String(changes)} ${changes === 1 ? 'change starts' : 'changes start'} with the next run${left === null ? '' : `, in ${left}`}.`}
              </p>
            )}
            {shown.length === 0 ? (
              <div className={styles.state}>
                <div className={ui.heading}>No actors here</div>
                <p className={`${ui.label} ${ui.muted} ${styles.flat}`}>
                  No actor of this family works on that book.
                </p>
              </div>
            ) : (
              <table className={`${ui.table} ${styles.table}`}>
                <thead>
                  <tr>
                    <th className={ui.text}>
                      <label className={styles.pickAll}>
                        <input
                          type="checkbox"
                          className={styles.pick}
                          aria-label="Select every actor shown"
                          checked={allPicked}
                          disabled={pickable.length === 0}
                          onChange={() => {
                            pick(pickable, !allPicked);
                          }}
                        />
                        <span>Select every actor shown</span>
                      </label>
                    </th>
                    <th className={ui.text}>Actor</th>
                    <th className={ui.text}>Type</th>
                    <th className={ui.text}>Book</th>
                    <th className={ui.text}>Status</th>
                    <th>Live orders</th>
                    <th>Net delta, XYZ</th>
                    <th>Trading PnL, run</th>
                    <th>Volume, XYZ</th>
                  </tr>
                </thead>
                <tbody>
                  {shown.map((a) => (
                    <Row
                      key={a.key}
                      of={a}
                      account={a.actor === null ? undefined : accounts.get(a.actor.id)}
                      unsaved={
                        a.entry === null
                          ? null
                          : drafts.has(a.entry.id)
                            ? 'Unsaved changes'
                            : drafts.has(newKey(a.entry.id))
                              ? 'Copy not added yet'
                              : null
                      }
                      open={a === chosen}
                      picked={a.entry !== null && picked.has(a.entry.id)}
                      onKeep={
                        a.actor?.entry === undefined || a.entry !== null || stale || roster === null
                          ? null
                          : () => {
                              const was = roster.running.actors.find(
                                (e) => e.id === a.actor?.entry,
                              );
                              if (was !== undefined)
                                void change([...roster.actors, was], `${was.name} stays.`);
                            }
                      }
                      onPick={(on) => {
                        if (a.entry !== null) pick([a.entry.id], on);
                      }}
                      onOpen={() => {
                        setOpen(
                          a === chosen ? null : { kind: 'line', key: a.key, entry: entryOf(a) },
                        );
                      }}
                    />
                  ))}
                </tbody>
              </table>
            )}
            {/* Under the table and stuck to the window: in view from any row. */}
            {entries.length > 0 && (
              <div
                ref={clearOf}
                role="group"
                aria-label="Selected actors"
                className={styles.chosen}
              >
                <span className={`${ui.label} ${ui.secondary}`}>
                  {`${String(entries.length)} selected${cut === 0 ? '' : cuts < cut ? `: ${grouped(cuts)} of the ${grouped(cut)} orders a second to cut` : ': enough to cut'}`}
                </span>
                {entries.some((e) => !e.enabled) && (
                  <button
                    type="button"
                    className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
                    aria-disabled={busy}
                    data-shut={busy || undefined}
                    onClick={() => {
                      turn(true);
                    }}
                  >
                    Activate
                  </button>
                )}
                {entries.some((e) => e.enabled) && (
                  <button
                    type="button"
                    className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
                    aria-disabled={busy}
                    data-shut={busy || undefined}
                    onClick={() => {
                      turn(false);
                    }}
                  >
                    Deactivate
                  </button>
                )}
                {entries.length === 1 && (
                  <button
                    type="button"
                    className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
                    onClick={() => {
                      const [one] = entries;
                      if (one !== undefined) setOpen(like(one, one.name));
                    }}
                  >
                    Duplicate…
                  </button>
                )}
                <button
                  type="button"
                  className={`${ui.button} ${ui.dangerOutline} ${ui.small}`}
                  onClick={() => {
                    setOpen({ kind: 'remove', ids: entries.map((e) => e.id) });
                  }}
                >
                  Remove…
                </button>
              </div>
            )}
            <p className={`${ui.caption} ${ui.muted} ${styles.note}`}>
              Net delta counts futures and the perpetual by their size and each option by its delta.
              XYZ held as spot is not in it, but for what a market maker that hedges traded. Trading
              PnL, in USDC, leaves out what the price did to the XYZ each actor starts with.
            </p>
            {failed !== null && stale && (
              <p role="alert" className={`${ui.caption} ${styles.warn} ${styles.note}`}>
                {`The actors cannot be changed now. ${failed}`}
              </p>
            )}
          </div>
        </section>
        {open?.kind === 'line' && chosen !== undefined && (
          <LineDrawer
            key={open.key}
            of={chosen}
            account={chosen.actor === null ? undefined : accounts.get(chosen.actor.id)}
            draft={drafts.get(chosen.entry?.id ?? '') ?? null}
            roster={roster}
            onDraft={onDraft}
            onSave={saveDraft}
            onClose={close}
            onError={onError}
          />
        )}
        {open?.kind === 'new' && roster !== null && (
          <Drawer
            key={`${open.key} ${open.of.name}`}
            title="New actor"
            caption={
              open.from === null
                ? 'It starts with the default settings of its type: change what you need.'
                : `It starts as a copy of ${open.from}: change what you need.`
            }
            onClose={close}
          >
            <ActorForm
              of={open.of}
              isNew
              draft={drafts.get(open.key) ?? null}
              onDraft={onNewDraft}
              roster={roster}
              onSave={add}
              onCancel={close}
              onError={onError}
            />
          </Drawer>
        )}
      </div>
      {open?.kind === 'remove' && roster !== null && (
        <Dialog
          title={`Remove ${named(roster.actors.filter((e) => open.ids.includes(e.id)))}?`}
          onClose={close}
        >
          <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
            {removalText(
              open.ids.filter((id) => venue.actors.some((a) => a.entry === id)).length,
              open.ids.length,
            )}
          </p>
          <Confirm
            label="Remove"
            busy={busy}
            onCancel={close}
            onConfirm={() => {
              const gone = roster.actors.filter((e) => open.ids.includes(e.id));
              void change(
                roster.actors.filter((e) => !open.ids.includes(e.id)),
                `${named(gone)} removed from the next run on.`,
              );
            }}
          />
        </Dialog>
      )}
      {open?.kind === 'factory' && roster !== null && (
        <Dialog title="Return to factory settings?" onClose={close}>
          <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
            {`The next run starts with the actors that ship with ${__XYNTHEX_VERSION__}. Your saved ones are replaced and cannot be brought back.`}
          </p>
          <Facts
            rows={FAMILIES.map((f) => {
              // As the tabs count them: those every run has are in it, and a
              // market maker of every future is one on each.
              const always = venue.actors.filter(
                (a) => a.family === f.id && a.entry === undefined,
              ).length;
              const of = (list: readonly Entry[]) =>
                list
                  .filter(
                    (e) => e.enabled && TYPES.find((t) => t.id === e.actor.type)?.family === f.id,
                  )
                  .reduce((n, e) => n + actorsOf(e), always);
              return [f.label, `${String(of(roster.actors))} → ${String(of(roster.factory))}`];
            })}
          />
          {differences(roster.actors, roster.factory).length > 0 && (
            <Facts rows={differences(roster.actors, roster.factory)} />
          )}
          <Confirm
            label="Return to factory settings"
            busy={busy}
            onCancel={close}
            onConfirm={() => {
              void change(null, 'Factory settings from the next run on.');
            }}
          />
        </Dialog>
      )}
    </>
  );
}

/** What a removal does to `all` actors, of which this run started `started`. */
function removalText(started: number, all: number): string {
  const it = (n: number) => (n === 1 ? 'it' : 'them');
  const rest = all - started;
  if (started === 0)
    return `${all === 1 ? 'It has' : 'They have'} not started: no run will have ${it(all)}.`;
  const later = `To stop ${it(all)} for a while, deactivate instead.`;
  if (rest === 0)
    return `This run keeps ${it(all)} until it ends; no later run has ${it(all)}. ${later}`;
  return `This run keeps ${String(started)} of them until it ends; no later run has ${it(started)}. The other ${rest === 1 ? 'one has' : `${String(rest)} have`} not started: no run will have ${it(rest)}. ${later}`;
}

function Confirm({
  label,
  busy,
  onCancel,
  onConfirm,
}: {
  label: string;
  busy: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  return (
    <div className={`${ui.dialogActions} ${styles.actions}`}>
      <button
        type="button"
        data-first
        className={`${ui.button} ${ui.secondaryButton}`}
        onClick={onCancel}
      >
        Cancel
      </button>
      <button
        type="button"
        className={`${ui.button} ${ui.dangerButton}`}
        aria-disabled={busy}
        data-shut={busy || undefined}
        onClick={onConfirm}
      >
        {label}
      </button>
    </div>
  );
}

function Status({
  of,
  account,
  unsaved,
}: {
  of: Line;
  account: Account | undefined;
  /** What is typed and not saved of it, in words. */
  unsaved: string | null;
}) {
  return (
    <span className={styles.status}>
      {of.actor === null ? (
        <span className={ui.badge}>{of.entry?.enabled === true ? 'Pending' : 'Off'}</span>
      ) : account?.state === 'healthy' ? (
        <span className={`${ui.badge} ${styles.badgeOk}`}>Active</span>
      ) : (
        <StateBadge of={account} />
      )}
      {of.change !== null && <span className={`${ui.caption} ${ui.secondary}`}>{of.change}</span>}
      {unsaved !== null && <span className={`${ui.caption} ${ui.secondary}`}>{unsaved}</span>}
    </span>
  );
}

function Row({
  of,
  account,
  unsaved,
  open,
  picked,
  onKeep,
  onPick,
  onOpen,
}: {
  of: Line;
  account: Account | undefined;
  /** What is typed and not saved of it, in words. */
  unsaved: string | null;
  open: boolean;
  picked: boolean;
  /** Takes back that it was removed. */
  onKeep: (() => void) | null;
  onPick: (on: boolean) => void;
  onOpen: () => void;
}) {
  return (
    <tr data-chosen={open || picked || undefined}>
      <td className={ui.text}>
        {of.entry !== null && (
          <input
            type="checkbox"
            className={styles.pick}
            aria-label={`Select ${of.name}`}
            checked={picked}
            onChange={(e) => {
              onPick(e.target.checked);
            }}
          />
        )}
      </td>
      <td className={`${ui.text} ${styles.name}`}>
        <button type="button" className={styles.rowLink} aria-expanded={open} onClick={onOpen}>
          {of.name}
        </button>
      </td>
      <td className={`${ui.text} ${ui.secondary} ${styles.about}`}>{of.kind}</td>
      <td className={`${ui.text} ${styles.about}`} data-label="Book">
        {of.book}
      </td>
      <td className={ui.text}>
        <Status of={of} account={account} unsaved={unsaved} />
        {onKeep !== null && (
          <button
            type="button"
            aria-label={`Keep it: ${of.name}`}
            className={`${ui.button} ${ui.ghostButton} ${ui.small}`}
            onClick={onKeep}
          >
            Keep it
          </button>
        )}
      </td>
      <td data-label="Live orders">{account === undefined ? '—' : count(account.openOrders)}</td>
      <td data-label="Net delta">{account === undefined ? '—' : <Net of={account.net} />}</td>
      <td data-label="PnL">{account === undefined ? '—' : <Pnl of={account.trading} />}</td>
      <td data-label="Volume">{account === undefined ? '—' : xyz(account.volume)}</td>
    </tr>
  );
}

function LineDrawer({
  of,
  account,
  draft,
  roster,
  onDraft,
  onSave,
  onClose,
  onError,
}: {
  of: Line;
  account: Account | undefined;
  draft: Draft | null;
  roster: Roster | null;
  onDraft: (id: string, draft: Draft | null) => void;
  onSave: (actors: readonly Entry[], said: string) => Promise<void>;
  onClose: () => void;
  onError: (e: unknown) => boolean;
}) {
  const { actor, entry } = of;
  const hedges = hedgesIn(actor);
  const everyFuture = entry?.actor.type === 'maker' && entry.actor.book === 'future';
  return (
    <Drawer
      title={of.name}
      caption={[
        of.kind,
        of.book,
        ...(hedges === null ? [] : [hedges]),
        actor === null ? 'not in this run' : `account ${String(actor.id)}`,
      ].join(' · ')}
      onClose={onClose}
    >
      {actor !== null && (
        <Facts
          rows={
            account === undefined
              ? [['Account', 'No data yet']]
              : [
                  ['Live orders', count(account.openOrders)],
                  ['Orders, run', count(account.orders)],
                  ['Rejected, run', count(account.rejected)],
                  ['Open positions', grouped(account.positions)],
                  ['Net delta, XYZ', <Net key="net" of={account.net} />],
                  ...hedgeFacts(actor, account),
                  ['Trading PnL, run', <Pnl key="pnl" of={account.trading} />],
                  ...liquidationFacts(account.liquidated),
                ]
          }
        />
      )}
      <h3 className={`${ui.overline} ${ui.muted} ${styles.flat}`}>Parameters</h3>
      {entry !== null && roster !== null ? (
        <>
          {everyFuture && (
            <p className={`${ui.caption} ${ui.secondary} ${styles.flat}`}>
              One market maker on each of the five futures: a change applies to all of them.
            </p>
          )}
          <ActorForm
            key={entry.id}
            of={entry}
            isNew={false}
            draft={draft}
            roster={roster}
            onDraft={onDraft}
            onSave={onSave}
            onCancel={onClose}
            onError={onError}
          />
        </>
      ) : (
        <>
          {actor === null || actor.params.length === 0 ? (
            <p className={`${ui.caption} ${ui.muted} ${styles.flat}`}>
              It uses the exchange's built in settings.
            </p>
          ) : (
            <Facts rows={actor.params.map((p) => [p.name, paramText(p)] as const)} />
          )}
          <p className={`${ui.caption} ${ui.muted} ${styles.flat}`}>
            {of.change !== null
              ? (roster?.problem ?? null) === null
                ? 'Removed: it stays until this run ends.'
                : 'Removed: it stays until a run uses the saved actors.'
              : roster === null || actor?.entry !== undefined
                ? 'The parameters of this run, as it started.'
                : 'Every run has it: it keeps its book open, and cannot be changed or removed.'}
          </p>
        </>
      )}
    </Drawer>
  );
}
