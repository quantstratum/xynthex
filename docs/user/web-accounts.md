# Web accounts and signing in again

The web app at the venue's address offers three ways in: a temporary
account, a Google account, or an API key pasted in the login's
**API key** field.

## Temporary accounts

**Continue with Temporary Account (24h)** creates an account with no
registration. It lasts while you use it: each visit of the web app
moves its end to 24 hours later. It is deleted when you log out, or
after 24 hours without the web app open.

A temporary account has no password. To sign in to it again later, from
another browser or once this one has dropped the session:

1. Open **Acct > Manage account & API keys**, tab **Profile & Funds**.
2. Under **Sign in again later**, press **Create API key**.
3. Copy the key with **Copy key** and keep it somewhere safe; it is
   shown once.
4. Later, paste it in the login page's **API key** field and
   press **Connect**.

The key has the `trade` scope and the label `sign-in`; it
is listed under **API Keys**, where you can revoke it. It expires at
the time shown beside it, even if you trade with it, and its open
sessions close then with `NotAuthorized:expired`; the account is
never deleted for idleness before then.

**Close the tab instead of logging out.** Logging out deletes the
temporary account with its balances, orders and API keys, the `sign-in`
key included; the app asks before it does. Closing the tab keeps you
signed in: the session is a cookie of this browser, renewed while the
web app is open, so opening the app again in this browser (in any tab)
within 24 hours goes straight back to the account. A private window
forgets the cookie when its last window closes; use an API key
then.

Signed in with a pasted key, the web app trades on the account; the
account settings (**Manage account & API keys**) need the account's own
session and are not shown. **Remember the pasted key in this tab until
it closes** keeps a pasted key in the tab's session storage only: a
reload of the tab reconnects with it, while a new tab, or the tab once
closed, asks for it again. It has no effect on a temporary or Google
account, whose session is the browser cookie.

## Position mode

Account, under Profile & Funds, has **Position mode**:

- **One way** (the default): one net position per instrument. A sell reduces
  your long, and past it opens a short.
- **Hedge**: a long and a short at the same time in each derivative. Spot has
  no legs.

It can change only while your account has no derivative position, no open order
on a derivative and no open stop or TP/SL, and it needs an open order session.
The page says which of them is in the way. The mode stays from run to run.

In hedge mode:

- The ticket has **Open** and **Close** beside the order type. Open and Buy adds
  to the long, Open and Sell to the short; Close and Sell reduces the long,
  Close and Buy the short. The button says it: "Open short 1", "Close long 3".
- A close is never larger than its leg, less your resting orders that already
  close it, so it never opens the other leg.
- Positions has a row per leg, each with its own Close and TP/SL. Close all
  closes both, the larger one first.
- Margin is on the net of the two legs, and shows on the leg on the side of the
  net. Both legs have the liquidation price of the net position; a long and a
  short of the same size have none. Closing one leg can need margin, because it
  leaves the other uncovered: with a long and a short of the same size and no
  cash, as a liquidation can leave them, deposit before closing either.
- The chart's position line is the net ("NET LONG 2").
- Orders over REST, WebSocket, FIX and SBE name their leg: see
  [Hedge mode](rest-orders.md#hedge-mode). One on a derivative that names none
  is refused.

## Google accounts

**Continue with Google** keeps the account across sign ins; logging out
ends the session only. The session is a cookie of this browser that
lasts 7 days from signing in, also after the tab closes. API keys for bots are made under **API Keys**
(see [REST order entry with curl](rest-orders.md)).

## Runs

The venue at https://xynthex.quantstratum.com trades in runs, one after
another. What follows holds for every account, however it signs in
(temporary, Google or an API key).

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
| an option whose strike the recentred chain no longer has | kept: the new run lists that strike again (call and put) in its expiry's chain, under the same `symbol`, until it expires or you close it |
| a position whose instrument expired between the runs (the new run does not list it) | settled into the cash at the index the previous run ended at: a future its value at that price less its basis, an option its exercise cash when in the money; listed in the new run's settlements (`settled` of `GET /api/v1/account` and the WebSocket account view) with its lots, that price and the cash, marked `atRunStart` with its symbol. In hedge mode the long and the short are settled as their net position: one row without `positionSide`, or none when they are the same size |
| open orders and triggers | cancelled when the run ends; place them again |
| fills and reports | the new run's only in the web app and on the WebSocket; an earlier run's fills stay readable over REST (`GET /api/v1/runs`, then `GET /api/v1/fills?runId=`, [REST order entry](rest-orders.md)), the newest 100,000 per account by default, and the previous run's realised profit and loss, fees and funding are `previousRun` of `GET /api/v1/account` |
| sequence numbers (`seq`, `acctSeq`) | start again from 0 |
| order sessions (web, WebSocket, FIX, SBE, REST) | closed with the run; open a new one (the web app reopens its own, below) |
| the account, its id, its API keys, the browser session | kept |
| candles and market history | kept, by symbol (`GET /api/v1/candles` reaches back before the run) |

A run starts an account with at most 10^15 quanta of cash (1,000,000,000
USDC) and 10^15 of XYZ. A deposit that would take a balance above that is
refused with 400; what trading earns above it is not carried to the next
run.

A cash balance below zero at a run's end (a loss beyond the account's
collateral) is not carried as a debt: the next run starts it at zero.
Margin is computed afresh on the carried positions at the new marks, so
an account that is short of margin is liquidated in the new run as in
any other.

The live market liquidates: when an account's collateral falls below its
maintenance margin, the venue cancels its resting orders, sells the XYZ it
holds and then closes its positions, all at the market (fills with
session 0), until its collateral is
10 % over the maintenance margin; when the books offer nothing to close
against, it keeps your orders that only reduce risk and tries again at
the next mark; a loss beyond the account's cash is covered by the run's
insurance fund. The web app says so above the positions, in Margin and
risk and in Account events. When the fund cannot cover the loss, the
venue closes positions of other accounts against it (auto-deleveraging,
ADL): each of those accounts has its orders on that instrument
cancelled, and its position closed in part or in full at a price it did
not choose, which may not be the mark. The web app then shows a notice
on every screen with the position, the quantity and the price (the cash
of the close over its quantity). With more than five positions it
lists the last five closed, and "Show all" opens the rest. It stays after a reload and into the
next run until you choose Dismiss; logging out removes it too. Prices also move with the order flow: a
large market order moves the index, and with it every quote, by about
10 bp per 1,000 XYZ with the usual market makers, less when they offer
more, and the move fades over a few minutes; however
many orders follow each other, they move the index by about 3 % at most.
A run that ends in a failure, or a run that does not continue
the previous one (the operator starts the venue over), starts the
accounts from their opening balance plus their deposits, with no
positions.

In the web app a notice under the top bar says the run changed and that
the balances and positions carry on; when the account had open orders,
stops or take profits it also counts those that were cancelled, and says
when a position carries on without its stop: place it again in the new
run. When a position was settled at the run change it counts those too
("1 position settled at the run change"); each is in Account events. The notice only informs, and
Dismiss closes it.

The web app's order session goes on into the next run: a session that
was open when the run ended, or lost its connection before that, is
opened again in the new run, with the same Cancel on disconnect choice,
as soon as that run is live (a run in `starting` takes no session), in
every view. A session you closed yourself stays closed. When the venue
refuses the reopen because it is busy, or because the last connection's
session is still closing, the web app tries again by itself, waiting
longer each time. It stops when the venue refuses for good, or when the
slot is still taken after six retries (another tab or device holds it).
Then the order ticket shows **Reopen order session** (or **Take over
session**) in place of Buy or Sell. Whenever the market is live and there
is no order session, the views without a ticket (Portfolio, and Chain
with no contract chosen) say **No order session: you cannot trade**, with
the reason and the same button.

An account has one order session at a time. When another tab or device
of the same account holds it, an open is refused as busy
(`SessionLimit`) and the ticket offers **Take over session**: it ends
the other tab's or device's session (with Cancel on disconnect on, its
open orders are cancelled) and opens it here. The reopen at a run change
never takes over by itself. A tab whose session was taken over says
"Your order session was taken over by another tab or device" and does
not reopen it by itself, not even at the next run change, until you
open it there again.

**Expiries settle inside a run.** Dated instruments expire at 08:00 UTC
of the simulated calendar: daily options every day, the weekly future
and options on Fridays, the monthly and quarterly dates on theirs. A run
lists every expiry after its start, so an expiry listed in one run is
listed again in the next until it settles, and a run whose span holds
an expiry settles it at that instant:

- The settlement price is the average of the index fixings, one a
  second, over the instrument's `settlementWindow` (30 minutes) before
  the expiry, whichever runs took them: a run that starts inside the
  window carries the fixings the runs before it took, lists the expiry
  with its full `settlementWindow` and a `listingTime` at the window's
  start, and settles at the average of the whole window. Its `fixing`
  messages go on from the previous run's count (`k` is the sample's
  number in the window). Only a run that does not continue from the one
  before (after a failure, for instance) lists the expiry with its window
  cut to the part inside the run (from the start to the expiry), and its
  instruments' `settlementWindow` says so. The market data stream sends
  each `fixing` and then a `settlement` with the price.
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
  `cash` booked. An account in hedge mode gets one per open leg, with
  `positionSide` and that leg's own result.
- The instruments turn `Expired` (`instrumentStatus`) and their books
  close. An order on an expired instrument is rejected `NotActive`,
  and a new stop or TP/SL on it `Invalid`; an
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
- `GET /api/v1/status`: `phase` turns `sealing`, then `ended`; then a
  new `runId` comes with `phase` `starting`, then `live`.
- Between the two runs the server is down for a few seconds, and every
  `/api/v1` route, `status` included, answers 502 (or 504) with
  `{"error":"gateway unavailable"}`: `error`, not `reason`. On the direct
  port 8444 the body is plain text (`Bad Gateway`), so go by the status.
  Try again after a second or two.
- FIX and SBE: a connection opened as the server goes down may be
  accepted and then closed with no answer to the logon. Connect again.
  Put a time limit on the logon too (5 to 10 seconds).

Then: wait for `phase` `live` (poll `/api/v1/status` every few seconds),
reconnect, read `/api/v1/instruments` and your account view again (your
positions are there, under the new run's instrument ids), open the order
session again, and place orders and triggers afresh with new
`clOrdId`s: the previous run's were cancelled at its end.
