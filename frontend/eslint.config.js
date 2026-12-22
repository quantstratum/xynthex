import js from '@eslint/js';
import globals from 'globals';
import reactHooks from 'eslint-plugin-react-hooks';
import tseslint from 'typescript-eslint';

// Lint bans of ADR 0015 decision 5 and its XM4-17 follow-up: no `number`
// holds a price, a quantity or an amount, and no text is formatted from
// one. Banned everywhere: parseFloat, parseInt, Number(), unary plus,
// `.map(Number)`, toFixed, toPrecision, toLocaleString and Intl. Two files
// lift a ban for a stated reason: only the chart wrapper of XM4-18, which
// turns values into geometry. `src/units.ts` keeps every ban (it parses
// ids digit by digit).
const unitBans = {
  'no-restricted-globals': [
    'error',
    { name: 'parseFloat', message: 'Prices and amounts are bigint or decimal strings (units.ts).' },
    { name: 'parseInt', message: 'Parse in units.ts.' },
  ],
  'no-restricted-syntax': [
    'error',
    {
      selector: "CallExpression[callee.name='Number']",
      message: 'No Number(): convert in units.ts.',
    },
    {
      selector: 'MemberExpression[property.name=/^(parseFloat|parseInt)$/]',
      message: 'Parse in units.ts.',
    },
    {
      selector: 'MemberExpression[property.name=/^(toFixed|toPrecision|toLocaleString)$/]',
      message: 'Format in units.ts.',
    },
    { selector: "UnaryExpression[operator='+']", message: 'No unary plus: convert in units.ts.' },
    {
      selector: "CallExpression[callee.property.name='map'][arguments.0.name='Number']",
      message: 'No .map(Number): convert in units.ts.',
    },
    {
      selector: "MemberExpression[object.name='Intl']",
      message: 'No Intl formatting: format in units.ts.',
    },
  ],
};

export default tseslint.config(
  { ignores: ['dist', 'node_modules'] },
  js.configs.recommended,
  ...tseslint.configs.strictTypeChecked,
  {
    languageOptions: {
      globals: { ...globals.browser, ...globals.node },
      parserOptions: { project: ['./tsconfig.test.json'], tsconfigRootDir: import.meta.dirname },
    },
    plugins: { 'react-hooks': reactHooks },
    rules: {
      ...reactHooks.configs.recommended.rules,
      ...unitBans,
      '@typescript-eslint/restrict-template-expressions': [
        'error',
        { allowNumber: true, allow: [{ from: 'lib', name: 'bigint' }] },
      ],
    },
  },
  {
    // The chart wrapper turns published values into geometry (ADR 0015
    // decision 4): never shown as text, never sent.
    files: ['src/ui/chart/SeriesChart.tsx'],
    rules: { 'no-restricted-syntax': 'off' },
  },
  {
    // Canvas geometry of the candle and depth charts (XM8-02): ticks and
    // lots become numbers there only, and the indicators compute on those
    // numbers. Text shown from them is formatted by `units.ts`.
    files: ['src/ui/chart/geometry.ts', 'src/ui/chart/indicators.ts'],
    rules: { 'no-restricted-syntax': 'off' },
  },
  {
    // The Black-76 solver: implied volatility and greeks from exact inputs,
    // as numbers inside the solver only; the results are indicators.
    files: ['src/store/black76.ts', 'src/store/volMath.ts'],
    rules: { 'no-restricted-syntax': 'off' },
  },
  {
    // Colour arithmetic on the design tokens (WCAG contrast), not units.
    files: ['test/tokens.test.ts'],
    rules: { 'no-restricted-syntax': 'off', 'no-restricted-globals': 'off' },
  },
  { files: ['eslint.config.js', 'prerender.mjs'], ...tseslint.configs.disableTypeChecked },
);
