// The account store (gateway.md 13.8.4; plan XM4-19). Plain TypeScript, no
// React and no DOM; keyed notifications like the market store.
//
// **Two sources, two roles** (the !103 review, O2):
// - the account view (its snapshot and its updates, each with the commit
//   `seq` it is current to) is the state of open orders, positions, the
//   collateral and the liquidation status. Within the view an update older
//   than the last one applied to the same order, position or status is
//   ignored;
// - reports (live or replayed, each with its `acctSeq`) feed the event
//   lists only: fills, rejections, ADL closes. A replayed report never
//   overwrites the view.

import type { Lots, PositionLots, Quanta, Ticks } from '../units';
import { tell, type Listener } from './listeners';
import { fillsByLeg, ledgerStats } from './pnl';
import type { Economics, InstrumentId, Unknown } from '../wire/messages';
import { bookReason } from '../wire/orders';
import type {
  Cod,
  CollateralView,
  LiquidationState,
  OpenOrder,
  OrderMessage,
  OrderSide,
  OrdType,
  Outcome,
  PositionMode,
  PositionSide,
  PositionView,
  Reasoned,
  SettledRow,
  TriggerRow,
} from '../wire/orders';

export type SessionState = 'none' | 'opening' | 'open' | 'closing' | 'closed';

/** A rejection to show, with the core's or the edge's S1 reason. */
export interface Rejection {
  readonly kind: 'order' | 'replace' | 'cancel' | 'edge' | 'session';
  readonly reason: Reasoned;
  readonly text: string;
  readonly clOrdId: bigint;
  readonly orderId: bigint;
  /** The order's instrument; absent for an edge reject, which names none. */
  readonly instrument?: InstrumentId | undefined;
  /** Simulated time of the report; `null` for an edge reject. */
  readonly t: bigint | null;
  /** Recovered after a reconnect, not new. */
  readonly replayed: boolean;
}

/** An instrument's legs on a hedged account. */
type Legs = Readonly<Partial<Record<PositionSide, Held<PositionView>>>>;

export interface FillEvent {
  readonly acctSeq: bigint;
  /** The leg its order named, on a hedged account. */
  readonly positionSide?: PositionSide;
  /** The input that made it: an order's fills share one, and so do the positions they move. */
  readonly seq?: bigint;
  readonly t: bigint;
  readonly orderId: bigint;
  readonly instrument: InstrumentId;
  readonly side: OrderSide | Unknown;
  readonly price: Ticks;
  readonly qty: Lots;
  readonly replayed: boolean;
  /** The trade, and whether this side was maker or taker (from the fill report). */
  readonly tradeId?: bigint;
  readonly liquidity?: string;
  /** This side's fee in quanta as the ledger charged it (XM8-14), when the server sends it. */
  readonly fee?: Quanta;
  /** The order was the venue's (session 0): a liquidation of this account sent it (QA N162). */
  readonly liquidation?: true;
}

export interface AdlView {
  readonly acctSeq: bigint;
  readonly t: bigint;
  readonly instrument: InstrumentId;
  readonly side: OrderSide | Unknown;
  readonly lots: Lots;
  readonly position: bigint;
  readonly cash: Quanta;
  readonly atMark: boolean;
  /** The leg it closed, on a hedged account, whose `position` is the net. */
  readonly positionSide?: PositionSide;
  readonly replayed: boolean;
}

export interface LiquidationView {
  readonly state: LiquidationState | Unknown;
  readonly outcome: Outcome | Unknown;
  readonly t: bigint;
  readonly seq: bigint;
}

/** An order as this client sent it (the reports do not carry these). */
export interface SentOrder {
  readonly ordType: OrdType;
  /** The limit in ticks (0 for a market order). */
  readonly price: Ticks;
  readonly qty: Lots;
  readonly tif: string;
  /** Sent by a position's Close (a flatten). */
  readonly close: boolean;
  /** When it was sent, wall clock ms (the reports give the sim time of events only). */
  readonly sentWall?: number | undefined;
}

/** An order that ended (filled, cancelled or rejected): the Order history tab. */
export interface HistoryEntry {
  readonly acctSeq: bigint;
  readonly t: bigint;
  readonly orderId: bigint;
  readonly clOrdId: bigint;
  /** The session that client id belongs to: client ids restart in every session. */
  readonly session?: number;
  readonly instrument: InstrumentId;
  readonly side: OrderSide | Unknown;
  readonly positionSide?: PositionSide;
  /**
   * The limit from its accepted or replaced report, when this client saw
   * one. For a market order it is the server's protection limit, not a price.
   */
  readonly price: Ticks | null;
  /** Limit or market, when this client sent it (the reports do not carry the type). */
  readonly ordType: OrdType | null;
  readonly cumQty: Lots;
  /**
   * The quantity this client sent the order with (by its ClOrdId): the
   * reports carry only the filled and the open quantity. `null` when it was
   * sent elsewhere (another tab, before a reload).
   */
  readonly orderQty: Lots | null;
  /** When this client sent the order, wall clock ms; `null` if not sent here. */
  readonly sentWall: number | null;
  /** `filled`, `cancelled`, `rejected`, or the wire's unknown value. */
  readonly status: string;
  /** The cancel reason or the rejection's S1 name, when there is one. */
  readonly reason: string | null;
  readonly replayed: boolean;
  /** As `FillEvent.liquidation`: the venue's order, not one of the owner's. */
  readonly liquidation?: true;
}

/** A trigger report as the open triggers panel shows it (XM8-15b). */
export interface TriggerNote {
  readonly acctSeq: bigint;
  readonly t: bigint;
  /** `null` for a rejected placement, which got no trigger id. */
  readonly triggerId: bigint | null;
  /** The trigger's client id when the report names it (a placement, a rejection, a fire). */
  readonly clOrdId: bigint | null;
  /** The session that client id belongs to: client ids restart in every session. */
  readonly session: number;
  readonly what: 'accepted' | 'rejected' | 'fired' | 'cancelled' | 'deferred';
  readonly reason: string | null;
  readonly replayed: boolean;
  /** The trigger as this client last knew it, to name it; `null` when never seen. */
  readonly row: TriggerShape | null;
  /** A fire's child quantity, when the report carries it. */
  readonly firedQty?: Lots;
}

/**
 * What a trigger is by its side and its level: a sell at or below (a buy at
 * or above) is a stop, the other way a take profit; `null` for one this
 * build does not know.
 */
export function triggerKind(t: Pick<TriggerRow, 'side' | 'op'>): 'stop' | 'takeProfit' | null {
  if (typeof t.side !== 'string' || typeof t.op !== 'string') return null;
  return (t.side === 'sell') === (t.op === 'atOrBelow') ? 'stop' : 'takeProfit';
}

/** What names a trigger and places it again: a row without its ids (`oco` is its pair's group). */
export type TriggerShape = Omit<TriggerRow, 'triggerId' | 'clOrdId' | 'session'>;

/**
 * A trigger of one of this tab's order sessions that the venue cancelled
 * when the session closed (XM8-15b). Another session's lost triggers are
 * that session's to place again: they show in the events only.
 */
export interface LostTrigger {
  readonly triggerId: bigint;
  readonly acctSeq: bigint;
  readonly row: TriggerShape;
  /** The session that placed it: an OCO group number is per session. */
  readonly session: number;
  /**
   * `false` when only a snapshot showed it gone (cancelled, or fired, while
   * the account view was down): listed, not offered to place again.
   */
  readonly sure: boolean;
  /** Placed again and waiting for the venue's answer. */
  readonly sending: boolean;
  /** Why the last attempt to place it again failed, in the venue's words. */
  readonly failed: string | null;
  /**
   * Sent again on a session that closed before the answer: held out of
   * Re-place until the replay says whether the venue took it.
   */
  readonly unsettled: boolean;
}

/** A lost trigger sent again, until the venue answers (by `session:clOrdId`). */
interface Again {
  readonly lostId: bigint;
  /** The other leg's key when sent as an OCO pair. */
  readonly sibling: string | null;
  readonly session: number;
  readonly clOrdId: bigint;
  /** `cancelling`: accepted, but its pair's other leg was refused; its cancel is out. */
  state: 'sending' | 'accepted' | 'rejected' | 'cancelling';
  /** The new trigger's id once accepted. */
  triggerId: bigint | null;
  /** Its session closed before the answer: the replay settles it. */
  closed: boolean;
}

/**
 * A lost trigger's state in plain words (`failed`): texts starting with
 * "Held" or "Not placed" are this client's own and shown as they are.
 */
const PAIR_BROKEN = 'Not placed: its paired leg was refused';
const PAIR_CANCELLING = 'Held: cancelling it at the venue, as its paired leg was refused';
const PAIR_FIRED = 'Not placed again: its paired leg fired';
const CLOSED_UNANSWERED = 'Held: the order session closed before an answer; waiting for the replay';

/** A known trigger: its shape and the session that placed it. */
interface Known {
  readonly shape: TriggerShape;
  readonly session: number;
}

/** Events kept for the UI, per list. */
export const KEPT = 50;
/**
 * ADL closes kept: one pass can close a large account against many others, a
 * report each, and the notice adds them all up.
 */
export const ADL_KEPT = 500;
/** Settlements kept, as many as the server's snapshot carries (gateway.md 13.8.4). */
export const SETTLED_KEPT = 64;
/** `acctSeq`s remembered above the floor before the floor is raised. */
export const SEEN_KEPT = 10_000;
/** How many more it takes before they are cut back to `SEEN_KEPT`: the cut sorts them all. */
export const SEEN_SLACK = 1_000;
/** Orders remembered as gone (their terminal `seq`), bounded. */
export const GONE_KEPT = 10_000;
/** Fills kept for positions' averages, every instrument together. */
export const LEDGER_KEPT = 100_000;
/** Points kept for the equity curve: the snapshot's history (XM8-16), then each collateral view. */
export const EQUITY_KEPT = 2_000;

/** The owner session of the venue's own orders, a liquidation's (gateway.md 12). */
const VENUE_SESSION = 0;

const TERMINAL = new Set(['filled', 'cancelled', 'rejected']);

/** A wire enum value as text, an unknown one by its number. */
const label = (v: string | Unknown): string => (typeof v === 'string' ? v : `unknown ${v.unknown}`);

/** Set `k` in a map kept to `GONE_KEPT` entries, the oldest dropped first. */
function remember<K, V>(m: Map<K, V>, k: K, v: V): void {
  m.delete(k);
  m.set(k, v);
  if (m.size > GONE_KEPT) {
    const oldest = m.keys().next().value;
    if (oldest !== undefined) m.delete(oldest);
  }
}

interface Held<T> {
  readonly value: T;
  readonly seq: bigint;
}

export class AccountStore {
  private session: SessionState = 'none';
  private sessionId: number | null = null;
  private sessionError: string | null = null;
  /** The simulated time the current session opened at, from `simClock`. */
  private sessionAt: bigint | null = null;
  /**
   * The market's simulated clock: `sessionInfo` carries no time, so the
   * session's row in Account events takes the clock's reading at the open.
   */
  private simClock: () => bigint | null = () => null;
  private cashDecimals: number | null = null;
  private runEconomics: Economics | null = null;
  private readonly orders = new Map<bigint, Held<OpenOrder>>();
  /** Open triggers of the account's sessions, by trigger id (XM8-15b). */
  private readonly triggers = new Map<bigint, Held<TriggerRow>>();
  /** Triggers that left the view, with the `seq` they left at. */
  private readonly goneTriggers = new Map<bigint, bigint>();
  private readonly triggerNotes: TriggerNote[] = [];
  /** Every trigger this client has seen, by trigger id and by client id, bounded. */
  private readonly knownById = new Map<bigint, Known>();
  /** By `session:clOrdId`: client ids restart in every session. */
  private readonly knownByClOrd = new Map<string, Known>();
  /** The order sessions this tab opened (their `sessionInfo`), this run. */
  private readonly ownSessions = new Set<number>();
  /** Placements again, by `session:clOrdId`, until settled (accepted with its pair, or refused). */
  private readonly replacing = new Map<string, Again>();
  /** Accepted legs of a pair whose other leg was refused: to cancel (`takeStrayLegs`). */
  private stray: { session: number; clOrdId: bigint }[] = [];
  /** Triggers cancelled by a session close, until placed again or dismissed. */
  private lost: LostTrigger[] = [];
  /** Orders that left the view, with the `seq` they left at. */
  private readonly gone = new Map<bigint, bigint>();
  /** The last snapshot's `seq`: no view update older than it applies (P7). */
  private snapshotSeq = -1n;
  /** The net position per instrument, also on a hedged account. */
  private readonly positions = new Map<InstrumentId, Held<PositionView>>();
  /** A hedged account's legs (ADR 0028): they add up to the net position. */
  private readonly legs = new Map<InstrumentId, Legs>();
  private mode: PositionMode = 'oneWay';
  /** The `seq` the mode was told at: a replayed change older than the snapshot does not apply. */
  private modeSeq = -1n;
  private collateral: CollateralView | null = null;
  private awaiting = false;
  private equity: { t: bigint; equity: CollateralView['equity'] }[] = [];
  private liquidation: LiquidationView | null = null;
  /** The `seq` of the first report of the liquidation in progress. */
  private liquidationFrom: bigint | null = null;
  private readonly adl: AdlView[] = [];
  /** Positions closed by an expiry, newest first (XM8-18). */
  private readonly settled: SettledRow[] = [];
  private readonly fills: FillEvent[] = [];
  /** Every fill of this run per instrument, by `acctSeq` (positions' average price and PnL, XM8-02). */
  private readonly ledger = new Map<InstrumentId, FillEvent[]>();
  private ledgerSize = 0;
  private loaded = false;
  /**
   * A position moved with no fill of this page to explain it (QA 41): an
   * order filled by REST, or while no order session of this page was open,
   * and its fill, a report, reached no session here. The ledger misses it
   * until a session opens and its replay ends.
   */
  private unseen = false;
  /** Ends (`o` or `t` and the id) a report told, bounded, and those only the account view did. */
  private readonly reported = new Set<string>();
  private readonly unreported = new Set<string>();
  /** The ledger's lots per instrument at its last position update (QA 41). */
  private readonly ledgerAt = new Map<InstrumentId, bigint>();
  private readonly rejections: Rejection[] = [];
  private readonly history: HistoryEntry[] = [];
  /** How many rejections and ended orders this run had (the lists keep the newest `KEPT`). */
  private rejectionsSeen = 0;
  private historySeen = 0;
  /** Limits of orders seen accepted or replaced, for the history (bounded by `GONE_KEPT`). */
  private readonly limits = new Map<bigint, Ticks>();
  /**
   * An order's whole quantity after its last replace this client saw (the
   * quantity filled then plus the new open quantity), by order id (bounded
   * by `GONE_KEPT`): what its fills are measured against, not the first one.
   */
  private readonly replacedQty = new Map<bigint, Lots>();
  /** What this client sent, by ClOrdId (a reject has no order id). */
  /** By `session:clOrdId`: each session numbers its ClOrdIds from 1. */
  private readonly sent = new Map<string, SentOrder>();
  private readonly ordTypes = new Map<bigint, OrdType>();
  /** The cancel on disconnect of the current or the last session (kept after it closes). */
  private cod: Cod | Unknown | null = null;
  /** Every `acctSeq` up to here is applied or gone (S7). */
  private floor = 0n;
  /** Applied `acctSeq`s above the floor, bounded by `SEEN_KEPT` and `SEEN_SLACK`. */
  private readonly seen = new Set<bigint>();
  private replaying = false;
  private gap: bigint | null = null;
  private fault: string | null = null;
  private ended = false;
  private readonly listeners = new Map<string, Set<Listener>>();
  private readonly versions = new Map<string, number>();

  subscribe(key: string, listener: Listener): () => void {
    let set = this.listeners.get(key);
    if (!set) {
      set = new Set();
      this.listeners.set(key, set);
    }
    set.add(listener);
    return () => set.delete(listener);
  }

  version(key: string): number {
    return this.versions.get(key) ?? 0;
  }

  private notify(key: string): void {
    this.versions.set(key, this.version(key) + 1);
    tell(this.listeners.get(key) ?? []);
  }

  private notifyAll(): void {
    for (const k of [
      'session',
      'orders',
      'triggers',
      'positions',
      'collateral',
      'liquidation',
      'events',
    ]) {
      this.notify(k);
    }
  }

  // ----- reads -----

  sessionState(): SessionState {
    return this.session;
  }

  currentSession(): number | null {
    return this.sessionId;
  }

  /**
   * The simulated time the current session opened at, or `null` with no
   * session. Opened before the market stream had a time, it is the one at
   * the first message after it (QA N124: not when a view first asks).
   */
  sessionOpenedAt(): bigint | null {
    if (this.sessionId === null) return null;
    return this.sessionAt;
  }

  /** Where the session's open time is read (the market store's simulated time). */
  setSimClock(clock: () => bigint | null): void {
    this.simClock = clock;
  }

  /** The cancel on disconnect of the current session, or of the last one once it closed. */
  sessionCod(): Cod | Unknown | null {
    return this.cod;
  }

  /** The account view's snapshot arrived (the starting checklist). */
  hasSnapshot(): boolean {
    return this.snapshotSeq >= 0n;
  }

  /** Instruments with fills in this run's ledger. */
  ledgerInstruments(): readonly InstrumentId[] {
    return [...this.ledger.keys()];
  }

  /** Fills in this run's ledger, every instrument together. */
  /**
   * Whether this run's account history (the replay after a session opens)
   * has been received. Until then an empty ledger is unknown, not zero.
   */
  historyLoaded(): boolean {
    return this.loaded;
  }

  ledgerCount(): number {
    return this.ledgerSize;
  }

  /**
   * A position moved with no fill of this page to explain it (QA 41): its
   * fills are not in the ledger, so the run's fills seen here do not add
   * up to the run. Cleared when a session's replay ends.
   */
  fillsUnseen(): boolean {
    return this.unseen;
  }

  /** Orders or triggers left the account view, and no report of this page says how they ended (QA N59). */
  endsUnseen(): boolean {
    return this.unreported.size > 0;
  }

  /** As `missesReports`, for the lists of orders and (`triggers`) account events: an end with no fill counts too. */
  missesEnds(triggers: boolean): boolean {
    if (this.session === 'open' && this.fault === null) return false;
    if (this.unseen) return true;
    for (const key of this.unreported) if (triggers || key.startsWith('o')) return true;
    return false;
  }

  /** An order (`o`) or a trigger (`t`) left the account view: its report came, or is missed. */
  private leftView(key: string): void {
    if (this.reported.has(key) || this.unreported.has(key)) return;
    this.unreported.add(key);
    if (this.session !== 'open') this.notify('session');
  }

  /** The report of an order's or a trigger's end is here. */
  private endReported(key: string): void {
    this.unreported.delete(key);
    this.reported.add(key);
    if (this.reported.size > GONE_KEPT) {
      const oldest = this.reported.values().next();
      if (oldest.done !== true) this.reported.delete(oldest.value);
    }
  }

  /**
   * Reports this page misses and will not load by itself (QA N57): with an
   * order session open the client asks for them (`OrdersClient.catchUp`),
   * unless recovery failed.
   */
  missesReports(): boolean {
    return this.unseen && (this.session !== 'open' || this.fault !== null);
  }

  /** Orders that ended, newest first (at most `KEPT`). */
  orderHistory(): readonly HistoryEntry[] {
    return this.history;
  }

  sessionRefusal(): string | null {
    return this.sessionError;
  }

  /** The run's cash decimals (13.4), once a welcome or `sessionInfo` gave them. */
  decimals(): number | null {
    return this.cashDecimals;
  }

  /** Open orders of the account, every session's (cancel by `OrderId`, S5). */
  openOrders(): readonly OpenOrder[] {
    return [...this.orders.values()]
      .map((h) => h.value)
      .sort((a, b) => (a.orderId < b.orderId ? -1 : 1));
  }

  /** Open triggers of the account's sessions, by trigger id (XM8-15b). */
  openTriggers(): readonly TriggerRow[] {
    return [...this.triggers.values()]
      .map((h) => h.value)
      .sort((a, b) => (a.triggerId < b.triggerId ? -1 : 1));
  }

  /**
   * Triggers the venue cancelled when their order session closed, oldest
   * first, until placed again or dismissed (`dismissLost`).
   */
  lostTriggers(): readonly LostTrigger[] {
    return this.lost;
  }

  /** Forget the lost triggers with these ids (dismissed). */
  dismissLost(ids: readonly bigint[]): void {
    const drop = new Set(ids);
    this.lost = this.lost.filter((l) => !drop.has(l.triggerId));
    this.forgetAgain(drop);
    this.notify('triggers');
  }

  /**
   * Lost triggers were sent again as one group: `legs` pairs each lost id
   * with its new client id on `session`. They leave the list when the venue
   * accepts the whole group; a refused leg stays with the reason, and an
   * accepted sibling of it is cancelled (`takeStrayLegs`) so the pair is
   * offered again whole.
   */
  placedAgain(session: number, legs: readonly { lostId: bigint; clOrdId: bigint }[]): void {
    this.forgetAgain(new Set(legs.map((l) => l.lostId)));
    const keys = legs.map((l) => `${String(session)}:${l.clOrdId.toString()}`);
    legs.forEach((l, n) => {
      const sibling = legs.length === 2 ? (keys[1 - n] ?? null) : null;
      this.replacing.set(keys[n] ?? '', {
        lostId: l.lostId,
        sibling,
        session,
        clOrdId: l.clOrdId,
        state: 'sending',
        triggerId: null,
        closed: false,
      });
      this.markLost(l.lostId, { sending: true, failed: null, unsettled: false });
    });
  }

  /** The accepted legs to cancel because their pair's other leg was refused. */
  takeStrayLegs(): { session: number; clOrdId: bigint }[] {
    const out = this.stray;
    this.stray = [];
    return out;
  }

  /**
   * A placement again that the gateway refused before the venue saw it (an
   * `error` naming its request): as a rejection.
   */
  placeFailed(session: number, clOrdId: bigint, reason: string): void {
    const key = `${String(session)}:${clOrdId.toString()}`;
    if (!this.replacing.has(key)) return;
    this.settle(key, 'rejected', null, reason);
    this.notify('triggers');
  }

  private forgetAgain(ids: ReadonlySet<bigint>): void {
    for (const [k, a] of this.replacing) {
      // A pair whose stray cancel is unconfirmed keeps its link.
      const sib = a.sibling === null ? undefined : this.replacing.get(a.sibling);
      if (a.state === 'cancelling' || sib?.state === 'cancelling') continue;
      if (ids.has(a.lostId)) this.replacing.delete(k);
    }
  }

  /**
   * One leg of a pair sent again was accepted and the other refused: the
   * accepted one is cancelled (`takeStrayLegs`), and both are held out of
   * Re-place until the venue reports it gone.
   */
  private breakPair(taken: Again, refused: Again): void {
    taken.state = 'cancelling';
    this.stray.push({ session: taken.session, clOrdId: taken.clOrdId });
    this.markLost(taken.lostId, { sending: false, failed: PAIR_CANCELLING, unsettled: true });
    this.markLost(refused.lostId, { sending: false, unsettled: true });
  }

  /** A trigger report for an accepted leg being cancelled (`breakPair`). */
  private strayEnded(triggerId: bigint, what: TriggerNote['what']): void {
    if (what !== 'cancelled' && what !== 'fired') return;
    for (const [k, a] of this.replacing) {
      if (a.state !== 'cancelling' || a.triggerId !== triggerId) continue;
      const sib = a.sibling === null ? undefined : this.replacing.get(a.sibling);
      this.replacing.delete(k);
      if (a.sibling !== null) this.replacing.delete(a.sibling);
      if (what === 'cancelled') {
        // Gone: the pair can be placed again whole.
        this.markLost(a.lostId, { failed: PAIR_BROKEN, unsettled: false });
        if (sib !== undefined) this.markLost(sib.lostId, { unsettled: false });
      } else {
        // It fired: it did its job, and its pair is not placed again.
        this.lost = this.lost.filter((l) => l.triggerId !== a.lostId);
        if (sib !== undefined) this.markLost(sib.lostId, { failed: PAIR_FIRED, unsettled: true });
      }
      return;
    }
  }

  /** The venue refused the cancel of a stray leg: it still rests. */
  strayCancelRefused(session: number, clOrdId: bigint, reason: string): void {
    const a = this.replacing.get(`${String(session)}:${clOrdId.toString()}`);
    if (a?.state !== 'cancelling') return;
    this.markLost(a.lostId, {
      failed: `Held: it still rests at the venue (its cancel was refused: ${reason}); cancel it in Open triggers`,
    });
  }

  /** The venue answered a placement again. */
  private settle(
    key: string,
    what: 'accepted' | 'rejected',
    triggerId: bigint | null,
    reason: string | null,
  ): void {
    const a = this.replacing.get(key);
    if (a === undefined) return;
    const sib = a.sibling === null ? undefined : this.replacing.get(a.sibling);
    if (what === 'accepted') {
      a.state = 'accepted';
      a.triggerId = triggerId;
      if (sib === undefined || sib.state === 'accepted') {
        // The whole group rests: it leaves the list.
        this.replacing.delete(key);
        if (a.sibling !== null) this.replacing.delete(a.sibling);
        const done = new Set([a.lostId, ...(sib === undefined ? [] : [sib.lostId])]);
        this.lost = this.lost.filter((l) => !done.has(l.triggerId));
      } else if (sib.state === 'rejected') {
        // Its other leg was refused: no lone leg rests.
        this.breakPair(a, sib);
      }
      return;
    }
    a.state = 'rejected';
    this.markLost(a.lostId, { sending: false, failed: reason ?? 'refused', unsettled: false });
    if (sib === undefined) return;
    if (sib.state === 'accepted') this.breakPair(sib, a);
  }

  /** A lost trigger could not be sent again: why, in plain words. */
  notPlacedAgain(lostId: bigint, why: string): void {
    this.markLost(lostId, { sending: false, failed: why });
  }

  private markLost(id: bigint, change: Partial<LostTrigger>): void {
    this.lost = this.lost.map((l) => (l.triggerId === id ? { ...l, ...change } : l));
    this.notify('triggers');
  }

  /** Remember a trigger this client sends, to name it in its reports. */
  rememberTrigger(session: number, clOrdId: bigint, row: TriggerShape): void {
    remember(this.knownByClOrd, `${String(session)}:${clOrdId.toString()}`, {
      shape: row,
      session,
    });
  }

  /** The latest trigger reports, newest first by `acctSeq`. */
  triggerEvents(): readonly TriggerNote[] {
    return this.triggerNotes;
  }

  positionList(): readonly PositionView[] {
    return [...this.positions.values()]
      .map((h) => h.value)
      .sort((a, b) => a.instrument - b.instrument);
  }

  /** What the account holds, as its rows show it: each leg of a hedged derivative, else the net position. */
  positionRows(): readonly PositionView[] {
    return this.positionList().flatMap((net) => {
      const legs = this.legs.get(net.instrument);
      if (legs === undefined) return [net];
      return [legs.long, legs.short].flatMap((h) => (h === undefined ? [] : [h.value]));
    });
  }

  /** ADR 0028: `hedge` when a derivative's order names its leg. */
  positionMode(): PositionMode {
    return this.mode;
  }

  /** The lots of a hedged account's leg, signed (the short one's negative); 0 when flat. */
  legLots(instrument: InstrumentId, leg: PositionSide): bigint {
    return this.legs.get(instrument)?.[leg]?.value.lots ?? 0n;
  }

  /** As `runFills`, those that moved `leg`. */
  legFills(instrument: InstrumentId, leg: PositionSide): readonly FillEvent[] {
    return fillsByLeg(this.runFills(instrument)).get(leg) ?? [];
  }

  /** The account view's position in `instrument`, in lots (0 when flat or unknown). */
  positionLots(instrument: InstrumentId): bigint {
    return this.positions.get(instrument)?.value.lots ?? 0n;
  }

  collateralView(): CollateralView | null {
    return this.collateral;
  }

  /** Equity by simulated time: the snapshot's curve (XM8-16), then each collateral view (bounded). */
  equityHistory(): readonly { readonly t: bigint; readonly equity: CollateralView['equity'] }[] {
    return this.equity;
  }

  liquidationView(): LiquidationView | null {
    return this.liquidation;
  }

  /**
   * The `seq` at which the liquidation in progress was first seen, `null`
   * with none: the same over all its passes, one at each mark.
   */
  liquidationSince(): bigint | null {
    return this.liquidationFrom;
  }

  adlCloses(): readonly AdlView[] {
    return this.adl;
  }

  /**
   * Positions closed by their instrument's expiry, newest first (XM8-18),
   * with those settled at the run change (`atRunStart`, ADR 0026).
   */
  settlements(): readonly SettledRow[] {
    return this.settled;
  }

  /** Keeps a settlement once (a reload's snapshot repeats the live ones). */
  private takeSettled(s: SettledRow): void {
    if (
      this.settled.some(
        (x) =>
          x.seq === s.seq &&
          x.instrument === s.instrument &&
          x.positionSide === s.positionSide &&
          x.atRunStart === s.atRunStart,
      )
    )
      return;
    this.settled.unshift(s);
    this.settled.sort((x, y) => (x.seq === y.seq ? 0 : x.seq > y.seq ? -1 : 1));
    if (this.settled.length > SETTLED_KEPT) this.settled.length = SETTLED_KEPT;
  }

  fillList(): readonly FillEvent[] {
    return this.fills;
  }

  /**
   * Every fill of this run on `instrument` the client saw, oldest first by
   * `acctSeq` (notified as `events`). Fills before a replay gap are missing.
   */
  runFills(instrument: InstrumentId): readonly FillEvent[] {
    return this.ledger.get(instrument) ?? [];
  }

  /** Fills dropped from the ledger past its bound: averages are then partial. */
  ledgerFull(): boolean {
    return this.ledgerSize >= LEDGER_KEPT;
  }

  rejectionList(): readonly Rejection[] {
    return this.rejections;
  }

  /** Rejections this run (the list keeps the newest `KEPT`). */
  rejectionCount(): number {
    return this.rejectionsSeen;
  }

  /** Ended orders this run (the history keeps the newest `KEPT`). */
  historyCount(): number {
    return this.historySeen;
  }

  /** Where a recovery request starts: the first `acctSeq` not applied (S7). */
  replayFrom(): bigint {
    let n = this.floor + 1n;
    while (this.seen.has(n)) n += 1n;
    return n;
  }

  /** A replay found reports already dropped from the store (S7 gap marker). */
  replayGap(): bigint | null {
    return this.gap;
  }

  isReplaying(): boolean {
    return this.replaying;
  }

  /** A recovery that could not progress (O8 of !103). */
  recoveryFault(): string | null {
    return this.fault;
  }

  runEnded(): boolean {
    return this.ended;
  }

  /** The market side saw a new run; the orders stream has not been welcomed into it yet. */
  awaitingRun(): boolean {
    return this.awaiting;
  }

  /** A new run went live on the market side: drop the ended run and wait for this stream's welcome. */
  nextRun(): void {
    this.reset();
    this.awaiting = true;
    this.notify('session');
  }

  /** The new run refused this stream for good: stop saying it reconnects. */
  stopAwaiting(): void {
    if (!this.awaiting) return;
    this.awaiting = false;
    this.notify('session');
  }

  // ----- the client drives these -----

  /** A welcome from another run: nothing held belongs to it (O1 of !103). */
  reset(): void {
    this.session = 'none';
    this.sessionId = null;
    this.sessionAt = null;
    this.sessionError = null;
    this.orders.clear();
    this.gone.clear();
    this.triggers.clear();
    this.goneTriggers.clear();
    this.triggerNotes.length = 0;
    this.knownById.clear();
    this.knownByClOrd.clear();
    this.ownSessions.clear();
    this.replacing.clear();
    this.stray = [];
    this.lost = [];
    this.snapshotSeq = -1n;
    this.positions.clear();
    this.legs.clear();
    // The mode itself carries over; the new run's snapshot says it again.
    this.modeSeq = -1n;
    this.collateral = null;
    this.equity = [];
    this.liquidation = null;
    this.adl.length = 0;
    this.settled.length = 0;
    this.fills.length = 0;
    this.ledger.clear();
    this.ledgerSize = 0;
    this.loaded = false;
    this.unseen = false;
    this.reported.clear();
    this.unreported.clear();
    this.ledgerAt.clear();
    this.rejections.length = 0;
    this.history.length = 0;
    this.rejectionsSeen = 0;
    this.historySeen = 0;
    this.limits.clear();
    this.replacedQty.clear();
    this.sent.clear();
    this.cod = null;
    this.floor = 0n;
    this.seen.clear();
    this.replaying = false;
    this.gap = null;
    this.fault = null;
    this.ended = false;
    this.awaiting = false;
    this.notifyAll();
  }

  setCashDecimals(d: number): void {
    this.cashDecimals = d;
    this.notify('collateral');
  }

  /** The run's fee schedules and margin rule from the welcome (XM8-14), `null` from an older server. */
  setEconomics(e: Economics | null): void {
    this.runEconomics = e;
    this.notify('collateral');
  }

  economics(): Economics | null {
    return this.runEconomics;
  }

  opening(): void {
    this.session = 'opening';
    this.sessionError = null;
    this.notify('session');
  }

  closing(): void {
    if (this.session === 'open') {
      this.session = 'closing';
      this.notify('session');
    }
  }

  /** The order session ended (closed, refused, or the connection was lost). */
  closed(refusal: string | null = null): void {
    this.session = this.session === 'none' && refusal === null ? 'none' : 'closed';
    this.sessionId = null;
    this.sessionAt = null;
    this.sessionError = refusal;
    this.replaying = false;
    // Placements again still unanswered: the session closed under them. The
    // venue may have taken them; the replay after the reopen says, so they
    // are held out of Re-place until it ends.
    const waiting = new Set<bigint>();
    for (const a of this.replacing.values()) {
      if (a.state !== 'sending') continue;
      a.closed = true;
      waiting.add(a.lostId);
      // An accepted other leg rested on the same closed session.
      const sib = a.sibling === null ? undefined : this.replacing.get(a.sibling);
      if (sib !== undefined) waiting.add(sib.lostId);
    }
    if (waiting.size > 0) {
      this.lost = this.lost.map((l) =>
        waiting.has(l.triggerId)
          ? {
              ...l,
              sending: false,
              unsettled: true,
              failed: CLOSED_UNANSWERED,
            }
          : l,
      );
      this.notify('triggers');
    }
    this.notify('session');
  }

  setReplaying(on: boolean): void {
    this.replaying = on;
    // A finished replay: this run's fill history is all here, the fills
    // made while no session was open included.
    if (!on) {
      this.loaded = true;
      this.unseen = false;
      this.unreported.clear();
      // The ledger and the positions agree again: later moves count from
      // here. A fill after the position's last update moves it still.
      this.ledgerAt.clear();
      for (const [id, list] of this.ledger) {
        const at = this.positions.get(id)?.seq ?? this.snapshotSeq;
        let lots = ledgerStats(list).lots;
        for (const f of list) {
          if (f.seq === undefined || f.seq <= at) continue;
          if (f.side === 'buy') lots -= f.qty;
          else if (f.side === 'sell') lots += f.qty;
        }
        this.ledgerAt.set(id, lots);
      }
    }
    this.notify('session');
  }

  /** Recovery stopped: shown, never retried by itself. */
  recoveryFailed(fault: string): void {
    this.replaying = false;
    this.fault = fault;
    this.notify('session');
  }

  endRun(): void {
    this.ended = true;
    this.notify('session');
  }

  /** A report the client handled itself (a cancel reject attached to its request). */
  consume(acctSeq: bigint): void {
    this.once(acctSeq);
  }

  edgeRejected(reason: Reasoned, text: string, clOrdId: bigint, orderId: bigint): void {
    this.reject({ kind: 'edge', reason, text, clOrdId, orderId, t: null, replayed: false });
  }

  private reject(r: Rejection): void {
    this.rejections.unshift(r);
    this.rejectionsSeen += 1;
    if (this.rejections.length > KEPT) this.rejections.length = KEPT;
    this.notify('events');
  }

  /** Apply a stored report once per `acctSeq`; false when already applied or below the floor. */
  private once(acctSeq: bigint): boolean {
    if (acctSeq <= this.floor || this.seen.has(acctSeq)) return false;
    this.seen.add(acctSeq);
    while (this.seen.delete(this.floor + 1n)) this.floor += 1n;
    if (this.seen.size > SEEN_KEPT + SEEN_SLACK) {
      // Bounded (O5): the lowest are forgotten and the floor moves up; a
      // report that old is not applied again. When the floor jumps over
      // positions never seen, that is a gap, shown like the server's (P3).
      const sorted = [...this.seen].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
      const cut = sorted[sorted.length - SEEN_KEPT - 1] ?? this.floor;
      let below = 0n;
      for (const s of sorted) {
        if (s <= cut) {
          this.seen.delete(s);
          below += 1n;
        }
      }
      if (cut - this.floor > below) {
        this.gap = cut + 1n;
        this.notify('session');
      }
      this.floor = cut;
    }
    return true;
  }

  /** `replayGap {oldest}`: the floor moves there at once (O5 of !103). */
  private gapAt(oldest: bigint): void {
    if (oldest - 1n > this.floor) {
      this.floor = oldest - 1n;
      for (const s of this.seen) if (s <= this.floor) this.seen.delete(s);
    }
    this.gap = oldest;
    this.notify('session');
  }

  private viewOrder(o: OpenOrder, seq: bigint): void {
    if (seq < this.snapshotSeq) return;
    const held = this.orders.get(o.orderId);
    if (held !== undefined && seq < held.seq) return;
    if ((this.gone.get(o.orderId) ?? -1n) > seq) return;
    const status = typeof o.status === 'string' ? o.status : '';
    if (TERMINAL.has(status) || o.leaves === 0n) {
      this.orders.delete(o.orderId);
      this.leftView(`o${o.orderId.toString()}`);
      this.gone.set(o.orderId, seq);
      if (this.gone.size > GONE_KEPT) {
        const oldest = this.gone.keys().next().value;
        if (oldest !== undefined) this.gone.delete(oldest);
      }
    } else {
      this.orders.set(o.orderId, { value: o, seq });
    }
    this.notify('orders');
  }

  private viewTrigger(row: TriggerRow, seq: bigint, status: string | Unknown): void {
    if (seq < this.snapshotSeq) return;
    const held = this.triggers.get(row.triggerId);
    if (held !== undefined && seq < held.seq) return;
    if ((this.goneTriggers.get(row.triggerId) ?? -1n) > seq) return;
    if (status === 'open') {
      this.know(row);
      this.triggers.set(row.triggerId, { value: row, seq });
    } else {
      // Fired, cancelled or a status this build does not know: it left the view.
      this.triggers.delete(row.triggerId);
      this.leftView(`t${row.triggerId.toString()}`);
      this.goneTriggers.set(row.triggerId, seq);
      if (this.goneTriggers.size > GONE_KEPT) {
        const oldest = this.goneTriggers.keys().next().value;
        if (oldest !== undefined) this.goneTriggers.delete(oldest);
      }
    }
    this.notify('triggers');
  }

  private know(row: TriggerRow): void {
    const shape: TriggerShape = {
      instrument: row.instrument,
      side: row.side,
      qty: row.qty,
      source: row.source,
      op: row.op,
      level: row.level,
      ordType: row.ordType,
      price: row.price,
      tif: row.tif,
      reduceOnly: row.reduceOnly,
      oco: row.oco,
      ...(row.positionSide === undefined ? {} : { positionSide: row.positionSide }),
    };
    const k = { shape, session: row.session };
    remember(this.knownById, row.triggerId, k);
    remember(this.knownByClOrd, `${String(row.session)}:${row.clOrdId.toString()}`, k);
  }

  /** Record a lost trigger of one of this tab's sessions, once. */
  private lose(triggerId: bigint, acctSeq: bigint, k: Known, sure: boolean): void {
    if (!this.ownSessions.has(k.session)) return;
    // A leg sent again whose lost entry is still listed (its pair broke):
    // that entry stands for it.
    for (const a of this.replacing.values()) {
      if (a.triggerId === triggerId && this.lost.some((l) => l.triggerId === a.lostId)) return;
    }
    const held = this.lost.find((l) => l.triggerId === triggerId);
    if (held !== undefined) {
      // A report confirms what a snapshot only suggested.
      if (sure && !held.sure) this.markLost(triggerId, { sure: true });
      return;
    }
    this.lost.push({
      triggerId,
      acctSeq,
      row: k.shape,
      session: k.session,
      sure,
      sending: false,
      failed: null,
      unsettled: false,
    });
  }

  private note(
    m: { acctSeq: bigint; t: bigint; replayed: boolean; session: number },
    triggerId: bigint | null,
    clOrdId: bigint | null,
    what: TriggerNote['what'],
    reason: string | null,
    /** The session the client id belongs to (a rejection's requester). */
    clOrdSession: number = m.session,
    firedQty?: Lots,
  ): void {
    const byClOrd = clOrdId === null ? undefined : `${String(clOrdSession)}:${clOrdId.toString()}`;
    const k =
      (triggerId === null ? undefined : this.knownById.get(triggerId)) ??
      (byClOrd === undefined ? undefined : this.knownByClOrd.get(byClOrd)) ??
      null;
    if (triggerId !== null && what === 'cancelled' && reason === 'sessionClosed' && k !== null) {
      this.lose(triggerId, m.acctSeq, k, true);
    }
    // A lost trigger placed again: accepted with its pair, it leaves the
    // list; refused, it stays with why.
    if (byClOrd !== undefined && (what === 'accepted' || what === 'rejected')) {
      this.settle(byClOrd, what, triggerId, reason);
    }
    if (triggerId !== null) this.strayEnded(triggerId, what);
    const row = k?.shape ?? null;
    const n: TriggerNote = {
      row,
      acctSeq: m.acctSeq,
      t: m.t,
      triggerId,
      clOrdId,
      session: clOrdSession,
      what,
      reason,
      replayed: m.replayed,
      ...(firedQty === undefined ? {} : { firedQty }),
    };
    const at = this.triggerNotes.findIndex((x) => x.acctSeq < n.acctSeq);
    if (at === -1) this.triggerNotes.push(n);
    else this.triggerNotes.splice(at, 0, n);
    if (this.triggerNotes.length > KEPT) this.triggerNotes.length = KEPT;
    this.notify('triggers');
  }

  private settleClosed(): void {
    const ids = new Set<bigint>();
    for (const [k, a] of [...this.replacing]) {
      if (!a.closed) continue;
      this.replacing.delete(k);
      ids.add(a.lostId);
      // Its accepted other leg went with the closed session.
      const sib = a.sibling === null ? undefined : this.replacing.get(a.sibling);
      if (sib !== undefined && a.sibling !== null) {
        this.replacing.delete(a.sibling);
        ids.add(sib.lostId);
      }
    }
    if (ids.size === 0) return;
    this.lost = this.lost.map((l) =>
      ids.has(l.triggerId) ? { ...l, sending: false, unsettled: false } : l,
    );
    this.notify('triggers');
  }

  private viewPosition(p: PositionView, seq: bigint): void {
    if (seq < this.snapshotSeq) return;
    const held = this.positions.get(p.instrument);
    let net = p;
    if (p.positionSide === undefined) {
      if (held !== undefined && seq < held.seq) return;
      this.legs.delete(p.instrument);
    } else {
      const legs = this.legs.get(p.instrument) ?? {};
      const was = legs[p.positionSide];
      if (was !== undefined && seq < was.seq) return;
      this.legs.set(p.instrument, { ...legs, [p.positionSide]: { value: p, seq } });
      net = this.netOfLegs(p.instrument);
    }
    this.watchUnseen(p.instrument, held?.value.lots ?? 0n, net.lots, held?.seq ?? null, seq);
    this.positions.set(p.instrument, { value: net, seq });
    this.notify('positions');
  }

  private netOfLegs(instrument: InstrumentId): PositionView {
    const sum = this.legLots(instrument, 'long') + this.legLots(instrument, 'short');
    return { instrument, lots: sum as PositionLots };
  }

  private setMode(mode: PositionMode, seq: bigint): void {
    if (seq < this.modeSeq) return;
    this.modeSeq = seq;
    if (mode === this.mode) return;
    this.mode = mode;
    // Only an account with no derivative position changes: no leg is held.
    if (mode === 'oneWay') this.legs.clear();
    this.notify('positions');
  }

  /**
   * A position moved from `before` to `after` lots (QA 41): the fills this
   * page saw on the instrument since its last update must move it as much.
   * A fill reaches only an open order session of this page (one made by
   * REST, or while no session was open, does not), and is written before
   * the update its record causes: a move the ledger does not explain is
   * fills this page missed. An order that trades in several fills sends them
   * all, then the position after each one (QA N54), so the ledger may be
   * ahead by the last fills of `seq` or later: those are left for the
   * updates still to come. An expiry's settlement and an ADL close move a
   * position with no fill, and are not counted; during a replay the ledger
   * is still filling, and its end clears the flag.
   */
  private watchUnseen(
    instrument: InstrumentId,
    before: bigint,
    after: bigint,
    from: bigint | null,
    seq: bigint,
  ): void {
    const fills = this.runFills(instrument);
    const now = ledgerStats(fills).lots;
    const due = (this.ledgerAt.get(instrument) ?? 0n) + after - before;
    let through = now;
    for (let n = fills.length - 1; through !== due && n >= 0; n--) {
      const f = fills[n];
      if (f?.seq === undefined || f.seq < seq) break;
      if (f.side === 'buy') through -= f.qty;
      else if (f.side === 'sell') through += f.qty;
    }
    const told = through === due;
    this.ledgerAt.set(instrument, told ? due : now);
    if (told || before === after || this.unseen || this.replaying || this.ledgerFull()) return;
    // An expiry closes both legs, one update each: the net is not 0 between them.
    const settledNow =
      (after === 0n || this.legs.has(instrument)) &&
      this.settled.some(
        (s) => s.instrument === instrument && s.seq <= seq && (from === null || s.seq >= from),
      );
    if (settledNow) return;
    const adl = this.adl.find((a) => a.instrument === instrument);
    if (adl !== undefined && adl.position === after) return;
    this.unseen = true;
    this.notify('session');
  }

  private viewLiquidation(l: LiquidationView): void {
    if (this.liquidation !== null && l.seq < this.liquidation.seq) return;
    this.liquidation = l;
    this.liquidationFrom = l.state === 'started' ? (this.liquidationFrom ?? l.seq) : null;
    this.notify('liquidation');
  }

  private reportOnly(m: OrderMessage & { acctSeq: bigint }): void {
    this.once(m.acctSeq);
  }

  private record(f: FillEvent): void {
    if (this.ledgerSize >= LEDGER_KEPT) return;
    let list = this.ledger.get(f.instrument);
    if (!list) {
      list = [];
      this.ledger.set(f.instrument, list);
    }
    let i = list.length;
    while (i > 0 && (list[i - 1] as FillEvent).acctSeq > f.acctSeq) i -= 1;
    list.splice(i, 0, f);
    this.ledgerSize += 1;
  }

  apply(m: OrderMessage): void {
    if (this.sessionId !== null && this.sessionAt === null) {
      this.sessionAt = this.simClock();
      if (this.sessionAt !== null) this.notify('session');
    }
    switch (m.type) {
      case 'sessionInfo':
        this.session = 'open';
        this.sessionId = m.session;
        this.sessionAt = this.simClock();
        this.ownSessions.add(m.session);
        this.cod = m.cod;
        this.sessionError = null;
        this.cashDecimals = m.cashDecimals;
        this.notify('session');
        return;
      // Reports: events only (O2).
      case 'fill':
        if (!this.once(m.acctSeq)) return;
        {
          const f: FillEvent = {
            acctSeq: m.acctSeq,
            seq: m.seq,
            t: m.t,
            orderId: m.orderId,
            instrument: m.instrument,
            side: m.side,
            price: m.price,
            qty: m.qty,
            replayed: m.replayed,
            tradeId: m.tradeId,
            liquidity:
              typeof m.liquidity === 'string' ? m.liquidity : `unknown ${m.liquidity.unknown}`,
            ...(m.fee === null ? {} : { fee: m.fee }),
            ...(m.session === VENUE_SESSION ? { liquidation: true } : {}),
            ...(m.positionSide === undefined ? {} : { positionSide: m.positionSide }),
          };
          this.record(f);
          this.insertFill(f);
        }
        return;
      case 'orderAccepted':
        this.limit(m.orderId, m.limit);
        this.reportOnly(m);
        return;
      case 'orderReplaced':
        this.limit(m.orderId, m.price);
        this.replacedQty.delete(m.orderId);
        this.replacedQty.set(m.orderId, (m.cumQty + m.leaves) as Lots);
        if (this.replacedQty.size > GONE_KEPT) {
          const oldest = this.replacedQty.keys().next();
          if (oldest.done !== true) this.replacedQty.delete(oldest.value);
        }
        this.reportOnly(m);
        return;
      case 'orderDone':
        if (!this.once(m.acctSeq)) return;
        this.endedOrder(
          m,
          label(m.terminal),
          m.cancelReason === null ? null : label(m.cancelReason),
        );
        return;
      case 'orderRejected':
        if (!this.once(m.acctSeq)) return;
        // The book's own word says why ("BookRefused (SelfTradePrevention)", QA N128).
        this.endedOrder(
          m,
          'rejected',
          /^[A-Za-z]+$/.test(m.text) && m.text !== label(m.reason)
            ? `${label(m.reason)} (${m.text})`
            : label(m.reason),
        );
        this.reject({
          kind: 'order',
          reason: m.reason,
          text: m.text,
          clOrdId: m.clOrdId,
          orderId: m.orderId,
          instrument: m.instrument,
          t: m.t,
          replayed: m.replayed,
        });
        return;
      case 'replaceRejected':
        if (!this.once(m.acctSeq)) return;
        this.reject({
          kind: 'replace',
          reason: m.reason,
          text: bookReason(m.reason, m.subCode),
          clOrdId: m.clOrdId,
          orderId: m.orderId,
          instrument: m.instrument,
          t: m.t,
          replayed: m.replayed,
        });
        return;
      case 'cancelRejected':
        if (!this.once(m.acctSeq)) return;
        this.reject({
          kind: 'cancel',
          reason: m.reason,
          text: '',
          clOrdId: m.clOrdId,
          orderId: m.orderId,
          instrument: m.instrument,
          t: m.t,
          replayed: m.replayed,
        });
        return;
      case 'edgeReject':
        this.edgeRejected(m.reason, m.text, m.clOrdId, m.orderId);
        return;
      // Issue #22: the answer to a mass cancel; its cancels came as
      // `orderDone` before it.
      case 'massCancelReport':
      case 'massCancelRejected':
        this.once(m.acctSeq);
        return;
      case 'sessionClosed':
        // The closing connection receives the report naming its session.
        if (m.session === this.sessionId && !m.replayed) this.closed();
        this.reportOnly(m);
        return;
      case 'adlClose':
        if (!this.once(m.acctSeq)) return;
        this.adl.unshift({
          acctSeq: m.acctSeq,
          t: m.t,
          instrument: m.instrument,
          side: m.side,
          lots: m.lots,
          position: m.position,
          cash: m.cash,
          atMark: m.atMark,
          ...(m.positionSide === undefined ? {} : { positionSide: m.positionSide }),
          replayed: m.replayed,
        });
        if (this.adl.length > ADL_KEPT) this.adl.length = ADL_KEPT;
        this.notify('events');
        return;
      case 'liquidationStatus':
        // A status is view state, ordered by its commit `seq`, whatever its
        // source; the event is recorded once.
        this.reportOnly(m);
        this.viewLiquidation({ state: m.state, outcome: m.outcome, t: m.t, seq: m.seq });
        return;
      case 'replayGap':
        this.gapAt(m.oldest);
        return;
      case 'replayComplete':
        // Every report up to here was sent: one with no message (a carried
        // position's) is not asked for again.
        if (m.through > this.floor) {
          this.floor = m.through;
          for (const s of this.seen) if (s <= this.floor) this.seen.delete(s);
          while (this.seen.delete(this.floor + 1n)) this.floor += 1n;
        }
        // The replay after a reopen is all here: a placement again it did
        // not answer never reached the venue, so it can be sent again.
        if (m.through >= m.latest) this.settleClosed();
        return;
      // The account view: the state (O2).
      case 'accountSnapshot':
        this.snapshotSeq = m.seq;
        this.orders.clear();
        this.gone.clear();
        // The liquidation status is part of the snapshot (P6).
        if (m.liquidation !== null) {
          this.viewLiquidation({
            state: m.liquidation.state,
            outcome: m.liquidation.outcome,
            t: m.liquidation.t,
            seq: m.liquidation.seq,
          });
        }
        for (const o of m.orders) this.orders.set(o.orderId, { value: o, seq: m.seq });
        // A trigger of this tab's closed session that the snapshot no longer
        // holds was cancelled or fired while the view was down: listed as
        // lost but not offered again (a fired one placed again would double).
        for (const [id, h] of this.triggers) {
          if (h.value.session === this.sessionId) continue;
          if (m.triggers.some((t) => t.triggerId === id)) continue;
          const k = this.knownById.get(id);
          if (k !== undefined) this.lose(id, m.seq, k, false);
        }
        this.triggers.clear();
        this.goneTriggers.clear();
        for (const t of m.triggers) {
          this.know(t);
          this.triggers.set(t.triggerId, { value: t, seq: m.seq });
        }
        this.notify('triggers');
        for (const s of m.settled ?? []) this.takeSettled(s);
        this.setMode(m.positionMode ?? 'oneWay', m.seq);
        // A snapshot after the view reconnected: what moved meanwhile.
        {
          const was = new Map(this.positions);
          this.legs.clear();
          this.positions.clear();
          for (const p of m.positions) {
            let net = p;
            if (p.positionSide !== undefined) {
              const legs = this.legs.get(p.instrument) ?? {};
              this.legs.set(p.instrument, {
                ...legs,
                [p.positionSide]: { value: p, seq: m.seq },
              });
              net = this.netOfLegs(p.instrument);
            }
            this.positions.set(p.instrument, { value: net, seq: m.seq });
          }
          for (const id of new Set([...was.keys(), ...this.positions.keys()])) {
            const h = was.get(id);
            const after = this.positionLots(id);
            this.watchUnseen(id, h?.value.lots ?? 0n, after, h?.seq ?? null, m.seq);
          }
        }
        this.seedEquity(m.equityHistory ?? []);
        if ((m.settled ?? []).length > 0) this.notify('events');
        if (m.collateral !== null) this.takeCollateral(m.collateral);
        this.notify('orders');
        this.notify('positions');
        return;
      case 'openOrder':
        this.viewOrder(m, m.seq);
        return;
      case 'openTrigger':
        this.viewTrigger(m, m.seq, m.status);
        return;
      // Trigger reports: events only, as order reports (O2).
      case 'triggerAccepted':
        if (this.once(m.acctSeq)) {
          this.know(m);
          this.note(m, m.triggerId, m.clOrdId, 'accepted', null);
        }
        return;
      case 'triggerRejected':
        if (this.once(m.acctSeq)) {
          this.note(m, null, m.clOrdId, 'rejected', label(m.reason), m.reqSession || m.session);
        }
        return;
      case 'triggerFired':
        this.endReported(`t${m.triggerId.toString()}`);
        if (this.once(m.acctSeq)) {
          this.note(m, m.triggerId, m.clOrdId, 'fired', null, m.session, m.qty as Lots);
        }
        return;
      case 'triggerCancelled':
        this.endReported(`t${m.triggerId.toString()}`);
        if (this.once(m.acctSeq)) this.note(m, m.triggerId, null, 'cancelled', label(m.reason));
        return;
      case 'triggerDeferred':
        if (this.once(m.acctSeq)) this.note(m, m.triggerId, null, 'deferred', null);
        return;
      case 'position':
        this.viewPosition(
          {
            instrument: m.instrument,
            ...(m.positionSide === undefined ? {} : { positionSide: m.positionSide }),
            lots: m.lots,
          },
          m.seq,
        );
        return;
      case 'positionModeChanged':
        this.once(m.acctSeq);
        this.setMode(m.mode, m.seq);
        return;
      case 'positionModeRejected':
        // Said where it was asked for, by its request.
        this.once(m.acctSeq);
        return;
      case 'settled':
        this.takeSettled(m);
        this.notify('events');
        return;
      case 'collateral':
        this.takeCollateral(m);
        return;
    }
  }

  /** What this client sent with `clOrdId` on `session` (ClOrdIds restart per session). */
  noteSent(session: number, clOrdId: bigint, o: SentOrder): void {
    const key = `${String(session)}:${clOrdId.toString()}`;
    // Deleted first, so a reused key counts as new for the bound.
    this.sent.delete(key);
    this.sent.set(key, o);
    if (this.sent.size > GONE_KEPT) {
      const oldest = this.sent.keys().next();
      if (oldest.done !== true) this.sent.delete(oldest.value);
    }
  }

  /** What this client sent with `clOrdId` on `session`, if it did (another tab's: no). */
  sentOrder(session: number | null, clOrdId: bigint): SentOrder | undefined {
    return session === null ? undefined : this.sent.get(`${String(session)}:${clOrdId.toString()}`);
  }

  /** `orderId`'s whole quantity after its last replace (filled then plus open), if it was replaced. */
  orderQtyAfterReplace(orderId: bigint): Lots | undefined {
    return this.replacedQty.get(orderId);
  }

  /** The type this client sent `orderId` with (its accept named the order id). */
  noteOrdType(orderId: bigint, t: OrdType): void {
    this.ordTypes.set(orderId, t);
    if (this.ordTypes.size > GONE_KEPT) {
      const oldest = this.ordTypes.keys().next();
      if (oldest.done !== true) this.ordTypes.delete(oldest.value);
    }
  }

  private limit(orderId: bigint, price: Ticks): void {
    this.limits.delete(orderId);
    this.limits.set(orderId, price);
    if (this.limits.size > GONE_KEPT) {
      const oldest = this.limits.keys().next();
      if (oldest.done !== true) this.limits.delete(oldest.value);
    }
  }

  /** An order's terminal report: one history row, newest first by `acctSeq`. */
  private endedOrder(
    m: {
      acctSeq: bigint;
      t: bigint;
      orderId: bigint;
      clOrdId: bigint;
      session: number;
      instrument: InstrumentId;
      side: OrderSide | Unknown;
      positionSide?: PositionSide;
      cumQty: Lots;
      replayed: boolean;
    },
    status: string,
    reason: string | null,
  ): void {
    const s = this.sentOrder(m.session, m.clOrdId);
    const h: HistoryEntry = {
      acctSeq: m.acctSeq,
      t: m.t,
      orderId: m.orderId,
      clOrdId: m.clOrdId,
      session: m.session,
      instrument: m.instrument,
      side: m.side,
      ...(m.positionSide === undefined ? {} : { positionSide: m.positionSide }),
      // A reject names no order id: the type and price come from the request.
      price: this.limits.get(m.orderId) ?? (s?.ordType === 'limit' ? s.price : null),
      ordType: this.ordTypes.get(m.orderId) ?? s?.ordType ?? null,
      cumQty: m.cumQty,
      // A Modify's quantity when there was one: the order's size since.
      orderQty: this.replacedQty.get(m.orderId) ?? s?.qty ?? null,
      sentWall: s?.sentWall ?? null,
      status,
      reason,
      replayed: m.replayed,
      ...(m.session === VENUE_SESSION ? { liquidation: true } : {}),
    };
    this.limits.delete(m.orderId);
    this.ordTypes.delete(m.orderId);
    this.endReported(`o${m.orderId.toString()}`);
    const at = this.history.findIndex((x) => x.acctSeq < h.acctSeq);
    if (at === -1) this.history.push(h);
    else this.history.splice(at, 0, h);
    this.historySeen += 1;
    if (this.history.length > KEPT) this.history.length = KEPT;
    this.notify('events');
  }

  /** Fills newest first by `acctSeq`, not by arrival (P8). */
  private insertFill(f: FillEvent): void {
    const at = this.fills.findIndex((x) => x.acctSeq < f.acctSeq);
    if (at === -1) this.fills.push(f);
    else this.fills.splice(at, 0, f);
    if (this.fills.length > KEPT) this.fills.length = KEPT;
    this.notify('events');
  }

  /**
   * The gateway's equity curve (XM8-16), merged by `t` with the points held:
   * a reconnect fills the gap it missed; a point held for the same `t` stays.
   */
  private seedEquity(points: readonly { readonly t: bigint; readonly equity: Quanta }[]): void {
    const held = new Set(this.equity.map((p) => p.t));
    const missing = points.filter((p) => !held.has(p.t)).map((p) => ({ t: p.t, equity: p.equity }));
    if (missing.length === 0) return;
    this.equity = [...this.equity, ...missing].sort((a, b) => (a.t < b.t ? -1 : a.t > b.t ? 1 : 0));
    while (this.equity.length > EQUITY_KEPT) this.equity = thinned(this.equity);
    this.notify('collateral');
  }

  /** Collateral is ordered by its own `seq`, not by arrival (13.8.4). */
  private takeCollateral(c: CollateralView): void {
    if (this.collateral !== null && c.seq <= this.collateral.seq) return;
    this.collateral = c;
    const last = this.equity[this.equity.length - 1];
    if (last === undefined || c.t > last.t) this.equity.push({ t: c.t, equity: c.equity });
    else if (c.t === last.t) last.equity = c.equity;
    // Past the bound the curve is thinned, every other point, never cut: the
    // first view stays, so "this run" still measures from it.
    if (this.equity.length > EQUITY_KEPT) this.equity = thinned(this.equity);
    this.notify('collateral');
  }
}

/** Every other point, keeping the first and the last: half the points over the same span. */
export function thinned<T>(points: readonly T[]): T[] {
  const out = points.filter((_, n) => n % 2 === 0);
  const last = points[points.length - 1];
  if (last !== undefined && out[out.length - 1] !== last) out.push(last);
  return out;
}
