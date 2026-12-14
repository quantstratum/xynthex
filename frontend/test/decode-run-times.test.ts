// The run times and phase on welcome and runStatus, decoded by the frontend
// only. These are not in the shared vectors (vectors/ws-market.json), which
// the backend's own vector test also reads: they join that file with the
// backend change that sends these fields.

import { describe, expect, it } from 'vitest';
import { decodeServer, DecodeError } from '../src/wire/decode';

/** A decoded value with every bigint as its digit string. */
function normal(v: unknown): unknown {
  if (typeof v === 'bigint') return v.toString();
  if (Array.isArray(v)) return v.map(normal);
  if (v !== null && typeof v === 'object') {
    return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, normal(x)]));
  }
  return v;
}

const valid: { name: string; frame: object; expect: unknown }[] = [
  {
    name: 'welcome_with_times',
    frame: {
      type: 'welcome',
      protocol: 1,
      feed: 2,
      heartbeatMs: 1000,
      account: 7,
      runId: '3f1e',
      cashDecimals: 6,
      xyzQuantum: '0.001',
      startT: '1799053200000000000',
      endT: '1799054400000000000',
    },
    expect: {
      type: 'welcome',
      protocol: 1,
      feed: 2,
      heartbeatMs: 1000,
      account: 7,
      runId: '3f1e',
      cashDecimals: 6,
      xyzQuantum: '0.001',
      startT: '1799053200000000000',
      endT: '1799054400000000000',
    },
  },
  {
    name: 'run_status_with_times',
    frame: {
      type: 'runStatus',
      k: '1',
      lagNs: '0',
      lateCount: '0',
      sealed: false,
      phase: 'live',
      t: '1799053260000000000',
      startT: '1799053200000000000',
      endT: '1799054400000000000',
      startWall: '1796372497942988664',
      endWall: '1796373637942988664',
    },
    expect: {
      type: 'runStatus',
      k: '1',
      lagNs: '0',
      lateCount: '0',
      sealed: false,
      phase: 'live',
      t: '1799053260000000000',
      startT: '1799053200000000000',
      endT: '1799054400000000000',
      startWall: '1796372497942988664',
      endWall: '1796373637942988664',
    },
  },
  {
    name: 'run_status_null_times',
    frame: {
      type: 'runStatus',
      k: '1',
      lagNs: '0',
      lateCount: '0',
      sealed: false,
      phase: null,
      t: null,
      startT: null,
      endT: null,
      startWall: null,
      endWall: null,
    },
    expect: {
      type: 'runStatus',
      k: '1',
      lagNs: '0',
      lateCount: '0',
      sealed: false,
    },
  },
  {
    name: 'run_status_unknown_phase',
    frame: {
      type: 'runStatus',
      k: '1',
      lagNs: '0',
      lateCount: '0',
      sealed: false,
      phase: 'paused',
    },
    expect: {
      type: 'runStatus',
      k: '1',
      lagNs: '0',
      lateCount: '0',
      sealed: false,
      phase: {
        unknown: 'paused',
      },
    },
  },
];

const invalid: { name: string; frame: object }[] = [
  {
    name: 'run_status_start_t_as_number',
    frame: {
      type: 'runStatus',
      k: '1',
      lagNs: '0',
      lateCount: '0',
      sealed: false,
      startT: 5,
    },
  },
  {
    name: 'run_status_phase_as_number',
    frame: {
      type: 'runStatus',
      k: '1',
      lagNs: '0',
      lateCount: '0',
      sealed: false,
      phase: 1,
    },
  },
  {
    name: 'welcome_end_t_as_number',
    frame: {
      type: 'welcome',
      protocol: 1,
      feed: 2,
      heartbeatMs: 1000,
      account: 7,
      runId: '3f1e',
      cashDecimals: 6,
      xyzQuantum: '0.001',
      endT: 1799054400000000000,
    },
  },
];

describe('decode: run times and phase (frontend only)', () => {
  for (const v of valid) {
    it(v.name, () => {
      expect(normal(decodeServer(JSON.stringify(v.frame)))).toEqual(v.expect);
    });
  }
  for (const v of invalid) {
    it(`refuses ${v.name}`, () => {
      expect(() => decodeServer(JSON.stringify(v.frame))).toThrow(DecodeError);
    });
  }
});
