// The panel's requests to xynthex-auth (crates/xynthex-auth/src/admin.rs).

/** Who is signed in. */
export interface AdminSession {
  readonly id: string;
  readonly username: string;
  readonly mustChangePassword: boolean;
  /** UNIX seconds: 12 h after the sign in, whatever the activity. */
  readonly expiresAt: number;
  /** Seconds without a request after which the session ends. */
  readonly idleSecs: number;
}

export interface Administrator {
  readonly id: string;
  readonly username: string;
  readonly mustChangePassword: boolean;
  readonly disabled: boolean;
  readonly lastSignInAt: number | null;
  readonly createdAt: number;
  readonly sessions: number;
}

/** An administrator and the temporary password the service shows once. */
export interface NewPassword {
  readonly administrator: Administrator;
  readonly temporaryPassword: string;
}

export type AuditArea = 'actors' | 'administrators' | 'run' | 'sign_in';

/** What changes of one actor (crates/xynthex-auth/src/admin_changes.rs). */
export interface ActorChange {
  readonly actor: string;
  /** Its type, which names its parameters. */
  readonly type: string;
  readonly change: 'added' | 'removed' | 'changed';
  /** Its name before, if it had another. */
  readonly was?: string;
  /** Whether it is on now, if that changed. */
  readonly enabled?: boolean;
  /** The values as the service keeps them. */
  readonly fields?: readonly {
    readonly key: string;
    readonly old: string | null;
    readonly new: string | null;
  }[];
}

/** What a change of the actors changes, and how much of it was not kept. */
export interface RosterChange {
  /** Of a change of the run under way, from what it ran. */
  readonly actors: readonly ActorChange[];
  /** What such a change saves for the next runs beyond that. */
  readonly saved?: readonly ActorChange[];
  readonly cut: number;
}

export interface AuditEntry {
  readonly id: number;
  /** UNIX seconds. */
  readonly at: number;
  readonly by: string;
  readonly area: string;
  readonly action: string;
  readonly target: string;
  readonly before: string;
  readonly after: string;
  readonly result: string;
  /** Why it was refused; none or empty when nothing says so. */
  readonly reason?: string;
  /** Of a change of the actors; none in the oldest, whose target says it. */
  readonly changes?: RosterChange | null;
}

export interface AuditPage {
  readonly entries: readonly AuditEntry[];
  /** Entries the filter lets through, in every page. */
  readonly total: number;
}

export interface AuditFilter {
  readonly area: AuditArea | null;
  readonly by: string | null;
  /** UNIX seconds. */
  readonly since: number | null;
}

/** A request that failed, in words for the administrator. */
export class AdminError extends Error {
  constructor(
    message: string,
    /** The HTTP status; 0 when no answer came. */
    readonly status: number,
    /** On a 429, the seconds to wait. */
    readonly retryAfter: number | null = null,
  ) {
    super(message);
    this.name = 'AdminError';
  }
}

/** How long a request waits for its answer. */
const TIMEOUT_MS = 15_000;

function seconds(text: string | null): number | null {
  if (text === null || !/^\d{1,5}$/.test(text)) return null;
  return Array.from(text).reduce((n, c) => n * 10 + c.charCodeAt(0) - 48, 0);
}

/** The service's sentence, with a capital and a full stop. */
export function sentence(text: string): string {
  const s = `${text.charAt(0).toUpperCase()}${text.slice(1)}`;
  return s.endsWith('.') ? s : `${s}.`;
}

export async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  const ctrl = new AbortController();
  const timer = setTimeout(() => {
    ctrl.abort();
  }, TIMEOUT_MS);
  let status: number;
  let retryAfter: number | null;
  let text: string;
  try {
    const res = await fetch(`/auth/admin${path}`, {
      method,
      credentials: 'same-origin',
      signal: ctrl.signal,
      ...(body === undefined
        ? {}
        : { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }),
    });
    status = res.status;
    retryAfter = seconds(res.headers.get('Retry-After'));
    text = await res.text();
  } catch {
    throw new AdminError('The service did not answer. Check your connection and try again.', 0);
  } finally {
    clearTimeout(timer);
  }
  let data: unknown = null;
  try {
    data = JSON.parse(text);
  } catch {
    // A proxy's page: the status says it.
  }
  if (status >= 200 && status < 300 && data !== null) return data as T;
  const said = (data as { error?: unknown } | null)?.error;
  throw new AdminError(
    typeof said === 'string' && status < 500
      ? sentence(said)
      : `The service is not available (HTTP ${String(status)}). Try again in a moment.`,
    status,
    retryAfter,
  );
}

const one = (id: string, what: string) => `/administrators/${encodeURIComponent(id)}/${what}`;

export const readSession = () => call<AdminSession>('GET', '/session');
/** Keeps the session: somebody uses the page, whose own readings are no activity. */
export const stayActive = () => call<unknown>('POST', '/session/active');
export const signIn = (username: string, password: string) =>
  call<AdminSession>('POST', '/session', { username, password });
export const signOut = () => call<unknown>('DELETE', '/session');
export const changePassword = (current: string, next: string) =>
  call<AdminSession>('PUT', '/password', { current, new: next });

export const listAdministrators = () =>
  call<{ administrators: readonly Administrator[] }>('GET', '/administrators').then(
    (r) => r.administrators,
  );
export const addAdministrator = (username: string) =>
  call<NewPassword>('POST', '/administrators', { username });
export const resetPassword = (id: string) => call<NewPassword>('POST', one(id, 'reset-password'));
export const disable = (id: string) => call<unknown>('POST', one(id, 'disable'));
export const enable = (id: string) => call<unknown>('POST', one(id, 'enable'));
export const closeSessions = (id: string) => call<unknown>('POST', one(id, 'close-sessions'));

function auditQuery(f: AuditFilter): URLSearchParams {
  const q = new URLSearchParams();
  if (f.area !== null) q.set('area', f.area);
  if (f.by !== null) q.set('by', f.by);
  if (f.since !== null) q.set('since', String(f.since));
  return q;
}

/** The newest entries, or the ones older than `before`. */
export function readAudit(f: AuditFilter, before: number | null = null): Promise<AuditPage> {
  const q = auditQuery(f);
  if (before !== null) q.set('before', String(before));
  return call<AuditPage>('GET', `/audit?${q.toString()}`);
}

/** Where the filtered log downloads as CSV. */
export const auditCsvUrl = (f: AuditFilter) => `/auth/admin/audit.csv?${auditQuery(f).toString()}`;

/** UNIX seconds as a UTC date and time. */
export function utc(secs: number, precision: 'minute' | 'second' = 'minute'): string {
  const iso = new Date(secs * 1000).toISOString();
  return `${iso.slice(0, precision === 'minute' ? 16 : 19).replace('T', ' ')} UTC`;
}

/** A count with its thousands apart. */
export const grouped = (n: number) => String(n).replace(/\B(?=(\d{3})+$)/g, ',');

export const messageOf = (e: unknown) =>
  e instanceof Error ? e.message : 'Something went wrong. Try again.';
