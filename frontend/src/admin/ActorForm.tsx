import { Fragment, memo, useEffect, useId, useRef, useState } from 'react';
import { Icon } from '../ui/Icon';
import ui from '../ui/ui.module.css';
import { messageOf } from './api';
import { onSubmit, TextField } from './parts';
import {
  BOOKS_OF_DESK,
  booksOf,
  CHOICES,
  conflictsOf,
  freeNames,
  groupsOf,
  HEDGES,
  lowInventoryWith,
  NEW_BOOKS,
  newDesk,
  onlyOptions,
  parse,
  RELATIONS,
  SEVERAL,
  shownOf,
  takesChanges,
  TYPES,
  valueAt,
  withBooks,
  withFreeSpread,
  withUnit,
  withValue,
  type ActorType,
  type Config,
  type Entry,
  type Option,
  type Roster,
} from './roster';
import styles from './Admin.module.css';

/** What a name may be (roster.rs `named`). */
const NAME = /^[A-Za-z0-9._-]{1,40}$/;
const MOST = 20;
/** What a maker may hold of a future: one of one book, and one of several. */
const LIMITS = ['limit', 'pastLimit', 'linear.limit'];

function Select({
  label,
  options,
  value,
  onValue,
}: {
  label: string;
  options: readonly Option[];
  value: unknown;
  onValue: (v: string | number) => void;
}) {
  const id = useId();
  return (
    <div className={ui.field}>
      <label className={ui.fieldLabel} htmlFor={id}>
        <span>{label}</span>
      </label>
      <span className={ui.selectBox}>
        <select
          id={id}
          value={String(value)}
          onChange={(e) => {
            const chosen = options.find((o) => String(o.value) === e.target.value);
            if (chosen !== undefined) onValue(chosen.value);
          }}
        >
          {options.map((o) => (
            <option key={o.value} value={o.value}>
              {o.label}
            </option>
          ))}
        </select>
        <Icon name="chevron-down" />
      </span>
    </div>
  );
}

/** Boxes to tick of one parameter. */
function Checks({
  legend,
  options,
  value,
  problem,
  onValue,
}: {
  legend: string;
  options: readonly { readonly id: string; readonly label: string }[];
  value: readonly unknown[];
  problem: string | null;
  onValue: (v: readonly string[]) => void;
}) {
  return (
    <fieldset className={styles.checks}>
      <legend className={ui.fieldLabel}>{legend}</legend>
      {options.map((o) => (
        <label key={o.id} className={ui.checkbox}>
          <input
            type="checkbox"
            checked={value.includes(o.id)}
            aria-invalid={problem !== null}
            onChange={(e) => {
              onValue(
                options
                  .map((x) => x.id)
                  .filter((id) => (id === o.id ? e.target.checked : value.includes(id))),
              );
            }}
          />
          {o.label}
        </label>
      ))}
      {problem !== null && (
        <span role="alert" className={`${ui.caption} ${ui.fieldError}`}>
          {problem}
        </span>
      )}
    </fieldset>
  );
}

/** How long the typing has to rest before the notice is read out. */
const REST_MS = 1_000;
/**
 * The notice of a low inventory. On screen it follows each key; a screen
 * reader hears it once the typing rests, and only when it changed.
 */
function LowNotice({ text }: { text: string | null }) {
  const [told, setTold] = useState<string | null>(null);
  useEffect(() => {
    const timer = setTimeout(() => {
      setTold(text);
    }, REST_MS);
    return () => {
      clearTimeout(timer);
    };
  }, [text]);
  return (
    <>
      {text !== null && (
        <p aria-hidden="true" className={`${ui.notice} ${styles.flat}`}>
          {text}
        </p>
      )}
      <span role="status" className={ui.srOnly}>
        {told}
      </span>
    </>
  );
}

/** What was typed of an actor and is not saved, to open it again with it. */
export interface Draft {
  readonly named: string | null;
  readonly edits: ReadonlyMap<string, unknown>;
  readonly typed: ReadonlyMap<string, string>;
  /** Of a new one: what it starts from, and how many. */
  readonly start: Config;
  readonly copies: string;
}
/** One the page keeps. */
export interface KeptDraft extends Draft {
  /** The roster it was typed over: another is seen before it is saved. */
  readonly revision: string;
  readonly name: string;
  /** Of a new one: how its form opened. */
  readonly like: { readonly of: Entry; readonly from: string | null } | null;
}
/** By the entry's id, and of the new ones by `newKey` (Actors.tsx). */
export type Drafts = ReadonlyMap<string, KeptDraft>;

/**
 * The parameters of an actor: one of the roster, or a new one like `of`. What
 * is typed is kept apart from `of`, so it outlives a roster read again. The
 * page's readings do not draw it again: a list open in it stays open.
 */
export const ActorForm = memo(function ActorForm({
  of,
  isNew,
  draft = null,
  roster,
  pending = false,
  onDraft,
  onSave,
  onCancel,
  onError,
}: {
  of: Entry;
  isNew: boolean;
  /** Saved, and not so in this run yet. */
  pending?: boolean;
  /** What it starts with; later ones are its own. */
  draft?: Draft | null;
  roster: Roster;
  /** What is not saved of it now, `null` when nothing is. */
  onDraft?: (id: string, draft: Draft | null) => void;
  /** Keeps these actors for the next runs, and changes those of `now` in this one. */
  onSave: (actors: readonly Entry[], said: string, now: readonly string[]) => Promise<void>;
  onCancel: () => void;
  onError: (e: unknown) => boolean;
}) {
  const [named, setNamed] = useState<string | null>(draft?.named ?? null);
  const [start, setStart] = useState<Config>(draft?.start ?? of.actor);
  const [edits, setEdits] = useState<ReadonlyMap<string, unknown>>(draft?.edits ?? new Map());
  const [typed, setTyped] = useState<ReadonlyMap<string, string>>(draft?.typed ?? new Map());
  const [copies, setCopies] = useState(draft?.copies ?? '1');
  const [checked, setChecked] = useState(false);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  const form = useRef<HTMLFormElement>(null);
  /** Times it was sent with something wrong in it: the focus goes there. */
  const [wrong, setWrong] = useState(0);
  useEffect(() => {
    if (wrong > 0) form.current?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus();
  }, [wrong]);
  const chosen = Array.from(edits).reduce(
    (c, [key, v]) => withValue(c, key, v),
    isNew ? start : of.actor,
  );
  const config = isNew ? withFreeSpread(roster, chosen) : chosen;
  // Until it is typed, a new actor's name follows its type and its book.
  const name = named ?? (isNew ? (freeNames(roster, config, 1)[0] ?? '') : of.name);
  const put = (key: string, v: unknown) => {
    setEdits((was) => new Map(was).set(key, v));
  };
  const groups = groupsOf(config);
  const fields = groups.flatMap((g) => g.fields);
  const books = booksOf(config);
  const choice = CHOICES[config.type];
  const relations = Array.isArray(config.relations) ? (config.relations as unknown[]) : [];
  const many = copies !== '1';
  const off = !isNew && !of.enabled;

  const read = fields.map((f) => {
    const text = typed.get(f.key) ?? shownOf(config, f);
    // What is not touched stays as it is, to its last digit.
    const same = text === shownOf(config, f);
    return { f, text, parsed: same ? null : parse(f, text) };
  });
  const problemOf = (r: (typeof read)[number]) =>
    r.parsed !== null && 'problem' in r.parsed ? r.parsed.problem : null;
  const nameProblem = many || NAME.test(name) ? null : 'Up to 40 letters, digits, -, _ or .';
  const count = parse(
    { key: '', label: '', unit: '', shift: 0, decimal: false, min: '1', max: String(MOST) },
    copies,
  );
  const countProblem = 'problem' in count ? count.problem : null;
  const copiesToAdd = 'value' in count && typeof count.value === 'number' ? count.value : 1;
  const noneChosen =
    (config.type === 'relation' && relations.length === 0) ||
    (config.type === 'desk' && books.length === 0)
      ? 'Choose at least one'
      : null;
  const edited = isNew || name !== of.name || edits.size > 0 || read.some((r) => r.parsed !== null);

  // A new one just opened has nothing to lose.
  const touched = isNew
    ? named !== null || edits.size > 0 || typed.size > 0 || many || start !== of.actor
    : edited;

  useEffect(() => {
    onDraft?.(of.id, touched ? { named, edits, typed, start, copies } : null);
  }, [onDraft, of.id, touched, named, edits, typed, start, copies]);

  const reset = (actor: Config) => {
    setStart(actor);
    setEdits(new Map());
    setTyped(new Map());
    setChecked(false);
    setFailed(null);
    setCopies('1');
  };
  const actor = read.reduce(
    (c, r) =>
      r.parsed !== null && 'value' in r.parsed ? withValue(c, r.f.key, r.parsed.value) : c,
    config,
  );
  // Between fields, once each is right.
  const conflicts = read.some((r) => problemOf(r) !== null)
    ? new Map<string, string>()
    : conflictsOf(roster, actor, isNew ? null : of.id, copiesToAdd);

  const live = takesChanges(roster) && !off;
  const errorOf = (r: (typeof read)[number]) =>
    problemOf(r) ?? (checked ? (conflicts.get(r.f.key) ?? null) : null);
  // It blocks nothing. Of one that is off there is nothing to add up, nor of
  // a limit that is wrong.
  const badLimit = read.some((r) => LIMITS.includes(r.f.key) && errorOf(r) !== null);
  const low =
    off || badLimit ? null : lowInventoryWith(roster, { ...of, id: isNew ? '' : of.id, actor });
  const runs = roster.running.actors.some((e) => e.id === of.id && e.enabled);
  const save = async (now: boolean) => {
    if (busy || !(edited || (now && pending))) return;
    setChecked(true);
    setFailed(null);
    if (
      read.some((r) => problemOf(r) !== null) ||
      nameProblem !== null ||
      countProblem !== null ||
      noneChosen !== null ||
      conflicts.size > 0
    ) {
      setWrong((n) => n + 1);
      return;
    }
    const names = many ? freeNames(roster, actor, copiesToAdd) : [name];
    const ids = many ? names : freeNames(roster, actor, 1);
    const actors = isNew
      ? [
          ...roster.actors,
          ...names.map((x, k) => ({ id: ids[k] ?? x, name: x, enabled: true, actor })),
        ]
      : roster.actors.map((e) => (e.id === of.id ? { ...e, name, actor } : e));
    setBusy(true);
    try {
      await onSave(
        actors,
        isNew
          ? `${names.length === 1 ? (names[0] ?? '') : `${String(names.length)} actors`} added.`
          : `${name} saved.`,
        !now ? [] : isNew ? names.map((x, k) => ids[k] ?? x) : [of.id],
      );
      onDraft?.(of.id, null);
    } catch (e) {
      setBusy(false);
      if (!onError(e)) setFailed(messageOf(e));
    }
  };

  return (
    <form ref={form} className={styles.form} noValidate onSubmit={onSubmit(() => save(false))}>
      {isNew && (
        <Select
          label="Type"
          options={TYPES.filter((t) => t.id !== 'desk').map((t) => ({
            value: t.id,
            label: t.label,
          }))}
          value={config.type === 'desk' ? 'maker' : config.type}
          onValue={(v) => {
            const like = roster.factory.find((e) => e.actor.type === (v as ActorType));
            if (like !== undefined) reset(like.actor);
          }}
        />
      )}
      {isNew && (config.type === 'maker' || config.type === 'desk') ? (
        <Select
          label="Book"
          options={NEW_BOOKS}
          value={config.type === 'maker' ? config.book : onlyOptions(books) ? 'option' : 'several'}
          onValue={(v) => {
            if (v === 'several' || v === 'option') {
              reset(newDesk(v === 'option' ? ['option'] : SEVERAL));
              return;
            }
            if (config.type === 'maker') {
              put('book', v);
              return;
            }
            const makers = roster.factory.filter((e) => e.actor.type === 'maker');
            const like = makers.find((e) => e.actor.book === v) ?? makers[0];
            if (like !== undefined) reset({ ...like.actor, book: v });
          }}
        />
      ) : choice !== undefined ? (
        <Select
          label={choice.label}
          options={choice.options}
          value={config[choice.key]}
          onValue={(v) => {
            put(choice.key, v);
          }}
        />
      ) : null}
      {!many && (
        <TextField
          label="Name"
          value={name}
          error={checked ? nameProblem : null}
          onValue={setNamed}
          autoComplete="off"
        />
      )}
      {isNew && config.type !== 'maker' && config.type !== 'desk' && (
        <TextField
          label="How many"
          hint={many ? 'named in order' : `up to ${String(MOST)}`}
          inputMode="numeric"
          value={copies}
          error={checked ? countProblem : null}
          onValue={setCopies}
          autoComplete="off"
        />
      )}
      {config.type === 'relation' && (
        <Checks
          legend="Relations"
          options={RELATIONS}
          value={relations}
          problem={checked ? noneChosen : null}
          onValue={(has) => {
            put('relations', has);
          }}
        />
      )}
      {config.type === 'desk' && (
        <>
          <Checks
            legend="Books it quotes"
            options={BOOKS_OF_DESK}
            value={books}
            problem={checked ? noneChosen : null}
            onValue={(has) => {
              const next = withBooks(config, has);
              for (const key of ['books', 'linear', 'options']) put(key, next[key]);
            }}
          />
          <Select
            label="Hedges in"
            options={HEDGES}
            value={valueAt(config, 'hedge.book')}
            onValue={(v) => {
              put('hedge.book', v);
            }}
          />
        </>
      )}
      {fields.some((f) => f.unit === 'lots') && (
        <p className={`${ui.caption} ${ui.muted} ${styles.flat}`}>
          {config.type === 'desk'
            ? 'A lot of an option is 0.1 XYZ.'
            : config.type === 'retail'
              ? 'A lot is 0.001 XYZ on spot, 0.01 XYZ on a future, 0.1 XYZ on an option and 1 XYZ on the perpetual.'
              : 'A lot is 0.001 XYZ on spot, 0.01 XYZ on a future and 1 XYZ on the perpetual.'}
        </p>
      )}
      {groups.map((g) => {
        const inputs = (
          <div className={styles.fields}>
            {read
              .filter((r) => g.fields.includes(r.f))
              .map((r) => (
                <NumberField
                  key={r.f.key}
                  label={r.f.label}
                  unit={r.f.unit}
                  hint={r.f.hint}
                  was={!isNew && r.parsed !== null ? withUnit(shownOf(of.actor, r.f), r.f) : null}
                  value={r.text}
                  error={errorOf(r)}
                  onValue={(v) => {
                    setTyped((t) => new Map(t).set(r.f.key, v));
                  }}
                />
              ))}
          </div>
        );
        return g.title === null ? (
          <Fragment key="">{inputs}</Fragment>
        ) : (
          <fieldset key={g.title} className={styles.checks}>
            <legend className={ui.heading}>{g.title}</legend>
            {inputs}
          </fieldset>
        );
      })}
      {(config.type === 'retail' || config.type === 'limit') && (
        <p className={`${ui.caption} ${ui.muted} ${styles.flat}`}>
          The time between orders is an average: they come faster or slower with the market&apos;s
          activity.
        </p>
      )}
      <LowNotice text={low} />
      {failed !== null && (
        <p role="alert" className={`${ui.notice} ${ui.noticeError} ${styles.flat}`}>
          {`Not saved. ${failed}`}
        </p>
      )}
      <p className={`${ui.caption} ${ui.muted} ${styles.flat}`}>
        {off
          ? 'It is off: changes are saved, and it starts when you activate it.'
          : !live
            ? 'The next run starts with it, and so do later ones, until you change it again. This run stays as it is.'
            : isNew || !runs
              ? `Saved, it starts with the next run. ${isNew ? 'Added' : 'Applied'} now, it starts in this one within seconds. Both last until you change it again.`
              : 'Saved, it changes with the next run. Applied now, its orders are cancelled and it starts again in this one, with the position it has. Both last until you change it again.'}
      </p>
      <div className={`${ui.dialogActions} ${styles.actions}`}>
        <button
          type="button"
          className={`${ui.button} ${live ? ui.ghostButton : ui.secondaryButton}`}
          onClick={() => {
            onDraft?.(of.id, null);
            onCancel();
          }}
        >
          Cancel
        </button>
        {live && (
          <button
            type="button"
            className={`${ui.button} ${ui.secondaryButton}`}
            aria-disabled={busy || !(edited || pending)}
            data-shut={busy || !(edited || pending) || undefined}
            onClick={() => void save(true)}
          >
            {isNew ? 'Add now' : 'Apply now'}
          </button>
        )}
        <button
          type="submit"
          className={ui.button}
          aria-disabled={busy || !edited}
          data-shut={busy || !edited || undefined}
        >
          {busy ? 'Saving…' : isNew ? 'Add for next run' : off ? 'Save' : 'Save for next run'}
        </button>
      </div>
    </form>
  );
});

function NumberField({
  label,
  unit,
  hint,
  was,
  value,
  error,
  onValue,
}: {
  label: string;
  unit: string;
  hint: string | undefined;
  /** The value kept, when another is typed. */
  was: string | null;
  value: string;
  error: string | null;
  onValue: (v: string) => void;
}) {
  const id = useId();
  return (
    <div className={ui.field}>
      <label className={ui.fieldLabel} htmlFor={id}>
        <span>{label}</span>
        {was !== null && <span className={ui.fieldHint}>{`was ${was}`}</span>}
      </label>
      <span className={ui.inputBox}>
        <input
          id={id}
          inputMode="decimal"
          autoComplete="off"
          value={value}
          aria-invalid={error !== null}
          aria-describedby={[
            `${id}-unit`,
            ...(hint === undefined ? [] : [`${id}-hint`]),
            ...(error === null ? [] : [`${id}-error`]),
          ].join(' ')}
          onChange={(e) => {
            onValue(e.target.value);
          }}
        />
        <span id={`${id}-unit`} className={ui.unit}>
          {unit}
        </span>
      </span>
      {hint !== undefined && (
        <span id={`${id}-hint`} className={`${ui.caption} ${ui.muted}`}>
          {hint}
        </span>
      )}
      {error !== null && (
        <span id={`${id}-error`} className={`${ui.caption} ${ui.fieldError}`}>
          {error}
        </span>
      )}
    </div>
  );
}
