import { useCallback, useEffect, useId, useRef, useState, type SyntheticEvent } from 'react';
import {
  createApiKey,
  depositFunds,
  fetchAdminConfig,
  listApiKeys,
  revokeApiKey,
  saveAdminConfig,
  updateAccountPrefs,
  type AdminBotConfig,
  type ApiKeyInfo,
  type AuthPublicConfig,
  type AuthUser,
  type CreatedApiKey,
} from '../client/auth';
import { loopTab } from './popover';
import styles from './AccountModal.module.css';
import ui from './ui.module.css';

type Tab = 'profile' | 'keys' | 'admin';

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

export interface AccountModalProps {
  readonly user: AuthUser;
  readonly authConfig: AuthPublicConfig | null;
  readonly onUserChange: (u: AuthUser) => void;
  readonly onClose: () => void;
}

/** Account settings, API key management, self-service deposits, and admin bot controls. */
export function AccountModal({ user, authConfig, onUserChange, onClose }: AccountModalProps) {
  const [tab, setTab] = useState<Tab>('profile');
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const dialog = useRef<HTMLDivElement>(null);
  const titleId = useId();
  // A modal dialog: the focus moves in when it opens (to the selected tab)
  // and goes back to what held it (the Acct button) when it closes.
  useEffect(() => {
    const back = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    dialog.current?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')?.focus();
    return () => {
      back?.focus();
    };
  }, []);

  // Deposit state (USDC in whole units -> micro-USDC; XYZ in lots).
  const [usdcInput, setUsdcInput] = useState('100000');
  const [xyzInput, setXyzInput] = useState('0');

  // API keys state.
  const [keys, setKeys] = useState<readonly ApiKeyInfo[]>([]);
  const [keyLabel, setKeyLabel] = useState('');
  const [keyRole, setKeyRole] = useState<'retail' | 'market_maker'>(
    user.role === 'market_maker' ? 'market_maker' : 'retail',
  );
  const [createdKey, setCreatedKey] = useState<CreatedApiKey | null>(null);

  // Admin bot config state.
  const [botCfg, setBotCfg] = useState<AdminBotConfig | null>(null);
  const [makersInput, setMakersInput] = useState('5');
  const [takersInput, setTakersInput] = useState('50');

  const refreshKeys = useCallback(async () => {
    try {
      setKeys(await listApiKeys());
    } catch (e) {
      setNotice(e instanceof Error ? e.message : 'Failed to load API keys');
    }
  }, []);

  useEffect(() => {
    if (tab !== 'keys') return;
    void listApiKeys()
      .then((list) => {
        setKeys(list);
      })
      .catch((e: unknown) => {
        setNotice(e instanceof Error ? e.message : 'Failed to load API keys');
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
        setNotice(e instanceof Error ? e.message : 'Failed to load admin config');
      });
  }, [tab, user.isAdmin]);

  const handleRoleChange = async (role: 'retail' | 'market_maker') => {
    setBusy(true);
    setNotice(null);
    try {
      const updated = await updateAccountPrefs({ role });
      onUserChange(updated);
      setNotice(
        `Trading profile updated to ${role === 'market_maker' ? 'Market Maker' : 'Retail'}.`,
      );
    } catch (e) {
      setNotice(e instanceof Error ? e.message : 'Update failed');
    } finally {
      setBusy(false);
    }
  };

  const handleDeposit = async (e: SyntheticEvent) => {
    e.preventDefault();
    const usdc = parseWholeInt(usdcInput);
    const xyz = parseWholeInt(xyzInput);
    if (usdc === null || xyz === null || usdc + xyz === 0) {
      setNotice('Enter a positive USDC or XYZ amount.');
      return;
    }
    setBusy(true);
    setNotice(null);
    try {
      await depositFunds(usdc * 1_000_000, xyz);
      setNotice(`Deposit queued: +${String(usdc)} USDC, +${String(xyz)} XYZ.`);
    } catch (err) {
      setNotice(err instanceof Error ? err.message : 'Deposit failed');
    } finally {
      setBusy(false);
    }
  };

  const handleCreateKey = async (e: SyntheticEvent) => {
    e.preventDefault();
    const label = keyLabel.trim();
    if (label.length === 0) {
      setNotice('Enter a label for the API key.');
      return;
    }
    setBusy(true);
    setNotice(null);
    try {
      const created = await createApiKey(label, keyRole);
      setCreatedKey(created);
      setKeyLabel('');
      await refreshKeys();
    } catch (err) {
      setNotice(err instanceof Error ? err.message : 'Failed to create API key');
    } finally {
      setBusy(false);
    }
  };

  const handleRevoke = async (id: string) => {
    setBusy(true);
    setNotice(null);
    try {
      await revokeApiKey(id);
      await refreshKeys();
      setNotice('API key revoked across REST, WS, FIX, and SBE.');
    } catch (err) {
      setNotice(err instanceof Error ? err.message : 'Failed to revoke key');
    } finally {
      setBusy(false);
    }
  };

  const handleSaveBots = async (applyNow: boolean) => {
    const makers = parseWholeInt(makersInput);
    const takers = parseWholeInt(takersInput);
    if (makers === null || takers === null || makers < 1 || takers < 1) {
      setNotice('Makers and takers must each be at least 1.');
      return;
    }
    setBusy(true);
    setNotice(null);
    try {
      const saved = await saveAdminConfig(makers, takers, applyNow);
      setBotCfg(saved);
      setNotice(
        applyNow
          ? 'Bot counts saved and run restart requested.'
          : 'Bot counts saved for the next run.',
      );
    } catch (err) {
      setNotice(err instanceof Error ? err.message : 'Failed to save bot config');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className={styles.backdrop}>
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
          <div>
            <h2 id={titleId} className={`${ui.heading} ${styles.title}`}>
              Account {String(user.accountId)}
            </h2>
            <div className={`${ui.caption} ${ui.muted}`}>
              {user.kind === 'google'
                ? (user.email ?? 'Google account')
                : 'Temporary guest account (deleted on logout or 24h idle)'}{' '}
              · FIX SenderCompID: {user.senderCompId}
            </div>
          </div>
          <button type="button" className={`${ui.button} ${ui.secondaryButton}`} onClick={onClose}>
            Close
          </button>
        </div>

        <div className={styles.tabs} role="tablist">
          <button
            type="button"
            role="tab"
            aria-selected={tab === 'profile'}
            className={`${styles.tab} ${tab === 'profile' ? styles.tabActive : ''}`}
            onClick={() => {
              setTab('profile');
            }}
          >
            Profile &amp; Funds
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tab === 'keys'}
            className={`${styles.tab} ${tab === 'keys' ? styles.tabActive : ''}`}
            onClick={() => {
              setTab('keys');
            }}
          >
            API Keys
          </button>
          {user.isAdmin && (
            <button
              type="button"
              role="tab"
              aria-selected={tab === 'admin'}
              className={`${styles.tab} ${tab === 'admin' ? styles.tabActive : ''}`}
              onClick={() => {
                setTab('admin');
              }}
            >
              Admin Bots
            </button>
          )}
        </div>

        {notice !== null && (
          <div className={styles.banner} role="status">
            {notice}
          </div>
        )}

        {tab === 'profile' && (
          <div className={styles.section}>
            <div className={styles.row}>
              <span className={ui.caption}>Trading profile:</span>
              <button
                type="button"
                className={ui.button}
                disabled={busy || user.role === 'retail'}
                onClick={() => {
                  void handleRoleChange('retail');
                }}
              >
                Retail
              </button>
              <button
                type="button"
                className={ui.button}
                disabled={busy || user.role === 'market_maker'}
                onClick={() => {
                  void handleRoleChange('market_maker');
                }}
              >
                Market Maker
              </button>
            </div>

            <form
              className={styles.section}
              onSubmit={(e) => {
                void handleDeposit(e);
              }}
            >
              <div className={ui.heading}>Add Funds</div>
              <div className={styles.row}>
                <label className={styles.field}>
                  <span className={ui.caption}>USDC</span>
                  <input
                    className={styles.input}
                    type="number"
                    min={0}
                    value={usdcInput}
                    onChange={(e) => {
                      setUsdcInput(e.target.value);
                    }}
                  />
                </label>
                <label className={styles.field}>
                  <span className={ui.caption}>XYZ (lots)</span>
                  <input
                    className={styles.input}
                    type="number"
                    min={0}
                    value={xyzInput}
                    onChange={(e) => {
                      setXyzInput(e.target.value);
                    }}
                  />
                </label>
              </div>
              <button type="submit" className={ui.button} disabled={busy}>
                Deposit into live market
              </button>
            </form>
          </div>
        )}

        {tab === 'keys' && (
          <div className={styles.section}>
            <form
              className={styles.row}
              onSubmit={(e) => {
                void handleCreateKey(e);
              }}
            >
              <input
                className={styles.input}
                placeholder="Key label (e.g. mm-bot-1)"
                value={keyLabel}
                onChange={(e) => {
                  setKeyLabel(e.target.value);
                }}
              />
              <select
                className={styles.input}
                value={keyRole}
                onChange={(e) => {
                  setKeyRole(e.target.value === 'market_maker' ? 'market_maker' : 'retail');
                }}
              >
                <option value="retail">Retail</option>
                <option value="market_maker">Market Maker</option>
              </select>
              <button type="submit" className={ui.button} disabled={busy}>
                Create API Key
              </button>
            </form>

            {createdKey !== null && (
              <div className={styles.section}>
                <div className={ui.caption}>
                  Copy your unified token now (works for REST, WS, FIX Password 554, and SBE):
                </div>
                <div className={styles.tokenBox}>{createdKey.token}</div>
                <div className={styles.row}>
                  <button
                    type="button"
                    className={ui.button}
                    onClick={() => {
                      void navigator.clipboard.writeText(createdKey.token);
                      setNotice('Token copied to clipboard.');
                    }}
                  >
                    Copy token
                  </button>
                  <span className={`${ui.caption} ${ui.muted}`}>
                    FIX SenderCompID: {createdKey.senderCompId}
                  </span>
                </div>
              </div>
            )}

            {authConfig !== null && (
              <div className={`${ui.caption} ${ui.muted}`}>
                {authConfig.apiOrigin !== '' && <div>REST / WS: {authConfig.apiOrigin}</div>}
                {authConfig.fixEndpoint !== '' && (
                  <div>FIX 4.4 (TLS): {authConfig.fixEndpoint}</div>
                )}
                {authConfig.sbeOeEndpoint !== '' && (
                  <div>SBE Order Entry (TLS): {authConfig.sbeOeEndpoint}</div>
                )}
                {authConfig.sbeMdEndpoint !== '' && (
                  <div>SBE Market Data (TLS): {authConfig.sbeMdEndpoint}</div>
                )}
              </div>
            )}

            <div className={styles.list}>
              {keys.length === 0 ? (
                <div className={`${ui.caption} ${ui.muted}`}>No active API keys yet.</div>
              ) : (
                keys.map((k) => (
                  <div key={k.id} className={styles.item}>
                    <div>
                      <div>
                        <strong>{k.label}</strong> ({k.role})
                      </div>
                      <div className={`${ui.caption} ${ui.muted}`}>{k.prefix}…</div>
                    </div>
                    <button
                      type="button"
                      className={ui.button}
                      disabled={busy}
                      onClick={() => {
                        void handleRevoke(k.id);
                      }}
                    >
                      Revoke
                    </button>
                  </div>
                ))
              )}
            </div>
          </div>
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
                <span className={ui.caption}>Market Makers (min 1)</span>
                <input
                  className={styles.input}
                  type="number"
                  min={1}
                  max={50}
                  value={makersInput}
                  onChange={(e) => {
                    setMakersInput(e.target.value);
                  }}
                />
              </label>
              <label className={styles.field}>
                <span className={ui.caption}>Takers / Noise Traders (min 1)</span>
                <input
                  className={styles.input}
                  type="number"
                  min={1}
                  max={2000}
                  value={takersInput}
                  onChange={(e) => {
                    setTakersInput(e.target.value);
                  }}
                />
              </label>
            </div>
            <div className={styles.row}>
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
  );
}
