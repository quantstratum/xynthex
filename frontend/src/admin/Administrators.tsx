import { useCallback, useEffect, useRef, useState, type RefObject } from 'react';
import { CopyButton } from '../ui/CopyButton';
import ui from '../ui/ui.module.css';
import {
  addAdministrator,
  closeSessions,
  disable,
  enable,
  listAdministrators,
  messageOf,
  resetPassword,
  utc,
  type Administrator,
  type NewPassword,
} from './api';
import { Dialog, LoadError, Loading, onSubmit, TextField } from './parts';
import { PasswordForm } from './SignIn';
import styles from './Admin.module.css';

/** What a username may be (admin.rs username_problem). */
const USERNAME = /^[A-Za-z0-9-]{3,32}$/;
const USERNAME_RULE = '3 to 32 letters, digits or -';

type Open =
  | { readonly kind: 'add' | 'own' }
  | { readonly kind: 'reset' | 'disable'; readonly of: Administrator }
  | { readonly kind: 'password'; readonly made: NewPassword; readonly added: boolean };

function State({ of }: { of: Administrator }) {
  if (of.disabled) return <span className={ui.badge}>Disabled</span>;
  return of.mustChangePassword ? (
    <span className={`${ui.badge} ${styles.badgeWarn}`}>Temporary password</span>
  ) : (
    <span className={`${ui.badge} ${styles.badgeOk}`}>Enabled</span>
  );
}

export function Administrators({
  me,
  onError,
}: {
  /** The id of who is signed in. */
  me: string;
  /** Takes a failure that ends the session; false for any other. */
  onError: (e: unknown) => boolean;
}) {
  const [list, setList] = useState<readonly Administrator[] | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [notice, setNotice] = useState<{ text: string; error: boolean } | null>(null);
  const [open, setOpen] = useState<Open | null>(null);
  const [busy, setBusy] = useState(false);
  // The row of the action under way: its button may be gone when it ends.
  const actedOn = useRef<HTMLElement | null>(null);
  /** The button that opened the dialog on screen. */
  const opener = useRef<HTMLElement | null>(null);
  const close = () => {
    setOpen(null);
  };

  const load = useCallback(
    () =>
      listAdministrators().then(
        (l) => {
          setList(l);
          setFailed(null);
        },
        (e: unknown) => {
          if (!onError(e)) setFailed(messageOf(e));
        },
      ),
    [onError],
  );
  useEffect(() => {
    void load();
  }, [load]);
  useEffect(() => {
    const row = actedOn.current;
    actedOn.current = null;
    if (row !== null && document.activeElement === document.body)
      row.querySelector<HTMLElement>('button')?.focus();
  }, [list]);

  /** One change: what it says when done, and the list again. */
  const run = async (work: () => Promise<string | null>) => {
    if (busy) return;
    actedOn.current = document.activeElement?.closest('tr') ?? null;
    setBusy(true);
    setNotice(null);
    try {
      const said = await work();
      if (said !== null) setNotice({ text: said, error: false });
    } catch (e) {
      close();
      if (!onError(e)) setNotice({ text: messageOf(e), error: true });
    } finally {
      setBusy(false);
      await load();
    }
  };

  const enabled = (list ?? []).filter((a) => !a.disabled).length;
  return (
    <>
      <header className={styles.head}>
        <h1 tabIndex={-1} className={`${ui.title} ${styles.flat}`}>
          Administrators
        </h1>
        {list !== null && (
          <span className={`${ui.caption} ${ui.muted}`}>
            {`${String(list.length)} administrator${list.length === 1 ? '' : 's'} · ${String(enabled)} enabled`}
          </span>
        )}
        <span className={ui.spacer} />
        <button
          type="button"
          className={`${ui.button} ${ui.small}`}
          onClick={(e) => {
            opener.current = e.currentTarget;
            setOpen({ kind: 'add' });
          }}
        >
          Add administrator
        </button>
      </header>
      <section className={styles.panel} aria-label="Administrators">
        <div role="status">
          {notice !== null && (
            <p
              className={`${ui.notice} ${notice.error ? ui.noticeError : styles.noticeOk} ${styles.flat}`}
            >
              {notice.text}
            </p>
          )}
        </div>
        {failed !== null ? (
          <LoadError what="administrators" why={failed} onRetry={() => void load()} />
        ) : list === null ? (
          <Loading what="administrators" />
        ) : (
          <table className={`${ui.table} ${styles.table}`}>
            <thead>
              <tr>
                <th className={ui.text}>Username</th>
                <th className={ui.text}>State</th>
                <th className={ui.text}>Last sign in</th>
                <th>Sessions</th>
                <th>
                  <span className={ui.srOnly}>Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {list.map((a) => (
                <tr key={a.id}>
                  <td className={`${ui.text} ${styles.name}`}>
                    {a.username}
                    {a.id === me && <span className={`${ui.caption} ${ui.muted}`}> you</span>}
                  </td>
                  <td className={ui.text}>
                    <State of={a} />
                  </td>
                  <td className={ui.text} data-label="Last sign in">
                    {a.lastSignInAt === null ? 'never' : utc(a.lastSignInAt)}
                  </td>
                  <td data-label="Sessions">{a.sessions}</td>
                  <td className={styles.rowActions}>
                    {a.id === me ? (
                      <>
                        <span className={`${ui.caption} ${ui.muted}`}>
                          You cannot disable yourself
                        </span>
                        <button
                          type="button"
                          className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
                          onClick={(e) => {
                            opener.current = e.currentTarget;
                            setOpen({ kind: 'own' });
                          }}
                        >
                          Change password
                        </button>
                      </>
                    ) : (
                      <>
                        {a.sessions > 0 && (
                          <button
                            type="button"
                            aria-label={`Close sessions of ${a.username}`}
                            className={`${ui.button} ${ui.ghostButton} ${ui.small}`}
                            aria-disabled={busy}
                            data-shut={busy || undefined}
                            onClick={() =>
                              void run(async () => {
                                await closeSessions(a.id);
                                return `${a.username} was signed out everywhere.`;
                              })
                            }
                          >
                            Close sessions
                          </button>
                        )}
                        {!a.disabled && (
                          <button
                            type="button"
                            aria-label={`Reset password of ${a.username}`}
                            className={`${ui.button} ${ui.ghostButton} ${ui.small}`}
                            onClick={(e) => {
                              opener.current = e.currentTarget;
                              setOpen({ kind: 'reset', of: a });
                            }}
                          >
                            Reset password…
                          </button>
                        )}
                        {a.disabled ? (
                          <button
                            type="button"
                            aria-label={`Enable ${a.username}`}
                            className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
                            aria-disabled={busy}
                            data-shut={busy || undefined}
                            onClick={() =>
                              void run(async () => {
                                await enable(a.id);
                                return `${a.username} can sign in again with the same password.`;
                              })
                            }
                          >
                            Enable
                          </button>
                        ) : (
                          <button
                            type="button"
                            aria-label={`Disable ${a.username}`}
                            className={`${ui.button} ${ui.dangerOutline} ${ui.small}`}
                            onClick={(e) => {
                              opener.current = e.currentTarget;
                              setOpen({ kind: 'disable', of: a });
                            }}
                          >
                            Disable…
                          </button>
                        )}
                      </>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        <p className={`${ui.caption} ${ui.muted} ${styles.note}`}>
          The last enabled administrator cannot be disabled. A new or reset password is temporary
          and must be changed at the next sign in.
        </p>
      </section>

      {open?.kind === 'add' && (
        <AddDialog
          openerRef={opener}
          onClose={close}
          onError={onError}
          onMade={(made) => {
            setOpen({ kind: 'password', made, added: true });
            void load();
          }}
        />
      )}
      {open?.kind === 'own' && (
        <Dialog title="Change your password" openerRef={opener} onClose={close}>
          <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
            Your other sessions are closed; this one stays open.
          </p>
          <PasswordForm
            current={null}
            submit="Change password"
            cancel={close}
            onError={onError}
            onDone={() => {
              close();
              setNotice({
                text: 'Password changed. Your other sessions were closed.',
                error: false,
              });
              void load();
            }}
          />
        </Dialog>
      )}
      {(open?.kind === 'reset' || open?.kind === 'disable') && (
        <Dialog
          title={
            open.kind === 'reset'
              ? `Reset the password of ${open.of.username}?`
              : `Disable ${open.of.username}?`
          }
          openerRef={opener}
          onClose={close}
        >
          <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
            {open.kind === 'reset'
              ? 'They are signed out now, and their password stops working. You get a temporary one to give them.'
              : 'They are signed out now and cannot sign in until an administrator enables them again.'}
          </p>
          <div className={`${ui.dialogActions} ${styles.actions}`}>
            <button
              type="button"
              data-first
              className={`${ui.button} ${ui.secondaryButton}`}
              onClick={close}
            >
              Cancel
            </button>
            <button
              type="button"
              className={`${ui.button} ${ui.dangerButton}`}
              aria-disabled={busy}
              data-shut={busy || undefined}
              onClick={() =>
                void run(async () => {
                  if (open.kind === 'reset') {
                    const made = await resetPassword(open.of.id);
                    setOpen({ kind: 'password', made, added: false });
                    return null;
                  }
                  await disable(open.of.id);
                  close();
                  return `${open.of.username} is disabled and signed out.`;
                })
              }
            >
              {open.kind === 'reset' ? 'Reset password' : 'Disable'}
            </button>
          </div>
        </Dialog>
      )}
      {open?.kind === 'password' && (
        <PasswordDialog made={open.made} added={open.added} openerRef={opener} onClose={close} />
      )}
    </>
  );
}

function AddDialog({
  openerRef,
  onClose,
  onMade,
  onError,
}: {
  openerRef: RefObject<HTMLElement | null>;
  onClose: () => void;
  onMade: (made: NewPassword) => void;
  onError: (e: unknown) => boolean;
}) {
  const [username, setUsername] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const send = async () => {
    if (busy) return;
    if (!USERNAME.test(username.trim())) {
      setError(`Use ${USERNAME_RULE}.`);
      return;
    }
    setBusy(true);
    try {
      onMade(await addAdministrator(username.trim()));
    } catch (e) {
      setBusy(false);
      if (!onError(e)) setError(messageOf(e));
    }
  };
  return (
    <Dialog title="Add administrator" openerRef={openerRef} onClose={onClose}>
      <form className={styles.form} noValidate onSubmit={onSubmit(send)}>
        <TextField
          label="Username"
          hint={USERNAME_RULE}
          autoComplete="off"
          value={username}
          error={error}
          onValue={(v) => {
            setUsername(v);
            setError(null);
          }}
        />
        <p className={`${ui.caption} ${ui.muted} ${styles.flat}`}>
          A temporary password is shown once after you add the administrator. Give it to them in
          person; they must change it at the first sign in.
        </p>
        <div className={`${ui.dialogActions} ${styles.actions}`}>
          <button type="button" className={`${ui.button} ${ui.secondaryButton}`} onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            className={ui.button}
            aria-disabled={busy}
            data-shut={busy || undefined}
          >
            {busy ? 'Adding…' : 'Add administrator'}
          </button>
        </div>
      </form>
    </Dialog>
  );
}

function PasswordDialog({
  made,
  added,
  openerRef,
  onClose,
}: {
  made: NewPassword;
  added: boolean;
  openerRef: RefObject<HTMLElement | null>;
  onClose: () => void;
}) {
  const box = useRef<HTMLElement>(null);
  const name = made.administrator.username;
  return (
    <Dialog
      title={added ? `${name} added` : `Password of ${name} reset`}
      openerRef={openerRef}
      onClose={onClose}
    >
      <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
        {`Give this temporary password to ${name} in person. They must change it at the next sign in.`}
      </p>
      <div className={styles.secret}>
        <code ref={box} className={ui.num}>
          {made.temporaryPassword}
        </code>
        <CopyButton
          text={made.temporaryPassword}
          target={box}
          what="the temporary password"
          className={`${ui.button} ${ui.secondaryButton} ${ui.small}`}
        />
      </div>
      <p className={`${ui.caption} ${styles.warn} ${styles.flat}`}>
        It will not be shown again. If it is lost, reset the password.
      </p>
      <div className={`${ui.dialogActions} ${styles.actions}`}>
        <button type="button" data-first className={ui.button} onClick={onClose}>
          Done
        </button>
      </div>
    </Dialog>
  );
}
