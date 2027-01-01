# ADR 0033: the admin panel and a roster that changes live

Status: accepted (31 December 2026); its first three parts are built: administrators and the audit log, the state of
the venue with the run control, and the stored roster. Replaces section 8 of ADR 0019.

## Context

The population of the hosted market is fixed in code
(`MarketProfile::LAYERED`, `TakerProfile::live`), so tuning it needs a
release, and nobody can see the whole state of the venue in one place. ADR
0019 section 8 planned a small panel: two counts, edited by Google accounts on
a list. The endpoints exist, but no run reads the counts.

An administrator needs to sign in, see the state of the venue, and add, remove
and configure market makers, traders and arbitrageurs while it runs.

Three facts of the current code shape the design:

- Verification replays the recorded inputs of the venue. It does not run the
  agents again, so a population that changes during a run does not affect it.
- The manifest records the market and taker profiles field by field, not by
  name, so a run can start with any valid population.
- Only external accounts carry across runs (ADR 0026). Every agent starts each
  run with its endowment and no position.

## Decision

### 1. Administrators are separate from traders

- `xynthex-auth` gets its own tables of administrators and of their sessions.
  An administrator has a username and a password, no trading account and no
  Google identity. `XYNTHEX_ADMIN_EMAILS`, `/auth/admin/config`,
  `/internal/admin-config` and the table `admin_config` are removed.
- The first administrator comes from a Docker secret, read through
  `XYNTHEX_ADMIN_BOOTSTRAP_FILE`: the username on the first line, the password
  on the second. It is read only while there is no administrator, and that
  password must be changed at the first sign in. Until then the session can do
  nothing else.
- Without the variable, or with an unreadable file and no administrator yet,
  the panel is off and its endpoints answer 404. The service still starts.
- Passwords are stored as Argon2id hashes. At most two are computed at once:
  the service has 256 MB. Failed sign ins are limited per address and per
  username, and the answer never tells which of the two fields was wrong.
- The session is a cookie of its own: `HttpOnly`, `Secure`,
  `SameSite=Strict`, valid 12 hours and ended after 30 minutes idle. A request
  that changes something must carry the site's own `Origin`.
- An administrator can create, disable and reset others. A new or reset
  password is temporary, as the first one is. The last enabled administrator
  cannot be disabled. A command of the service's binary, run inside its
  container, reads the secret again when nobody can sign in.

### 2. The browser talks to `xynthex-auth` only

The panel calls `/auth/admin/...`. The service checks the session, writes the
audit log and calls `serve` with the operator token, which never reaches the
browser. Every change is logged before it is sent, and its result after.

### 3. The roster

A roster is the full list of actors: for each, a stable id, a name, its family,
whether it is enabled, and the parameters of its family. The roster of the
build is the factory roster.

- `serve` owns it, in `<runs_dir>/roster.json`, and is its only writer: the
  rules that accept a population are already there. A write is atomic and
  carries the revision it was based on, so two administrators cannot overwrite
  each other's change unseen (409).
- It outlives runs and deploys, and so does the speed an administrator sets. An
  administrator can go back to the factory roster. The file keeps the version of its format.
- A run starts with the stored roster. If the file does not read or does not
  validate, the run starts with the factory roster and the panel says so: a
  roster never stops the venue from starting. The reason is `problem` in the
  answer of the roster and `rosterProblem` in `GET /api/v1/admin/state`, there
  only while there is one: a `reason`, with `file` when the file did not read or
  the `actor` at fault by its id, its name and the one it has in this run. So
  the overview does not read the roster. It ends when a roster is kept, not when
  the next run starts. A roster is judged whole: a change that leaves it invalid
  is refused.
- Drafts and named profiles (a saved population) are kept by `xynthex-auth`.
  Neither reaches `serve` until an administrator applies it.
- A market maker of a future belongs to its place in the calendar (the first
  future, the second), not to a date: it moves on when a future expires.
- Rules beyond those of the profiles: each linear book keeps at least one
  market maker, and the options keep theirs.
- As built: the base maker of each linear book, the options maker and the base
  parity arbitrageur are in every run and not in the roster. The manifest has
  one set of makers for the five futures, so a maker of the futures is one
  entry and five agents; a maker of one future only needs a new version of the
  manifest. Drafts and named profiles are not built. The speed has its own
  file, `<runs_dir>/speed.json`, so a change of it makes no roster stale.
- Makers of several books, which hedge, and the limit on the orders of all the
  actors together are in ADR 0034.

### 4. Now or at the next run

Both save the roster. The choice says only when the change begins.

- **Next run:** nothing else happens. A run lasts 20 minutes.
- **Now:** the host of the agents takes the change at its next index step, once
  a simulated second. It is not an input of the venue: what the tape records is
  what the change causes, that is, orders, cancels and account adjustments.
  Runs without a gateway have no such channel and stay deterministic.

A run that took a change is not a simulation that can be run again from its
manifest. It is marked so, and the registry refuses it.

### 5. What a live change does

- **Configure:** the actor's orders are cancelled and it starts again with the
  new parameters, on the same account, with its position.
- **Add:** each run declares reserve accounts per family, empty and idle. The
  new actor takes one, and an `AccountAdjust` gives it its endowment, as top
  ups do today. This needs no new input of the venue. When a family has no
  reserve left, the change waits for the next run and the panel says so.
- **Remove:** its orders are cancelled. If it has no position it is gone. If it
  has one it is *closing*: every 12 simulated seconds the host sends an
  immediate or cancel order for a tenth of the position it had, or less when
  the best prices show little, so a close takes about two minutes. An
  administrator can close the rest at once with a market order. A position
  still open at the end of the run ends with it, as every agent's does.
- **Deactivate:** as remove, but the actor stays in the roster, off, and can be
  activated again.

### 6. The state of the venue

Once a second `serve` publishes a read only snapshot to the operator: the run,
its verification and the previous one, the books, the protocols' sessions, the
actors (state, parameters, open orders, cash, position, profit) and the
external accounts. The host of the agents writes it aside, as it writes the
package counts today. No output of the venue depends on it.

## Delivery

Each step is a release of its own.

1. Sign in, administrators and audit log.
2. State of the venue, actors and accounts, read only; run control (speed and
   stop exist already).
3. The stored roster, applied at the next run, and the way back to the factory
   roster.
4. Changes now: configure, remove and close, add.

## Tests

- Sign in: the first administrator, the forced change, limits, expiry, the last
  administrator, and that no endpoint of the panel answers without a session.
- With the factory roster, a run's manifest is byte for byte the one of the
  build before.
- A damaged or invalid `roster.json` starts the factory roster.
- A run with every kind of live change passes its verification by replay.
- A removed actor ends without orders or position, and the cash of all accounts
  together still adds up.

## To measure before step 4

- What a reserve account costs per simulated second and in the tape: it decides
  how many each family has.
- Whether an `AccountAdjust` on an account that starts empty behaves as a top
  up does.

## Consequences

- The deployment needs one more secret. It must exist before the first deploy
  that names it.
- The market of the hosted venue can differ from the build's. A comparison
  between runs must read the manifest, not the version alone.
- `argon2` is a new dependency of `xynthex-auth`.
