// The login page's decorative candle backdrop and fade. The design's frame holds 78 candles 14.1 px apart over volume
// bars; this draws the same geometry from a fixed seed, in the side
// tokens, so it follows the theme. It shows no market data.

import styles from './App.module.css';

const COUNT = 78;
const STEP = 14.1026;
const WIDTH = 1100;
const HEIGHT = 1000;

interface Bar {
  readonly x: number;
  readonly top: number;
  readonly bottom: number;
  readonly high: number;
  readonly low: number;
  readonly up: boolean;
  readonly volume: number;
}

/** A small deterministic generator (an LCG): the same picture on every load. */
function bars(): readonly Bar[] {
  let seed = 7;
  const next = () => {
    seed = (seed * 48271) % 2147483647;
    return seed / 2147483647;
  };
  const out: Bar[] = [];
  let close = 759;
  for (let n = 0; n < COUNT; n += 1) {
    // A drift upwards (smaller y) like the design's run: about 240 px over the frame.
    const open = close;
    close = open - 3.1 + (next() - 0.5) * 22;
    const top = Math.min(open, close);
    const bottom = Math.max(open, close, top + 2);
    out.push({
      x: 10 + n * STEP,
      top,
      bottom,
      high: top - 2 - next() * 14,
      low: bottom + 2 + next() * 14,
      up: close <= open,
      volume: 10 + next() * 60,
    });
  }
  return out;
}

const BARS = bars();

export function LoginBackdrop() {
  return (
    <div aria-hidden="true" className={styles.backdrop}>
      <svg
        viewBox={`0 0 ${String(WIDTH)} ${String(HEIGHT)}`}
        preserveAspectRatio="xMinYMax slice"
        style={{ position: 'absolute', left: 0, bottom: 0, width: '68.75vw', height: '100vh' }}
      >
        {BARS.map((b) => {
          const fill = b.up ? 'var(--buy-default)' : 'var(--sell-default)';
          return (
            <g key={b.x} fill={fill}>
              <rect x={b.x + 4} y={b.high} width={1.5} height={b.low - b.high} />
              <rect x={b.x} y={b.top} width={9} height={b.bottom - b.top} />
              <rect x={b.x} y={HEIGHT - b.volume} width={9} height={b.volume} opacity={0.35} />
            </g>
          );
        })}
      </svg>
      <div
        style={{
          position: 'absolute',
          inset: 0,
          background:
            'linear-gradient(90deg, color-mix(in srgb, var(--bg-canvas) 55%, transparent) 0%, color-mix(in srgb, var(--bg-canvas) 70%, transparent) 45%, color-mix(in srgb, var(--bg-canvas) 97%, transparent) 62%, var(--bg-canvas) 100%)',
        }}
      />
    </div>
  );
}
