# ADR 0025: runs contain their expiries

Status: accepted (user decision of 2026-12-16: runs may contain expiries
so futures and options settle).

## Context

- The hosted venue runs back to back `serve` runs of the `seconds`
  preset (1,200 s at speed 1). Each run continues the clock and the
  index of the one before (`carry.json`, soft continuity) and lists the
  grid afresh at its start, with new instrument ids.
- No expiry ever fell inside such a run. `allow_roll` was off, so
  `RFullConfig::validate` refused a run whose listing held an expiry
  before its end, and `continue_from_carry` would move a carried start
  that held one to 1 s after it. On the hosted path neither fired: the
  listing at `t_0` has ECON 3.6's lead of one hour, so a run starting
  after 07:00 UTC did not list the 08:00 expiry at all. That run started
  on time and listed the following date instead (observed on 1.2.3: the
  80 instruments of the expiring date gone, 80 of the next one listed,
  their `listingTime` the run's start), so the dated instruments of that
  date vanished an hour early and never settled.
- The engine settles and rolls already: sub-step 2.6 cancels the resting
  orders of the expiring books (`CancelReason::MassCancel`), cancels
  their triggers (`TriggerCancelReason::Expired`), closes every position
  at the TWAP of the fixings (`LedgerInput::Settle`), marks the
  instruments `Expired` and releases their books; the grid lifecycle
  lists the next date. R-M3 and the continuous run exercise it, and the
  edges already publish the settlement (`fixing`, `settlement`,
  `instrumentStatus`, the account's `settled` rows, new
  `instrumentDefinition`s).
- The settlement window `W` is 30 minutes and a run 20: every run that
  holds an expiry starts inside its window, after fixings the previous
  run took. Those fixings are not in the new run's inputs.
- Whatever a run takes as input must be in what the verifier replays
  (`status.previous.verification`).

## Decision

### 1. The `seconds` and `short` presets roll in the run

`parse_config` builds both presets `with_roll()`. A run
`rolls_in_run()` when it has `allow_roll` and `funding_on_grid` outside
a continuous run; both are recorded in the manifest (`allow_roll` in the
initial config block, the grid as fundamental block version 14), so a
replay rebuilds the same behaviour with no new field and no new block
version. Every version 14 run recorded before has `allow_roll` off and
replays as it ran. Other presets (`b4`, `rm3`, `continuous`) are
unchanged, and `continue_from_carry` still moves their start past a
listed expiry.

### 2. The listing at the start has no lead

`GridListing::near_at_start` (set from `rolls_in_run`) lists at `t_0`
every date with `T > t_0` (`grid_at(t_0)` instead of
`initial_grid(t_0) = grid_at(t_0 + lead)`). A date listed by a run is
then listed by every run after it until one settles it, which also lets
an account that keeps its positions across runs find its dated
instruments again by symbol.

An expiry whose window `(T - W, T]` opened before `t_0` is listed with
its window cut to `(t_0, T]`: `settlement_window = min(W, T - t_0)` in
its terms, so the reference engine samples it from the start, its marks
and forwards use the same window, and `instrumentDefinition` and `GET
/api/v1/instruments` publish the cut `settlementWindow`. The settlement
price is the TWAP of the fixings taken inside the run. The rule is
`min(W, T - t)` at every listing; it equals `W` for every listing with
the lead (`W <= lead <= T - t`), so no other run changes.
`GridListing::validate` checks that each cut window is a positive
multiple of the fixing interval.

Carrying the previous run's fixings instead would settle over the full
window, but it adds an input (the fixings) to the carry and to the
manifest; the cut window needs none and is deterministic from the
recorded start, the calendar and `W`.

### 3. The host follows the grid

`RFullConfig::follows_grid` (a continuous run, or one that rolls in the
run) turns on the host's roll state of XM9-M4: the noise traders and the
parity arbitrageur drop an expiry when its window opens and move to the
live instruments, the makers withdraw `MAKER_RETIRE_LEAD` (1 s) before
it, the feeds follow each listing, and the arbitrageur rolls to the next
chain, so `validate` no longer refuses the parity arbitrageur with
`allow_roll` when the run follows the grid. Outside a continuous run the
noise traders keep the linear books only, as at the start
(`agent_params_of`), and nothing is topped up.

### 4. The edges name the settlement's cancels `expired`

The core keeps recording the settlement's cancels as
`CancelReason::MassCancel`, so no tape, output hash or golden changes.
An expiry input (sub-step 2.6) holds no other mass cancel, so the
gateway's report store marks every `Done(Cancelled(MassCancel))` of an
input that carries a `VenueOutput::Expiry` (`Record::expired`), and the
edges render it: WebSocket and REST `cancelReason` `expired`, FIX tag 58
`Expired`, SBE `cancelReason` 11. Triggers keep their `expired` reason.

An order sent to an expired instrument is rejected by the core with
`NotActive`, an instrument id the run never listed with
`UnknownInstrument`; both are documented in `docs/user/web-accounts.md`.

## Consequences

- Futures and options settle on the hosted venue: at each 08:00 UTC
  the daily options, on Fridays the weekly future and options, and the
  monthly and quarterly dates on theirs.
- A run that starts inside a window settles over a window shorter than
  30 minutes; the published `settlementWindow` says how long.
- In a run that holds an expiry, the bots stop taking its instruments
  from the start of the run when it starts inside the window: those
  books carry the makers' quotes and the external accounts' orders only.
- Runs that hold no expiry list the same instruments as before but for
  a date less than an hour ahead, now listed.
