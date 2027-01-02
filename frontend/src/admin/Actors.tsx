import { useCallback, useEffect, useRef, useState, type RefObject } from 'react';
import { onTabKeys, tabProps } from '../ui/tabs';
import ui from '../ui/ui.module.css';
import { ActorForm, type Draft, type Drafts, type KeptDraft } from './ActorForm';
import { AdminError, grouped, messageOf } from './api';
import { Drawer } from './Drawer';
import { Dialog } from './parts';
import {
  actorsOf,
  bookOf,
  changedInventory,
  closeNow,
  cutBy,
  differences,
  freeNames,
  GONE,
  inventoryOf,
  isMoving,
  linesOf,
  lowInventory,
  newDesk,
  problemText,
  readRoster,
  saveRoster,
  standingOf,
  takenText,
  takesChanges,
  toCut,
  TYPES,
  unlike,
  waitsOf,
  type Entry,
  type Line,
  type Roster,
  type Standing,
} from './roster';
import {
  accountsOf,
  activityFacts,
  byValue,
  count,
  hedgeFacts,
  hedgesIn,
  targetOf,
  paramText,
  FAMILIES,
  liquidationFacts,
  timeLeft,
  whyIdle,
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

/**
 * How long a roster is used before it is read again: another administrator may
 * have changed it. Every second reading of the state, as its body is larger.
 */
const ROSTER_MS = 3_000;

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
  // With the name of what was chosen: another administrator may remove it meanwhile.
  | { readonly kind: 'remove'; readonly ids: readonly string[]; readonly name: string }
  | {
      readonly kind: 'turn';
      readonly on: boolean;
      readonly ids: readonly string[];
      readonly name: string;
    }
  | { readonly kind: 'close'; readonly id: string; readonly name: string }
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

/** The notice of what the makers of the futures may hold, in this run too when `running`. */
const lowOf = (of: Roster, running: boolean) =>
  lowInventory(
    running ? inventoryOf(of.running.actors) : null,
    inventoryOf(of.problem === null ? of.actors : of.factory),
  );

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
  const [notice, setNotice] = useState<{
    readonly text: string;
    readonly error: boolean;
    /** It warns: it comes into view, wherever the focus goes. */
    readonly warns?: boolean;
  } | null>(null);
  const [busy, setBusy] = useState(false);
  const said = useRef<HTMLParagraphElement>(null);
  /** The button that opened the dialog or the drawer on screen. */
  const opener = useRef<HTMLElement | null>(null);
  const latest = useRef(drafts);
  useEffect(() => {
    latest.current = drafts;
  }, [drafts]);
  const { runId } = venue;
  // What was done is of the run it was done in; what failed is still to do.
  const [toldIn, setToldIn] = useState(runId);
  if (toldIn !== runId) {
    setToldIn(runId);
    if (notice?.error === false) setNotice(null);
  }
  // Another run: the roster is read again, and the last one is used meanwhile.
  const stale = kept?.runId !== runId;

  const load = useCallback(
    () =>
      readRoster().then(
        (of) => {
          // One saved in the meantime is newer.
          // The same one is kept as it is: the form is not drawn again.
          setKept((was) =>
            was?.runId === runId &&
            (byValue(was.of.revision, of.revision) < 0 ||
              JSON.stringify(was.of) === JSON.stringify(of))
              ? was
              : { runId, of },
          );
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
  // Again with each reading until it answers and while an actor closes, and
  // every few seconds otherwise. Readings stop while the page is hidden.
  const moving = isMoving(kept?.of ?? null);
  const readAt = useRef(at);
  useEffect(() => {
    if (over || !(stale || moving || at - readAt.current >= ROSTER_MS)) return;
    readAt.current = at;
    void load();
  }, [load, stale, moving, over, at]);
  // The button that did it may be gone, and the focus with it.
  useEffect(() => {
    if (notice === null) return;
    if (document.activeElement === document.body) said.current?.focus();
    // A drawer gives the focus back to its row, which may be far below.
    else if (notice.warns === true) said.current?.scrollIntoView({ block: 'nearest' });
  }, [notice]);

  const roster = kept?.of ?? null;
  /** Whether this run takes changes: what an older roster says of it is not so. */
  const takes = takesChanges(roster) && !stale && !over;
  const columns = family === 'marketMaker' ? MAKES : TAKES;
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
  const changes = new Set(
    lines.filter((a) => a.change !== null && a.change !== GONE).map((a) => entryOf(a) ?? a.key),
  ).size;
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
    async (actors: readonly Entry[] | null, said: string, now: readonly string[] = []) => {
      if (roster === null) return;
      setNotice(null);
      let after: Roster;
      try {
        const of = await saveRoster(roster.revision, actors, now);
        after = of;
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
      // The page's own notice is out of view, and not read out.
      const low = changedInventory(roster, after) ? lowOf(after, !over) : null;
      setNotice({
        text: [
          now.length === 0 ? said : takenText(after, now, roster),
          ...(fixed ? ['The next run starts with the saved actors.'] : []),
          ...(low === null ? [] : [low]),
        ].join(' '),
        error: false,
        warns: low !== null,
      });
    },
    [roster, runId, over, editing, onDrafts, rebase],
  );
  /** What was typed of an actor: over the roster it was typed over only. */
  const saveDraft = useCallback(
    async (actors: readonly Entry[], said: string, now: readonly string[]) => {
      const over = editing === null ? undefined : latest.current.get(editing)?.revision;
      if (roster !== null && over !== undefined && over !== roster.revision) {
        rebase(editing, roster.revision);
        throw changedMeanwhile();
      }
      await save(actors, said, now);
    },
    [roster, editing, rebase, save],
  );
  /** Adds actors, and shows them. */
  const add = useCallback(
    async (actors: readonly Entry[], text: string, now: readonly string[]) => {
      await save(actors, text, now);
      const made = actors.at(-1)?.actor;
      const type = TYPES.find((t) => t.id === made?.type);
      if (made === undefined || type === undefined) return;
      setFamily(type.family);
      setBook((was) => (BOOKS.find((b) => b.label === was)?.has(bookOf(made)) ? was : 'All'));
    },
    [save],
  );
  /** A change from a button of the page: its failure goes to the notice. */
  const change = async (
    actors: readonly Entry[] | null,
    said: string,
    now: readonly string[] = [],
  ) => {
    if (busy) return;
    setBusy(true);
    try {
      await save(actors, said, now);
    } catch (e) {
      close();
      if (!onError(e)) setNotice({ text: `Not saved. ${messageOf(e)}`, error: true });
    } finally {
      setBusy(false);
    }
  };
  /** Closes at once the rest of an actor that is closing. */
  const closeRest = async (id: string, name: string) => {
    if (busy || roster === null) return;
    setBusy(true);
    setNotice(null);
    try {
      const of = await closeNow(roster.revision, id);
      setKept({ runId, of });
      setNotice({ text: `${name}: closing the rest with market orders.`, error: false });
    } catch (e) {
      if (!onError(e)) setNotice({ text: `Not closed. ${messageOf(e)}`, error: true });
      void load();
    } finally {
      setBusy(false);
      close();
    }
  };
  const named = (list: readonly Entry[]) =>
    list.length === 1 ? (list[0]?.name ?? '') : `${String(list.length)} actors`;
  /** Another administrator did it first: nothing is saved. */
  const already = (name: string, count: number, what: string) => {
    close();
    setPicked(new Set());
    setNotice({ text: `${name} ${count === 1 ? 'was' : 'were'} already ${what}.`, error: false });
  };
  const turn = (ids: readonly string[], name: string, on: boolean, now: boolean) => {
    if (roster === null) return;
    const all = roster.actors;
    const here = all.filter((e) => ids.includes(e.id));
    const of = here.filter((e) => e.enabled !== on || (now && isOn(roster, e.id) !== on));
    if (of.length === 0) {
      already(name, ids.length, here.length === 0 ? 'removed' : on ? 'on' : 'off');
      return;
    }
    void change(
      all.map((e) => (of.includes(e) ? { ...e, enabled: on } : e)),
      `${named(of)} ${on ? 'on' : 'off'} from the next run.`,
      now ? of.map((e) => e.id) : [],
    );
  };
  const remove = (ids: readonly string[], name: string, now: boolean) => {
    if (roster === null) return;
    const of = roster.actors.filter((e) => ids.includes(e.id));
    // One removed from the next run on may still be in this one.
    const here = now ? ids.filter((id) => of.some((e) => e.id === id) || isOn(roster, id)) : [];
    if (of.length === 0 && here.length === 0) {
      already(name, ids.length, 'removed');
      return;
    }
    void change(
      of.length === 0 && roster.source === 'factory'
        ? null
        : roster.actors.filter((e) => !of.includes(e)),
      `${named(of)} removed from the next run on.`,
      here,
    );
  };
  /** Turned at once where only the next run can take it; else it asks when. */
  const onTurn = (on: boolean) => {
    const of = entries.filter((e) => e.enabled !== on);
    const ids = of.map((e) => e.id);
    if (takes) setOpen({ kind: 'turn', on, ids, name: named(of) });
    else turn(ids, named(of), on, false);
  };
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
  /** Of those to remove, how many run in this run, and whether it takes their removal. */
  const running =
    open?.kind === 'remove' && roster !== null
      ? open.ids.filter((id) => isOn(roster, id)).length
      : 0;
  const nowToo = takes && running > 0;
  /** Those to remove, of which `runs` run in this run. */
  const removed = (runs: readonly string[]): Removed => {
    const others = open?.kind === 'remove' ? open.ids.filter((id) => !runs.includes(id)) : [];
    const stopped = stale ? [] : others.filter((id) => standingOf(roster, id) !== null);
    return {
      runs: runs.length,
      stopped: stopped.length,
      fresh: others.length - stopped.length,
    };
  };
  /** What is left of the one to close at once, while this run can close it. */
  const closing = open?.kind === 'close' && takes ? standingOf(roster, open.id) : null;
  const rest = closing?.state === 'closing' ? closing : null;
  /** What the market makers may hold: of this run, its changes included, and of the next one. */
  const low = roster === null ? null : lowOf(roster, !stale && !over);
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
            onClick={(e) => {
              opener.current = e.currentTarget;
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
            onClick={(e) => {
              opener.current = e.currentTarget;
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
                onClick={(e) => {
                  opener.current = e.currentTarget;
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
      {low !== null && <p className={`${ui.notice} ${styles.flat}`}>{low}</p>}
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
            {takes && (roster?.live?.changes ?? 0) > 0 && (
              <p className={`${ui.caption} ${ui.secondary} ${styles.note}`}>
                This run was changed while live: it cannot be repeated from its settings or kept as
                a reference run.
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
                    {columns.map((c) => (
                      <th key={c.label}>{c.label}</th>
                    ))}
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
                      columns={columns}
                      account={a.actor === null ? undefined : accounts.get(a.actor.id)}
                      standing={stale ? null : standingOf(roster, entryOf(a))}
                      several={lines.filter((l) => entryOf(l) === entryOf(a)).length > 1}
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
                        a.actor?.entry === undefined ||
                        a.entry !== null ||
                        stale ||
                        roster === null ||
                        // Gone from this run too, there is nothing to keep.
                        !roster.running.actors.some((e) => e.id === a.actor?.entry)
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
                      onOpen={(button) => {
                        opener.current = button;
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
                    onClick={(e) => {
                      opener.current = e.currentTarget;
                      onTurn(true);
                    }}
                  >
                    {takes ? 'Activate…' : 'Activate'}
                  </button>
                )}
                {entries.some((e) => e.enabled) && (
                  <button
                    type="button"
                    className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
                    aria-disabled={busy}
                    data-shut={busy || undefined}
                    onClick={(e) => {
                      opener.current = e.currentTarget;
                      onTurn(false);
                    }}
                  >
                    {takes ? 'Deactivate…' : 'Deactivate'}
                  </button>
                )}
                {entries.length === 1 && (
                  <button
                    type="button"
                    className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
                    onClick={(e) => {
                      opener.current = e.currentTarget;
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
                  onClick={(e) => {
                    opener.current = e.currentTarget;
                    setOpen({
                      kind: 'remove',
                      ids: entries.map((e) => e.id),
                      name: named(entries),
                    });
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
            standing={stale ? null : standingOf(roster, entryOf(chosen))}
            over={over}
            takes={takes}
            busy={busy}
            onStop={(id) => {
              if (roster !== null)
                void change(roster.source === 'factory' ? null : roster.actors, '', [id]);
            }}
            onCloseNow={(id) => {
              // Its button goes with the drawer: the focus goes back to the row.
              opener.current = null;
              // All its agents close, not the line's only.
              setOpen({ kind: 'close', id, name: standingOf(roster, id)?.name ?? chosen.name });
            }}
            onDraft={onDraft}
            onSave={saveDraft}
            openerRef={opener}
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
            openerRef={opener}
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
        <Dialog title={`Remove ${open.name}?`} openerRef={opener} onClose={close}>
          {nowToo ? (
            <>
              <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
                {`From next run: ${keepsText(removed(open.ids.filter((id) => isOn(roster, id))))}`}
              </p>
              <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
                {`Now: ${stopText(running)}`}
              </p>
            </>
          ) : (
            <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
              {removalText(
                removed(
                  open.ids.filter(
                    (id) => isOn(roster, id) && venue.actors.some((a) => a.entry === id),
                  ),
                ),
              )}
            </p>
          )}
          <Confirm
            label={nowToo ? 'From next run' : 'Remove'}
            busy={busy}
            now={
              nowToo
                ? {
                    label: 'Remove now',
                    onConfirm: () => {
                      remove(open.ids, open.name, true);
                    },
                  }
                : null
            }
            onCancel={close}
            onConfirm={() => {
              remove(open.ids, open.name, false);
            }}
          />
        </Dialog>
      )}
      {open?.kind === 'turn' && roster !== null && (
        <Dialog
          title={`${open.on ? 'Activate' : 'Deactivate'} ${open.name}?`}
          openerRef={opener}
          onClose={close}
        >
          <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
            {open.on
              ? `Now, ${open.ids.length === 1 ? 'it starts' : 'they start'} in this run within seconds, or ${open.ids.length === 1 ? 'waits' : 'wait'} for the next one if this one has no room. Later runs have ${open.ids.length === 1 ? 'it' : 'them'} too.`
              : `Now, ${stopText(open.ids.length)} Later runs start without ${open.ids.length === 1 ? 'it' : 'them'}, until you activate ${open.ids.length === 1 ? 'it' : 'them'} again.`}
          </p>
          <Confirm
            label="From next run"
            busy={busy}
            danger={false}
            now={
              takes
                ? {
                    label: `${open.on ? 'Activate' : 'Deactivate'} now`,
                    onConfirm: () => {
                      turn(open.ids, open.name, open.on, true);
                    },
                  }
                : null
            }
            onCancel={close}
            onConfirm={() => {
              turn(open.ids, open.name, open.on, false);
            }}
          />
        </Dialog>
      )}
      {open?.kind === 'close' && (
        <Dialog title={`Close the rest of ${open.name} now?`} openerRef={opener} onClose={close}>
          <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
            {rest === null
              ? `${takes ? '' : 'The run ended. '}Nothing is left to close.`
              : `${leftText(rest)} It is closed with market orders, at whatever price the books have, and the price can move. This cannot be undone.`}
          </p>
          {rest === null ? (
            <div className={`${ui.dialogActions} ${styles.actions}`}>
              <button
                type="button"
                data-first
                className={`${ui.button} ${ui.secondaryButton}`}
                onClick={close}
              >
                Close
              </button>
            </div>
          ) : (
            <Confirm
              label="Close now"
              busy={busy}
              onCancel={close}
              onConfirm={() => void closeRest(open.id, open.name)}
            />
          )}
        </Dialog>
      )}
      {open?.kind === 'factory' && roster !== null && (
        <Dialog title="Return to factory settings?" openerRef={opener} onClose={close}>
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
          {takes && unlike(roster, roster.factory).length > 0 && (
            <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
              Returned now, this run changes too: the actors that go cancel their orders and close
              their positions in the market. How long it takes depends on their size and on the
              orders in the books.
            </p>
          )}
          <Confirm
            label={
              takes && unlike(roster, roster.factory).length > 0
                ? 'From next run'
                : 'Return to factory settings'
            }
            busy={busy}
            now={
              takes && unlike(roster, roster.factory).length > 0
                ? {
                    label: 'Return now',
                    onConfirm: () => void change(null, '', unlike(roster, roster.factory)),
                  }
                : null
            }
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

const isOn = (roster: Roster, id: string) =>
  roster.running.actors.some((e) => e.id === id && e.enabled);
/** What stopping `n` actors in this run does. */
const stopText = (n: number) =>
  n === 1
    ? 'its orders are cancelled and its position closes in the market, in parts. How long it takes depends on its size and on the orders in the book.'
    : 'their orders are cancelled and their positions close in the market, in parts. How long it takes depends on their size and on the orders in the books.';
/** What is left of one that is closing. */
const leftText = (of: Standing | null) =>
  of === null || of.state !== 'closing'
    ? 'Nothing is left to close.'
    : `${xyz(of.left)} of ${xyz(of.of)} XYZ are left to close.`;

/** Of the actors to remove, how many this run has, stopped, or never had. */
interface Removed {
  readonly runs: number;
  readonly stopped: number;
  readonly fresh: number;
}
const it = (n: number) => (n === 1 ? 'it' : 'them');
const stoppedText = (n: number, who: string) =>
  `${who} ${n === 1 ? 'was' : 'were'} stopped in this run, and no later run will have ${it(n)}.`;
/** What removing them from the next run on leaves of them in this one, which takes changes. */
function keepsText({ runs, stopped, fresh }: Removed): string {
  const all = runs + stopped + fresh;
  return [
    `this run keeps ${runs === all ? it(all) : `${String(runs)} of them`} until it ends.`,
    ...(stopped === 0 ? [] : [stoppedText(stopped, `${String(stopped)} of them`)]),
    ...(fresh === 0 ? [] : [`No run will have the other ${fresh === 1 ? 'one' : String(fresh)}.`]),
  ].join(' ');
}
/** The same where they can go from the next run on only. */
function removalText({ runs, stopped, fresh }: Removed): string {
  const all = runs + stopped + fresh;
  const alone = all === 1 ? 'It' : 'They';
  return [
    ...(runs === 0
      ? []
      : [
          `This run keeps ${runs === all ? it(all) : `${String(runs)} of them`} until it ends; no later run has ${it(runs)}.`,
        ]),
    ...(stopped === 0
      ? []
      : [stoppedText(stopped, stopped === all ? alone : `${String(stopped)} of them`)]),
    ...(fresh === 0
      ? []
      : [
          `${fresh === all ? alone : `The other ${fresh === 1 ? 'one' : String(fresh)}`} ${fresh === 1 ? 'has' : 'have'} not started: no run will have ${it(fresh)}.`,
        ]),
    ...(runs === 0 ? [] : [`To stop ${it(all)} for a while, deactivate instead.`]),
  ].join(' ');
}

function Confirm({
  label,
  busy,
  now = null,
  danger = true,
  onCancel,
  onConfirm,
}: {
  label: string;
  busy: boolean;
  /** The same in the run under way, where it can be. */
  now?: { readonly label: string; readonly onConfirm: () => void } | null;
  danger?: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  return (
    <div className={`${ui.dialogActions} ${styles.actions}`}>
      <button
        type="button"
        data-first
        className={`${ui.button} ${now === null ? ui.secondaryButton : ui.ghostButton}`}
        onClick={onCancel}
      >
        Cancel
      </button>
      {now !== null && (
        <button
          type="button"
          className={`${ui.button} ${danger ? ui.dangerOutline : ui.secondaryButton}`}
          aria-disabled={busy}
          data-shut={busy || undefined}
          onClick={now.onConfirm}
        >
          {now.label}
        </button>
      )}
      <button
        type="button"
        className={`${ui.button} ${danger ? ui.dangerButton : ''}`}
        aria-disabled={busy}
        data-shut={busy || undefined}
        onClick={onConfirm}
      >
        {label}
      </button>
    </div>
  );
}

interface Column {
  readonly label: string;
  readonly of: (a: Account) => string | undefined;
}
const TRADES = 'Trades, run';
const TRADED: Column = { label: TRADES, of: (a) => a.trades };
/** What each family does: a maker keeps its orders and moves them; the others
    send orders that end at once. */
const MAKES: readonly Column[] = [
  { label: 'Live orders', of: (a) => a.openOrders },
  { label: 'Requotes, run', of: (a) => a.requotes },
  TRADED,
];
const TAKES: readonly Column[] = [{ label: 'Orders, run', of: (a) => a.orders }, TRADED];

/** Whether no change of this run stopped it. */
const isActive = (s: Standing | null) => s === null || s.state === 'running';

function Status({
  of,
  account,
  standing,
  several,
  unsaved,
  onKeep,
}: {
  of: Line;
  account: Account | undefined;
  /** What a change of this run made of it; `null` when none touched it. */
  standing: Standing | null;
  /** One of some lines of the same actor. */
  several: boolean;
  /** What is typed and not saved of it, in words. */
  unsaved: string | null;
  /** Takes back that it was removed. */
  onKeep: (() => void) | null;
}) {
  return (
    <span className={styles.stack}>
      {of.actor === null ? (
        <span className={ui.badge}>{of.entry?.enabled === true ? 'Pending' : 'Off'}</span>
      ) : standing?.state === 'closing' ? (
        <>
          <span className={`${ui.badge} ${styles.badgeWarn}`}>Closing</span>
          <span className={`${ui.caption} ${ui.secondary}`}>
            {`${xyz(standing.left)} XYZ left${several ? ' in all' : ''}`}
          </span>
        </>
      ) : standing?.state === 'changing' ? (
        <span className={`${ui.badge} ${styles.badgeWarn}`}>Changing</span>
      ) : standing?.state === 'off' ? (
        <span className={ui.badge}>Off</span>
      ) : account?.state === 'healthy' ? (
        <span className={`${ui.badge} ${styles.badgeOk}`}>Active</span>
      ) : (
        <StateBadge of={account} />
      )}
      {of.change !== null && (
        <span className={styles.then}>
          <span className={`${ui.caption} ${ui.secondary}`}>{of.change}</span>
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
        </span>
      )}
      {unsaved !== null && <span className={`${ui.caption} ${ui.secondary}`}>{unsaved}</span>}
    </span>
  );
}

function Row({
  of,
  columns,
  account,
  standing,
  several,
  unsaved,
  open,
  picked,
  onKeep,
  onPick,
  onOpen,
}: {
  of: Line;
  columns: readonly Column[];
  account: Account | undefined;
  standing: Standing | null;
  several: boolean;
  /** What is typed and not saved of it, in words. */
  unsaved: string | null;
  open: boolean;
  picked: boolean;
  /** Takes back that it was removed. */
  onKeep: (() => void) | null;
  onPick: (on: boolean) => void;
  onOpen: (button: HTMLElement) => void;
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
        <button
          type="button"
          className={styles.rowLink}
          aria-expanded={open}
          onClick={(e) => {
            onOpen(e.currentTarget);
          }}
        >
          {of.name}
        </button>
      </td>
      <td className={`${ui.text} ${ui.secondary} ${styles.about}`}>{of.kind}</td>
      <td className={`${ui.text} ${styles.about}`} data-label="Book">
        {of.book}
      </td>
      <td className={ui.text}>
        <Status
          of={of}
          account={account}
          standing={standing}
          several={several}
          unsaved={unsaved}
          onKeep={onKeep}
        />
      </td>
      {columns.map(({ label, of: read }) => {
        const n = account === undefined ? undefined : read(account);
        // A 0 alone reads as broken: it is on, and waits.
        return label === TRADES && n === '0' && isActive(standing) ? (
          <td key={label} className={`${ui.caption} ${ui.secondary} ${styles.quiet}`}>
            No trades yet
          </td>
        ) : (
          <td key={label} data-label={label.replace(', run', '')}>
            {n === undefined ? '—' : count(n)}
          </td>
        );
      })}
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
  standing,
  over,
  takes,
  busy,
  onStop,
  onCloseNow,
  onDraft,
  onSave,
  openerRef,
  onClose,
  onError,
}: {
  of: Line;
  account: Account | undefined;
  draft: Draft | null;
  roster: Roster | null;
  standing: Standing | null;
  /** No run is live: what is shown is of the last one. */
  over: boolean;
  /** Whether this run takes changes. */
  takes: boolean;
  busy: boolean;
  /** Stops in this run one that the next ones do not have, or have off. */
  onStop: (id: string) => void;
  onCloseNow: (id: string) => void;
  onDraft: (id: string, draft: Draft | null) => void;
  onSave: (actors: readonly Entry[], said: string, now: readonly string[]) => Promise<void>;
  openerRef: RefObject<HTMLElement | null>;
  onClose: () => void;
  onError: (e: unknown) => boolean;
}) {
  const { actor, entry } = of;
  const hedges = hedgesIn(actor);
  const idle =
    actor === null || account === undefined || over || !isActive(standing)
      ? null
      : whyIdle(actor, account);
  const everyFuture = entry?.actor.type === 'maker' && entry.actor.book === 'future';
  const id = entryOf(of);
  const waits = of.change === null ? null : waitsOf(roster, id);
  /** It runs, and no later run has it on. */
  const ends = takes && roster !== null && id !== null && isOn(roster, id) && !entry?.enabled;
  return (
    <Drawer
      title={of.name}
      caption={[
        of.kind,
        of.book,
        ...(hedges === null ? [] : [hedges]),
        actor === null ? 'not in this run' : `account ${String(actor.id)}`,
      ].join(' · ')}
      openerRef={openerRef}
      onClose={onClose}
    >
      {actor !== null && (
        <Facts
          rows={
            account === undefined
              ? [['Account', 'No data yet']]
              : [
                  ...activityFacts(actor, account),
                  ['Open positions', grouped(account.positions)],
                  ['Net delta, XYZ', <Net key="net" of={account.net} />],
                  ...hedgeFacts(actor, account),
                  ['Trading PnL, run', <Pnl key="pnl" of={account.trading} />],
                  ...liquidationFacts(account.liquidated),
                ]
          }
        />
      )}
      {idle !== null && <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>{idle}</p>}
      {standing?.state === 'closing' && id !== null && (
        <div className={styles.form}>
          <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
            {standing.atOnce
              ? `Closing with market orders. ${leftText(standing)}`
              : `Closing. ${leftText(standing)} A part goes to the market every 12 s, or later when the book has too little for all that close.`}
          </p>
          {takes && !standing.atOnce && (
            <div className={ui.dialogActions}>
              <button
                type="button"
                className={`${ui.button} ${ui.dangerOutline}`}
                aria-disabled={busy}
                data-shut={busy || undefined}
                onClick={() => {
                  if (!busy) onCloseNow(id);
                }}
              >
                Close now…
              </button>
            </div>
          )}
        </div>
      )}
      {waits !== null && (
        <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
          {`This change waits for the next run. ${waits}`}
        </p>
      )}
      {ends && (
        <div className={styles.form}>
          <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
            {`It runs until this run ends. Stopped now, ${stopText(1)}`}
          </p>
          <div className={ui.dialogActions}>
            <button
              type="button"
              className={`${ui.button} ${ui.secondaryButton}`}
              aria-disabled={busy}
              data-shut={busy || undefined}
              onClick={() => {
                onStop(id);
              }}
            >
              Stop now
            </button>
          </div>
        </div>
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
            pending={of.change !== null}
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
            {of.change === GONE
              ? 'Removed, from this run too.'
              : of.change !== null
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
