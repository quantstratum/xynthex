import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { readStatus } from '../src/client/status';
import { groupLabels, groupWidth } from '../src/ui/OrderBook';
import { fitRange } from '../src/store/volMath';
import { REASON_TEXT, rejectText, rejectTitle } from '../src/ui/rejects';
import { S1_REASONS } from '../src/wire/orders';
import { publishedFromWire, showPriceGeometry } from '../src/units';

const p = publishedFromWire;

describe('the chart price axis', () => {
  it('groups thousands at the price decimals, like the legend, without float digits', () => {
    expect(showPriceGeometry(1005, p('0.5'))).toBe('1,005.00');
    expect(showPriceGeometry(1004.9999999999, p('0.01'))).toBe('1,005.00');
    expect(showPriceGeometry(0.1 + 0.2, p('0.01'))).toBe('0.30');
    expect(showPriceGeometry(1234567.125, p('0.001'))).toBe('1,234,567.125');
    expect(showPriceGeometry(-1005.5, p('0.5'))).toBe('-1,005.50');
  });
});

describe('the x range of a small chart', () => {
  const strikes = Array.from({ length: 17 }, (_, i) => 600 + i * 50);
  const on = (lo: number, hi: number) => strikes.map((k) => (k >= lo && k <= hi ? 0.5 : null));

  it('fits the plotted strikes plus a small margin, not every strike on the axis', () => {
    const r = fitRange(strikes, [on(850, 1150)]);
    expect(r).not.toBeNull();
    const [lo, hi] = r ?? [0, 0];
    expect(lo).toBeLessThan(850);
    expect(lo).toBeGreaterThan(820);
    expect(hi).toBeGreaterThan(1150);
    expect(hi).toBeLessThan(1180);
  });

  it('keeps a marker outside the plotted points in view (the forward)', () => {
    const [lo, hi] = fitRange(strikes, [on(850, 1150)], 0.04, 1300) ?? [0, 0];
    expect(lo).toBeLessThan(850);
    expect(hi).toBeGreaterThan(1300);
    expect(fitRange(strikes, [on(850, 1150)], 0.04, null)).toEqual(
      fitRange(strikes, [on(850, 1150)]),
    );
  });

  it('takes any series with a value, keeps a single point visible and gives up on none', () => {
    expect(fitRange(strikes, [on(900, 900), on(1000, 1100)])?.map(Math.round)).toEqual([892, 1108]);
    const one = fitRange([7], [[1]]) ?? [0, 0];
    expect(one[0]).toBeLessThan(7);
    expect(one[1]).toBeGreaterThan(7);
    expect(fitRange(strikes, [strikes.map(() => null)])).toBeNull();
    expect(fitRange([], [])).toBeNull();
  });
});

describe('the gateway unavailable answer under /api/', () => {
  const conf = readFileSync(join(process.cwd(), '..', 'Docker', 'nginx.conf.template'), 'utf8');
  const block = (name: string) =>
    // Up to the location's closing brace (the JSON body holds braces too).
    (new RegExp(`location ${name} \\{([\\s\\S]*?)\\n    \\}`).exec(conf)?.[1] ?? '').replace(
      /#.*$/gm,
      '',
    );

  it('502, 503 and 504 return a short JSON body with the same status and the security headers', () => {
    const api = block('/api/');
    for (const code of ['502', '503', '504']) {
      expect(api).toMatch(new RegExp(`error_page ${code} @api_${code};`));
      const named = block(`@api_${code}`);
      expect(named).toMatch(/default_type application\/json;/);
      expect(named).toContain(`return ${code} '{"error":"gateway unavailable"}';`);
      expect(named).toContain('include /etc/nginx/snippets/security-headers.conf;');
      expect(named).toMatch(/Cache-Control "no-store" always/);
    }
    // The gateway's own error answers pass through.
    expect(api).not.toMatch(/proxy_intercept_errors/);
  });

  it('a body over the limit of the services is a 413 in the JSON of each (QA N163)', () => {
    for (const [route, name, body] of [
      ['/api/', 'api', '{"reason":"Unsupported","param":"body","detail":"at most 2 MB"}'],
      ['/auth/', 'auth', '{"error":"invalid body: at most 2 MB"}'],
    ] as const) {
      expect(block(route)).toMatch(/client_max_body_size 2m;/);
      expect(block(route)).toContain(`error_page 413 @${name}_413;`);
      const named = block(`@${name}_413`);
      expect(named).toMatch(/default_type application\/json;/);
      expect(named).toContain(`return 413 '${body}';`);
      expect(named).toContain('include /etc/nginx/snippets/security-headers.conf;');
    }
  });

  it('the status poll takes that answer as transient', async () => {
    for (const status of [502, 503, 504]) {
      const r = await readStatus(() =>
        Promise.resolve({
          ok: false,
          status,
          json: () => Promise.resolve({ error: 'gateway unavailable' }),
        }),
      );
      expect(r.kind).toBe('retry');
    }
  });
});

describe('no horizontal scroll from 1024 px', () => {
  const css = (f: string) => readFileSync(join(process.cwd(), 'src', 'ui', f), 'utf8');
  it('the page column is no wider than the window, and the top bar sheds parts under 1563, 1280 and 1100 px', () => {
    const app = css('App.module.css');
    expect(/\.app \{[^}]*grid-template-columns: minmax\(0, 1fr\);/.exec(app)).not.toBeNull();
    expect(app).toMatch(/@media \(width < 1280px\) \{\s*\.clock \{\s*display: none;/);
    // The run id goes from the compact header down (QA 84; 1100 px before).
    expect(app).toMatch(
      /@media \(max-width: 1563px\) \{\s*\.runState \.runId,\s*\.runState \.sep \{\s*display: none;/,
    );
    expect(app).toMatch(/@media \(width < 1100px\) \{\s*\.accountName \{\s*display: none;/);
  });
  it('the chain toggles wrap under 1440 px', () => {
    expect(css('OptionsChain.module.css')).toMatch(
      /@media \(width < 1440px\) \{\s*\.toggles \{\s*flex-wrap: wrap;/,
    );
  });
});

describe('reject reasons in plain words', () => {
  it('a known reason reads as plain text with a hint, the raw code kept beside it', () => {
    expect(rejectText('InsufficientCollateral')).toEqual({
      text: 'Not enough collateral for this order if fully filled; reduce the size or close positions',
      code: 'InsufficientCollateral',
    });
    // The sub-reason text stays in the raw code.
    expect(rejectText('BookRefused (InsufficientLiquidity)')).toEqual({
      text: 'Not enough resting liquidity to fill it now; try a smaller size or a limit order that can rest',
      code: 'BookRefused (InsufficientLiquidity)',
    });
  });

  it('an order that would meet one of its own account says so (QA N128)', () => {
    expect(rejectText('BookRefused (SelfTradePrevention)')).toEqual({
      text: 'It would trade with your own order; cancel or move that one first',
      code: 'BookRefused (SelfTradePrevention)',
    });
  });

  it('every S1 reason has a text; an unknown one is shown as it came', () => {
    for (const r of S1_REASONS) expect(REASON_TEXT[r].length).toBeGreaterThan(0);
    expect(rejectText('SomethingNew (detail)')).toEqual({
      text: 'SomethingNew (detail)',
      code: null,
    });
    expect(rejectText('')).toEqual({ text: '', code: null });
    // Own keys only: an inherited name is not a reason.
    expect(rejectText('constructor')).toEqual({ text: 'constructor', code: null });
    expect(rejectText('toString (x)')).toEqual({ text: 'toString (x)', code: null });
  });

  it("the price band is the instrument's range; the book's risk band is relative to the market", () => {
    expect(rejectText('PriceBand').text).toBe(
      'The price is outside this instrument’s allowed price range',
    );
    expect(rejectText('BookRefused (RiskPriceBand)')).toEqual({
      text: 'The price is too far from the market; move it closer',
      code: 'BookRefused (RiskPriceBand)',
    });
    expect(rejectTitle('InvalidPrice')).toBe('The price is out of range or malformed');
    expect(rejectTitle('Unheard')).toBeUndefined();
  });
});

describe('the book grouping select fits its options', () => {
  it('is as wide as its longest option, in ch, plus padding and arrow', () => {
    for (const tick of [
      publishedFromWire('0.01'),
      publishedFromWire('0.0001'),
      publishedFromWire('0.5'),
      publishedFromWire('5'),
    ]) {
      const labels = groupLabels(tick);
      const n = Math.max(...labels.map((l) => l.length));
      expect(groupWidth(labels)).toBe(`calc(${String(n)}ch + 30px)`);
    }
    // 0.01 to 1.00: four characters, never the old 52 px that cut 0.01 to "0.0".
    expect(groupLabels(publishedFromWire('0.01'))).toContain('0.01');
    expect(groupWidth(groupLabels(publishedFromWire('0.01')))).toBe('calc(4ch + 30px)');
    expect(groupWidth(groupLabels(undefined))).toBe('calc(9ch + 30px)');
  });
});

describe('a liquidity refusal has its own hint', () => {
  it('names the cause for a market, fill or kill, or immediate or cancel order', () => {
    expect(rejectText('BookRefused (InsufficientLiquidity)').text).toBe(
      'Not enough resting liquidity to fill it now; try a smaller size or a limit order that can rest',
    );
  });
});
