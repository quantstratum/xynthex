import { useEffect, useState, type ReactNode } from 'react';
import { Logo } from '../ui/Logo';
import ui from '../ui/ui.module.css';
import { AdminError, changePassword, messageOf, signIn, type AdminSession } from './api';
import { onSubmit, TextField, useTitle } from './parts';
import styles from './Admin.module.css';

/** The shortest password the service takes (admin.rs MIN_PASSWORD_CHARS). */
export const MIN_PASSWORD = 12;

/** Why a new password cannot be sent, or `null`. */
export function passwordProblem(next: string, repeat: string): string | null {
  if (Array.from(next).length < MIN_PASSWORD)
    return `Use at least ${String(MIN_PASSWORD)} characters.`;
  return next === repeat ? null : 'The two passwords are not the same.';
}

export function Brand() {
  return (
    <div className={styles.brand}>
      <Logo size={20} />
      <span className={ui.heading}>Xynthex</span>
      <span className={`${ui.heading} ${ui.muted}`}>Admin</span>
    </div>
  );
}

export function Card({ title, children }: { title: string; children: ReactNode }) {
  useTitle(title);
  return (
    <main className={styles.gate}>
      <div className={styles.card}>
        <Brand />
        <h1 className={`${ui.title} ${styles.flat}`}>{title}</h1>
        {children}
      </div>
    </main>
  );
}

/** Seconds left of a wait the service asked for; 0 when there is none. */
function useWait(): [number, (secs: number) => void] {
  const [left, setLeft] = useState(0);
  useEffect(() => {
    if (left === 0) return;
    const t = setTimeout(() => {
      setLeft(left - 1);
    }, 1000);
    return () => {
      clearTimeout(t);
    };
  }, [left]);
  return [left, setLeft];
}

export function SignIn({
  ended,
  lastUsername,
  onSignedIn,
}: {
  /** Why the session before this one ended, or `null`. */
  ended: string | null;
  lastUsername: string;
  /** The password is kept only to change a temporary one. */
  onSignedIn: (s: AdminSession, password: string) => void;
}) {
  const [username, setUsername] = useState(lastUsername);
  const [password, setPassword] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [wait, setWait] = useWait();
  const send = async () => {
    if (busy || wait > 0) return;
    if (username.trim() === '' || password === '') {
      setError('Enter your username and password.');
      return;
    }
    setBusy(true);
    setError(null);
    try {
      onSignedIn(await signIn(username, password), password);
    } catch (e) {
      setPassword('');
      if (e instanceof AdminError && e.status === 429) setWait(e.retryAfter ?? 60);
      else setError(messageOf(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={ended === null ? 'Sign in' : 'Session ended'}>
      {ended !== null && (
        <p className={`${ui.label} ${ui.secondary} ${styles.flat}`} role="status">
          {ended}
        </p>
      )}
      <form className={styles.form} noValidate onSubmit={onSubmit(send)}>
        <TextField
          label="Username"
          name="username"
          autoComplete="username"
          autoFocus={lastUsername === ''}
          value={username}
          onValue={setUsername}
        />
        <TextField
          label="Password"
          name="password"
          type="password"
          autoComplete="current-password"
          autoFocus={lastUsername !== ''}
          value={password}
          error={error}
          onValue={(v) => {
            setPassword(v);
            setError(null);
          }}
        />
        {wait > 0 && (
          <p className={`${ui.caption} ${styles.warn} ${styles.flat}`}>
            <span role="alert">Too many attempts.</span>
            {` Try again in ${String(wait)} s.`}
          </p>
        )}
        <button
          type="submit"
          className={`${ui.button} ${ui.block}`}
          aria-disabled={busy}
          data-shut={busy || undefined}
          disabled={wait > 0}
        >
          {busy ? 'Signing in…' : ended === null ? 'Sign in' : 'Sign in again'}
        </button>
      </form>
      <p className={`${ui.caption} ${ui.muted} ${styles.flat}`}>
        Admin accounts are separate from trading accounts. Google sign in does not open this panel.
      </p>
    </Card>
  );
}

/** The new password's two fields and what sends them. */
export function PasswordForm({
  current,
  currentLabel = 'Current password',
  submit,
  onDone,
  onError,
  cancel,
}: {
  /** The password just typed at the sign in, or `null` to ask for it. */
  current: string | null;
  currentLabel?: string;
  submit: string;
  onDone: (s: AdminSession) => void;
  /** Takes a failure that is not the form's: a session that ended. */
  onError: (e: unknown) => boolean;
  cancel?: () => void;
}) {
  const [old, setOld] = useState('');
  const [next, setNext] = useState('');
  const [repeat, setRepeat] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const typed = (set: (v: string) => void) => (v: string) => {
    set(v);
    setError(null);
  };
  const send = async () => {
    if (busy) return;
    const problem = passwordProblem(next, repeat);
    if (problem !== null) {
      setError(problem);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      onDone(await changePassword(current ?? old, next));
    } catch (e) {
      if (!onError(e)) setError(messageOf(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <form className={styles.form} noValidate onSubmit={onSubmit(send)}>
      {current === null && (
        <TextField
          label={currentLabel}
          type="password"
          autoComplete="current-password"
          value={old}
          onValue={typed(setOld)}
        />
      )}
      <TextField
        label="New password"
        hint={`at least ${String(MIN_PASSWORD)} characters`}
        type="password"
        autoComplete="new-password"
        autoFocus={current !== null}
        value={next}
        onValue={typed(setNext)}
      />
      <TextField
        label="Repeat new password"
        type="password"
        autoComplete="new-password"
        value={repeat}
        error={error}
        onValue={typed(setRepeat)}
      />
      <div className={cancel === undefined ? undefined : `${ui.dialogActions} ${styles.actions}`}>
        {cancel !== undefined && (
          <button type="button" className={`${ui.button} ${ui.secondaryButton}`} onClick={cancel}>
            Cancel
          </button>
        )}
        <button
          type="submit"
          className={`${ui.button} ${cancel === undefined ? ui.block : ''}`}
          aria-disabled={busy}
          data-shut={busy || undefined}
        >
          {busy ? 'Saving…' : submit}
        </button>
      </div>
    </form>
  );
}
