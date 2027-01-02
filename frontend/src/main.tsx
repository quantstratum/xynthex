import { lazy, StrictMode, Suspense, useEffect, useState, useSyncExternalStore } from 'react';
import { createRoot } from 'react-dom/client';
import {
  AuthRequestError,
  checkSession,
  fetchAuthConfig,
  fetchMe,
  logoutAuth,
  mintGatewayToken,
  mintWhenBack,
  startGuestAccount,
  type AuthPublicConfig,
  type AuthUser,
} from './client/auth';
import { SessionTokens, type MintedToken } from './client/gatewayToken';
import { MarketClient } from './client/market';
import { OrdersClient } from './client/orders';
import { readStatus } from './client/status';
import { browserSocket, browserTimers, wsUrl } from './client/transport';
import {
  applyTheme,
  followThemeAcrossTabs,
  installPrintTheme,
  readTheme,
  themeStorage,
} from './ui/theme';
import { forgetAdl } from './store/adlBook';
import { About } from './ui/Landing';
import { clearRoute } from './ui/selection';
import { NewVersionNotice } from './ui/newVersion';
import { browserReloadEnv, importOrReload, StaleBuildBoundary } from './ui/staleBuild';
import {
  connectingProps,
  guestLimitText,
  TokenGate,
  type GuestLimit,
  type LoginChoice,
} from './ui/TokenGate';
import { tokenAction } from './ui/tokenStore';
import './ui/tokens.css';

applyTheme(readTheme(themeStorage()), document.documentElement, themeStorage());
followThemeAcrossTabs(window, document.documentElement);
installPrintTheme(
  window,
  document.documentElement,
  typeof window.matchMedia === 'function' ? window.matchMedia('print') : undefined,
);

// The trading screen and its charts load apart from the login screen; a
// chunk gone after a deploy reloads the page once (QA 89).
let appModule: Promise<{ default: typeof import('./ui/App').App }> | null = null;
const loadApp = () =>
  (appModule ??= importOrReload(() => import('./ui/App'), browserReloadEnv()).then((m) => ({
    default: m.App,
  })));
const App = lazy(loadApp);

const TOKEN_KEY = 'xynthex.token';

function readToken(): string | null {
  try {
    return sessionStorage.getItem(TOKEN_KEY);
  } catch {
    return null;
  }
}

interface Clients {
  readonly market: MarketClient;
  readonly orders: OrdersClient;
  readonly token: string;
  /** Keep the token in this tab's sessionStorage once the gateway welcomed it. */
  readonly remember: boolean;
  /** A cookie session's renewable gateway token (QA 45); `null` for a pasted token. */
  readonly session: SessionTokens | null;
}

/** The wall clock for the token's life: a tab asleep for minutes must see them pass. */
const wallTimers = { ...browserTimers, now: () => Date.now() };

/** A cookie session's gateway token, renewed from the session cookie until the user leaves. */
function sessionTokens(minted: MintedToken): SessionTokens {
  return new SessionTokens(minted, {
    mint: mintGatewayToken,
    session: checkSession,
    timers: wallTimers,
  });
}

function connect(
  token: string,
  choice: LoginChoice | null,
  apiOrigin = '',
  session: SessionTokens | null = null,
): Clients {
  const options = {
    url: wsUrl(location, apiOrigin),
    token,
    ...(session === null ? {} : { tokens: session }),
    socket: browserSocket,
    timers: browserTimers,
    // During a seal both streams wait for the status, not the backoff.
    readStatus: () => readStatus(undefined, undefined, apiOrigin),
  };
  // Two connections: a slow market data stream must not close the order
  // session (gateway.md 13.8.1).
  const market = new MarketClient(options);
  const orders = new OrdersClient(options);
  // The order stream's session open carries no time: Account events date it by the market's clock.
  orders.account.setSimClock(() => market.store.simulatedTime());
  // A new run seen on the market stream ends the orders side's ended state at once.
  market.onNewRun((runId) => {
    orders.newRun(runId);
  });
  // Connect is the explicit action that opens the order session;
  // a reload with a remembered token opens none until the user asks.
  if (choice !== null) orders.openSessionOnWelcome(choice.cod);
  // The screen loads while the streams connect; a failure is the render's to report.
  loadApp().catch(() => undefined);
  market.start();
  orders.start();
  return { market, orders, token, remember: choice?.remember ?? true, session };
}

/**
 * Connect a cookie session (guest or Google): a gateway token minted from
 * the session cookie, renewed for every later hello. `null` when
 * `aborted` says the page moved on meanwhile.
 */
async function connectCookie(
  user: AuthUser,
  apiOrigin: string,
  aborted: () => boolean = () => false,
  onWait: () => void = () => undefined,
): Promise<Clients | null> {
  const minted = await mintWhenBack(aborted, onWait);
  if (aborted()) return null;
  return connect(
    minted.token,
    { remember: false, cod: user.cancelOnDisconnect ? 'on' : 'off' },
    apiOrigin,
    sessionTokens(minted),
  );
}

/** Close both streams and end a cookie session's renewals. */
function stopClients(c: Clients | null): void {
  c?.market.stop();
  c?.orders.stop();
  c?.session?.stop();
}

/** The login's note when `/auth/me` says the cookie session is gone. */
const SESSION_ENDED = 'Your session has ended: start a temporary account or sign in again.';

function forgetToken(): void {
  try {
    sessionStorage.removeItem(TOKEN_KEY);
  } catch {
    // Nothing kept, then.
  }
}

function keepToken(token: string): void {
  try {
    sessionStorage.setItem(TOKEN_KEY, token);
  } catch {
    // Memory only, then.
  }
}

// Built once, outside React (O10 of !103): StrictMode calls state
// initialisers twice, which would open two pairs of connections.
const initialToken = readToken();
const initialClients = initialToken === null ? null : connect(initialToken, null);

/** The login's button that resumes a kept cookie session after a Cancel. */
export function resumeLabel(user: AuthUser): string {
  return user.kind === 'guest'
    ? `Resume temporary account ${String(user.accountId)}`
    : `Continue as ${user.email ?? `account ${String(user.accountId)}`}`;
}

/** What the login says when a log out is not confirmed (QA N61). */
export function logoutFailed(user: AuthUser): string {
  return user.kind === 'guest'
    ? `Temporary account ${String(user.accountId)} was not deleted: the service did not confirm the log out. It is still open in this browser, and a reload enters it again.`
    : `You are still signed in as ${user.email ?? `account ${String(user.accountId)}`}: the service did not confirm the log out. A reload enters the account again.`;
}

export function Root() {
  const [clients, setClients] = useState<Clients | null>(initialClients);
  const [authConfig, setAuthConfig] = useState<AuthPublicConfig | null>(null);
  const [authUser, setAuthUser] = useState<AuthUser | null>(null);
  const [authBusy, setAuthBusy] = useState(false);
  const [authError, setAuthError] = useState<string | null>(null);
  // The service refused one more temporary account from this network (T15).
  const [guestLimit, setGuestLimit] = useState<GuestLimit | null>(null);
  // Until /auth/config answers, the login keeps room for its sign-in buttons.
  const [authLoaded, setAuthLoaded] = useState(false);
  // A Cancel on the connecting card kept the cookie session: the login
  // offers to resume it.
  const [resumable, setResumable] = useState(false);
  // A log out on its way, or not confirmed: the cookie session may stand.
  const [logout, setLogout] = useState<'sending' | 'failed' | null>(null);

  useEffect(() => {
    const ctrl = new AbortController();
    const isAborted = (): boolean => ctrl.signal.aborted;
    void Promise.all([fetchAuthConfig(), fetchMe()]).then(async ([cfg, user]) => {
      if (isAborted()) return;
      setAuthConfig(cfg);
      setAuthLoaded(true);
      if (user === null) return;
      setAuthUser(user);
      if (initialClients !== null) return;
      try {
        const next = await connectCookie(user, cfg?.apiOrigin ?? '', isAborted, () => {
          // The account is there: the login says it goes on, and offers no other.
          setAuthBusy(true);
          setResumable(true);
        });
        if (next === null) return;
        setAuthBusy(false);
        setResumable(false);
        setClients(next);
      } catch (e) {
        if (!isAborted()) {
          setAuthBusy(false);
          setResumable(true);
          setAuthError(e instanceof Error ? e.message : 'Failed to start trading session');
        }
      }
    });
    return () => {
      ctrl.abort();
    };
  }, []);

  useSyncExternalStore(
    (l) => clients?.market.store.subscribe('connection', l) ?? (() => undefined),
    () => clients?.market.store.version('connection') ?? 0,
  );
  const error = clients?.market.fatal() ?? null;
  const welcome = clients?.market.welcomeMessage() ?? null;
  // The token is kept only once the gateway welcomed it, and forgotten when
  // it refuses it for good: a reload never resends a rejected token.
  useEffect(() => {
    if (clients === null) return;
    const action = tokenAction(error, welcome !== null, clients.remember);
    if (action === 'keep') keepToken(clients.token);
    else if (action === 'forget') forgetToken();
  }, [clients, error, welcome]);
  // A cookie session's token: renewed at once when the tab shows again
  // (timers of a hidden tab are throttled), and the login only when
  // `/auth/me` says the session is gone.
  useEffect(() => {
    const session = clients?.session ?? null;
    if (session === null) return;
    const onVisibility = () => {
      if (document.visibilityState === 'visible') session.visible();
    };
    document.addEventListener('visibilitychange', onVisibility);
    const off = session.onGone(() => {
      stopClients(clients);
      forgetToken();
      setAuthUser(null);
      setClients(null);
      setAuthError(SESSION_ENDED);
    });
    return () => {
      document.removeEventListener('visibilitychange', onVisibility);
      off();
    };
  }, [clients]);
  const leave = () => {
    // What the account held does not stay in this browser.
    const account = clients?.orders.accountId() ?? null;
    if (account !== null) forgetAdl(account);
    stopClients(clients);
    // Forget the token too: a reload must not connect again on its own.
    forgetToken();
    // And the route: the next session starts on the default screen, not on
    // an instrument this one chose.
    clearRoute(history, location);
    if (authUser !== null) endSession();
    setClients(null);
  };
  // The account is gone only when the service says so (QA N61).
  const endSession = () => {
    setLogout('sending');
    setResumable(false);
    setAuthError(null);
    void logoutAuth().then((done) => {
      setLogout(done ? null : 'failed');
      setResumable(!done);
      if (done) setAuthUser(null);
    });
  };
  // Cancel on the connecting card stops connecting, nothing more: it never
  // ends the cookie session (a guest's logout deletes the account, with no
  // confirm here), so the login can resume it. Logging out is the account
  // menu's, which asks first for a guest.
  const cancel = () => {
    stopClients(clients);
    forgetToken();
    setClients(null);
    setResumable(authUser !== null);
  };
  const handleGuestLogin = () => {
    // A new account would leave the one still open behind, never deleted
    // (QA N72): it is logged out first, and the warning stays if it cannot.
    const pending = logout === 'failed';
    setLogout(pending ? 'sending' : null);
    setResumable(false);
    setAuthBusy(true);
    setAuthError(null);
    setGuestLimit(null);
    let made = false;
    void (pending ? logoutAuth() : Promise.resolve(true))
      .then(async (done) => {
        if (!done) {
          setLogout('failed');
          setResumable(true);
          return;
        }
        setLogout(null);
        const user = await startGuestAccount();
        setAuthUser(user);
        // Should the token fail, the login resumes this account (QA N87).
        made = true;
        const next = await connectCookie(user, authConfig?.apiOrigin ?? '');
        if (next === null) return;
        stopClients(clients);
        setClients(next);
      })
      .catch((e: unknown) => {
        setResumable(made);
        const wait = !made && e instanceof AuthRequestError ? e.retryAfter : undefined;
        if (wait === null) {
          setAuthError(guestLimitText(null, authConfig?.googleEnabled === true));
          return;
        }
        if (wait !== undefined) {
          setGuestLimit({ seconds: wait, until: Date.now() + wait * 1000 });
          return;
        }
        setAuthError(e instanceof Error ? e.message : 'Failed to create guest account');
      })
      .finally(() => {
        setAuthBusy(false);
      });
  };
  // "Try again" of a cookie session refused for good: a new token from the
  // session cookie, never a paste; the login only when the session is gone.
  const renewSession = () => {
    setLogout(null);
    setResumable(false);
    setAuthBusy(true);
    setAuthError(null);
    void (async () => {
      const user = await fetchMe();
      if (user === null) {
        if ((await checkSession()) === 'gone') {
          stopClients(clients);
          setAuthUser(null);
          setClients(null);
          setAuthError(SESSION_ENDED);
          return;
        }
        throw new Error('The sign in service did not answer: try again in a moment.');
      }
      setAuthUser(user);
      const next = await connectCookie(user, authConfig?.apiOrigin ?? '');
      if (next === null) return;
      stopClients(clients);
      setClients(next);
    })()
      .catch((e: unknown) => {
        // Shown only while an account is known.
        setResumable(true);
        setAuthError(e instanceof Error ? e.message : 'Failed to renew the trading session');
      })
      .finally(() => {
        setAuthBusy(false);
      });
  };
  if (clients === null || error !== null || welcome === null) {
    // A token this tab was welcomed with, refused on a reconnect: the run's
    // session ended (expired or revoked), not a mistyped paste.
    const sessionCod = clients?.orders.account.sessionCod() ?? null;
    const revoked =
      error === 'NotAuthorized' && welcome !== null
        ? {
            hadSession: clients?.orders.hadSession() ?? false,
            cod: sessionCod === 'on' || sessionCod === 'off' ? sessionCod : null,
          }
        : null;
    return (
      <>
        <TokenGate
          error={error}
          sentProtocol={clients?.market.mismatchProtocol() ?? null}
          revoked={revoked}
          connecting={clients !== null}
          {...connectingProps(clients?.market ?? null)}
          onCancel={cancel}
          onRenew={clients?.session != null ? renewSession : undefined}
          resume={
            resumable && clients === null && authUser !== null
              ? { label: resumeLabel(authUser), onResume: renewSession }
              : undefined
          }
          logout={
            logout === null || authUser === null
              ? undefined
              : logout === 'sending'
                ? { sending: true, text: 'Logging out…' }
                : { sending: false, text: logoutFailed(authUser), onRetry: endSession }
          }
          authConfig={authConfig}
          authLoading={!authLoaded}
          onGuestLogin={
            // An account made but not entered yet: resumed, never left for
            // another one (QA N87).
            resumable && authUser?.kind === 'guest' && (authError !== null || authBusy)
              ? undefined
              : handleGuestLogin
          }
          authBusy={authBusy}
          authError={authError}
          guestLimit={guestLimit}
          onToken={(token, choice) => {
            setLogout(null);
            setResumable(false);
            stopClients(clients);
            setClients(connect(token, choice, authConfig?.apiOrigin ?? ''));
          }}
        />
        <About />
      </>
    );
  }
  return (
    <StaleBuildBoundary>
      {/* Until the screen has loaded the login stays, at its last step (QA N139). */}
      <Suspense
        fallback={
          <>
            <TokenGate
              error={null}
              connecting
              {...connectingProps(clients.market)}
              onCancel={cancel}
              authConfig={authConfig}
              onToken={() => undefined}
            />
            <About />
          </>
        }
      >
        <App
          market={clients.market}
          orders={clients.orders}
          onLogout={leave}
          authUser={authUser}
          authConfig={authConfig}
          onAuthUserChange={setAuthUser}
        />
      </Suspense>
    </StaleBuildBoundary>
  );
}

const root = document.getElementById('root');
if (root) {
  createRoot(root).render(
    <StrictMode>
      <Root />
      <NewVersionNotice />
    </StrictMode>,
  );
}
