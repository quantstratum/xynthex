// Order entry and account view messages of the WS protocol (gateway.md
// 13.6.3, 13.6.4 and 13.8.4), decoded from JSON. Like `decode.ts` it fails
// loudly on a malformed frame and keeps an enumerated name it does not know
// as unknown (13.5, 13.8.1). Every report is rendered by the server from its
// S7 store record alone; the client shows what it carries and never fills a
// field from its own state.

import {
  lotsFromWire,
  positionFromWire,
  publishedFromWire,
  quantaFromWire,
  ticksFromWire,
  u64FromWire,
  UnitsError,
  type Lots,
  type PositionLots,
  type PublishedDecimal,
  type Quanta,
  type Ticks,
} from '../units';
import type { InstrumentId, Unknown } from './messages';

export class OrderDecodeError extends Error {
  override name = 'OrderDecodeError';
}

type Obj = Readonly<Record<string, unknown>>;

// ----- enumerations (names on the wire, 13.8.1) -----

export type OrderSide = 'buy' | 'sell';
/** A hedged account's leg of a derivative (ADR 0028). */
export type PositionSide = 'long' | 'short';
/** How the account holds a derivative: one net position, or a long and a short leg. */
export type PositionMode = 'oneWay' | 'hedge';
/** Why the venue refused a change of the position mode. */
export type PositionModeReject = 'OpenPosition' | 'LiveOrder' | 'OpenTrigger' | 'UnknownAccount';
export type OrdType = 'limit' | 'market';
export type Tif = 'gtc' | 'ioc' | 'fok';
export type Cod = 'accountDefault' | 'on' | 'off';
export type OrderStatus =
  'new' | 'partiallyFilled' | 'filled' | 'cancelled' | 'rejected' | 'replaced';
export type Terminal = 'filled' | 'cancelled';
export type Liquidity = 'maker' | 'taker';
export type LiquidationState = 'started' | 'ended';
export type Outcome =
  'none' | 'recovered' | 'open' | 'uncovered' | 'planUnavailable' | 'closedCovered' | 'closedByAdl';
/** `takenOver`: another tab or device of the account took the session over (gateway.md 5.2 step 2a). */
export type CloseReason =
  'logout' | 'disconnect' | 'heartbeatTimeout' | 'slowConsumer' | 'operator' | 'takenOver';
export type CancelReason =
  | 'requested'
  | 'iocRemainder'
  | 'engineAbort'
  | 'residualRefused'
  | 'selfTradePrevention'
  | 'massCancel'
  | 'liquidation'
  | 'autoDeleverage'
  | 'replaceRejected'
  | 'sessionClose'
  | 'reduceOnly'
  | 'expired'
  | 'priceBand';

/** Trigger orders (XM8-15b): the value a trigger watches. */
export type TriggerSource = 'last' | 'mark' | 'index';
/** Trigger orders: the comparison with the level. */
export type TriggerOp = 'atOrAbove' | 'atOrBelow';
/** An `openTrigger` update's status. */
export type TriggerStatus = 'open' | 'fired' | 'cancelled';
export type TriggerCancelReason =
  'requested' | 'liquidation' | 'reduceOnly' | 'oco' | 'expired' | 'sessionClosed';
export type TriggerRejectReason =
  | 'unknownAccount'
  | 'unknownInstrument'
  | 'invalid'
  | 'duplicateClOrdId'
  | 'unknownTrigger'
  | 'notOwner'
  | 'session'
  | 'quantityOutOfRange'
  | 'positionSide';

/** The S1 reason names (gateway.md 12.1), in their numbered order. */
export const S1_REASONS = [
  'UnknownInstrument',
  'NotActive',
  'DuplicateClOrdId',
  'QuantityOutOfRange',
  'ZeroPrice',
  'ZeroQuantity',
  'RateLimited',
  'InsufficientCollateral',
  'AdmissionOther',
  'NoOppositePrice',
  'CollarOverflow',
  'OrderIdExhausted',
  'BookRefused',
  'PriceBand',
  'LeafRefused',
  'UnknownOrder',
  'NotOwner',
  'SessionNotOpen',
  'SessionAccountMismatch',
  'IngressFull',
  'SessionLimit',
  'InvalidClOrdId',
  'InvalidPrice',
  'InvalidQuantity',
  'UnknownOrderRef',
  'Unsupported',
  'RunEnded',
  'NotLoggedOn',
  'NotAuthorized',
  'UnknownAccount',
  'NotExternal',
  'ReduceOnly',
  'PostOnlyWouldCross',
  'ReduceOnlyWouldIncrease',
  'UnknownPosition',
  'PositionSide',
  'InvalidDisplayQty',
] as const;
export type Reason = (typeof S1_REASONS)[number];

// ----- client to server (13.6.3, 13.8.4) -----

export type OrderRequest =
  | {
      readonly type: 'openSession';
      readonly id: number;
      readonly cod: Cod;
      /** Close the account's other session at its limit and open this one; left out when false. */
      readonly takeover?: true;
    }
  | { readonly type: 'closeSession' }
  | {
      readonly type: 'newOrder';
      readonly reqId: string;
      readonly clOrdId: string;
      readonly instrument: InstrumentId;
      readonly side: OrderSide;
      readonly qty: string;
      readonly ordType: OrdType;
      /** Ticks; `"0"` for a market order. */
      readonly price: string;
      readonly tif: Tif;
      /** Issue #20: sent only when true (rest or be rejected, never take). */
      readonly postOnly?: true;
      /** Issue #21: sent only when true (only reduce the position). */
      readonly reduceOnly?: true;
      /** ADR 0028: the leg, on a derivative of a hedged account only. */
      readonly positionSide?: PositionSide;
      /** ADR 0031: an iceberg order's lots shown at a time; absent when it shows whole. */
      readonly displayQty?: string;
    }
  | {
      readonly type: 'cancelOrder';
      readonly reqId: string;
      readonly by: 'orderId' | 'clOrdId';
      readonly orderId: string;
      readonly clOrdId: string;
    }
  | {
      readonly type: 'replaceOrder';
      readonly reqId: string;
      readonly by: 'orderId' | 'clOrdId';
      readonly orderId: string;
      readonly clOrdId: string;
      /** Ticks. */
      readonly price: string;
      /** The new open quantity in lots (gateway.md 12.4: not the total). */
      readonly qty: string;
    }
  | { readonly type: 'reportReplayRequest'; readonly reqId: string; readonly from: string }
  | {
      readonly type: 'placeTrigger';
      readonly reqId: string;
      readonly clOrdId: string;
      readonly instrument: InstrumentId;
      readonly side: OrderSide;
      readonly qty: string;
      readonly source: TriggerSource;
      readonly op: TriggerOp;
      /** Ticks. */
      readonly level: string;
      readonly ordType: OrdType;
      /** Ticks; `"0"` for a market child. */
      readonly price: string;
      /** `""` for a market child. */
      readonly tif: Tif | '';
      readonly reduceOnly: boolean;
      /** The OCO group; `"0"` for none. */
      readonly oco: string;
      readonly positionSide?: PositionSide;
    }
  /** ADR 0028: refused while the account has a derivative position, order or trigger. */
  | { readonly type: 'setPositionMode'; readonly reqId: string; readonly mode: PositionMode }
  | { readonly type: 'cancelTrigger'; readonly reqId: string; readonly clOrdId: string }
  /**
   * Issue #22: cancels this session's own orders (and with `triggers` its
   * open triggers) on `instrument` and `side`, each absent for all.
   */
  | {
      readonly type: 'massCancel';
      readonly reqId: string;
      readonly instrument?: number;
      readonly side?: OrderSide;
      readonly triggers?: true;
    }
  | {
      readonly type: 'subscribe';
      readonly id: number;
      readonly scope: 'account';
      readonly greeks?: true;
    };

// ----- server to client -----

/** The fields every stored report carries (13.6.4). */
export interface Stored {
  readonly acctSeq: bigint;
  readonly seq: bigint;
  readonly index: number;
  readonly t: bigint;
  /** The owner session; 0 for the venue (a liquidation order, an `AdlClose`). */
  readonly session: number;
  readonly replayed: boolean;
}

/** The order's state as of the report (S7 `as_of`), on templates 111 to 117. */
export interface AsOf {
  readonly orderId: bigint;
  readonly clOrdId: bigint;
  readonly instrument: InstrumentId;
  readonly side: OrderSide | Unknown;
  /** The leg the order names, on a hedged account. */
  readonly positionSide?: PositionSide;
  readonly cumQty: Lots;
  readonly cumCash: Quanta;
  readonly leaves: Lots;
  readonly status: OrderStatus | Unknown;
}

/** A response report also names its request (13.6.4). */
export interface Response {
  /** The requester's `reqId` (WS) or FIXP sequence; `"0"` from another dialect. */
  readonly reqRef: bigint;
  readonly reqSession: number;
}

export type Reasoned = Reason | Unknown;

/** The book's own reasons with a sentence of their own, by `subCode` (gateway.md 12.1). */
const BOOK_REASONS: ReadonlyMap<number, string> = new Map([
  [4, 'RiskPriceBand'],
  [6, 'SelfTradePrevention'],
  [13, 'InsufficientLiquidity'],
]);

/**
 * The name of a `BookRefused`'s `subCode`: a `replaceRejected` carries no
 * `text`, unlike an `orderRejected` (QA N160). Empty when it has none here.
 */
export function bookReason(reason: Reasoned, subCode: number): string {
  return reason === 'BookRefused' ? (BOOK_REASONS.get(subCode) ?? '') : '';
}

export type OrderMessage =
  | {
      readonly type: 'sessionInfo';
      readonly session: number;
      readonly account: number;
      readonly cod: Cod | Unknown;
      readonly cashDecimals: number;
      readonly xyzQuantum: PublishedDecimal;
    }
  | ({ readonly type: 'orderAccepted'; readonly limit: Ticks } & Stored & AsOf & Response)
  | ({
      readonly type: 'orderRejected';
      readonly reason: Reasoned;
      readonly subCode: number;
      readonly text: string;
    } & Stored &
      AsOf &
      Response)
  | ({
      readonly type: 'fill';
      readonly tradeId: bigint;
      readonly liquidity: Liquidity | Unknown;
      readonly price: Ticks;
      readonly qty: Lots;
      /** This side's fee in quanta, negative for a rebate (XM8-14); `null` from an older server. */
      readonly fee: Quanta | null;
    } & Stored &
      AsOf)
  | ({
      readonly type: 'orderDone';
      readonly terminal: Terminal | Unknown;
      readonly cancelReason: CancelReason | Unknown | null;
    } & Stored &
      AsOf)
  | ({ readonly type: 'orderReplaced'; readonly price: Ticks; readonly qty: Lots } & Stored &
      AsOf &
      Response)
  | ({
      readonly type: 'replaceRejected';
      readonly reason: Reasoned;
      readonly subCode: number;
    } & Stored &
      AsOf &
      Response)
  | ({ readonly type: 'cancelRejected'; readonly reason: Reasoned } & Stored & AsOf & Response)
  /** Issue #22: a mass cancel applied, after the cancels it made. */
  | ({
      readonly type: 'massCancelReport';
      readonly instrument: InstrumentId | null;
      readonly side: OrderSide | Unknown | null;
      readonly triggers: boolean;
      readonly orders: number;
      readonly triggersCancelled: number;
    } & Stored &
      Response)
  /** Issue #22: a mass cancel refused; nothing was cancelled. */
  | ({
      readonly type: 'massCancelRejected';
      readonly instrument: InstrumentId | null;
      readonly side: OrderSide | Unknown | null;
      readonly triggers: boolean;
      readonly reason: Reasoned;
    } & Stored &
      Response)
  | {
      readonly type: 'edgeReject';
      readonly refTemplate: string;
      readonly reqRef: bigint;
      readonly clOrdId: bigint;
      readonly orderId: bigint;
      readonly reason: Reasoned;
      readonly text: string;
    }
  | { readonly type: 'replayGap'; readonly oldest: bigint }
  | { readonly type: 'replayComplete'; readonly through: bigint; readonly latest: bigint }
  | ({
      readonly type: 'sessionClosed';
      readonly closeReason: CloseReason | Unknown;
      readonly cancelled: number;
    } & Stored)
  | ({
      readonly type: 'adlClose';
      readonly instrument: InstrumentId;
      readonly side: OrderSide | Unknown;
      readonly lots: Lots;
      readonly position: PositionLots;
      readonly cash: Quanta;
      readonly atMark: boolean;
      /** The leg it closed, on a hedged account, whose `position` is the net. */
      readonly positionSide?: PositionSide;
    } & Stored)
  | ({
      readonly type: 'liquidationStatus';
      readonly state: LiquidationState | Unknown;
      readonly outcome: Outcome | Unknown;
    } & Stored)
  | ({ readonly type: 'triggerAccepted' } & Stored & Response & TriggerRow)
  | ({
      readonly type: 'triggerRejected';
      readonly clOrdId: bigint;
      readonly reason: TriggerRejectReason | Unknown;
    } & Stored &
      Response)
  | ({
      readonly type: 'triggerFired';
      readonly triggerId: bigint;
      readonly clOrdId: bigint;
      /** The child's quantity: a reduce-only child's is clipped to the position. */
      readonly qty: bigint;
    } & Stored)
  | ({
      readonly type: 'triggerCancelled';
      readonly triggerId: bigint;
      readonly reason: TriggerCancelReason | Unknown;
    } & Stored &
      Response)
  | ({ readonly type: 'triggerDeferred'; readonly triggerId: bigint } & Stored)
  /** The account's mode changed, on any of its connections. */
  | ({ readonly type: 'positionModeChanged'; readonly mode: PositionMode } & Stored & Response)
  | ({
      readonly type: 'positionModeRejected';
      readonly reason: PositionModeReject | Unknown;
    } & Stored &
      Response)
  | AccountMessage;

/** An open trigger (XM8-15b), as the snapshot and the reports carry it. */
export interface TriggerRow {
  readonly triggerId: bigint;
  readonly clOrdId: bigint;
  readonly session: number;
  readonly instrument: InstrumentId;
  readonly side: OrderSide | Unknown;
  readonly qty: Lots;
  readonly source: TriggerSource | Unknown;
  readonly op: TriggerOp | Unknown;
  readonly level: Ticks;
  readonly ordType: OrdType | Unknown;
  readonly price: Ticks;
  readonly tif: Tif | '' | Unknown;
  readonly reduceOnly: boolean;
  readonly oco: bigint;
  readonly positionSide?: PositionSide;
}

/** An open order in the account view (13.8.4). */
export interface OpenOrder {
  readonly orderId: bigint;
  readonly clOrdId: bigint;
  readonly session: number;
  readonly instrument: InstrumentId;
  readonly side: OrderSide | Unknown;
  readonly price: Ticks;
  readonly leaves: Lots;
  readonly cumQty: Lots;
  readonly status: OrderStatus | Unknown;
  readonly positionSide?: PositionSide;
  /** The lots an iceberg order shows at a time (ADR 0031). */
  readonly displayQty?: Lots;
}

/**
 * A position closed by its instrument's expiry (XM8-18; gateway.md
 * 13.8.4): the position (signed), the settlement price, the cash moved to
 * the account (negative when paid). A position carried from the previous
 * run whose expiry passed between the runs is settled at the run change
 * (ADR 0026): `atRunStart` is its symbol, `instrument` is 0 (this run
 * does not list it), the price is the index the previous run ended at,
 * and the cash is already in the run's opening balance.
 */
export interface SettledRow {
  readonly seq: bigint;
  readonly t: bigint;
  readonly instrument: InstrumentId;
  /** The leg, a row each, on a hedged account. */
  readonly positionSide?: PositionSide;
  readonly lots: PositionLots;
  readonly price: PublishedDecimal;
  readonly cash: Quanta;
  readonly atRunStart?: string;
}

export interface PositionView {
  readonly instrument: InstrumentId;
  /** The leg, one row each, on a hedged account; absent for a net position. */
  readonly positionSide?: PositionSide;
  readonly lots: PositionLots;
}

export interface CollateralView {
  readonly seq: bigint;
  readonly t: bigint;
  readonly cash: Quanta;
  readonly xyz: Quanta;
  readonly equity: Quanta;
  readonly collateral: Quanta;
  readonly im: Quanta;
  readonly mm: Quanta;
  /**
   * Each position with a margin, its `im` and `mm` under the M2 rule,
   * priced by the hub from the positions, index and marks of the view's
   * own input (XM8-16). Absent when none is listed, and always under the
   * scenario rule, which margins the account as one portfolio.
   */
  readonly margins?: readonly PositionMargin[];
  /**
   * Each open position's economics at the view's own input (ADR 0024,
   * gateway.md 13.8.4): the ledger's counters, entry price and unrealised
   * PnL at the mark. Absent when the account holds nothing.
   */
  readonly positions?: readonly PositionEconomics[];
  /**
   * What the positions closed in this run (by a fill, an ADL close or an
   * expiry) realised, paid in fees and received in funding: with the rows
   * of `positions`, the run's totals (QA N55). Absent from an older server.
   */
  readonly closed?: ClosedTotals;
  /** The portfolio's Greeks per underlying: only for a view subscribed with `greeks`. */
  readonly greeks?: readonly UnderlyingGreeks[];
}

/** One set of Greeks (ADR 0024): `vega` per volatility point, `theta` per day. */
export interface Greeks {
  readonly delta: PublishedDecimal;
  readonly gamma: PublishedDecimal;
  readonly vega: PublishedDecimal;
  readonly theta: PublishedDecimal;
}

/** An option position's Greeks; `iv` is absent when no volatility prices the mark. */
export interface PositionGreeks {
  readonly forward: PublishedDecimal;
  readonly iv?: PublishedDecimal;
  readonly unit: Greeks;
  readonly position: Greeks;
}

/** The options' Greeks and every linear position's delta on one underlying. */
export interface UnderlyingGreeks extends Greeks {
  readonly underlying: string;
}

/** The counters of the positions closed in the run, in cash quanta. */
export interface ClosedTotals {
  readonly realised: Quanta;
  readonly fees: Quanta;
  readonly funding: Quanta;
}

/**
 * One open position's economics in a collateral view (ADR 0024). Money
 * (`basis`, `upnl`, `realised`, `fees`, `funding`) in cash quanta
 * (`10^-cashDecimals` USDC); `entryPrice` and `mark` decimals in USDC per
 * unit of the underlying (the premium per unit for an option), not ticks.
 */
export interface PositionEconomics {
  /** Opaque and stable for the run; today the instrument id in decimal. */
  readonly positionId: string;
  readonly instrument: InstrumentId;
  readonly positionSide?: PositionSide;
  readonly lots: PositionLots;
  /** Signed cash value at the entry prices: positive long, negative short. */
  readonly basis: Quanta;
  /** `basis / (lots * lot * contractSize)`, half to even to 12 places. */
  readonly entryPrice?: PublishedDecimal;
  /** The instrument's last mark at the view; absent before the first. */
  readonly mark?: PublishedDecimal;
  /** Unrealised PnL at `mark`; absent with no mark. */
  readonly upnl?: Quanta;
  /** Cumulative realised PnL, before fees and funding. */
  readonly realised: Quanta;
  /** Cumulative fees; negative for net rebates. */
  readonly fees: Quanta;
  /** Cumulative funding received; negative if paid. */
  readonly funding: Quanta;
  /** An option's Greeks: only for a view subscribed with `greeks`. */
  readonly greeks?: PositionGreeks;
}

/** One position's margin in a collateral view (XM8-16). */
export interface PositionMargin {
  readonly instrument: InstrumentId;
  readonly im: Quanta;
  readonly mm: Quanta;
}

/** Account view messages (13.8.4, as fixed by XM4-19). */
export type AccountMessage =
  | {
      readonly type: 'accountSnapshot';
      readonly id: number;
      readonly seq: bigint;
      readonly t: bigint;
      readonly orders: readonly OpenOrder[];
      /** Open triggers of the account's sessions (XM8-15b); `[]` when the frame has none. */
      readonly triggers: readonly TriggerRow[];
      readonly positions: readonly PositionView[];
      readonly collateral: CollateralView | null;
      /** The liquidation status as of the snapshot, if the account has one (P6). */
      readonly liquidation: {
        readonly state: LiquidationState | Unknown;
        readonly outcome: Outcome | Unknown;
        readonly seq: bigint;
        readonly t: bigint;
      } | null;
      /** ADR 0028; absent from an older server, whose accounts are one way. */
      readonly positionMode?: PositionMode;
      /** The account's equity since the run started, oldest first (XM8-16); absent when none. */
      readonly equityHistory?: readonly { readonly t: bigint; readonly equity: Quanta }[];
      /** The account's last settlements, oldest first (XM8-18); absent when none. */
      readonly settled?: readonly SettledRow[];
    }
  | ({ readonly type: 'settled' } & SettledRow)
  | ({ readonly type: 'openOrder'; readonly seq: bigint; readonly t: bigint } & OpenOrder)
  | ({
      readonly type: 'openTrigger';
      readonly seq: bigint;
      readonly t: bigint;
      readonly status: TriggerStatus | Unknown;
    } & TriggerRow)
  | ({ readonly type: 'position'; readonly seq: bigint; readonly t: bigint } & PositionView)
  | ({ readonly type: 'collateral' } & CollateralView);

// ----- decoding -----

function field(o: Obj, key: string): unknown {
  if (!(key in o)) throw new OrderDecodeError(`missing field ${key}`);
  return o[key];
}

function str(o: Obj, key: string): string {
  const v = field(o, key);
  if (typeof v !== 'string') throw new OrderDecodeError(`${key}: expected a string`);
  return v;
}

function bool(o: Obj, key: string): boolean {
  const v = field(o, key);
  if (typeof v !== 'boolean') throw new OrderDecodeError(`${key}: expected a boolean`);
  return v;
}

function u32(o: Obj, key: string): number {
  const v = field(o, key);
  if (typeof v !== 'number' || !Number.isSafeInteger(v) || v < 0 || v > 0xffff_ffff) {
    throw new OrderDecodeError(`${key}: expected a u32 number`);
  }
  return v;
}

function obj(v: unknown, what: string): Obj {
  if (typeof v !== 'object' || v === null || Array.isArray(v)) {
    throw new OrderDecodeError(`${what}: expected an object`);
  }
  return v as Obj;
}

function arr(o: Obj, key: string): readonly unknown[] {
  const v = field(o, key);
  if (!Array.isArray(v)) throw new OrderDecodeError(`${key}: expected an array`);
  return v;
}

function wrap<T>(key: string, f: () => T): T {
  try {
    return f();
  } catch (e) {
    if (e instanceof UnitsError) throw new OrderDecodeError(`${key}: ${e.message}`);
    throw e;
  }
}

const u64 = (o: Obj, k: string): bigint => wrap(k, () => u64FromWire(str(o, k)));
const ticks = (o: Obj, k: string): Ticks => wrap(k, () => ticksFromWire(str(o, k)));
const lots = (o: Obj, k: string): Lots => wrap(k, () => lotsFromWire(str(o, k)));
const position = (o: Obj, k: string): PositionLots => wrap(k, () => positionFromWire(str(o, k)));
const quanta = (o: Obj, k: string): Quanta => wrap(k, () => quantaFromWire(str(o, k)));
const published = (o: Obj, k: string): PublishedDecimal =>
  wrap(k, () => publishedFromWire(str(o, k)));

function known<T extends string>(o: Obj, key: string, values: readonly T[]): T | Unknown {
  const v = str(o, key);
  return (values as readonly string[]).includes(v) ? (v as T) : { unknown: v };
}

/** The leg a row or a report names; none for a one way account. */
function legOf(o: Obj): { readonly positionSide?: PositionSide } {
  if (!('positionSide' in o)) return {};
  const v = str(o, 'positionSide');
  if (v !== 'long' && v !== 'short') throw new OrderDecodeError(`positionSide: ${v}`);
  return { positionSide: v };
}

function modeOf(o: Obj, key: string): PositionMode {
  const v = str(o, key);
  if (v !== 'oneWay' && v !== 'hedge') throw new OrderDecodeError(`${key}: ${v}`);
  return v;
}

const MODE_REJECTS: readonly PositionModeReject[] = [
  'OpenPosition',
  'LiveOrder',
  'OpenTrigger',
  'UnknownAccount',
];
const SIDES: readonly OrderSide[] = ['buy', 'sell'];
const CODS: readonly Cod[] = ['accountDefault', 'on', 'off'];
const STATUSES: readonly OrderStatus[] = [
  'new',
  'partiallyFilled',
  'filled',
  'cancelled',
  'rejected',
  'replaced',
];
const TERMINALS: readonly Terminal[] = ['filled', 'cancelled'];
const LIQUIDITIES: readonly Liquidity[] = ['maker', 'taker'];
const LIQ_STATES: readonly LiquidationState[] = ['started', 'ended'];
const OUTCOMES: readonly Outcome[] = [
  'none',
  'recovered',
  'open',
  'uncovered',
  'planUnavailable',
  'closedCovered',
  'closedByAdl',
];
const CLOSE_REASONS: readonly CloseReason[] = [
  'logout',
  'disconnect',
  'heartbeatTimeout',
  'slowConsumer',
  'operator',
  'takenOver',
];
const CANCEL_REASONS: readonly CancelReason[] = [
  'requested',
  'iocRemainder',
  'engineAbort',
  'residualRefused',
  'selfTradePrevention',
  'massCancel',
  'liquidation',
  'autoDeleverage',
  'replaceRejected',
  'sessionClose',
  'reduceOnly',
  'expired',
  'priceBand',
];

const reason = (o: Obj): Reasoned => known(o, 'reason', S1_REASONS);

const TRIGGER_SOURCES: readonly TriggerSource[] = ['last', 'mark', 'index'];
const TRIGGER_OPS: readonly TriggerOp[] = ['atOrAbove', 'atOrBelow'];
const TRIGGER_STATUSES: readonly TriggerStatus[] = ['open', 'fired', 'cancelled'];
const ORD_TYPES: readonly OrdType[] = ['limit', 'market'];
const TRIGGER_TIFS: readonly (Tif | '')[] = ['gtc', 'ioc', 'fok', ''];
const TRIGGER_CANCEL_REASONS: readonly TriggerCancelReason[] = [
  'requested',
  'liquidation',
  'reduceOnly',
  'oco',
  'expired',
  'sessionClosed',
];
const TRIGGER_REJECT_REASONS: readonly TriggerRejectReason[] = [
  'unknownAccount',
  'unknownInstrument',
  'invalid',
  'duplicateClOrdId',
  'unknownTrigger',
  'notOwner',
  'session',
  'quantityOutOfRange',
  'positionSide',
];

function triggerRow(o: Obj): TriggerRow {
  return {
    triggerId: u64(o, 'triggerId'),
    clOrdId: u64(o, 'clOrdId'),
    session: u32(o, 'session'),
    instrument: u32(o, 'instrument'),
    side: known(o, 'side', SIDES),
    qty: lots(o, 'qty'),
    source: known(o, 'source', TRIGGER_SOURCES),
    op: known(o, 'op', TRIGGER_OPS),
    level: ticks(o, 'level'),
    ordType: known(o, 'ordType', ORD_TYPES),
    price: ticks(o, 'price'),
    tif: known(o, 'tif', TRIGGER_TIFS),
    reduceOnly: bool(o, 'reduceOnly'),
    oco: u64(o, 'oco'),
    ...legOf(o),
  };
}

function stored(o: Obj): Stored {
  return {
    acctSeq: u64(o, 'acctSeq'),
    seq: u64(o, 'seq'),
    index: u32(o, 'index'),
    t: u64(o, 't'),
    session: u32(o, 'session'),
    replayed: bool(o, 'replayed'),
  };
}

function asOf(o: Obj): AsOf {
  return {
    orderId: u64(o, 'orderId'),
    clOrdId: u64(o, 'clOrdId'),
    instrument: u32(o, 'instrument'),
    side: known(o, 'side', SIDES),
    ...legOf(o),
    cumQty: lots(o, 'cumQty'),
    cumCash: quanta(o, 'cumCash'),
    leaves: lots(o, 'leaves'),
    status: known(o, 'status', STATUSES),
  };
}

function response(o: Obj): Response {
  return { reqRef: u64(o, 'reqRef'), reqSession: u32(o, 'reqSession') };
}

/** A mass cancel's filters (issue #22): `null` for all. */
function massFilters(o: Obj): {
  instrument: InstrumentId | null;
  side: OrderSide | Unknown | null;
  triggers: boolean;
} {
  return {
    instrument: field(o, 'instrument') === null ? null : u32(o, 'instrument'),
    side: field(o, 'side') === null ? null : known(o, 'side', SIDES),
    triggers: bool(o, 'triggers'),
  };
}

function openOrder(o: Obj): OpenOrder {
  return {
    orderId: u64(o, 'orderId'),
    clOrdId: u64(o, 'clOrdId'),
    session: u32(o, 'session'),
    instrument: u32(o, 'instrument'),
    side: known(o, 'side', SIDES),
    price: ticks(o, 'price'),
    leaves: lots(o, 'leaves'),
    cumQty: lots(o, 'cumQty'),
    status: known(o, 'status', STATUSES),
    ...legOf(o),
    ...('displayQty' in o ? { displayQty: lots(o, 'displayQty') } : {}),
  };
}

function collateral(o: Obj): CollateralView {
  return {
    seq: u64(o, 'seq'),
    t: u64(o, 't'),
    cash: quanta(o, 'cash'),
    xyz: quanta(o, 'xyz'),
    equity: quanta(o, 'equity'),
    collateral: quanta(o, 'collateral'),
    im: quanta(o, 'im'),
    mm: quanta(o, 'mm'),
    ...('margins' in o
      ? {
          margins: arr(o, 'margins').map((v) => {
            const m = obj(v, 'margin');
            return { instrument: u32(m, 'instrument'), im: quanta(m, 'im'), mm: quanta(m, 'mm') };
          }),
        }
      : {}),
    ...('positions' in o
      ? { positions: arr(o, 'positions').map((v) => positionEconomics(obj(v, 'position'))) }
      : {}),
    ...('closed' in o ? { closed: closedTotals(obj(o['closed'], 'closed')) } : {}),
    ...('greeks' in o
      ? {
          greeks: arr(o, 'greeks').map((v) => {
            const g = obj(v, 'greeks');
            return { underlying: str(g, 'underlying'), ...greekSet(g) };
          }),
        }
      : {}),
  };
}

const greekSet = (g: Obj): Greeks => ({
  delta: published(g, 'delta'),
  gamma: published(g, 'gamma'),
  vega: published(g, 'vega'),
  theta: published(g, 'theta'),
});

const positionGreeks = (g: Obj): PositionGreeks => ({
  forward: published(g, 'forward'),
  ...('iv' in g ? { iv: published(g, 'iv') } : {}),
  unit: greekSet(obj(g['unit'], 'unit')),
  position: greekSet(obj(g['position'], 'position')),
});

const closedTotals = (o: Obj): ClosedTotals => ({
  realised: quanta(o, 'realised'),
  fees: quanta(o, 'fees'),
  funding: quanta(o, 'funding'),
});

function positionEconomics(o: Obj): PositionEconomics {
  return {
    positionId: str(o, 'positionId'),
    instrument: u32(o, 'instrument'),
    ...legOf(o),
    lots: position(o, 'lots'),
    basis: quanta(o, 'basis'),
    ...('entryPrice' in o ? { entryPrice: published(o, 'entryPrice') } : {}),
    ...('mark' in o ? { mark: published(o, 'mark') } : {}),
    ...('upnl' in o ? { upnl: quanta(o, 'upnl') } : {}),
    realised: quanta(o, 'realised'),
    fees: quanta(o, 'fees'),
    funding: quanta(o, 'funding'),
    ...('greeks' in o ? { greeks: positionGreeks(obj(o['greeks'], 'greeks')) } : {}),
  };
}

function liquidationOf(v: unknown): {
  state: LiquidationState | Unknown;
  outcome: Outcome | Unknown;
  seq: bigint;
  t: bigint;
} | null {
  if (v === null) return null;
  const l = obj(v, 'liquidation');
  return {
    state: known(l, 'state', LIQ_STATES),
    outcome: known(l, 'outcome', OUTCOMES),
    seq: u64(l, 'seq'),
    t: u64(l, 't'),
  };
}

const settledRow = (o: Obj): SettledRow => ({
  seq: u64(o, 'seq'),
  t: u64(o, 't'),
  instrument: u32(o, 'instrument'),
  lots: position(o, 'lots'),
  price: published(o, 'price'),
  cash: quanta(o, 'cash'),
  ...legOf(o),
  ...('atRunStart' in o ? { atRunStart: str(o, 'atRunStart') } : {}),
});

const positionView = (o: Obj): PositionView => ({
  instrument: u32(o, 'instrument'),
  ...legOf(o),
  lots: position(o, 'lots'),
});

/** Decode an order entry or account view frame, or `null` for another type. */
export function decodeOrder(raw: Obj): OrderMessage | null {
  const o = raw;
  const type = str(o, 'type');
  switch (type) {
    case 'sessionInfo':
      return {
        type,
        session: u32(o, 'session'),
        account: u32(o, 'account'),
        cod: known(o, 'cod', CODS),
        cashDecimals: u32(o, 'cashDecimals'),
        xyzQuantum: published(o, 'xyzQuantum'),
      };
    case 'orderAccepted':
      return { type, ...stored(o), ...asOf(o), ...response(o), limit: ticks(o, 'limit') };
    case 'orderRejected':
      return {
        type,
        ...stored(o),
        ...asOf(o),
        ...response(o),
        reason: reason(o),
        subCode: u32(o, 'subCode'),
        text: str(o, 'text'),
      };
    case 'fill':
      return {
        type,
        ...stored(o),
        ...asOf(o),
        tradeId: u64(o, 'tradeId'),
        liquidity: known(o, 'liquidity', LIQUIDITIES),
        price: ticks(o, 'price'),
        qty: lots(o, 'qty'),
        fee: 'fee' in o && o.fee !== null ? quanta(o, 'fee') : null,
      };
    case 'orderDone':
      return {
        type,
        ...stored(o),
        ...asOf(o),
        terminal: known(o, 'terminal', TERMINALS),
        cancelReason:
          field(o, 'cancelReason') === null ? null : known(o, 'cancelReason', CANCEL_REASONS),
      };
    case 'orderReplaced':
      return {
        type,
        ...stored(o),
        ...asOf(o),
        ...response(o),
        price: ticks(o, 'price'),
        qty: lots(o, 'qty'),
      };
    case 'replaceRejected':
      return {
        type,
        ...stored(o),
        ...asOf(o),
        ...response(o),
        reason: reason(o),
        subCode: u32(o, 'subCode'),
      };
    case 'cancelRejected':
      return { type, ...stored(o), ...asOf(o), ...response(o), reason: reason(o) };
    case 'massCancelReport':
      return {
        type,
        ...stored(o),
        ...response(o),
        ...massFilters(o),
        orders: u32(o, 'orders'),
        triggersCancelled: u32(o, 'triggersCancelled'),
      };
    case 'massCancelRejected':
      return { type, ...stored(o), ...response(o), ...massFilters(o), reason: reason(o) };
    case 'edgeReject':
      return {
        type,
        refTemplate: str(o, 'refTemplate'),
        reqRef: u64(o, 'reqRef'),
        clOrdId: u64(o, 'clOrdId'),
        orderId: u64(o, 'orderId'),
        reason: reason(o),
        text: str(o, 'text'),
      };
    case 'replayGap':
      return { type, oldest: u64(o, 'oldest') };
    case 'replayComplete':
      return { type, through: u64(o, 'through'), latest: u64(o, 'latest') };
    case 'sessionClosed':
      return {
        type,
        ...stored(o),
        closeReason: known(o, 'closeReason', CLOSE_REASONS),
        cancelled: u32(o, 'cancelled'),
      };
    case 'adlClose':
      return {
        type,
        ...stored(o),
        instrument: u32(o, 'instrument'),
        side: known(o, 'side', SIDES),
        lots: lots(o, 'lots'),
        position: position(o, 'position'),
        cash: quanta(o, 'cash'),
        atMark: bool(o, 'atMark'),
        ...legOf(o),
      };
    case 'liquidationStatus':
      return {
        type,
        ...stored(o),
        state: known(o, 'state', LIQ_STATES),
        outcome: known(o, 'outcome', OUTCOMES),
      };
    case 'accountSnapshot': {
      const c = field(o, 'collateral');
      return {
        type,
        id: u32(o, 'id'),
        seq: u64(o, 'seq'),
        t: u64(o, 't'),
        orders: arr(o, 'orders').map((v) => openOrder(obj(v, 'order'))),
        triggers:
          'triggers' in o ? arr(o, 'triggers').map((v) => triggerRow(obj(v, 'trigger'))) : [],
        positions: arr(o, 'positions').map((v) => positionView(obj(v, 'position'))),
        collateral: c === null ? null : collateral(obj(c, 'collateral')),
        liquidation: liquidationOf(field(o, 'liquidation')),
        ...('positionMode' in o ? { positionMode: modeOf(o, 'positionMode') } : {}),
        ...('equityHistory' in o
          ? {
              equityHistory: arr(o, 'equityHistory').map((v) => {
                const p = obj(v, 'equity point');
                return { t: u64(p, 't'), equity: quanta(p, 'equity') };
              }),
            }
          : {}),
        ...('settled' in o
          ? { settled: arr(o, 'settled').map((v) => settledRow(obj(v, 'settled'))) }
          : {}),
      };
    }
    case 'settled':
      return { type, ...settledRow(o) };
    case 'openOrder':
      return { type, seq: u64(o, 'seq'), t: u64(o, 't'), ...openOrder(o) };
    case 'openTrigger':
      return {
        type,
        seq: u64(o, 'seq'),
        t: u64(o, 't'),
        status: known(o, 'status', TRIGGER_STATUSES),
        ...triggerRow(o),
      };
    case 'triggerAccepted':
      // The row's `session` is the report's owner session: one field on the wire.
      return { type, ...stored(o), ...response(o), ...triggerRow(o) };
    case 'triggerRejected':
      return {
        type,
        ...stored(o),
        ...response(o),
        clOrdId: u64(o, 'clOrdId'),
        reason: known(o, 'reason', TRIGGER_REJECT_REASONS),
      };
    case 'triggerFired':
      return {
        type,
        ...stored(o),
        triggerId: u64(o, 'triggerId'),
        clOrdId: u64(o, 'clOrdId'),
        qty: u64(o, 'qty'),
      };
    case 'triggerCancelled':
      return {
        type,
        ...stored(o),
        ...response(o),
        triggerId: u64(o, 'triggerId'),
        reason: known(o, 'reason', TRIGGER_CANCEL_REASONS),
      };
    case 'triggerDeferred':
      return { type, ...stored(o), triggerId: u64(o, 'triggerId') };
    case 'positionModeChanged':
      return { type, ...stored(o), ...response(o), mode: modeOf(o, 'mode') };
    case 'positionModeRejected':
      return {
        type,
        ...stored(o),
        ...response(o),
        reason: known(o, 'reason', MODE_REJECTS),
      };
    case 'position':
      return { type, seq: u64(o, 'seq'), t: u64(o, 't'), ...positionView(o) };
    case 'collateral':
      return { type, ...collateral(o) };
    default:
      return null;
  }
}

export function encodeOrder(m: OrderRequest): string {
  return JSON.stringify(m);
}
