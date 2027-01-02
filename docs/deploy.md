# Deployment: the simulator as a container stack

`Docker/docker-compose.yml` defines a portable container stack for
running the simulator and web frontend. Two services communicate over an
isolated container network (`${XYNTHEX_NETWORK:-xynthex}`):

- `serve`: `xynthex serve <config.json>` (`crates/xynthex-scenarios/src/serve.rs`),
  an R-FULL run in paced mode with the gateway: spot, the futures, the
  perpetual and the options, with the scenario's makers, noise traders
  and arbitrageur, plus the external accounts an operator or a client
  trades with. Image `Docker/Dockerfile.serve`.
- `web`: the built frontend (`frontend/`) served by nginx, which proxies
  `/ws` (WebSocket upgrade) and `/api` to `${XYNTHEX_GATEWAY:-serve:8080}`,
  so the page and the gateway share one origin unless a dedicated API
  port is exposed separately. Image `Docker/Dockerfile.web`. It ships no
  source map, serves `robots.txt` and `favicon.ico`, answers the app's
  `index.html` only for paths that do not name a file (a missing path
  with an extension, or with a segment that starts with a dot such as
  `/.env`, is 404), and its CSP allows a plain `ws://` socket only on a
  local development host (`localhost`, `127.0.0.1`, `[::1]`,
  `*.localhost`); a public host gets `wss://` alone.

## Stack environment

The repository contains no private hostnames, registry paths, deployment
orchestrator tokens, or production credentials (`make private-refs`).
Environment-specific settings are injected at deploy time via variables or
an external compose override outside the repository:

| Variable | Meaning |
|---|---|
| `XYNTHEX_IMAGE_REPO` | image repository prefix (`ghcr.io/quantstratum/xynthex` by default) |
| `XYNTHEX_IMAGE_TAG` | image tag to deploy (`latest` by default) |
| `XYNTHEX_NETWORK` | container network name (`xynthex` by default) |
| `XYNTHEX_WEB_PORT` | published host port for `web` (`8080` by default) |
| `XYNTHEX_API_PORT` | published host port for `serve:8080` REST/WS (`8444` by default) |
| `XYNTHEX_FIX_PORT` | published host port for FIX 4.4 order entry (`9878` by default) |
| `XYNTHEX_SBE_OE_PORT` | published host port for SBE order entry (`9879` by default) |
| `XYNTHEX_SBE_MD_PORT` | published host port for SBE market data (`9880` by default) |
| `XYNTHEX_OPERATOR_TOKEN_SECRET` | secret name for the operator token (default `xynthex_operator_token_v1`) |
| `XYNTHEX_ACCOUNT_TOKENS_SECRET` | secret name for the account tokens (default `xynthex_account_tokens_v1`) |
| `XYNTHEX_ADMIN_BOOTSTRAP_SECRET` | secret name for the first administrator (default `xynthex_admin_bootstrap_v1`) |
| `XYNTHEX_GATEWAY` | upstream target nginx sends `/api` and `/ws` to (default `serve:8080`) |

Every variable of the next table can be set in the environment too; the
compose file passes each one to `serve` with the default shown. Production
host placement constraints, TLS termination proxy labels, and secrets are
kept outside the repository.

## The run

By default each run is the `seconds` preset of R-FULL with
`XYNTHEX_LENGTH=1200`: the CORE 14 B4 market and agents with no warm-up,
over 20 minutes of simulated time at real time speed
(`XYNTHEX_SPEED=1`). B4 is the full instrument set on a real calendar, so
prices, funding and option quotes read as real trading, and a run whose
span holds an expiry settles it (ADR 0025). The `seconds` and `short` presets run with a market profile
(`MarketProfile::ACTIVE`, ADR 0035): several market makers on every linear
book, each its own bot and account and no two alike. The base maker of a
book rests ten levels a side from a 1 bp half spread, sized by notional
(about 500 USDC a level on spot, 2,500 on a future, 10,000 on the
perpetual). The others quote from 0.5 to 1.1 bp, close enough that each of them
trades in every run, and differ in depth, size and limit: from 3 levels of 1 lot
and a limit of 60 lots on the perpetual to 12 levels of 66 lots and more and a
limit of 100,000, with 900,000 more past it at the same prices. The perpetual rests about 15,500 lots a side,
all of them within 1.9 % of the mark, inside the 5 % price
band (ADR 0027); a maker rests a filled level again 5 to 250 ms after the
fill, without waiting for the next mark. Option marks are at the
fundamental's volatility (80 % at 30 days) with a skew and a term
structure. Their takers are a mixed population (`TakerProfile::active`,
`crates/xynthex-scenarios/src/takers.rs`) rather than B4's 50 identical
noise traders: 52 noise traders, each with its own mean gap (0.1 s to
300 s), order size (1 to 500 lots, most of them small; six send large orders
on spot and on one future at a time, up to 20,000 and 8,000 lots, the larger
the rarer), buy bias (350 to 650 per mille) and
books (perpetual, spot, futures, options or mixed), about 49 orders a
second in all; three momentum and three mean reverting takers on the
perpetual and spot; four limit order takers quoting at or inside the
spread, GTC orders cancelled after 5 s to 60 s; seven relation
arbitrageurs (four of cash and carry, three of the perpetual basis), each with its
own threshold, size and market data, order and report latencies from about 0.2
ms to about 60 ms. They close what a large order opens between one book and the
others, at a 0.25 bp taker tier of their own (every other account pays the
published schedule), and size their legs from the depth a package sweeps. ADR
0035 has what each of them did in measured runs. The noise and limit takers' order rates follow one market activity
factor (`ActivitySpec::live`, `crates/xynthex-scenarios/src/activity.rs`),
so the volume per bar varies instead of being nearly flat: a regime with a
10 minute half life (about 0.3 to 2.5 times the average rate), bursts after
an index move of more than 3.5 bp in a second or a large trade on the
perpetual or spot (decaying with a 60 s half life), and a modest season by
UTC hour (busiest around the 08:00 settlement, quietest at 03:00 and
04:00); the average over hours stays about 49 orders a second, and the
rate is at most 6 times it. The coefficient of variation of the
perpetual's volume per 1 minute bar is about 0.5 (0.06 before), per 15
minute bar about 0.4 (0.015 before). The load is about the same on
average and higher while the factor is high: at its cap about 1.4 times
the inputs and CPU and 1.9 times the output tape of the average, for as
long as it lasts; size the runs volume for the average and the CPU for
the bursts. Each maker and each taker has its own internal account, endowed at
every run's start and never carried. The roster and the population together cost
about 1.35 times the inputs and 1.3 times the tape of one maker a book
with B4's noise traders: on the bench host a 120 s run of `serve` at speed
1 took 187,817 inputs against 138,439, 12.4 MB of `inputs.xt` and 45.5 MB
of `outputs.xt` against 9.1 MB and 36.1 MB (about 1.7 GB of tape an hour
against 1.4 GB), 68.6 s of CPU against 44.7 s (about half a core) and 231
MB of memory against 184 MB. Size the runs volume and its retention for
it. `cargo run --release -p xynthex-scenarios
--example market_probe` prints the perpetual's book, the trade rates, the
realized volatility and the implied volatility of each expiry for the
`seconds` preset as `serve` builds it, run as fast as possible and without
external participants (`--depth 1` for the depth and load per interval,
`--liquid 1` for one maker a book and B4's noise traders). The `seconds` and `short` presets liquidate an account below maintenance margin and keep an insurance fund of 1,000,000 USDC per run (ADR 0014 section 4.2; `continuous` too), and their index feels the order flow: net taker volume on spot, the perpetual and the futures, the external accounts' orders included, moves it by about 30 bp per 1,000 XYZ, and each move decays with a one minute half life (ADR 0017 section 2.1). `cargo run --release -p xynthex-scenarios --example impact_probe` measures that impact against the same run without the order. `XYNTHEX_PRESET=b4` (with `XYNTHEX_LENGTH` empty) gives the
full B4 run of 65 minutes, at the cost of a long verification (below).

The `continuous` preset (XM9-M4) is the same market made to run for ever:
every roll inside the run, funding at 00, 08 and 16 UTC, a weak pull of
the fundamental toward its start value and agent cash top ups. With no
`length` it has no end in practice; `length` sets it in days.

A `serve` run ends by closing its run directory (its inputs and live
output hash; `docs/design/seal-async.md`), and a run directory must not
exist beforehand. The entrypoint (`Docker/serve-entrypoint.sh`) checks the
environment and the secret files once (on any error it exits before
touching a run directory), then loops, one run a pass:

1. classes the run directories. A sealed run has a `manifest.json`; a
   closed run waiting for its verification has a `pending.json` (written
   last, after its `diag/`); a run whose replay differed has a
   `mismatch.json`, and one that could not be verified an
   `unverifiable.json`. Closed, mismatched and unverifiable runs are never
   pruned (remove a failed run by hand once it is looked at), nor is the
   previous run. The oldest sealed runs are removed so that at most
   `XYNTHEX_KEEP_RUNS` (default 20) remain (runs the verifier sealed since
   the last pass are counted at the next one). What an aborted or killed
   run left (`<name>.diag-staging`, or a run directory with none of these
   files) is pruned on its own to the newest `XYNTHEX_KEEP_ABORTED`
   (default 5);
2. makes the run directory `/data/runs/<UTC timestamp>` (with `-1`, `-2`
   if the name is taken) on the named volume `xynthex_runs`;
3. writes the configuration from the secret files to `/dev/shm` (memory
   only, never logged) and runs `xynthex serve` as its child; with
   `"continue": true` when `/data/runs/carry.json` exists (below).

### Continuity between runs

Each run starts where the previous one ended. Once a run is committed
(its `pending.json` written, or its files sealed), `serve` writes
`/data/runs/carry.json` atomically (a temporary file, synced, renamed):
the simulated instant of the run's last input, its last published index,
its last fundamental value, the preset and a hash of the configuration a
continuation must share (the calendar, the fundamental's parameters, the
strike rule, the fundamental step, the funding and premium intervals, the
market profile), and per expiry whose settlement window is open, the
window's start and the count and exact sum of its fixings so far
(`windows`, below). A run killed or failed before its commit leaves the
previous carry.

The next run starts at the carried instant rounded up to the schedule
grid (the premium sample's minute, a multiple of the index, mark and
option mark interval of 1 s), so the system steps keep their phase and
option marks are published. The carried index becomes its fundamental's
initial value and the base of its strike spacing, so its first index is
the previous run's last one, the strike chain keeps its width around it
(its spacing snapped to a round step: 10, 20, 25, 50, 100, ...; ECON 3.7),
and the simulated clock runs on from run to run (the fundamental's steps
after the last index publication, within one index interval, are not
carried; nothing outside the core sees them). The start and the initial
values are recorded in the run's manifest, so they enter its scenario
hash and run id, and a replay rebuilds them.

**Mark and premium parameters.** The R-FULL presets, production's
included, do not use every default of
[economics.md](design/economics.md) sections 5 and 15.1. To repeat a mark
or a predicted funding rate, use:

| Parameter | Presets | Default in economics.md |
|---|---|---|
| Half life `h` of the basis average, futures of `seconds` and `short` | 5 s | 5 min |
| Furthest of that average from the forward, the same futures | 0.5% of the index | 5% |
| Most it moves at one mark, the same futures | 0.01% of the index | no limit |
| Half life `h` of the basis average, perpetual, and futures elsewhere | 60 s | 5 min |
| `impact_qty` of the mark's impact prices | 1 lot | 10 lots |
| `impact_qty` of the premium sample | 1 lot | 10 lots |
| `mark.max_spread_bps`, the widest valid book | 300 bps | 100 bps |

With saved actors in which no extra market maker of the futures has a weight of the
fair price, the futures keep 60 s and the default clamp (ADR 0035 section 6). The other clamps are the defaults: 5% of the index on
a future elsewhere, 3% on the perpetual. The mark is computed every second, and the premium is sampled
every 60 s (every second in the `rm3` presets).

Funding follows the simulated clock, not the run: the `seconds` and
`short` presets fund the perpetual on the grid of its 8 hour interval,
at 00:00, 08:00 and 16:00 UTC simulated (ECON 15.3). The perpetual's
header counts down to the next instant across runs, and each instant is
paid once, to every open perpetual position (about one run in 24). From
the preset's 09:00 start the 20 minute runs end exactly on those
instants; a run's stop comes first at its end, so the run that ends on
one does not pay it, and the next run, which starts there, pays it at its
first mark one second in (the countdown reaches 0 and the next run shows
one second left). The same holds after an early stop in the last minute
before an instant. The premium samples are not carried between runs, so
the rate averages only the samples of the run that pays (at most 20; none
for a payment one second into a run, whose rate is then the interest
rate). A run that does not continue from the previous one (a fresh
volume, a declared start, a refused carry) may skip an instant. The grid
is recorded in the manifest (fundamental block version 14), so a replay
funds at the same instants; a run recorded before it, whose funding came
8 hours after its start, replays as it ran.

Runs contain their expiries (ADR 0025): the `seconds` and `short`
presets set `allow_roll`, so a continued run keeps its carried start
whatever falls in its span. Its listing at the start has no lead: every
expiry after the start is listed, so a date listed by one run stays
listed in the next until it settles. An expiry whose 30 minute
settlement window opened before the start keeps the whole window (ADR
0025 addendum): the run carries the fixings the runs before it took
there (their count and exact sum, from `carry.json` into its manifest),
lists it with its full `settlementWindow` and settles at the average of
all of them. The sample at a run's start is its initial index, the
previous run's last. After a stop or a deploy inside the window, the
seconds between the stopped run's last fixing and the next start (at
most a minute) are fixed at that index too, and `serve` logs how many. A
run that does not continue (no or a refused carry, one from an older
build, a declared `start` or `s0`) lists such an expiry with its window
cut to the part inside the run, as before. At 08:00 UTC the run settles the expiring
instruments at the average of their fixings (resting orders and triggers
cancelled, positions closed, books released), lists the next date and
trading goes on; the bots drop an expiry when its window opens and the
makers a second before it. The manifest records `allow_roll` beside the
fundamental block version 14, so the verifier replays the settlement; a
run recorded before, with `allow_roll` off, replays as it ran. Other
presets keep the old rule: a listed expiry before the end moves the
start to 1 s after it.

The run starts at the preset's start and value instead, and `serve` logs
`serve: WARNING: no continuity` with the reason, without `carry.json`
(the first run on a fresh volume), with one that does not read or is
implausible (an index more than 1,000 times off the preset's), or with
one written under another preset or configuration. A `start` or `s0`
declared in the scenario wins over the carried one, with a `serve:
WARNING` line. A run that continued from a carry and failed has the carry
moved to `carry.json.bad` (the entrypoint logs a WARNING), so the next
run starts fresh rather than failing on it again. To start the simulated
clock over, stop the stack and remove `carry.json` from the volume. The
header's clock shows the simulated date and time (`sim`) beside the run.

### Accounts between runs

Accounts continue with their run (ADR 0026). Next to `carry.json`,
`serve` writes `/data/runs/account_carry.json` at each run's end, after
the commit, the same way: per external account (static, kept or opened
during the run) its cash and XYZ balances, its kept balance in
`accounts.json` at that moment, and its open positions by instrument
symbol with their lots, basis and the terms a settlement needs; and the
run's last index. A run that continues (`"continue": true`) declares each
of those accounts with the carried balances (plus any deposit kept since)
and sets the positions whose symbols it lists at its start; a position
whose instrument is not listed is settled into the cash at the carried
index first, and listed among the account's settlements of the new run
(`atRunStart`). All are part of the run's configuration: the balances are
the external accounts' endowments and the positions, carried and
settled, are the manifest's carry block (schema id 12), so they enter
the scenario hash and the run id, and the verifier replays them. A negative cash balance is carried as
zero. Resting orders and triggers end with their run; fills, `seq` and
the report stores start afresh.

A run that does not continue (no `carry.json`, as after a failure, or a
fresh volume) starts the accounts as configured, from their opening
balance plus their deposits. A run that continued and failed also has
`account_carry.json` moved to `account_carry.json.bad`. To start every
account over while keeping the clock, stop the stack and remove
`account_carry.json` from the volume.

### Actors and speed set in the admin panel

What an administrator saves in the panel (ADR 0033) is kept in the same
directory and applies from the next run on, also after a deploy:
`/data/runs/roster.json`, the market makers, arbitrageurs and traders, and
`/data/runs/speed.json`, the speed, which wins over `XYNTHEX_SPEED`. Without
`roster.json` a run has the actors of the build. One that does not read or
does not validate is left where it is and the run starts with those too, with
a `serve: WARNING` and a notice in the panel. After two failed runs in a row
the entrypoint moves it to `roster.json.bad`. "Factory settings" in the panel
goes back to the actors of the build; to go back to `XYNTHEX_SPEED`, remove
`speed.json` from the volume.

The actors together have a limit: about 7,300 orders a second, by the estimate
of ADR 0034. It protects this deployment: `serve` and its verifier share 4 GB,
and the volume keeps 20 runs. A run of 20 minutes with the actors of the build
(2,718 by that estimate) measured 690 and 820 MB of folder and a verifier of 654
and 766 MB, with two seeds. So 20 kept runs take about 16 GB. The limit is not a
bound on the folder: with many retail traders of an order every 50 ms, a run
under it wrote 5.6 and 7.6 GB (ADR 0035), so watch the volume after adding them.
At the limit a run can go at about six times the clock on a shared host, with
ladders of 100 levels or of 250 (ADR 0034, section 9). A stored roster over the
limit is not used: the run has the actors of the build and the panel says why.
The runs after it have them too, until an administrator deactivates enough
actors in one change or goes back to
"Factory settings".

A change can also be applied to the run under way ("Apply now", "Remove now").
It is saved too, so it stays after the run. The run then has a
`changes.json` in its folder: it is verified as any other, and the registry
refuses it, since its manifest does not say all that ran. Each run keeps 71 empty
accounts for the actors added to it, about 12 MB of its folder; when those of a
type are used up, an added actor waits for the next run and the panel says so.
So does a market maker that would make the books too deep for the price impact
the run started with, which follows their depth (ADR 0017, section 2.2).

With a fixed `XYNTHEX_SEED`, every continued run draws the same shocks
from its own start: the paths differ in level but repeat their returns.
The default seed is random each run.

`serve` keeps one verifier alive while closed runs wait: `xynthex verify
--next /data/runs` at `nice 19` (with `ionice -c3`, which takes effect only
under the BFQ IO scheduler), one at a time (a lock in the runs directory),
started again if it ends with runs still waiting. It replays each closed
run, oldest first, and seals it, or writes `mismatch.json` (its replay
differed) or `unverifiable.json` (this build cannot replay it), with a line
in the run's `diag/verify.log` and the service log. A replay that fails on
IO (a full disk) removes its partial files at once and is tried again;
after five failures in a row the run is made unverifiable (`reason: io`)
and the verifier goes on with the next. With `XYNTHEX_MAX_PENDING` (default 2) runs closed and not
yet verified, the next run holds in `starting` until one is: its status
says `waitingFor: verification` and names the run (`waitingOn`), and run
control answers 503. Mismatched and unverifiable runs do not count. The
entrypoint refuses to start without `nice`, `ionice` or `od`.

Each run has a new seed (8 random bytes from `/dev/urandom`, printed only
to the service log; set `XYNTHEX_SEED` to fix it). The seed must not be
guessable: with the seed and the public preset anyone can compute the
run's exogenous path ahead of the live run, and a seed derived from the
time is found in a few tries from the run's public start time
(`startWall`) and id (`runId`, a UUIDv5 of the scenario and the seed).
After `XYNTHEX_MAX_FAILURES` (default 5) failed runs in a row the
entrypoint exits, and Swarm restarts the container 10 s later
(`restart_policy: condition: any`); a crash loop stops after 5 attempts in
10 minutes; update or restart the service according to your orchestrator to start it
again. SIGTERM stops the current run (it is closed, or, while it holds for
a verification, no run starts) and ends the loop; a stopped run is no
failure.

The public status (`GET /api/v1/status`), `/api/v1/run` and `runStatus`
name the previous run and its verification (`previous.verification`:
`verifying`, `verified`, `mismatch` or `unverifiable`, with its `reason`),
and `verifyMismatch` and `verifyUnverifiable` count the run directories
that failed it or could not be verified. The client shows a banner for
any of them.

A run closed by an older build (a deploy changed the core) is
unverifiable (`reason: build`) for the new one. To seal it, verify it with
the old image, or with the new one and the drift allowed (recorded in its
`diag/verify.log`):

```sh
docker exec <serve container> xynthex verify --allow-core-drift --force /data/runs/<name>
```

`xynthex verify <run-dir>` takes the runs directory's lock first: while
the service's verifier holds it, it prints "waiting for the verifier of
/data/runs to finish" and waits, and the service starts no verifier while
it holds it. It exits 0 when the run is sealed, 3 on a mismatch and 4 when
it cannot verify the run; a run that ended so, without `--force`, is
skipped with the same code. Exit 1 is an IO error or a directory that is
not a closed run.

| Variable | Default | Meaning |
|---|---|---|
| `XYNTHEX_PRESET` | `seconds` | `b4`, `rm3`, `seconds`, `short` or `rm3_days` (the presets of `parse_config`) |
| `XYNTHEX_LENGTH` | `1200` | the length of `seconds` (s), `short` (min) or `rm3_days` (compressed days) |
| `XYNTHEX_SPEED` | `1` | the speed factor `k` at the start, a decimal above 0 |
| `XYNTHEX_SEED` | 8 random bytes | the scenario seed (keep it private: see above) |
| `XYNTHEX_KEEP_RUNS` | `20` | sealed runs kept on the volume, the previous one included |
| `XYNTHEX_KEEP_ABORTED` | `5` | leftovers of aborted runs kept for inspection |
| `XYNTHEX_ACCOUNT_CASH` | `10000000000000` | each external account's USDC, in cash quanta (10,000,000 USDC) |
| `XYNTHEX_ACCOUNT_BASE` | `100000` | each external account's XYZ, in base quanta (100 XYZ) |
| `XYNTHEX_STOP_GRACE_MS` | `60000` | how long a stop may wait for the run to end before it aborts |
| `XYNTHEX_MAX_PENDING` | `2` | closed runs waiting for their verification before the next run holds in `starting` |
| `XYNTHEX_MAX_FAILURES` | `5` | failed runs in a row before the entrypoint exits |

`XYNTHEX_STOP_GRACE_MS` and the compose `stop_grace_period` (3 min) go
together: on a stop (a deploy, `docker service update`, a node drain)
Swarm sends SIGTERM, the run ends and is closed, and Swarm kills the task
after `stop_grace_period`. Keep `stop_grace_period` above the stop grace
plus the close, which takes seconds (it writes the inputs and the live
results; the replay is the verifier's, later). A run held for a
verification stops at once. A run closed but not yet verified when the
container stops is verified after the next start. The verification of a
20 minute run took about 11 to 19 minutes on the bench host; a full B4 run
takes 15 to 30 minutes, so the backlog cap may hold the next run.

The candle history (`GET /api/v1/candles`, XM8-24) keeps
`gateway.candle_history_s` seconds of one second bars per instrument
(serve config; default 7,200, 1 to 31,536,000; no stack variable). The
deployment run is 1,200 s, so the whole run is kept; the memory bound is
in `docs/design/candle-history.md` section 3.1.

## Ports

Default published ports in `Docker/docker-compose.yml` (all configurable via
environment variables):

| Default host port | Container | What |
|---|---|---|
| `${XYNTHEX_WEB_PORT:-8080}` | web 8080 | the frontend; `/api` (REST) and `/ws` (WebSocket) when proxied via nginx |
| `${XYNTHEX_FIX_PORT:-9878}` | serve 9878 | FIX 4.4 order entry |
| `${XYNTHEX_SBE_OE_PORT:-9879}` | serve 9879 | SBE order entry |
| `${XYNTHEX_SBE_MD_PORT:-9880}` | serve 9880 | SBE market data |
| `${XYNTHEX_API_PORT:-8444}` | serve 8080 | the gateway's WS and REST listener, direct |

API clients may use either `web` (through nginx) or the direct REST/WS
port; both reach the same listener.

Container listeners themselves are plaintext HTTP/WS/TCP; for public
deployments terminate TLS in front of the web, dedicated API/WS, FIX,
and SBE ports at a reverse proxy or ingress controller so credentials never
cross an untrusted network in the clear.

## Rate limits

The entrypoint turns on the edge rate limits (ADR 0020, issue #27):
every order entry message (WS, FIX, SBE, valid or not; cancels count)
and every REST request (the WS upgrade included) takes a token from the
bucket of its account and of its client address. Over a limit REST
answers 429 `RateLimited` with `Retry-After`, WS an `edgeReject`
`RateLimited`, FIX an `8` or `9` with `Text` `RateLimited` and SBE an
`EdgeReject` reason 6; nothing is taped. The operator token is never
limited.

| Variable | Default | Meaning |
|---|---|---|
| `XYNTHEX_RATE_LIMITS` | `1` | `0` writes no limits |
| `XYNTHEX_ORDER_RATE_PER_KEY`, `XYNTHEX_ORDER_BURST_PER_KEY` | `50`, `250` | order entry per account: a second, at once |
| `XYNTHEX_ORDER_RATE_PER_IP`, `XYNTHEX_ORDER_BURST_PER_IP` | `100`, `500` | order entry per client address |
| `XYNTHEX_REST_RATE_PER_KEY`, `XYNTHEX_REST_BURST_PER_KEY` | `20`, `100` | REST per account |
| `XYNTHEX_REST_RATE_PER_IP`, `XYNTHEX_REST_BURST_PER_IP` | `50`, `250` | REST per client address |
| `XYNTHEX_TRUSTED_PROXIES` | empty | proxies whose `X-Forwarded-For` is read: address blocks, comma separated, or `private` |

`xynthex-auth` limits new guest accounts per client address:
`XYNTHEX_GUEST_BURST_PER_IP` (`30`) at once, then one a minute; `0` is no
limit. It reads `XYNTHEX_TRUSTED_PROXIES` too, `private` when empty: it is
always behind the web nginx, which appends the address it saw.

A rate or burst of 0 is no limit for that bucket. The client address is
the TCP peer when it is routable; a peer on a private network (the web
nginx, the TLS stream proxies, the Swarm ingress) is not limited per
address unless it is listed in `XYNTHEX_TRUSTED_PROXIES`, and then the
client is the last `X-Forwarded-For` hop that is not a trusted proxy.
List a block only if every proxy in it appends `X-Forwarded-For` (the
bundled web nginx does for `/api/` and `/ws`; the TLS stream proxies
cannot), or clients can choose the address they are counted as. FIX
and SBE carry no header, so behind a TCP proxy they are limited per
account only.

## Secrets

Three external Swarm secrets, created by hand on the Swarm manager before the first
deploy; they are never in the repository.

- `xynthex_operator_token_v1`: one line, the operator token. It gives
  the operator view and the run control (speed, stop).
- `xynthex_account_tokens_v1`: one `<account> <token>` a line (`#`
  starts a comment), accounts 100 to 999. Each token is the account's
  WS and REST token and also its FIX and SBE order entry secret: the WS
  edge checks an account token against the account's secret, so they
  are one value. The FIX SenderCompID of account `N` is `ACCN`; an
  account authenticated with an API key (a signed token) logs on only as
  `ACC<account>` (`ACC<account>-<n>` for its further sessions), and any
  other SenderCompID is answered by a Logout with `Text`
  `NotAuthorized:SenderCompID must be ACC<account>` (ADR 0020). Each
  account has two interactive order sessions at a time (`max_sessions`
  2: FIX `ACC<account>` and `ACC<account>-2`, SBE or WS), and its REST
  order session beside them on a slot of its own (ADR 0022).
- `xynthex_admin_bootstrap_v1`: two lines, the username and the password
  of the first administrator of the panel at `/admin` (see below).

Tokens are at least 24 characters of `A-Z a-z 0-9 . _ ~ + / = -`, all
different (no account token equal to another or to the operator token),
and each account appears once; the entrypoint refuses anything else.
Create them on a manager node, generating each value into a variable
first:

```sh
OP=$(openssl rand -hex 24)
A100=$(openssl rand -hex 24)
A101=$(openssl rand -hex 24)
# Save $OP, $A100 and $A101 in the team's password store now: a Swarm
# secret cannot be read back.
printf '%s\n' "$OP" | docker secret create xynthex_operator_token_v1 -
printf '100 %s\n101 %s\n' "$A100" "$A101" | docker secret create xynthex_account_tokens_v1 -
unset OP A100 A101
```

The secret files are mounted read only for the service's user (uid
10001, mode 0400).

To rotate one (here the operator token; the account tokens are the same
with `XYNTHEX_ACCOUNT_TOKENS_SECRET`):

1. generate and save the new value, then
   `printf '%s\n' "$OP" | docker secret create xynthex_operator_token_v2 -`;
2. in your deployment configuration, set `XYNTHEX_OPERATOR_TOKEN_SECRET=xynthex_operator_token_v2`
   and redeploy the stack: the current run is stopped (it is closed) and the
   next run starts with the new token;
3. once the service runs, `docker secret rm xynthex_operator_token_v1`.

### The first administrator

The admin panel (`/admin`, ADR 0033) has accounts of its own, apart from the
trading ones. The first comes from the secret: a username of 3 to 32 letters,
digits or `-` on the first line, and a password of 12 to 128 characters on the
second. On a manager node, with nothing left in the shell's history:

```sh
read -r -p 'Username: ' ADMIN_USER
read -r -s -p 'Password: ' ADMIN_PASS; echo
printf '%s\n%s\n' "$ADMIN_USER" "$ADMIN_PASS" | docker secret create xynthex_admin_bootstrap_v1 -
unset ADMIN_USER ADMIN_PASS
```

- The service reads the secret only while there is no administrator, and the
  panel asks for a new password at the first sign in. The others are added in
  the panel.
- With a secret that does not read or does not follow these rules the panel
  stays off (its routes answer 404), and the log of `auth` says why. The rest
  of the service runs.
- When nobody can sign in, create a new secret
  (`xynthex_admin_bootstrap_v2`), set `XYNTHEX_ADMIN_BOOTSTRAP_SECRET` to it,
  redeploy, and run this on the node of the `auth` container:
  `docker exec <container> xynthex-auth admin-recover`. The secret's username is
  enabled with the secret's password, or created, and must change it at the
  next sign in.
- The audit log is in the service's database, with no way to change or remove
  an entry from the panel.

## Operating

- Frontend: `http://<host>:<web-port>/` (default `8080`, or HTTPS via TLS proxy); paste the operator token or an
  account token in the token prompt.
- REST, with `Authorization: Bearer <token>`:

  ```sh
  curl -H "Authorization: Bearer $TOKEN" http://<host>:8444/api/v1/run
  curl -H "Authorization: Bearer $TOKEN" http://<host>:8444/api/v1/instruments
  ```

- Run control, operator token only:

  ```sh
  curl -X POST -H "Authorization: Bearer $OP" -H 'Content-Type: application/json' \
       -d '{"k":"1.2"}' http://<host>:8444/api/v1/run/speed
  curl -X POST -H "Authorization: Bearer $OP" http://<host>:8444/api/v1/run/stop
  ```

  A stop closes the run, and the next run starts at once. A speed change lasts until the end of that run. Raise
  `k` with care: B4 runs only slightly faster than real time on one core
  of a current x86_64 host, so a `k` the host cannot drive makes the run
  lag. While the run holds for a verification, run control answers 503
  with the run it waits for.
- Pause: scale the `serve` service to 0 replicas to stop the current run (it
  is closed) and start none; scale back to 1 to resume
  with a new run.
- The frontend survives the end of a run: it shows that the run ended,
  reconnects with backoff while the next run starts, and starts afresh
  on the next run's welcome (another `runId`). An open order session
  does not carry over; open a new one.
- WebSocket: `ws://<host>:8444/ws` (or `wss://...` behind TLS), first message
  `{"type":"hello","protocol":1,"token":"<token>"}`; with an account
  token, `{"type":"openSession","id":1,"cod":"accountDefault"}` opens the
  order session (`docs/design/gateway.md` 13.8).
- Logs: the service log shows the run name, the preset and seed, the
  bound listeners, `closed:` with the live output hash at each run's end,
  and the verifier's lines (`verify: sealed run …`, `verify: mismatch
  run …`, `verify: unverifiable run …`); never a token.

## Run directories

Runs live on the named volume `xynthex_runs` at `/data/runs/<UTC
timestamp>` in the `serve` container. A sealed run (the newest
`XYNTHEX_KEEP_RUNS` of them are kept) replays with `xynthex replay
<run-dir>`. A closed run (`pending.json`, `pending.xm`, `inputs.xt`,
`diag/`) does not replay until it is verified; a mismatched one keeps its
replay's outputs as `outputs.mismatch` beside `mismatch.json`. An aborted
run leaves `<name>.diag-staging` beside it (and maybe a run directory with
no manifest); the newest `XYNTHEX_KEEP_ABORTED` of those are kept.

A B4 run writes about 8 MB of tape a simulated minute, so a 20 minute run
is about 160 MB and 20 kept runs about 3 GB (a full B4 run is about
500 MB). The live run holds its tape in memory until its close, and the
verifier holds one run's inputs and a core while it replays: the
service's memory limit (4 GB) covers both, and the kernel kills the
verifier first under pressure (`oom_score_adj` 500); `serve` starts it
again. A run keeps real time only while the host keeps up: a higher `k`
than the host can drive makes the run lag.

The history store (XM9-M1b, `docs/design/history-store.md`) is off
unless the serve configuration has `"history"` (the stack's entrypoint
writes `"history": true` by default; `XYNTHEX_HISTORY=0` turns it off):
`true` for the defaults, or an object with `path` (default `<runs_dir>/history.db`),
`feed` (default the first external feed), `queue` (65,536 releases),
`restart_warn` (3) and `retention` (`linear_1s_days` 30,
`option_1s_days` 3, `linear_1m_days` null for ever,
`option_1m_after_expiry_days` 90, `account_rows` 100,000). It also
keeps each external account's fills, auto-deleveraging closes, funding
payments and settlements of every run, and the runs themselves (ADR
0026 addendum; `GET /api/v1/runs` and `GET /api/v1/fills?runId=`), the
hub writing them through the same bounded channel: `account_rows` is
how many fill rows, and how many cash rows, it keeps per account across
runs (1,000 to 100,000,000; null keeps all), the oldest going first, a
fill row under 1 KB. Those rows are not in the tapes as the edge served
them, so `xynthex history rebuild` does not recreate them: a rebuilt
file starts with no fills of earlier runs (the run files still hold
every fill as an output). It lives on the runs volume and
outlives every run; at the B4 rate it grows about 6 MB a simulated
hour, about 4.3 GB at 30 days of 1 s bars. It needs the carried start
(XM9-M1a): without it each run goes back in time, starts a new segment
of the store (the earlier timeline is kept, hidden from the default
reads) and the status warns. A lost or corrupt file, or one of the
first schema (version 1, refused at open with "schema version 1, this
build reads 2"), is rebuilt from the kept runs with
`xynthex history rebuild [--feed <id>] [--config <serve.json>] <db>
<run-dir>...`, into a new path, from every kept run in order, with
serve stopped; then the new file replaces the old one. `--config`
takes the serve configuration's `history.retention`, so the rebuild
ages what the live store aged. Never rebuild into the live file: a run
replayed into a store that holds later rows reads as time going back
and starts a segment over the store's history. The command refuses a file that
holds rows unless `--force` is given. A damaged file found at open is
moved aside with its `-wal` and `-shm` (`history.db.corrupt-<secs>`);
any other open error (a lock held, a full disk, a bad path) leaves the
file alone and the run goes on without the store, which the status
reports as `failed`.

## Building the images

```sh
export XYNTHEX_IMAGE_REPO=<registry>/<group>/xynthex
scripts/docker-images.sh                 # build serve and web from HEAD
scripts/docker-images.sh --push [<commit>]   # and push them
```

The images are always built for `linux/amd64` (the Swarm nodes), also
on another host. The script builds from a clean shallow clone of the
commit, so uncommitted changes are never in an image and it works from
a worktree; the `serve` build reads the core fingerprint from that
clone's git (`crates/xynthex-scenarios/build.rs`). The tag is
`<version>-<short commit>` and the label
`org.opencontainers.image.revision` holds the full commit. The build
needs no credential; the push needs a registry login. The manual CI job
`docker-images:linux-x86_64` (tags and the default branch) does the same
with the project's registry.

A push prints each image as `<repo>/<name>:<tag>@sha256:<digest>`. Pass
`XYNTHEX_IMAGE_TAG` / digests via your deployment environment or an external
override outside the public repository.
