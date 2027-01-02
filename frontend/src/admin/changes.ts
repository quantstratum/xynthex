// What a change of the actors changes, in the words and units of their form.
import { grouped, type ActorChange, type RosterChange } from './api';
import {
  BOOKS_OF_DESK,
  CHOICES,
  FIELDS,
  HEDGES,
  plainOf,
  RELATIONS,
  TYPES,
  withUnit,
  type Field,
} from './roster';

/** A parameter with a few values, named. */
interface Named {
  readonly key: string;
  readonly label: string;
  readonly options: Readonly<Record<string, string>>;
}
const named = (
  key: string,
  label: string,
  options: readonly { readonly value: string | number; readonly label: string }[],
): Named => ({
  key,
  label,
  options: Object.fromEntries(options.map((o) => [String(o.value), o.label])),
});

/** The form of a market maker of several books has the same field for its
    linear books and for its options: here each says which. */
const PARTS: readonly (readonly [string, string])[] = [
  ['linear.', 'Linear books'],
  ['options.', 'Options'],
];
const inPart = (f: Field): Field => {
  const part = PARTS.find(([key]) => f.key.startsWith(key))?.[1];
  if (part === undefined) return f;
  return { ...f, label: `${part}, ${f.label.charAt(0).toLowerCase()}${f.label.slice(1)}` };
};

/** Every parameter of a type, in the order of its form. */
const PARAMETERS: ReadonlyMap<string, readonly (Field | Named)[]> = new Map(
  TYPES.map(({ id }) => {
    const choice = CHOICES[id];
    const byId = (all: readonly { readonly id: string; readonly label: string }[]) =>
      all.map((r) => ({ value: r.id, label: r.label }));
    return [
      id,
      [
        named(
          'type',
          'Type',
          TYPES.map((t) => ({ value: t.id, label: t.label })),
        ),
        ...(choice === undefined ? [] : [named(choice.key, choice.label, choice.options)]),
        ...(id === 'relation' ? [named('relations', 'Relations', byId(RELATIONS))] : []),
        ...(id === 'desk'
          ? [
              named('books', 'Books it quotes', byId(BOOKS_OF_DESK)),
              named('hedge.book', 'Hedges in', HEDGES),
            ]
          : []),
        ...FIELDS[id].map(inPart),
      ],
    ];
  }),
);

/** The same for the service, which names them in the CSV (parameters.json there). */
export const parametersFile = () => {
  const of = (p: Field | Named) =>
    'options' in p
      ? { label: p.label, unit: '', shift: 0, options: p.options }
      : { label: p.label, unit: p.unit, shift: p.shift };
  const all = Array.from(PARAMETERS, ([type, some]) => [
    type,
    Object.fromEntries(some.map((p) => [p.key, of(p)])),
  ]);
  return `${JSON.stringify(Object.fromEntries(all), null, 2)}\n`;
};

/** A parameter that changed: its name, and "6,000 → 1,500 ms". */
export type Changed = readonly [label: string, values: string];

export function changedOf(c: ActorChange): readonly Changed[] {
  const all = PARAMETERS.get(c.type) ?? [];
  const at = (key: string) => {
    const n = all.findIndex((p) => p.key === key);
    return n < 0 ? all.length : n;
  };
  const fields = [...(c.fields ?? [])].sort((a, b) => at(a.key) - at(b.key));
  const renamed: readonly Changed[] =
    c.was === undefined ? [] : [['Name', `${c.was} → ${c.actor}`]];
  return [
    ...renamed,
    ...fields.map((f): Changed => {
      const p = all[at(f.key)];
      const shown = (v: string | null, unit: boolean) => {
        if (v === null) return '—';
        if (p === undefined) return v;
        if ('options' in p)
          return v
            .split('+')
            .map((one) => p.options[one] ?? one)
            .join(', ');
        const plain = plainOf(v, p);
        return plain === null ? v : withUnit(plain, unit ? p : { ...p, unit: '' });
      };
      // The unit once, at the end.
      return [p?.label ?? f.key, `${shown(f.old, f.new === null)} → ${shown(f.new, true)}`];
    }),
  ];
}

/** Those that come, go, or are turned on or off, together. */
export const movedOf = (actors: readonly ActorChange[]) => {
  const names = (label: string, is: (c: ActorChange) => boolean) => ({
    label,
    names: actors.filter(is).map((c) => c.actor),
  });
  return [
    names('Added', (c) => c.change === 'added'),
    names('Removed', (c) => c.change === 'removed'),
    names('Activated', (c) => c.enabled === true),
    names('Deactivated', (c) => c.enabled === false),
  ].filter((g) => g.names.length > 0);
};

/** What was too much to keep. */
export const cutText = (cut: number) =>
  `${grouped(cut)} more ${cut === 1 ? 'change was' : 'changes were'} not kept: too many at once`;

/** What changes, and then what is saved for the next runs only, with the words that say so. */
export const partsOf = ({ actors, saved = [] }: RosterChange) =>
  [
    { actors, when: '' },
    { actors: saved, when: 'next run' },
  ].filter((p) => p.actors.length > 0);

/** The most of a list a line says. */
const MOST = 3;
const some = (all: readonly string[], join: string) =>
  all.length <= MOST
    ? all.join(join)
    : `${all.slice(0, MOST).join(join)} and ${grouped(all.length - MOST)} more`;

/** The change in a few lines, each actor named once: an only one, by the entry. */
export function summary(change: RosterChange): readonly string[] {
  const parts = partsOf(change);
  const names = new Set(parts.flatMap((p) => p.actors.map((c) => c.actor)));
  const only = names.size === 1 && parts.every((p) => p.actors.length === 1) && change.cut === 0;
  const lines = parts.flatMap(({ actors, when }) =>
    [
      ...movedOf(actors).map((g) => `${g.label}${only ? '' : ` ${some(g.names, ', ')}`}`),
      ...actors
        .map((c) => ({ c, changed: changedOf(c) }))
        .filter((a) => a.changed.length > 0)
        .map(
          ({ c, changed }) =>
            `${only ? '' : `${c.actor}: `}${some(
              changed.map(([label, values]) => `${label} ${values}`),
              '; ',
            )}`,
        ),
    ].map((line) => (when === '' ? line : `${line} (${when})`)),
  );
  const more = lines.length - MOST;
  return [
    ...lines.slice(0, MOST),
    ...(more > 0 ? [`${grouped(more)} more`] : []),
    ...(change.cut > 0 ? [cutText(change.cut)] : []),
  ];
}
