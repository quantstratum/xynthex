# Web accounts and signing in again

The web app at the venue's address offers three ways in: a temporary
account, a Google account, or an account token pasted in the login's
**Account token** field.

## Temporary accounts

**Continue with Temporary Account (24h)** creates an account with no
registration. It lasts while you use it: each visit of the web app
moves its end to 24 hours later. It is deleted when you log out, or
after 24 hours without the web app open.

A temporary account has no password. To sign in to it again later, from
another browser or once this one has dropped the session:

1. Open **Acct > Manage account & API keys**, tab **Profile & Funds**.
2. Under **Sign in again later**, press **Create sign-in token**.
3. Copy the token with **Copy token** and keep it somewhere safe; it is
   shown once.
4. Later, paste it in the login page's **Account token** field and
   press **Connect**.

The token is an API key with the `trade` scope, labelled `sign-in`; it
is listed under **API Keys**, where you can revoke it. It expires at
the time shown beside it, even if you trade with it; the account is
never deleted for idleness before then.

**Close the tab instead of logging out.** Logging out deletes the
temporary account with its balances, orders and API keys, the sign-in
token included; the app asks before it does. Closing the tab keeps you
signed in: the session is a cookie of this browser, renewed while the
web app is open, so opening the app again in this browser (in any tab)
within 24 hours goes straight back to the account. A private window
forgets the cookie when its last window closes; use a sign-in token
then.

Signed in with a pasted token, the web app trades on the account; the
account settings (**Manage account & API keys**) need the account's own
session and are not shown. **Remember the pasted token in this tab until
it closes** keeps a pasted token in the tab's session storage only: a
reload of the tab reconnects with it, while a new tab, or the tab once
closed, asks for it again. It has no effect on a temporary or Google
account, whose session is the browser cookie.

## Google accounts

**Continue with Google** keeps the account across sign ins; logging out
ends the session only. The session is a cookie of this browser that
lasts 7 days from signing in, also after the tab closes. API keys for bots are made under **API Keys**
(see [REST order entry with curl](rest-orders.md)).

## Runs

The venue at https://xynthex.quantstratum.com trades in runs, one after
another. What follows holds for every account, however it signs in
(temporary, Google, a pasted token or an API key).

**How long a run lasts.** A run is 1,200 s of simulated time at speed 1,
about 20 minutes of wall time. These are the deployment's defaults
(`XYNTHEX_LENGTH` and `XYNTHEX_SPEED`, `docs/deploy.md`), not constants
of the venue: read the length from the run itself, as below. When a run
ends it is closed (the `sealing` phase, seconds) and the next one starts
at once; it can wait in `starting` while earlier runs are still being
verified.

**Prices and accounts carry on.** Each run continues the simulated
clock and the index of the one before: its `startT` is the previous
`endT` rounded up to the next minute, its first index is the previous
run's last, and the option strikes are centred on it again. Each account
continues too: it starts the run with the balances and the open
positions it ended the previous run with (ADR 0026):

| | At a new run |
|---|---|
| cash and XYZ | what the previous run ended with: the opening balance, the deposits, and the run's realised profit and loss, fees and funding |
| open positions | kept, with their lots, basis and entry price, so the unrealised profit and loss goes on from the new marks; matched by `symbol`, since instrument ids are renumbered at each run; their `realised`, `fees` and `funding` counters start again from 0 and count the new run |
| a position whose instrument the new run does not list (a series left out because it expires inside the run, or an option strike the recentred chain no longer has) | settled into the cash at the index the previous run ended at: a future its value at that price less its basis, an option its exercise cash when in the money |
| open orders and triggers | cancelled when the run ends; place them again |
| fills and reports | the new run's only: the previous run's are in its run files |
| sequence numbers (`seq`, `acctSeq`) | start again from 0 |
| order sessions (web, WebSocket, FIX, SBE, REST) | closed with the run; open a new one |
| the account, its id, its API keys, the sign-in token, the browser session | kept |
| candles and market history | kept, by symbol (`GET /api/v1/candles` reaches back before the run) |

A cash balance below zero at a run's end (a loss beyond the account's
collateral) is not carried as a debt: the next run starts it at zero.
Margin is computed afresh on the carried positions at the new marks, so
an account that is short of margin is liquidated in the new run as in
any other. A run that ends in a failure, or a run that does not continue
the previous one (the operator starts the venue over), starts the
accounts from their opening balance plus their deposits, with no
positions.

In the web app a notice under the top bar says the run changed and that
the balances and positions carry on; when the account had open orders it
also counts those that were cancelled.

**No series expires inside a run.** A run never lists a series whose
expiry (08:00 UTC of the simulated calendar) falls inside the run's
window: when a run would contain the next expiry, it starts on time but
leaves that date out and lists the following one instead. So on this
venue no option or future reaches its expiry and nothing settles: the
instruments' `settlementWindow` is never reached, and the account's
settlements stay empty. A dated series stops trading when the run
before its expiry ends, which can be a few minutes before its nominal
expiry; a link to it then shows that it is not in this run. Hold a
dated instrument for its price moves within a run, not to expiry.
Instrument ids are given in listing order each run: the same id can
name another instrument in another run. Match instruments by
`symbol`, and read `GET /api/v1/instruments` again at each run.

**Planning around a run.** `GET /api/v1/status` needs no token and
answers:

| Field | Meaning |
|---|---|
| `runId` | the run's id; a new value is a new run |
| `phase` | `starting`, `live`, `sealing` (the run has ended), `ended` |
| `t`, `startT`, `endT` | simulated time now, at the start and at the end, in ns (digit strings) |
| `startWall`, `endWall` | the start and end on the server's clock, in Unix ns, for display; while the run is live `endWall` is an estimate |
| `k` | the speed: simulated seconds per wall second |
| `previous` | the run before, with its verification state |

The time left is `endT - t` in simulated time, or `endWall` minus now in
wall time. `GET /api/v1/run` (any valid key) gives the same fields with
the run's constants.

**What a client should do at a run change.** It learns of it from any
of these:

- WebSocket: `runStatus` messages carry the same fields as
  `/api/v1/status`, and `phase` turns `sealing` at the end; then
  `runEnded` and the server closes the connection. A request after the
  end is answered `error` `RunEnded:sealing` or `RunEnded`. The next
  connection's `welcome` has the new `runId`.
- REST: reads answer 503 `RunEnded:sealing` while the run is closed and
  `RunEnded` after it; order requests answer 409 `RunEnded`.
- `GET /api/v1/status`: `phase` turns `sealing`, then `ended`; the
  server may not answer for a few seconds while the next run starts;
  then a new `runId` comes with `phase` `starting`, then `live`.

Then: wait for `phase` `live` (poll `/api/v1/status` every few seconds),
reconnect, read `/api/v1/instruments` and your account view again (your
positions are there, under the new run's instrument ids), open the order
session again, and place orders and triggers afresh with new
`clOrdId`s: the previous run's were cancelled at its end.
