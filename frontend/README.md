# Xynthex frontend

React and TypeScript on Vite (ADR 0015). It speaks the WS and REST
protocol of `docs/design/gateway.md` section 13 to the gateway that serves
it, on the same origin.

- `make frontend-ci` from the repository root: the pinned Node check,
  `npm ci`, format, lint, type check, tests and build.
- `npm run dev` in this directory: the Vite server, proxying `/ws` and
  `/api` to `XYNTHEX_GATEWAY` (default `http://127.0.0.1:8080`).

Layout: `src/units.ts` is the only place that turns ticks, lots and
published decimals into text or back; `src/wire` decodes the wire;
`src/store` holds the market state with no React or DOM; `src/client`
holds the two WS connections; `src/ui` the components.

The trading screen (`src/ui/App.tsx`) follows the design tokens in
`src/ui/tokens.css`; `data-theme` on the root picks dark, light or cvd.
Candles (`src/store/candles.ts`) are built from the trades this client
saw, so the chart starts empty on connect; indicators
(`src/ui/chart/indicators.ts`) are pure functions on chart geometry.
Values the wire does not carry yet are marked "Needs backend" in the UI.
The fonts in `src/ui/fonts` are Geist and Geist Mono under the SIL Open
Font License (`OFL.txt`).
