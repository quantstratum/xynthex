# ADR 0022: REST order entry and its session

Status: accepted (2026-12-15). Issue #24.

## Context

Until now REST had no order entry (`docs/design/gateway.md` 13.8.3): an
order needs an order session, a session was a connection (section 5.1),
and a stateless HTTP request is not one. Issue #24 asks for order entry
over plain HTTPS with only the API key: place, replace and cancel limit
and market orders and triggers, list orders and fills, synchronous
answers with the WebSocket's reject reasons, and idempotency by
`clOrdId`.

Three facts of the core decide the design:

- **Orders belong to their session.** `Owner::Session(id)` owns an
  order or a trigger; a replace or a trigger cancel from another session
  of the account is `NotOwner`. Only a cancel by the venue's `OrderId`
  reaches another session's order of the account (CORE 5.2 as amended,
  gateway.md 5.4). A `clOrdId` is unique per owner for the run.
- **The core counts sessions.** `max_sessions` per account is enforced
  in the core (`OpenReject::SessionLimit`), and the registry counts
  open, closing and pending sessions per account (I18). The auth service
  opens retail accounts with 1 session and market makers with 2; the
  static accounts of `Docker/serve-entrypoint.sh` had 1 (2 since
  1.1.0).
- **A session's open, close and cancel on disconnect are taped inputs.**
  Changing what a session is, or how `SessionOpen` encodes, changes
  tapes, checkpoints and goldens.

## Decision

1. **One REST session per account, kept for the run.** The edge opens
   it on the account's first order request (`POST`, `PUT` or
   `DELETE` of an order or trigger), with the token's proof, as any
   logon (`LogonKind::Rest`), and keeps it until the run ends or the
   client closes it (`DELETE /api/v1/session`). Every REST request of
   the account goes through it, so a REST cancel or replace finds the
   order a REST place made, and a `clOrdId` is the client's id across
   requests. A session per request was rejected: its orders would be
   orphans the next request could not replace (`NotOwner`). Borrowing
   an open WS session was rejected: its lifetime is the browser's, and
   its `clOrdId` space and reports are another client's.
2. **A REST slot beside the interactive ones, counted apart.** Outside
   the core an account's `max_sessions` is its interactive sessions (WS,
   FIX, SBE): in the `serve` configuration, in the kept accounts
   (`accounts.json`), in what `xynthex-auth` asks of
   `admin/account/open` (retail 1, market maker 2) and in the Docker
   entrypoint's static accounts (2). With REST order entry on and a WS
   or REST listener, the run declares every external account to the
   core with one more session, the REST one, in one place
   (`serve::with_rest_slots`, at the run's start, for the configured and
   the kept accounts alike) and in `admin/account/open` for an account
   opened during the run. The registry counts the two kinds on their own
   counters (`Registry::set_rest_slot`, set by `serve` before any edge
   starts): interactive logons against `max_sessions` minus 1
   (`Registry::interactive_sessions`, also the FIX edge's CompID count),
   the REST session against 1. So a REST call and an open web, WS, FIX
   or SBE session of the account coexist whichever comes first, a FIX
   client using all its interactive sessions does not starve REST, and
   REST never takes an interactive slot. An account declared to the
   core without the REST slot (one slot, outside `serve`) shares it
   between the kinds. The core still counts every session against its
   `max_sessions`: no input or encoding changes; a run's manifest
   declares the raised number, so replay sees what the live run saw.
   A repeated `admin/account/open` of a kept account (the auth service
   repeats it at each token) updates the kept interactive sessions for
   the next runs and keeps the balance.

   *Amended by QA 90 (2026-12-15).* As first accepted, the +1 was
   applied only by `admin/account/open` to the accounts it opened, and
   the registry kept the last of `max_sessions` for REST. Accounts that
   reached a run another way kept a single slot shared by both kinds: an
   account kept in `accounts.json` before REST order entry (every Google
   account and older guests, whose repeated open is a no op for an
   account already declared), or a configuration account declared with
   1. On those, an open web session made every REST request
   `SessionLimit` and an open REST session refused the web. Applying the
   slot where the run declares its accounts, and keeping what is stored
   as the interactive number, fixes every path at once.
3. **Cancel on disconnect.** The REST session has no connection; its
   "disconnect" is its close: `DELETE /api/v1/session`, an operator
   close, or the edge stopping. Its cancel on disconnect is the config's
   (`gateway.rest_orders.cod`), `on` by default: once the REST session
   is gone no other session can replace its orders or cancel its
   triggers, so leaving them resting would leave orders nobody manages.
   A client that wants its REST orders to outlive the edge sets `off`
   (or `accountDefault`) and cancels by `orderId` from another session
   when needed. The next order request after a close opens a new REST
   session, with a fresh `clOrdId` space.
4. **Synchronous answers.** An account's REST order requests go one at
   a time. Each becomes the WS client frame it is (`OrderClient`) and
   then one core command through the WS conversion, so the edge's
   refusals and the venue's reasons are the WS strings. The request waits,
   at most `rest_orders.wait` (5 s by default), until the venue answered
   it and the hub routed every report of that input (the session has
   nothing in flight), and answers 200 (accepted), 400 (edge refusal),
   422 (venue rejection) or 202 (`pending`: retry with the same
   `clOrdId` or read the order). The answer carries the reports as the
   WS sends them and the order's state after them.
5. **Idempotency by `clOrdId`.** The REST session keeps its last
   10,000 requests with their answers. A new order or trigger with a
   `clOrdId` it already used and the same body gets the first answer
   again with `Idempotency-Replayed: true`; with another body, 409
   `DuplicateClOrdId`. Past the kept requests the venue refuses the
   reused `clOrdId` itself.
6. **Rate limit per route.** The REST order routes (reads included)
   have their own `AccountRateLimiter` (`gateway.rest_orders.rate_limit`,
   off by default), with cancels exempt when the policy says so. The edge
   rate limits of ADR 0020 (#27) apply on top: every request takes a REST
   token, and the routes' writes (`POST`, `PUT`, `DELETE` on orders,
   client orders and triggers) also take an order entry token from the
   buckets FIX, SBE and WS share.
7. **Configuration.** `gateway.rest_orders` in the `serve` config:
   `enabled` (on in `serve`, off in `WsConfig::default()`),
   `wait_ms`, `cod` and `rate_limit`. Off, the routes answer 404
   `Unsupported`, no account gets the REST slot and the registry keeps
   none.

## Consequences

- REST, WS, FIX and SBE share one account and one venue view: REST
  lists every session's open orders and the account's fills; a WS
  session receives the reports of a REST cancel of its own order.
- Order requests of one account are serialized at the edge; throughput
  per account is one request per venue round trip. Clients that need
  more use WS, FIX or SBE.
- New order fields (post only, reduce only on plain orders, mass cancel:
  #20 to #22) are one field in the request types and one line in their
  conversion to the WS frame.
- Determinism is untouched: each REST request is the one ingress item
  its WS frame would be; tapes, goldens and replay are unchanged.
