// Trigger orders on the ticket (XM8-15b; gateway.md 13.8.4): a stop
// market, a stop limit or a take profit, watching the last trade, the mark
// or the index. The venue holds the trigger and sends the child when the
// value crosses the level; nothing is evaluated in the browser.
import {
  useId,
  useRef,
  useState,
  useSyncExternalStore,
  type SelectHTMLAttributes,
  type SyntheticEvent,
  type ReactNode,
} from 'react';
import type { OrdersClient, TriggerTicket } from '../client/orders';
import type { Instrument, MarketStore } from '../store/market';
import { notional } from '../store/pnl';
import { useStoreKey } from './hooks';
import {
  formatPublished,
  parsePrice,
  parseQuantity,
  showMoneyExact,
  showPrice,
  type Ticks,
} from '../units';
import type { OrderSide, PositionSide, Tif, TriggerOp, TriggerSource } from '../wire/orders';
import { closesLeg, legFor, namesLeg } from './legs';
import { TpSlFields } from './TpSl';
import { rejectText as orderRejectText } from './rejects';
import { cancelText, rejectText } from './triggerText';
import {
  acrossShort,
  acrossText,
  fillNear,
  showValue,
  sourceValue,
  triggerCrossed,
} from './triggerCross';
import { ConfirmBar } from './ConfirmBar';
import { triggerClosed } from '../store/run';
import { Icon } from './Icon';
import { orderSide } from './sideBadge';
import { priceProblem, qtyShapeProblem } from './fieldProblems';
import { sizeProblem } from './sizeLimits';
import { AdvancedOptions } from './AdvancedOptions';
import { ScrollBody } from './ScrollBody';
import styles from './Trading.module.css';
import ui from './ui.module.css';

/** What the Stop tab places. `tpsl` is a take profit and stop loss pair on the position. */
export type StopKind = 'stopMarket' | 'stopLimit' | 'takeProfit' | 'tpsl';

/**
 * The comparison of a stop or a take profit, as FIX gives it from the side
 * (OrdType 3 and 4 against J): a buy stop triggers at or above its level, a
 * sell stop at or below; a take profit the other way.
 */
export function triggerOp(kind: 'stop' | 'takeProfit', side: OrderSide): TriggerOp {
  const above = side === 'buy';
  return (kind === 'stop') === above ? 'atOrAbove' : 'atOrBelow';
}

export function useOrdersVersion(orders: OrdersClient): number {
  return useSyncExternalStore(
    (l) => orders.subscribe(l),
    () => orders.version(),
  );
}

export function useAccountKey(orders: OrdersClient, key: string): number {
  return useSyncExternalStore(
    (l) => orders.account.subscribe(key, l),
    () => orders.account.version(key),
  );
}

/** What the form's fields hold. */
interface StopForm {
  kind: Exclude<StopKind, 'tpsl'>;
  side: OrderSide;
  source: TriggerSource;
  level: string;
  price: string;
  tif: Tif;
  qty: string;
  reduceOnly: boolean;
  /** The leg it names, on a derivative of a hedged account (ADR 0028). */
  leg?: PositionSide | undefined;
}

/**
 * Whether the form's order only closes: reduce only, or on a leg its side
 * closes (the venue clips it to the leg when it fires).
 */
const closesOnly = (f: StopForm): boolean =>
  f.leg === undefined ? f.reduceOnly : closesLeg(f.side, f.leg);

/**
 * Why each field cannot be sent, or `null`, with the ticket's checks and
 * sentences (QA N51, N104); a blank one is a prompt ("Enter ...").
 */
export function stopProblems(
  i: Instrument,
  f: StopForm,
  position = 0n,
): { readonly level: string | null; readonly qty: string | null; readonly price: string | null } {
  const at = (name: string, text: string) =>
    text.trim() === ''
      ? `Enter a ${name} price`
      : (priceProblem(i, text)?.replace(
          /^Price\b/,
          `${name.charAt(0).toUpperCase()}${name.slice(1)} price`,
        ) ?? null);
  // The venue checks the size limits at placement (CORE 8.3.5).
  // A trigger rests: below the minimum it is refused, with the sentence
  // that sends a reduce-only one to Close (no dust close for a trigger).
  const qty =
    f.qty.trim() === ''
      ? 'Enter a quantity'
      : (qtyShapeProblem(i, f.qty) ??
        sizeProblem(
          i,
          parseQuantity(f.qty, i.lot),
          closesOnly(f) && i.kind !== 'Spot' ? { position, side: f.side, atMarket: false } : null,
        ));
  return {
    level: at('trigger', f.level),
    qty,
    price: f.kind === 'stopLimit' ? at('limit', f.price) : null,
  };
}

/** The ticket of the form, or why it cannot be sent. */
export function stopTicket(
  i: Instrument,
  f: StopForm,
  /** The account's signed position on `i`: a reduce-only trigger for all of it may be below `minQty`. */
  position = 0n,
): TriggerTicket | string {
  const p = stopProblems(i, f, position);
  const problem = p.level ?? p.qty ?? p.price;
  if (problem !== null) return problem;
  const level = parsePrice(f.level, i.tick);
  const qty = parseQuantity(f.qty, i.lot);
  const price = f.kind === 'stopLimit' ? parsePrice(f.price, i.tick) : (0n as Ticks);
  return {
    instrument: i.id,
    side: f.side,
    qty,
    source: f.source,
    op: triggerOp(f.kind === 'takeProfit' ? 'takeProfit' : 'stop', f.side),
    level,
    ordType: f.kind === 'stopLimit' ? 'limit' : 'market',
    price,
    tif: f.tif,
    // A leg's close only reduces it by itself; an opening order may not say it.
    reduceOnly: f.leg === undefined && f.reduceOnly,
    ...(f.leg === undefined ? {} : { positionSide: f.leg }),
  };
}

/**
 * An accepted trigger's state now, from the account view and its reports:
 * resting while open; fired, or cancelled and why, once it left.
 */
export function restingText(orders: OrdersClient, clOrdId: bigint, session: number | null): string {
  const a = orders.account;
  if (a.openTriggers().some((t) => t.clOrdId === clOrdId && t.session === session)) {
    return 'Trigger resting at the venue';
  }
  const notes = a.triggerEvents();
  const id = notes.find(
    (n) => n.what === 'accepted' && n.clOrdId === clOrdId && n.session === session,
  )?.triggerId;
  // Its accept has left the kept reports, and it is not open.
  if (id === undefined || id === null) return 'Trigger no longer open';
  const end = notes.find(
    (n) => n.triggerId === id && (n.what === 'fired' || n.what === 'cancelled'),
  );
  // Accepted, and no end reported (the view may follow the report): resting.
  if (end === undefined) return 'Trigger resting at the venue';
  if (end.what !== 'fired') return `The trigger was ${cancelText(end.reason ?? '')}`;
  // The child keeps the trigger's client id: refused, it is in the history (QA N165).
  const child = a
    .orderHistory()
    .find((h) => h.status === 'rejected' && h.clOrdId === clOrdId && h.session === session);
  if (child === undefined) return 'The trigger fired: its child order was sent';
  const { text } = orderRejectText(child.reason ?? '');
  return `The trigger fired; its order was rejected${text === '' ? '' : `: ${text.charAt(0).toLowerCase()}${text.slice(1)}`}`;
}

/** The ticket's preview line: the level against the source now, and the child's notional. */
function Preview({
  market,
  i,
  t,
  short = false,
}: {
  market: MarketStore;
  i: Instrument;
  t: TriggerTicket;
  /** The Stop tab's one line ("Market order at mark ≥ 990.00 · ≈ 9,900 USDC"), the rest in its title. */
  short?: boolean;
}) {
  useStoreKey(market, `trades:${i.id}`);
  useStoreKey(market, `mark:${i.id}`);
  useStoreKey(market, 'reference');
  useStoreKey(market, 'connection');
  const now = sourceValue(market, i, t.source);
  const crossed = now !== null && triggerCrossed(t.op, t.level, i, now);
  // A market child across the level fires now and fills near the market,
  // not at the level (QA 63: "≈ 900.00 USDC" for a buy stop at 900 with
  // the last at 1,008); a limit child is bounded by its limit.
  const near = crossed && t.ordType === 'market' ? fillNear(market, i, t.side === 'buy') : null;
  const at = t.ordType === 'limit' ? t.price : (near?.at ?? t.level);
  const cash = notional(at, t.qty, i);
  const where =
    t.ordType === 'limit'
      ? ''
      : near === null
        ? ' at the level'
        : ` near the ${near.what === 'last' ? 'last trade' : 'mark'} ${showPrice(near.at, i.tick)}`;
  if (short) {
    const op = t.op === 'atOrAbove' ? '≥' : '≤';
    const what = `${t.ordType === 'limit' ? 'Limit' : 'Market'} order at ${t.source} ${op} ${showPrice(t.level, i.tick)}`;
    const across = crossed ? `${acrossText(t.source)}. ` : '';
    const title = `${across}${what}${now === null ? ' (no value yet)' : ` (now ${showValue(now, i)})`}; child about ${showMoneyExact(cash)} USDC${where}.`;
    // Across the level, the warning comes first, in the sell colour, and
    // the amount after it: the order (side, level) is in the fields above,
    // so it is in the title only, and both fit the narrowest ticket (312
    // px; QA 67b). Should a long amount still not fit, the warning's end
    // is what the ellipsis cuts, never the amount.
    if (crossed) {
      return (
        <p
          role="group"
          className={`${ui.caption} ${styles.previewLine} ${styles.previewAcross}`}
          aria-label="trigger preview"
          title={title}
        >
          <strong className={`${ui.sell} ${styles.oneLine}`} role="alert">
            <Icon name="warning" size={12} /> {acrossShort(t.source)}.
          </strong>
          <span className={styles.previewAmount}>≈ {showMoneyExact(cash)} USDC</span>
        </p>
      );
    }
    return (
      <p
        role="group"
        className={`${ui.caption} ${styles.oneLine} ${styles.previewLine}`}
        aria-label="trigger preview"
        title={title}
      >
        {orderSide(t.side, t.positionSide)} {what} · ≈ {showMoneyExact(cash)} USDC
      </p>
    );
  }
  return (
    <p role="group" className={ui.caption} aria-label="trigger preview">
      {orderSide(t.side, t.positionSide)} {t.ordType === 'limit' ? 'limit' : 'market'} when{' '}
      {t.source} {t.op === 'atOrAbove' ? '≥' : '≤'} {showPrice(t.level, i.tick)}
      {now === null ? ' (no value yet)' : ` (now ${showValue(now, i, t.level)})`}; child about{' '}
      {showMoneyExact(cash)} USDC{where}.
      {crossed && (
        <strong className={ui.noticeError} role="alert">
          {' '}
          <Icon name="warning" size={12} /> {acrossText(t.source)}.
        </strong>
      )}
    </p>
  );
}

const KINDS: readonly { value: StopKind; label: string }[] = [
  { value: 'stopMarket', label: 'Stop market' },
  { value: 'stopLimit', label: 'Stop limit' },
  { value: 'takeProfit', label: 'Take profit' },
  { value: 'tpsl', label: 'TP/SL on position' },
];

const SOURCES: readonly { value: TriggerSource; label: string }[] = [
  { value: 'last', label: 'Last' },
  { value: 'mark', label: 'Mark' },
  { value: 'index', label: 'Index' },
];

/** The sources an instrument's triggers can watch: an option has no index of its own. */
export function sourcesOf(i: Instrument): readonly { value: TriggerSource; label: string }[] {
  return i.kind === 'Option' ? SOURCES.filter((s) => s.value !== 'index') : SOURCES;
}

/** A field with its visible label, as the ticket's fields. */
function Field({
  label,
  hint,
  id,
  children,
}: {
  label: string;
  hint?: string | undefined;
  id: string;
  children: ReactNode;
}) {
  return (
    <div className={ui.field}>
      <label className={ui.fieldLabel} htmlFor={id}>
        <span>{label}</span>
        {hint !== undefined && <span className={ui.fieldHint}>{hint}</span>}
      </label>
      {children}
    </div>
  );
}

/** A select drawn as the kit's inputs (`ui.selectBox`), as the chain draws its own. */
function KitSelect(props: SelectHTMLAttributes<HTMLSelectElement>) {
  return (
    <span className={ui.selectBox}>
      <select {...props} />
      <Icon name="chevron-down" size={12} />
    </span>
  );
}

/** The Stop form as the ticket's Stop tab (QA 37, 57): what the ticket gives it. */
export interface StopEmbed {
  /** The ticket's side toggle, in place of the form's Side select. */
  readonly side: OrderSide;
  /** The leg the ticket's Open or Close and side name, on a hedged account. */
  readonly leg?: PositionSide | undefined;
  /** What it places, the ticket's to know: a TP/SL has no Open or Close (QA N147). */
  readonly kind: StopKind;
  readonly onKind: (kind: StopKind) => void;
  /** The ticket's Cancel on disconnect box (none on the chain's ticket), under More. */
  readonly cod: ReactNode;
  readonly codOn: boolean;
  /** Under the submit: the ticket's Available and IM line. */
  readonly foot?: ReactNode;
}

/**
 * The Stop tab's fields, which scroll over Place when the ticket's column
 * is shorter than the form (QA 88); the panel's own form keeps its flow.
 */
function StopBody({ short, children }: { short: boolean; children: ReactNode }) {
  return short ? <ScrollBody className={styles.stopBody}>{children}</ScrollBody> : <>{children}</>;
}

export function StopTab({
  orders,
  instrument: i,
  market,
  embedded,
}: {
  orders: OrdersClient;
  instrument: Instrument;
  market?: MarketStore | undefined;
  /** The ticket's Stop tab: always open, the ticket's side, tighter. */
  embedded?: StopEmbed | undefined;
}) {
  useOrdersVersion(orders);
  useAccountKey(orders, 'session');
  useAccountKey(orders, 'positions');
  useAccountKey(orders, 'triggers');
  useAccountKey(orders, 'events');
  const id = useId();
  const [open, setOpen] = useState(false);
  const [ownKind, setOwnKind] = useState<StopKind>('stopMarket');
  const kind = embedded?.kind ?? ownKind;
  const setKind = embedded?.onKind ?? setOwnKind;
  const [ownSide, setSide] = useState<OrderSide>('sell');
  const side = embedded?.side ?? ownSide;
  const short = embedded !== undefined;
  const [picked, setSource] = useState<TriggerSource>('last');
  const [level, setLevel] = useState('');
  const [price, setPrice] = useState('');
  const [tif, setTif] = useState<Tif>('gtc');
  const [qty, setQty] = useState('');
  const [reduceOnly, setReduceOnly] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [sent, setSent] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<string[] | null>(null);
  // Each ask, counted: Place or Enter again while it is open asks anew,
  // and the confirm takes the focus again (as the order ticket's, QA 67c).
  const [asks, setAsks] = useState(0);
  const placeRef = useRef<HTMLButtonElement>(null);
  const levelRef = useRef<HTMLInputElement>(null);
  const sources = sourcesOf(i);
  // An option has no index: a source picked on another instrument falls back to the mark.
  const source = sources.some((x) => x.value === picked) ? picked : 'mark';
  // Closed on a settling or expired instrument, as the ticket says it.
  const shut = triggerClosed(i.status);
  const live =
    orders.account.sessionState() === 'open' && !orders.account.runEnded() && shut === null;
  const r = sent === null ? undefined : orders.request(sent);
  const pending = orders.pending('placeTrigger');
  // The panel's own form has no Open and Close: reduce only closes.
  const leg =
    embedded === undefined
      ? namesLeg(orders.account, i)
        ? legFor(side, reduceOnly ? 'close' : 'open')
        : undefined
      : embedded.leg;
  const position =
    leg === undefined ? orders.account.positionLots(i.id) : orders.account.legLots(i.id, leg);
  const form = { side, source, level, price, tif, qty, reduceOnly, leg };
  const ticket = kind === 'tpsl' ? 'n/a' : stopTicket(i, { kind, ...form }, position);
  const problems = kind === 'tpsl' ? null : stopProblems(i, { kind, ...form }, position);
  // A field is wrong once it holds text that is; an empty one is a prompt.
  const levelBad = level.trim() === '' ? null : (problems?.level ?? null);
  const qtyBad = qty.trim() === '' ? null : (problems?.qty ?? null);
  const priceBad = price.trim() === '' ? null : (problems?.price ?? null);
  const wrong = levelBad ?? qtyBad ?? priceBad;
  const blank = level.trim() === '' && qty.trim() === '';
  const why =
    kind === 'tpsl' || typeof ticket !== 'string'
      ? null
      : (wrong ??
        (blank
          ? `Enter a trigger and a ${i.kind === 'Option' ? 'contract count' : 'quantity'}`
          : ticket));
  // The confirm is about the order it was asked for: one that changes since,
  // by a control of the ticket too (its side, its leg), closes it (QA N167).
  const asked = [kind, side, leg, source, level, price, tif, qty, reduceOnly].join('|');
  const [askedFor, setAskedFor] = useState(asked);
  if (askedFor !== asked) {
    setAskedFor(asked);
    setConfirm(null);
  }
  const now =
    market === undefined || typeof ticket === 'string'
      ? null
      : sourceValue(market, i, ticket.source);
  const across =
    typeof ticket !== 'string' && now !== null && triggerCrossed(ticket.op, ticket.level, i, now);
  const send = () => {
    setConfirm(null);
    if (kind === 'tpsl') return;
    const t = stopTicket(i, { kind, ...form }, position);
    if (typeof t === 'string') {
      setProblem(t);
      return;
    }
    setProblem(null);
    const reqId = orders.placeTrigger(t);
    if (reqId === null) setProblem('Not sent: no open session, or a placement is pending');
    else setSent(reqId);
  };
  // Which field the problem is about, for its aria-invalid.
  const bad = (p: string | null) =>
    p === null ? {} : { 'aria-invalid': true, 'aria-describedby': `${id}w` };
  // The form's submit: Place, or Enter in a field (the native implicit submit).
  const onSubmit = (e: SyntheticEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (kind === 'tpsl' || pending || !live || why !== null) return;
    if (across) {
      setConfirm([
        `${ticket.source} ${showValue(now, i, ticket.level)} now, level ${showPrice(ticket.level, i.tick)}`,
      ]);
      setAsks((n) => n + 1);
    } else send();
  };
  const label = KINDS.find((k) => k.value === kind)?.label.toLowerCase() ?? '';
  // The answer to the last placement.
  const result =
    r === undefined
      ? null
      : r.state === 'rejected'
        ? `Rejected: ${rejectText(r.reason ?? '')}`
        : r.state === 'accepted'
          ? restingText(orders, r.clOrdId, r.session)
          : r.state === 'pending'
            ? 'Sent'
            : 'Not confirmed';
  // The Stop tab's one line: why the instrument takes no trigger, else the answer.
  const shortNote = shut ?? result;
  const op =
    triggerOp(kind === 'takeProfit' ? 'takeProfit' : 'stop', side) === 'atOrAbove' ? '≥' : '≤';
  const levelField = (
    <Field
      label={short ? `Trigger (${source})` : 'Trigger price'}
      hint={short ? `${op} ${source}` : `tick ${formatPublished(i.tick)}`}
      id={`${id}l`}
    >
      <span className={ui.inputBox}>
        <input
          ref={levelRef}
          id={`${id}l`}
          aria-label="trigger price"
          {...bad(levelBad)}
          inputMode="decimal"
          value={level}
          onChange={(e) => {
            setLevel(e.target.value);
            setProblem(null);
            setConfirm(null);
          }}
        />
      </span>
    </Field>
  );
  const qtyField = (
    <Field
      label={i.kind === 'Option' ? 'Contracts' : 'Quantity'}
      hint={`lot ${formatPublished(i.lot)}`}
      id={`${id}q`}
    >
      <span className={ui.inputBox}>
        <input
          id={`${id}q`}
          aria-label="trigger quantity"
          {...bad(qtyBad)}
          inputMode="decimal"
          value={qty}
          onChange={(e) => {
            setQty(e.target.value);
            setProblem(null);
            setConfirm(null);
          }}
        />
      </span>
    </Field>
  );
  const reduceBox = (inRow: boolean) => (
    <label className={`${ui.checkbox} ${inRow ? ui.fieldCheck : ''}`}>
      <input
        type="checkbox"
        aria-label="reduce only"
        checked={reduceOnly}
        onChange={(e) => {
          setReduceOnly(e.target.checked);
        }}
      />
      Reduce only
    </label>
  );
  return (
    <form
      aria-label="stop orders"
      className={short ? styles.stopForm : undefined}
      onSubmit={onSubmit}
    >
      {!short && (
        <div className={ui.row}>
          <span className={ui.secondary}>Stop / trigger orders</span>
          <button
            type="button"
            className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
            aria-expanded={open}
            onClick={() => {
              setOpen(!open);
            }}
          >
            {open ? 'Hide' : 'Stop'}
          </button>
        </div>
      )}
      {(open || short) && (
        <div className={`${ui.field} ${short ? styles.stopShort : ''}`}>
          <StopBody short={short}>
            <div className={ui.fieldRow}>
              <Field label="Type" id={`${id}k`}>
                <KitSelect
                  id={`${id}k`}
                  aria-label="trigger type"
                  value={kind}
                  onChange={(e) => {
                    setKind(e.target.value as StopKind);
                    setProblem(null);
                    setConfirm(null);
                  }}
                >
                  {KINDS.map((k) => (
                    <option key={k.value} value={k.value}>
                      {k.label}
                    </option>
                  ))}
                </KitSelect>
              </Field>
              <Field label="Watches" id={`${id}s`}>
                <KitSelect
                  id={`${id}s`}
                  aria-label="trigger source"
                  value={source}
                  onChange={(e) => {
                    setSource(e.target.value as TriggerSource);
                  }}
                >
                  {sources.map((x) => (
                    <option key={x.value} value={x.value}>
                      {x.label}
                    </option>
                  ))}
                </KitSelect>
              </Field>
            </div>
            {kind === 'tpsl' ? (
              market === undefined ? null : position === 0n ? (
                <p className={ui.caption}>No position to protect</p>
              ) : (
                <TpSlFields
                  // Another leg's levels are not this one's.
                  key={leg ?? 'net'}
                  orders={orders}
                  market={market}
                  instrument={i}
                  lots={position}
                  leg={leg}
                  source={source}
                  paired
                />
              )
            ) : (
              <>
                {!short && (
                  <div className={ui.fieldRow}>
                    <Field label="Side" id={`${id}d`}>
                      <KitSelect
                        id={`${id}d`}
                        aria-label="trigger side"
                        value={side}
                        onChange={(e) => {
                          setSide(e.target.value as OrderSide);
                          setProblem(null);
                          setConfirm(null);
                        }}
                      >
                        <option value="buy">Buy</option>
                        <option value="sell">Sell</option>
                      </KitSelect>
                    </Field>
                    {/* On the select's line, its label on one line (not "Reduce / only"). */}
                    {reduceBox(true)}
                  </div>
                )}
                {short ? (
                  <div className={ui.fieldRow}>
                    {levelField}
                    {qtyField}
                  </div>
                ) : (
                  levelField
                )}
                {kind === 'stopLimit' && (
                  <div className={ui.fieldRow}>
                    <Field label="Limit price" id={`${id}p`}>
                      <span className={ui.inputBox}>
                        <input
                          id={`${id}p`}
                          aria-label="limit price"
                          {...bad(priceBad)}
                          inputMode="decimal"
                          value={price}
                          onChange={(e) => {
                            setPrice(e.target.value);
                            setProblem(null);
                            setConfirm(null);
                          }}
                        />
                      </span>
                    </Field>
                    <Field label="Time in force" id={`${id}t`}>
                      <KitSelect
                        id={`${id}t`}
                        aria-label="stop time in force"
                        value={tif}
                        onChange={(e) => {
                          setTif(e.target.value as Tif);
                        }}
                      >
                        <option value="gtc">GTC</option>
                        <option value="ioc">IOC</option>
                        <option value="fok">FOK</option>
                      </KitSelect>
                    </Field>
                  </div>
                )}
                {!short && qtyField}
                {short && (
                  // One line, kept when the ticket is not complete yet, so the submit never moves.
                  <>
                    {market !== undefined && typeof ticket !== 'string' ? (
                      <Preview market={market} i={i} t={ticket} short />
                    ) : (
                      <p
                        id={`${id}w`}
                        className={`${ui.caption} ${wrong === null ? ui.muted : ui.fieldError} ${styles.oneLine} ${styles.previewLine}`}
                        aria-live="polite"
                        {...(why === null ? {} : { title: why })}
                      >
                        {why}
                      </p>
                    )}
                    <AdvancedOptions
                      summary={`${kind === 'stopLimit' ? tif.toUpperCase() : 'GTC'}${leg === undefined && reduceOnly ? ' · Reduce only' : ''} · COD ${embedded.codOn ? 'on' : 'off'}`}
                    >
                      {leg === undefined && reduceBox(false)}
                      {embedded.cod}
                    </AdvancedOptions>
                  </>
                )}
              </>
            )}
          </StopBody>
          {kind !== 'tpsl' && (
            <>
              {/* The submit before its preview and answers: a line that comes
                  while typing is added under it, so the button never moves,
                  and it stays at the panel's bottom when the panel scrolls
                  (in the ticket's Stop tab, under the fields' scroll box: QA 88).
                  The main submit's pattern and height (40 px), in the side's colour. */}
              <div className={`${ui.stickySubmit} ${short ? styles.submitShort : ''}`}>
                <button
                  type="submit"
                  className={`${ui.button} ${ui.large} ${ui.block} ${side === 'buy' ? ui.buyButton : ui.sellButton}`}
                  ref={placeRef}
                  // Not disabled while the answer is pending: the focus stays on it.
                  aria-disabled={!live || pending}
                  // As Buy and Sell: nothing to press until the fields hold a stop (QA N104).
                  disabled={!live || why !== null}
                  title={why ?? undefined}
                  aria-describedby={why === null ? undefined : `${id}w`}
                >
                  Place {label}
                </button>
                {/* The Stop tab's confirm, over the rows above Place: nothing
                    of the ticket moves when it comes or goes (QA 64). */}
                {short && confirm !== null && (
                  <ConfirmBar
                    key={asks}
                    over
                    // One row over the options only: the preview line above
                    // it says what is across and the amount (QA 66, 67b).
                    row
                    text={`${acrossText(source)}.`}
                    short="Already across."
                    detail={confirm}
                    // "Keep" said nothing here: the safe answer goes back to the level.
                    cancel="Edit trigger"
                    action="Place anyway"
                    label={`Place ${label} anyway`}
                    openerRef={placeRef}
                    onConfirm={send}
                    onCancel={() => {
                      setConfirm(null);
                    }}
                    onCancelClick={() => {
                      setConfirm(null);
                      levelRef.current?.focus();
                    }}
                  />
                )}
              </div>
              {short && embedded.foot}
              <div className={`${ui.submitNotes} ${short ? styles.notesShort : ''}`}>
                {!short && market !== undefined && typeof ticket !== 'string' && (
                  <Preview market={market} i={i} t={ticket} />
                )}
                {!short && why !== null && (
                  <p
                    id={`${id}w`}
                    className={`${ui.caption} ${wrong === null ? ui.muted : ui.fieldError}`}
                    aria-live="polite"
                  >
                    {why}
                  </p>
                )}
                {!short && shut !== null && (
                  <p className={ui.muted} role="status">
                    {shut}
                  </p>
                )}
                {!short && confirm !== null && (
                  <ConfirmBar
                    key={asks}
                    text={acrossText(source)}
                    detail={confirm}
                    // "Keep" said nothing here: the safe answer goes back to the level.
                    cancel="Edit trigger"
                    action="Place anyway"
                    label={`Place ${label} anyway`}
                    openerRef={placeRef}
                    onConfirm={send}
                    onCancel={() => {
                      setConfirm(null);
                    }}
                    onCancelClick={() => {
                      setConfirm(null);
                      levelRef.current?.focus();
                    }}
                  />
                )}
                {!short && problem !== null && (
                  <p id={`${id}e`} className={ui.noticeError} role="alert">
                    {problem}
                  </p>
                )}
                {!short && result !== null && problem === null && (
                  <p className={ui.caption} role="status">
                    {result}
                  </p>
                )}
                {/* The ticket's Stop tab: one line kept when empty, as the
                    ticket's own (QA 59), so Place and the fields above it never
                    move with an answer; the whole text is in its title. */}
                {short &&
                  (problem !== null ? (
                    <p
                      id={`${id}e`}
                      className={`${styles.statusLine} ${styles.fieldProblem}`}
                      role="alert"
                      title={problem}
                    >
                      <span className={styles.statusText}>{problem}</span>
                    </p>
                  ) : (
                    <p
                      className={`${styles.statusLine} ${shut === null ? '' : ui.muted}`}
                      role="status"
                      {...(shortNote === null ? {} : { title: shortNote })}
                    >
                      <span className={styles.statusText}>{shortNote}</span>
                    </p>
                  ))}
              </div>
            </>
          )}
        </div>
      )}
    </form>
  );
}
