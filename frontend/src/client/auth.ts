import type { SessionCheck } from './gatewayToken';

/** Public endpoints and login capabilities advertised by `xynthex-auth`. */
export interface AuthPublicConfig {
  readonly googleEnabled: boolean;
  readonly guestEnabled: boolean;
  readonly apiOrigin: string;
  readonly fixEndpoint: string;
  readonly sbeOeEndpoint: string;
  readonly sbeMdEndpoint: string;
}

export type AccountRole = 'retail' | 'market_maker' | 'admin';

/** Signed-in user profile returned by `GET /auth/me`. */
export interface AuthUser {
  readonly id: string;
  readonly accountId: number;
  readonly senderCompId: string;
  readonly kind: 'google' | 'guest';
  readonly email: string | null;
  readonly displayName: string | null;
  readonly role: AccountRole;
  readonly cancelOnDisconnect: boolean;
  readonly isAdmin: boolean;
  readonly expiresAt: number | null;
}

/**
 * What an API key may do (issue #25): `trade` the trading APIs (REST, WS,
 * FIX and SBE), `account` the account routes (read the account, list,
 * create and revoke keys, deposit, change the profile and COD).
 */
export type KeyScope = 'trade' | 'account';

/** Stored API key metadata returned by `GET /auth/api-keys`. */
export interface ApiKeyInfo {
  readonly id: string;
  readonly label: string;
  /** The start of the token: the encoded claims, the same for every key of an account. */
  readonly prefix: string;
  /** The token's last four characters, to tell keys apart; empty for a key minted before it was kept. */
  readonly suffix: string;
  readonly role: AccountRole;
  /** What the key may do; a key minted before scopes is `['trade']`. */
  readonly scopes: readonly KeyScope[];
  readonly expires_at: number;
  readonly created_at: number;
}

/** Newly minted API key response (plaintext `token` is returned once). */
export interface CreatedApiKey {
  readonly key: ApiKeyInfo;
  readonly token: string;
  readonly senderCompId: string;
  /** The key ends before the lifetime asked (past the minting key's or the guest's end). */
  readonly capped?: boolean;
}

/** Admin-managed liquidity bot population. */
export interface AdminBotConfig {
  readonly makers: number;
  readonly takers: number;
  readonly updated_at: number;
}

/**
 * A request to the auth service that failed, in words for the user (QA
 * N66). `unsure`: no answer of the service itself came back, so what was
 * asked may have been done.
 */
export class AuthRequestError extends Error {
  constructor(
    message: string,
    readonly unsure = false,
    /** On a 429, the seconds until the next try, or `null` when the service does not say them. */
    readonly retryAfter?: number | null,
  ) {
    super(message);
    this.name = 'AuthRequestError';
  }
}

/** How long a request waits for its answer. */
export const AUTH_TIMEOUT_MS = 15_000;

/** One request to the auth service, given up after `AUTH_TIMEOUT_MS`. */
async function request<T>(url: string, init: RequestInit, read: (res: Response) => Promise<T>) {
  const ctrl = new AbortController();
  const timer = setTimeout(() => {
    ctrl.abort();
  }, AUTH_TIMEOUT_MS);
  try {
    return await read(
      await fetch(url, { ...init, credentials: 'same-origin', signal: ctrl.signal }),
    );
  } catch (e) {
    if (e instanceof AuthRequestError) throw e;
    // The browser's own words ("Failed to fetch") say nothing to the user.
    throw new AuthRequestError(
      'The service did not answer. Check your connection and try again.',
      true,
    );
  } finally {
    clearTimeout(timer);
  }
}

/** An answer's JSON, or an `AuthRequestError`: a proxy's error page is not JSON. */
async function readJson<T>(res: Response): Promise<T> {
  const text = await res.text();
  let data: (T & { error?: unknown }) | null;
  try {
    data = JSON.parse(text) as (T & { error?: unknown }) | null;
  } catch {
    data = null;
  }
  if (res.status === 429) {
    const wait = res.headers.get('Retry-After') ?? '';
    const seconds = /^\d{1,5}$/.test(wait)
      ? Array.from(wait).reduce((n, c) => n * 10 + c.charCodeAt(0) - 48, 0)
      : null;
    throw new AuthRequestError(
      `Too many requests. Try again in ${seconds === null ? 'a moment' : `${String(seconds)} s`}.`,
      false,
      seconds,
    );
  }
  if (!res.ok) {
    // The proxy's own answer while the service is down, as at a release (QA N87).
    if (res.status >= 500 && data?.error === 'gateway unavailable') {
      throw new AuthRequestError(
        'The venue does not answer: it may be restarting. Try again in a few seconds.',
        true,
      );
    }
    if (typeof data?.error === 'string') throw new AuthRequestError(data.error);
    throw new AuthRequestError(
      `The service is not available (HTTP ${String(res.status)}). Try again in a moment.`,
      res.status >= 500,
    );
  }
  if (data === null) {
    throw new AuthRequestError('The service sent an answer this page cannot read.', true);
  }
  return data;
}

const requestJson = <T>(url: string, init: RequestInit = {}): Promise<T> =>
  request(url, init, (res) => readJson<T>(res));

/** Reads public auth capabilities, or `null` when `xynthex-auth` is not deployed. */
export async function fetchAuthConfig(): Promise<AuthPublicConfig | null> {
  try {
    const res = await fetch('/auth/config', { credentials: 'same-origin' });
    if (!res.ok) return null;
    return (await res.json()) as AuthPublicConfig;
  } catch {
    return null;
  }
}

/**
 * Whether the cookie session still stands: `GET /auth/me` answered 200
 * (`active`), 401 or 403 (`gone`); a network failure or another status
 * says nothing (`unknown`), so it never sends the user to the login.
 */
export async function checkSession(): Promise<SessionCheck> {
  try {
    const res = await fetch('/auth/me', { credentials: 'same-origin' });
    if (res.ok) return 'active';
    return res.status === 401 || res.status === 403 ? 'gone' : 'unknown';
  } catch {
    return 'unknown';
  }
}

/** Reads the current cookie-authenticated user, or `null` when signed out. */
export async function fetchMe(): Promise<AuthUser | null> {
  try {
    const res = await fetch('/auth/me', { credentials: 'same-origin' });
    if (!res.ok) return null;
    return (await res.json()) as AuthUser;
  } catch {
    return null;
  }
}

/** Creates an ephemeral 24-hour guest account and sets the session cookie. */
export async function startGuestAccount(): Promise<AuthUser> {
  return requestJson<AuthUser>('/auth/guest', { method: 'POST' });
}

/**
 * Ends the web session; deletes temporary guest accounts immediately.
 * `false` when the session still stands, or nothing says it does not (QA
 * N61): the cookie would open the account again on a reload.
 */
export async function logoutAuth(): Promise<boolean> {
  try {
    await requestJson<{ ok: boolean }>('/auth/logout', { method: 'POST' });
    return true;
  } catch {
    // Done, perhaps, with its answer lost.
    return (await checkSession()) === 'gone';
  }
}

/** Mints a short-lived Ed25519 gateway bearer token for the signed-in user. */
export async function mintGatewayToken(): Promise<{
  readonly token: string;
  readonly accountId: number;
  readonly senderCompId: string;
  readonly expiresAt: number;
}> {
  return requestJson('/auth/gateway-token', { method: 'POST' });
}

/** How often, and for how long, a token no service answered for is asked again. */
const MINT_RETRY_MS = 1_000;
const MINT_RETRY_FOR_MS = 20_000;

/**
 * `mintGatewayToken`, asked again while nothing answers: a venue that
 * restarts is back in seconds (QA N87). `onWait` is called at the first
 * failure; `aborted` ends it.
 */
export async function mintWhenBack(
  aborted: () => boolean,
  onWait: () => void,
): Promise<Awaited<ReturnType<typeof mintGatewayToken>>> {
  const until = Date.now() + MINT_RETRY_FOR_MS;
  for (let first = true; ; first = false) {
    try {
      return await mintGatewayToken();
    } catch (e) {
      const again = e instanceof AuthRequestError && e.unsure && Date.now() < until;
      if (!again || aborted()) throw e;
      if (first) onWait();
      await new Promise((r) => setTimeout(r, MINT_RETRY_MS));
    }
  }
}

/** Lists active API keys for the signed-in user. */
export async function listApiKeys(): Promise<readonly ApiKeyInfo[]> {
  const data = await requestJson<{ keys: ApiKeyInfo[] }>('/auth/api-keys');
  return data.keys;
}

/**
 * Creates a new unified API key valid across REST, WS, FIX, and SBE. With
 * `ttlDays` its lifetime in days (the service's default, 90, without); a
 * guest's key never outlives the guest account, and the answer's `capped`
 * says when it is shorter than asked.
 */
export async function createApiKey(
  label: string,
  role: 'retail' | 'market_maker',
  scopes: readonly KeyScope[] = ['trade'],
  ttlDays?: number,
): Promise<CreatedApiKey> {
  return requestJson<CreatedApiKey>('/auth/api-keys', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(
      ttlDays === undefined ? { label, role, scopes } : { label, role, scopes, ttl_days: ttlDays },
    ),
  });
}

/** Revokes an API key by ID (`jti`) across all gateway protocols. */
export async function revokeApiKey(id: string): Promise<void> {
  await requestJson<{ revoked: boolean }>(`/auth/api-keys/${encodeURIComponent(id)}`, {
    method: 'DELETE',
  });
}

/** Updates trading role or cancel-on-disconnect preference. */
export async function updateAccountPrefs(prefs: {
  readonly role?: 'retail' | 'market_maker';
  readonly cancel_on_disconnect?: boolean;
}): Promise<AuthUser> {
  return requestJson<AuthUser>('/auth/account', {
    method: 'PATCH',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(prefs),
  });
}

/** Deposits additional USDC (micro-USDC quanta) and/or XYZ lots into the live market. */
export async function depositFunds(cash: bigint, base: bigint): Promise<void> {
  await requestJson<{ accepted: boolean }>('/auth/deposit', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    // Quanta as JSON integers, exact (each at most 10^15 on the service).
    body: `{"cash":${cash.toString()},"base":${base.toString()}}`,
  });
}

/** Reads admin liquidity bot configuration (admins only). */
export async function fetchAdminConfig(): Promise<AdminBotConfig> {
  return requestJson<AdminBotConfig>('/auth/admin/config');
}

/** Updates admin liquidity bot configuration (admins only). */
export async function saveAdminConfig(
  makers: number,
  takers: number,
  applyNow: boolean,
): Promise<AdminBotConfig> {
  return requestJson<AdminBotConfig>('/auth/admin/config', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ makers, takers, apply_now: applyNow }),
  });
}
