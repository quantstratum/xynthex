// The chart's interval, indicators and type, kept in `localStorage` under a
// versioned key (a display preference, as the theme and the Chain's
// columns): one choice for every instrument, across switches and reloads.
// A stored value that does not parse, or names an unknown interval,
// indicator or type, falls back to the defaults field by field.

import { TIMEFRAMES, type Timeframe } from '../../store/candles';

export type ChartKind = 'candles' | 'line';
export type Overlay = 'vwap' | 'ema20' | 'ema50' | 'bb' | 'vol' | 'rsi' | 'macd';

export const OVERLAY_IDS: readonly Overlay[] = [
  'vwap',
  'ema20',
  'ema50',
  'bb',
  'vol',
  'rsi',
  'macd',
];

/** The key, versioned: a later shape gets a new key, not a misread. */
export const CHART_PREFS_KEY = 'xynthex.chart.v1';

export interface ChartPrefs {
  readonly tf: Timeframe;
  readonly overlays: readonly Overlay[];
  readonly kind: ChartKind;
}

export const DEFAULT_CHART_PREFS: ChartPrefs = { tf: 15, overlays: OVERLAY_IDS, kind: 'candles' };

const isOverlay = (v: unknown): v is Overlay =>
  typeof v === 'string' && (OVERLAY_IDS as readonly string[]).includes(v);

export function readChartPrefs(storage: Pick<Storage, 'getItem'> | null): ChartPrefs {
  try {
    const raw = storage?.getItem(CHART_PREFS_KEY) ?? null;
    if (raw === null) return DEFAULT_CHART_PREFS;
    const v: unknown = JSON.parse(raw);
    if (typeof v !== 'object' || v === null || Array.isArray(v)) return DEFAULT_CHART_PREFS;
    const { tf, overlays, kind } = v as { tf?: unknown; overlays?: unknown; kind?: unknown };
    return {
      tf: (TIMEFRAMES as readonly unknown[]).includes(tf)
        ? (tf as Timeframe)
        : DEFAULT_CHART_PREFS.tf,
      overlays: Array.isArray(overlays)
        ? OVERLAY_IDS.filter((o) => overlays.some((x) => x === o && isOverlay(x)))
        : DEFAULT_CHART_PREFS.overlays,
      kind: kind === 'candles' || kind === 'line' ? kind : DEFAULT_CHART_PREFS.kind,
    };
  } catch {
    return DEFAULT_CHART_PREFS;
  }
}

/** Keep the choices; a storage that refuses leaves them for this page only. */
export function writeChartPrefs(storage: Pick<Storage, 'setItem'> | null, p: ChartPrefs): void {
  try {
    storage?.setItem(
      CHART_PREFS_KEY,
      JSON.stringify({ tf: p.tf, overlays: p.overlays, kind: p.kind }),
    );
  } catch {
    // Not kept.
  }
}
