# ADR 0020: edge rate limits and the FIX SenderCompID of a token

Status: accepted (2026-12-15). Issues #27 and #28. It replaces the
`RateLimitPolicy` sketch of ADR 0019 section 9 for the gateway;
`xynthex-auth` keeps its own limiter (`xynthex_gateway::rate_limit`).

## Context

- The public venue (ADR 0019) takes order entry over WS, FIX 4.4 and
  SBE from any holder of an API key, and REST reads from anyone. Nothing
  bounded how fast one key or one address could send: the ingress limits
  (`IngressLimits`) protect the core, not the other accounts.
- With signed tokens the FIX edge accepted any undeclared SenderCompID
  for the account the token named, so `ACC5` could log on as `BOT` or
  as `ACC7`; the web app tells users their CompID is `ACC<account>`.

## Decision

### 1. One limiter, two classes, two keys

`xynthex_gateway::edge_limits::RateLimiter` holds GCRA token buckets
(integer nanoseconds, one theoretical arrival time per bucket). Each
request takes one token from the bucket of its **key** (the account of
the session or of the bearer token) and from the bucket of its **client
address** (an IPv6 client by its /64); it is admitted only if both have
one, and then both are charged. The operator token is never limited; a
request without a valid token only counts against its address.

| class | what counts | per key | per address |
|---|---|---|---|
| order entry | every WS `newOrder`, `cancelOrder`, `replaceOrder`, `placeTrigger`, `cancelTrigger`; FIX `D`, `F`, `G`; SBE `NewOrder`, `CancelOrder`, `ReplaceOrder`, `PlaceTrigger`, `CancelTrigger`; valid or not | 50/s, burst 250 | 100/s, burst 500 |
| REST | every HTTP request to the edge, the WS upgrade included | 20/s, burst 100 | 50/s, burst 250 |

One limiter instance serves every protocol of a run, so an account
cannot multiply its rate by opening sessions on several protocols or
several connections. Report recovery (`ReportReplayRequest`, FIX `U1`),
market data and session messages do not count.

Cancels count: they are commands like any other. The burst of 250 per
account covers the web app's **Close all**, which sends one command per
position at once. Its **Cancel all** sends one mass cancel for the
session's own orders and one cancel per order of another session: 200 at
once, then 25 a second, which leaves room for the user's own orders.

### 2. Clear rejects, nothing taped

A limited request never reaches ingress or the tape:

- REST: `429` with `{"reason": "RateLimited"}` and `Retry-After` in
  whole seconds (at least 1); documented on every path of the OpenAPI
  document.
- WS: `edgeReject` with `reason` `RateLimited` (S1 6), the request's
  `refTemplate`, `reqRef` and ids, and a `text` naming the limit and
  the wait (`gateway order entry limit per account; retry after 20 ms`).
- FIX: `8` rejected (`OrdRejReason (103)` 99) or `9` (`CxlRejReason
  (102)` 99) with `Text (58)` `RateLimited`.
- SBE: `EdgeReject` with reason 6 `RateLimited` and the request's
  template.

The web app already shows `RateLimited` as "Too many orders too fast;
wait a moment and send again" (`frontend/src/ui/rejects.ts`).

### 3. The client address

- A direct peer with a routable address is the client.
- A peer on a private, loopback, shared or link-local network is a proxy
  or a local client: its requests are not limited per address, unless
  the peer is a **trusted proxy** (`XYNTHEX_TRUSTED_PROXIES`, address
  blocks or `private`), in which case the client is the rightmost
  `X-Forwarded-For` hop that is not itself trusted (HTTP only).
- No proxy is trusted by default: a header a client wrote cannot move its
  requests to another address's bucket or out of its own. Trusting
  `private` is right only when every private hop in front of `serve`
  appends `X-Forwarded-For`; the bundled web nginx does.
- FIX and SBE have no header: the peer of the TCP connection is the only
  source. Behind the TLS stream proxies of ADR 0019 section 5 every peer
  is the proxy, so those protocols are limited per account only. The
  PROXY protocol would carry the client; it is left for later.

### 4. Off unless configured

`RateLimits::default()` limits nothing, so tests, benchmarks and lab
runs of `serve` are unchanged; `RateLimits::defaults()` holds the table
above. The serve configuration takes `gateway.rate_limits`
(`order_entry` and `rest`, each `per_key` and `per_ip` `{rate,
burst}`, and `trusted_proxies`); the image's entrypoint writes it from
`XYNTHEX_RATE_LIMITS` (on by default) and the `XYNTHEX_*_RATE_PER_*` and
`XYNTHEX_*_BURST_PER_*` variables (`docs/deploy.md`). A disabled limiter
costs one branch per request.

Memory is bounded: at most 100,000 buckets are tracked; full buckets are
dropped when the map grows, and a key over the cap is admitted (fail
open) rather than tracked.

### 5. REST order entry (#24)

REST order routes take the order entry class too, with the same buckets
as the other protocols, through `xynthex_ws::limits`: a route wraps its
handler with
`route_layer(axum::middleware::from_fn_with_state(LimitGate::of(&cfg),
limits::order_entry_limit))`, or a handler calls
`limits::order_admission(&limiter, account, client)` with the request's
`ClientIp` extension. The REST layer (`limits::rest_limit`) already
covers every route.

### 6. FIX SenderCompID of a signed token (#28)

The Logon first authenticates the account named in `Username (553)`
(its signed token or its configured secret), then checks
`SenderCompID (49)`:

- a CompID declared in the configuration must be declared for that
  account;
- an undeclared CompID is accepted only with a signed token, and only as
  `ACC<account>`, or `ACC<account>-<n>` for session `n` (2 to the
  account's `max_sessions`) of an account with several;
- anything else is answered by a `Logout (5)` with `Text (58)`
  `NotAuthorized:SenderCompID must be <expected>`, where `<expected>`
  lists the account's CompIDs (`ACC7`, `ACC7 (or ACC7-2)`, or its
  declared ones). A failed authentication names nothing.

## Consequences

- Measured from the code, the bundled clients stay far below the
  limits: the web app sends one order entry message per click, except
  Close all (one per position) and Cancel all (paced, section 1); its
  REST traffic is at most 4 candle pages per chart load, the status poll
  every 2 s while the stream is down and the login check every 15 s. The
  `xynthex-fix-client` and `xynthex-sbe-client` gate scripts send one
  order and wait for its end. The in-process agents and bots do not pass
  through the gateway. `xynthex-auth` calls `serve` with the operator
  token, which is never limited.
- A FIX client that logged on as an arbitrary CompID with a signed token
  must now use `ACC<account>`.
- Per address limits apply to direct peers and to trusted proxies only;
  the default public stack limits FIX, SBE and the 8444 API per account.
