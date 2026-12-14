import { lazy, StrictMode, Suspense, useEffect, useState, useSyncExternalStore } from 'react';
import { createRoot } from 'react-dom/client';
import {
  fetchAuthConfig,
  fetchMe,
  logoutAuth,
  mintGatewayToken,
  startGuestAccount,
  type AuthPublicConfig,
  type AuthUser,
} from './client/auth';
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
import { clearRoute } from './ui/selection';
import { connectingProps, TokenGate, type LoginChoice } from './ui/TokenGate';
import { tokenAction } from './ui/tokenStore';
import './ui/tokens.css';

applyTheme(readTheme(themeStorage()), document.documentElement, themeStorage());
followThemeAcrossTabs(window, document.documentElement);
installPrintTheme(
  window,
  document.documentElement,
  typeof window.matchMedia === 'function' ? window.matchMedia('print') : undefined,
);

// The trading screen and its charts load apart from the login screen.
const App = lazy(() => import('./ui/App').then((m) => ({ default: m.App })));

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
}

function connect(token: string, choice: LoginChoice | null, apiOrigin = ''): Clients {
  const options = {
    url: wsUrl(location, apiOrigin),
    token,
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
  market.start();
  orders.start();
  return { market, orders, token, remember: choice?.remember ?? true };
}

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

function Root() {
  const [clients, setClients] = useState<Clients | null>(initialClients);
  const [authConfig, setAuthConfig] = useState<AuthPublicConfig | null>(null);
  const [authUser, setAuthUser] = useState<AuthUser | null>(null);
  const [authBusy, setAuthBusy] = useState(false);
  const [authError, setAuthError] = useState<string | null>(null);
  // Until /auth/config answers, the login keeps room for its sign-in buttons.
  const [authLoaded, setAuthLoaded] = useState(false);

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
        const minted = await mintGatewayToken();
        if (isAborted()) return;
        setClients(
          connect(
            minted.token,
            { remember: false, cod: user.cancelOnDisconnect ? 'on' : 'off' },
            cfg?.apiOrigin ?? '',
          ),
        );
      } catch (e) {
        if (!isAborted()) {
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
  const leave = () => {
    clients?.market.stop();
    clients?.orders.stop();
    // Forget the token too: a reload must not connect again on its own.
    forgetToken();
    // And the route: the next session starts on the default screen, not on
    // an instrument this one chose.
    clearRoute(history, location);
    if (authUser !== null) {
      void logoutAuth();
      setAuthUser(null);
    }
    setClients(null);
  };
  const handleGuestLogin = () => {
    setAuthBusy(true);
    setAuthError(null);
    void startGuestAccount()
      .then(async (user) => {
        setAuthUser(user);
        const minted = await mintGatewayToken();
        clients?.market.stop();
        clients?.orders.stop();
        setClients(
          connect(
            minted.token,
            { remember: false, cod: user.cancelOnDisconnect ? 'on' : 'off' },
            authConfig?.apiOrigin ?? '',
          ),
        );
      })
      .catch((e: unknown) => {
        setAuthError(e instanceof Error ? e.message : 'Failed to create guest account');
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
      <TokenGate
        error={error}
        sentProtocol={clients?.market.mismatchProtocol() ?? null}
        revoked={revoked}
        connecting={clients !== null}
        {...connectingProps(clients?.market ?? null)}
        onCancel={leave}
        authConfig={authConfig}
        authLoading={!authLoaded}
        onGuestLogin={handleGuestLogin}
        authBusy={authBusy}
        authError={authError}
        onToken={(token, choice) => {
          clients?.market.stop();
          clients?.orders.stop();
          setClients(connect(token, choice, authConfig?.apiOrigin ?? ''));
        }}
      />
    );
  }
  return (
    <Suspense fallback={null}>
      <App
        market={clients.market}
        orders={clients.orders}
        onLogout={leave}
        authUser={authUser}
        authConfig={authConfig}
        onAuthUserChange={setAuthUser}
      />
    </Suspense>
  );
}

const root = document.getElementById('root');
if (root) {
  createRoot(root).render(
    <StrictMode>
      <Root />
    </StrictMode>,
  );
}
