import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// The colour tokens of `src/ui/tokens.css`, checked so a change cannot
// regress: WCAG 2 contrast of every token used for text on every
// background of its theme, and the CVD theme's colours kept apart under
// simulated colour blindness (Machado et al. 2009, severity 1).

const css = readFileSync(new URL('../src/ui/tokens.css', import.meta.url), 'utf8');

/** The declarations of the last block that `selector` opens (the dark block's selector list names cvd too). */
function block(selector: RegExp): Record<string, string> {
  const all = [...css.matchAll(new RegExp(selector.source, 'gm'))];
  const m = all.at(-1);
  if (m === undefined) throw new Error(`no block ${selector.source}`);
  const start = m.index + m[0].length;
  const body = css.slice(start, css.indexOf('}', start));
  const out: Record<string, string> = {};
  for (const [, name, value] of body.matchAll(
    /--([a-z0-9-]+):\s*(#[0-9a-fA-F]{6}(?:[0-9a-fA-F]{2})?)\b/g,
  )) {
    if (name !== undefined && value !== undefined) out[name] = value.toLowerCase();
  }
  return out;
}

const dark = block(/^:root,\n:root\[data-theme='dark'\],\n:root\[data-theme='cvd'\] \{/m);
const themes: Record<string, Record<string, string>> = {
  dark,
  cvd: { ...dark, ...block(/^:root\[data-theme='cvd'\] \{/m) },
  light: block(/^:root\[data-theme='light'\] \{/m),
};

const channel = (hex: string, i: number): number => {
  const v = parseInt(hex.slice(1 + 2 * i, 3 + 2 * i), 16) / 255;
  return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
};
const linear = (hex: string): [number, number, number] => [
  channel(hex, 0),
  channel(hex, 1),
  channel(hex, 2),
];
const luminance = (hex: string): number => {
  const [r, g, b] = linear(hex);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const contrast = (a: string, b: string): number => {
  const [x, y] = [luminance(a), luminance(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
};

const TEXT = [
  'text-primary',
  'text-secondary',
  'text-muted',
  'accent-text',
  'buy-text',
  'sell-text',
  'status-live',
  'status-starting',
  'status-sealing',
  'status-error',
  'chart-axis',
];
const BACKGROUNDS = ['bg-canvas', 'bg-panel', 'bg-elevated', 'bg-inset', 'bg-hover'];
const ON_FILL: [string, string][] = [
  ['text-on-side', 'buy-default'],
  ['text-on-side', 'sell-default'],
  ['text-on-accent', 'accent-default'],
  ['text-on-side', 'status-error'],
  // Hover and pressed: a button's text stays readable in every state.
  ...['buy', 'sell', 'error'].flatMap((k): [string, string][] => [
    ['text-on-side', `${k}-hover`],
    ['text-on-side', `${k}-pressed`],
  ]),
  ['text-on-accent', 'accent-hover'],
  ['text-on-accent', 'accent-pressed'],
  ['text-primary', 'secondary-hover'],
  ['text-primary', 'secondary-pressed'],
];

const MACHADO = {
  deuteranopia: [
    [0.367322, 0.860646, -0.227968],
    [0.280085, 0.672501, 0.047413],
    [-0.01182, 0.04294, 0.968881],
  ],
  protanopia: [
    [0.152286, 1.052583, -0.204868],
    [0.114503, 0.786281, 0.099216],
    [-0.003882, -0.048116, 1.051998],
  ],
} as const;

/** sRGB (0..255) of `hex` as seen with `kind`. */
function simulate(hex: string, kind: keyof typeof MACHADO): number[] {
  const l = linear(hex);
  return MACHADO[kind].map((row) => {
    const v = Math.min(1, Math.max(0, row[0] * l[0] + row[1] * l[1] + row[2] * l[2]));
    return 255 * (v <= 0.0031308 ? 12.92 * v : 1.055 * v ** (1 / 2.4) - 0.055);
  });
}
const apart = (a: string, b: string, kind: keyof typeof MACHADO): number => {
  const x = simulate(a, kind);
  const y = simulate(b, kind);
  return Math.hypot(...x.map((v, i) => v - (y[i] ?? 0)));
};

describe('design tokens', () => {
  it('parses all three themes', () => {
    for (const t of Object.values(themes)) {
      for (const k of [...TEXT, ...BACKGROUNDS]) expect(t[k], k).toMatch(/^#[0-9a-f]{6}$/);
    }
  });

  it('text tokens are at least 4.5:1 on every background (WCAG 1.4.3)', () => {
    const fails: string[] = [];
    for (const [name, t] of Object.entries(themes)) {
      for (const fg of TEXT)
        for (const bg of BACKGROUNDS) {
          const r = contrast(t[fg] ?? '', t[bg] ?? '');
          if (r < 4.5) fails.push(`${name} ${fg} on ${bg}: ${r.toFixed(2)}`);
        }
      for (const [fg, bg] of ON_FILL) {
        const r = contrast(t[fg] ?? '', t[bg] ?? '');
        if (r < 4.5) fails.push(`${name} ${fg} on ${bg}: ${r.toFixed(2)}`);
      }
    }
    expect(fails).toEqual([]);
  });

  it('a key face never takes contrast from its text: the light or the shade stays in a corner', () => {
    // ON_FILL checks the text on the bare fills; under white text the light ends at 10 %, under black
    // text the shade begins at 90 % (the reverse when pressed).
    expect(css).toMatch(
      /--key-face-white-text: linear-gradient\(145deg, #ffffff29, #00000000 10%,/,
    );
    expect(css).toMatch(
      /--key-face-black-text: linear-gradient\(145deg, #ffffff29, #00000000 90%,/,
    );
    expect(css).toMatch(
      /--key-face-white-text-pressed: linear-gradient\(145deg, #00000024, #00000000 90%,/,
    );
    expect(css).toMatch(
      /--key-face-black-text-pressed: linear-gradient\(145deg, #00000024, #00000000 10%,/,
    );
    const white = (t: Record<string, string>) => contrast(t['text-on-side'] ?? '', '#ffffff') < 1.1;
    expect(Object.entries(themes).map(([name, t]) => [name, white(t)])).toEqual([
      ['dark', false],
      ['cvd', false],
      ['light', true],
    ]);
  });

  it('error and sealing text is at least 4.5:1 on its own subtle fill, over the panel', () => {
    for (const [name, t] of Object.entries(themes))
      for (const k of ['status-error', 'status-sealing']) {
        const fill = t[`${k}-subtle`] ?? '';
        const under = t['bg-panel'] ?? '';
        expect(fill, `${name} ${k}-subtle`).toMatch(/^#[0-9a-f]{8}$/);
        const byte = (hex: string, i: number) => parseInt(hex.slice(1 + 2 * i, 3 + 2 * i), 16);
        const alpha = byte(fill, 3) / 255;
        const over = [0, 1, 2]
          .map((i) => Math.round(byte(fill, i) * alpha + byte(under, i) * (1 - alpha)))
          .map((v) => v.toString(16).padStart(2, '0'))
          .join('');
        expect(contrast(t[k] ?? '', `#${over}`), `${name} ${k}`).toBeGreaterThanOrEqual(4.5);
      }
  });

  it('chart lines are at least 3:1 on the panel (WCAG 1.4.11)', () => {
    for (const [name, t] of Object.entries(themes))
      for (const k of [
        'chart-band',
        'chart-ema-fast',
        'chart-ema-slow',
        'chart-vwap',
        'buy-default',
        'sell-default',
      ])
        expect(contrast(t[k] ?? '', t['bg-panel'] ?? ''), `${name} ${k}`).toBeGreaterThanOrEqual(3);
  });

  it('the chart readout colours are text: at least 4.5:1 on the panel', () => {
    // VWAP, EMA 20 and EMA 50 colour the readout's 11 px text, not only lines.
    for (const [name, t] of Object.entries(themes))
      for (const k of ['chart-vwap', 'chart-ema-fast', 'chart-ema-slow'])
        expect(contrast(t[k] ?? '', t['bg-panel'] ?? ''), `${name} ${k}`).toBeGreaterThanOrEqual(
          4.5,
        );
  });

  it('the CVD theme keeps its colours apart under deuteranopia and protanopia', () => {
    const t = themes['cvd'] ?? {};
    const groups = [
      ['buy-default', 'sell-default', 'chart-ema-fast', 'chart-ema-slow', 'chart-vwap'],
      ['status-live', 'status-starting', 'status-sealing'],
    ];
    const close: string[] = [];
    for (const g of groups)
      for (let i = 0; i < g.length; i++)
        for (let j = i + 1; j < g.length; j++)
          for (const kind of ['deuteranopia', 'protanopia'] as const) {
            const d = apart(t[g[i] ?? ''] ?? '', t[g[j] ?? ''] ?? '', kind);
            if (d < 100) close.push(`${g[i] ?? ''} ~ ${g[j] ?? ''} (${kind}): ${d.toFixed(0)}`);
          }
    expect(close).toEqual([]);
  });
});
