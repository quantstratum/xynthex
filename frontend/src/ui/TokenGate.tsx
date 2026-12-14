import { useCallback, useEffect, useRef, useState, type SyntheticEvent } from 'react';
import type { Handshake } from '../client/connection';
import type { MarketClient } from '../client/market';
import { PROTOCOL_VERSION } from '../wire/messages';
import type { Cod } from '../wire/orders';
import { GoogleG } from './GoogleG';
import { Icon } from './Icon';
import { Logo } from './Logo';
import { LoginBackdrop } from './LoginBackdrop';
import { readStatus, type StatusRead } from '../client/status';
import { wsUrl } from '../client/transport';
import { SiteFooter } from './SiteFooter';
import type { AuthPublicConfig } from '../client/auth';
import { useDocumentVisible, usePublicStatus } from './hooks';
import { PreviousRunNote, VerifyMismatchBanner, waitingText } from './PreviousRun';
import { PHASE_LABEL, RunStatePill, shortRunId, statusPillPhase } from './RunPill';
import styles from './App.module.css';
import ui from './ui.module.css';

/** The token was refused because the two sides speak different protocols (13.8.1). */
const isMismatch = (reason: string): boolean => reason === 'Unsupported';

/** The gateway refused this token (13.8.1); any other reason is not about the token. */
const isTokenRefused = (reason: string): boolean => reason === 'NotAuthorized';

/**
 * The connecting card's props from the market client: the handshake, the
 * last fault, the attempt, the next try and the client's own clock (the
 * next try is on that clock, not on `Date.now()`).
 */
export function connectingProps(market: MarketClient | null): {
  handshake: Handshake;
  fault: string | null;
  attempt: number;
  retryAt: number | null;
  now: () => number;
} {
  return {
    handshake: market?.handshake() ?? 'idle',
    fault: market?.lastFault() ?? null,
    attempt: market?.attempts() ?? 0,
    retryAt: market?.nextRetryAt() ?? null,
    now: market === null ? () => Date.now() : () => market.now(),
  };
}

/** What the user chose on the card besides the token. */
export interface LoginChoice {
  /** Keep the token in this tab's `sessionStorage` (ADR 0015 decision 11), never `localStorage`. */
  readonly remember: boolean;
  /** Open the order session once welcomed, with this cancel on disconnect. */
  readonly cod: Cod;
}

/** The gateway as the design writes it: `host · :port · WS/REST`. */
function gatewayLabel(loc: Pick<Location, 'hostname' | 'port' | 'protocol'>): string {
  const host = loc.hostname === '' ? 'this origin' : (loc.hostname.split('.')[0] ?? loc.hostname);
  const port = loc.port === '' ? (loc.protocol === 'https:' ? '443' : '80') : loc.port;
  return `${host} · :${port} · WS/REST`;
}

/** One public endpoint of the venue, as the landing lists it. */
export interface Endpoint {
  readonly protocol: string;
  /** As shown: without the scheme. */
  readonly url: string;
  readonly transport: string;
  /** What Copy puts on the clipboard: the full URL, with its scheme. */
  readonly copy: string;
}

const withoutScheme = (u: string): string => u.replace(/^[a-z]+:\/\//, '');

/**
 * The venue's endpoints for the landing: FIX and SBE from the auth
 * service's public config when it names them, then WebSocket and REST
 * from the API origin (this page's origin when none is configured).
 */
export function venueEndpoints(
  loc: Pick<Location, 'protocol' | 'host' | 'origin'>,
  cfg: AuthPublicConfig | null,
): Endpoint[] {
  const out: Endpoint[] = [];
  const tls = (protocol: string, at: string) => {
    if (at !== '') out.push({ protocol, url: at, transport: 'TLS', copy: at });
  };
  tls('FIX 4.4', cfg?.fixEndpoint ?? '');
  tls('SBE Order Entry', cfg?.sbeOeEndpoint ?? '');
  tls('SBE Market Data', cfg?.sbeMdEndpoint ?? '');
  const apiOrigin = cfg?.apiOrigin ?? '';
  const ws = wsUrl(loc, apiOrigin);
  const rest = `${apiOrigin === '' ? loc.origin : apiOrigin.replace(/\/+$/, '')}/api/v1`;
  out.push({
    protocol: 'WebSocket',
    url: withoutScheme(ws),
    transport: ws.startsWith('wss:') ? 'WSS' : 'WS',
    copy: ws,
  });
  out.push({
    protocol: 'REST',
    url: withoutScheme(rest),
    transport: rest.startsWith('https:') ? 'HTTPS' : 'HTTP',
    copy: rest,
  });
  return out;
}

/** The clipboard can be written only in a secure context (HTTPS or localhost). */
const canWriteClipboard = (): boolean =>
  typeof navigator !== 'undefined' &&
  typeof (navigator.clipboard as Clipboard | undefined)?.writeText === 'function';

/** Copy one endpoint's full URL; "Copied" for a moment after. */
function CopyEndpoint({ endpoint }: { endpoint: Endpoint }) {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => {
      setCopied(false);
    }, 1500);
    return () => {
      clearTimeout(t);
    };
  }, [copied]);
  if (!canWriteClipboard()) return null;
  return (
    <button
      type="button"
      className={styles.copy}
      aria-label={`copy the ${endpoint.protocol} endpoint`}
      onClick={() => {
        void navigator.clipboard.writeText(endpoint.copy).then(() => {
          setCopied(true);
        });
      }}
    >
      {copied ? 'Copied' : 'Copy'}
    </button>
  );
}

/**
 * "Connect your client": every protocol's endpoint, one token for all.
 * Drawn twice on the landing (beside the card, and under it on a phone);
 * CSS shows one, so only one is ever in the accessibility tree.
 */
function Endpoints({
  list,
  className,
}: {
  list: readonly Endpoint[];
  className: string | undefined;
}) {
  return (
    <section className={`${styles.endpoints} ${className ?? ''}`} aria-label="connect your client">
      <span className={styles.endpointsHead}>
        <span className={`${ui.overline} ${ui.muted}`}>Connect your client</span>
        <span className={`${ui.caption} ${ui.secondary}`}>
          One account token for every protocol
        </span>
      </span>
      <ul>
        {list.map((e) => (
          <li key={e.protocol}>
            <span className={styles.endpointProtocol}>{e.protocol}</span>
            <code title={e.copy}>{e.url}</code>
            <span className={styles.endpointTransport}>{e.transport}</span>
            <CopyEndpoint endpoint={e} />
          </li>
        ))}
      </ul>
    </section>
  );
}

/** The clipboard can be read only in a secure context (HTTPS or localhost). */
const canReadClipboard = (): boolean =>
  typeof navigator !== 'undefined' &&
  typeof (navigator.clipboard as Clipboard | undefined)?.readText === 'function';

/**
 * The session gate (ADR 0015 decision 11): the user pastes the token. It
 * lives in memory and, when "Remember" is ticked, in this tab's
 * `sessionStorage` only; it travels as the first WS message, never in a
 * URL. States of the design (Login · Dark, Login states): the form,
 * connecting (four steps), rejected (the server's reason) and protocol
 * mismatch.
 */
/** Failed status reads in a row before the pill marks its answer stale. */
export const STALE_READS = 2;

/** "2 min ago": how old the last status answer is, for the stale pill. */
export function staleAge(okAt: number | null, now: number): string | null {
  if (okAt === null) return null;
  const s = Math.max(0, Math.floor((now - okAt) / 1000));
  return s < 60 ? `${String(s)} s ago` : `${String(Math.floor(s / 60))} min ago`;
}

/** The login page's status poll: the phase changes every few minutes, the countdown is local. */
export const LOGIN_STATUS_MS = 15_000;

export function TokenGate({
  onToken,
  error,
  connecting = false,
  handshake = 'idle',
  onCancel,
  fault = null,
  attempt = 0,
  retryAt = null,
  now = Date.now,
  statusNow = Date.now,
  readPublicStatus = readStatus,
  revoked = null,
  sentProtocol = null,
  authConfig = null,
  onGuestLogin,
  authBusy = false,
  authError = null,
  authLoading = false,
}: {
  /** The auth config has not answered yet: the sign-in buttons hold their place. */
  authLoading?: boolean;
  /** Public auth capabilities from `xynthex-auth`, if deployed. */
  authConfig?: AuthPublicConfig | null;
  /** Create a temporary 24h guest account and connect immediately. */
  onGuestLogin?: () => void;
  /** True while creating a guest account or minting a gateway token. */
  authBusy?: boolean;
  /** Error message from public auth actions. */
  authError?: string | null;
  /**
   * The wall clock of the stale pill's age (Unix ms). Not `now`: that is
   * the connecting card's clock, which turns into the page's monotonic
   * clock once a token is sent, and an age read across the two is absurd.
   */
  statusNow?: () => number;
  /** On a protocol mismatch, the protocol the gateway's welcome named. */
  sentProtocol?: number | null;
  /**
   * The refused token had been welcomed in this tab (refused on a
   * reconnect: expired or revoked): whether an order session was open, and
   * its cancel on disconnect when known.
   */
  revoked?: { readonly hadSession: boolean; readonly cod: Cod | null } | null;
  onToken: (t: string, choice: LoginChoice) => void;
  error: string | null;
  /** A token was sent and the welcome has not arrived yet. */
  connecting?: boolean;
  /** How far the market connection's handshake got (the connecting steps). */
  handshake?: Handshake;
  onCancel?: () => void;
  /** The last transient refusal or fault of this attempt (the card shows it). */
  fault?: string | null;
  /** Reconnect attempts so far. */
  attempt?: number;
  /** When the next attempt starts, on the `now` clock, or `null`. */
  retryAt?: number | null;
  /** The clock `retryAt` is on (the client's timers). */
  now?: () => number;
  /** One read of the public status (tests pass a fake). */
  readPublicStatus?: () => Promise<StatusRead>;
}) {
  const [clock, setClock] = useState(() => now());
  useEffect(() => {
    if (retryAt === null) return;
    const t = setInterval(() => {
      setClock(now());
    }, 500);
    return () => {
      clearInterval(t);
    };
  }, [retryAt, now]);
  // The public status (no token): the run's phase and time left, as the top
  // bar shows them. Every 15 s (the countdown ticks locally from endWall),
  // and not while the tab is hidden: the last answer and its countdown stay,
  // and it reads once when the tab shows again.
  const visible = useDocumentVisible();
  // At the countdown's 0 the status is read once at once (a new poll key
  // starts a fresh read), not at the next 15 s tick.
  const [ends, setEnds] = useState(0);
  const lastEnd = useRef<number | null>(null);
  // Failed reads in a row, and when the last answer came: after
  // STALE_READS failures the pill shows the last answer as stale.
  const [fails, setFails] = useState(0);
  const [okAt, setOkAt] = useState<number | null>(null);
  const onRead = useCallback(
    (kind: StatusRead['kind']) => {
      if (kind === 'ok') {
        setFails(0);
        setOkAt(statusNow());
      } else if (kind === 'fatal') {
        // Refused (403, 404): polling stops, so the answer is stale at once.
        setFails(STALE_READS);
      } else setFails((n) => n + 1);
    },
    [statusNow],
  );
  const publicStatus = usePublicStatus(
    visible,
    LOGIN_STATUS_MS,
    readPublicStatus,
    ends === 0 ? null : `end ${String(ends)}`,
    true,
    onRead,
  );
  const pillPhase = statusPillPhase(publicStatus);
  const stale = pillPhase !== null && fails >= STALE_READS;
  // While stale, the age shown ticks on the wall clock.
  const [ageNow, setAgeNow] = useState(() => statusNow());
  useEffect(() => {
    if (!stale) return;
    const tick = () => {
      setAgeNow(statusNow());
    };
    const first = setTimeout(tick, 0);
    const t = setInterval(tick, 10_000);
    return () => {
      clearTimeout(first);
      clearInterval(t);
    };
  }, [stale, statusNow]);
  const age = staleAge(okAt, ageNow);
  const [token, setToken] = useState('');
  const [shown, setShown] = useState(false);
  const [remember, setRemember] = useState(true);
  const [cod, setCod] = useState(true);
  const [pasteHint, setPasteHint] = useState(false);
  // Connect with an empty field: say so on the field instead of doing nothing.
  const [empty, setEmpty] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  // The refusal this field was edited after: the field is invalid until the
  // user edits it (a new submit starts clean).
  const [editedAfter, setEditedAfter] = useState<string | null>(null);
  // A refusal brings the form back: the focus goes to the token, not the page.
  useEffect(() => {
    if (error !== null && !isMismatch(error)) field.current?.focus();
  }, [error]);
  const submit = (e: SyntheticEvent) => {
    e.preventDefault();
    setEditedAfter(null);
    if (token.trim() === '') {
      setEmpty(true);
      field.current?.focus();
      return;
    }
    setEmpty(false);
    onToken(token.trim(), { remember, cod: cod ? 'on' : 'off' });
  };

  let card;
  if (error !== null && isMismatch(error)) {
    card = (
      <section className={styles.card} data-state="mismatch" aria-label="protocol mismatch">
        <span className={`${ui.overline} ${ui.muted}`}>Protocol mismatch</span>
        <p className={styles.cardText}>
          This client speaks protocol {PROTOCOL_VERSION};{' '}
          {sentProtocol === null
            ? 'the gateway does not.'
            : `the gateway sent welcome with protocol ${String(sentProtocol)}.`}{' '}
          Reload to get the matching frontend build.
        </p>
        <button
          type="button"
          className={`${ui.button} ${ui.block} ${ui.large}`}
          onClick={() => {
            location.reload();
          }}
        >
          Reload
        </button>
      </section>
    );
  } else if (connecting && error === null) {
    const socket = handshake !== 'idle';
    const hello = handshake === 'hello' || handshake === 'welcomed';
    const steps: [boolean, string][] = [
      [socket, 'Socket open'],
      [hello, `hello · protocol ${String(PROTOCOL_VERSION)}`],
      [false, 'Waiting for welcome'],
      [false, 'Loading instruments'],
    ];
    const now = steps.findIndex(([d]) => !d);
    card = (
      <section className={styles.card} data-state="connecting" aria-label="connecting">
        <span className={`${ui.overline} ${ui.muted}`}>Connecting</span>
        <ol className={styles.steps}>
          {steps.map(([done, label], n) => (
            <li key={label} data-step={done ? 'done' : n === now ? 'now' : 'todo'}>
              {label}
            </li>
          ))}
        </ol>
        {(fault !== null || attempt > 0) && (
          <p className={`${ui.notice} ${ui.caption}`} role="status" aria-label="retrying">
            {fault === null ? 'The gateway did not answer.' : `Last fault: ${fault}.`}{' '}
            {`Attempt ${String(Math.max(1, attempt))}`}
            {retryAt === null
              ? ''
              : ` · next in ${String(Math.max(0, Math.ceil((retryAt - clock) / 1000)))} s`}
          </p>
        )}
        <button
          type="button"
          className={`${ui.button} ${ui.secondaryButton} ${ui.block} ${ui.large}`}
          onClick={onCancel}
        >
          Cancel
        </button>
      </section>
    );
  } else {
    const rejected = error !== null;
    const tokenRefused = error !== null && isTokenRefused(error);
    // Until edited: every refusal describes the field, and only a refused
    // token marks it invalid (another refusal may leave the token good).
    const described = rejected && editedAfter !== error;
    const invalid = tokenRefused && described;
    card = (
      <form
        className={styles.card}
        data-state={rejected ? 'rejected' : 'idle'}
        onSubmit={submit}
        aria-label="connect"
      >
        <div className={styles.cardHead}>
          <h1 className={`${ui.title} ${styles.cardTitle}`}>Connect to the market</h1>
          <p>Start with a temporary account, sign in with Google, or paste an account token.</p>
        </div>
        <div className={ui.field}>
          <span className={ui.fieldLabel}>
            <label htmlFor="gateway">Gateway</label>
          </span>
          <span className={styles.gatewaySelect}>
            <select
              id="gateway"
              title="The gateway that served this page: the only one this build connects to"
            >
              <option>{gatewayLabel(location)}</option>
            </select>
            <Icon name="chevron-down" />
          </span>
        </div>
        {(authLoading ||
          (authConfig !== null && (authConfig.googleEnabled || authConfig.guestEnabled))) && (
          // While the auth config loads, both buttons hold their place
          // (disabled), so the card does not jump under the pointer.
          <div className={ui.field} aria-busy={authLoading}>
            {(authLoading || (authConfig?.guestEnabled === true && onGuestLogin !== undefined)) && (
              <button
                type="button"
                className={`${ui.button} ${ui.block} ${ui.large}`}
                disabled={authBusy || authLoading}
                onClick={onGuestLogin}
              >
                {authBusy ? 'Creating temporary account…' : 'Continue with Temporary Account (24h)'}
              </button>
            )}
            {authLoading && (
              <button
                type="button"
                className={`${ui.button} ${ui.block} ${ui.large} ${styles.googleButton}`}
                disabled
              >
                <GoogleG />
                Continue with Google
              </button>
            )}
            {!authLoading && authConfig?.googleEnabled === true && (
              <a
                href="/auth/google/login"
                className={`${ui.button} ${ui.block} ${ui.large} ${styles.googleButton}`}
              >
                <GoogleG />
                Continue with Google
              </a>
            )}
            <span className={`${ui.caption} ${ui.muted}`}>
              Temporary accounts expire on logout or after 24 hours of inactivity.
            </span>
            {authError !== null && (
              <span className={`${ui.caption} ${styles.error}`} role="alert">
                {authError}
              </span>
            )}
            <span className={styles.orRule}>or use an account token</span>
          </div>
        )}
        <div className={ui.field}>
          <span className={ui.fieldLabel}>
            <label htmlFor="token">Account token</label>
            <button
              type="button"
              className={styles.paste}
              title={
                canReadClipboard()
                  ? 'Paste the token from the clipboard'
                  : 'This page is not served over HTTPS, so it cannot read the clipboard: press Ctrl+V or ⌘V in the field'
              }
              onClick={() => {
                if (!canReadClipboard()) {
                  setPasteHint(true);
                  field.current?.focus();
                  return;
                }
                void navigator.clipboard.readText().then(
                  (t) => {
                    setToken(t.trim());
                  },
                  () => {
                    setPasteHint(true);
                    field.current?.focus();
                  },
                );
              }}
            >
              Paste
            </button>
          </span>
          <span className={styles.tokenField} data-error={rejected || empty}>
            <Icon name="lock" />
            <input
              id="token"
              ref={field}
              type={shown ? 'text' : 'password'}
              autoComplete="off"
              spellCheck={false}
              value={token}
              aria-invalid={invalid || empty}
              aria-describedby={[
                'token-note',
                ...(empty ? ['token-empty'] : []),
                ...(described ? ['token-error'] : []),
              ].join(' ')}
              onChange={(e) => {
                setToken(e.target.value);
                setEmpty(false);
                setEditedAfter(error);
              }}
            />
            <button
              type="button"
              className={styles.reveal}
              aria-label={shown ? 'hide token' : 'show token'}
              title={shown ? 'Hide the token' : 'Show the token'}
              aria-pressed={shown}
              onClick={() => {
                setShown((s) => !s);
              }}
            >
              <Icon name="eye" />
            </button>
          </span>
          <span id="token-note" className={`${ui.caption} ${ui.muted}`}>
            {pasteHint
              ? 'The clipboard needs HTTPS here: press Ctrl+V or ⌘V in the field.'
              : 'The account is read from welcome.account after hello.'}
          </span>
          {empty && (
            <span id="token-empty" className={`${ui.caption} ${styles.error}`} role="alert">
              Paste your account token.
            </span>
          )}
        </div>
        {rejected && (
          <div
            id="token-error"
            className={`${ui.notice} ${ui.noticeError} ${styles.refusal}`}
            role="alert"
          >
            <span className={styles.error}>
              <Icon name="warning" />
            </span>
            <span>
              <strong className={`${ui.heading} ${styles.error}`}>
                {tokenRefused && revoked !== null
                  ? 'Session ended'
                  : tokenRefused
                    ? 'Token not accepted'
                    : 'Connection refused'}
              </strong>
              <br />
              <span className={`${ui.caption} ${ui.secondary}`}>
                {tokenRefused && revoked !== null ? (
                  <>
                    Your token was refused when reconnecting (reason {error}): it has expired or was
                    revoked.{' '}
                    {revoked.hadSession
                      ? revoked.cod === 'on'
                        ? 'Your order session has ended; with Cancel on disconnect on, the venue cancels your resting orders. '
                        : revoked.cod === 'off'
                          ? 'Your order session has ended; Cancel on disconnect was off, so your resting orders stay. '
                          : 'Your order session has ended; if Cancel on disconnect was on, the venue cancels your resting orders. '
                      : ''}
                    Paste a new token, or ask the operator for one.
                  </>
                ) : (
                  <>
                    The gateway answered error · reason {error}.{' '}
                    {tokenRefused
                      ? 'Check the token or ask the operator for a new one.'
                      : 'The gateway gave this reason; the token may still be good.'}
                  </>
                )}
              </span>
            </span>
          </div>
        )}
        <label
          className={ui.checkbox}
          title="This tab's sessionStorage only: it is gone when the tab closes, and never written to localStorage"
        >
          <input
            type="checkbox"
            checked={remember}
            onChange={(e) => {
              setRemember(e.target.checked);
            }}
          />
          Remember token in this tab until it closes
        </label>
        <label
          className={ui.checkbox}
          title="The order session opens when you connect; with COD on, the venue cancels your resting orders when that session closes"
        >
          <input
            type="checkbox"
            checked={cod}
            onChange={(e) => {
              setCod(e.target.checked);
            }}
          />
          Cancel my orders if I disconnect (COD)
        </label>
        <button type="submit" className={`${ui.button} ${ui.block} ${ui.large}`}>
          {rejected ? 'Try again' : 'Connect'}
        </button>
        <hr className={styles.rule} />
        <span className={styles.runRow}>
          {pillPhase === null ? (
            // No answer yet, or this gateway has no public status: say so, no guess.
            <span
              className={styles.runState}
              data-phase="unknown"
              role="status"
              aria-label="run status unavailable"
            >
              <span className={styles.dot} />
              <span className={ui.overline}>Run status unavailable</span>
            </span>
          ) : stale ? (
            // The status reads fail: the last answer, marked as such, with
            // its run and age as visible text; the next good read clears it.
            // Only the change to stale (and back) is announced: the ticking
            // age is outside the live region, as the countdown is.
            <span className={styles.runState} data-phase="unknown">
              <span
                className={styles.runStatus}
                role="status"
                aria-label={`last known run status: ${PHASE_LABEL[pillPhase].toLowerCase()}`}
              >
                <span className={styles.dot} />
                <span className={ui.overline}>Last known: {PHASE_LABEL[pillPhase]}</span>
              </span>
              <span className={ui.num}>
                {[
                  publicStatus !== null && publicStatus.runId !== null
                    ? `run ${shortRunId(publicStatus.runId)}`
                    : null,
                  age,
                ]
                  .filter((x) => x !== null)
                  .join(' · ')}
              </span>
            </span>
          ) : (
            <RunStatePill
              phase={pillPhase}
              runId={publicStatus?.runId ?? null}
              endWall={publicStatus?.endWall}
              onEnd={() => {
                // A floor: at most one end read per LOGIN_STATUS_MS.
                const now = Date.now();
                if (lastEnd.current !== null && now - lastEnd.current < LOGIN_STATUS_MS) return;
                lastEnd.current = now;
                setEnds((n) => n + 1);
              }}
            />
          )}
        </span>
        {publicStatus?.waitingFor === 'verification' && (
          <p className={`${ui.caption} ${ui.secondary}`}>{waitingText(publicStatus.waitingOn)}</p>
        )}
        <PreviousRunNote previous={publicStatus?.previous} />
        <VerifyMismatchBanner
          previous={publicStatus?.previous}
          mismatches={publicStatus?.verifyMismatch}
          unverifiable={publicStatus?.verifyUnverifiable}
        />
      </form>
    );
  }

  const endpoints = venueEndpoints(location, authConfig);
  return (
    <main className={styles.gatePage}>
      <LoginBackdrop />
      <section className={styles.pitch}>
        <span className={styles.pitchBrand}>
          <Logo size={40} />
          XYNTHEX
        </span>
        <p className={styles.pitchText}>
          A deterministic exchange with deep, tight books: one perpetual, dated futures and eight
          option chains on XYZ, settled in USDC. Each run picks up where the last one ended.
        </p>
        <dl className={styles.stats}>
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
        <Endpoints list={endpoints} className={styles.endpointsWide} />
      </section>
      {card}
      <Endpoints list={endpoints} className={styles.endpointsNarrow} />
      <SiteFooter />
    </main>
  );
}
