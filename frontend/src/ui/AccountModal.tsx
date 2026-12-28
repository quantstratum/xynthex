import {
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type ReactNode,
  type SyntheticEvent,
} from 'react';
import {
  AuthRequestError,
  createApiKey,
  depositFunds,
  fetchAdminConfig,
  listApiKeys,
  revokeApiKey,
  saveAdminConfig,
  updateAccountPrefs,
  type AccountRole,
  type AdminBotConfig,
  type ApiKeyInfo,
  type AuthPublicConfig,
  type AuthUser,
  type CreatedApiKey,
  type KeyScope,
} from '../client/auth';
import type { OrdersClient } from '../client/orders';
import { wallNow } from '../client/serverClock';
import { available } from '../store/portfolio';
import {
  compactShown,
  formatAmount,
  showMoney,
  type PublishedDecimal,
  type Quanta,
} from '../units';
import { CopyButton } from './CopyButton';
import { checkDeposit, depositText, lotsNote, stepAmount, USDC_NOTE, ZERO_TEXT } from './deposit';
import { Endpoints, venueEndpoints } from './Endpoints';
import { Icon } from './Icon';
import { loopTab } from './popover';
import { PositionModeSection } from './PositionModeSection';
import { onTabKeys, tabProps } from './tabs';
import { useAccount } from './Trading';
import styles from './AccountModal.module.css';
import ui from './ui.module.css';

type Tab = 'profile' | 'keys' | 'admin';
type Profile = 'retail' | 'market_maker';

/** A notice at the top of the body: an error is said as one (sell colours, announced at once). */
interface Notice {
  readonly text: string;
  readonly error: boolean;
}

const info = (text: string): Notice => ({ text, error: false });
const failure = (e: unknown, fallback: string): Notice => ({
  text: e instanceof Error ? e.message : fallback,
  error: true,
});

const TAB_LABEL: Record<Tab, string> = {
  profile: 'Profile & Funds',
  keys: 'API Keys',
  admin: 'Admin Bots',
};

function parseWholeInt(raw: string): number | null {
  const s = raw.trim();
  if (s.length === 0) return null;
  let n = 0;
  for (let i = 0; i < s.length; i += 1) {
    const d = s.charCodeAt(i) - 48;
    if (d < 0 || d > 9) return null;
    n = n * 10 + d;
    if (!Number.isSafeInteger(n)) return null;
  }
  return n;
}

/** The most bots of each kind xynthex-auth keeps (db.rs set_admin_config clamps to these). */
export const MAX_MAKERS = 50;
export const MAX_TAKERS = 2000;
/** Said when Save meets a bot count that is not a whole number in range. */
export const BOT_COUNT_TEXT = `Market makers: a whole number from 1 to ${String(MAX_MAKERS)}; takers: from 1 to ${String(MAX_TAKERS)}.`;

/**
 * A bot count field's number: a whole number from 1 to `max`, or `null`.
 * The text is kept as typed (QA 73): a sign, a point, a separator or an
 * exponent is refused, never dropped, and a count above `max` is refused
 * rather than sent for the service to clamp.
 */
export function botCount(text: string, max: number): number | null {
  const n = parseWholeInt(text);
  return n === null || n < 1 || n > max ? null : n;
}

/** A profile as the owner reads it. */
export function roleText(role: AccountRole): string {
  return role === 'market_maker' ? 'Market Maker' : role === 'admin' ? 'Admin' : 'Retail';
}

/** A UNIX time in seconds as a UTC date and minute (a relative time's title). */
export function utcText(secs: number): string {
  return `${new Date(secs * 1000).toISOString().slice(0, 16).replace('T', ' ')} UTC`;
}

/** `at` against `now` (UNIX seconds), in the largest whole unit: "3 h ago", "in 6 d". */
export function relativeText(at: number, now: number): string {
  const d = at - now;
  const s = Math.abs(d);
  if (s < 60) return 'just now';
  const [n, unit] =
    s < 3600
      ? [Math.floor(s / 60), 'min']
      : s < 86_400
        ? [Math.floor(s / 3600), 'h']
        : [Math.floor(s / 86_400), 'd'];
  return d < 0 ? `${String(n)} ${unit} ago` : `in ${String(n)} ${unit}`;
}

/**
 * The profile's help, as xynthex-auth handles it: PATCH /auth/account only
 * stores the preference; the account is opened on the venue with its
 * sessions (`max_sessions`: 2 for Market Maker, 1 for Retail) when a
 * gateway token is next minted; an API key carries the role it was signed
 * with.
 */
export const PROFILE_HELP =
  'Retail: 1 gateway session at a time. Market Maker: 2. Saved now; applies the next time your account opens on the venue. API keys keep the profile they were created with.';

/**
 * Where a deposit goes: /auth/deposit sends it at once to the gateway's
 * account adjust, which queues it into the running market.
 */
export const DEPOSIT_HELP =
  'Sent to the live market as an account adjustment; Balance updates once the engine applies it.';

/** The scopes a key may have, in their order on screen. */
const SCOPES: readonly KeyScope[] = ['trade', 'account'];

const SCOPE_TEXT: Record<KeyScope, string> = { trade: 'Trade', account: 'Account' };

/**
 * What each scope lets a key do (issue #25): a new key is trade only
 * unless Account is picked too.
 */
export const SCOPE_HELP =
  'Trade: orders, market data and reading your own account (balances, positions, fills) over REST, WS, FIX and SBE. Account: managing this account over the API (list, create and revoke keys, deposit, change the profile and COD). New keys are trade only unless Account is picked.';

/**
 * The scopes after a press on `scope`: it toggles, but the last one stays
 * (a key with no scope could do nothing).
 */
export function toggleScope(scopes: readonly KeyScope[], scope: KeyScope): readonly KeyScope[] {
  if (!scopes.includes(scope)) return SCOPES.filter((s) => s === scope || scopes.includes(s));
  return scopes.length === 1 ? scopes : scopes.filter((s) => s !== scope);
}

/** The label of a temporary account's sign-in token (an API key). */
export const SIGN_IN_LABEL = 'sign-in';

/**
 * The life asked for a sign-in token: a day, the longest a temporary
 * account lasts idle. The service caps it at the account's end (and says
 * `capped`), so the token never outlives the account.
 */
export const SIGN_IN_TTL_DAYS = 1;

/** Why a temporary account wants a sign-in token, before one is made. */
export const SIGN_IN_HELP =
  'A temporary account has no password. To come back to it later (from another browser, or once this one has dropped the session), create an API key and keep it somewhere safe.';

/**
 * How to use a sign-in token until `expiresAt` (UNIX seconds). The web
 * login only needs the `trade` scope: the gateway welcomes a token with it,
 * and a pasted token never calls the account routes. Trading with it does
 * not reach xynthex-auth, so it does not move the account's idle end; the
 * token's own end is at most that end, so the account outlives it.
 */
export function signInText(expiresAt: number): string {
  return `Paste it in the login page's API key field. The key expires on ${utcText(expiresAt)}, even if you trade with it. Logging out deletes the temporary account and this key with it: close the tab instead of logging out.`;
}

const QUICK_USDC = [
  ['+10k', 10_000n],
  ['+100k', 100_000n],
  ['+1M', 1_000_000n],
] as const;

/** The Add funds result line: kept when empty, so the form's height never changes (QA 72). */
interface DepositStatus {
  readonly text: string;
  readonly tone: 'ok' | 'error' | 'busy';
}

export interface AccountModalProps {
  readonly user: AuthUser;
  readonly authConfig: AuthPublicConfig | null;
  /** The order stream, for the Balance cards; without it they read "—". */
  readonly orders?: OrdersClient | null;
  /** The run's XYZ quantum (one deposit lot), from the market welcome; else the order stream's. */
  readonly xyzQuantum?: PublishedDecimal | null;
  readonly onUserChange: (u: AuthUser) => void;
  readonly onClose: () => void;
}

/** Account settings, API key management, self-service deposits, and admin bot controls. */
export function AccountModal({
  user,
  authConfig,
  orders = null,
  xyzQuantum = null,
  onUserChange,
  onClose,
}: AccountModalProps) {
  const [tab, setTab] = useState<Tab>('profile');
  const [notice, setNotice] = useState<Notice | null>(null);
  const [busy, setBusy] = useState(false);
  const dialog = useRef<HTMLDivElement>(null);
  const tokenBox = useRef<HTMLElement>(null);
  const ids = useId();
  const titleId = `${ids}-title`;
  const panelId = `${ids}-panel`;
  // A modal dialog: the focus moves in when it opens (to the selected tab)
  // and goes back to what held it (the Acct button) when it closes.
  useEffect(() => {
    const back = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    dialog.current?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')?.focus();
    return () => {
      back?.focus();
    };
  }, []);

  // Deposit state (USDC in whole units -> micro-USDC; XYZ in lots). The
  // fields keep digits only; what they hold is checked as it is typed
  // against the service's rule, and the result of a deposit is said on a
  // line beside its button, never in a banner that moves the form (QA 72).
  const [usdcInput, setUsdcInput] = useState('0');
  const [xyzInput, setXyzInput] = useState('0');
  const [depositEdited, setDepositEdited] = useState(false);
  const [depositStatus, setDepositStatus] = useState<DepositStatus | null>(null);
  const deposit = checkDeposit(usdcInput, xyzInput);
  const quantum = xyzQuantum ?? orders?.xyzQuantum() ?? null;
  const editAmount = (set: (v: string) => void) => (next: string) => {
    set(next);
    setDepositEdited(true);
    setDepositStatus(null);
  };
  const setUsdc = editAmount(setUsdcInput);
  const setLots = editAmount(setXyzInput);

  // API keys state.
  const [keys, setKeys] = useState<readonly ApiKeyInfo[] | null>(null);
  const [keyLabel, setKeyLabel] = useState('');
  const [keyRole, setKeyRole] = useState<Profile>(
    user.role === 'market_maker' ? 'market_maker' : 'retail',
  );
  const [keyScopes, setKeyScopes] = useState<readonly KeyScope[]>(['trade']);
  // The plaintext token, shown once: until the modal closes, another key is
  // created, or this key is revoked (its token no longer works).
  const [createdKey, setCreatedKey] = useState<CreatedApiKey | null>(null);
  // The key whose Revoke waits for its confirm.
  const [confirmRevoke, setConfirmRevoke] = useState<string | null>(null);
  // A temporary account's sign-in token, shown once (as `createdKey`).
  const [signInKey, setSignInKey] = useState<CreatedApiKey | null>(null);
  const signInBox = useRef<HTMLElement>(null);
  // A request disables its button, which drops the focus to the page (QA
  // N112): once it is answered, the focus goes where its answer is.
  const createdBox = useRef<HTMLDivElement>(null);
  const keysSection = useRef<HTMLElement>(null);
  const focusFrom = useRef<HTMLElement | null>(null);
  const focusNext = useRef<(() => HTMLElement | null | undefined) | null>(null);
  useEffect(() => {
    if (busy || focusNext.current === null) return;
    const next = focusNext.current;
    focusNext.current = null;
    // Only the focus that was lost or never moved: one moved meanwhile stays.
    const at = document.activeElement;
    if (at === document.body || at === focusFrom.current) next()?.focus();
  }, [busy]);
  const copyKey = () => createdBox.current?.querySelector('button');

  // Admin bot config state.
  const [botCfg, setBotCfg] = useState<AdminBotConfig | null>(null);
  const [makersInput, setMakersInput] = useState('5');
  const [takersInput, setTakersInput] = useState('50');

  // A notice speaks of the tab it came from: another tab starts without it
  // (a revoke's note under Profile & Funds read as if it were about funds).
  const selectTab = (next: Tab) => {
    if (next === tab) return;
    setTab(next);
    setNotice(null);
    setDepositStatus(null);
    setConfirmRevoke(null);
  };

  const refreshKeys = useCallback(async () => {
    try {
      setKeys(await listApiKeys());
    } catch (e) {
      setNotice(failure(e, 'Failed to load API keys'));
    }
  }, []);

  // The keys load with the modal (the tab shows their count) and again on
  // the tab, which another tab or device may have changed.
  useEffect(() => {
    if (tab === 'admin') return;
    void listApiKeys()
      .then((list) => {
        setKeys(list);
      })
      .catch((e: unknown) => {
        setNotice(failure(e, 'Failed to load API keys'));
      });
  }, [tab]);

  useEffect(() => {
    if (tab !== 'admin' || !user.isAdmin) return;
    void fetchAdminConfig()
      .then((cfg) => {
        setBotCfg(cfg);
        setMakersInput(String(cfg.makers));
        setTakersInput(String(cfg.takers));
      })
      .catch((e: unknown) => {
        setNotice(failure(e, 'Failed to load admin config'));
      });
  }, [tab, user.isAdmin]);

  const handleRoleChange = async (role: Profile) => {
    // The selected profile is pressed, not disabled: choosing it again is a no-op.
    if (user.role === role) return;
    setBusy(true);
    setNotice(null);
    try {
      const updated = await updateAccountPrefs({ role });
      onUserChange(updated);
      setNotice(info(`Trading profile saved: ${roleText(role)}.`));
    } catch (e) {
      setNotice(failure(e, 'Update failed'));
    } finally {
      setBusy(false);
    }
  };

  const handleDeposit = async (e: SyntheticEvent) => {
    e.preventDefault();
    const send = deposit.send;
    if (send === null || busy) {
      // Enter in a field with nothing to send: the problem shows under it.
      setDepositEdited(true);
      return;
    }
    setBusy(true);
    setDepositStatus({ text: 'Sending the deposit…', tone: 'busy' });
    try {
      await depositFunds(send.cash, send.base);
      setDepositStatus({ text: depositText(send.usdc, send.base, quantum), tone: 'ok' });
    } catch (err) {
      setDepositStatus({
        text:
          err instanceof AuthRequestError && err.unsure
            ? 'Deposit not confirmed: the service did not answer. Check the balance before sending it again.'
            : `Deposit failed: ${err instanceof Error ? err.message.replace(/\.$/, '') : 'no answer'}.`,
        tone: 'error',
      });
    } finally {
      setBusy(false);
    }
  };

  const handleCreateKey = async (e: SyntheticEvent) => {
    e.preventDefault();
    const label = keyLabel.trim();
    if (label.length === 0) {
      setNotice(failure(null, 'Enter a label for the API key.'));
      return;
    }
    focusFrom.current = pressed();
    focusNext.current = () => focusFrom.current;
    setBusy(true);
    setNotice(null);
    try {
      const created = await createApiKey(label, keyRole, keyScopes);
      setCreatedKey(created);
      focusNext.current = copyKey;
      setKeyLabel('');
      await refreshKeys();
    } catch (err) {
      setNotice(failure(err, 'Failed to create API key'));
    } finally {
      setBusy(false);
    }
  };

  const handleSignInToken = async () => {
    focusFrom.current = pressed();
    focusNext.current = () => focusFrom.current;
    setBusy(true);
    setNotice(null);
    try {
      const role = user.role === 'market_maker' ? 'market_maker' : 'retail';
      setSignInKey(await createApiKey(SIGN_IN_LABEL, role, ['trade'], SIGN_IN_TTL_DAYS));
      focusNext.current = copyKey;
      await refreshKeys();
    } catch (err) {
      setNotice(failure(err, 'Failed to create the API key'));
    } finally {
      setBusy(false);
    }
  };

  const handleRevoke = async (key: ApiKeyInfo) => {
    setConfirmRevoke(null);
    focusFrom.current = null;
    focusNext.current = () => keysSection.current;
    setBusy(true);
    setNotice(null);
    try {
      await revokeApiKey(key.id);
      setCreatedKey((c) => (c !== null && c.key.id === key.id ? null : c));
      setSignInKey((c) => (c !== null && c.key.id === key.id ? null : c));
      await refreshKeys();
      setNotice(info(`${key.label} revoked across REST, WS, FIX, and SBE.`));
    } catch (err) {
      setNotice(failure(err, 'Failed to revoke key'));
    } finally {
      setBusy(false);
    }
  };

  const handleSaveBots = async (applyNow: boolean) => {
    const makers = botCount(makersInput, MAX_MAKERS);
    const takers = botCount(takersInput, MAX_TAKERS);
    if (makers === null || takers === null) {
      setNotice(failure(null, BOT_COUNT_TEXT));
      return;
    }
    setBusy(true);
    setNotice(null);
    try {
      const saved = await saveAdminConfig(makers, takers, applyNow);
      setBotCfg(saved);
      setNotice(
        info(
          applyNow
            ? 'Bot counts saved and run restart requested.'
            : 'Bot counts saved for the next run.',
        ),
      );
    } catch (err) {
      setNotice(failure(err, 'Failed to save bot config'));
    } finally {
      setBusy(false);
    }
  };

  const tabButton = (id: Tab) => (
    <button
      type="button"
      {...tabProps(tab === id, panelId)}
      className={ui.tab}
      onClick={() => {
        selectTab(id);
      }}
    >
      {TAB_LABEL[id]}
      {id === 'keys' && keys !== null && (
        <span className={ui.tabCount}> {String(keys.length)}</span>
      )}
    </button>
  );

  const segment = (
    label: string,
    value: Profile | null,
    pick: (p: Profile) => void,
    describedBy?: string,
  ) => (
    <div className={ui.segment} role="group" aria-label={label} aria-describedby={describedBy}>
      {(['retail', 'market_maker'] as const).map((p) => (
        <button
          key={p}
          type="button"
          className={ui.segmentTab}
          aria-pressed={value === p}
          // Only a request in flight disables the control; the selected one
          // stays enabled and reads as selected (it was greyed out as disabled).
          disabled={busy}
          onClick={() => {
            pick(p);
          }}
        >
          {roleText(p)}
        </button>
      ))}
    </div>
  );

  const sectionTitle = (id: string, text: string) => (
    <h3 id={id} className={`${ui.label} ${ui.secondary} ${styles.h3}`}>
      {text}
    </h3>
  );

  // An amount field: it keeps what is typed or pasted exactly (QA 73: a
  // stripped "1.5" became 15 lots, ten times the intent); anything but a
  // whole number is said on the one line under it ("Whole numbers only"),
  // kept when empty, for its problem or its note, and Deposit stays off.
  const amountField = (
    label: string,
    unit: string,
    value: string,
    set: (v: string) => void,
    step: bigint,
    describedBy: string,
    note: { readonly id: string; readonly text: string; readonly error: boolean },
  ) => (
    <div className={ui.field}>
      <span className={ui.fieldLabel}>
        <span>{label}</span>
      </span>
      <span className={ui.inputBox}>
        <button
          type="button"
          className={ui.stepper}
          aria-label={`${unit} down`}
          disabled={stepAmount(value, -step) === null}
          onClick={() => {
            const next = stepAmount(value, -step);
            if (next !== null) set(next);
          }}
        >
          <Icon name="minus" />
        </button>
        <input
          aria-label={`${label} to deposit (${unit})`}
          aria-describedby={`${note.id} ${describedBy}`}
          aria-invalid={note.error}
          inputMode="numeric"
          pattern="[0-9]*"
          autoComplete="off"
          value={value}
          onChange={(e) => {
            set(e.target.value);
          }}
        />
        <span className={ui.unit}>{unit}</span>
        <button
          type="button"
          className={ui.stepper}
          aria-label={`${unit} up`}
          disabled={stepAmount(value, step) === null}
          onClick={() => {
            const next = stepAmount(value, step);
            if (next !== null) set(next);
          }}
        >
          <Icon name="plus" />
        </button>
      </span>
      <p
        id={note.id}
        className={`${ui.caption} ${styles.fieldNote}`}
        data-tone={note.error ? 'error' : undefined}
        title={note.text}
      >
        {note.text}
      </p>
    </div>
  );
  const usdcProblem = deposit.usdc ?? (deposit.zero && depositEdited ? ZERO_TEXT : null);
  const usdcNote = {
    id: `${ids}-usdc-note`,
    text: usdcProblem ?? USDC_NOTE,
    error: usdcProblem !== null,
  };
  const lotsNoteLine = {
    id: `${ids}-lots-note`,
    text: deposit.lots ?? lotsNote(xyzInput, quantum),
    error: deposit.lots !== null,
  };

  return (
    <div
      className={styles.backdrop}
      onMouseDown={(e) => {
        // A press on the overlay itself (not one that started in the panel) closes.
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={dialog}
        className={styles.dialog}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            e.stopPropagation();
            onClose();
            return;
          }
          loopTab(e, dialog.current);
        }}
      >
        <div className={styles.header}>
          <div className={styles.headText}>
            <div className={styles.titleRow}>
              <h2 id={titleId} className={`${ui.title} ${styles.title}`}>
                Account {String(user.accountId)}
              </h2>
              {user.kind === 'google' ? (
                <span className={`${ui.badge} ${styles.emailBadge}`}>{user.email ?? 'Google'}</span>
              ) : (
                <span className={ui.badge}>Guest</span>
              )}
            </div>
            <div className={`${ui.caption} ${ui.secondary}`}>
              {user.kind === 'google'
                ? (user.displayName ?? 'Google account')
                : 'Temporary account: deleted on logout or after 24 h idle'}
            </div>
            <div className={ui.caption}>
              <span className={ui.muted}>FIX SenderCompID</span>{' '}
              <span className={ui.num}>{user.senderCompId}</span>
            </div>
          </div>
          <button
            type="button"
            className={styles.close}
            aria-label="Close"
            title="Close (Esc)"
            onClick={onClose}
          >
            <Icon name="close" />
          </button>
        </div>

        <div
          className={`${ui.tabs} ${styles.tabs}`}
          role="tablist"
          aria-label="Account sections"
          onKeyDown={onTabKeys}
        >
          {tabButton('profile')}
          {tabButton('keys')}
          {user.isAdmin && tabButton('admin')}
        </div>

        <div
          key={tab}
          id={panelId}
          role="tabpanel"
          aria-label={TAB_LABEL[tab]}
          className={styles.body}
        >
          {notice !== null && (
            <div
              className={styles.notice}
              data-tone={notice.error ? 'error' : 'ok'}
              role={notice.error ? 'alert' : 'status'}
            >
              <Icon name={notice.error ? 'warning' : 'info'} />
              <span className={styles.noticeText}>{notice.text}</span>
              <button
                type="button"
                className={styles.dismiss}
                aria-label="Dismiss"
                onClick={() => {
                  setNotice(null);
                }}
              >
                <Icon name="close" size={12} />
              </button>
            </div>
          )}

          {tab === 'profile' && (
            <>
              <section className={styles.section} aria-labelledby={`${ids}-balance`}>
                {sectionTitle(`${ids}-balance`, 'Balance')}
                {orders === null ? <BalanceCards c={null} /> : <Balance orders={orders} />}
              </section>

              {user.kind === 'guest' && (
                <section className={styles.section} aria-labelledby={`${ids}-sign-in`}>
                  {sectionTitle(`${ids}-sign-in`, 'Sign in again later')}
                  <p
                    id={`${ids}-sign-in-help`}
                    className={`${ui.caption} ${ui.muted} ${styles.help}`}
                  >
                    {SIGN_IN_HELP}
                  </p>
                  <div>
                    <button
                      type="button"
                      className={ui.button}
                      disabled={busy}
                      aria-describedby={`${ids}-sign-in-help`}
                      onClick={() => {
                        void handleSignInToken();
                      }}
                    >
                      {signInKey === null ? 'Create API key' : 'Create another API key'}
                    </button>
                  </div>
                  {signInKey !== null && (
                    <div
                      ref={createdBox}
                      className={styles.created}
                      role="region"
                      aria-label="API key to sign in"
                    >
                      <div className={styles.createdHead}>
                        <Icon name="lock" />
                        <strong>API key created</strong>
                        <span className={`${ui.badge} ${ui.badgeBuy} ${styles.badgeOnce}`}>
                          Shown once
                        </span>
                      </div>
                      <code ref={signInBox} className={styles.tokenBox}>
                        {signInKey.token}
                      </code>
                      <div className={styles.createdFoot}>
                        <CopyButton
                          text={signInKey.token}
                          target={signInBox}
                          what="the key"
                          label="Copy key"
                          className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
                        />
                        <span className={`${ui.caption} ${ui.secondary}`}>
                          {signInText(signInKey.key.expires_at)}
                        </span>
                      </div>
                    </div>
                  )}
                </section>
              )}

              <section className={styles.section} aria-labelledby={`${ids}-profile`}>
                {sectionTitle(`${ids}-profile`, 'Trading profile')}
                {segment(
                  'Trading profile',
                  user.role === 'admin' ? null : user.role,
                  (p) => {
                    void handleRoleChange(p);
                  },
                  `${ids}-profile-help`,
                )}
                <p
                  id={`${ids}-profile-help`}
                  className={`${ui.caption} ${ui.muted} ${styles.help}`}
                >
                  {PROFILE_HELP}
                </p>
              </section>

              {orders !== null && <PositionModeSection orders={orders} />}

              <form
                className={styles.section}
                aria-labelledby={`${ids}-funds`}
                onSubmit={(e) => {
                  void handleDeposit(e);
                }}
              >
                {sectionTitle(`${ids}-funds`, 'Add funds')}
                <div className={styles.fields}>
                  <div className={styles.fieldStack}>
                    {amountField(
                      'USDC',
                      'USDC',
                      usdcInput,
                      setUsdc,
                      1000n,
                      `${ids}-deposit-help`,
                      usdcNote,
                    )}
                    <div className={styles.chips} role="group" aria-label="Quick add USDC">
                      {QUICK_USDC.map(([text, by]) => (
                        <button
                          key={text}
                          type="button"
                          className={ui.chip}
                          aria-label={`${text} USDC`}
                          // Only on a whole number: never over text that is not one (QA 73).
                          disabled={stepAmount(usdcInput, by) === null}
                          onClick={() => {
                            const next = stepAmount(usdcInput, by);
                            if (next !== null) setUsdc(next);
                          }}
                        >
                          {text}
                        </button>
                      ))}
                    </div>
                  </div>
                  {amountField(
                    'XYZ',
                    'lots',
                    xyzInput,
                    setLots,
                    1n,
                    `${ids}-deposit-help`,
                    lotsNoteLine,
                  )}
                </div>
                <p
                  id={`${ids}-deposit-help`}
                  className={`${ui.caption} ${ui.muted} ${styles.hint}`}
                >
                  <Icon name="clock" size={12} />
                  {DEPOSIT_HELP}
                </p>
                <div className={styles.depositBar}>
                  {/* The deposit's last result, beside its button: one
                      element kept when empty and of a fixed height, so no
                      message moves the form or the modal (QA 72). */}
                  <p
                    role="status"
                    className={`${styles.depositStatus} ${depositStatus === null || depositStatus.tone === 'busy' ? ui.muted : ''}`}
                    data-tone={depositStatus?.tone}
                    {...(depositStatus === null ? {} : { title: depositStatus.text })}
                  >
                    <span className={styles.depositStatusText}>{depositStatus?.text}</span>
                  </p>
                  <button
                    type="submit"
                    className={`${ui.button} ${styles.depositButton}`}
                    disabled={busy || deposit.send === null}
                  >
                    Deposit into live market
                  </button>
                </div>
              </form>
            </>
          )}

          {tab === 'keys' && (
            <>
              <form
                className={styles.section}
                aria-labelledby={`${ids}-new-key`}
                onSubmit={(e) => {
                  void handleCreateKey(e);
                }}
              >
                {sectionTitle(`${ids}-new-key`, 'New API key')}
                <div className={styles.newKey}>
                  <label className={`${ui.field} ${styles.grow}`}>
                    <span className={ui.fieldLabel}>
                      <span>Key label</span>
                    </span>
                    <input
                      className={styles.input}
                      placeholder="e.g. mm-bot-1"
                      maxLength={64}
                      value={keyLabel}
                      onChange={(e) => {
                        setKeyLabel(e.target.value);
                      }}
                    />
                  </label>
                  <div className={`${ui.field} ${styles.profileField}`}>
                    <span className={ui.fieldLabel}>
                      <span>Profile</span>
                    </span>
                    {segment('Key profile', keyRole, setKeyRole)}
                  </div>
                  <div className={`${ui.field} ${styles.scopeField}`}>
                    <span className={ui.fieldLabel}>
                      <span>Scopes</span>
                    </span>
                    <div
                      className={ui.segment}
                      role="group"
                      aria-label="Key scopes"
                      aria-describedby={`${ids}-scope-help`}
                    >
                      {SCOPES.map((s) => (
                        <button
                          key={s}
                          type="button"
                          className={ui.segmentTab}
                          aria-pressed={keyScopes.includes(s)}
                          disabled={busy}
                          onClick={() => {
                            setKeyScopes((now) => toggleScope(now, s));
                          }}
                        >
                          {SCOPE_TEXT[s]}
                        </button>
                      ))}
                    </div>
                  </div>
                </div>
                <p id={`${ids}-scope-help`} className={`${ui.caption} ${ui.muted} ${styles.help}`}>
                  {SCOPE_HELP}
                </p>
                <div>
                  <button type="submit" className={ui.button} disabled={busy}>
                    Create API key
                  </button>
                </div>
              </form>

              {createdKey !== null && (
                <div
                  ref={createdBox}
                  className={styles.created}
                  role="region"
                  aria-label="new API key"
                >
                  <div className={styles.createdHead}>
                    <Icon name="lock" />
                    <strong>API key “{createdKey.key.label}” created</strong>
                    <span className={`${ui.badge} ${ui.badgeBuy} ${styles.badgeOnce}`}>
                      Shown once
                    </span>
                  </div>
                  <code ref={tokenBox} className={styles.tokenBox}>
                    {createdKey.token}
                  </code>
                  <div className={styles.createdFoot}>
                    <CopyButton
                      text={createdKey.token}
                      target={tokenBox}
                      what="the key"
                      label="Copy key"
                      className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
                    />
                    <span className={`${ui.caption} ${ui.secondary}`}>
                      Use it as the bearer token (REST, WS), the FIX Password (554) with
                      SenderCompID <span className={ui.num}>{createdKey.senderCompId}</span>, or the
                      SBE token.
                    </span>
                  </div>
                </div>
              )}

              <section
                ref={keysSection}
                tabIndex={-1}
                className={styles.section}
                aria-labelledby={`${ids}-keys`}
              >
                {sectionTitle(`${ids}-keys`, 'Active keys')}
                {keys !== null && keys.length === 0 ? (
                  <div className={styles.empty}>
                    <Icon name="lock" />
                    <span>
                      <strong className={ui.label}>No active API keys yet</strong>
                      <span className={`${ui.caption} ${ui.muted} ${styles.emptyHelp}`}>
                        Create one above to connect a bot over REST, WS, FIX or SBE.
                      </span>
                    </span>
                  </div>
                ) : (
                  <KeyTable
                    keys={keys ?? []}
                    busy={busy}
                    confirming={confirmRevoke}
                    onAsk={setConfirmRevoke}
                    onConfirm={(k) => {
                      void handleRevoke(k);
                    }}
                    onCancel={() => {
                      setConfirmRevoke(null);
                    }}
                  />
                )}
              </section>

              <Endpoints
                list={venueEndpoints(location, authConfig)}
                title="Connect with your key"
                note="One API key for every protocol"
              />
            </>
          )}

          {tab === 'admin' && user.isAdmin && (
            <div className={styles.section}>
              <div className={`${ui.caption} ${ui.muted}`}>
                Configure the minimum population of internal maker and taker bots keeping the market
                active.
                {botCfg !== null &&
                  ` Current: ${String(botCfg.makers)} makers / ${String(botCfg.takers)} takers.`}
              </div>
              <div className={styles.row}>
                <label className={styles.field}>
                  <span className={ui.caption}>Market Makers (1 to 50)</span>
                  {/* Text, not a browser number field: that one drops
                      what it cannot read (a "," typed) or reads "1e1" as 10;
                      here the text stays and a bad count is marked (QA 73). */}
                  <input
                    className={styles.input}
                    inputMode="numeric"
                    autoComplete="off"
                    aria-invalid={botCount(makersInput, MAX_MAKERS) === null}
                    value={makersInput}
                    onChange={(e) => {
                      setMakersInput(e.target.value);
                    }}
                  />
                </label>
                <label className={styles.field}>
                  <span className={ui.caption}>Takers / Noise Traders (1 to 2000)</span>
                  <input
                    className={styles.input}
                    inputMode="numeric"
                    autoComplete="off"
                    aria-invalid={botCount(takersInput, MAX_TAKERS) === null}
                    value={takersInput}
                    onChange={(e) => {
                      setTakersInput(e.target.value);
                    }}
                  />
                </label>
              </div>
              <div className={ui.dialogActions}>
                <button
                  type="button"
                  className={ui.button}
                  disabled={busy}
                  onClick={() => {
                    void handleSaveBots(false);
                  }}
                >
                  Save for next run
                </button>
                <button
                  type="button"
                  className={ui.button}
                  disabled={busy}
                  onClick={() => {
                    void handleSaveBots(true);
                  }}
                >
                  Save &amp; apply now
                </button>
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

interface BalanceView {
  readonly equity: string;
  readonly available: string;
  readonly xyz: string;
}

/** The Balance cards from the order stream's collateral view, as it changes. */
function Balance({ orders }: { orders: OrdersClient }) {
  useAccount(orders.account, 'collateral');
  const c = orders.account.collateralView();
  const d = orders.account.decimals();
  const q = orders.xyzQuantum();
  return (
    <BalanceCards
      c={
        c === null || d === null
          ? null
          : {
              equity: showMoney(c.equity, d),
              available: showMoney(available(c) as Quanta, d),
              xyz: q === null ? '—' : formatAmount(c.xyz, q),
            }
      }
    />
  );
}

/**
 * The longest amount a balance card shows in full: 8 integer digits and 2
 * decimals ("99,999,999.99") fit its width in the number font at 16 px.
 */
export const CARD_FULL_CHARS = 13;

function BalanceCards({ c }: { c: BalanceView | null }) {
  // Two rows (Figma "Account", Balance): the label with its unit, then the
  // amount alone, side by side with no box. An amount longer than
  // CARD_FULL_CHARS shows compact ("123.46M") with the full value in its
  // title and for screen readers: a money value is never cut.
  const card = (label: string, value: string, unit: string) => {
    const compact = compactShown(value, CARD_FULL_CHARS);
    return (
      <div className={styles.card}>
        <span className={`${ui.caption} ${ui.muted}`}>
          {label} · {unit}
        </span>
        {compact === null ? (
          <span className={`${ui.num} ${styles.cardValue}`}>{value}</span>
        ) : (
          <span className={`${ui.num} ${styles.cardValue}`} title={`${value} ${unit}`}>
            <span aria-hidden="true">{compact}</span>
            <span className={ui.srOnly}>{value}</span>
          </span>
        )}
      </div>
    );
  };
  return (
    <div className={styles.cards}>
      {card('Equity', c?.equity ?? '—', 'USDC')}
      {card('Available', c?.available ?? '—', 'USDC')}
      {card('XYZ balance', c?.xyz ?? '—', 'XYZ')}
    </div>
  );
}

/** The active keys; a key's Revoke asks first, in a row under it. */
function KeyTable({
  keys,
  busy,
  confirming,
  onAsk,
  onConfirm,
  onCancel,
}: {
  keys: readonly ApiKeyInfo[];
  busy: boolean;
  confirming: string | null;
  onAsk: (id: string) => void;
  onConfirm: (k: ApiKeyInfo) => void;
  onCancel: () => void;
}) {
  // The clock when the table opened: a relative time needs no ticking while the modal is open.
  const [now] = useState(() => Math.floor(wallNow() / 1000));
  return (
    <div className={styles.tableBox}>
      <table className={`${ui.table} ${styles.keyTable}`} aria-label="API keys">
        <thead>
          <tr>
            <th className={ui.text}>Label</th>
            <th className={ui.text}>Profile</th>
            <th className={ui.text}>Scopes</th>
            <th className={ui.text} title="The key's last 4 characters">
              Key
            </th>
            <th className={ui.text}>Created</th>
            <th className={ui.text}>Expires</th>
            <th data-sticky="end">
              <span className={ui.srOnly}>Actions</span>
            </th>
          </tr>
        </thead>
        <tbody>
          {keys.map((k) => (
            <KeyRows
              key={k.id}
              k={k}
              now={now}
              busy={busy}
              confirming={confirming === k.id}
              onAsk={() => {
                onAsk(k.id);
              }}
              onConfirm={() => {
                onConfirm(k);
              }}
              onCancel={onCancel}
            />
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** The control that has the focus, to give it back when its request fails. */
function pressed(): HTMLElement | null {
  return document.activeElement instanceof HTMLElement ? document.activeElement : null;
}

function KeyRows({
  k,
  now,
  busy,
  confirming,
  onAsk,
  onConfirm,
  onCancel,
}: {
  k: ApiKeyInfo;
  now: number;
  busy: boolean;
  confirming: boolean;
  onAsk: () => void;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  // The row's Revoke hides while its confirm is open; Cancel gives it the focus back.
  const revoke = useRef<HTMLButtonElement>(null);
  const wasConfirming = useRef(false);
  useEffect(() => {
    if (wasConfirming.current && !confirming) revoke.current?.focus();
    wasConfirming.current = confirming;
  }, [confirming]);
  const cell = (child: ReactNode, title?: string) => (
    <td className={ui.text} title={title}>
      {child}
    </td>
  );
  return (
    <>
      <tr>
        <td className={`${ui.text} ${styles.labelCell}`} title={k.label}>
          {k.label}
        </td>
        {cell(
          <span className={ui.badge}>{k.role === 'market_maker' ? 'MM' : roleText(k.role)}</span>,
        )}
        <td className={ui.text}>
          <span className={styles.scopes}>
            {SCOPES.filter((s) => k.scopes.includes(s)).map((s) => (
              <span key={s} className={ui.badge}>
                {SCOPE_TEXT[s]}
              </span>
            ))}
          </span>
        </td>
        <td className={styles.keyCell}>{k.suffix === '' ? '—' : `…${k.suffix}`}</td>
        {cell(relativeText(k.created_at, now), utcText(k.created_at))}
        {cell(relativeText(k.expires_at, now), utcText(k.expires_at))}
        <td data-sticky="end">
          {!confirming && (
            <button
              ref={revoke}
              type="button"
              className={`${ui.button} ${ui.small} ${ui.ghostButton}`}
              aria-label={`Revoke ${k.label}`}
              disabled={busy}
              onClick={onAsk}
            >
              Revoke
            </button>
          )}
        </td>
      </tr>
      {confirming && (
        <tr className={styles.confirmRow}>
          <td colSpan={7}>
            <RevokeConfirm label={k.label} onConfirm={onConfirm} onCancel={onCancel} />
          </td>
        </tr>
      )}
    </>
  );
}

/**
 * The inline confirm of a revoke (as ConfirmBar): one click revoked at once
 * across every protocol, with no way back. The safe answer has the focus,
 * and Escape answers the confirm only (the modal stays open).
 */
function RevokeConfirm({
  label,
  onConfirm,
  onCancel,
}: {
  label: string;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  const cancel = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    cancel.current?.focus();
  }, []);
  return (
    <div
      className={styles.confirm}
      role="alertdialog"
      aria-label={`Revoke ${label}`}
      onKeyDown={(e) => {
        if (e.key !== 'Escape') return;
        e.stopPropagation();
        onCancel();
      }}
    >
      <Icon name="warning" />
      <span className={styles.confirmText}>
        <strong>Revoke {label}?</strong>
        <span className={`${ui.caption} ${ui.secondary}`}>
          Bots using it disconnect immediately from REST, WS, FIX and SBE.
        </span>
      </span>
      <span className={styles.confirmActions}>
        <button
          ref={cancel}
          type="button"
          className={`${ui.button} ${ui.small} ${ui.ghostButton}`}
          onClick={onCancel}
        >
          Cancel
        </button>
        <button
          type="button"
          className={`${ui.button} ${ui.small} ${ui.dangerButton}`}
          onClick={onConfirm}
        >
          Revoke
        </button>
      </span>
    </div>
  );
}
