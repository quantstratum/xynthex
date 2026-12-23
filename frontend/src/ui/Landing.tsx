// What the page says before the market: the pitch beside the login card and,
// under it, what Xynthex is. The build also writes both into index.html
// (prerender.mjs), so the page can be read without JavaScript.

import { Endpoints, venueEndpoints, type Endpoint } from './Endpoints';
import { Logo } from './Logo';
import { DOCS_URL, SiteFooter } from './SiteFooter';
import app from './App.module.css';
import styles from './Landing.module.css';
import ui from './ui.module.css';

const REPO_URL = 'https://github.com/quantstratum/xynthex';

export function Pitch({ endpoints }: { endpoints: readonly Endpoint[] }) {
  return (
    <section className={app.pitch}>
      <span className={app.pitchBrand}>
        <Logo size={40} />
        XYNTHEX
      </span>
      <p className={app.pitchText}>
        A simulated, deterministic exchange with deep, tight books: one perpetual, dated futures and
        eight option chains on XYZ, settled in simulated USDC. Prices, balances and open positions
        carry on from one run to the next; open orders and triggers end with each run. Futures and
        options that expire during a run settle at the expiry: their positions close at the
        settlement price and their orders end.
      </p>
      <dl className={app.stats}>
        {(
          [
            ['647', 'order books'],
            ['20 min', 'run segments'],
            ['under 30 min', 'sealing, usually'],
          ] as const
        ).map(([value, label]) => (
          <div key={label}>
            <dt>{label}</dt>
            <dd className={ui.num}>{value}</dd>
          </div>
        ))}
      </dl>
      <Endpoints list={endpoints} className={app.endpointsWide} docs={DOCS_URL} />
    </section>
  );
}

const TOPICS: readonly { title: string; text: string; href: string; link: string }[] = [
  {
    title: 'Instruments',
    text: 'Spot, a perpetual with funding, dated futures and European option chains share one underlying and one clock.',
    href: `${DOCS_URL}/concepts/instruments/`,
    link: 'Instruments',
  },
  {
    title: 'Trading APIs',
    text: 'REST and WebSocket for books, orders and account state, FIX 4.4 for order entry, and SBE for binary orders and market data. One API key works on all of them.',
    href: `${DOCS_URL}/introduction/quick-start/`,
    link: 'API quick start',
  },
  {
    title: 'Margin and liquidation',
    text: 'Orders pass a margin check before they rest, and an account below maintenance margin may only reduce risk. The live market liquidates it, with an insurance fund and auto-deleveraging behind.',
    href: `${DOCS_URL}/concepts/margin-and-liquidation/`,
    link: 'Margin rules',
  },
  {
    title: 'Deterministic replay',
    text: 'Every input is recorded, so a run replays bit for bit. The same core drives a Python and Rust environment for reinforcement learning.',
    href: REPO_URL,
    link: 'Source code on GitHub',
  },
];

export function About() {
  return (
    <section className={styles.about} aria-label="about Xynthex">
      <div className={styles.lead}>
        <h1>Xynthex: a simulated exchange for testing trading systems</h1>
        <p>
          Xynthex is an open-source exchange simulator by{' '}
          <a href="https://quantstratum.com">QuantStratum</a>, written in Rust. It runs a live
          market where automated market makers and takers trade in timed runs, and you can trade
          against them from the browser or with your own software. The market is simulated: XYZ is
          not a real asset and balances have no monetary value.
        </p>
      </div>
      <dl className={styles.topics}>
        {TOPICS.map((t) => (
          <div key={t.title}>
            <dt>{t.title}</dt>
            <dd>
              {t.text} <a href={t.href}>{t.link}</a>
            </dd>
          </div>
        ))}
      </dl>
    </section>
  );
}

/** The public instance, whose page the build writes. */
const PUBLIC = {
  protocol: 'https:',
  host: 'xynthex.quantstratum.com',
  origin: 'https://xynthex.quantstratum.com',
};

/** The page before its script runs: no backdrop, whose inline styles the CSP refuses in HTML. */
export function LandingShell() {
  return (
    <>
      <main className={app.gatePage}>
        <Pitch endpoints={venueEndpoints(PUBLIC, null)} />
        <noscript>
          <p className={app.cardText}>
            Signing in and trading need JavaScript. What Xynthex is and how to reach its APIs is
            described on this page and in the documentation.
          </p>
        </noscript>
        <SiteFooter />
      </main>
      <About />
    </>
  );
}
