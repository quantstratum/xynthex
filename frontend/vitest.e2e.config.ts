import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';

// The end to end test against `xynthex-e2e-serve` (XM4-20, X-M4 gate item
// 7): `npm run e2e`, not part of `npm run ci` (it needs the Rust binary).
export default defineConfig({
  plugins: [react()],
  test: {
    // Node: its WebSocket meets the edge; jsdom is set up by the test only
    // for the rendering, after the sockets closed (jsdom's `Event` is not
    // Node's, which Node's WebSocket dispatches).
    environment: 'node',
    include: ['e2e/**/*.test.tsx'],
    setupFiles: ['test/setup.ts'],
    // Each wait inside is bounded on a condition; this only ends a hang.
    testTimeout: 900_000,
    hookTimeout: 900_000,
  },
});
