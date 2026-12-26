# ADR 0021: API key scopes and closing a revoked key's sessions

Status: accepted (2026-12-15). Issues #25 and #26. The number is the next
free one when written; other ADRs written at the same time may renumber it
at merge.

## Context

ADR 0019 gave every account one kind of API key: an Ed25519 signed token
(`SignedTokenClaims`, `kind: api_key`) that trades over REST, WS, FIX and
SBE. Everything else about the account (its keys, deposits, profile and
cancel on disconnect) was reachable only with the web session cookie, so a
bot could not rotate its own key or top up its balance (#25).

Revoking a key, or deleting a guest, already reached `serve` through
`POST /api/v1/admin/revoke`, which put the `jti` (or the account) in the
shared `SignedTokenVerifier`'s revocation set. That refused the next
logon, but a WS, FIX or SBE session opened with the key before the revoke
stayed open and kept trading (#26). The revocation set also lived only in
the run's process: `serve` runs one process per run, so a revoked key
worked again from the next run on.

## Decision

### 1. Scopes in the signed claims, trade only by default

`SignedTokenClaims` gets `scopes: Vec<KeyScope>` with `KeyScope` one of
`trade` and `account`. The field is read with a default of `[trade]` and
left out of the payload when it is exactly `[trade]`, so every key minted
before scopes (and every gateway token, which is always trade only) keeps
its bytes, its signature and its meaning. The trading edges call
`verify_token`, which now refuses a token without `trade` (`TokenError::Scope`):
an account only key never trades. `xynthex-auth` calls `verify_any_scope`
and checks `account` itself.

The `api_keys` table gets `scopes TEXT NOT NULL DEFAULT 'trade'`, added
by the same idempotent column migration as `suffix`, so existing rows read
as trade only.

### 2. Account routes accept an API key as the bearer

`GET /auth/me`, `PATCH /auth/account`, `GET`/`POST /auth/api-keys`,
`DELETE /auth/api-keys/{id}` and `POST /auth/deposit` take either the
session cookie or `Authorization: Bearer <api key>`. A bearer must verify,
be an API key, be live in the database (not revoked, its user not
deleted, the guest not expired) and match its user; else 401. A live key
without `account` gets 403 on every route. Every keyed call goes through
the account rate limiter (429).

Guardrails, all enforced in `xynthex-auth`:

- A key never mints a key with a scope it lacks (403), and the new key's
  expiry is capped at the parent key's (and at a guest's own expiry); the
  answer says so with `"capped": true` (QA 93).
- A key cannot revoke itself unless the call says so
  (`?allow_self=true`, else 409): a bot rotating keys does not cut itself
  off by mistake.
- Every change (profile and COD, key created, key revoked, deposit) is in
  the audit log with `via`: `session` or `api_key:<id>`.

The web app's Account modal picks the scopes of a new key (Trade pressed,
Account not, at least one kept) and lists each key's scopes.

### 3. A revocation closes the sessions it names

The verifier keeps a registry of watches: each WS, FIX, SBE order entry
and SBE market data connection authenticated with a signed token registers
its grant (`jti` and account) after logon, with a callback that wakes the
connection's task. `revoke_jti` and `revoke_account` call the watches they
hit, outside the verifier's locks. The woken connection closes itself on
its own task, through the path every other close takes, so the hub sees
one close and the tape records it:

| Edge | What the client gets | Close on the tape |
|---|---|---|
| WS | Close frame, code `4003`, reason `NotAuthorized:revoked` | `Operator` |
| FIX | `Logout` (35=5) with `Text` (58) `NotAuthorized:revoked` | `Operator` |
| SBE order entry | FIXP `Terminate` with reason `NotAuthorized:revoked` | `Operator` |
| SBE market data | `MdLogonReject` `NotAuthorized`, then the close | (no order session) |

`CloseReason::Operator` already exists, so neither the core nor the tape
format changes. Revoking one key closes that key's sessions only; another
key's session of the same account stays. Deleting a guest revokes the
account and closes all of them. A watch is dropped with its connection.

An API key that expires closes its open sessions too (added 2026-12-26): the
verifier checks the watched keys every second, and the sessions end as in the
table with `NotAuthorized:expired` in place of `NotAuthorized:revoked`. The web
app's session token is not an API key: it lives minutes and only opens the
connection.

### 4. Revocations outlive the run

`serve` keeps every revocation `admin/revoke` applies in
`<runs_dir>/revocations.json` (next to `accounts.json`), with the expiry
`xynthex-auth` now sends (`expires_at`: the key's, or the guest's TTL; a
year when absent), and applies it to the next run's verifier before any
edge opens. Entries past their expiry are dropped when the file is read.

## Consequences

- A bot can run its account with a key of its own, and an operator can give
  out trade only keys knowing they cannot move funds or mint keys.
- A revoke takes effect on open sessions within one wake of the
  connection's task, not at the next logon.
- The trading path pays one extra check per logon (the scope) and one
  registry entry per signed session; nothing on the per message path.
- The docs site (separate repository) still needs the account API page.
