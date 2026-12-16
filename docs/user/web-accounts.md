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

**Prices carry on; the account does not.** Each run continues the
simulated clock and the index of the one before: its `startT` is the
previous `endT` rounded up to the next minute, its first index is the
previous run's last, and the option strikes are centred on it again. At
the start of every run each account is back to its starting funds:

| | At a new run |
|---|---|
| cash and XYZ | the account's opening balance (10,000,000 USDC and 100 XYZ by default) plus the deposits made under **Profile & Funds**; trading profit and loss is not carried |
| positions, open orders, triggers, fills | none; the previous run's are gone |
| sequence numbers (`seq`, `acctSeq`) | start again from 0 |
| order sessions (web, WebSocket, FIX, SBE, REST) | closed with the run; open a new one |
| the account, its id, its API keys, the sign-in token, the browser session | kept |
| candles and market history | kept, by symbol (`GET /api/v1/candles` reaches back before the run) |

In the web app a notice under the top bar says the run changed and that
the balances were reset; when the account held anything it also counts
the positions and orders that were closed.

**Expiries settle inside a run.** Dated instruments expire at 08:00 UTC
of the simulated calendar: daily options every day, the weekly future
and options on Fridays, the monthly and quarterly dates on theirs. A run
lists every expiry after its start, so an expiry listed in one run is
listed again in the next until it settles, and a run whose span holds
an expiry settles it at that instant:

- The settlement price is the average of the index fixings, one a
  second, over the instrument's `settlementWindow` (30 minutes) before
  the expiry. A run that starts inside that window lists the expiry
  with its window cut to the part inside the run (from the start to the
  expiry), and its instruments' `settlementWindow` says so. The
  market data stream sends each `fixing` and then a `settlement` with
  the price.
- Your resting orders on the expiring instruments are cancelled:
  `orderDone` with `cancelReason` `expired` (FIX tag 58 `Expired`, SBE
  `cancelReason` 11). Your triggers on them are cancelled with
  `triggerCancelled` reason `expired`.
- Every open position is closed at the settlement price. A future
  realises its profit or loss against its entry; an option pays its
  intrinsic value (a call `max(price - strike, 0)`, a put
  `max(strike - price, 0)`, times your signed position and its contract
  size): a long receives it, a short pays it. Your account view gets a
  `settled` update per position (and the row in `settled` of `GET
  /api/v1/account`): `lots` before the close, the `price` and the
  `cash` booked.
- The instruments turn `Expired` (`instrumentStatus`) and their books
  close. An order on an expired instrument is rejected `NotActive`; an
  instrument id that this run never listed is `UnknownInstrument`.
- The next date is listed at the same instant
  (`instrumentDefinition` messages, and `GET /api/v1/instruments`), so
  trading goes on.

The venue's bots stop taking an expiry's instruments when its window
opens and its makers withdraw their quotes a second before the expiry:
to trade an expiring instrument in its last minutes you may find thin
books. Instrument ids are given in listing order each run: the same id
can name another instrument in another run. Match instruments by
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
reconnect, read `/api/v1/instruments` and your account view again, open
the order session again, and place orders afresh with new `clOrdId`s.
Do not resend orders or triggers of the previous run, and do not assume
a position or a balance from it.
