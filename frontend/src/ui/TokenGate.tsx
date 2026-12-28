import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type RefObject,
  type SyntheticEvent,
} from 'react';
import { gatewayReason, isRunEndFault, type Handshake } from '../client/connection';
import type { MarketClient } from '../client/market';
import { PROTOCOL_VERSION } from '../wire/messages';
import type { Cod } from '../wire/orders';
import { GoogleG } from './GoogleG';
import { Icon } from './Icon';
import { Endpoints, venueEndpoints } from './Endpoints';
import { Pitch } from './Landing';
import { LoginBackdrop } from './LoginBackdrop';
import { readStatus, type StatusRead } from '../client/status';
import { DOCS_URL, SiteFooter } from './SiteFooter';
import type { AuthPublicConfig } from '../client/auth';
import { useDocumentVisible, usePublicStatus } from './hooks';
import { PreviousRunNote, RunVerificationMark, verificationNote, waitingText } from './PreviousRun';
import { PHASE_LABEL, RunStatePill, shortRunId, statusPillPhase } from './RunPill';
import styles from './App.module.css';
import ui from './ui.module.css';

export { venueEndpoints, type Endpoint } from './Endpoints';

/** The token was refused because the two sides speak different protocols (13.8.1). */
const isMismatch = (reason: string): boolean => reason === 'Unsupported';

/** The gateway refused this token (13.8.1); any other reason is not about the token. */
const isTokenRefused = (reason: string): boolean => reason === 'NotAuthorized';

/** Why the connecting card tries again, or `null` when the run only ended. */
function retryCause(fault: string | null): string | null {
  if (fault === null || fault === 'no welcome' || fault.startsWith('stale:'))
    return 'The gateway did not answer.';
  if (isRunEndFault(fault)) return null;
  const reason = gatewayReason(fault);
  return reason === null
    ? `The connection failed: ${fault}.`
    : `The gateway gave the reason ${reason}.`;
}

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

/** How long a sign in runs before the card says it still does. */
export const SLOW_SIGN_IN_MS = 8_000;

/** "Still connecting": shown once a sign in has run for `SLOW_SIGN_IN_MS` (mounted while it runs). */
function SlowSignIn() {
  const [slow, setSlow] = useState(false);
  useEffect(() => {
    const t = setTimeout(() => {
      setSlow(true);
    }, SLOW_SIGN_IN_MS);
    return () => {
      clearTimeout(t);
    };
  }, []);
  return (
    <span className={slow ? `${ui.caption} ${ui.secondary}` : ui.srOnly} role="status">
      {slow ? 'Still connecting to the venue…' : ''}
    </span>
  );
}

/** One more temporary account was refused: the wait, and when it ends (Unix ms). */
export interface GuestLimit {
  readonly seconds: number;
  readonly until: number;
}

/** What the login says then (T15); `null`: the service did not say how long. */
export function guestLimitText(seconds: number | null, google: boolean): string {
  const wait = seconds === null ? 'a minute' : `${String(seconds)}\u00a0s`;
  return `Too many new temporary accounts from your network. Try again in ${wait}${
    google ? ', or continue with Google' : ''
  }.`;
}

/** The seconds left of `limit`, counted down; 0 with none. */
function useSecondsLeft(limit: GuestLimit | null): number {
  const [clock, setClock] = useState(0);
  useEffect(() => {
    if (limit === null) return;
    const t = setInterval(() => {
      const now = Date.now();
      setClock(now);
      if (now >= limit.until) clearInterval(t);
    }, 250);
    return () => {
      clearInterval(t);
    };
  }, [limit]);
  if (limit === null) return 0;
  // Until the first tick the clock is of before the refusal.
  return Math.max(0, Math.min(limit.seconds, Math.ceil((limit.until - clock) / 1000)));
}

/** A pressed button's words while it works. */
function Working({ children }: { children: string }) {
  return (
    <>
      <span className={styles.working} aria-hidden="true">
        <Icon name="spinner" size={12} />
      </span>
      {children}
    </>
  );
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
  guestLimit = null,
  authLoading = false,
  onRenew,
  resume,
  logout,
}: {
  /** A log out on its way, or one the service did not confirm (QA N61), with its retry. */
  logout?:
    { readonly sending: boolean; readonly text: string; readonly onRetry?: () => void } | undefined;
  /**
   * A cookie session kept after a Cancel on the connecting card: the login
   * resumes it (a new temporary account would leave the old one behind).
   */
  resume?: { readonly label: string; readonly onResume: () => void } | undefined;
  /**
   * A cookie session (guest or Google, QA 45): its gateway token is minted
   * from the session cookie, so "Try again" renews it here instead of
   * asking for a pasted token, and no copy sends the user to the operator.
   */
  onRenew?: (() => void) | undefined;
  /** The auth config has not answered yet: the sign-in buttons hold their place. */
  authLoading?: boolean;
  /** Public auth capabilities from `xynthex-auth`, if deployed. */
  authConfig?: AuthPublicConfig | null;
  /** Create a temporary 24h guest account and connect immediately. */
  onGuestLogin?: (() => void) | undefined;
  /** True while creating a guest account or minting a gateway token. */
  authBusy?: boolean;
  /** Error message from public auth actions. */
  authError?: string | null;
  /** The service refused one more temporary account: the wait it asked for. */
  guestLimit?: GuestLimit | null;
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
  const guestWait = useSecondsLeft(guestLimit);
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
  // Past runs that failed or could not be verified: a mark on the pill, no banner (QA 55).
  const verifyNote = verificationNote(
    publicStatus?.previous,
    publicStatus?.verifyMismatch,
    publicStatus?.verifyUnverifiable,
  );
  const verifyMark = verifyNote === null ? null : <RunVerificationMark note={verifyNote} />;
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
  const reloadButton = useRef<HTMLButtonElement>(null);
  // A refusal brings the form back: the focus goes to the token, not the page.
  // Another version: to Reload, which its reason describes (QA N84).
  useEffect(() => {
    if (error === null) return;
    if (isMismatch(error)) reloadButton.current?.focus();
    else field.current?.focus();
  }, [error]);
  const submit = (e: SyntheticEvent) => {
    e.preventDefault();
    setEditedAfter(null);
    if (token.trim() === '' && error !== null && onRenew !== undefined) {
      // A cookie session refused: renew its token, nothing to paste.
      onRenew();
      return;
    }
    if (token.trim() === '') {
      setEmpty(true);
      field.current?.focus();
      return;
    }
    setEmpty(false);
    onToken(token.trim(), { remember, cod: cod ? 'on' : 'off' });
  };

  // The card changes under the focus (a press goes on to the connecting
  // card, a Cancel or a failure comes back): it follows, never to the page
  // (QA N143). Not on a first form, which nobody pressed, nor when a
  // reload finds an account to resume; a card new with that offer comes
  // from a Cancel (QA N144).
  const cardRef = useRef<HTMLElement>(null);
  const stage = connecting && error === null ? 'connecting' : 'form';
  const resumes = resume !== undefined;
  const staged = useRef<string | null>(null);
  const used = useRef(false);
  useEffect(() => {
    const on = () => {
      used.current = true;
    };
    document.addEventListener('focusin', on);
    return () => {
      document.removeEventListener('focusin', on);
    };
  }, []);
  useEffect(() => {
    const key = `${stage} ${String(resumes)}`;
    const before = staged.current;
    staged.current = key;
    if (before === key || (before === null && stage === 'form' && !resumes)) return;
    if (before === 'form false' && stage === 'form' && !used.current) return;
    if (document.activeElement !== document.body) return;
    if (stage === 'connecting') cardRef.current?.focus({ preventScroll: true });
    else cardRef.current?.querySelector<HTMLElement>('[data-sign-in]')?.focus();
  }, [stage, resumes]);

  let card;
  if (error !== null && isMismatch(error)) {
    card = (
      <section className={styles.card} data-state="mismatch" aria-label="reload needed">
        <span className={`${ui.overline} ${ui.muted}`}>Reload needed</span>
        <p id="reload-why" className={styles.cardText}>
          {/* A venue behind the page (a release half out) is not said to be ahead of it. */}
          {sentProtocol !== null && sentProtocol < PROTOCOL_VERSION
            ? 'This page and the venue it connects to are of different versions.'
            : 'This page is older than the venue it connects to.'}{' '}
          Reload to get the current version.
        </p>
        <button
          ref={reloadButton}
          type="button"
          aria-describedby="reload-why"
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
    // The welcome is what accepts the token, and it names the run.
    const welcomed = handshake === 'welcomed';
    const steps: [boolean, string][] = [
      [socket, 'Connected'],
      [welcomed, 'Signed in'],
      [welcomed, 'Run found'],
      [false, 'Instruments'],
    ];
    const now = steps.findIndex(([d]) => !d);
    const cause = retryCause(fault);
    const again = fault !== null || attempt > 0;
    const tries = `attempt ${String(Math.max(1, attempt))}`;
    card = (
      <section
        ref={cardRef}
        tabIndex={-1}
        className={styles.card}
        data-state="connecting"
        aria-label="connecting"
      >
        <span className={`${ui.overline} ${ui.muted}`}>Connecting</span>
        <ol className={styles.steps}>
          {/* The marks and words of the run's starting card: never the color alone (QA N83). */}
          {steps.map(([done, label], n) => (
            <li key={label} data-step={done ? 'done' : n === now ? 'now' : 'todo'}>
              <span className={styles.stepMark} aria-hidden="true">
                {done ? '✓' : n === now ? '•' : '·'}
              </span>
              {label}
              <span className={ui.srOnly}>
                {done ? ' (done)' : n === now ? ' (in progress)' : ' (to do)'}
              </span>
            </li>
          ))}
        </ol>
        {/* Said once an attempt: the countdown ticks outside the live region (QA N85). */}
        <span className={ui.srOnly} role="status">
          {again ? `Retrying, ${tries}.${cause === null ? '' : ` ${cause}`}` : ''}
        </span>
        {again && (
          <div className={`${ui.notice} ${ui.caption}`} role="group" aria-label="retrying">
            <span>
              {retryAt === null
                ? 'Retrying'
                : `Retrying in ${String(Math.max(0, Math.ceil((retryAt - clock) / 1000)))} s`}
              {` · ${tries}`}
              {cause !== null && (
                <>
                  <br />
                  <span className={ui.secondary}>{cause}</span>
                </>
              )}
            </span>
          </div>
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
    // A cookie session's refusal: its token is renewed, never pasted.
    const cookie = onRenew !== undefined;
    // One primary action on the card: the first that applies.
    const primary =
      logout?.onRetry !== undefined
        ? 'logout'
        : rejected
          ? 'connect'
          : resume !== undefined
            ? 'resume'
            : authLoading || (authConfig?.guestEnabled === true && onGuestLogin !== undefined)
              ? 'guest'
              : 'connect';
    const look = (action: typeof primary) =>
      `${ui.button} ${ui.block} ${ui.large}${action === primary ? '' : ` ${ui.secondaryButton}`}`;
    card = (
      <form
        ref={cardRef as RefObject<HTMLFormElement | null>}
        className={styles.card}
        data-state={rejected ? 'rejected' : 'idle'}
        onSubmit={submit}
        aria-label="connect"
      >
        <div className={styles.cardHead}>
          <h2 className={`${ui.title} ${styles.cardTitle}`}>Connect to the market</h2>
          <p>Start with a temporary account, sign in with Google, or paste an API key.</p>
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
        {logout !== undefined && (
          <div className={ui.field}>
            <span
              className={logout.sending ? ui.caption : `${ui.caption} ${styles.error}`}
              role={logout.sending ? 'status' : 'alert'}
            >
              {logout.text}
            </span>
            {logout.onRetry !== undefined && (
              <button
                type="button"
                className={look('logout')}
                disabled={authBusy}
                onClick={logout.onRetry}
              >
                Log out again
              </button>
            )}
          </div>
        )}
        {resume !== undefined && (
          <div className={ui.field}>
            <button
              type="button"
              className={look('resume')}
              data-sign-in
              // Not `disabled` while it works: that drops the focus (QA N143).
              aria-disabled={authBusy}
              data-shut={authBusy || undefined}
              aria-busy={authBusy}
              onClick={() => {
                if (!authBusy) resume.onResume();
              }}
            >
              {authBusy ? <Working>Resuming…</Working> : resume.label}
            </button>
            {authBusy && <SlowSignIn />}
          </div>
        )}
        {(authLoading ||
          (authConfig !== null && (authConfig.googleEnabled || authConfig.guestEnabled))) && (
          // While the auth config loads, both buttons hold their place
          // (disabled), so the card does not jump under the pointer.
          <div className={ui.field} aria-busy={authLoading}>
            {(authLoading || (authConfig?.guestEnabled === true && onGuestLogin !== undefined)) && (
              <button
                type="button"
                className={look('guest')}
                {...(resume === undefined ? { 'data-sign-in': true } : {})}
                disabled={authLoading || logout?.sending === true}
                aria-disabled={authBusy || guestWait > 0}
                data-shut={authBusy || guestWait > 0 || undefined}
                aria-busy={authBusy}
                onClick={() => {
                  if (!authBusy && guestWait === 0) onGuestLogin?.();
                }}
              >
                {authBusy ? (
                  <Working>Creating account…</Working>
                ) : (
                  'Continue with Temporary Account (24h)'
                )}
              </button>
            )}
            {authBusy && resume === undefined && <SlowSignIn />}
            {(authLoading || (authBusy && authConfig?.googleEnabled === true)) && (
              <button
                type="button"
                className={`${ui.button} ${ui.block} ${ui.large} ${styles.googleButton}`}
                disabled
              >
                <GoogleG />
                Continue with Google
              </button>
            )}
            {!authLoading && !authBusy && authConfig?.googleEnabled === true && (
              <a
                href="/auth/google/login"
                className={`${ui.button} ${ui.block} ${ui.large} ${styles.googleButton}`}
              >
                <GoogleG />
                Continue with Google
              </a>
            )}
            <span className={`${ui.caption} ${ui.muted}`}>
              Temporary accounts expire on logout or after 24 hours of inactivity. To come back to
              one later, create an API key in its Account settings and paste it below.
            </span>
            {authError !== null && (
              <span className={`${ui.caption} ${styles.error}`} role="alert">
                {authError}
              </span>
            )}
            {guestLimit !== null && guestWait > 0 && (
              // Said once, with the first seconds: the count is only seen.
              <>
                <span className={ui.srOnly} role="alert">
                  {guestLimitText(guestLimit.seconds, authConfig?.googleEnabled === true)}
                </span>
                <span className={`${ui.caption} ${styles.error}`} aria-hidden="true">
                  {guestLimitText(guestWait, authConfig?.googleEnabled === true)}
                </span>
              </>
            )}
            <span className={ui.srOnly} role="status">
              {guestLimit !== null && guestWait === 0 ? 'You can try again now.' : ''}
            </span>
            <span className={styles.orRule}>or use an API key</span>
          </div>
        )}
        <div className={ui.field}>
          <span className={ui.fieldLabel}>
            <label htmlFor="token">API key</label>
            <button
              type="button"
              className={styles.paste}
              disabled={authBusy}
              title={
                canReadClipboard()
                  ? 'Paste the API key from the clipboard'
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
              disabled={authBusy}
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
              aria-label={shown ? 'hide API key' : 'show API key'}
              title={shown ? 'Hide the API key' : 'Show the API key'}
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
              : 'We find your account from the key.'}
          </span>
          {empty && (
            <span id="token-empty" className={`${ui.caption} ${styles.error}`} role="alert">
              Paste your API key.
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
                  ? cookie
                    ? 'Session token refused'
                    : 'Session ended'
                  : tokenRefused
                    ? 'API key not accepted'
                    : 'Connection refused'}
              </strong>
              <br />
              <span className={`${ui.caption} ${ui.secondary}`}>
                {tokenRefused && revoked !== null ? (
                  <>
                    {cookie
                      ? "Your session's token was refused when reconnecting, and so was a renewed one."
                      : 'Your API key was refused when reconnecting: it has expired or was revoked.'}{' '}
                    {revoked.hadSession
                      ? revoked.cod === 'on'
                        ? 'Your order session has ended; with Cancel on disconnect on, the venue cancels your resting orders. '
                        : revoked.cod === 'off'
                          ? 'Your order session has ended; Cancel on disconnect was off, so your resting orders stay. '
                          : 'Your order session has ended; if Cancel on disconnect was on, the venue cancels your resting orders. '
                      : ''}
                    {cookie
                      ? 'Try again to renew it from your sign in.'
                      : 'Paste a new one, or ask the operator for a token.'}
                  </>
                ) : (
                  <>
                    {tokenRefused
                      ? cookie
                        ? "The venue did not accept your session's token. Try again to renew it."
                        : 'The venue did not accept this API key. Check it, or ask the operator for a new one.'
                      : `The gateway gave the reason ${error}; the key may still be good.`}
                  </>
                )}
              </span>
            </span>
          </div>
        )}
        <label
          className={ui.checkbox}
          title="A pasted key only: kept in this tab's sessionStorage, so a reload reconnects with it; gone when the tab closes, and never written to localStorage. A temporary or Google account stays signed in through its browser cookie instead, also after the tab closes"
        >
          <input
            type="checkbox"
            checked={remember}
            disabled={authBusy}
            onChange={(e) => {
              setRemember(e.target.checked);
            }}
          />
          Remember the pasted key in this tab until it closes
        </label>
        <label
          className={ui.checkbox}
          title="The order session opens when you connect; with COD on, the venue cancels your resting orders when that session closes"
        >
          <input
            type="checkbox"
            checked={cod}
            disabled={authBusy}
            onChange={(e) => {
              setCod(e.target.checked);
            }}
          />
          Cancel my orders if I disconnect (COD)
        </label>
        <button type="submit" className={look('connect')} disabled={authBusy}>
          {rejected && cookie && authBusy
            ? 'Renewing the session…'
            : rejected
              ? 'Try again'
              : 'Connect'}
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
              mark={verifyMark}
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
      </form>
    );
  }

  const endpoints = venueEndpoints(location, authConfig);
  return (
    <main className={styles.gatePage}>
      <LoginBackdrop />
      <Pitch endpoints={endpoints} />
      {card}
      <Endpoints list={endpoints} className={styles.endpointsNarrow} docs={DOCS_URL} />
      <SiteFooter />
    </main>
  );
}
