// The order and account connection: a second WS connection, separate from
// market data (gateway.md 13.8.1), so a slow market data stream cannot
// close the order session.
//
// Nothing here sends an order, a cancel or a session open on its own: each
// is a method the UI calls on an explicit user action (ADR 0015 decision 11:
// `SessionOpen` is taped and a closed tab cancels the session's orders).
// One exception: a session the user had open when a run ended goes on into
// the next run, with the same cancel on disconnect choice (`resume`); the
// user opened it and never closed it. That wish is kept until the session is
// open again, whatever the sockets do meanwhile (QA N45).
// What the client does by itself sends no core input: the account view
// subscription (13.8.4, D6) and report recovery after a session opens (S7).
// No order and no token is logged or stored.
//
// **One request at a time per control** (the !103 review, O3): every
// request is kept in a table by its `reqId` until its response report or
// edge reject (with that `reqRef`) arrives. The ticket, a Cancel button and
// the session buttons are disabled while their request is pending; a lost
// connection marks pending requests "not confirmed", and nothing is ever
// sent again by itself.

import { AccountStore, triggerKind, type TriggerShape } from '../store/account';
import { tell } from '../store/listeners';
import type { InstrumentId, ServerMessage, Welcome } from '../wire/messages';
import {
  bookReason,
  decodeOrder,
  encodeOrder,
  OrderDecodeError,
  type Cod,
  type OrderRequest,
  type OrderSide,
  type OrdType,
  type PositionMode,
  type PositionSide,
  type Tif,
  type TriggerOp,
  type TriggerSource,
} from '../wire/orders';
import type { Lots, Ticks } from '../units';
import {
  Connection,
  type ConnectionOptions,
  type ConnectionState,
  type Handshake,
  isSealRefusal,
} from './connection';
import type { PublishedDecimal } from '../units';

/** A ticket already converted by `units.ts` (ticks and lots, never text). */
export interface Ticket {
  readonly instrument: InstrumentId;
  readonly side: OrderSide;
  readonly ordType: OrdType;
  /** Ticks; ignored and sent as 0 for a market order. */
  readonly price: Ticks;
  readonly qty: Lots;
  readonly tif: Tif;
  /** Sent by a position's Close (client side only, not on the wire). */
  readonly close?: boolean;
  /** Post only (issue #20): the order rests or is rejected, it never takes. */
  readonly postOnly?: boolean;
  /** Reduce only (issue #21): the order may only reduce the position. */
  readonly reduceOnly?: boolean;
  /** The leg, on a derivative of a hedged account (ADR 0028). */
  readonly positionSide?: PositionSide | undefined;
  /** An iceberg order's lots shown at a time (ADR 0031); absent when it shows whole. */
  readonly displayQty?: Lots | undefined;
}

/**
 * A trigger order's ticket (XM8-15b), in ticks and lots: when `source`
 * crosses `level` (`op`), the venue sends the child, market or limit.
 */
export interface TriggerTicket {
  readonly instrument: InstrumentId;
  readonly side: OrderSide;
  readonly qty: Lots;
  readonly source: TriggerSource;
  readonly op: TriggerOp;
  readonly level: Ticks;
  readonly ordType: OrdType;
  /** Ticks; ignored and sent as 0 for a market child. */
  readonly price: Ticks;
  /** Ignored and sent empty for a market child. */
  readonly tif: Tif;
  readonly reduceOnly: boolean;
  /** The leg, on a derivative of a hedged account (ADR 0028). */
  readonly positionSide?: PositionSide | undefined;
}

/** A trigger sent, as the account store names it. */
const shapeOf = ({ positionSide, ...t }: TriggerTicket, oco: bigint): TriggerShape => ({
  ...t,
  oco,
  ...(positionSide === undefined ? {} : { positionSide }),
});

/** Whether a trigger can only close: reduce only, or on a leg its side closes. */
const onlyCloses = (t: TriggerTicket): boolean =>
  t.positionSide === undefined
    ? t.reduceOnly
    : t.side === (t.positionSide === 'long' ? 'sell' : 'buy');

/** Which position a TP/SL is on. */
type Protects = Pick<TriggerTicket, 'instrument' | 'positionSide'>;
/** Why the venue refused a TP/SL, and on which position. */
export type TpSlRefusal = Protects & { readonly reason: string };
const protects = (t: Protects): Protects => ({
  instrument: t.instrument,
  positionSide: t.positionSide,
});

/** What a request is for, so the UI can show it beside its control. */
export type RequestKind =
  | 'newOrder'
  | 'cancelOrder'
  | 'replaceOrder'
  | 'openSession'
  | 'closeSession'
  | 'placeTrigger'
  | 'cancelTrigger'
  | 'massCancel'
  | 'setPositionMode';

/**
 * A request's state: `pending` until answered; `unconfirmed` when its
 * session ended or the user dismissed it before an answer (it may still be
 * resolved by a replayed answer, never resent); `ended` for a cancel whose
 * order ended for another reason.
 */
export type RequestState = 'pending' | 'accepted' | 'rejected' | 'unconfirmed' | 'ended';

/** After this long without an answer the UI offers to dismiss a request (P1 of !103). */
export const NO_ANSWER_MS = 10_000;

export interface RequestEntry {
  readonly kind: RequestKind;
  readonly reqId: string;
  readonly orderId: bigint;
  readonly clOrdId: bigint;
  readonly state: RequestState;
  /** The S1 name of a rejection, or why a cancel's order ended. */
  readonly reason: string | null;
  /** The session it was sent on: `reqRef` names a request only with it (13.6.4). */
  readonly session: number | null;
  /** When it was sent, on the client's clock (ms), for the "no answer yet" wait. */
  readonly sentAt: number;
  /** A later answer kept beside `reason` (a cancel reject after its order ended). */
  readonly detail: string | null;
  /** Issue #22: the open orders a mass cancel was sent for; each reads as cancel pending. */
  readonly covers?: ReadonlySet<bigint>;
}

/** An open order that its own Modify ended (QA N160). */
export interface ModifyEnd {
  readonly orderId: bigint;
  readonly instrument: InstrumentId;
  /** The rejection of the Modify, or `null` when it traded first and the rest met an own order. */
  readonly reason: string | null;
}

/** A rejection's S1 name with its text, `BookRefused (InsufficientLiquidity)`. */
function withText(reason: string | { readonly unknown: string }, text: string): string {
  const name = typeof reason === 'string' ? reason : reason.unknown;
  const t = text.trim();
  return t === '' || t === name ? name : `${name} (${t})`;
}

/** The wait before asking for fills made by REST or another session (ms). */
export const CATCH_UP_MS = 1_000;

/**
 * Cancel all of another session's orders is one cancel each, and the gateway
 * takes 250 order messages of an account at once and then 50 a second (ADR
 * 0020). Cancel all keeps to 200 at once and 25 a second, across presses, so
 * the user's own orders still go through meanwhile.
 */
export const CANCEL_ALL_BURST = 200;
/** One queued cancel every this long (ms), once the first ones went. */
const CANCEL_ALL_INTERVAL_MS = 40;
/** How often the queue of a Cancel all takes its turn (ms). */
export const CANCEL_ALL_TURN_MS = 400;
/** How long the result of a Cancel all with nothing left open is kept (ms). */
export const CANCEL_ALL_KEPT_MS = 10_000;

/** Why a Cancel all stopped with cancels still to send. */
export type CancelAllStop = 'session' | 'run';

/** A Cancel all: what became of its orders, counted from the open orders, never from what was sent. */
export interface CancelAllProgress {
  /** The orders it is for. */
  readonly ids: ReadonlySet<bigint>;
  /** `running` until every cancel is sent and answered. */
  readonly phase: 'running' | 'done' | 'stopped';
  readonly why: CancelAllStop | null;
  readonly open: number;
  /** Reported as ended before they were all filled. */
  readonly cancelled: number;
  readonly filled: number;
  /** No longer open, with no report of how they ended (yet). */
  readonly unreported: number;
}

interface CancelAllJob {
  readonly ids: Set<bigint>;
  /** Orders whose cancel is still to be sent. */
  readonly todo: Set<bigint>;
  readonly cancelled: Set<bigint>;
  readonly filled: Set<bigint>;
  /** The session it was pressed in: it does not go on in another. */
  readonly session: number | null;
  phase: CancelAllProgress['phase'];
  why: CancelAllStop | null;
}

/** Ended orders remembered until the view drops them (bounded). */
const ENDED_KEPT = 10_000;

/** Requests kept for the UI (answered ones are dropped oldest first). */
const REQUESTS_KEPT = 100;
/** `reqId` is a `u64` decimal string (13.8.4): the counter never passes it. */
const REQ_MAX = (1n << 64n) - 1n;

/** How long a logon may go unanswered before the client gives it up (ms). */
export const OPEN_TIMEOUT_MS = 15_000;
/** The wait before Open is offered again after a busy refusal (ms). */
export const BUSY_BACKOFF_MS = 30_000;
/** The first wait before asking again for an account view the busy hub refused (ms), doubling after each. */
export const ACCOUNT_RETRY_MS = 1_000;
/** How long an account view may take before it is asked for again, and the longest wait between tries (ms). */
export const ACCOUNT_ANSWER_MS = 10_000;

/** The first automatic retry after an `IngressFull` logon refusal (ms), doubling after each. */
export const BUSY_RETRY_BASE_MS = 2_000;
/** The longest wait between automatic retries (ms). */
export const BUSY_RETRY_CAP_MS = 30_000;
/** Automatic retries in a row before the client leaves it to Retry. */
export const BUSY_RETRIES = 6;

/**
 * A logon refusal the client retries by itself (QA 52): `IngressFull` is
 * the hub's backpressure, transient, and at a run start every client
 * reconnects at once. The open continues the user's own Connect or Open;
 * a reconnect still never opens a session by itself (ADR 0015).
 * `UnknownAccount` too: a token's account is always registered, but the
 * venue takes a new one a moment after its token is issued.
 */
export const autoRetried = (reason: string): boolean =>
  reason.startsWith('IngressFull') || reason === 'UnknownAccount';

/**
 * The wait before automatic retry `n` (from 0): equal jitter under a cap,
 * between half the ceiling and all of it, so the clients refused together
 * do not come back together.
 */
export function busyRetryMs(n: number, random: number): number {
  const ceiling = Math.min(BUSY_RETRY_CAP_MS, BUSY_RETRY_BASE_MS * 2 ** Math.min(n, 30));
  return Math.floor(ceiling / 2 + (random * ceiling) / 2);
}

/**
 * A logon refusal: `busy` when the slot or the edge is taken for now
 * (SessionLimit, IngressFull, a timeout) or the account is not in the
 * venue yet (UnknownAccount), and a later try may work;
 * `final` for the rest (NotAuthorized and the like).
 */
export function refusalKind(reason: string): 'busy' | 'final' {
  return reason === 'SessionLimit' || reason === 'Timeout' || autoRetried(reason)
    ? 'busy'
    : 'final';
}

/**
 * A run change the account went through (QA 46): balances and open
 * positions carry over, open orders and triggers are cancelled at the
 * run's end (ADR 0026; docs/user/web-accounts.md, Runs).
 */
export interface RunChange {
  readonly from: string;
  readonly to: string;
  /**
   * What the account view held when the old run ended, or `null` when its
   * snapshot had not arrived (nothing known).
   */
  readonly held: HeldAtEnd | null;
}

/** What an account held when its run ended (QA 46, QA N42). */
export interface HeldAtEnd {
  /** Open positions. */
  readonly positions: number;
  /** Resting orders: cancelled with the run. */
  readonly orders: number;
  /** Open stops, cancelled too. */
  readonly stops: number;
  /** Open take profits (and any trigger of a kind this build does not know), cancelled too. */
  readonly takeProfits: number;
  /** The positions that had a stop on the side that closes them, and carry on without it. */
  readonly unprotected: number;
}

/** What `a` holds now, for the run change notice. */
function heldNow(a: AccountStore): HeldAtEnd {
  const open = a.positionRows().filter((p) => p.lots !== 0n);
  const triggers = a.openTriggers();
  const stops = triggers.filter((t) => triggerKind(t) === 'stop');
  return {
    positions: open.length,
    orders: a.openOrders().length,
    stops: stops.length,
    takeProfits: triggers.length - stops.length,
    unprotected: open.filter((p) =>
      stops.some(
        (t) =>
          t.instrument === p.instrument &&
          t.positionSide === p.positionSide &&
          t.side === (p.lots > 0n ? 'sell' : 'buy'),
      ),
    ).length,
  };
}

export class OrdersClient {
  readonly account = new AccountStore();
  private readonly connection: Connection;
  private state: ConnectionState = 'disconnected';
  private welcome: Welcome | null = null;
  private readonly listeners = new Set<() => void>();
  private nextId = 1;
  private nextReq = 1n;
  /** `ClOrdId`s are unique per session (S3): a counter from 1 per session. */
  private nextClOrd = 1n;
  /** Each OCO leg's partner, by client id, this session (XM8-18). */
  private partners = new Map<bigint, { partner: bigint; on: Protects }>();
  /** The pair that last lost a leg at the venue: its position and the reason; `null` when none. */
  private lastPairRefusal: TpSlRefusal | null = null;
  /** Triggers placed in place of others, which are cancelled once all of these are accepted. */
  private move: {
    readonly on: Protects;
    readonly placed: readonly bigint[];
    readonly waiting: Set<bigint>;
    readonly old: readonly bigint[];
  } | null = null;
  /** The venue refused the last change of a TP/SL: the earlier triggers stay. */
  private lastMoveRefusal: TpSlRefusal | null = null;
  /** The last TP or SL placed alone from a position, until it is answered. */
  private lone: { readonly clOrdId: bigint; readonly on: Protects } | null = null;
  private lastLoneRefusal: TpSlRefusal | null = null;
  private openRequest: number | null = null;
  private readonly requests = new Map<string, RequestEntry>();
  /** Requests sent so far (new, cancel, replace): a view can tell a later action from its own. */
  private sentRequests = 0;
  private readonly ended = new Set<bigint>();
  /** The last order its own Modify ended, and the requests sent by then. */
  private modifyEnd: { readonly end: ModifyEnd; readonly sent: number } | null = null;
  /** The last `through` of a recovery, to stop one that does not advance (O8). */
  private lastThrough: bigint | null = null;
  /** The `reqId` of the recovery request in flight (P9). */
  private replayReq: string | null = null;
  /** The recovery in flight is a catch-up (QA N57), not the one after a session opens. */
  private catching = false;
  private catchTimer: unknown = null;
  private readonly timers: ConnectionOptions['timers'];
  private openTimer: unknown = null;
  private busyTimer: unknown = null;
  /** The order type of each new order sent, by `reqId`, until its accept names the order. */
  private readonly sentTypes = new Map<string, OrdType>();

  private clearOpenTimer(): void {
    if (this.openTimer === null) return;
    this.timers.clearTimeout(this.openTimer);
    this.openTimer = null;
  }

  private clearBusyTimer(): void {
    if (this.busyTimer === null) return;
    this.timers.clearTimeout(this.busyTimer);
    this.busyTimer = null;
  }
  private busyUntil: number | null = null;
  /** Automatic retries made since the last open or manual Retry. */
  private busyRetries = 0;
  /** The pending busy wait ends in an automatic open (QA 52). */
  private autoRetry = false;
  private refusal: string | null = null;
  /** The user closed the connection after a refusal: said once, until the next Open or refusal. */
  private closedByUser = false;
  /** Why the gateway refused this connection for good (`FINAL_REFUSALS`), kept for the UI. */
  private fatalReason: string | null = null;
  /**
   * The session open the user asked for with Connect: sent once,
   * on the first welcome that names an account, then forgotten. A reconnect
   * never reopens a session by itself (ADR 0015, gateway.md 13.8.4).
   */
  private openOnWelcome: Cod | null = null;
  /** The open waiting for the welcome is a takeover (the user's "Take over session"). */
  private openTakeover = false;
  /**
   * Another tab or device of the account took this tab's order session over
   * (gateway.md 5.2 step 2a): nothing reopens it by itself, not now and not
   * at a run change, until the user opens it here again. Two tabs never
   * fight over the account's one session.
   */
  private takenOverFlag = false;
  /**
   * This socket sent its `openSession` (QA 29). The hello is the
   * connection's one authentication and a logon consumes it, so a second
   * `openSession` on the same socket, even after `closeSession`, is
   * `SessionLimit` at the edge (gateway.md 13.8.4): a reopen needs a new
   * socket. A new socket clears it.
   */
  private logonSpent = false;
  /** The cancel on disconnect choice of the user's last open. */
  private lastCod: Cod = 'on';
  /** An order session was opened in this tab: a later one is a reopen. */
  private opened = false;
  /** The run changed since this tab's last order session (the reopen banner says so). */
  private runChanged = false;
  /** The last run change of the account, until dismissed (QA 46). */
  private lastRunChange: RunChange | null = null;
  private carried: RunChange | null = null;
  /**
   * The order session was open, or being opened, when run `from` ended (or
   * its socket was lost), not closed by the user: it is reopened in the next
   * run, with the same cancel on disconnect choice, when that run is live.
   * Kept until a session opens, the user closes it, another tab takes it
   * over or the venue refuses it for good. A welcome of run `from` again
   * reopens nothing (ADR 0015) and keeps it (QA N45): while a run seals, the
   * gateway still welcomes a reconnect into it before it says
   * `RunEnded:sealing`. `from` is `null` for a Connect refused because the
   * run was ending (QA N86): this client knows no run yet, so the first one
   * that is live opens it.
   */
  private resumeSession: { readonly from: string | null; readonly cod: Cod } | null = null;
  /** The run the app saw go live (`runLive`), or `null` before one. */
  private liveRun: string | null = null;
  /** This stream's own `runStatus` said its run is live. */
  private streamLive = false;

  /**
   * The session is open, or its open is unanswered: keep it to reopen in the
   * next run if this run ends under it. A reopen still unanswered keeps the
   * run it comes from, so a socket lost under it does not end it.
   */
  private noteOpenAtEnd(): void {
    if (this.welcome === null) return;
    const st = this.account.sessionState();
    if (st !== 'open' && (st !== 'opening' || this.resumeSession !== null)) return;
    this.resumeSession = { from: this.welcome.runId, cod: this.lastCod };
  }

  /** A run that refused or ended a Connect carried over from no run known is not the one to open it in. */
  private noteCarriedEnd(): void {
    const r = this.resumeSession;
    if (r !== null && r.from === null && this.welcome !== null)
      this.resumeSession = { ...r, from: this.welcome.runId };
  }

  /**
   * Reopen the session the last run ended with (above): on a welcome of
   * another run that names the account, once that run is live (a run in
   * `starting` takes no logon). Tried again at each welcome and after each
   * busy wait (`logonFailed`) until it opens; `open` refuses while one is in
   * flight or a wait is pending.
   */
  private resume(): void {
    const r = this.resumeSession;
    const w = this.welcome;
    if (this.takenOverFlag) {
      this.resumeSession = null;
      return;
    }
    if (r === null || w === null || w.account === null || w.runId === r.from) return;
    if ((this.liveRun !== w.runId && !this.streamLive) || this.state !== 'open') return;
    // Never a takeover: on `SessionLimit` the ticket offers it to the user.
    this.open(r.cod, false);
  }

  /**
   * The app saw run `runId` live: a session the last run ended with is
   * reopened now, or at this stream's welcome of that run. This stream's
   * own `runStatus` does the same (`streamLive`), so no view has to be
   * mounted for it.
   */
  runLive(runId: string): void {
    this.liveRun = runId;
    this.resume();
  }

  /** A session of an earlier run waits to be reopened in this one (`resume`), or is being reopened. */
  resumePending(): boolean {
    return this.resumeSession !== null && this.resumeSession.from !== this.welcome?.runId;
  }

  /**
   * Keep what the account held at the end of `from` before the reset drops
   * it. Once per change: the market side may announce the run before this
   * stream's own welcome does. When this stream never reached that run and
   * is welcomed into a later one, the change is one, from the run it knew,
   * with what was held then: the reset has dropped it since.
   */
  private noteRunChange(from: string, to: string): void {
    if (this.welcome?.account == null) return;
    const known = this.carried;
    if (known?.from === from && known.to === to) return;
    const a = this.account;
    this.lastRunChange =
      a.awaitingRun() && known !== null
        ? { ...known, to }
        : { from, to, held: a.hasSnapshot() ? heldNow(a) : null };
    this.carried = this.lastRunChange;
  }

  /** The change into this run, for Account events: it stays when the notice is dismissed. */
  carriedFrom(): RunChange | null {
    return this.carried;
  }

  /** The account's last run change, until the user dismisses its notice. */
  runChange(): RunChange | null {
    return this.lastRunChange;
  }

  /** The run change notice was dismissed. */
  dismissRunChange(): void {
    if (this.lastRunChange === null) return;
    this.lastRunChange = null;
    this.changed();
  }

  /**
   * The market client saw `runId` live. When it is not this stream's run,
   * the ended run's state goes now (not at this stream's own later
   * welcome) and the stream reconnects at once.
   */
  newRun(runId: string): void {
    if (this.welcome === null || this.welcome.runId === runId) return;
    if (this.account.awaitingRun()) return;
    this.noteRunChange(this.welcome.runId, runId);
    // Before the reset drops the session: it was open when its run ended.
    this.noteOpenAtEnd();
    this.requests.clear();
    this.modifyEnd = null;
    this.ended.clear();
    // The last run's refusal, wait and "Connection closed" are not this run's.
    this.clearRefusal();
    this.account.nextRun();
    this.runChanged = true;
    this.changed();
    // Move to the new run now: the old run's socket may still be welcomed,
    // and a retry would wait for the server to close it. Not a session reopen.
    this.connection.reset();
  }

  /** The last account subscription's id, its next retry's wait, and the timer of either. */
  private accountRequest: number | null = null;
  private accountWait = ACCOUNT_RETRY_MS;
  private accountTimer: unknown = null;

  constructor(options: ConnectionOptions) {
    this.timers = options.timers;
    this.connection = new Connection(options, {
      onWelcome: (w) => {
        // A welcome from another run: nothing held belongs to it (O1).
        if (this.welcome !== null && this.welcome.runId !== w.runId) {
          this.noteRunChange(this.welcome.runId, w.runId);
          this.runChanged = true;
          this.account.reset();
          this.requests.clear();
          this.modifyEnd = null;
          this.dropCancelAll();
          this.ended.clear();
          this.clearRefusal();
        } else if (this.welcome === null && this.account.runEnded()) {
          // The end was of the run that refused this client's hello, not of
          // this one: kept, no session could be opened in it (QA N86).
          this.account.reset();
        }
        this.welcome = w;
        this.streamLive = false;
        this.account.setCashDecimals(w.cashDecimals);
        this.account.setEconomics(w.economics ?? null);
        // Watching the account sends no core input (13.8.4, D6).
        if (w.account !== null) {
          this.accountWait = ACCOUNT_RETRY_MS;
          this.watchAccount();
        }
        const intent = this.openOnWelcome;
        const takeover = this.openTakeover;
        this.openOnWelcome = null;
        this.openTakeover = false;
        // The user's own click (Connect, a reopen, Take over), carried over.
        if (intent !== null && w.account !== null) this.open(intent, takeover);
        this.resume();
        this.changed();
      },
      onMessage: (m) => {
        this.received(m);
      },
      onState: (s) => {
        // The Connect intent belongs to the first attempt: a loss before the
        // welcome drops it, so a later reconnect opens no session by itself.
        if (s === 'disconnected') {
          this.openOnWelcome = null;
          this.openTakeover = false;
        }
        this.state = s;
        if (s !== 'open') {
          // The next socket says hello again: its logon is unused.
          this.logonSpent = false;
          // A lost connection ends the order session (the server pushes its
          // close); a new one is opened only by the user again. Pending
          // requests are not confirmed, and never resent. A session lost
          // open is reopened only if the next welcome is another run's.
          this.noteOpenAtEnd();
          if (this.account.sessionState() !== 'none') this.account.closed();
          this.openRequest = null;
          this.clearOpenTimer();
          this.clearAccountTimer();
          this.lastThrough = null;
          this.replayReq = null;
          this.unconfirm(null);
        }
        this.changed();
      },
      onFatal: (reason) => {
        this.fatalReason = reason;
        this.openOnWelcome = null;
        this.openTakeover = false;
        this.resumeSession = null;
        this.account.stopAwaiting();
        this.changed();
      },
      onFaultChanged: () => {
        this.changed();
      },
      onRefusal: (reason) => {
        if (!isSealRefusal(reason)) return;
        this.runOver();
        // The user's Connect goes on in the next run (QA N86): the loss that
        // follows drops the intent.
        if (this.openOnWelcome !== null)
          this.resumeSession = { from: this.welcome?.runId ?? null, cod: this.openOnWelcome };
      },
      onHandshake: () => {
        this.changed();
      },
    });
  }

  start(): void {
    this.connection.start();
  }

  /**
   * Ask for the account view (balances, positions, open orders). With no
   * snapshot after `ACCOUNT_ANSWER_MS` it is asked for again (QA N68): the
   * server refuses a second view, so a late first answer is not doubled.
   */
  private watchAccount(): void {
    this.accountRequest = this.nextId++;
    this.send({ type: 'subscribe', id: this.accountRequest, scope: 'account' });
    this.retryAccount(ACCOUNT_ANSWER_MS);
  }

  private retryAccount(ms: number): void {
    this.clearAccountTimer();
    this.accountTimer = this.timers.setTimeout(() => {
      this.accountTimer = null;
      this.accountWait = Math.min(this.accountWait * 2, ACCOUNT_ANSWER_MS);
      this.watchAccount();
    }, ms);
  }

  private clearAccountTimer(): void {
    if (this.accountTimer === null) return;
    this.timers.clearTimeout(this.accountTimer);
    this.accountTimer = null;
  }

  stop(): void {
    this.clearOpenTimer();
    this.clearAccountTimer();
    this.clearBusyTimer();
    this.connection.stop();
    this.dropCancelAll();
  }

  connectionState(): ConnectionState {
    return this.state;
  }

  /** The account the token names, or `null` for the operator token. */
  /** The XYZ quantum of the current welcome (the spot balance's unit), or `null` before one. */
  xyzQuantum(): PublishedDecimal | null {
    return this.welcome?.xyzQuantum ?? null;
  }

  /** The run of the current welcome, or `null` before one. */
  runId(): string | null {
    return this.welcome?.runId ?? null;
  }

  accountId(): number | null {
    return this.welcome?.account ?? null;
  }

  lastFault(): string | null {
    return this.connection.lastFault();
  }

  /** Why the gateway refused this connection for good, if it did. */
  fatal(): string | null {
    return this.fatalReason;
  }

  handshake(): Handshake {
    return this.connection.handshakeState();
  }

  attempts(): number {
    return this.connection.attempts();
  }

  nextRetryAt(): number | null {
    return this.connection.nextRetryAt();
  }

  /** True while reconnects wait for the run's seal to end (the status), not a timer. */
  sealWait(): boolean {
    return this.connection.sealWait();
  }

  /** The user's "Retry now" on the reconnect banner. */
  retryNow(): void {
    this.connection.retryNow();
  }

  /**
   * The user clicked Connect with this cancel on disconnect choice: open
   * the order session once the welcome arrives. That click is the explicit
   * action ADR 0015 decision 11 asks for; nothing reopens it later.
   */
  openSessionOnWelcome(cod: Cod): void {
    this.openOnWelcome = cod;
    this.openTakeover = false;
    this.takenOverFlag = false;
    this.lastCod = cod;
  }

  /** The cancel on disconnect choice of the last open (or the Connect choice). */
  preferredCod(): Cod {
    return this.lastCod;
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  /**
   * The user gives up waiting for an answer (P1): the request becomes
   * unconfirmed and its control is free again. Nothing is resent; a later
   * answer still resolves it.
   */
  dismiss(reqId: string): void {
    const r = this.requests.get(reqId);
    if (r?.state !== 'pending') return;
    this.requests.set(reqId, { ...r, state: 'unconfirmed' });
    this.changed();
  }

  /** The client's clock (ms), for the UI's "no answer yet" wait. */
  now(): number {
    return this.timers.now();
  }

  /**
   * The pending request of `kind` (for `orderId`, when given), if any. A
   * pending mass cancel that covers `orderId` is its pending cancel.
   */
  pendingRequest(kind: RequestKind, orderId?: bigint): RequestEntry | undefined {
    for (const r of this.requests.values()) {
      if (r.state !== 'pending') continue;
      if (r.kind === kind && (orderId === undefined || r.orderId === orderId)) return r;
      if (
        kind === 'cancelOrder' &&
        orderId !== undefined &&
        r.kind === 'massCancel' &&
        r.covers?.has(orderId) === true
      ) {
        return r;
      }
    }
    return undefined;
  }

  /** A request by its `reqId`. */
  request(reqId: string): RequestEntry | undefined {
    return this.requests.get(reqId);
  }

  /**
   * True once `orderId`'s done report arrived: its row may still be in the
   * view until the view update, but it cannot be cancelled.
   */
  orderEnded(orderId: bigint): boolean {
    return this.ended.has(orderId);
  }

  /**
   * The order this client's last Modify ended, until the next request: its
   * row is gone from the open orders, so the panel says it (QA N160).
   */
  endedByModify(): ModifyEnd | null {
    const m = this.modifyEnd;
    return m !== null && m.sent === this.sentRequests ? m.end : null;
  }

  /**
   * A Modify moves the order by cancelling it first: a new price that meets
   * an order of the same account ends it, at once (`replaceRejected`) or
   * after some fills (`selfTradePrevention`).
   */
  private noteModifyEnd(orderId: bigint, instrument: InstrumentId, why: string): void {
    if (why !== 'replaceRejected' && why !== 'selfTradePrevention') return;
    let last: RequestEntry | undefined;
    for (const r of this.requests.values()) {
      if (r.kind === 'replaceOrder' && r.orderId === orderId) last = r;
    }
    if (last === undefined) return;
    const reason = why === 'replaceRejected' ? (last.reason ?? 'BookRefused') : null;
    this.modifyEnd = { end: { orderId, instrument, reason }, sent: this.sentRequests };
  }

  /** A pending request of `kind` (for `orderId`, when given), as `pendingRequest`. */
  pending(kind: RequestKind, orderId?: bigint): boolean {
    return this.pendingRequest(kind, orderId) !== undefined;
  }

  /** True once this tab opened an order session: after a reconnect or a new run the UI offers "Reopen". */
  hadSession(): boolean {
    return this.opened;
  }

  /** A new run started since this tab's last order session was open. */
  newRunSinceSession(): boolean {
    return this.runChanged;
  }

  // ----- explicit user actions -----

  /**
   * The user's Open: the order session, with the cancel on disconnect
   * choice; one at a time (O7). After a takeover it is the user's say that
   * this tab trades again.
   */
  openSession(cod: Cod): boolean {
    const sent = this.open(cod, false);
    if (sent && this.takenOverFlag) {
      this.takenOverFlag = false;
      this.changed();
    }
    return sent;
  }

  /**
   * The user's "Take over session" after a `SessionLimit` (gateway.md 5.2
   * step 2a): the open asks the gateway to close the account's session held
   * by another tab or device (its cancel on disconnect applies) and to open
   * this one. Never sent by the client itself. The busy wait does not hold
   * it back: the click is the answer to the busy note.
   */
  takeOverSession(cod: Cod): boolean {
    if (this.accountId() === null || this.account.runEnded()) return false;
    this.clearRefusal();
    this.takenOverFlag = false;
    if (this.state !== 'open' || this.welcome === null) {
      // The refusal reset the socket: the takeover goes once it is welcomed.
      if (this.openRequest !== null) return false;
      this.lastCod = cod;
      this.openOnWelcome = cod;
      this.openTakeover = true;
      this.changed();
      return true;
    }
    const sent = this.open(cod, true);
    this.changed();
    return sent;
  }

  /** Another tab or device took this tab's order session over, and the user has not opened it here since. */
  takenOver(): boolean {
    return this.takenOverFlag;
  }

  private open(cod: Cod, takeover: boolean): boolean {
    const st = this.account.sessionState();
    if (
      this.accountId() === null ||
      // The run is over: the server would refuse it (RunEnded).
      this.account.runEnded() ||
      st === 'open' ||
      st === 'opening' ||
      this.openRequest !== null ||
      this.openOnWelcome !== null ||
      this.openRetryAt() !== null
    ) {
      return false;
    }
    // This open answers a pending reopen too, with its own choice.
    if (this.resumeSession !== null) this.resumeSession = { ...this.resumeSession, cod };
    if (this.logonSpent) {
      // A reopen after a close (QA 29): this socket's one logon is spent
      // and the edge would answer `SessionLimit`. The open goes on a new
      // socket once it is welcomed. It is this click's open, not one a
      // reconnect makes by itself (ADR 0015); a loss before the welcome
      // drops it, as for Connect.
      this.lastCod = cod;
      this.refusal = null;
      this.closedByUser = false;
      this.connection.reset();
      // After the reset: the old socket's loss clears any open intent.
      this.openOnWelcome = cod;
      this.openTakeover = takeover;
      this.changed();
      return true;
    }
    const id = this.nextId++;
    if (
      !this.send({ type: 'openSession', id, cod, ...(takeover ? { takeover: true as const } : {}) })
    )
      return false;
    this.logonSpent = true;
    this.lastCod = cod;
    this.runChanged = false;
    this.refusal = null;
    this.closedByUser = false;
    this.openRequest = id;
    this.nextClOrd = 1n;
    this.partners.clear();
    this.lastPairRefusal = null;
    this.move = null;
    this.lastMoveRefusal = null;
    this.lone = null;
    this.lastLoneRefusal = null;
    this.account.opening();
    this.openTimer = this.timers.setTimeout(() => {
      this.openTimer = null;
      if (this.openRequest === id) this.logonFailed('Timeout');
    }, OPEN_TIMEOUT_MS);
    this.changed();
    return true;
  }

  /**
   * The logon was refused or not answered. The socket is dropped and
   * opened again, so the server frees any slot it still counts for this
   * logon; nothing reopens the session (ADR 0015): after a busy
   * reason, Open is offered again once `retryAt` passes. The reopen of a run
   * change is the exception (QA N45): every busy reason is retried with
   * backoff, `SessionLimit` too (the last connection's session may still be
   * closing), never as a takeover. A final reason ends it, and so does a
   * slot still taken after the last retry: another tab holds it.
   */
  private logonFailed(reason: string): void {
    // The run ended under the open: it goes on in the next run.
    if (isSealRefusal(reason)) {
      this.noteOpenAtEnd();
      this.noteCarriedEnd();
    }
    this.openRequest = null;
    this.clearOpenTimer();
    this.refusal = reason;
    this.closedByUser = false;
    const busy = refusalKind(reason) === 'busy';
    const again = autoRetried(reason) || (busy && this.resumePending());
    const auto = again && this.busyRetries < BUSY_RETRIES;
    if (!isSealRefusal(reason) && (!busy || (reason === 'SessionLimit' && !auto))) {
      this.resumeSession = null;
    }
    const wait = auto ? busyRetryMs(this.busyRetries, this.timers.random()) : BUSY_BACKOFF_MS;
    if (auto) this.busyRetries += 1;
    this.autoRetry = auto;
    this.busyUntil = busy ? this.timers.now() + wait : null;
    this.clearBusyTimer();
    if (busy) {
      this.busyTimer = this.timers.setTimeout(() => {
        this.busyTimer = null;
        if (this.autoRetry) this.autoOpen();
        // The retries are used up: a reopen goes on at the busy wait's pace.
        else this.resume();
        this.changed();
      }, wait);
    }
    this.account.closed(reason);
    this.connection.reset();
  }

  /**
   * The automatic retry is due: open on this socket once welcomed (the
   * refusal reset it), with the user's last cancel on disconnect choice.
   */
  private autoOpen(): void {
    this.autoRetry = false;
    // Never a takeover: that is the user's click only.
    if (this.state === 'open' && this.welcome !== null) this.open(this.lastCod, false);
    else {
      this.openOnWelcome = this.lastCod;
      this.openTakeover = false;
    }
  }

  /**
   * An open waits for the welcome of the new socket it asked for: a reopen
   * after a close (QA 29), or an automatic retry. The socket is down on
   * purpose, so the UI says "Opening", not "Reconnecting".
   */
  reopening(): boolean {
    return this.openOnWelcome !== null && this.welcome !== null;
  }

  /** An automatic retry of the open is pending (the header says "busy, retrying"). */
  busyRetrying(): boolean {
    return this.autoRetry && this.busyTimer !== null;
  }

  /** Automatic retries made since the last open or manual Retry. */
  busyRetryCount(): number {
    return this.busyRetries;
  }

  /** The busy note's Retry: open now, whatever wait is pending; the automatic retries start afresh. */
  retryOpenNow(): boolean {
    this.clearRefusal();
    return this.openSession(this.lastCod);
  }

  /** The last logon refusal, kept across the socket reset that follows it, until the next Open. */
  logonRefusal(): string | null {
    return this.refusal;
  }

  /** When Open may be tried again after a busy refusal (the `now()` clock), or `null`. */
  openRetryAt(): number | null {
    return this.busyUntil !== null && this.busyUntil > this.timers.now() ? this.busyUntil : null;
  }

  /**
   * The busy note's "Close connection" (drop the orders socket, and any
   * session it holds, and connect again): the refusal note goes (the click
   * did something), a neutral confirmation shows, and any backoff stays.
   */
  resetConnection(): void {
    this.refusal = null;
    this.closedByUser = true;
    // The user dropped the connection: no automatic open after it.
    this.autoRetry = false;
    this.resumeSession = null;
    this.connection.reset();
    this.changed();
  }

  /**
   * The run ended (a seal): a logon refusal, its backoff and a "Connection
   * closed" are about a session this run can no longer have.
   */
  private runOver(): void {
    // The session the run ends with goes on in the next run.
    this.noteOpenAtEnd();
    this.noteCarriedEnd();
    this.account.endRun();
    this.clearRefusal();
    this.changed();
  }

  /** A logon refusal, its wait and a "Connection closed": a run's end or a new run drops them. */
  private clearRefusal(): void {
    this.refusal = null;
    this.closedByUser = false;
    this.busyUntil = null;
    this.busyRetries = 0;
    this.autoRetry = false;
    this.clearBusyTimer();
  }

  /** Whether the user closed the connection after a refusal, and no Open has followed. */
  connectionClosed(): boolean {
    return this.closedByUser;
  }

  closeSession(): boolean {
    if (this.account.sessionState() !== 'open') return false;
    if (!this.send({ type: 'closeSession' })) return false;
    // Closed on purpose: nothing to offer as a reopen, nor to reopen in the next run.
    this.opened = false;
    this.resumeSession = null;
    this.account.closing();
    this.changed();
    return true;
  }

  /**
   * Send a new order; returns its `reqId`, or `null` when no session is open
   * or another order of the ticket is still pending.
   */
  newOrder(t: Ticket): string | null {
    if (this.account.sessionState() !== 'open' || this.pending('newOrder')) return null;
    return this.sendOrder(t);
  }

  /**
   * Close all: several orders from one confirmed user action,
   * each tracked like the ticket's. Refused while a ticket order is
   * pending; returns how many were sent.
   */
  newOrders(tickets: readonly Ticket[]): number {
    if (this.account.sessionState() !== 'open' || this.pending('newOrder')) return 0;
    let sent = 0;
    for (const t of tickets) if (this.sendOrder(t) !== null) sent += 1;
    return sent;
  }

  private sendOrder(t: Ticket): string | null {
    const clOrdId = this.nextClOrd;
    const reqId = this.req();
    const sent = this.send({
      type: 'newOrder',
      reqId,
      clOrdId: clOrdId.toString(),
      instrument: t.instrument,
      side: t.side,
      qty: t.qty.toString(),
      ordType: t.ordType,
      price: t.ordType === 'market' ? '0' : t.price.toString(),
      tif: t.tif,
      ...(t.postOnly === true ? { postOnly: true as const } : {}),
      ...(t.reduceOnly === true ? { reduceOnly: true as const } : {}),
      ...(t.positionSide === undefined ? {} : { positionSide: t.positionSide }),
      ...(t.displayQty === undefined ? {} : { displayQty: t.displayQty.toString() }),
    });
    if (!sent) return null;
    const session = this.account.currentSession();
    if (session !== null)
      this.account.noteSent(session, clOrdId, {
        ordType: t.ordType,
        price: t.ordType === 'market' ? (0n as Ticks) : t.price,
        qty: t.qty,
        tif: t.tif,
        close: t.close === true,
        // Unix ms from this browser's clock (`timers.now` is page-relative).
        sentWall: Date.now(),
      });
    this.nextClOrd += 1n;
    this.sentTypes.set(reqId, t.ordType);
    if (this.sentTypes.size > 256) {
      const oldest = this.sentTypes.keys().next();
      if (oldest.done !== true) this.sentTypes.delete(oldest.value);
    }
    this.track({
      kind: 'newOrder',
      reqId,
      orderId: 0n,
      clOrdId,
      state: 'pending',
      reason: null,
      session: this.account.currentSession(),
      sentAt: this.timers.now(),
      detail: null,
    });
    return reqId;
  }

  /**
   * Cancel by `OrderId`: any resting order of the account, an earlier
   * session's too (S5). One pending cancel per order.
   */
  cancel(orderId: bigint): string | null {
    if (this.account.sessionState() !== 'open' || this.pending('cancelOrder', orderId)) return null;
    const reqId = this.req();
    const sent = this.send({
      type: 'cancelOrder',
      reqId,
      by: 'orderId',
      orderId: orderId.toString(),
      clOrdId: '0',
    });
    if (!sent) return null;
    this.track({
      kind: 'cancelOrder',
      reqId,
      orderId,
      clOrdId: 0n,
      state: 'pending',
      reason: null,
      session: this.account.currentSession(),
      sentAt: this.timers.now(),
      detail: null,
    });
    return reqId;
  }

  /**
   * Replace a resting order by `OrderId` (13.8.4 `replaceOrder`): a new
   * price and a new open quantity. One pending replace per order; its
   * answer is `orderReplaced` or `replaceRejected` (or an edge reject).
   * Nothing is sent once the run has ended.
   */
  replace(orderId: bigint, price: Ticks, qty: Lots): string | null {
    if (
      this.account.sessionState() !== 'open' ||
      this.account.runEnded() ||
      this.pending('replaceOrder', orderId)
    )
      return null;
    const reqId = this.req();
    const sent = this.send({
      type: 'replaceOrder',
      reqId,
      by: 'orderId',
      orderId: orderId.toString(),
      clOrdId: '0',
      price: price.toString(),
      qty: qty.toString(),
    });
    if (!sent) return null;
    this.track({
      kind: 'replaceOrder',
      reqId,
      orderId,
      clOrdId: 0n,
      state: 'pending',
      reason: null,
      session: this.account.currentSession(),
      sentAt: this.timers.now(),
      detail: null,
    });
    return reqId;
  }

  /**
   * Place a trigger order (XM8-15b); returns its `reqId`, or `null` when no
   * session is open, the run ended, or another placement is pending.
   */
  placeTrigger(t: TriggerTicket): string | null {
    if (!this.canPlaceTrigger()) return null;
    return this.sendTrigger(t, 0n);
  }

  /**
   * Take profit and stop loss as one OCO pair (XM8-15b): when one fires the
   * venue cancels the other. The group is the first one's client id.
   * Returns how many were sent (0 or 2 when both go out).
   */
  placeOco(first: TriggerTicket, second: TriggerTicket): number {
    if (!this.canPlaceTrigger()) return 0;
    const group = this.nextClOrd;
    if (this.sendTrigger(first, group) === null) return 0;
    const other = this.nextClOrd;
    if (this.sendTrigger(second, group) === null) {
      // No lone leg: the first one is cancelled (it may not have arrived;
      // then the cancel is refused and nothing rests). Practically
      // unreachable: both legs pass the same checks back to back on one
      // socket, so the second fails only if the socket drops in between;
      // kept so a lone stop never rests if it does.
      this.cancelTrigger(group);
      return 0;
    }
    this.pair(group, other, first);
    this.lastPairRefusal = null;
    this.lastLoneRefusal = null;
    return 2;
  }

  /** One take profit or stop loss alone, whose refusal the position's row says. */
  placeLone(t: TriggerTicket): string | null {
    const clOrdId = this.nextClOrd;
    const reqId = this.placeTrigger(t);
    if (reqId === null) return null;
    this.lone = { clOrdId, on: protects(t) };
    this.lastPairRefusal = null;
    this.lastLoneRefusal = null;
    return reqId;
  }

  /** Why the last TP or SL placed alone was refused, or `null`. */
  loneRefusal(): TpSlRefusal | null {
    return this.lastLoneRefusal;
  }

  private pair(a: bigint, b: bigint, t: TriggerTicket): void {
    const on = protects(t);
    this.partners.set(a, { partner: b, on });
    this.partners.set(b, { partner: a, on });
  }

  /**
   * The venue's reason when it refused a leg of the last TP/SL pair
   * (XM8-18), whose other leg is then cancelled; `null` when the last pair
   * was placed whole.
   */
  pairRefusal(): TpSlRefusal | null {
    return this.lastPairRefusal;
  }

  /**
   * One or two triggers in place of `old` (client ids of this session): the
   * venue has no change of a trigger. The new ones go first and the old are
   * cancelled when every new one is accepted, so the position is never
   * without its stop, and a refusal leaves the old as they were. Both rest
   * for a moment: reduce only, they never close more than the position.
   */
  replaceTriggers(old: readonly bigint[], tickets: readonly TriggerTicket[]): boolean {
    const [a, b, ...rest] = tickets;
    if (a === undefined || rest.length > 0 || !tickets.every(onlyCloses)) return false;
    const first = this.nextClOrd;
    const sent = b === undefined ? this.placeTrigger(a) !== null : this.placeOco(a, b) === 2;
    if (!sent) return false;
    const placed = b === undefined ? [first] : [first, first + 1n];
    this.lastMoveRefusal = null;
    this.move = { on: protects(a), placed, waiting: new Set(placed), old };
    return true;
  }

  /** Why the last change of a TP/SL was refused, or `null`. */
  moveRefusal(): TpSlRefusal | null {
    return this.lastMoveRefusal;
  }

  private moveAccepted(clOrdId: bigint): void {
    const m = this.move;
    if (m === null || !m.waiting.delete(clOrdId) || m.waiting.size > 0) return;
    this.move = null;
    for (const id of m.old) this.cancelTrigger(id);
  }

  /** A trigger was refused: a TP/SL changed, placed alone or as a pair says so in its row. */
  private legRefused(clOrdId: bigint, reason: string): void {
    const moved = this.moveRefused(clOrdId, reason);
    if (this.lone?.clOrdId === clOrdId) {
      this.lastLoneRefusal = { ...this.lone.on, reason };
      this.lone = null;
      this.changed();
    }
    // A refused leg of a pair: no lone leg rests, the other is cancelled
    // (if it rests; a cancel of one never placed is refused).
    const pair = this.partners.get(clOrdId);
    if (pair === undefined) return;
    this.partners.delete(clOrdId);
    this.partners.delete(pair.partner);
    this.cancelTrigger(pair.partner);
    if (!moved) this.lastPairRefusal = { ...pair.on, reason };
    this.changed();
  }

  /** A new trigger was refused: the other new one goes, the old ones stay. */
  private moveRefused(clOrdId: bigint, reason: string): boolean {
    const m = this.move;
    if (m === null || !m.waiting.has(clOrdId)) return false;
    this.move = null;
    this.lastMoveRefusal = { ...m.on, reason };
    for (const id of m.placed) if (id !== clOrdId) this.cancelTrigger(id);
    this.changed();
    return true;
  }

  /**
   * Place triggers again with fresh client ids (XM8-15b): each group whole,
   * two as an OCO pair, one alone. Per group, the client ids sent, or why
   * it was not sent.
   */
  placeAgain(groups: readonly (readonly TriggerTicket[])[]): (readonly bigint[] | string)[] {
    const why =
      this.account.sessionState() !== 'open'
        ? 'no order session is open'
        : this.account.runEnded()
          ? 'the run ended'
          : this.pending('placeTrigger')
            ? 'a placement is still waiting for its answer'
            : null;
    return groups.map((g): readonly bigint[] | string => {
      if (why !== null) return why;
      const [a, b, ...rest] = g;
      if (a === undefined || rest.length > 0) return 'not a single trigger or a pair';
      const first = this.nextClOrd;
      if (b === undefined) {
        return this.sendTrigger(a, 0n) === null ? 'the connection did not take it' : [first];
      }
      if (this.sendTrigger(a, first) === null) return 'the connection did not take it';
      const second = this.nextClOrd;
      if (this.sendTrigger(b, first) === null) {
        this.cancelTrigger(first);
        return 'the connection did not take its second leg (the first is cancelled)';
      }
      this.pair(first, second, a);
      return [first, second];
    });
  }

  /** Whether a cancel of the trigger with `clOrdId` is pending. */
  /**
   * Issue #22: one mass cancel of this session's own orders on
   * `instrument` (all when `null`); `covers` are the open orders it is
   * for, each shown as cancel pending until the answer. One at a time.
   */
  massCancel(instrument: InstrumentId | null, covers: readonly bigint[]): string | null {
    if (this.account.sessionState() !== 'open' || this.account.runEnded()) return null;
    if (this.pending('massCancel')) return null;
    const reqId = this.req();
    const sent = this.send({
      type: 'massCancel',
      reqId,
      ...(instrument === null ? {} : { instrument }),
    });
    if (!sent) return null;
    this.track({
      kind: 'massCancel',
      reqId,
      orderId: 0n,
      clOrdId: 0n,
      state: 'pending',
      reason: null,
      session: this.account.currentSession(),
      sentAt: this.timers.now(),
      detail: null,
      covers: new Set(covers),
    });
    return reqId;
  }

  /** The Cancel all under way or the last one, until a later request (N270). */
  private cancelAllJob: CancelAllJob | null = null;
  /** The queue's next turn, or the end of a result's time. */
  private cancelAllTimer: unknown = null;
  /** When Cancel all may again send `CANCEL_ALL_BURST` at once (ms). */
  private cancelAllFull = 0;

  /**
   * Issue #22: Cancel all of `open`. This session's own orders go in one
   * mass cancel on `instrument` (all when `null`), another session's one
   * cancel each by its id, as many at once as the gateway's limit leaves
   * room for and the rest in turns (N270). Pressed again meanwhile, it adds
   * only the orders with no cancel sent or queued. `cancelAllProgress` says
   * how it goes.
   */
  cancelAll(
    open: readonly { readonly orderId: bigint; readonly session: number }[],
    instrument: InstrumentId | null,
  ): void {
    if (open.length === 0 || !this.canCancel()) return;
    const session = this.account.currentSession();
    const going = this.cancelAllJob?.phase === 'running' ? this.cancelAllJob : null;
    // The last one's result, and the timer that ends it.
    if (going === null) this.dropCancelAll();
    const job: CancelAllJob = going ?? {
      ids: new Set(),
      todo: new Set(),
      cancelled: new Set(),
      filled: new Set(),
      session,
      phase: 'running',
      why: null,
    };
    this.cancelAllJob = job;
    const own: bigint[] = [];
    for (const o of open) {
      job.ids.add(o.orderId);
      if (job.todo.has(o.orderId) || this.pending('cancelOrder', o.orderId)) continue;
      if (o.session === session) own.push(o.orderId);
      else job.todo.add(o.orderId);
    }
    if (own.length > 0) {
      if (this.massCancel(instrument, own) !== null) this.spendCancel();
      // One by one from here on: a later mass cancel would take the orders
      // sent since.
      else for (const id of own) job.todo.add(id);
    }
    if (going === null) this.cancelAllTurn();
  }

  /** How the last Cancel all goes, or `null` with none to tell. */
  cancelAllProgress(): CancelAllProgress | null {
    const job = this.cancelAllJob;
    if (job === null) return null;
    const open = this.stillOpen(job).size;
    const gone = job.ids.size - open;
    return {
      ids: job.ids,
      phase: job.phase,
      why: job.why,
      open,
      cancelled: job.cancelled.size,
      filled: job.filled.size,
      unreported: Math.max(0, gone - job.cancelled.size - job.filled.size),
    };
  }

  private canCancel(): boolean {
    return this.account.sessionState() === 'open' && !this.account.runEnded();
  }

  private stillOpen(job: CancelAllJob): Set<bigint> {
    const open = new Set<bigint>();
    for (const o of this.account.openOrders()) {
      if (job.ids.has(o.orderId) && !this.ended.has(o.orderId)) open.add(o.orderId);
    }
    return open;
  }

  private spendCancel(): void {
    this.cancelAllFull = Math.max(this.cancelAllFull, this.timers.now()) + CANCEL_ALL_INTERVAL_MS;
  }

  /** Whether Cancel all keeps to its pace with one more cancel now. */
  private roomToCancel(): boolean {
    const ahead = this.cancelAllFull - this.timers.now();
    return ahead <= (CANCEL_ALL_BURST - 1) * CANCEL_ALL_INTERVAL_MS;
  }

  /** Send the queued cancels there is room for; an order no longer open needs none. */
  private cancelAllTurn(): void {
    this.cancelAllTimer = null;
    const job = this.cancelAllJob;
    if (job?.phase !== 'running') return;
    const open = this.stillOpen(job);
    for (const id of job.todo) {
      if (open.has(id) && !this.pending('cancelOrder', id)) {
        if (!this.roomToCancel() || this.cancel(id) === null) break;
        this.spendCancel();
      }
      job.todo.delete(id);
    }
    if (job.todo.size === 0 && !this.cancelsPending(open)) {
      job.phase = 'done';
      this.keepCancelAll();
      this.changed();
      return;
    }
    this.cancelAllTimer = this.timers.setTimeout(() => {
      this.cancelAllTurn();
    }, CANCEL_ALL_TURN_MS);
  }

  private cancelsPending(ids: ReadonlySet<bigint>): boolean {
    for (const r of this.requests.values()) {
      if (r.state !== 'pending') continue;
      if (r.kind === 'cancelOrder' && ids.has(r.orderId)) return true;
      if (r.kind === 'massCancel') for (const id of r.covers ?? []) if (ids.has(id)) return true;
    }
    return false;
  }

  /** The session closed or the run ended: what is queued is never sent. */
  private stopCancelAll(): void {
    const job = this.cancelAllJob;
    if (job?.phase !== 'running') return;
    if (this.canCancel() && this.account.currentSession() === job.session) return;
    this.timers.clearTimeout(this.cancelAllTimer);
    job.todo.clear();
    job.phase = 'stopped';
    job.why = this.account.runEnded() ? 'run' : 'session';
    this.keepCancelAll();
  }

  /** The result goes by itself once none of its orders is open. */
  private keepCancelAll(): void {
    this.cancelAllTimer = this.timers.setTimeout(() => {
      if (this.cancelAllProgress()?.open !== 0) {
        this.keepCancelAll();
        return;
      }
      this.dropCancelAll();
      this.changed();
    }, CANCEL_ALL_KEPT_MS);
  }

  private dropCancelAll(): void {
    this.timers.clearTimeout(this.cancelAllTimer);
    this.cancelAllTimer = null;
    this.cancelAllJob = null;
  }

  /**
   * The gateway's rate limit refused a cancel of a Cancel all (other
   * programs use the account's allowance too): back in the queue, which
   * starts again from its slow pace. True when it took it.
   */
  private cancelAgain(reqRef: bigint): boolean {
    const r = this.requests.get(reqRef.toString());
    const job = this.cancelAllJob;
    if (r === undefined || job?.phase !== 'running' || r.state !== 'pending') return false;
    const ids = r.kind === 'massCancel' ? [...(r.covers ?? [])] : [r.orderId];
    if (r.kind !== 'massCancel' && r.kind !== 'cancelOrder') return false;
    if (!ids.every((id) => job.ids.has(id))) return false;
    for (const id of ids) job.todo.add(id);
    this.cancelAllFull = this.timers.now() + CANCEL_ALL_BURST * CANCEL_ALL_INTERVAL_MS;
    this.answer(reqRef, r.session, 'rejected', 'RateLimited');
    return true;
  }

  cancelTriggerPending(clOrdId: bigint): boolean {
    for (const r of this.requests.values()) {
      if (r.kind === 'cancelTrigger' && r.state === 'pending' && r.clOrdId === clOrdId) return true;
    }
    return false;
  }

  /** Cancel an open trigger of this session by its client id; one pending cancel per trigger. */
  cancelTrigger(clOrdId: bigint): string | null {
    if (this.account.sessionState() !== 'open' || this.account.runEnded()) return null;
    if (this.cancelTriggerPending(clOrdId)) return null;
    const reqId = this.req();
    if (!this.send({ type: 'cancelTrigger', reqId, clOrdId: clOrdId.toString() })) return null;
    this.track({
      kind: 'cancelTrigger',
      reqId,
      orderId: 0n,
      clOrdId,
      state: 'pending',
      reason: null,
      session: this.account.currentSession(),
      sentAt: this.timers.now(),
      detail: null,
    });
    return reqId;
  }

  /**
   * ADR 0028: how the account holds derivatives. The venue refuses it while
   * the account has a derivative position, order or trigger; the request
   * says why. One at a time; needs an order session.
   */
  setPositionMode(mode: PositionMode): string | null {
    if (this.account.sessionState() !== 'open' || this.account.runEnded()) return null;
    if (this.pending('setPositionMode')) return null;
    const reqId = this.req();
    if (!this.send({ type: 'setPositionMode', reqId, mode })) return null;
    this.track({
      kind: 'setPositionMode',
      reqId,
      orderId: 0n,
      clOrdId: 0n,
      state: 'pending',
      reason: null,
      session: this.account.currentSession(),
      sentAt: this.timers.now(),
      detail: null,
    });
    return reqId;
  }

  private canPlaceTrigger(): boolean {
    return (
      this.account.sessionState() === 'open' &&
      !this.account.runEnded() &&
      !this.pending('placeTrigger')
    );
  }

  private sendTrigger(t: TriggerTicket, oco: bigint): string | null {
    const clOrdId = this.nextClOrd;
    const reqId = this.req();
    const market = t.ordType === 'market';
    const sent = this.send({
      type: 'placeTrigger',
      reqId,
      clOrdId: clOrdId.toString(),
      instrument: t.instrument,
      side: t.side,
      qty: t.qty.toString(),
      source: t.source,
      op: t.op,
      level: t.level.toString(),
      ordType: t.ordType,
      price: market ? '0' : t.price.toString(),
      tif: market ? '' : t.tif,
      reduceOnly: t.reduceOnly,
      oco: oco.toString(),
      ...(t.positionSide === undefined ? {} : { positionSide: t.positionSide }),
    });
    if (!sent) return null;
    this.nextClOrd += 1n;
    this.account.rememberTrigger(this.account.currentSession() ?? 0, clOrdId, shapeOf(t, oco));
    this.track({
      kind: 'placeTrigger',
      reqId,
      orderId: 0n,
      clOrdId,
      state: 'pending',
      reason: null,
      session: this.account.currentSession(),
      sentAt: this.timers.now(),
      detail: null,
    });
    return reqId;
  }

  // ----- internals -----

  /**
   * A leg of a pair placed again whose other leg was refused: cancelled, so
   * no lone leg rests (a closed session's legs went with it).
   */
  private cancelStrays(): void {
    for (const leg of this.account.takeStrayLegs()) {
      if (leg.session === this.account.currentSession()) this.cancelTrigger(leg.clOrdId);
    }
  }

  private track(r: RequestEntry): void {
    this.sentRequests += 1;
    // A later action: the last Cancel all has been told.
    if (this.cancelAllJob !== null && this.cancelAllJob.phase !== 'running') this.dropCancelAll();
    this.requests.set(r.reqId, r);
    if (this.requests.size > REQUESTS_KEPT) {
      for (const [k, v] of this.requests) {
        if (v.state !== 'pending') {
          this.requests.delete(k);
          break;
        }
      }
    }
    this.changed();
  }

  /** Pending requests of `session` (every one when `null`) become unconfirmed (P1). */
  private unconfirm(session: number | null): void {
    for (const [k, r] of this.requests) {
      if (r.state === 'pending' && (session === null || r.session === session)) {
        this.requests.set(k, { ...r, state: 'unconfirmed' });
      }
    }
  }

  /**
   * An answer for `reqRef` on `reqSession` (the request's own session, 13.6.4):
   * resolves a pending or an unconfirmed request, live or replayed (P2).
   * Returns the request it answered.
   */
  private answer(
    reqRef: bigint,
    reqSession: number | null,
    state: RequestState,
    reason: string | null,
    orderId?: bigint,
  ): RequestEntry | undefined {
    const key = reqRef.toString();
    const r = this.requests.get(key);
    if (r === undefined) return undefined;
    if (reqSession !== null && reqSession !== r.session) return undefined;
    if (r.state !== 'pending' && r.state !== 'unconfirmed' && r.state !== 'ended') return undefined;
    // A cancel whose order ended keeps `ended` and its reason; the rejection
    // is attached as detail.
    const next =
      r.state === 'ended'
        ? { ...r, detail: reason }
        : { ...r, state, reason, ...(orderId === undefined ? {} : { orderId }) };
    this.requests.set(key, next);
    this.changed();
    return next;
  }

  private req(): string {
    const r = this.nextReq;
    this.nextReq = r >= REQ_MAX ? 1n : r + 1n;
    return r.toString();
  }

  private send(m: OrderRequest): boolean {
    return this.connection.sendText(encodeOrder(m));
  }

  /**
   * A position moved by fills, or an order ended (QA N59), whose reports
   * this page did not get while its order session
   * is open: a REST order's, or another session's (QA N57). They are in the
   * account's store: asked for a moment later, one request at a time, so a
   * bot's orders come together. The lists stay as they are meanwhile.
   */
  private catchUp(): void {
    const due = () =>
      (this.account.fillsUnseen() || this.account.endsUnseen()) &&
      this.account.sessionState() === 'open' &&
      !this.account.isReplaying() &&
      this.account.recoveryFault() === null &&
      !this.catching;
    if (this.catchTimer !== null || !due()) return;
    this.catchTimer = this.timers.setTimeout(() => {
      this.catchTimer = null;
      if (!due()) return;
      this.catching = true;
      this.requestReplay(this.account.replayFrom());
    }, CATCH_UP_MS);
  }

  private requestReplay(from: bigint): void {
    if (!this.catching) this.account.setReplaying(true);
    const reqId = this.req();
    this.replayReq = reqId;
    this.send({ type: 'reportReplayRequest', reqId, from: from.toString() });
  }

  private received(m: ServerMessage): void {
    if (m.type === 'runEnded') {
      // No order can be sent in this run. The connection is kept and
      // reconnects to the next run when the server goes; its welcome
      // (another `runId`) resets the account.
      this.runOver();
      return;
    }
    if (m.type === 'subscribed') {
      this.connection.clearFault();
      return;
    }
    if (m.type === 'runStatus') {
      this.streamLive = m.phase === 'live' && !m.sealed;
      if (this.streamLive) this.resume();
      return;
    }
    if (m.type === 'error') {
      if (m.id !== null && m.id === this.openRequest) this.logonFailed(m.reason);
      // The hub was busy (QA N68): the account view is asked for again.
      if (m.id !== null && m.id === this.accountRequest) {
        if (autoRetried(m.reason)) this.retryAccount(this.accountWait);
        else this.clearAccountTimer();
      }
      // A trigger placement the gateway refused never reaches the venue.
      const r = m.id === null ? undefined : this.requests.get(String(m.id));
      if (r !== undefined && r.kind === 'placeTrigger' && r.state === 'pending') {
        this.requests.set(r.reqId, { ...r, state: 'rejected', reason: m.reason });
        if (r.session !== null) this.account.placeFailed(r.session, r.clOrdId, m.reason);
        this.legRefused(r.clOrdId, m.reason);
        this.cancelStrays();
      }
      // The run is sealing or sealed (gateway.md 13.8.2), on any request.
      if (isSealRefusal(m.reason)) this.runOver();
      this.changed();
      return;
    }
    if (m.type !== 'other') return;
    let order;
    try {
      order = decodeOrder(m.raw);
    } catch (e) {
      if (e instanceof OrderDecodeError) {
        this.connection.protocolFault(`undecodable ${m.name}: ${e.message}`);
        return;
      }
      throw e;
    }
    if (order === null) return;
    if (order.type === 'accountSnapshot') this.clearAccountTimer();
    // A cancel reject that answers a known cancel attaches to it instead of
    // being listed as a separate rejection (P5).
    if (order.type === 'cancelRejected') {
      const reason = typeof order.reason === 'string' ? order.reason : order.reason.unknown;
      const r = this.answer(order.reqRef, order.reqSession, 'rejected', reason);
      if (r !== undefined && r.kind === 'cancelTrigger' && r.session !== null) {
        this.account.strayCancelRefused(r.session, r.clOrdId, reason);
      }
      if (r !== undefined) {
        this.account.consume(order.acctSeq);
        return;
      }
    }
    // Sent again in its turn: not a rejection to list, one per order.
    if (
      order.type === 'edgeReject' &&
      order.reason === 'RateLimited' &&
      this.cancelAgain(order.reqRef)
    ) {
      return;
    }
    // The venue closed the session, not the user: it goes on in the next run.
    // (A takeover drops it below; the user's own close is `closing` by now.)
    if (
      order.type === 'sessionClosed' &&
      !order.replayed &&
      order.session === this.account.currentSession()
    ) {
      this.noteOpenAtEnd();
    }
    this.account.apply(order);
    this.cancelStrays();
    this.catchUp();
    switch (order.type) {
      case 'sessionInfo':
        this.clearOpenTimer();
        // Opened (a refused first open is not one to offer as a reopen).
        this.opened = true;
        this.resumeSession = null;
        this.busyRetries = 0;
        this.openRequest = null;
        this.lastThrough = null;
        this.catching = false;
        // Recover what was missed while no session was open (S7).
        this.requestReplay(this.account.replayFrom());
        break;
      case 'replayComplete':
        // One answer holds at most 1,000 reports: continue until `latest`,
        // but never repeat a request that did not advance (O8).
        if (order.through < order.latest) {
          if (this.lastThrough !== null && order.through <= this.lastThrough) {
            this.account.recoveryFailed(
              `recovery stopped at ${order.through.toString()} of ${order.latest.toString()}`,
            );
          } else {
            this.lastThrough = order.through;
            this.requestReplay(order.through + 1n);
          }
        } else {
          this.lastThrough = null;
          this.catching = false;
          this.account.setReplaying(false);
        }
        break;
      case 'orderAccepted':
      case 'orderReplaced': {
        // The order id, so the ticket can follow its fills.
        const r = this.answer(order.reqRef, order.reqSession, 'accepted', null, order.orderId);
        const t = this.sentTypes.get(order.reqRef.toString());
        if (r !== undefined && t !== undefined) {
          this.sentTypes.delete(order.reqRef.toString());
          this.account.noteOrdType(order.orderId, t);
        }
        break;
      }
      case 'orderRejected':
      case 'replaceRejected': {
        // With the sub-reason text, as Account events show it.
        this.answer(
          order.reqRef,
          order.reqSession,
          'rejected',
          withText(
            order.reason,
            order.type === 'orderRejected' ? order.text : bookReason(order.reason, order.subCode),
          ),
        );
        break;
      }
      case 'orderDone': {
        // A cancel is answered by its order's done report: accepted when the
        // order was cancelled as requested, `ended` when it ended for another
        // reason (a fill, a liquidation...) (P5).
        const why =
          order.cancelReason === null
            ? 'filled'
            : typeof order.cancelReason === 'string'
              ? order.cancelReason
              : order.cancelReason.unknown;
        this.ended.add(order.orderId);
        if (this.cancelAllJob?.ids.has(order.orderId) === true) {
          this.cancelAllJob[why === 'filled' ? 'filled' : 'cancelled'].add(order.orderId);
        }
        if (this.ended.size > ENDED_KEPT) {
          const first = this.ended.values().next();
          if (first.done !== true) this.ended.delete(first.value);
        }
        if (!order.replayed) this.noteModifyEnd(order.orderId, order.instrument, why);
        this.changed();
        for (const [k, r] of this.requests) {
          if (
            r.kind === 'cancelOrder' &&
            (r.state === 'pending' || r.state === 'unconfirmed') &&
            r.orderId === order.orderId
          ) {
            this.requests.set(
              k,
              why === 'requested'
                ? { ...r, state: 'accepted' }
                : { ...r, state: 'ended', reason: why },
            );
            this.changed();
          }
        }
        break;
      }
      case 'edgeReject': {
        const reason = typeof order.reason === 'string' ? order.reason : order.reason.unknown;
        if (this.replayReq !== null && order.reqRef.toString() === this.replayReq) {
          // The recovery request was refused: recovery ends, visibly (P9).
          this.replayReq = null;
          this.account.recoveryFailed(`recovery refused: ${reason}`);
          break;
        }
        // An edge reject answers on the session it was sent on.
        const r = this.requests.get(order.reqRef.toString());
        this.answer(
          order.reqRef,
          r?.session ?? null,
          'rejected',
          withText(order.reason, order.text),
        );
        if (r?.kind === 'placeTrigger') this.legRefused(r.clOrdId, reason);
        break;
      }
      case 'triggerAccepted':
        this.answer(order.reqRef, order.reqSession, 'accepted', null);
        // A placed leg is no longer refusable as a placement: a later
        // rejection of it is a refused cancel. Its partner keeps its entry,
        // so a refused partner still cancels this leg.
        if (!order.replayed) {
          this.partners.delete(order.clOrdId);
          if (this.lone?.clOrdId === order.clOrdId) this.lone = null;
          this.moveAccepted(order.clOrdId);
        }
        break;
      case 'triggerRejected': {
        const reason = typeof order.reason === 'string' ? order.reason : order.reason.unknown;
        this.answer(order.reqRef, order.reqSession, 'rejected', reason);
        if (!order.replayed) this.legRefused(order.clOrdId, reason);
        break;
      }
      case 'massCancelReport':
      case 'positionModeChanged':
        this.answer(order.reqRef, order.reqSession, 'accepted', null);
        break;
      case 'positionModeRejected':
      case 'massCancelRejected': {
        const reason = typeof order.reason === 'string' ? order.reason : order.reason.unknown;
        this.answer(order.reqRef, order.reqSession, 'rejected', reason);
        break;
      }
      case 'triggerCancelled':
        // A requested cancel answers its request; others carry no `reqRef`.
        if (order.reqRef !== 0n) this.answer(order.reqRef, order.reqSession, 'accepted', null);
        break;
      case 'sessionClosed':
        // The session ended: its pending requests are unconfirmed (P1).
        if (!order.replayed) {
          this.unconfirm(order.session);
          this.move = null;
        }
        if (!order.replayed && order.closeReason === 'takenOver') this.wasTakenOver();
        this.changed();
        break;
      default:
        break;
    }
  }

  /**
   * Another tab or device took the session over: nothing here opens it again
   * by itself (no resume at the next run, no automatic retry, no pending
   * open), so the two tabs do not take it from each other in turn.
   */
  private wasTakenOver(): void {
    this.takenOverFlag = true;
    this.resumeSession = null;
    this.openOnWelcome = null;
    this.openTakeover = false;
    this.autoRetry = false;
    this.clearBusyTimer();
  }

  private changes = 0;

  /** Changes so far (for `useSyncExternalStore`). */
  /** How many requests this client has sent (it only grows). */
  requestsSent(): number {
    return this.sentRequests;
  }

  version(): number {
    return this.changes;
  }

  private changed(): void {
    this.stopCancelAll();
    this.changes += 1;
    tell(this.listeners);
  }
}
