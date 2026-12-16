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

async function readJson<T>(res: Response): Promise<T> {
  const data = (await res.json()) as T & { error?: string };
  if (!res.ok) {
    throw new Error(typeof data.error === 'string' ? data.error : `HTTP ${String(res.status)}`);
  }
  return data;
}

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
  const res = await fetch('/auth/guest', {
    method: 'POST',
    credentials: 'same-origin',
  });
  return readJson<AuthUser>(res);
}

/** Ends the web session; deletes temporary guest accounts immediately. */
export async function logoutAuth(): Promise<void> {
  try {
    await fetch('/auth/logout', { method: 'POST', credentials: 'same-origin' });
  } catch {
    // Best-effort cleanup on logout.
  }
}

/** Mints a short-lived Ed25519 gateway bearer token for the signed-in user. */
export async function mintGatewayToken(): Promise<{
  readonly token: string;
  readonly accountId: number;
  readonly senderCompId: string;
  readonly expiresAt: number;
}> {
  const res = await fetch('/auth/gateway-token', {
    method: 'POST',
    credentials: 'same-origin',
  });
  return readJson(res);
}

/** Lists active API keys for the signed-in user. */
export async function listApiKeys(): Promise<readonly ApiKeyInfo[]> {
  const res = await fetch('/auth/api-keys', { credentials: 'same-origin' });
  const data = await readJson<{ keys: ApiKeyInfo[] }>(res);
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
  const res = await fetch('/auth/api-keys', {
    method: 'POST',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(
      ttlDays === undefined ? { label, role, scopes } : { label, role, scopes, ttl_days: ttlDays },
    ),
  });
  return readJson<CreatedApiKey>(res);
}

/** Revokes an API key by ID (`jti`) across all gateway protocols. */
export async function revokeApiKey(id: string): Promise<void> {
  const res = await fetch(`/auth/api-keys/${encodeURIComponent(id)}`, {
    method: 'DELETE',
    credentials: 'same-origin',
  });
  await readJson<{ revoked: boolean }>(res);
}

/** Updates trading role or cancel-on-disconnect preference. */
export async function updateAccountPrefs(prefs: {
  readonly role?: 'retail' | 'market_maker';
  readonly cancel_on_disconnect?: boolean;
}): Promise<AuthUser> {
  const res = await fetch('/auth/account', {
    method: 'PATCH',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(prefs),
  });
  return readJson<AuthUser>(res);
}

/** Deposits additional USDC (micro-USDC quanta) and/or XYZ lots into the live market. */
export async function depositFunds(cash: bigint, base: bigint): Promise<void> {
  const res = await fetch('/auth/deposit', {
    method: 'POST',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    // Quanta as JSON integers, exact (each at most 10^15 on the service).
    body: `{"cash":${cash.toString()},"base":${base.toString()}}`,
  });
  await readJson<{ accepted: boolean }>(res);
}

/** Reads admin liquidity bot configuration (admins only). */
export async function fetchAdminConfig(): Promise<AdminBotConfig> {
  const res = await fetch('/auth/admin/config', { credentials: 'same-origin' });
  return readJson<AdminBotConfig>(res);
}

/** Updates admin liquidity bot configuration (admins only). */
export async function saveAdminConfig(
  makers: number,
  takers: number,
  applyNow: boolean,
): Promise<AdminBotConfig> {
  const res = await fetch('/auth/admin/config', {
    method: 'PUT',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ makers, takers, apply_now: applyNow }),
  });
  return readJson<AdminBotConfig>(res);
}
