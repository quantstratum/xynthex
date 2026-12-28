// Domain types of the WS protocol of gateway.md 13.4, 13.6.4 and 13.8, as
// the decode module produces them. Integers are `bigint` (branded in
// `units`), published values are kept as received, ids that the wire sends
// as JSON numbers (`u32`) are `number`.
//
// ADR 0015 decision 6 makes the Rust wire types of `xynthex-gateway` the
// single source and generates this file from them (XM4-14). Until that
// generator exists this file is written by hand from section 13, and the
// golden vectors in `test/vectors` are the contract both sides test.

import type { Lots, PublishedDecimal, Ticks } from '../units';

/** The protocol version this client speaks (13.8.1). */
export const PROTOCOL_VERSION = 1;

export type InstrumentId = number;
export type Side = 'bid' | 'ask';
export type Kind = 'Spot' | 'Future' | 'Perpetual' | 'Option';
export type PutCall = 'None' | 'Call' | 'Put';
export type Status = 'Active' | 'Halted' | 'Settling' | 'Expired';
/** `runStatus.phase` (gateway.md 13.8.2, XM8-BE1), in the order a run goes through them. */
export type Phase = 'starting' | 'live' | 'sealing' | 'ended';
export type Scope = 'instruments' | 'all' | 'reference' | 'definitions';

/** An enumerated value the client does not know is kept, never defaulted (13.5). */
export interface Unknown {
  readonly unknown: string;
}

export interface Released {
  readonly feedSeq: bigint;
  readonly releaseT: bigint;
}

export interface Level {
  /** An unknown side is kept as unknown (13.8.1); the store will not place it. */
  readonly side: Side | Unknown;
  readonly price: Ticks;
  readonly qty: Lots;
}

export interface Welcome {
  readonly type: 'welcome';
  readonly protocol: number;
  readonly feed: number;
  readonly heartbeatMs: number;
  readonly account: number | null;
  readonly runId: string;
  /** Cash amounts are counts of `10^-cashDecimals` USDC (13.4). */
  readonly cashDecimals: number;
  /** The base quantum of the collateral view's `xyz` (the spot lot). */
  readonly xyzQuantum: PublishedDecimal;
  /** The run start instant (simulated ns), when the server sends it (XM8-BE1). */
  readonly startT?: bigint;
  /** The planned end instant (simulated ns), when the server sends it. */
  readonly endT?: bigint;
  /** The run's fee schedules and margin parameters (XM8-14), when sent. */
  readonly economics?: Economics;
}

/** A fee schedule (ECON 10.4): rates in basis points. */
export interface FeeSchedule {
  readonly makerBps: PublishedDecimal;
  readonly takerBps: PublishedDecimal;
  readonly basis: 'notional' | 'underlyingCapped' | 'premium' | Unknown;
  /** The cap as a fraction of the premium, for `underlyingCapped`. */
  readonly cap: PublishedDecimal | null;
}

/** `pm.*` (ADR 0014 section 6). */
export interface PmParams {
  readonly imPriceMoves: readonly PublishedDecimal[];
  readonly mmPriceMoves: readonly PublishedDecimal[];
  readonly volMoves: readonly PublishedDecimal[];
  readonly shortOptionFloorIm: PublishedDecimal;
  readonly shortOptionFloorMm: PublishedDecimal;
  readonly linearSpreadFloorIm: PublishedDecimal;
  readonly linearSpreadFloorMm: PublishedDecimal;
}

/** The run's fee schedules and margin rule (gateway.md 13.8.1, XM8-14). */
export interface Economics {
  readonly fees: { readonly linear: FeeSchedule; readonly option: FeeSchedule };
  readonly margin: {
    readonly rule: string;
    readonly imRate: PublishedDecimal;
    readonly mmRate: PublishedDecimal;
    readonly optIm: PublishedDecimal;
    readonly optFloor: PublishedDecimal;
    readonly pm: PmParams | null;
  };
}

export interface DefinitionsEnd {
  readonly type: 'definitionsEnd';
  /** The `subscribe` request whose list it closes (the same name as `subscribed`). */
  readonly id: number;
  readonly defSeq: bigint;
}

export interface ErrorMsg {
  readonly type: 'error';
  /**
   * An S1 name, maybe with a `:suffix` (gateway.md 12.1, 13.8.2). A
   * connection or subscribe after the run is `RunEnded:sealing` while the
   * run's files are written and `RunEnded` once it is sealed (XM8-BE1);
   * `IngressFull:hub` means the hub could not answer now.
   */
  readonly reason: string;
  /** The request it answers (`subscribe`, `unsubscribe`), absent otherwise. */
  readonly id: number | null;
  /** The instrument a refused `subscribe` names, when it names one (13.8.2). */
  readonly instrument: number | null;
}

export interface Subscribed {
  readonly type: 'subscribed';
  readonly id: number;
}

export interface InstrumentDefinition extends Released {
  readonly type: 'instrumentDefinition';
  readonly defSeq: bigint;
  readonly eventT: bigint;
  readonly instrument: InstrumentId;
  readonly symbol: string;
  readonly kind: Kind | Unknown;
  readonly underlying: string;
  readonly quote: string;
  readonly settlement: string;
  readonly contractSize: PublishedDecimal;
  readonly tick: PublishedDecimal;
  readonly lot: PublishedDecimal;
  readonly minQty: Lots;
  readonly maxQty: Lots;
  readonly feeSchedule: number;
  /** 0: none. */
  readonly expiry: bigint;
  /** 0: initial listing. */
  readonly listingTime: bigint;
  /**
   * A dated instrument's settlement window `W` (simulated ns): cash, at the
   * index TWAP of the fixings in `(expiry - W, expiry]`; absent otherwise.
   */
  readonly settlementWindow?: bigint;
  /** `"0"`: none. */
  readonly strike: PublishedDecimal;
  readonly putCall: PutCall | Unknown;
  readonly status: Status | Unknown;
}

export interface InstrumentStatus extends Released {
  readonly type: 'instrumentStatus';
  readonly defSeq: bigint;
  readonly eventT: bigint;
  readonly instrument: InstrumentId;
  readonly status: Status | Unknown;
}

export interface BookSnapshot extends Released {
  readonly type: 'bookSnapshot';
  readonly instrument: InstrumentId;
  readonly instSeq: bigint;
  readonly part: number;
  readonly lastPart: boolean;
  readonly levels: readonly Level[];
}

export interface BookDelta extends Released {
  readonly type: 'bookDelta';
  readonly instrument: InstrumentId;
  readonly instSeq: bigint;
  readonly levels: readonly Level[];
}

export interface Trade extends Released {
  readonly type: 'trade';
  readonly instrument: InstrumentId;
  readonly instSeq: bigint;
  readonly eventT: bigint;
  readonly tradeId: bigint;
  readonly price: Ticks;
  readonly qty: Lots;
  readonly takerSide: Side | Unknown;
}

export interface Mark extends Released {
  readonly type: 'mark';
  readonly instrument: InstrumentId;
  readonly instSeq: bigint;
  readonly eventT: bigint;
  readonly value: PublishedDecimal;
  /** Open interest in lots at this release (XM8-14); absent for spot and older servers. */
  readonly openInterest?: bigint;
  /**
   * A perpetual's predicted funding at this release (gateway.md 13.8.2, WS
   * only): absent for every other kind and from older servers.
   */
  readonly predictedFunding?: PredictedFunding;
  /** An option's Greeks at this mark: only for a subscription with `greeks`. */
  readonly greeks?: MarkGreeks;
}

/**
 * An option's Greeks per unit of the underlying at its mark (ADR 0024):
 * `vega` per volatility point and `theta` per day. `iv` is a fraction,
 * absent when no volatility prices the mark.
 */
export interface MarkGreeks {
  readonly forward: PublishedDecimal;
  readonly iv?: PublishedDecimal;
  readonly delta: PublishedDecimal;
  readonly gamma: PublishedDecimal;
  readonly vega: PublishedDecimal;
  readonly theta: PublishedDecimal;
}

/**
 * The rate the perpetual's next funding event would publish if the premium
 * of the view at this release held until then (ECON 15.2), and that
 * event's instant. An estimate; the record is the `fundingRate` message.
 */
export interface PredictedFunding {
  readonly rate: PublishedDecimal;
  readonly premium: PublishedDecimal;
  readonly interest: PublishedDecimal;
  readonly nextFundingT: bigint;
}

export interface FundingRate extends Released {
  readonly type: 'fundingRate';
  readonly instrument: InstrumentId;
  readonly instSeq: bigint;
  readonly eventT: bigint;
  readonly rate: PublishedDecimal;
  readonly premium: PublishedDecimal;
  readonly interest: PublishedDecimal;
  readonly mark: PublishedDecimal;
}

export interface IndexValue extends Released {
  readonly type: 'indexValue';
  readonly refSeq: bigint;
  readonly eventT: bigint;
  readonly value: PublishedDecimal;
  readonly stale: boolean;
}

export interface OptionForward extends Released {
  readonly type: 'optionForward';
  readonly refSeq: bigint;
  readonly eventT: bigint;
  readonly expiry: bigint;
  readonly value: PublishedDecimal;
}

export interface Fixing extends Released {
  readonly type: 'fixing';
  readonly refSeq: bigint;
  readonly eventT: bigint;
  readonly expiry: bigint;
  readonly k: bigint;
  readonly value: PublishedDecimal;
}

export interface Settlement extends Released {
  readonly type: 'settlement';
  readonly refSeq: bigint;
  readonly eventT: bigint;
  readonly expiry: bigint;
  readonly price: PublishedDecimal;
}

export interface RefSnapshot extends Released {
  readonly type: 'refSnapshot';
  readonly refSeq: bigint;
  readonly index: {
    readonly eventT: bigint;
    readonly value: PublishedDecimal;
    readonly stale: boolean;
  } | null;
  readonly forwards: readonly {
    readonly expiry: bigint;
    readonly eventT: bigint;
    readonly value: PublishedDecimal;
  }[];
  readonly fixings: readonly {
    readonly expiry: bigint;
    readonly k: bigint;
    readonly value: PublishedDecimal;
  }[];
}

export interface ReleaseEnd extends Released {
  readonly type: 'releaseEnd';
}

export interface Heartbeat extends Released {
  readonly type: 'heartbeat';
}

/** A past run's verification (`docs/design/seal-async.md` 3). */
export type Verification = 'verifying' | 'verified' | 'mismatch' | 'unverifiable';

/** The run before this one: closed, then verified or not (XM8-21). */
export interface PreviousRun {
  readonly runId: string;
  readonly verification: Verification | Unknown;
  /** Its output hash (hex), once verified. */
  readonly outputHash?: string;
  /** Why it could not be verified: `build`, `inputs`, `config`, `replay`. */
  readonly reason?: string;
}

export interface RunStatus {
  readonly type: 'runStatus';
  readonly k: PublishedDecimal;
  /** Wall time: shown apart from simulated time (XM4-18). */
  readonly lagNs: bigint;
  readonly lateCount: bigint;
  readonly sealed: boolean;
  /** The run's phase; absent from older servers (XM8-BE1). */
  readonly phase?: Phase | Unknown;
  /** The simulated time the run has reached (ns). */
  readonly t?: bigint;
  /** The run start instant (simulated ns). */
  readonly startT?: bigint;
  /** The planned end instant (simulated ns). */
  readonly endT?: bigint;
  /** Wall time (Unix ns) when the run started taking inputs. */
  readonly startWall?: bigint;
  /** Wall time (Unix ns) the run ended, or the running estimate of its end. */
  readonly endWall?: bigint;
  /** The run before this one and its verification (XM8-21). */
  readonly previous?: PreviousRun;
  /** The past runs whose verification failed (any run, XM8-21). */
  readonly verifyMismatch?: number;
  /** The past runs that could not be verified (any run, XM8-21). */
  readonly verifyUnverifiable?: number;
}

export interface RunEnded {
  readonly type: 'runEnded';
  readonly feedSeq: bigint;
}

/** A server frame this client does not handle yet (order entry reports: XM4-19). */
export interface Other {
  readonly type: 'other';
  readonly name: string;
  readonly raw: Readonly<Record<string, unknown>>;
}

export type ServerMessage =
  | Welcome
  | ErrorMsg
  | Subscribed
  | DefinitionsEnd
  | InstrumentDefinition
  | InstrumentStatus
  | BookSnapshot
  | BookDelta
  | Trade
  | Mark
  | FundingRate
  | IndexValue
  | OptionForward
  | Fixing
  | Settlement
  | RefSnapshot
  | ReleaseEnd
  | Heartbeat
  | RunStatus
  | RunEnded
  | Other;

/** Client frames of 13.8.1 and 13.8.2. */
export type ClientMessage =
  | { readonly type: 'hello'; readonly protocol: number; readonly token: string }
  | {
      readonly type: 'subscribe' | 'unsubscribe';
      readonly id: number;
      readonly scope: Scope;
      readonly instruments?: readonly InstrumentId[];
      /** `subscribe` to `instruments` or `all`: option marks carry their Greeks. */
      readonly greeks?: true;
    };
