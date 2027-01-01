import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { useMedia } from '../ui/hooks';
import { Icon, type IconName } from '../ui/Icon';
import { loopTab } from '../ui/popover';
import ui from '../ui/ui.module.css';
import { AdminError, messageOf, readSession, signOut, stayActive, type AdminSession } from './api';
import { Accounts } from './Accounts';
import type { Drafts } from './ActorForm';
import { Actors } from './Actors';
import { Administrators } from './Administrators';
import { AuditLog } from './AuditLog';
import { Overview } from './Overview';
import { RunControl, StopDialog } from './RunControl';
import { Brand, Card, PasswordForm, SignIn } from './SignIn';
import { useTitle } from './parts';
import { phaseText, shortId, timeLeft, useVenue, type Run } from './venue';
import styles from './Admin.module.css';

const PRODUCTION = 'xynthex.quantstratum.com';
/** How often an open panel asks whether its session still stands. */
export const CHECK_MS = 60_000;
/** While it is used, how often it says so to the service, in seconds. */
const ACTIVE_SECS = 60;
/** Where the menu is always on screen (Admin.module.css). */
const WIDE = '(width >= 1024px)';

type Section = 'overview' | 'actors' | 'accounts' | 'run' | 'administrators' | 'audit';
const SECTIONS: readonly {
  readonly id: Section;
  readonly label: string;
  readonly icon: IconName;
}[] = [
  { id: 'overview', label: 'Overview', icon: 'layout' },
  { id: 'actors', label: 'Actors', icon: 'sliders' },
  { id: 'accounts', label: 'Accounts', icon: 'user' },
  { id: 'run', label: 'Run control', icon: 'seal' },
  { id: 'administrators', label: 'Administrators', icon: 'lock' },
  { id: 'audit', label: 'Audit log', icon: 'list' },
];

const sectionOf = (hash: string): Section =>
  SECTIONS.find((s) => `#${s.id}` === hash.split('/')[0])?.id ?? 'overview';

type View =
  | { readonly at: 'loading' | 'off' }
  | { readonly at: 'down'; readonly why: string }
  | { readonly at: 'out'; readonly ended: string | null; readonly username: string }
  | { readonly at: 'in'; readonly session: AdminSession; readonly password: string | null };

/** Why a session ended; `lastActive` is when the service last heard that the page is used. */
export function endedText(session: AdminSession, lastActive: number, now: number): string {
  if (now >= session.expiresAt) return 'A session lasts 12 h at most. Sign in to continue.';
  if (now - lastActive >= session.idleSecs)
    return 'You were signed out after 30 min without activity.';
  return 'Your session was closed: signed out in another tab, or by an administrator.';
}

const NO_DRAFTS: Drafts = new Map();

/**
 * The focus went away with the section left, with the link followed in it for
 * one: it goes to the link that led to `from`, so on the way back; else to the
 * tab the address is about, or to the title. A detail that opened has it already.
 */
function arrive(main: HTMLElement, from: string) {
  const at = document.activeElement;
  if (at !== null && at !== document.body) return;
  const hash = from.includes('#') ? from.slice(from.indexOf('#')) : null;
  const back = Array.from(main.querySelectorAll('a')).find((a) => a.getAttribute('href') === hash);
  const tab = location.hash.includes('/')
    ? main.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')
    : null;
  (back ?? tab ?? main.querySelector<HTMLElement>('h1'))?.focus();
}

const nowSecs = () => Math.floor(Date.now() / 1000);

export function Admin() {
  const [view, setView] = useState<View>({ at: 'loading' });
  // What is typed and not saved outlives a session that ends, in this page's
  // memory only, for the administrator who typed it.
  const [kept, setKept] = useState<{ readonly by: string; readonly drafts: Drafts }>({
    by: '',
    drafts: NO_DRAFTS,
  });
  const unsaved = kept.drafts.size > 0;
  // Only while there is something to lose: a page that listens to this may
  // not come back whole from the browser's history.
  useEffect(() => {
    if (!unsaved) return;
    const ask = (e: BeforeUnloadEvent) => {
      e.preventDefault();
    };
    window.addEventListener('beforeunload', ask);
    return () => {
      window.removeEventListener('beforeunload', ask);
    };
  }, [unsaved]);
  const enter = useCallback((session: AdminSession, password: string | null = null) => {
    setKept((was) =>
      was.by === session.username ? was : { by: session.username, drafts: NO_DRAFTS },
    );
    setView({ at: 'in', session, password });
  }, []);
  const onDrafts = useCallback((by: string, next: (was: Drafts) => Drafts) => {
    // An answer may come once another administrator is here.
    setKept((was) => (was.by === by ? { by, drafts: next(was.drafts) } : was));
  }, []);

  const open = useCallback(
    () =>
      readSession().then(
        (session) => {
          enter(session);
        },
        (e: unknown) => {
          const status = e instanceof AdminError ? e.status : 0;
          setView(
            status === 401
              ? { at: 'out', ended: null, username: '' }
              : status === 404
                ? { at: 'off' }
                : { at: 'down', why: messageOf(e) },
          );
        },
      ),
    [enter],
  );
  useEffect(() => {
    void open();
  }, [open]);

  const onLeave = useCallback((ended: string | null, username: string) => {
    setView({ at: 'out', ended, username });
  }, []);

  if (view.at === 'in') {
    const { session, password } = view;
    return session.mustChangePassword ? (
      <>
        <Strip username={session.username} />
        <Card title="Set a new password">
          <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
            This is the first sign in with a temporary password. Choose your own to continue;
            nothing else works until then.
          </p>
          <PasswordForm
            current={password}
            currentLabel="Temporary password"
            submit="Save and continue"
            onDone={enter}
            onError={(e) => {
              if (!(e instanceof AdminError) || e.status !== 401) return false;
              onLeave('Your session ended. Sign in again.', session.username);
              return true;
            }}
          />
        </Card>
      </>
    ) : (
      <Panel
        key={session.username}
        session={session}
        drafts={kept.drafts}
        onDrafts={onDrafts}
        onOther={enter}
        onLeave={onLeave}
      />
    );
  }
  return (
    <>
      <Strip username={null} />
      {view.at === 'loading' && (
        <p className={`${styles.gate} ${ui.muted}`} role="status">
          Loading…
        </p>
      )}
      {view.at === 'off' && (
        <Card title="The admin panel is off">
          <p className={`${ui.label} ${ui.secondary} ${styles.flat}`}>
            This deployment has no administrator. The deployment guide says how to create the first
            one.
          </p>
        </Card>
      )}
      {view.at === 'down' && (
        <Card title="The panel did not load">
          <p className={`${ui.label} ${ui.secondary} ${styles.flat}`} role="alert">
            {view.why}
          </p>
          <button type="button" className={ui.button} onClick={() => void open()}>
            Try again
          </button>
        </Card>
      )}
      {view.at === 'out' && (
        <SignIn
          ended={
            view.ended !== null && unsaved
              ? `${view.ended} Your changes to the actors were not saved: they are kept for ${kept.by} while this page stays open.`
              : view.ended
          }
          lastUsername={view.username}
          onSignedIn={(session, password) => {
            enter(session, session.mustChangePassword ? password : null);
          }}
        />
      )}
    </>
  );
}

/** The strip on top that no trading screen has. */
function Strip({
  username,
  onSignOut,
  children,
}: {
  username: string | null;
  onSignOut?: () => void;
  children?: ReactNode;
}) {
  const where = location.hostname === PRODUCTION ? 'production' : location.host;
  return (
    <header className={styles.top}>
      <div className={styles.strip}>
        <strong className={ui.overline}>Admin</strong>
        <span className={styles.stripText}>
          <span className={styles.wide}>Xynthex operator console · </span>
          {`${where} · ${__XYNTHEX_VERSION__}`}
        </span>
        <span className={ui.spacer} />
        {username === null ? (
          <span>Not signed in</span>
        ) : (
          <span className={styles.who}>
            <span className={styles.wide}>Signed in as </span>
            {username}
          </span>
        )}
        {onSignOut !== undefined && (
          <button type="button" className={styles.signOut} onClick={onSignOut}>
            Sign out
          </button>
        )}
      </div>
      {children}
    </header>
  );
}

function Panel({
  session,
  drafts,
  onDrafts,
  onOther,
  onLeave,
}: {
  session: AdminSession;
  drafts: Drafts;
  onDrafts: (by: string, next: (was: Drafts) => Drafts) => void;
  /** Another administrator signed in, in another tab. */
  onOther: (session: AdminSession) => void;
  onLeave: (ended: string | null, username: string) => void;
}) {
  const [section, setSection] = useState<Section>(() => sectionOf(location.hash));
  // Choosing a section again reads it again.
  const [visit, setVisit] = useState(0);
  const [menu, setMenu] = useState(false);
  const [notOut, setNotOut] = useState(false);
  const { username } = session;
  const setDrafts = useCallback(
    (next: (was: Drafts) => Drafts) => {
      onDrafts(username, next);
    },
    [onDrafts, username],
  );
  /** The run the dialog asks about: the next one is another. */
  const [stopping, setStopping] = useState<Run | null>(null);
  const lastActive = useRef(nowSecs() - ACTIVE_SECS);
  const wide = useMedia(WIDE);
  // A menu left open on a narrow window is no menu on a wide one.
  if (wide && menu) setMenu(false);
  const menuPanel = useRef<HTMLElement>(null);
  const menuButton = useRef<HTMLButtonElement>(null);
  const main = useRef<HTMLElement>(null);
  // The section was chosen in the open menu, which closes under the focus.
  const fromMenu = useRef(false);
  /** The next address comes from the menu, not from a link of a section or the browser's Back. */
  const byMenu = useRef(false);
  useTitle(SECTIONS.find((s) => s.id === section)?.label ?? 'Panel');

  const onError = useCallback(
    (e: unknown): boolean => {
      if (!(e instanceof AdminError) || e.status !== 401) return false;
      onLeave(endedText(session, lastActive.current, nowSecs()), session.username);
      return true;
    },
    [onLeave, session],
  );

  const live = useVenue(onError);
  const run = live.reading?.now.run ?? null;
  const stopOpener = useRef<HTMLElement | null>(null);
  const askStop = useCallback(
    (from: HTMLElement) => {
      // The open menu goes, with its button in it.
      stopOpener.current = menu ? menuButton.current : from;
      setMenu(false);
      setStopping(run);
    },
    [run, menu],
  );

  useEffect(() => {
    let telling = false;
    const active = () => {
      const now = nowSecs();
      if (telling || now - lastActive.current < ACTIVE_SECS) return;
      telling = true;
      stayActive()
        .then(
          () => {
            lastActive.current = now;
          },
          (e: unknown) => {
            onError(e);
          },
        )
        .finally(() => {
          telling = false;
        });
    };
    // Opening the page is an action too.
    active();
    // Asking is no activity: an unattended panel still signs out.
    const check = () => {
      if (document.hidden) return;
      readSession().then((s) => {
        if (s.username !== username) onOther(s);
      }, onError);
    };
    const onHash = (e: HashChangeEvent) => {
      const menu = byMenu.current;
      byMenu.current = false;
      setSection(sectionOf(location.hash));
      setVisit((n) => n + 1);
      // Once every listener has answered and the section is on screen.
      setTimeout(() => {
        if (main.current !== null) arrive(main.current, menu ? '' : e.oldURL);
      });
    };
    const timer = setInterval(check, CHECK_MS);
    window.addEventListener('click', active);
    window.addEventListener('keydown', active);
    // Reading a long page is using it.
    window.addEventListener('wheel', active, { passive: true });
    window.addEventListener('touchmove', active, { passive: true });
    window.addEventListener('hashchange', onHash);
    document.addEventListener('visibilitychange', check);
    return () => {
      clearInterval(timer);
      window.removeEventListener('click', active);
      window.removeEventListener('keydown', active);
      window.removeEventListener('wheel', active);
      window.removeEventListener('touchmove', active);
      window.removeEventListener('hashchange', onHash);
      document.removeEventListener('visibilitychange', check);
    };
  }, [onError, onOther, username]);

  const closeMenu = useCallback(() => {
    setMenu(false);
    menuButton.current?.focus();
  }, []);
  useEffect(() => {
    if (!menu) return;
    menuPanel.current?.querySelector<HTMLElement>('[aria-current]')?.focus();
    // Wherever the focus is: a click on the menu's empty part takes it out.
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') closeMenu();
    };
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('keydown', onKey);
    };
  }, [menu, closeMenu]);
  useEffect(() => {
    if (!fromMenu.current) return;
    fromMenu.current = false;
    main.current?.querySelector<HTMLElement>('h1')?.focus();
  }, [visit]);

  const leave = async () => {
    try {
      await signOut();
      setDrafts(() => NO_DRAFTS);
      onLeave(null, '');
    } catch (e) {
      // It had ended already: leaving was meant all the same.
      if (onError(e)) setDrafts(() => NO_DRAFTS);
      else setNotOut(true);
    }
  };

  return (
    <div className={styles.app}>
      <Strip username={session.username} onSignOut={() => void leave()}>
        <div className={styles.bar}>
          <Brand />
          <span className={ui.spacer} />
          <button
            ref={menuButton}
            type="button"
            className={styles.iconButton}
            aria-label="Menu"
            aria-expanded={menu}
            onClick={() => {
              setMenu(true);
            }}
          >
            <Icon name="menu" />
          </button>
        </div>
      </Strip>
      <div className={styles.body}>
        <nav
          ref={menuPanel}
          aria-label="Sections"
          className={styles.nav}
          data-open={menu}
          onKeyDown={(e) => {
            if (menu) loopTab(e, menuPanel.current);
          }}
        >
          <div className={styles.navHead}>
            <span className={ui.title}>Menu</span>
            <span className={ui.spacer} />
            <button
              type="button"
              className={styles.iconButton}
              aria-label="Close menu"
              onClick={closeMenu}
            >
              <Icon name="close" />
            </button>
          </div>
          <div className={styles.navBrand}>
            <Brand />
          </div>
          {SECTIONS.map((s) => (
            <a
              key={s.id}
              href={`#${s.id}`}
              className={styles.navItem}
              aria-current={section === s.id ? 'page' : undefined}
              onClick={() => {
                fromMenu.current = menu;
                byMenu.current = location.hash !== `#${s.id}`;
                if (section === s.id) setVisit((n) => n + 1);
                setMenu(false);
              }}
            >
              <Icon name={s.icon} />
              {s.label}
            </a>
          ))}
          {run !== null && live.reading !== null && (
            <div className={styles.runCard}>
              <span
                className={`${ui.badge} ${run.phase === 'live' ? styles.badgeOk : styles.badgeWarn}`}
              >
                {phaseText(run)}
              </span>
              <span className={`${ui.caption} ${ui.secondary}`}>
                {[`Run ${shortId(run.runId)}`, timeLeft(run, live.reading.at)]
                  .filter((t) => t !== null)
                  .join(' · ')}
              </span>
              {run.phase === 'live' && (
                <button
                  type="button"
                  className={`${ui.button} ${ui.dangerOutline} ${ui.small}`}
                  onClick={(e) => {
                    askStop(e.currentTarget);
                  }}
                >
                  Stop run…
                </button>
              )}
            </div>
          )}
        </nav>
        <main ref={main} className={styles.main}>
          {notOut && (
            <p role="alert" className={`${ui.notice} ${ui.noticeError} ${styles.flat}`}>
              You are still signed in: the service did not confirm the sign out. Try again.
            </p>
          )}
          {section === 'overview' && <Overview live={live} />}
          {section === 'actors' && (
            <Actors live={live} drafts={drafts} onDrafts={setDrafts} onError={onError} />
          )}
          {section === 'accounts' && <Accounts live={live} onError={onError} />}
          {section === 'run' && <RunControl live={live} onError={onError} onStop={askStop} />}
          {section === 'administrators' && (
            <Administrators key={visit} me={session.id} onError={onError} />
          )}
          {section === 'audit' && <AuditLog key={visit} onError={onError} />}
        </main>
      </div>
      {stopping !== null && (
        <StopDialog
          run={stopping}
          ended={run?.runId !== stopping.runId}
          openerRef={stopOpener}
          onError={onError}
          onClose={() => {
            setStopping(null);
          }}
        />
      )}
    </div>
  );
}
