# Gateway: ingress, sessions, paced operation and the edges

Status: proposed (X-M4, design slice XM4-01). Pending consensus of the
reviewers the owner names (`docs/plan/x-m4.md` section 3).

This document has three owners. XM4-01 writes sections 1 to 11 and 14:
ingress, sessions, paced operation, accounts, run control, outbound
delivery, the hub and `diag/`. XM4-02 adds the FIX dialect (section 12)
and XM4-03 adds market data, the SBE schema and the WS and REST protocol
(section 13). Section 12.1 holds the order entry rules every dialect
shares.

Inputs: `docs/plan/x-m4.md` (sections 1, 2, 3, 6 and 7), vision sections
4, 7, 8 and 9, `docs/design/core-sequencer.md` (CORE), ADR 0008, 0012 and
0013, and the inventories `IronFix.md` and `fauxchange.md`. The CORE
amendment that goes with this document is in the same MR: CORE 2.2, 4.1,
2.3, 4.3, 5.2, 5.5, 5.6, 7.1, 7.3, 10.1, 10.2, 10.3 and 17 (items 21 to
36).

Owner decisions (2026-11-12). D1: `xynthex-fix` on IronFix,
`xynthex-sbe` on IronSBE, `xynthex-ws` for WS and REST, and
`xynthex-gateway` for the session registry, ingress handles and hub;
paced mode and ingress stay in `xynthex-driver`. D3 (b): SBE carries
market data and order entry, the latter through the IronFix
`FixpAcceptor`. Section 14 states what they mean for this design.

Code names below are the types on `main` at `b650b85`:
`xynthex_driver::scheduler::{ClockMode, Wait, Afap, Dispatcher,
EventQueue, OrderKey, Position, ControlEvent, ScheduleError}`,
`xynthex_tape::manifest::{ClockMode, Tier, Run}`,
`xynthex_core::orders::{Owner, OrderCommand, NewOrder}`,
`xynthex_core::venue::VenueInput` and `xynthex_types::SessionId`. Two
items share the name `ClockMode`: the driver trait (when an event is
dispatched) and the manifest enum (which mode was recorded). This
document writes `scheduler::ClockMode` and `manifest::ClockMode` where
the difference matters. A type written in **bold** is new and its final
name is the implementing slice's choice.

## 1. The determinism contract

Every rule in this document serves one contract, restated from plan
section 1 and CORE 7.3:

1. An external command reaches the core only through the driver's
   bounded ingress queue.
2. The driver admits each session item at
   `t_adm = max((t_now > t_head ? t_head - 1 ns : t_now), t_last + 1 ns, previous session t_adm)`,
   where `t_head` is the time of the event queue's next event (class 3
   items add the account's declared inbound latency) and each operator
   item at `t_last + 1 ns` (section 4.2), gives it a `Seq` when it is
   dispatched, and appends it to the input tape before the core applies
   it.
3. Replay of the sealed tape, with no client and no wall clock, gives the
   recorded output hash under AFAP.
4. No wall reading, transport timestamp or `diag/` content enters a
   record or a hash as such. Wall time reaches the tape only through the
   admitted `t` (via `t_now`), and an edge's observation of a connection
   only through a `CloseReason` (for example `HeartbeatTimeout`): both
   are fixed values once taped.

Queue arrival order, the value of `t_now`, the driver's progress at the
drain (the time of the queue's next event, `t_head`, that clamps `t_now`
under lag; XM8-BE1) and the edge's close observations are the only points
where external non-determinism enters. All four are fixed once the item
is taped.
A rule below that exists to keep this contract says so with the tag
**(contract)**.

## 2. Components and threads

```
 edge threads (xynthex-fix, -ws, -sbe)           driver thread (xynthex-driver)              hub thread (xynthex-gateway)
 (the `xynthex` binary's `serve` composes them; plan XM4-16)
 +--------------------------------------+        +----------------------------------+        +------------------------------+
 | sessions, logon, codecs, transport   |  push  | Ingress queue (bounded, MPSC)    |        | book replica (at commit)     |
 | IngressHandle per session/operator   | -----> | Paced: scheduler::ClockMode      |  hub   | session routing (exec reps)  |
 | per-connection outbound queue  <-----+--------| Dispatcher::run, drain_ingress   | -----> | feed views (released, public)|
 +--------------------------------------+  hub   | core.apply, tape, diag/driver    | queue  | subscribers, diag/gateway    |
                                                 +----------------------------------+        +------------------------------+
```

- The **ingress queue** is the only path from an edge to the core
  (plan edge rule 2) **(contract)**.
- The **hub queue** carries committed outputs and driver notices from
  the driver to the hub. Edges never read core state from another
  thread (plan edge rule 4).
- **Per-connection outbound queues** carry what the hub sends to each
  connection.

All three are bounded. Section 8 gives the full policy of each one.

**No async runtime in `xynthex-gateway` (XM4-09, accepted).** The
registry and the hub are plain threads and locks over bounded queues; the
hub never blocks on a connection: it pushes with `try_push` and wakes the
connection's task through a callback the edge supplies. Each edge crate
(`xynthex-fix`, `xynthex-sbe`, `xynthex-ws`) brings its own runtime
(IronFix needs tokio). Reasons: ADR 0005 fixes no runtime; a
runtime-free hub keeps its determinism tests (the replica's differential
test, observer neutrality, the registry's I12 and I18) synchronous and
scripted; and three different edges plug in without the hub choosing a
runtime for them.

## 3. Paced operation

### 3.1 The pacing map

`Paced` is the driver's implementation of `scheduler::ClockMode` for
paced real time (CORE 4.3; XM4-05). It holds:

- a **wall source**: an injected monotonic nanosecond counter
  (**`WallSource`**). Production uses `std::time::Instant`; tests script
  it, and a scripted source changes only when the test sets it, never
  per read (lag samples and hub waits add reads). The one exception is a
  sleep: a sleep on a scripted source that no push wakes moves the reading
  to the deadline at once, as a real sleep would have, so a scripted run
  takes no real time and never blocks. It is the driver's only wall clock
  reader (CORE 4.3 as amended);
- the speed factor `k`;
- the anchor `(w0, t0)`: a wall reading and a simulated time.

The map from simulated to wall time is `wall(t) = w0 + (t - t0) / k`,
and its inverse is `t_now = t0 + (w - w0) * k`, rounded down to a whole
nanosecond and never below `t0`. `wall(t)` rounds up, so that
`t_now(wall(t)) >= t`: an event is never reached before the map says its
time has come. Both are computed in integers from the
`Decimal` mantissa and scale of `k`, with checked arithmetic; an
overflow saturates `wall(t)` at the largest value (the run then waits
for ingress only) and is a `diag/` warning, written once per run.

`k` is a `Decimal` with at most 6 decimal places and
`0.001 <= k <= 1_000_000`. A value outside that range is refused by
config validation at start and by the edge for a speed change (it never
reaches ingress). There is no pause: `k = 0` would make `wall(t)`
undefined. An operator who wants to stop time stops the run. A pause
input is a possible later extension and is not designed here.

The first anchor is taken when `Dispatcher::run` starts:
`(w0, t0) = (wall source reading, run start instant)`. The dispatcher does
not know the run start instant, so `Paced::new` takes it from the run's
configuration; `ClockMode::start`, which `run` calls before the first
wait, reads `w0`. A replay calls it the same way.

### 3.2 Waiting

`Paced::wait_until(t)` sleeps until the wall source reaches `wall(t)` or
until an ingress item is pushed, whichever comes first, and returns:

- **`Wait::IngressArrived`** when the queue signalled a push first. The
  loop then drains and peeks again (CORE 2.3). The signal is checked
  first, even when `wall(t)` has already passed, so an item pushed before
  the wait may sort before `next`;
- `Wait::Reached` when `wall(t)` has passed and no push is signalled, at
  once when it had already passed on entry. Once `wall(t)` has passed,
  `wait_until` returns `IngressArrived` at most once for the pending
  event and `Reached` on the next call, so producers that push in a tight
  loop cannot stop the run from making progress.

With an ingress queue and an empty event queue, the loop waits for a
push (`ClockMode::wait_ingress`) instead of completing (section 3.5).

`Wait` had one variant before XM4-05, which adds the second.
`Afap` never returns it.

### 3.3 Lag

When the core falls behind (`wall(next.t)` already passed on entry), the
event is dispatched at once. No event is skipped, and the order is the
key order, the same as AFAP. This is what makes a paced run with no
ingress give the AFAP hashes **(contract)**. The lag of an input is
`wall_at_dispatch - wall(t)`, saturating at 0. The driver writes:

- one lag sample to `diag/driver.jsonl` at most once per wall second and
  at the seal: the current lag, the largest lag since the last sample,
  and the count of events dispatched late since the start. The count is
  over every dispatched event, class 4 included, because `wait_until`
  does not see an event's class. An event is late only when `wall(t)` had
  already passed on entry and its lag is positive; an event reached by a
  completed sleep is on time, even when the sleep overshot (its overshoot
  is still the current lag);
- the same values, as a non-taped status notice, to the hub queue, so the
  frontend shows wall lag apart from simulated time (XM4-18). Built in
  XM4-16: `HubNotice::Status(DriverStatus { lag, k })`, sent after the
  dispatch that took a lag sample and before the seal notice for the
  sample taken at the seal; the hub keeps the last in `HubStatus::driver`.

Neither is a record. The full instrument set runs below real time on the
x86_64 reference host (vision 8 proposed amendment, ADR 0007), so a
paced R-M4 run at `k = 1` is expected to lag there; the gate bounds the
lag on a scripted wall source only (plan section 6 item 1).

### 3.4 Speed change and re-anchoring

A speed change is a class 0 core input `SpeedChange { k }` admitted
through ingress (section 6.4). When the loop dispatches it at time `t`:

1. the core applies it: it emits one `SpeedChanged { k }` output and
   nothing else. It keeps no state (there is no core record of the current
   factor), does not validate `k`, and never touches an order or the
   ledger (CORE 2.2 class 0);
2. after the input is taped and applied, the driver reads the wall
   source once, `w_d`, and re-anchors at that reading with the old map's
   value there: `(w0, t0) := (w_d, t_now_old(w_d))`, then `k := k_new`.

Why this anchor. The map is evaluated only at wall readings, so it must
be continuous at the reading where it changes: `t_now` just before and
just after the re-anchor, both at `w_d`, are equal up to rounding (I10).
The first version of this design anchored at `(wall_old(t), t)`, the
ideal instant of the change's `t`. Under lag `w_d` is later than
`wall_old(t)`, so that anchor moves `t_now` at `w_d` from
`t + lag * k_old` to `t + lag * k_new`: back by `lag * (k_old - k_new)`
when the run is slowed, the most likely use of the control (review of
!88, B1). Anchoring at `w_d` with the old map's value keeps every point
of `t_now` already observed, and the simulated time a lagging run has
reached is not given back.

The control payload in the driver carries a validated `Speed`, not a raw
`Decimal`; the record is built from the same value, `speed.value()`,
normalised. So `k` is read once and the mode and the tape cannot disagree.
XM4-05 builds the payload side (`ControlEvent::speed_change` returns that
`Speed`); turning the edge's `IngressKind::SpeedChange` into such a
payload, after the range check, is the producer side and belongs to
XM4-06.

Continuity alone is not relied on for order. Admission also takes the
previous session `t_adm` as a floor (section 4.2), so I3 and I4 hold by
construction, whatever the pacing map does.

The core needs no `k` to produce its outputs; the `SpeedChanged` output
records the order of the change among the inputs. It is taped at
`t_last + 1 ns`, not at the simulated time the pacing map had reached,
so the instant pacing changed in wall terms is in `diag/` (the `anchor`
line, with `w_d` and `t0`), not in the tape. Replay under AFAP
applies the record and waits for nothing, so a tape with speed changes
replays to the same hash under any mode **(contract)**. Replay under
`Paced` also re-anchors at each taped change; a taped `k` outside the
range cannot have been admitted, and replay applies its record but skips
the re-anchor.

### 3.5 Modes and ingress

| Mode | Ingress | Notes |
|---|---|---|
| `Afap` | none | CORE 4.1. A live AFAP run has no queue. Replay of a tape, an external one included, reads the ingress inputs from the tape; it normally runs AFAP and may run under any mode (CORE 11 item 1) |
| `Paced` | when the run is started by `serve` | this document. A paced run started without `serve` (the goldens, gate item 1) has no ingress queue |
| Lockstep | none | CORE 4.2 and `docs/design/lockstep.md`: controller actions enter through CORE 5.4, not the ingress queue (X-M5 D1 (a)) |

**Accepting ingress is a property of the run's mode and entry, not of
its configuration (review B3).** A run accepts ingress exactly when it
has an ingress queue, which only `serve` creates. Such a run records
tier `External` and `external_participants = true` at start, whether or
not an item ever arrives: a `serve` run with no external account still
has an operator handle, and its stop comes through ingress. Declared
external accounts are plain configuration: they are inert in a run with
no ingress queue, so one configuration runs under AFAP and under
`serve`. Inert means that no session opens. Each declared account is
still endowed and gets a collateral view at every 2.8, and those views
are outputs, so a scenario's pinned hashes depend on its declared
accounts, R-M4's included. The tier and the flag are manifest fields, outside the input
and output hashes, so a `serve` run that receives no ingress item (gate
item 4, which therefore ends by the manifest stop, not an operator stop)
still has the AFAP hashes. Any ingress item, an operator stop or speed
change included, is a taped input and changes the hashes.

With an ingress queue, an empty event queue does not end the run as
`Completed`: the loop waits for ingress, and only a stop ends it (CORE
2.3 as amended).

## 4. Ingress

### 4.1 The item

The item an edge pushes is an **`IngressItem`**:

```rust
struct IngressItem {
    from: Producer,      // Session { session, account, latency } | PendingSession { account, latency } | Operator
    kind: IngressKind,
    trace: Trace,        // u64 allocated by the registry, unique in the run: diag/ and the Dispatched notice only
}

enum IngressKind {
    SessionOpen { account: AccountId, cancel_on_disconnect: bool },
    Command(OrderCommand),             // owner = Owner::Session(id), account = the session's
    SessionClose { reason: CloseReason },
    SpeedChange { k: Decimal },
    Stop,
}
```

Rules:

- **No admission or transport time** (plan edge rule 3) **(contract)**.
  The item has no field that carries a wall time, a transport timestamp
  or an admission time; the driver assigns `t_adm`. A deadline that is
  part of a command (a `Gtd(SimTime)` time in force, CORE 5.2, once the
  core has it) is a client field in simulated time, not an admission
  time. A transport
  timestamp the edge wants to keep goes to `diag/gateway.jsonl` under the
  same `trace`.
- **`trace` never enters a record (contract).** The driver copies it
  into `diag/driver.jsonl` with the admission, returns it to the hub in
  the `Dispatched { trace, seq }` notice when the item is dispatched
  (section 6.1), and drops it when it builds the `VenueInput`.
- **`from` is set by the handle, not by the client.** Each
  **`IngressHandle`** is bound to one producer: a session handle to
  `(SessionId, AccountId)`, so the driver reads the account's inbound
  latency `L` from the item itself, with no session map of its own
  (review M5). An edge cannot build an item for another session.
- **`trace` is allocated by the registry** in `xynthex-gateway`, from
  one counter per run, never by an edge, so two edges cannot collide and
  a pending open is routed to exactly one connection.
- An `OrderCommand` carries the existing `Owner::Session(SessionId)` and
  `AccountId` fields. The core checks both against its session table
  (section 5.4).

### 4.2 Admission

`drain_ingress` runs at the top of each iteration of
`Dispatcher::run`, before `peek_key` (CORE 2.3; XM4-06). It:

1. counts the items present when it starts, `n`, and pops at most `n`.
   An item pushed during the drain waits for the next iteration, so a
   producer that pushes without pause cannot keep the loop from
   dispatching;
2. reads `t_now` once from the pacing map for the whole drain;
3. for each item, in queue order, computes its admission time. Let
   `t_last` be the time of the queue watermark, `EventQueue::watermark()`,
   the position of the last popped event of any class, class 4
   included; before the first pop, `t_last + 1 ns` reads as the run
   start instant.
   - a **session item** (`SessionOpen`, `Command`, `SessionClose`):
     `t_adm = max((t_now > t_head ? t_head - 1 ns : t_now), t_last + 1 ns, t_prev)`,
     where `t_head` is the time of the event queue's next event, read
     once per drain before its first push (no clamp when the queue is
     empty; `t_head - 1 ns` saturates at 0, and the floor applies anyway)
     and `t_prev` is the `t_adm` of the
     previous session item admitted in the run (0 for the first). The
     `t_prev` floor makes I3 hold by construction (review B1);
   - an **operator item** (`Stop`, `SpeedChange`):
     `t_adm = t_last + 1 ns`, ahead of the backlog (review M2). Under lag,
     `t_now` is far above `t_last`; admitting control at `t_now` would
     dispatch it only after every event of the backlog, so a stop after
     an hour at half speed would take another hour. Operator items do
     not move `t_prev`;
4. pushes the item into the event queue:
   - class 0 kinds (`SessionOpen`, `SpeedChange`, `Stop`) by
     `push_control` at `t_adm`;
   - class 3 kinds (`Command`, a position mode change among them, and
     `SessionClose`) by `push_arrival` at
     `t_adm + L`, where `L` is the inbound latency declared for the
     session's account (section 7.1);
5. writes one `diag/driver.jsonl` admission line per item: `trace`, the
   wall reading of the drain, `t_now`, `t_head`, `t_adm`, `L`, the queue
   depth before the drain.

Why `t_now` is clamped to `t_head - 1 ns` (XM8-BE1, issue #7). On time,
the next event is due at or after `t_now` (the driver sleeps until it),
so the clamp changes nothing; an item admitted at the very instant of
the next event keeps that instant, so an on time run keeps the hashes of
the old rule (the scripted RM4 runs among them). Under lag the next
event is already due: `t_now` is ahead of every event of the backlog,
and an item admitted there is dispatched only after the whole backlog,
so its answer comes `lag` wall seconds late. B4 at `k = 1` lags on one
core (the serve driver measured a lag of 0.5 s after two minutes and
105 s at the end of a 20 minute run on an x86_64 host; B4 as fast as
possible ran at N 1.18 there), and an order sent four to six minutes
into a run waited a p50 of 27 s and up to 44 s. Clamped, the item is
admitted at the simulated instant the driver has reached and dispatched
next, after only the rest of the instant being dispatched (the
watermark floor): the measured round trip of an order over WS stayed at
a p50 of 211 ms, a p90 of 515 ms, a p99 of 1.6 s and a maximum of 2.4 s
over the whole 20 minute run (615 orders) while the lag kept growing. The clamp reads the queue,
not a wall clock, and `t_adm` is taped, so a tape replays to its hashes
and the contract is unchanged: the same external inputs at the same
admitted times give the same outputs. The price is that, under lag, a
session item's simulated time follows the driver's progress, not the
wall clock; that is also what the client sees (its market data is the
released view at the driver's progress), so its order meets the book it
was shown.

Why `t_last` is the watermark and not `Dispatcher::last_t`. `last_t` is
the time of the last **taped** input. A class 4 delivery at a later `t`
may have been popped since, and the queue rejects a push that sorts below
its watermark (`ScheduleError::Backwards`). Using the watermark keeps
every admitted key above every popped key (CORE 2.2 rule 7)
**(contract)**.

The `Seq` is assigned when the pushed event is dispatched, as for every
core input. Between the push and the dispatch the item is in the event
queue and can be overtaken only by keys that sort before it, which is the
intended effect of `t_adm` and `L`.

### 4.3 Order consequences

- **Class 0 items at `t_adm`.** A `SessionOpen`, a speed change or a stop
  sorts before every class 1 to 4 event of the same instant and after
  every event already popped. D4 is closed this way (section 9).
- **Same drain, same instant.** Items of one drain with latency 0 share
  `t_adm`. Among them the class orders them (class 0 first), then `ins`,
  which is queue order. A `SessionOpen` therefore sorts before a
  `SessionClose` admitted in the same drain; section 5.2 keeps a
  reconnect from depending on that order.
- **Below `next.t`.** An item admitted with `t_adm` below the key the loop
  had peeked is dispatched first (CORE 17 item 10).
- **Per-session FIFO.** Session `t_adm` never decreases in queue order,
  by the `t_prev` floor (I3; operator items are outside I3). `L` is
  fixed per account, so the class 3 items of one session keep their push
  order, ties broken by `ins` (I4). This is why the inbound latency is
  fixed and not drawn (section 7.1).
- **Operator items ahead of the backlog.** A stop or speed change at
  `t_last + 1 ns` is dispatched before every pending event with a later
  key: the run stops, or changes speed, after at most the events still
  pending at `t_last` itself (any event of that instant whose key is at
  or after the watermark position) and those already at `t_last + 1 ns` with a smaller key.
- **Two states only for an admitted item.** When the run ends, by any
  end of CORE 2.3 (an operator or scheduled stop, `Fatal`, `Aborted`, or
  `Completed`, which an ingress run never reaches), every admitted item
  is in exactly one of two states: dispatched, hence taped and applied;
  or still in the event queue, hence never dispatched and never taped.
  There is no third state: the tape append happens before apply and
  nothing is dispatched after the end. A tape failure leaves the run
  unsealed and is outside this rule (CORE 2.3). The driver lists the second group in
  `diag/driver.jsonl` at the seal (`undispatched`), and each edge
  answers those clients that the run ended before their message was
  executed (section 6.4).

## 5. Sessions

### 5.1 What a session is

A session is an order entry connection that the core knows by
`SessionId`. It owns orders (`Owner::Session`), trades for one declared
external account, and has its own `ClOrdId` space (CORE 7.1). A
connection that only reads market data or account views is not a
session (section 8.4, D6).

### 5.2 Opening

1. The edge authenticates the client against the gateway configuration
   (section 7.2). A failed logon is answered by the edge and never
   reaches ingress.
2. The registry admits the logon only if the account's count of open,
   closing and pending sessions is below `max_sessions`. A session counts
   from its pending open until the hub has seen its `SessionClosed` (or
   its `SessionOpenRejected`). A logon over the limit is refused at the
   edge with reason `SessionLimit`, untaped; the client retries. This
   keeps a reconnect's `SessionOpen` from overtaking the same account's
   `SessionClose`: the close is class 3 at `t_adm + L` and the open
   class 0 at `t_adm`, so the open would be dispatched first and the
   core would refuse it (review B2). The core's `SessionLimit` check
   stays as a backstop (I18).

   2a. **Takeover.** A logon over the limit may ask to take the
   account's session over (WS `openSession` with `takeover`, section
   13.8.4; `Registry::logon_takeover`). The registry then closes the
   oldest open interactive sessions of the account the logon proved, as
   many as free one slot, each with its one close `SessionClose {
   Logout }` (the close a client's own logout pushes: its cancel on
   disconnect applies to its orders, and its edge hears its
   `SessionClosed`), and holds the logon, with the freed slot reserved
   for it, until the hub has seen those `SessionClosed`; only then does
   it push the logon's `SessionOpen` (step 3). So the core sees what a
   logout of the other client followed by this logon would give it: a
   class 3 close, then a class 0 open admitted after the close was
   dispatched; the open is never refused with the core's `SessionLimit`,
   and nothing in the tape says takeover. A session of another account,
   a REST session (ADR 0022) and a pending open are never closed: when
   the slots are held only by those, or another takeover of the account
   is waiting, the logon is refused `SessionLimit` as without the flag.
   A takeover whose logon is gone before its slot frees (the edge's
   `open_wait` ended) pushes no open. The edge of a taken over session
   learns it from its `GatewaySession::taken_over`; the WS edge sends
   that session `sessionClosed` with `closeReason` `takenOver` (section
   13.8.4), the FIX edge writes what is queued and logs the client out with
   `Text` `SessionTakenOver` (QA P44), and the SBE edge sends
   `SessionClosed` (121) with `closeReason` 0 `Logout`, then Terminate
   with the reason `SessionTakenOver` (QA P47), while the report in the
   store and a later recovery say `logout`, the core's reason. The
   cancels of its orders go to the account's live sessions (S6 item 3);
   the client reads them with a recovery (FIX `U1`, SBE
   `ReportReplayRequest`) when it logs on again. A message sent while
   the session is being closed may get no answer: the same recovery says
   whether it was taken. Without the flag nothing changes.
3. The edge pushes `SessionOpen { account, cancel_on_disconnect }` with
   `from = PendingSession { account }` and a registry `trace`.
4. The driver admits it as a class 0 input at `t_adm`, with no latency
   (the account's latency applies to the session's class 3 items).
5. The core applies the record `SessionOpen { account,
   cancel_on_disconnect }`. On success it assigns the next `SessionId`,
   dense from 1 among accepted opens in seq order, and emits
   `SessionOpened { session, account }`. Otherwise it emits
   `SessionOpenRejected { account, reason }` with reason
   `UnknownAccount`, `NotExternal` (an agent's or a system account) or
   `SessionLimit` (the account already has `max_sessions` open
   sessions). A rejected open assigns no id.
6. When it dispatches the input, the driver sends the hub the
   **`Dispatched { trace, seq }`** notice (not taped; it says the item
   was dispatched as input `seq`, which is when it gets its `Seq`). The
   hub pairs the
   trace with the `SessionOpened` or `SessionOpenRejected` output of that
   `seq` and hands the result to the edge, which only then completes
   the logon (for FIX, the Logon response; XM4-02).
7. The edge creates the session's `IngressHandle` bound to
   `(id, account)` and accepts application messages from then on. A
   message that arrives before that is rejected at the edge as "not
   logged on" and is not taped.
8. **Dead pending open (review M1).** If the connection is gone when the
   `SessionOpened` arrives (the client dropped, or the protocol's own
   handshake timer expired: IronFix FIXP aborts the `on_establish` task
   at `handshake_timeout` and sends the peer a reject, so the pending
   open's bookkeeping lives in the registry, not in that task; the FIX
   `open_wait` of section 12.3 ends the same way), the registry at once pushes
   `SessionClose { reason: Disconnect }` for the new session from a
   handle it holds. The session's slot is then freed by the normal close
   path, so the account is not locked out. Since XM8-BE1 (section 4.2)
   the open and its close are admitted just before the backlog's head
   under lag, so the round trip of step 6 is a few events plus the hub
   path, not the lag, and this path is rare.

   **Operating condition (review R6).** A logon still dies as a dead
   pending open when the hub's request queue or the account's declared
   inbound latency `L` (the close is class 3) delays its answer past the
   client's logon or handshake timeout; each such attempt holds the
   account's slot until its close is dispatched. The lag of the driver
   no longer adds to it. The operator must keep `L` and the hub's load
   below the clients' logon timeout; the lag and the hub waits are
   visible in the status notice and in `diag/`. Before XM8-BE1 this
   mattered for plan gate items 2 and 9 on
   the x86_64 reference host, where R-M4 lags at `k = 1` (section 3.3):
   their `k` is declared below the throughput the host sustains, or the
   test client's logon timeout above the expected lag. Handing a dead
   open's `SessionOpened` to a waiting logon of the same account was
   rejected: the registry refuses a logon over the limit instead of
   holding it (step 2), so there is no waiting logon to hand it to, and
   a handoff would break the rule that a pending open is routed to
   exactly one connection (section 4.1).

Why the edge waits for the core's id. `SessionId` is assigned by the
core in seq order (CORE 7.1), so it cannot be known at push time. The
alternative, a driver-side map from a connection handle to the id the
core will assign, puts untaped state on the path of every command, and
replay could not check it. Waiting costs one admission round trip at
logon only.

`SessionOpen` changes no resting order and posts nothing to the ledger
(CORE 2.2 class 0). It only adds an entry to the core's session table.

### 5.3 The session records ("the client fields" of CORE 7.3)

These are the only session data in the tape. Everything else about a
connection goes to `diag/` **(contract)**.

| Record | Class | Fields | New `VenueInput` variant |
|---|---|---|---|
| `SessionOpen` | 0 | `account: AccountId`, `cancel_on_disconnect: bool` | yes |
| order command | 3 | the existing `OrderCommand` with `owner = Owner::Session(id)` and `account` | no: `VenueInput::Order` as today |
| `SessionClose` | 3 | `session: SessionId`, `reason: CloseReason` | yes |
| `SpeedChange` | 0 | `k: Decimal` | yes |
| `Stop` | 0 | none | no: `VenueInput::Stop` as today |

`CloseReason` is `Logout`, `Disconnect`, `HeartbeatTimeout`,
`SlowConsumer` (section 8.3) or `Operator`. It is a fact the edge
observed, not a time, and the core uses it only in its output.

Not in any record: CompIDs, user names, passwords, tokens, remote
addresses, protocol and version, FIX `MsgSeqNum` and `SendingTime`, SBE
header times, socket times and the `trace`. The
`SessionId` is the only identity the tape knows, and the session's
account is known from the `SessionOpen` record.

`xenc` tags are append-only (CORE 10.1): the new `VenueInput` variants
and the new outputs (`SessionOpened`, `SessionOpenRejected`,
`SessionClosed`, `SpeedChanged`, the cancel reason `SessionClose` and
the admission rejects of section 5.4) take tags after the last existing
one. Golden vectors cover each (XM4-07a).

### 5.4 Commands

An order command from a session is checked by the core, in this order,
before the existing admission (rate limits, collateral; CORE 8.3,
ECON 11.2):

1. `owner` is `Owner::Session(s)` and `s` is open; otherwise a taped
   admission reject `SessionNotOpen`;
2. `account` is the account of `s`; otherwise `SessionAccountMismatch`;
3. a `New` with a `ClOrdId` already used by `s` is `DuplicateClOrdId`
   (CORE 7.1).

Then the command follows the agent path unchanged: the same rate limit
(the gate keys it by `Owner`, so per session; `max_sessions` caps how
far an account can multiply it), the same collateral check, the same
rejections, all taped (ADR 0008). A session acts on its own orders, with
one exception (review M4): a `Cancel` by `OrderId` may target any resting
order of the session's account, so an order left by a closed session of
an account with `cancel_on_disconnect = false` is never orphaned. A
cancel by `ClOrdId`, a `Replace` and a `MassCancel` stay own-orders-only
(CORE 5.2), since a `ClOrdId` is unique per session only. The core
checks the order's account against the session's account; a mismatch is
a taped reject.

### 5.5 Closing

The edge pushes `SessionClose { reason }` from the session's handle
when it detects a logout, a disconnect, a heartbeat timeout or a slow
consumer, or when the operator closes the session. Xynthex detects the
close itself (CORE 7.3, CORE 13 UP-9; plan D9 (a)): the FIX edge does not
rely on an IronFix close hook.

- The close is class 3 and takes the account's latency like the
  session's commands, so it is dispatched after every command the
  session pushed before it (I4).
- The core marks the session closed. If `cancel_on_disconnect` is set,
  it cancels every resting order of the session, by `InstrumentId` then
  `OrderId`, with cancel reason `SessionClose`, in the same input, and
  the L2 deltas cover every touched level (CORE 17 item 6). With or
  without the flag it then cancels the session's open triggers, in
  trigger id order, each as its own
  `Trigger(Cancelled { reason: SessionClosed })` (XM8-15b): a closed
  session's trigger could never send its child. It then emits
  `SessionClosed { session, reason, cancelled }`; `cancelled` counts
  orders only.
- Orders of a session closed without the flag stay on their books.
  Fills post to the account's ledger as before; the hub keeps their
  reports per account (section 5.6). A later session of the same account
  can cancel them by `OrderId` (section 5.4). The declared default of
  `cancel_on_disconnect` is `true` (section 7.1).
- Once the close is pushed, the handle refuses further items. Every
  accepted open gets exactly one close push, from the edge or, for a
  dead pending open, from the registry (I12). A close the queue
  refuses is retried (section 8.1); it is never dropped.
- A `SessionClose` for a session that is not open is a taped reject.

The run's end does not close sessions in the tape: nothing is dispatched
after a stop (CORE 2.3).

### 5.5.1 Readings fixed by XM4-07a

Points the text above left open, fixed by the implementation:

- **Unknown and not external.** `UnknownAccount` is an account that is
  not one of the venue's accounts; `NotExternal` is one of them that is
  not declared external (an agent's account). The declaration
  (`Venue::with_external_accounts`) is refused for an account that is not
  one of the venue's, a repeated account or a limit of 0. Without any
  declaration every open is refused.
- **The reserved id.** `AccountId(u32::MAX)` (`RESERVED_ACCOUNT`) is
  never an external account: the declaration refuses it with field
  `external.reserved`, in `validate_external` and in
  `Venue::with_external_accounts`, so an open of it is `UnknownAccount`.
- **A refused close.** A `SessionClose` for a session that is not open
  (never opened, already closed, or id 0) is the taped output
  `SessionCloseRejected { session }`; it changes nothing.
- **`SessionClosed { session, reason, cancelled }`** is the last output
  of a close; `cancelled` counts the cancels before it. The cancels are
  `Done { Cancelled(SessionClose) }` in `(InstrumentId, OrderId)` order,
  then one L2 delta per touched level in instrument order (the
  `cancel_orders` path that sub-step 2.9 also uses).
- **Which runs accept ingress (B3).** `rm2::run_with_ingress` marks its
  run, and `run_files::write_run` then records tier `External` and
  `external_participants = true` at start, even when no item arrived; an
  AFAP run without a queue records neither. R-FULL has no ingress runner
  yet, so its runs record neither.
- **Ingress-origin inputs** for I16: `SessionOpen`, `SessionClose`,
  `SpeedChange`, an order command with `Owner::Session`, and a stop
  before the scheduled one (CORE 10.3 step 3): a stop at or after the
  manifest's `AtTime` instant is the scheduled one; under `Manual` every
  stop is the operator's.
- **`xenc` tags** (append only): inputs 17 `SessionOpen` (account `u32`,
  flag `u8`) and 18 `SessionClose` (session `u32`, reason `u8`: 0
  `Logout`, 1 `Disconnect`, 2 `HeartbeatTimeout`, 3 `SlowConsumer`, 4
  `Operator`); outputs 15 `SessionOpened`, 16 `SessionOpenRejected`
  (reason `u8`: 0 `UnknownAccount`, 1 `NotExternal`, 2 `SessionLimit`),
  17 `SessionClosed`, 18 `SessionCloseRejected`; cancel reason 9
  `SessionClose`. No record carries `t_adm`, a latency or a wall time.
- **Built here:** a run started with an ingress queue records tier
  `External` and `external_participants = true` in its manifest (see
  above), so `resim` refuses it by tier (CORE 11 item 2).
- **XM4-07b.** The external accounts of 7.1 are declared in the run
  configuration and recorded in the manifest's initial config (R-M2
  config schema 7, R-FULL config schema 4; earlier versions read with
  none); each is endowed at `t_0`, gets a collateral view at 2.8 like
  any account, and is checked before any constructor (ascending ids,
  none an agent's, endowment in `[0, 10^15]` quanta, latency at most
  60 s, `max_sessions >= 1`). The checks of 5.4 come before admission
  with the reasons `SessionNotOpen` (new, cancel and replace) and
  `SessionAccountMismatch` (new); the cross-session cancel is applied as
  the owner session's cancel, so the core's own owner check is
  unchanged for every other case. A run declares at most 4,096 external
  accounts (`external.count`). Collateral views are emitted in list order:
  the agents' accounts, then the external accounts by id. Declaring an
  account is not hash neutral: it adds the account's views to the outputs
  (3.5). The declared `feed` is recorded but not yet checked: no external
  feed is declared before XM4-09c, which validates each account's feed
  against the declared feeds. New `xenc` tags: reject reasons 11
  `SessionNotOpen` and 12 `SessionAccountMismatch`, cancel reject 2 and
  replace reject 8 `SessionNotOpen`.
  The R-FULL directory replay now runs the sequence checks of CORE 10.3
  step 3 that R-M2's already ran (contiguous seqs, key order, row, nothing
  after a stop; `rm2::check_sequence`), so a session input on the wrong
  row is refused there too. The rate limit is the gate's, per owner, so
  each session has its own window, as each agent has.
- **Deferred to XM4-09, 10 and 16:** the registry counts and dead pending
  opens, the FIX mapping, and the `serve` entry.

### 5.6 Protocol neutrality (FIX, SBE FIXP, WS)

Sessions, ingress and admission know no protocol. The core sees only the
records of section 5.3, and an edge of any protocol maps its own
connection lifecycle onto them the same way. Every order entry edge must
provide:

| Requirement | FIX (`xynthex-fix`) | SBE FIXP (`xynthex-sbe`, IronFix `FixpAcceptor`) | WS and REST (`xynthex-ws`) |
|---|---|---|---|
| authentication before any push (section 7.2) | Logon: CompIDs and password | Negotiate and Establish: credentials checked against the gateway configuration | bearer token |
| the declared external account, named at open | from the CompIDs | named at Establish; no Establish without one | from the token |
| `SessionOpen` pushed after authentication, logon completed only on `SessionOpened` (section 5.2) | Logon response | `EstablishmentAck` | the WS order session's open reply (XM4-15) |
| `cancel_on_disconnect` in `SessionOpen` | the account default, or `CancelOnDisconnect (20001)` on the Logon (12.3) | as section 13.6 defines | as section 13.8 defines |
| exactly one `SessionClose` with a `CloseReason` when the connection ends, detected by Xynthex (section 5.5), pushed by the connection task that holds the accepted open, never by an event another connection caused | Logout, disconnect, heartbeat timeout, operator (12.3) | Terminate, disconnect, keepalive lapse, operator | close frame, disconnect, operator |
| each accepted application message is exactly one ingress item; a malformed one is rejected at the edge and never taped | yes | yes | yes |

**No session resume across a venue restart.** A `SessionId` lives for
one run. A sealed run cannot be resumed (CORE 2.3), and FIXP session
state in IronFix is in memory only (IronFix.md gap 7), so a FIXP
re-establish of a previous run's session is refused and the client
negotiates a new session. FIX follows the same rule (XM4-02).

**Reconnect within one run, and report recovery.** The rule:

1. A reconnect is a new `SessionOpen` and a new `SessionId`. A closed
   `SessionId` is never re-opened, and the core has no resume input.
2. The hub keeps the committed outputs routed to the sessions of each
   account (section 6.3), **per account**, in one sequence numbered from
   1 in commit order, closed sessions included. The store is bounded:
   the last `report_retention` outputs per account (gateway
   configuration, default 100,000). On overflow the oldest are dropped
   and counted in `diag/gateway.jsonl`; the run continues. This is edge
   state built from committed outputs.
3. A session of the account may ask, once its open is accepted, for the
   account's outputs from a position it names. The hub serves them from
   step 2. A position older than the oldest kept is answered with an
   explicit gap (the oldest position kept) and then the outputs from
   there, at most 1,000 per answer and never beyond what the outbound
   queue can take (section 12.1 S7); the client rebuilds its positions from the account view
   (XM4-15). The request and the replay push nothing to ingress and are
   never taped, so recovery cannot change the tape **(contract)**.
4. Orders of an earlier session stay owned by it; a later session may
   cancel them by `OrderId` (section 5.4).
5. **One FIXP session per transport.** IronFix's `FixpAcceptor`
   forgets a FIXP session when its transport closes and refuses a later
   Establish of it (`Unnegotiated`; section 13.6.1). A FIXP session,
   its sequence numbers, its retransmission buffer and its idempotent
   inbound flow check (on which a lower `NextSeqNo` terminates the
   session, IronFix `ironfix-fixp/src/session.rs`) therefore last one
   transport, exactly like one
   `SessionId`; nothing in FIXP sequencing outlives a session or
   reaches a record. After a reconnect the client negotiates a new FIXP
   session, which opens a new `SessionId`, and recovers missed reports
   through the account sequence of S7 (section 12.1), not through FIXP
   retransmission. FIX keeps per-session sequence numbers in the same
   way (section 12.3). The earlier text of this item, which kept FIXP
   sequencing per account across sessions, cannot be built on IronFix
   and is withdrawn (section 13.6.6).

XM4-03 fixes, for SBE FIXP, only the message level of this rule: how a
client names the position in the account's sequence (the FIXP
`RetransmitRequest` on the account's flow, or a Xynthex message), the
gap answer, and the message that carries a recovered report. XM4-02 fixes the same
for FIX (`ResendRequest` on a new session is not enough, since FIX
sequence numbers are per session). Neither may add a core input.

## 6. Outbound delivery and run control

### 6.1 The hub queue

After each core input, the driver pushes onto the hub queue, in this
order: `Dispatched { trace, seq }` if the input came from ingress, then
`Committed { seq, t, outputs }`. It also pushes `Release` notices (section
6.2), status notices (section 3.3) and, after the seal, `Sealed {
results }`.

The hub queue is bounded. When it is full, the driver **waits** for room
before it continues. This is safe for the tape: the wait only delays
wall time, like a slow core. With no ingress, inputs and outputs do not
depend on wall time, so a paced run with a slow hub keeps the AFAP
hashes. With ingress, the wait moves `t_now` like any lag, which is the
external non-determinism the tape already records **(contract)**. The
driver never drops a hub message, because the hub replica must equal
the core books at every seq (XM4-09). The hub never waits on a
connection (section 8.3), so the driver can wait only on the hub's own
work. Time spent waiting is counted in the lag report. Until the status
notice lands, the driver counts the notices that waited (`waits`), not
their wall time; the paced mode's lag sample includes the time all the
same, since a wait delays the next dispatch (XM4-09, review F11).

**A slow hub cannot change the tape, and the wait cannot deadlock
(XM4-09).** The hub reads notices and never writes to the core; the only
thing the driver does differently while it waits is nothing, so with no
ingress the inputs and outputs are those of a run without a hub, whatever
the hub's speed (test: a one-notice hub queue read slowly gives the R-M2
tape unchanged). With ingress, the wait moves `t_now` as any lag does,
and the tape records the result. No cycle of waits exists: the driver
waits only on the hub queue; the hub waits on nothing but its own queue
(it calls the registry, whose lock is never held across a wait, and
pushes to connections with `try_push`); the registry never waits on the
ingress queue (a dead pending open's close uses `try_close` and is
retried at the next notice when the queue is full); an edge may wait on
the ingress queue for a close or a stop, which the driver drains at the
top of each iteration. While the driver waits on a full hub queue it
drains nothing, but the hub waits on no edge and keeps taking notices, so
the room comes back, the driver's wait ends, and its next drain admits the
edge's item: every wait ends by the progress of a thread that waits on
nothing upstream of it (review R6). Test: a one-notice hub queue
read by a slow hub thread, edge threads logging on and closing without
pause against a small ingress queue, the run reaching its stop under a
watchdog.

**A gone hub ends the run (XM4-09, review F2).** The hub replica must
equal the core books at every seq, so the driver cannot go on without the
hub: when a notice cannot be delivered because the hub is gone (its end of
the inbox dropped, its thread ended or panicked), the loop ends the run
with `AbortCause::HubGone` after the input it could not report, and the
tape is sealed with that end. The other way round, when the driver's end
goes without a seal, the hub tells the registry: every pending logon gets
`RunEnded` and later logons are refused.

**One inbox (XM4-09, review F7).** The driver's notices and the edges'
requests (subscriptions, queries) reach the hub thread through one inbox
with two bounded queues. Requests never take the driver's room, so they can
never block it; the hub serves pending requests between two notices, from
the released views only (I19). A full request queue refuses at once.
While a notice is pending the hub serves at most one request before it,
and none while the notice queue is full (review R1). The request floor
(XM4-09c) bounds the other side: after 64 notices with no request served,
one request is served even with the queue full. Its cost to a driver that
keeps the queue full is one request's service time per 64 notices, a read
of the released views that never reaches a hash.

### 6.2 Market data to external clients (D7 (b))

External market data goes through **declared external feeds**, with the
same three settings as an agent feed (CORE 5.3): latency (fixed or drawn
on the feed's `LAT_MD` stream), conflation rule and instruments.

- When the core emits outputs at `t`, the driver schedules, for each
  external feed carrying any of them, one class 4 **`FeedRelease { feed,
  seq }`** at `t + feed latency`, exactly as it schedules an agent feed's
  delivery (CORE 5.5).
- When that class 4 event is dispatched, the driver pushes a `Release {
  feed, seq, t }` notice to the hub. The hub publishes to the feed's
  subscribers the feed's view up to `seq`, conflated by the feed's rule
  (content and format: XM4-03).
- **View up to `seq`.** The feed's view up to `seq` is the result of
  applying the feed's outputs of every input with seq `<= seq`. Releases
  of one feed come in seq order even with a drawn latency: the feed
  schedule never places a delivery before the previous one (CORE 5.5;
  `xynthex-driver` `feed.rs`, "never before the previous one"), and the
  driver applies the same rule to external feeds. A release of `b` is
  therefore never dispatched before the release of an `a < b`, and the
  view is well defined (I17).
- Class 4 events never reach the core and are never taped (CORE 2.2
  rule 6). Each external feed has its own `LAT_MD` stream keyed by its
  feed id, so it does not change any agent's draws (CORE 9 item 7).
- External feeds are declared in the configuration whether or not anyone
  subscribes, and their releases count toward the class 4 per-instant
  limit. So a run with subscribers and a run without them schedule the
  same class 4 events and reach the same end **(contract)**.
- **One release per feed and instant (review of !105, M2).** An input
  whose release lands on the instant of the feed's last scheduled
  release (clamped by "never before the previous one", or one `t` with a
  fixed latency) joins that release instead of adding a class 4 event:
  the delivery is `FeedRelease { feed, at }` and, when dispatched, the
  driver reports the last input that landed on `at`. So at most one
  release per feed counts toward the per-instant limit, and the releases
  stay in seq order (I17). The alternative, keeping releases out of the
  class 4 count, was not taken: the per-instant limit stays the one
  bound on class 4 work, and the feed count bounds the releases.
- **Bounds (M2).** At most 16 external feeds (`MAX_EXTERNAL_FEEDS`); a
  latency, fixed or as an exponential's floor or mean, at most 60 s
  (`MAX_FEED_LATENCY`, the bound of an account's inbound latency); a
  fixed set non empty and at most 4,096 instruments. A release instant
  that still does not fit the clock aborts the run with its own error,
  `ScheduleError::FeedOverflow { feed, t }`, not a false
  `TimeExhausted`. A version 5 manifest with no feed, or with a fixed set
  not written ascending without repeats, is refused.

**No bypass (review M3).** Every piece of public market data that
leaves the hub comes from a released feed view, never from the
at-commit replica (I19): a snapshot on subscribe, a snapshot after a
slow consumer drop, a REST book or trade query, and the marks, index and
funding shown in account views. The at-commit replica serves only the
differential test (I14) and the derivation of feed views. A session's
own execution reports and the account's own positions and collateral
are private, not market data, and go at commit (section 6.3). XM4-03,
XM4-13, XM4-14 and XM4-15 carry I19.

Reason. An external client on a declared feed sees the market no
earlier than an agent on a feed with the same latency. Delivery at
commit would put external clients ahead of every agent with a non-zero
latency, which CORE 5.3 rules out for agents.

### 6.3 Execution reports to sessions (D7 (a))

The hub routes each committed output that concerns `Owner::Session(s)`
(acks, rejects, fills, cancels, `SessionClosed`) to the connection of
`s` as soon as it reads the `Committed` message. Two cases add a
recipient (review R1):

- the response to a command (its ack, reject or cancel report) goes to
  the session that sent the command, also when it cancels by `OrderId`
  an order owned by another session of the account (section 5.4);
- outputs on orders of a closed session (fills, cancels, evictions,
  expiry cancels) go to every live session of the same account, as well
  as to the account's store (section 5.6). Nothing delays them in
simulated time: the session's declared inbound latency already places
the command, and the report goes out when the core has applied it.
Reports for a closed session are kept in the account's store (section
5.6); they are counted in `diag/gateway.jsonl` as undelivered only when
the account has no live session (otherwise they go to its live sessions,
section 12.1 S6). The mapping of outputs to FIX messages is section 12.6.

Reason for the asymmetry with section 6.2. CORE 5.3 gives agents an
outbound latency on execution reports; CORE names only an inbound
latency for sessions, and a paced external client already pays a real
network delay. Delaying its reports in simulated time would also need a
class 4 event per report. The asymmetry is recorded here so a later
slice can add an outbound latency per account without changing the tape
format: it would only add class 4 events.

### 6.4 Run control

Only the **operator** sends speed changes and the stop. Sessions cannot.

| Control | Source | Path |
|---|---|---|
| speed change | operator: the REST operator endpoint (XM4-16), or the `serve` console | `IngressKind::SpeedChange`, class 0 at `t_last + 1 ns` (section 4.2) |
| stop | operator: REST, the console, or `SIGINT` / `SIGTERM` to `serve` | `IngressKind::Stop`, class 0 at `t_last + 1 ns`; the loop seals the tape (CORE 2.3, "Stopped") |
| scheduled stop | the manifest stop condition | `push_control` at start, as today (`StopCondition`) |
| session close | operator | `SessionClose { reason: Operator }` from that session's handle |

The operator handle is bound to `Producer::Operator`. A stop that cannot
enter the queue is retried. `serve` bounds the whole stop: if the tape is
not sealed within the stop grace (default 30 wall seconds) after the
first stop request, whether the queue stayed full or the input in
progress did not return, `serve` aborts the run unsealed, and `diag/`
records why. An unsealed tape cannot be replayed, which is the correct
outcome of a run that could not be stopped. The abort is one the paced
driver obeys (`PacedAbort`, XM4-16): raised, it wakes the driver's wait
through the push signal, every wait returns `Wait::Aborted`, and the loop
ends with `RunError::Aborted`, ingress sealed and the tape not; `serve`
joins the driver, the hub ends when the driver's notice sink drops, and
no thread of the run outlives `serve`. An input in progress that does not
return is the one case the abort cannot end. Since the stop is admitted
ahead of the backlog (section 4.2), a sealed stop normally takes one
input's time.

After the seal, the hub sends `Sealed { results }` to every connection;
each edge ends its sessions with the protocol's end message (XM4-02,
XM4-03) and closes. No item is accepted after that.

## 7. Accounts and authentication (D8 (a))

### 7.1 In the manifest

The run configuration declares the external accounts. They enter the
manifest's Initial config group, so they are hashed by `manifest_hash`
and replay builds the core with them (CORE 10.2 as amended):

| Field | Meaning |
|---|---|
| `account: AccountId` | declared, stable (CORE 7.1); distinct from every agent account |
| `external: true` | the core accepts a `SessionOpen` only for such an account |
| endowment | per currency at `t_0`, posted like any account's (ECON 10.5); no deposit or withdrawal during the run (plan 1.2) |
| `inbound_latency_ns: u64` | fixed, `>= 0`; added to `t_adm` for the session's class 3 items |
| `max_sessions: u32` | default 1; how many sessions of this account may be open at once. In the manifest of a `serve` run with REST order entry it counts the REST slot: the configuration's number (the interactive sessions) plus 1 (13.8.5) |
| `feed: FeedId` | the declared external feed whose released view gives this account's sessions their instrument definitions and status (section 12.5; XM4-02) |
| `cancel_on_disconnect: bool` | default `true`; the value the edge puts in `SessionOpen` unless the client's logon asks otherwise (FIX: `CancelOnDisconnect (20001)`, section 12.3; SBE and WS: section 13) |

Why fixed latency. A drawn latency could reorder one session's commands
(I4 would fail) and would need a stream keyed by a session, whose id is
only known at runtime. The admitted `t` is taped either way, so replay
does not need the latency; it is in the manifest so a run can be read.

The external feeds of section 6.2 are declared in the same group.
Declaring external accounts does not make a run accept ingress; only an
ingress queue does (section 3.5).

### 7.2 Outside the manifest

The gateway configuration, read by `serve` and never recorded:

- per account: a list of FIX CompIDs, at least as long as its
  interactive sessions (the configured `max_sessions`; section 12.3); an order entry secret, used by FIX `Password (554)`
  and by the FIXP credentials (section 13.6); and a WS and REST bearer
  token; stored as given in the configuration file, compared in constant
  time, never logged;
- the operator token;
- `operator_feed`: the declared external feed the operator token reads
  for market data (section 13); listed in `diag/config.json`;
- listener addresses (loopback by default; plan XM4-16), the ingress
  capacity and reserve, the hub and outbound queue capacities, the
  per-session in-flight limit (section 8.1), the stop grace,
  `open_wait` (`open_wait_ms`, default 10 s: how long a FIX logon waits
  for the core's answer to its open before `Logout` with `SessionLimit`,
  section 12.3; the slot is freed only at that open's taped close, I18),
  `report_retention` (section 5.6), and `max_connections` (default 256;
  a connection over it is refused at accept, before any read).

Who may read what. Order entry needs the account's credentials. Account
views (own orders, fills, positions, collateral) need the account's
token. Market data needs any valid token of the run (an account's or
the operator's). Run control needs the operator token. No connection
reads anything before it authenticates.

`diag/config.json` records the capacities and listeners, with no
credential. No secret (password, token) reaches a record, the manifest
or `diag/` (plan XM4-10). CompIDs and account ids are identifiers, not
secrets: `diag/` logs them.

Alternative rejected: an identity service with JWT (D8 (b)). Accounts
must exist with their endowment at `t_0` (ECON 10.5), so the run
configuration must name them anyway, and a lab on loopback gains nothing
from a separate service.

## 8. Queues and their full policies

### 8.1 Ingress queue (D5 (a))

One bounded multi-producer queue of capacity `C` (default 4096). The
push is non-blocking (`try_push`), and the driver never waits on it.

| Item | When the queue is full |
|---|---|
| `Command` | the edge rejects it to the client at once (reason `IngressFull`; the FIX message is XM4-02); nothing is taped; the edge counts it in `diag/gateway.jsonl` |
| `SessionOpen` | the logon is refused with the same reason, and the registry releases the pending count; the client may retry |
| `SessionClose`, `Stop`, `SpeedChange` | may use the `R` reserved slots (default 64); if those are full too, the handle retries every wall millisecond until the push succeeds |

- **Reserve.** A `Command` or `SessionOpen` is refused once the queue
  holds `C - R` items, so commands cannot fill the slots that closes and
  run control need.
- **In-flight limit.** Each session handle refuses a `Command` while the
  session has `F` items (default 256) in flight: pushed, and not yet
  answered. A command is answered when the hub has routed the records of
  its input, its response to the session included (its input's
  `Committed`), or when the run seals; so `GatewaySession::in_flight` at 0
  means every ack is on the session's queue (S6 close drain). A command
  still undispatched at the seal is in `GatewaySession::pending_commands`,
  with its request reference, for the edge to answer `RunEnded` (13.6).
  The handle counts its pushes and the `Dispatched` notices the hub
  returns for its traces. One session cannot take the whole queue. The
  refusal is the same `IngressFull` reject. `F` bounds how many items
  a session has waiting, not its rate; the rate is the core's rate
  limit, whose rejections are taped.

Why reject at the edge (D5 (a)). The driver is never blocked by a
producer, and the tape holds only admitted inputs **(contract)**.
Blocking the session's reader (D5 (b)) moves the pressure into the TCP
window and hides it from the client. Closing the session (D5 (c))
cancels its orders for a transient burst. The core's own rate limits
stay the policy on admitted commands; this queue limit protects the
driver.

### 8.2 Hub queue

Bounded (default 65,536 messages). When full, the driver waits (section
6.1). Waiting time is lag, and it is reported.

### 8.3 Outbound queues and the slow consumer policy

Each connection has one bounded outbound queue (default 8192 messages)
filled by the hub. The hub **never waits** on a connection.

| Connection | When its outbound queue is full |
|---|---|
| market data subscriber (WS, SBE) | the hub drops the subscriber and closes the connection; the client recovers by subscribing again and receiving a snapshot (XM4-03). Nothing is pushed to ingress |
| order entry session | the hub stops writing to it and the edge closes the connection, then pushes `SessionClose { reason: SlowConsumer }`; the session's orders follow its `cancel_on_disconnect` flag. Missed reports are recovered on a new logon from the account's store (section 5.6) |

Why a stalled subscriber cannot change the tape (plan XM4-09)
**(contract)**: a market data subscriber has no ingress handle, so its
only effect is on its own outbound queue, which no core input reads.
The hub reads committed outputs at the driver's pace, independent of
any connection. A stalled **session** does reach the tape, through one
`SessionClose`: a session is a participant, and its close is the kind
of external event the tape records.

### 8.4 Market data connections are not core inputs (D6 (a))

A market data or account view connection is edge state: subscribing,
unsubscribing and disconnecting push nothing to ingress and create no
`SessionId`. Only an order entry connection sends `SessionOpen`. A WS
client that also sends orders opens a session for that (XM4-15).

Reason. If every connection opened a session (D6 (b)), attaching a
reader would add inputs to the tape and observer neutrality (CORE 9
item 6; plan section 6 item 4) could not hold.

## 9. Decisions closed by this slice

| Id | Decision | Reason | Alternative and why not |
|---|---|---|---|
| D4 | (a): a `SessionOpen` from ingress is a class 0 input at `t_adm`, with no latency (sections 4.3, 5.2) | `t_adm > t_last`, so `(t_adm, 0, 0)` sorts above the watermark and the key never decreases; CORE 2.2 keeps its table | (b), class 3: needs a CORE 2.2 change for no gain, and would let a same-instant arrival run before the open it depends on |
| D5 | (a): a full ingress queue makes the edge reject the item, with a reserve for closes and run control and a per-session in-flight limit (section 8.1) | the driver is never blocked and the tape holds only admitted inputs | (b) blocks and hides pressure; (c) cancels orders on a burst |
| D6 | (a): market data connections are edge state; only order entry opens a session (section 8.4) | observer neutrality | (b) breaks it |
| D7 | (b) for market data, through declared external feeds released by class 4 events; (a) for a session's own execution reports (sections 6.2, 6.3) | external clients are not ahead of agents on market data; reports need no simulated delay | (a) for market data puts clients ahead of agents; (b) for reports adds a class 4 event per report and a latency CORE does not define for sessions |
| D8 | (a): accounts, endowments, latency and session limits in the manifest; credentials, operator token and listeners in the gateway configuration (section 7) | accounts exist at `t_0`; credentials never reach a record | (b), an identity service: no need on loopback |
| D9, session part | (a): Xynthex detects the close; it does not wait for UP-9 (section 5.5) | the fallback is the design already | waiting would gate XM4-10 on an upstream release. The `SendingTime` part stays with XM4-02 |

Departures from the plan's recommendations: none in substance. The
precisions the plan does not state, each forced by CORE, the code or the
review of !88:

1. `t_last` is the queue watermark (any popped class), not the last taped
   input (`Dispatcher::last_t`); section 4.2.
2. A `SessionOpen` takes no inbound latency; the plan's "plus the
   session's declared inbound latency" applies to the class 3 items of
   an open session (section 5.2 step 4).
3. CORE 4.3 says the pacing component is "the only place in the process"
   that reads the wall clock, while plan edge rules let edges read it.
   The amendment narrows CORE 4.3 to the driver and states that edge
   readings go to `diag/` only.
4. A speed change re-anchors at the wall reading of its dispatch with
   the old map's value there, and session admission has a `t_prev`
   floor (section 3.4; review B1). The earlier anchor at the ideal
   instant was wrong under lag.
5. Operator items are admitted at `t_last + 1 ns`, ahead of the backlog
   (section 4.2; review M2).
6. A run accepts ingress when it has an ingress queue, not when it
   declares external accounts (section 3.5; review B3).
7. The registry limits open, closing and pending sessions per account
   before a logon reaches ingress (section 5.2; review B2).

## 10. The `diag/` side file

`diag/` is a directory in the run directory (CORE 10.1). Nothing in it
enters a hash, replay never opens it, and deleting it changes no result
**(contract)**. It is JSON lines, one object per line, each with a
`kind` field; `config.json` is one object. Each file has one writer.

| File | Writer | Lines |
|---|---|---|
| `driver.jsonl` | the driver, through one `DriverDiag` (`xynthex_driver::diag`) over the generic `xynthex-tape` writer `DiagFile`; the pacing component and the ingress hold clones of it, and wall values are passed in by the pacing component | `execution` (`execution_id`), first; `anchor` (`w0`, `t0`, `k`, at start and at each speed change); `admission` (`trace`, `operator` (whether the producer is the operator), `wall` (the reading of the drain), `t_now`, `t_head` (the time of the queue's next event, read once before the drain's first push, or `null` for an empty queue; XM8-BE1), `floor` (`t_last + 1 ns`, or the run start before the first pop), `t_adm`, `latency`, `depth` (the queue depth when the drain started)); `dispatch` (`trace`, `seq`, `wall`: one reading after the item is taped and applied); `lag` (`wall`, `current`, `max`, `late`; section 3.3); `warning` (`what: wall_overflow`, `t`, once per run); `hub_wait` (`wall`, `waited`: wall time spent waiting on the hub queue, XM4-09); `admission_aggregates` at the seal (`answered`, `fallbacks`, `deferred`: the pre-trade checks the M2 admission aggregates answered, those that took the full path, and those that took it right after a mark or index write, ADR 0018 section 4, XM6-15); `undispatched` at the seal (`trace`, `t_adm`, `item`: `open`, `command`, `close`, `speed_change` or `stop`); `unadmitted` at the seal (`trace`: pushed and never admitted, still queued at the end or left by a failed drain); `abort` when `serve` aborts unsealed (`wall`, `reason`: `tape`, `stop_grace`, `signal`, `listener`, `driver_panicked` or `run_files`, XM4-16; `diag/` then stays in `<run-dir>.diag-staging`) |
| `gateway.jsonl` | the hub and the edges, through one gateway writer thread (`xynthex_gateway::diag::spawn_writer`, XM4-09e) that owns the `GatewayWriter` (`xynthex_gateway::diag`) | `execution` (`execution_id`), first; `connection` (`connection`, `protocol`: `fix`, `sbe` (order entry over FIXP), `sbe_md` (SBE market data), `ws` or `rest`, `remote`, `opened`, and once closed `closed` and `end`: `Logout`, `Disconnect`, `HeartbeatTimeout`, `SlowConsumer`, `Operator` or `NoSession`, `authenticated`); `connection_refused` (`wall`, `count`: refusals over `max_connections`, at most one line per wall second); `logon` (`wall`, `connection`, `account`, the CompIDs as `sender_comp_id` and `target_comp_id` or `by: token` for a token logon, `result`: `Accepted` or the S1 name the client read; the types have no field for a password or a token); `transport` (`trace`, `msg_seq_num`, `sending_time`, `received` (the socket receive wall reading), `sbe_times`, at most four); `edge_reject` as counts, not one line per reject: per connection and reason (the S1 name the client got, section 12.1, or `Malformed` for the engine's session-level reject), at most one line per wall second with `wall`, `count` since the last line and one `sample_trace`, the rest written when the connection closes or the writer finishes; `suppressed` (`wall`, `count`: lines over the per-second cap); `slow_consumer` (`wall`, `connection`, `depth`, `dropped`); `undelivered` and `retention_drop` (`wall`, `account`, `count`); `edge_ended` (`wall`, `edge`, `error`: the edge's own error, bounded, when an edge ends before the seal and so stops the run, XM4-16); `edge_counts` (`wall`, `edge`, `accept_errors`, `adl_without_side` for FIX, `unscaled_reports` for SBE order entry (reports refused for an unknown `k_cash`, never sent with a made-up `cumCash`): written when `serve` stops the edge, XM4-16, XM4-13b) |
| `config.json` | `serve` at start (`write_config`, `xynthex_gateway::diag`) | `execution_id`, ingress capacity `C` and reserve `R`, in-flight limit `F`, hub and outbound capacities, listener addresses by protocol, stop grace, `report_retention`, `max_connections`, `operator_feed`; the type has no field for a credential |

The `trace` joins the three views of one item: the edge's transport
line, the driver's admission and dispatch lines, and through `seq` the
taped input. `ExecutionId` (CORE 7.1) is written to both files' first
line, so a `diag/` belongs to one execution.

Number format. Simulated times in nanoseconds (`t0`, `t`, `t_now`,
`floor`, `t_adm`) are written as JSON strings of digits, since they pass
2^53 and a JSON number would be rounded by common readers; counts, wall
readings and `k` (a decimal string) are as shown.

Client text and volume (review of !99, F1). What a client controls can
neither grow `diag/` or the writer without bound nor write free text:
every reason and result is an enum (the S1 names, the close reasons, the
protocols), and client text (CompIDs, `SendingTime`, the remote address)
is at most 64 bytes of printable ASCII, other bytes written as `?` and a
cut marked by a trailing `...`. The lines a client can cause before it is
authenticated (`edge_reject`, a refused `logon`, an unauthenticated
`connection`, `connection_refused`) share one cap of lines per wall
second across connections (default 100); the lines over it are counted
and written as one `suppressed` line. A connection's reject counts are
written and dropped when it closes, and at most 4096 (connection, reason)
pairs are counted at once.

Rules for the gateway writer thread (XM4-09). The channel from the hub and
the edges to the writer thread is bounded and written with a try send
that counts the lines it loses (a blocking send would let a slow disk
stall the hub, and through it the driver); no line is sent while the
registry lock is held; and `hub_wait` takes two wall readings from the
mode around the driver's blocking send to the hub. Built in XM4-09e: the
channel is `DiagSender` (`try_send`, `lost`; when its senders are
gone the thread writes the count as a final `lost` line, `wall` and
`count`, so the file says what never reached it), the thread is
`spawn_writer`, and the registry writes no line, so an edge reports after
the registry call returns. An authenticated session's `edge_reject` lines
are not under the shared unauthenticated cap; they are bounded already,
one per reason per wall second per session (review of !99, A).

Flushing. Lines are buffered and flushed at each lag sample (at most once
per wall second), at the seal and at an abort. The gateway writer flushes
when a line of a later wall second arrives, when its thread is idle and the
wall second has changed (`GatewayWriter::tick`, called about once a
second while no event arrives; review of !99, B), and when it finishes. A crash loses at most about a
second of lines, and a write that fails halfway leaves a truncated last
line: readers must tolerate one. `DriverDiag::abort`, `lost` and
`written` never wait on a writer blocked in a write (a hung disk): they
give up instead, so `serve`'s abort is never slower than its grace.
`serve` calls `abort` after everything else it must do, or from a thread
it does not wait on: once `abort` holds the writer's lock its own write
can block on a hung disk.

Volume. Admission, dispatch and transport lines are one per item that
enters ingress, so they grow with the rate of admitted items. The
in-flight limit `F` bounds concurrency, not rate; the core's rate limit
rejects excess commands only after they are taped, so it does not bound
these lines either. What bounds them is `max_connections`, `F` and the
wall time each item takes; edge rejects are counted, not logged one by
one. No rotation in X-M4.

Write failures. A failed `diag/` write never stops or changes the run:
the writer disables itself (a `diag/` directory that cannot be created
disables it from the start), every later line is counted as lost
(`DiagFile::lost`, `DriverDiag::lost`), the count is reported on
`serve`'s standard error and in the seal notice to the hub (XM4-16), and
the tape is unaffected **(contract)**.

Placement. `serve` writes `diag/` to a staging directory beside the run
directory while the run goes on, since the run writer creates the run
directory itself from the recorded inputs at the seal, and moves it in
after (XM4-16). The staging directory is `<run-dir>.diag-staging`, beside
the run directory: a run that crashes or is aborted before the seal
leaves its `diag/` there, with no run directory (an unsealed tape is not
replayable), so the lines that explain the end are found by that name. The writers take the `diag/` directory as a path, so a run
started otherwise may write `diag/` elsewhere and move it into the run
directory after the seal, as the tests do.

## 11. Invariants and the tests each slice carries

Each invariant is stated so a test can check it. "Scripted" means a
scripted `WallSource` and a scripted push order, with no socket.

| Id | Invariant |
|---|---|
| I1 | The key `(t, class, sub)` of consecutive taped inputs never decreases, and every ingress-origin input has `t >= watermark.t + 1 ns` at its admission |
| I2 | A paced run with no ingress gives the input and output hashes of the AFAP run with the same seed, for any scripted wall source, lagging or not |
| I3 | Within one run, the `t_adm` values of session items are non-decreasing in queue order, across drains and across speed changes (operator items are admitted at `t_last + 1 ns` and are outside I3) |
| I4 | The taped class 3 inputs of one session are in the order the edge pushed them; its `SessionClose` is its last taped input |
| I5 | The ingress item has no field carrying a wall time, a transport timestamp or an admission time, and no record or output carries a wall time, a transport timestamp, a `trace` or a credential |
| I6 | The sealed tape of a paced run with sessions replays under AFAP to the recorded output hash, with `diag/` deleted |
| I7 | An item refused by the ingress queue is never taped, and the driver never blocks on ingress |
| I8 | A `SessionOpen` changes no resting order and posts nothing to the ledger; accepted opens get `SessionId` 1, 2, 3... in seq order |
| I9 | After a `SessionClose` of a session with `cancel_on_disconnect`, the session has no resting order, and the L2 deltas of that input cover every touched level |
| I10 | The pacing map is continuous where it changes: `t_now` evaluated at the dispatch reading `w_d` with the old map and with the new map differ by at most 1 ns, also when the run lags and `k_new < k_old` |
| I11 | Under lag, no event is skipped and the dispatch order equals the AFAP order |
| I12 | Each accepted `SessionOpen` gets exactly one `SessionClose` push, from the edge or, for a dead pending open, from the registry; or none if the run ends first. A close pushed before the operator's stop may still not be taped: the stop is admitted at `t_last + 1 ns`, ahead of a close still queued (section 4.2), and `diag/driver.jsonl` lists that close as `unadmitted` (never drained) or `undispatched` (admitted, cut off) |
| I13 | With no ingress item (session or operator), or with a scripted admission order, adding market data subscribers, stalled or not, leaves the input and output hashes unchanged |
| I14 | The hub replica equals the core books at every seq |
| I15 | Two scripted runs that differ only in transport timestamps and socket timings give the same input hash, and their `diag/` differ |
| I16 | Replay refuses (typed error) a tape with an ingress-origin input whose manifest has `external_participants = false` |
| I17 | The release for feed `f` of the outputs of input `seq` at `t` is a class 4 event at `max(t + latency_f, previous release instant of f)` (the feed schedule of `feed.rs`), so the releases of one feed are dispatched in seq order |
| I18 | The registry never lets an account have more than `max_sessions` open, closing or pending sessions; a reconnect after a close is accepted by the core, never refused with `SessionLimit`, whatever `L`, `k` and the drain grouping |
| I19 | No public market data leaves the hub from the at-commit replica: every snapshot, delta, book query and mark sent to a connection equals the feed view at some released `seq` |
| I20 | At every run end (stop, `Fatal`, `Aborted`), every admitted item is either taped and applied (dispatched before the end) or untaped (never dispatched); an operator stop is dispatched before every event pending at a later key |

| Slice | Tests it must carry |
|---|---|
| XM4-05 (paced mode) | I2 on the R-M2 and R-FULL goldens with a scripted wall source at two `k` values, one lagging; the scripted wall duration of a non-lagging run is at least simulated duration divided by `k`; I10 on the pacing component alone: a scripted re-anchor at a wall reading later than the ideal instant, `k_new < k_old`, the map lagging; I11; `wait_until` returns `IngressArrived` when a push precedes `wall(t)`; `k` outside the range is refused; the lag sample exists in `diag/`; the harness `Paced` of `tests/goldens.rs` is removed |
| XM4-06 (ingress) | property test over random interleavings of producers and scripted `t_now`: I1, I3, I4, and the recorded tape replays AFAP to the recorded output hash; an item admitted below the peeked key is dispatched first; a drain pops at most the items present at its start; `t_last` taken from the watermark after a class 4 dispatch at a later `t` (the case that `last_t` would get wrong); `t_adm` before the first pop is at least the run start; operator items at `t_last + 1 ns` under lag and I20; the B1 counterexample of the !88 review as a fixture (speed change admitted, scripted wall advanced before its dispatch, `k_new < k_old`, the run lagging, session items before and after): I3 and I4 hold; I7 with a full queue and the reserve |
| XM4-07a (session lifecycle) | golden `xenc` vectors for `SessionOpen`, `SessionClose`, `SpeedChange` and their outputs; I5 on the record types; I8; open rejects (`UnknownAccount`, `NotExternal`, `SessionLimit`) are taped and assign no id; I9 on both backends; a close for an unknown session is a taped reject; the manifest records tier `External` and `external_participants`; I16; `resim` refuses the run |
| XM4-07b (commands) | `SessionNotOpen`, `SessionAccountMismatch`, `DuplicateClOrdId` taped; a `Cancel` by `OrderId` of an order of a closed session of the same account succeeds, of another account is a taped reject, and a `Replace` or `MassCancel` of it is refused; the same rate limit and collateral check as an agent's; the ledger reconciles after every input with the external account included |
| XM4-08 (`diag/`) | I6 and I15 (they need 06 and 07a as well as 05); `diag/` is never opened by `xynthex replay`; no password or token from the gateway configuration appears in any file of the run directory (CompIDs may); a failing `diag/` writer leaves the hashes unchanged. Built with operator items through live ingress and session records spliced into the taped inputs; the live-session versions of I6 and I15 (session items through ingress, external accounts declared in the manifest) are carried by XM4-07b. The I15 test here covers the driver's lines for operator items only: they are admitted at `t_last + 1 ns` whatever the wall, while a live session item legitimately takes a different `t_adm` under a different wall, so the design's I15 fixes the wall script and varies the transport times |
| XM4-09 (hub, and the driver side of D7) | I13 with a subscriber whose outbound queue is never drained; I14 as a differential test; I17 with a fixed and a drawn feed latency; I18 with `max_sessions = 1`, a close then an immediate reconnect and `L > 0`: the reconnect is refused at the edge until `SessionClosed`, then accepted by the core, and the core `SessionLimit` backstop is hit only in a direct core test; I19 at the hub API; a dead pending open yields one registry `SessionClose { Disconnect }` (I12); a slow session yields exactly one `SessionClose { SlowConsumer }`; the S7 large store test (a store larger than the outbound capacity, replay from 1, every report delivered across requests, no `SessionClose`); the two cross-session routing cases of section 12.1 S6 (a cancel by `OrderId` of another live session's order reports to the requester and the owner; outputs on a closed session's orders reach every live session of the account and the store, and are counted undelivered only with no live session); `Dispatched` pairs each open's `trace` with its output; traces are unique across edges; the account store's bound and gap answer; a full hub queue delays the driver and leaves the hashes unchanged; the dependency test of plan edge rule 1 |
| XM4-10, XM4-13b, XM4-15 (order entry edges) | one shared conformance suite for section 5.6, run against each edge: no push before authentication; the logon completes only on `SessionOpened`; exactly one `SessionClose` per accepted open on logout, disconnect, heartbeat or keepalive lapse, and slow consumer; one accepted application message is one ingress item; a malformed message pushes nothing; a re-establish of a previous run's session is refused; a logon over `max_sessions` is refused untaped |
| XM4-16 (`serve`) | an operator stop through ingress seals the tape with end reason `Stopped`, and the sealed run replays; a `serve` run with no external account records tier `External` and `external_participants = true` and replays (B3); the same configuration runs under AFAP; a speed change through REST is taped as `SpeedChange` and re-anchors; `SIGINT` stops a lagging run within the stop grace; listeners bind to loopback by default, connections over `max_connections` are refused, and the process opens no outbound connection |

## 12. FIX dialect (XM4-02)

Status: proposed (design slice XM4-02), revised after the joint review
of !92 and !90. Closes plan decision D2 and the `SendingTime` part of
D9. IronFix references are to the published 0.5.1 (tag `v0.5.1`) and
`docs/design/inventory/IronFix.md`.

Section 12.1 holds the rules every order entry edge shares. Section 13
(SBE and WS) cites it and does not restate it; a change to 12.1 is a
change to every dialect. Sections 12.2 to 12.10 are the FIX dialect.

### 12.1 Rules shared by every order entry edge (FIX, SBE FIXP, WS)

**S1. Reject reason names.** Every reason the core or the edge can give
has one stable name and one number. FIX carries the name in
`Text (58)`; SBE carries the number as a `uint16`; WS carries the name.
Numbers are append only. A protocol code (FIX `OrdRejReason`,
`CxlRejReason`) is derived from the name, never the reverse. The suffix
of `AdmissionOther` and `BookRefused` (the core's inner value) goes in
FIX `Text` after a colon, and in a sub-code or text field on SBE and WS.

| No. | Name | Source |
|---|---|---|
| 0 | `UnknownInstrument` | core `RejectReason::UnknownInstrument` and `CancelReject::UnknownInstrument` (a mass cancel naming an instrument the venue does not list, QA N27); edge (S2) |
| 1 | `NotActive` | core `RejectReason::NotActive`, `ReplaceReject::NotActive`, `LeafRefusal::NotActive` |
| 2 | `DuplicateClOrdId` | core |
| 3 | `QuantityOutOfRange` | core, new and replace; below `min_qty` a new order that closes the whole position is admitted (CORE 8.3.5) |
| 4 | `ZeroPrice` | core, new and replace |
| 5 | `ZeroQuantity` | core `ReplaceReject::ZeroQuantity` |
| 6 | `RateLimited` | core `AdmissionReject::RateLimited` |
| 7 | `InsufficientCollateral` | core `AdmissionReject::InsufficientCollateral` (a `Healthy` account short of collateral) |
| 8 | `AdmissionOther` | core `AdmissionReject::Other(s)`, suffix `s` |
| 9 | `NoOppositePrice` | core |
| 10 | `CollarOverflow` | core |
| 11 | `OrderIdExhausted` | core |
| 12 | `BookRefused` | core `RejectReason::Book(r)`, suffix the book's code `r` |
| 13 | `PriceBand` | core `LeafRefusal::PriceBand` (an option leaf's band), and since ADR 0027 `RejectReason::PriceBand` and `ReplaceReject::PriceBand`: an order priced beyond 5 % of the instrument's last mark (for an option 5 % of the index from its mark, or 10 % of the mark if that is more, QA N32) on its aggressive side (a buy above, a sell below), or a market order, IOC or FOK that cannot trade inside that band; nothing traded |
| 14 | `LeafRefused` | core `LeafRefusal::Other` |
| 15 | `UnknownOrder` | core `CancelReject` and `ReplaceReject::UnknownOrder` |
| 16 | `NotOwner` | core `CancelReject` and `ReplaceReject::NotOwner` (another owner, or another account for a cancel by `OrderId`) |
| 17 | `SessionNotOpen` | core (section 5.4) |
| 18 | `SessionAccountMismatch` | core (section 5.4); edge, when a dialect's own account field disagrees with the session's |
| 19 | `IngressFull` | edge (section 8.1) |
| 20 | `SessionLimit` | edge (section 5.2) or core backstop |
| 21 | `InvalidClOrdId` | edge (S3) |
| 22 | `InvalidPrice` | edge (S4) |
| 23 | `InvalidQuantity` | edge (S4) |
| 24 | `UnknownOrderRef` | edge (S5) |
| 25 | `Unsupported` | edge |
| 26 | `RunEnded` | edge (section 4.3) |
| 27 | `NotLoggedOn` | edge (section 5.2 step 7) |
| 28 | `NotAuthorized` | edge (section 7.2) |
| 29 | `UnknownAccount` | core `SessionOpenRejected` (section 5.2) |
| 30 | `NotExternal` | core `SessionOpenRejected` (section 5.2) |
| 31 | `ReduceOnly` | core `AdmissionReject::ReduceOnly`: an order that is not risk reducing from an account in `ReduceOnly` or `Default` (XM6-20) |
| 32 | `PostOnlyWouldCross` | core `RejectReason::PostOnlyWouldCross` (a new post-only order that would trade on entry) and `ReplaceReject::PostOnlyWouldCross` (a replace of one to a price that would trade); issue #20 |
| 33 | `ReduceOnlyWouldIncrease` | core `RejectReason::ReduceOnlyWouldIncrease` (a new reduce-only order whose side does not reduce the position, or whose quantity with the account's other reduce-only orders on that side exceeds it) and `ReplaceReject::ReduceOnlyWouldIncrease` (a replace growing one past it); issue #21. Distinct from 31, which is the account's state |
| 34 | `UnknownPosition` | edge: REST `GET /api/v1/positions/{positionId}` names no open position of the account (issue #38, ADR 0024) |
| 35 | `PositionSide` | core `RejectReason::PositionSide`: an order with no `positionSide` on a derivative of an account in hedge mode, or with one in one way mode or on the spot book (ADR 0028). FIX and SBE give it to an order that named a leg; one that named none keeps 25 `Unsupported` there, as before they could name one |
| 36 | `InvalidDisplayQty` | core `RejectReason::DisplayQuantity` and `ReplaceReject::DisplayQuantity`, and the edge for a 0: the display quantity of an iceberg order is not one it can have (ADR 0031) |

**`ReduceOnly` (XM6-06, X-M6 plan D13; applied by XM6-20).** Before
XM6-20 the gate gave `InsufficientCollateral` for a risk-increasing
order of an account that is not `Healthy`, at three sites of
`crates/xynthex-core/src/risk.rs`: the cash-funded buy (line 343),
`PreTrade::ReduceOnly` of the linear rule (line 470, which the ledger
returns for both `ReduceOnly` and `Default`, `ledger/collateral.rs`)
and the state test of `xynthex-scenario-pm/1` (line 585); and at the
two matching sites of the XM6-15 fast path in
`crates/xynthex-core/src/m2_aggregates.rs` (lines 686 and 739). A
client could not tell "add collateral" from "only reduce". XM6-20
applied:

- **Core.** A new variant `AdmissionReject::ReduceOnly`, given at those
  five sites and nowhere else: an order that is not risk-reducing from
  an account in `ReduceOnly` or `Default` (ECON 11.1). A `Healthy`
  account short of collateral keeps `InsufficientCollateral`.
- **`xenc`.** Admission tag 3 in `crates/xynthex-scenarios/src/stable.rs`
  (tags 0 `RateLimited`, 1 `InsufficientCollateral`, 2 `Other` stay).
- **S1.** Name `ReduceOnly`, number 31 (numbers are append only).
- **FIX.** New order: `Text (58)` `ReduceOnly`, `OrdRejReason (103)`
  `99` ("otherwise 99", 12.6). A client that reads only tag 103 sees 3
  become 99 for these refusals; the `Text` name is authoritative. Replace:
  `OrderCancelReject` (`9`) with `CxlRejReason (102)` `99` and `Text`
  `ReduceOnly`. No FIX fixture holds this reject, so none moves.
- **SBE.** `reason` 31, no sub-code, on the reject and on
  `ReplaceRejected`.
- **WS.** `name` `ReduceOnly`, no `subCode` or `text`, on the reject and
  on the replace reject; the frontend's S1 names
  (`frontend/src/wire/orders.ts`) and vectors
  (`frontend/test/vectors/ws-orders.json`) gain it.
- **Goldens.** Outcome (XM6-20, !199): no golden and no fixture
  moved; none holds such a refusal. Statically, a tape moves only by this tag: the `xenc`
  admission tag of these refusals changes from 1 to 3 and nothing else
  in the output does. The list of goldens and fixtures that move, with
  old and new hashes, belongs to XM6-20 (coordinator decision). The
  registry entries that hold such a refusal are recorded again by the
  follow-up MR of D13 (`scripts/registry-record.sh`), which replaces
  `gate.txt` and retires the old entries; they stay valid until then.

A `ReplaceReject::Book(inner)` takes the name of its inner
`RejectReason`. Every edge source is untaped. A new core reason gets the
next number in the same MR; the shared conformance suite (section 11)
checks that every core reason variant has a name.

**S2. Instrument identification.** An instrument is named by its
`InstrumentId` (decimal on FIX and WS, an integer on SBE) or by its
canonical symbol (ECON 3.1: spot `XYZ-USDC`, future `XYZ-YYYYMMDD`,
perpetual `XYZ-PERP`, option `XYZ-YYYYMMDD-STRIKE-C` or `-P`), or both.
On every dialect, an instrument that is not in the released view of the
account's feed (section 6.2; 7.1 `feed`) is `UnknownInstrument` at the
edge, untaped, by id or by symbol, and two names that disagree are the
same. So every dialect tapes the same intents, and no dialect trades an
instrument its account's feed does not carry. Outbound messages carry
both names. `InstrumentId`s are never reused (CORE 7.1).

**S3. `ClOrdId`.** The client's order id is a decimal integer in
`1..=18446744073709551615`, no sign, no leading zero, at most 20 digits
(an unsigned 64 bit integer on SBE); it is the core's `ClOrdId` (`u64`,
CORE 7.1) unchanged, so the tape holds what the client sent and a
duplicate is a taped `DuplicateClOrdId`. Anything else is
`InvalidClOrdId` at the edge. Rejected alternative: an edge map from a
free string to a counter (edge state between the client's id and the
record, duplicates decided at the edge, recovery broken across
sessions). Orders of `Owner::Liquidation` carry the venue's own counter
(`venue.rs`), which can equal a session's `ClOrdId`; every dialect marks
them by owner session 0 (S6), and FIX also renders their `ClOrdID` as
`L<n>`, which is not a valid client id, so they never collide.

**S4. Prices and quantities.** A quantity is an integer number of lots
on every edge. A price is, on FIX, a decimal that must be an exact
multiple of the tick, converted to ticks exactly; on SBE and WS, an
integer count of ticks (plan edge rule 5; ADR 0015 decision 5; section
13.3). `Ticks` is a `u128` and `Decimal` has 96 bits, so the FIX
conversions `ticks * tick` and back are computed in the wide integers of
`xynthex_types::wide`, never through `f64`. A price or quantity that is
malformed, out of range or not representable is `InvalidPrice` or
`InvalidQuantity` at the edge, untaped.

**S5. Order references.** The core's `Cancel` and `Replace` name an
order by `OrderId` (`CancelOrder`, `ReplaceOrder` on `main`). The edge
resolves a reference before it pushes:

- an `OrderId` given by the client is used as is (the core decides
  `UnknownOrder` or `NotOwner`, taped); this is the only way to reach an
  order of another session of the account (section 5.4);
- an original `ClOrdId` is resolved through the session's own map from
  `ClOrdId` to `OrderId`, built from its `Accepted` outputs. A `ClOrdId`
  the map does not hold is `UnknownOrderRef` at the edge, untaped.

Two consequences for a client that names an order by `ClOrdId`:

- **Before `Accepted`.** On every edge, a cancel or replace sent after the
  order but before its `Accepted` has reached the edge finds no entry: it is
  `UnknownOrderRef` and the order stays live. Wait for the `Accepted`, or
  name the order by the `OrderId` it carries.
- **After the order ended.** FIX and SBE drop the name at the terminal
  report, so a later cancel is `UnknownOrderRef`. WS and REST keep it, so the
  cancel reaches the core and is its taped `UnknownOrder`. Both mean that
  there is no such live order.

CORE 5.2 still says `order` may be a `ClOrdId`; the core's command types
take an `OrderId`, and this rule keeps the core as it is.

**S6. Report routing** (section 6.3, completed here). The hub keeps an
**order table** from committed outputs, for the orders of **external
accounts only**: per `OrderId`, the owner, the account, the instrument,
the side, the `ClOrdId`, the cumulative quantity and cash, the leaves
and the status. A terminal order is evicted when its last record leaves
the account store (S7), so the table is bounded by the stores. It is
used to route outputs and to fill the as-of fields of new records (S7);
rendering never reads it. Each output goes to:

1. the requesting session, for the response to its command (ack,
   reject, replace, cancel report, cancel reject), even when the order
   belongs to another session of the account;
2. the owner session, if live, for every output on its orders, the
   unsolicited cancel that another session's cancel by `OrderId` causes
   included;
3. every live session of the account, for outputs on orders whose owner
   session is closed, on orders of `Owner::Liquidation` on the account,
   for `AdlClose` and for the liquidation records of the account;
4. the account's store (S7) in every case.

**Whose account (review of !106, H1).** The account of a response is the
sender's: a `CancelRejected` or `ReplaceRejected` of a command that names
another account's order is the requester's, routed and stored on the
requester's side with no order fields; the order's row is used only when
its account is the sender's. **A closing session is not live (!106, M2,
coordinator decision on item 3).** Once a session's close is taken (a
logout, a disconnect, the edge's `SlowConsumer` close), it leaves the live
set at once: its later outputs, the cancel on disconnect `Done`s
included, go to every other live session of the account. It still hears
its own `SessionClosed`, and nothing else: no other path tells a session
its close, and the FIX edge answers a Logout from it while the WS edge
sends its close frame. **A client Logout (coordinator decision).** The
property: an order the edge read before a client Logout is admitted, and
its outputs recorded, before the session's close is taken; no command read
after the Logout is admitted. The mechanism is per edge. WS and SBE: wait
until the session's in-flight count is zero (`GatewaySession::in_flight`,
which counts a command until its response is routed to the session, 8.1),
or a bounded deadline, before taking the close. FIX: the IronFix 0.5.2
drain before `wait_closed` gives it, and the edge adds no wait of its own
(12.3); its report may be written after the Logout reply and is then
recovered from the store. Every edge takes a drop or a `SlowConsumer` close
at once. A close taken and never taped (behind the stop) leaves the
session in the closing set until the run ends, when it is cleared. **Liquidation orders**,
the spot sale before the plan (in no record of it, QA P35) and the plan's,
each end in an `Accepted` or a `Rejected` (!106, M1): the hub takes the side
and the quantity from the `Accepted` itself, and a `Rejected` one is stored
and routed to the account. A session order accepted with
no `New` request to read its side and quantity from gets no order fields,
and is counted (L4).

The account of a liquidation order's outputs: `Accepted`, `Rejected` and
`Done` carry no account, so the hub reads it from the 2.9 input's
outputs, which open with `LiquidationRecord::Started` (its view names
the account), then `Plan { account }` when there is a plan, and close with
`Ended { account }` (`venue.rs`), and from `Fill.account`. Liquidation `Started`
and `Ended { outcome }` are exposed to the account in X-M4: each dialect
has a message for them (FIX: `U3`, section 12.8). Owner session 0 means
**the venue** on every dialect (`SessionId`s start at 1): an order of
`Owner::Liquidation`, or an `AdlClose`, which has no order. A reject on
an unknown order carries the requesting session, never 0.

**S7. The account store and report recovery.**

- **Account view connections (13.8.4; XM4-09d).** A connection with no
  session reads its account's store (`Registry::store`) and hears every
  record appended to it in commit order (`HubRequest::AccountRecords`).
  Both need an `AccountProof`, which only an authentication builds
  (`Authenticated::view_proof`), so a connection reads only the account it
  proved. At most 16 such connections per account; one for an account
  with no store, or after the seal, is closed at once; the seal closes
  them all. `HubRequest::Unsubscribe` ends a feed, held view or record
  subscription at once. **The account snapshot (XM4-09e).** The store is
  bounded, so a connection cannot rebuild the account from it after
  eviction: the hub keeps the account's state on its thread from the
  committed records (open orders with owner session, price, open and
  filled lots; positions; the last liquidation status with its input
  `seq` and `t`; the last released collateral view, I29, none with no
  feed). `HubRequest::AccountSnapshot { proof, queue, views, reply }`
  answers that state as of the store's latest record (`acct_seq`, with the
  input `seq` and `t` of that record) and registers `queue` for every
  later record and `views` for every later released view in the same
  step, so nothing is lost or doubled between the snapshot and the
  updates. Edge neutral: WS, FIX and SBE ask it alike. Refused, with both
  queues closed, for an account with no store (`NotExternal`), beyond the
  cap (`SessionLimit`), or after the seal (`RunEnded`). For an account with
  no declared feed the snapshot is answered with no collateral and its
  views queue is closed at once: no feed, no views (review of !110). The registry's `accounts_of` map keeps the
  account of every session of the run, closed ones included, so routing
  can name the account of a late output; it grows by one entry per
  session, bounded by the sessions a run opens.

- **Owner.** The store belongs to the hub (`xynthex-gateway`), which
  appends to it from `Committed` messages. Connection tasks only read it,
  each through its own replay cursor.
- **Record.** Per account, records
  `{ acct_seq, seq, index, t, output, owner_session, requesting_session,
  request_ref, as_of, position_side }`, self-contained:
  - `index` is the output's index within input `seq`, so every report
    has its `ExecId = (seq, index)`, not only fills;
  - `request_ref` is the dialect's opaque reference of the request that
    produced the output (FIX: the request's `ClOrdID (11)` and
    `OrigClOrdID (41)`; SBE: its own reference) and, for a `New`, the
    instrument and side the request named; the edge hands it to the hub
    with the item's `trace`;
  - `as_of` is the order's state **just after this output**, copied from
    the order table when the record is appended: cumulative quantity and
    cash, leaves, status, owner session, instrument, side and `ClOrdId`;
    `position_side`, for an `AdlClose`, is the side of the position
    before the close (the hub's position fold), which the output does
    not carry.

  `owner_session` is 0 for the venue (an `Owner::Liquidation` order, an
  `AdlClose`); for a reject on an unknown order it is the requesting
  session, with no order fields.
- **Membership.** `Accepted`, `Rejected`, `Replaced`, `ReplaceRejected`,
  `CancelRejected`, `Fill`, `Done`, `AdlClose`, `SessionOpened`,
  `SessionClosed`, the liquidation `Started` and `Ended` of the
  account, a position mode change, and an `Expiry` with a settlement row of the account, stored
  once per settled account with that account's rows only (XM4-09d), so
  folding records gives the account's lots. Each gets the next `acct_seq`. A dialect skips the positions
  it has no message for, so `acct_seq` is not contiguous on the wire.
  Edge rejects are not committed outputs: they are not in the store and
  carry no `acct_seq`.
- **Rendering** is a pure function of the record: a report, live or
  replayed, shows the values as of its output, never today's values and
  never per-connection state, so a replay after a reconnect, or on
  another dialect, renders the same facts. A response (S6 item 1) is
  replayed in its response form, with `request_ref`, to any session of
  the account that asks, not only to the requester, so the request's own
  id is never lost.
- **Request.** A recovery request names a position `p`. One answer holds
  at most 1,000 reports: the stored records from `p` on, in order, each
  flagged as a replay with its `acct_seq`, then an end marker carrying
  `through` (the last position sent) and `latest` (the store's latest
  position). If `p` is older than the oldest kept, a gap marker with the
  oldest kept position comes first. The client continues with a new
  request from `through + 1`.
- **Back pressure.** The outbound queue holds live reports only. The
  connection task, the queue's only reader, writes replay reports to the
  socket itself, from its own cursor in the store, and only while the
  live queue is below half its capacity; otherwise it writes live
  reports and waits. The live headroom is therefore unchanged by a
  replay: a replay never triggers the slow consumer policy and never
  causes a `SessionClose`, so recovery cannot change the tape
  **(contract)**. A replay can be delayed while live traffic keeps the
  queue above half; only its reports and its end marker are delayed,
  nothing else. A request pushes nothing to ingress (section 5.6).
- **Test** (XM4-09 and each dialect): a store larger than the outbound
  capacity, a replay from 1, every report delivered across requests, no
  `SessionClose`.

### 12.2 Version, transport and message set (D2 (a))

FIX 4.4 over TCP. Xynthex runs its own accept loop and hands each
accepted socket to the IronFix `AcceptorRegistry` with `serve_stream`:
the loop enforces `max_connections` (section 7.2), which no upstream
acceptor does. No `MessageStore` is attached (section 12.3).

**Dictionary.** `Dictionary::fix44()` is cloned and extended with
`Dictionary::add_field` and `add_message`; the value set of tag 35 is
extended with `U1`, `U2`, `U3`. Inbound validation runs under the
engine's `ValidationPolicy::Reject` (IronFix.md reuse item 5): a
malformed message gets a session `Reject (3)` from the engine and never
reaches the gateway application. The extended dictionary is published
for clients as a QuickFIX XML file in the repository
(`crates/xynthex-fix/dict/xynthex-fix44.xml`, XM4-11) and is the one the
gate client loads.

| Message | Extension |
|---|---|
| `A` Logon | `CancelOnDisconnect (20001)` optional; on the Logon response, `CashDecimals (20017)` and `XyzQuantum (20018)` required |
| `8` ExecutionReport | `OwnerSession (20006)` required; `AccountSeq (20002)` on every stored report, optional in the dictionary because an edge reject (12.6) is not in the store and carries none; `AccountReportReqID (20003)` on a replay; `AdlLots (20010)`, `AdlPosition (20011)`, `AdlCash (20012)`, `AdlAtMark (20013)` (`Y`/`N`) on an ADL report; on a trigger's report (XM8-15b) `TriggerSource (20019)` and `TriggerDirection (20020)`, `OcoGroup (20021)` when grouped (issue #23), and `ExecType (150) = L` (triggered or activated by system, a value FIX added after 4.4) on its fire |
| `D` NewOrderSingle | `PositionEffect (77)` is FIX 4.4's own, as on `8` and `G` (ADR 0028), so the dictionary does not change for it; `TriggerSource (20019)` and `OcoGroup (20021)` (issue #23) optional on a trigger (12.4) |
| `9` OrderCancelReject | `AccountSeq (20002)`, `OwnerSession (20006)` required; `AccountReportReqID (20003)` on a replay |
| `r` OrderMassCancelReport | as `9` (issue #22) |
| `y` SecurityList | `MinPriceIncrement (969)` (a FIX 5.0 tag, not in the 4.4 dictionary), `LotSize (20014)`, `MaxTradeVol (20016)` in the related symbol group |
| `U1` AccountReportRequest (new) | `AccountReportReqID (20003)`, `FromAccountSeq (20004)`, both required |
| `U2` AccountReportStatus (new) | `AccountReportReqID (20003)`, `AccountReportStatusType (20005)`, `AccountSeq (20002)`, `LatestAccountSeq (20007)` |
| `U3` LiquidationReport (new) | `AccountSeq (20002)`, `LiquidationStatus (20008)` `0` started / `1` ended, `LiquidationOutcome (20009)` at the end of a pass, `TransactTime (60)` |

| Direction | MsgType | Message | Use |
|---|---|---|---|
| in | `D`, `F`, `G` | NewOrderSingle, OrderCancelRequest, OrderCancelReplaceRequest | orders (12.4) |
| in | `q` | OrderMassCancelRequest | mass cancel (12.4, issue #22) |
| in | `x` | SecurityListRequest | definitions (12.5) |
| in | `U1` | AccountReportRequest | recovery (12.8) |
| out | `8`, `9` | ExecutionReport, OrderCancelReject | reports (12.6) |
| out | `r` | OrderMassCancelReport | the answer to a `q` (12.6) |
| out | `j` | BusinessMessageReject | unsupported or unmappable message |
| out | `y`, `f` | SecurityList, SecurityStatus | definitions and status |
| out | `U2`, `U3` | AccountReportStatus, LiquidationReport | recovery markers, liquidation |
| both | `A`, `0` to `5` | session messages | the engine |

Not offered: `H`, `AF`, market data `V` to `Y` (vision 4.4 puts market
data on SBE and WS), `AB`, `AC`. Why FIX 4.4 (D2 (a), as recommended):
IronFix embeds its dictionary, its acceptor example is 4.4, and the
registry routes by CompIDs only, one version per listener (IronFix.md
gap 8); FIX 5.0 SP2 adds `ApplVerID` handling for nothing we need, and
FIX market data would be a third market data path to keep equal to the
feed views (I19).

### 12.3 Logon, sessions and close

| Rule | FIX 4.4 |
|---|---|
| identity | each account has a list of CompIDs in the gateway configuration (section 7.2), at least as long as its interactive sessions (`max_sessions`, less the REST slot of 13.8.5): the engine refuses a second concurrent Logon on one CompID pair, so concurrent sessions of one account use distinct CompIDs. `TargetCompID (56)` is `XYNTHEX`. `SessionLookup` maps the pair to the account |
| authentication | `Username (553)` is the account id in decimal and `Password (554)` the account's order entry secret (section 7.2), checked in `from_admin` in constant time, or its signed token (ADR 0019). Failure: `Err` with `NotAuthorized`, nothing pushed. Then the `SenderCompID` must be the authenticated account's: a declared CompID of that account, or (signed tokens only) `ACC<account>` or `ACC<account>-<n>` with `n` from 2 to its interactive sessions (13.8.5); otherwise `Err` with `NotAuthorized:SenderCompID must be <expected>`, nothing pushed (issue #28, ADR 0020) |
| cash scale | the Logon response carries the run's cash decimals in `CashDecimals (20017)` (an amount in quanta is a count of `10^-CashDecimals` USDC, ECON 2.1) and the XYZ base quantum in `XyzQuantum (20018)` (the spot lot, a published decimal), once per session, written by `to_admin` on the Logon ack (the engine's hook for outbound admin messages), since `AdlCash (20012)` and the other quanta tags need them (13.4, as SBE `SessionInfo` and the WS `welcome` carry them) |
| `SessionOpen` | after authentication and the registry's session count (section 5.2 step 2), still inside `from_admin`: push `SessionOpen` and await its pairing (section 5.2 step 6). IronFix 0.5.1 awaits `from_admin` before the Logon ack (`acceptor.rs:1488`, ack at 1914), so the ack goes out only after `SessionOpened`. On `SessionOpenRejected` or a refusal: `Err` with the S1 name |
| open wait | `open_wait` (default 10 wall seconds) is the only bound on `from_admin`: the engine's `logon_timeout` covers only the wait for the Logon frame. On expiry `Err(RunEnded)` if the run has ended, else `Err(SessionLimit)`; a later `SessionOpened` takes the dead pending open path (section 5.2 step 8) |
| what a refused client sees | with no store attached, a `from_admin` `Err` is answered by a `Logout (5)` whose `Text (58)` is the S1 name, then the disconnect (with a store attached IronFix disconnects silently, `SilentStoreAttached`, so the reason would never reach the client: one reason for the no store choice below) |
| sequence numbers | no `MessageStore`: every connection starts at 1/1, and a `ResendRequest` is answered by one gap fill. The engine does not require `141`, and it checks `141` against `MsgSeqNum`, `HeartBtInt` and `789` only **after** `from_admin` accepted (`acceptor.rs:1559-1574`), which would tape a `SessionOpen` and then a `SessionClose`. So `from_admin` itself refuses, **before any push**, a Logon without `ResetSeqNumFlag (141) = Y`, with `MsgSeqNum (34)` other than 1, or with `HeartBtInt (108)` outside the engine's bounds, with the S1 reason `Unsupported`. Without that check a Logon above 1 would be answered by a `ResendRequest`, and the orders the client resent would land in a new `SessionId` with an empty `ClOrdId` space. That is consistent with section 5.6 (no resume across a restart, a reconnect is a new session); missed reports are recovered with `U1` (12.8) |
| cancel on disconnect | the account default, unless the Logon carries `CancelOnDisconnect (20001)` `Y` or `N` |
| heartbeat | `HeartBtInt (108)` from the client, bounded by the engine |

**A burst (QA P42).** The engine hands application messages to
`from_app` through a queue of 1,024 and closes the session when it is
full, with no `Logout` and none of the answers. The edge therefore stops
reading the socket while 512 messages of the session wait for their
answer, and reads again at 256 (`pace.rs`). This is not the blocking that
D5 (b) refuses (8.1): the pause lasts only while `from_app` answers what
it already has, never for room in the ingress queue, so each message still
gets its answer, `IngressFull` or `RateLimited` when it is over a limit.
A client that writes a burst should read while it writes.

**Close, keyed by connection (review H2).** IronFix reports some events
with the `SessionId` of a live session that the event did not come
from: a second concurrent Logon on a live CompID pair is refused before
`from_admin` (`acceptor.rs:1446-1455`) and then reported as
`on_session_closed(session_id, LogonFailed)` for the live session. So
the gateway never pushes a close from `on_session_closed`; it keeps it
for `diag/` only. The real API at v0.5.1: the connection task's
`AcceptorRegistry::serve_stream` returns `Result<Connection,
EngineError>` when the **handshake** ends; an established session ends
at `Connection::wait_closed()`, after which `Connection::close_reason()`
gives an `Option<CloseReason>` (`connection.rs:476-494`).

**How the task knows its own open was accepted.** The engine awaits
`from_admin` inline in the task that called `serve_stream` (`registry.rs`
`serve_logon`), and the admission slot (`acceptor.rs:1446`) lets at most
one connection per CompID pair be inside `from_admin`. The gateway uses
the first: before `serve_stream` it sets a task-local **connection
context**, and `from_admin` records the `SessionId` of the accepted open
in it. Only the task that owns the context reads it. The engine also
calls `from_admin` for admin messages inside an established session,
from its spawned reactor task (`reactor.rs:4603`), where the task-local
context is not set; the implementation therefore reads the context
with `try_with` and acts only on a Logon.

Each task then pushes at most one `SessionClose`:

- `serve_stream` returned `Err(EngineError)`: a close, reason
  `Disconnect`, only if the context holds an accepted open (the ack
  write or a check after `from_admin` failed); otherwise nothing;
- it returned `Ok(connection)`: after `wait_closed()`, one close with
  the reason mapped from `close_reason()`:

| `close_reason()` | `CloseReason` of the record |
|---|---|
| `PeerLogout`, `LocalLogout` | `Logout` |
| `HeartbeatTimeout` | `HeartbeatTimeout` |
| a slow consumer close (section 8.3) | `SlowConsumer` |
| an operator close (section 6.4) | `Operator` |
| `None` (the reactor task panicked) | `Disconnect` |
| every other variant (`LogonFailed`, `ConnectFailed`, `Tls` if ever reported after establishment, `TransportClosed`, `TransportError`, `WriteTimeout`, `LogoutTimeout`, `LogoutUnwritten`, `FramingError`, `GarbledFrameLimit`, `SequenceTooLow`, `MessageTooLarge`, `MsgSeqNumMissing`, `IdentityMismatch`, `SendingTime`, `StoreFailure`, `SequenceExhausted`, `ApplicationQueueFull`, `DispatcherStopped`, `Internal`) and any variant added later (`CloseReason` is `#[non_exhaustive]`) | `Disconnect` |

A connection with no accepted open pushes nothing, whatever it claimed.
Run end: on `Sealed` each live session gets `RunEnded` rejects for its
undispatched items (section 4.3), then `Logout` with `Text` `RunEnded`.

**A client Logout after orders (team lead, 2026-11-12).** A command the
client sent before its `Logout (5)` is taken before the close, and nothing
of the session is admitted after the Logout. On IronFix 0.5.2 this holds
without an edge wait: `Connection::wait_closed()` returns only after every
application message the engine read has been through `from_app` (its
dispatcher drain, bounded by the engine at 5 s), the connection task pushes
the close only after `wait_closed()`, and ingress keeps the session's order,
so the close is dispatched after those commands. The engine reads no
application message after the Logout. An edge wait in `from_admin` would add
nothing: it runs on the reactor, which writes nothing meanwhile. What 0.5.2
does not give: an execution report of those commands queued with
`Connection::send` may not be written before the engine's Logout reply. It
is in the account's store, and the client recovers it after its next Logon
(12.8). A slow consumer or a dropped connection closes at once. Fixture:
fix_logout_after_order (a `D` and the `Logout` written together, `from_app`
slowed: the `D` is taped and its `Accepted` stored; a `D` after the Logout
is not taped). The ordering (the `8` before the Logout reply) waits on an
upstream hold of the Logout reply (plan, XM4-11b). The edge rests on that
`wait_closed` contract (IronFix `connection.rs`, `APP_DRAIN_TIMEOUT` in
`reactor.rs`): an IronFix version bump rechecks it, and
fix_logout_after_order is the test that catches a change.

**Order of what a session reads (review of !108).** An edge reject is
written by the connection task as soon as `from_app` decides it, while a
report comes through the hub after the core: an edge reject of a later `D`
may therefore reach the client before the `8` of an earlier `D`. Each
message carries its own `ClOrdID (11)`; the client matches by it, not by
order.

**`Side (54)` on an edge reject `8` (review of !108).** FIX 4.4 requires
`Side` on every `8`. The `8` that rejects a `D` echoes the `D`'s `Side`
when it is a value FIX 4.4 defines (`1` to `9`, `A` to `G`); a `D` with no
`Side`, or with an undefined one, is answered with `54=7` (Undisclosed), a
defined value that names no side.

### 12.4 Inbound order messages

Common to `D`, `F`, `G`: the instrument by S2 (`SecurityID (48)` with
`SecurityIDSource (22) = 8` for the `InstrumentId`, `Symbol (55)` for the
symbol); `ClOrdID (11)` by S3; `TransactTime (60)`, required by FIX 4.4,
is ignored and logged to `diag/`; `Account (1)`, if present, must be the
account id, else `SessionAccountMismatch` at the edge.

`D` to a core `New`, with the kinds the core has on `main` (review M1):

| FIX | Core |
|---|---|
| `Side (54)` `1`, `2` | `Buy`, `Sell`; other values `Unsupported` |
| `OrderQty (38)` | lots (S4) |
| `OrdType (40)` `2` Limit, `Price (44)` | `OrderKind::Limit` at the price in ticks, with the time in force below |
| `OrdType (40)` `1` Market, no `Price` | `OrderKind::Market` (the core applies the instrument's collar); a `TimeInForce` `1`, `3` or `4` is taken and ignored (a market IOC is common FIX), any other `Unsupported` |
| `TimeInForce (59)` `1` GTC (default), `3` IOC, `4` FOK | the core's `Tif` |
| `ExecInst (18)` `6` (participate, do not initiate) | `OrderFlags::post_only` (issue #20): the order rests or is rejected `PostOnlyWouldCross`, `OrdRejReason (103)` `99` |
| `ExecInst (18)` `E` (do not increase) | `OrderFlags::reduce_only` (issue #21): rejected `ReduceOnlyWouldIncrease` (`103` `99`) unless it only reduces the position; a resting one is cancelled with `Text` `ReduceOnly` when the position no longer covers it. `6` and `E` may be sent together (space separated); `G` (all or none) is `Unsupported` and other `ExecInst` values are ignored |
| `PositionEffect (77)` `O` (open), `C` (close) | the leg of a hedged account's derivative, with `Side` (ADR 0028): `1` `O` and `2` `C` the long one, `2` `O` and `1` `C` the short one. `R` and `F` are `Unsupported` at the edge; a value outside the dictionary never gets there: the session answers `Reject (35=3)` with `371` `77` and `373` `5` (`6` when it is empty). Without it there is no leg. The core refuses one missing on a derivative in hedge mode (`103` `11`, `Text` `Unsupported`) and one present in one way mode or on spot (`103` `99`, `Text` `PositionSide`). A `C` larger than the leg is `ReduceOnlyWouldIncrease` with no `ExecInst` |
| `MaxFloor (111)` | `OrderFlags::display` (ADR 0031): the lots an iceberg order shows at a time. 0 or not a whole number of lots is `InvalidDisplayQty` at the edge, as is one the core refuses (`103` `99`). On a `G` it may restate the order's; another value is `Unsupported`. On a trigger `Unsupported`. The order's `8` carry it |
| owner, account | `Owner::Session(id)`, the session's account (section 4.1) |

`Unsupported` at the edge, untaped, until the core has them: a client collar, `TimeInForce` `6` GTD,
`0` Day (CORE 3.2), any other `OrdType`.

A `D` (an order or a trigger) or a `G` with a field that would change
when, how much or at what price it trades is `Unsupported` at the edge
too, as the venue does not apply it (QA P26): `MinQty (110)`,
`ExpireTime (126)`, `CashOrderQty (152)`, `EffectiveTime (168)`,
`MaxShow (210)`, `PegOffsetValue (211)`, `DiscretionInst (388)`,
`DiscretionOffsetValue (389)`, `ExpireDate (432)`, `OrderPercent (516)`,
`TargetStrategy (847)`, `ParticipationRate (849)`, a `PriceType (423)`
other than `2`, a `QtyType (854)` other than `0` or `1`, and a
`Currency (15)` other than `USDC`. An `ExecInst (18)` `6` or `E` on a
`G` may restate a flag of the order; one the order does not have is
`Unsupported`, since a replace keeps the order's flags. A value the FIX
dictionary does not have for its field, such as `854=2`, is a session
`Reject (3)` before any of this. Every other
field of the message that this section does not name (for example
`HandlInst (21)`, `Text (58)`, `SettlType (63)`, the parties, or the
`SecurityType (167)` and strike that repeat the instrument) is ignored:
the instrument is the one S2 names.

**Triggers (XM8-15b).** A `D` with `OrdType (40)` `3` (stop), `4` (stop
limit) or `J` (take profit, market if touched) is a trigger
(core-sequencer 8.3.5), not an order:

| FIX | Trigger |
|---|---|
| `StopPx (99)` | the level, in ticks (S4; required, off tick `InvalidPrice`) |
| `OrdType` and `Side` | the comparison: a `3` or `4` buy is `AtOrAbove`, a sell `AtOrBelow`; a `J` the reverse |
| `OrdType` `4`, `Price (44)`, `TimeInForce (59)` | a limit child at the price (required), with the time in force |
| `OrdType` `3` or `J` | a market child: a `Price` is `InvalidPrice`, a `59` other than `1` is `Unsupported` |
| `TriggerSource (20019)` | `1` last trade (the default), `2` mark, `3` index; other values `Unsupported` |
| `ExecInst (18)` `E` | reduce only; any other `ExecInst` is `Unsupported` |
| `PositionEffect (77)` | the leg its child trades, as on an order; one missing in hedge mode is `Text` `Invalid`, one present in one way mode or on spot `PositionSide` |
| `OcoGroup (20021)` | issue #23: the trigger's OCO group, decimal digits of a `u64` (`0` or absent for none; anything else `Unsupported`), scoped by the session as on WS and SBE. When one trigger of the group fires, the others are cancelled and reported (`ExecType 4`, `Text Oco`). A plain `D` carrying it is `Unsupported` |

OCO over FIX is a custom tag on each leg's `D`, not `NewOrderList (E)`
with `ContingencyType (1385)` (issue #23): `1385` is a FIX 5.0 SP1 field
with no place in the 4.4 dictionary, a list message would need list
status reports (`N`) and list cancels that the edge does not have, and
a leg sent as its own `D` keeps the one `ClOrdID` per trigger the rest
of this section relies on; QuickFIX, QuickFIX/J and IronFix clients send
a custom tag with one dictionary entry. FIX has no `LIT` (limit if
touched); it is WS and SBE only (13.8.4, 13.6.3). `TriggerDirection (20020)` is outbound only:
the direction of a FIX trigger is its `OrdType` and `Side`, and a `D`
carrying `20020` is refused by the session validator (`Reject (3)`,
tag not defined for the message type), even when it agrees. The trigger's `ClOrdID` is reserved as a `D`'s is; the edge
learns it as an open trigger from its `Accepted` and forgets it when the
trigger fires or is cancelled. An `F` cancels a trigger when its
`OrderID (37)` is the trigger's `T<id>` or, with no `37`, its
`OrigClOrdID (41)` names an open trigger of the session; a `T<id>` the
session does not hold is `UnknownOrderRef`. Any `D` (a trigger or a
plain order) whose `ClOrdID` is an open trigger's is an untaped edge
`DuplicateClOrdId`. A `G` naming a trigger is `9` `Unsupported`: a
trigger is cancelled and placed again, never replaced.

`OrigClOrdID (41)` is required on `F` and `G` by FIX 4.4, so a client sends it even when it names the order by `OrderID (37)`; S5 takes `37` when present.

`F` to a core `Cancel` by S5: `OrderID (37)` if present, else
`OrigClOrdID (41)`. A cancel of another session's order must use 37. The
cancel's own `ClOrdID (11)` goes into `request_ref` (S7).

**Chaining (FIX 4.4, strict).** A session's `ClOrdId` map names each
of its live orders once: by the `ClOrdID` of the `D` the core accepted
and, after each `Replaced` the session requested, by that `G`'s
`ClOrdID` only; the old name stops resolving. So a later `F` or `G`
names the order in `OrigClOrdID (41)` by its latest `ClOrdID`; an older
one is an edge `UnknownOrderRef`, as is a name whose `D` the core has not
accepted yet (S5): that order stays live. `OrderID (37)` always resolves. A name
is never reused while its order lives: a `G` whose `ClOrdID (11)` is a
live name is an untaped edge `DuplicateClOrdId` (`9`, `434=2`, `102=6`),
and so is a `D` whose `ClOrdID` is a live name from a replace (`8`,
`39=8`, `103=6`), since the core never saw that name on a `New`. A `D`
reusing the `ClOrdID` of a live order's `D`, even of an order renamed by
a replace, reaches the core and is its taped `DuplicateClOrdId` (the core
still holds that id). A `D`'s or `G`'s `ClOrdID` is reserved
as pending when the edge pushes it, until the core answers: a second `D`
or `G` with that `ClOrdID` meanwhile is the same untaped edge
`DuplicateClOrdId`, so pipelined messages cannot both take a name; the
answer to that `D` or `G` (`Accepted`, `Rejected`, `Replaced`,
`ReplaceRejected`) binds the name or releases it, never the answer to
another command that carries the same `ClOrdID`, and a failed push
releases it. A terminal `Done` removes the order's name. Fixtures: fix_f_by_the_replace_clordid,
fix_g_clordid_of_a_live_order, fix_d_clordid_of_a_replace_name,
fix_pipelined_g_then_d_same_clordid, fix_pipelined_d_then_g_same_clordid,
fix_f_answer_keeps_a_pending_g_name.

`G` to a core `Replace` by S5, with `Price (44)` and `OrderQty (38)`.
`OrderQty` is the new **open** quantity, as the core's `ReplaceOrder`
defines it, not the FIX 4.4 total quantity. A `G` that changes side,
instrument, order type or time in force is `Unsupported`, and so is one
whose `PositionEffect (77)` names another leg than the order's (ADR
0028); without `77` the order keeps its leg. A replace is
own-orders-only (section 5.4).

`q` (issue #22) to one core `MassCancel { owner: Session(s), account,
instrument, side, triggers: true }`: `MassCancelRequestType (530)` `1`
(orders for a security) names the instrument as a `D` does (S2), `7`
(all orders) takes every instrument; any other type is `Unsupported`.
`Side (54)`, when present, narrows it to that side (`1` or `2`;
another value is `Unsupported`). FIX counts the trigger orders (`OrdType`
`3`, `4`, `J`) as orders, so the session's open triggers on the same
filters are cancelled too. A mass cancel is own-orders-only (section
5.4): another session's orders of the account stay. Each cancelled order
gets its unsolicited `8` (`ExecType 4`, `Text MassCancel`), each
trigger its cancel `8`, then the requester gets one `r`
(`MassCancelResponse (531)` the request type, `TotalAffectedOrders
(533)` the orders and triggers cancelled, the request's `ClOrdID`,
`OrderID NONE`). A core refusal (`NotOwner`, `SessionNotOpen`,
`UnknownInstrument`) is an `r` with `531 = 0`, `MassCancelRejectReason
(532)` `1` for `UnknownInstrument` and `99` otherwise, and the reason in
`Text`; an edge refusal is an `r` with `531 = 0` and `532` `1` for
`UnknownInstrument`, `0` for `Unsupported`, `99` otherwise. Fixtures:
fix_q_is_one_mass_cancel, fix_r_answers_a_mass_cancel.

### 12.5 Instrument definitions and status (XM4-12)

`x` with `SecurityListRequestType (559) = 4` and
`SubscriptionRequestType (263)` `0` (snapshot) or `1` (snapshot plus
updates), answered from the released view of the account's feed (I19):

| Tag | Spot | Future | Perpetual | Option |
|---|---|---|---|---|
| `Symbol (55)`; `SecurityID (48)`, `SecurityIDSource (22) = 8` | symbol; `InstrumentId` | same | same | same |
| `SecurityType (167)` | `FOR` | `FUT` | `FUT` | `OPT` |
| `SecuritySubType (762)` | `SPOT` | `DATED` | `PERP` | `EURO` |
| `MaturityMonthYear (200)`, `MaturityDate (541)` | absent | expiry date | absent | expiry date |
| `StrikePrice (202)`, `PutOrCall (201)` | absent | absent | absent | strike, `1` call / `0` put |
| `ContractMultiplier (231)` | `1` | `M` | `M` | `M` |
| `MinPriceIncrement (969)` | the tick | same | same | same |
| `RoundLot (561)` | `1` (quantities are counted in lots) | same | same | same |
| `LotSize (20014)` | the lot in units of the underlying | the lot in contracts | the lot in contracts | the lot in contracts |
| `MinTradeVol (562)`, `MaxTradeVol (20016)` | `min_qty`, `max_qty` in lots | same | same | same |
| `Currency (15)` | quote currency | same | same | same |
| `UnderlyingSymbol (311)` | absent | `XYZ` | `XYZ` | `XYZ` (the index, ECON 4) |

The perpetual has no FIX 4.4 type (IronFix.md gap 4): `FUT` with no
maturity and `SecuritySubType = PERP`. With `263 = 1`, each released
listing sends a `y` with the new instruments, and each status change an
`f` with `SecurityTradingStatus (326)`: `17` active, `2` halted (expiry
halt, 2.6), `18` expired.

**Readings chosen in XM4-12.**
- `Settling` (expiry `T` reached, settlement running) is sent as `2`, as a
  halt: no FIX 4.4 status names it, and trading has stopped.
- `Currency (15)` carries the quote asset's code (`USDC`), which is not
  an ISO 4217 code: the published dictionary types the field as a string.
- `ContractMultiplier`, `MinPriceIncrement` and `LotSize` are the spec's
  decimals without trailing zeros. `MaturityMonthYear` and `MaturityDate`
  come from the expiry's calendar date (its symbol date, ECON 3.7). The
  underlying is one `NoUnderlyings (711)` entry with `UnderlyingSymbol`.
- One snapshot `y` holds every instrument (`TotNoRelatedSym` = its count,
  `LastFragment = Y`); each later definition is a `y` of one instrument.
  `SecurityResponseID (322)` numbers a session's `y`s from 1.
- An `x` with another `SecurityListRequestType` or
  `SubscriptionRequestType` is answered by a `y` with
  `SecurityRequestResult (560) = 1` and `Text (58) Unsupported` (`Text` is
  added to the top level of `y` in the published dictionary). With no
  answer from the hub, the same `y` says `IngressFull`. An account whose
  feed the hub does not know gets an empty list.
- Every `NoRelatedSym` entry of every `y` carries the instrument's
  `SecurityTradingStatus (326)` (added to the group in the published
  dictionary; review of !120). A snapshot therefore shows an expired or
  halted instrument as such, and a renewed subscription's snapshot carries
  every status change made while it was dropped. Fixture:
  fix_x_status_in_every_snapshot.
- A session has at most one `x` served and one pending (review of !120);
  a further `x` is refused at once with a `y` (`560 = 1`, `Text`
  `SessionLimit:definitions`). Fixture: fix_x_flood.
- A definitions subscription is a full feed subscriber of the hub: it
  receives every released message of the feed and counts against
  `MAX_SUBSCRIBERS`. A `Full` refusal is answered `SessionLimit:subscribers`
  (as WS does). A definitions-only subscription kind in the hub is a later
  plan item.
- A new `x` with `263 = 1` replaces the session's subscription. A
  subscription the hub drops for falling behind (the subscriber policy,
  8.3) is renewed, with a fresh snapshot `y`. The subscription closes
  with the connection.
- The definitions a session receives also enter its instrument catalog
  (12.6), so a report on a newly listed instrument needs no refresh.

Fixtures: fix_x_snapshot, fix_x_fields, fix_x_updates, fix_x_unsupported
on R-M2 (with a test view); end to end on R-M3's lifecycle with the hub
on its own thread, fix_definitions_follow_the_lifecycle (`make gate`).

### 12.6 Core outputs to FIX messages

Every `8` carries the fields FIX 4.4 requires and the extensions:
`OrderID (37)` (the `OrderId`, `NONE` if none), `ClOrdID (11)` (S6
request or order id; `L<n>` for a liquidation order, S3), `ExecID (17)`
= `seq.index` of the output's `ExecId` on every report, `ExecType (150)`,
`OrdStatus (39)`, the instrument (S2), `Side (54)`, `LeavesQty (151)`,
`CumQty (14)` and `AvgPx (6)` from the record's `as_of` (S7; `AvgPx` is
the lot weighted mean of the fill ticks times the tick, computed in wide
integers and rounded half even to the tick's scale plus 4 decimal
places, informational), `TransactTime
(60)`, `AccountSeq (20002)`, `OwnerSession (20006)` (review H5: a
`ClOrdID` is unique per session only, so after a reconnect it names an
order only together with its owner session) and `Text (58)` with the S1
name on rejects and unsolicited cancels. Every `9` carries `OrderID`,
`ClOrdID` and `OrigClOrdID (41)` (from `request_ref`; when the request
came over another dialect and has no FIX ids, both are the order's
`ClOrdId`, or `NONE` for an unknown order), `OrdStatus (39)` (from
`as_of`, or `8` rejected when the order is unknown), `OwnerSession` (S7:
the requester's session for an unknown order, never 0 there), `CxlRejResponseTo (434)`,
`CxlRejReason (102)`, `AccountSeq` and `Text`; FIX 4.4
allows no instrument or side on `9`, so it carries none.
An `8` on an order or a trigger that names a leg (ADR 0028) has
`PositionEffect (77)` right after `Side`: `C` when the side closes the
leg, `O` when it opens it; the `8` of a `D` refused at the edge repeats
its `O` or `C`. One that names none (one way mode, spot, a liquidation
order) has no `77`: a liquidation's sell reduces the long leg and its buy
the short.
`SendingTime (52)` stays the engine's wall time (12.9).

| Core output | FIX |
|---|---|
| `Accepted` | `8`, `ExecType = 0`, `OrdStatus = 0`, `Price (44)` the limit (the collar limit for a market order) |
| `Rejected { reason }` | `8`, `ExecType = 8`, `OrdStatus = 8`, `OrdRejReason (103)` below; instrument and side from `request_ref` |
| `Fill` | `8`, `ExecType = F`, `OrdStatus` `1` or `2`, `LastPx (31)`, `LastQty (32)`, `LastLiquidityInd (851)` `1` maker / `2` taker, `SecondaryExecID (527)` the `TradeId`, `Commission (12)` the fee the ledger charged this side in USDC (a decimal at most `CashDecimals` places; negative for a maker rebate) and `CommType (13)` `3` absolute (XM8-14) |
| `Done { Filled }` | none (the last fill says `OrdStatus = 2`); its store position is skipped |
| `Done { Cancelled(reason) }`, response to the session's `F` | `8`, `ExecType = 4`, `OrdStatus = 4`, the request's `ClOrdID` and `OrigClOrdID` (S6 item 1) |
| `Done { Cancelled(reason) }`, otherwise | `8`, `ExecType = 4`, `OrdStatus = 4`, `Text` the `CancelReason` variant name (`Requested` for another session's cancel, `IocRemainder`, `SelfTradePrevention`, `MassCancel`, `Liquidation`, `AutoDeleverage`, `ReplaceRejected`, `EngineAbort`, `ResidualRefused`; `SessionClose` from XM4-07a; `ReduceOnly` from issue #21; `PriceBand` from ADR 0027) |
| `Replaced` | `8`, `ExecType = 5`, `OrdStatus` `0` or `1`, `Price`, `LeavesQty` the new open quantity |
| `ReplaceRejected`, `CancelRejected` | `9`, `CxlRejResponseTo` `2` or `1` |
| `AdlClose` | `8`, `ExecType = F`, `OrdStatus = 2`, `OrderID = NONE`, `LeavesQty = CumQty = AvgPx = 0`, no `LastPx` (the core's `AdlFill` has no price, and dividing its cash is not exact, ECON 2.2 rule 4): `AdlLots (20010)` and `LastQty` the lots, `AdlPosition (20011)` the position after, `AdlCash (20012)` the gross cash in quanta (signed integer), `AdlAtMark (20013)` `Y` or `N` (`AdlFill.at_mark`), `Side (54)` the side of the position before the close (from the record's `as_of`, S7), which for a hedged account is the leg closed (`1` long, `2` short) and comes with no `77` (ADR 0028), `OwnerSession` 0, `Text` `AutoDeleverage` |
| liquidation `Started`, `Ended { outcome }` | `U3` (12.8) |
| `SessionOpened`, `SessionClosed` | none (the Logon ack and the Logout); store positions skipped |
| `Posting`, `Trade`, `Level`, marks, funding | none: account views (XM4-15), SBE and WS market data |
| `Fatal` | run end (12.3) |
| trigger `Accepted` (XM8-15b) | `8`, `ExecType = 0`, `OrdStatus = 0`, `OrderID (37)` `T<id>`, the trigger's `ClOrdID`, instrument, `Side`, `OrderQty (38)`, `OrdType (40)` (`4` for a limit child; else `3` for a stop, `J` for a take profit, from the comparison and side as in 12.4), `Price` and `TimeInForce` of a limit child, `StopPx (99)`, `ExecInst (18) = E` when reduce only, `TriggerSource (20019)`, `OcoGroup (20021)` when grouped (issue #23, whatever dialect placed it), `LeavesQty` the quantity |
| trigger `Fired` | the same fields, `ExecType = L` (triggered), `OrdStatus = 0`, `OrderQty` and `LeavesQty` the child's quantity (a reduce-only child's clipped to the position), `CumQty = 0`, so `38 = 14 + 151`. It is the last report of `T<id>`: the child order carries the trigger's `ClOrdID`, its own `8`s follow under its `OrderID`, and an `F` names it by that `ClOrdID` from its `Accepted` on |
| trigger `Cancelled`, response to the session's `F` | the same fields, `ExecType = 4`, `OrdStatus = 4`, `LeavesQty = 0`, the request's `ClOrdID` and `OrigClOrdID` |
| trigger `Cancelled`, otherwise | as above with the trigger's `ClOrdID` and `Text` the reason (`Requested`, `Liquidation`, `ReduceOnly`, `Oco`, `Expired`, `SessionClosed`) |
| trigger `Deferred` | the same fields, `ExecType = D` (restated), `ExecRestatementReason (378) = 99`, `Text` `Deferred` |
| trigger `Rejected` | for a `D`: `8`, `ExecType = 8`, `OrdStatus = 8`, `OrderID = NONE`, `OrdRejReason` (`UnknownInstrument` `1`, `DuplicateClOrdId` `6`, `QuantityOutOfRange` `13`, otherwise `99`), `Text` the name (`UnknownAccount`, `UnknownInstrument`, `Invalid`, `DuplicateClOrdId`, `Session`, `QuantityOutOfRange`, `PositionSide` for a `77` the position mode refuses); for an `F`, whatever the reason: `9`, `CxlRejResponseTo = 1`, `CxlRejReason` `1` for `UnknownTrigger`, otherwise `99` |
| edge rejects (S1) | `8` rejected for `D`, `9` for `F` and `G`, `j` otherwise; no `AccountSeq` (not in the store). The `8` echoes the client's `Symbol (55)`, `SecurityID (48)`, `SecurityIDSource (22)` and `Side (54)` as sent, since FIX 4.4 requires `Side` on an `8` |

`OrdRejReason (103)`: `UnknownInstrument` `1`; `NotActive` `2`;
`DuplicateClOrdId` `6`; `QuantityOutOfRange`, `ZeroQuantity`,
`InvalidQuantity` `13`; `InsufficientCollateral` `3`; `UnknownOrderRef`
`5`; `Unsupported` `11`; otherwise `99`. `CxlRejReason (102)`:
`UnknownOrder`, `UnknownOrderRef` `1`; `DuplicateClOrdId` `6`; otherwise `99`. The `Text` name is
authoritative.

**Trigger reports (XM8-15b).** Every trigger `8` carries
`TriggerSource (20019)` and `TriggerDirection (20020)` (`1` at or
above, `2` at or below). `OrdType (40)` follows 12.4: `3` or `J` for a
market child, `4` for a limit child. A limit if touched (a buy at or
below, or a sell at or above, with a limit child) exists only on WS and
SBE; its reports reach a FIX session of the account when the owner is
not live, as `40=4` with the direction in `20020`, which is
authoritative. The sequence of a stop limit sell of 3 at `StopPx` 100,
child at 150, that fires:

```
35=8 37=T1 11=70 150=0 39=0 40=4 54=2 38=3 44=150 99=100 151=3 14=0 20019=1 20020=2
35=8 37=T1 11=70 150=L 39=0 40=4 54=2 38=3 44=150 99=100 151=3 14=0 20019=1 20020=2
35=8 37=9  11=70 150=0 39=0 54=2 44=150 151=3
```

The `L` is the last report of `T1`; the child is order 9 under the
same `ClOrdID` 70, and an `F` with `41=70` cancels it. A reduce-only
trigger clipped to a position of 1 reads `38=1 151=1` on its `L`.
If the core refuses the child at admission (its quantity past the
instrument's range, a halt, the collateral check), the child's `8` is
`ExecType 8` under the trigger's `ClOrdID`, with `OrderID NONE` and the
trigger's instrument and `Side`. A cancel of a trigger refused while the
trigger stays open (`NotOwner`, `Session`) is a `9` with the trigger's
`OrderID` `T<id>` and `OrdStatus 0`; otherwise `OrderID NONE` and
`OrdStatus 8`.

**The instrument catalog of a session (review of !108, H1).** Each
session keeps the instruments of its account's feed it has learnt; the set
only grows, since an instrument never leaves a released view. It is
refreshed from the hub (`HubRequest::View`, bounded at one wall second) on
a miss, and only an answer makes an instrument unknown:
- an inbound `D`, `F` or `G` whose instrument the catalog lacks after a
  refresh is rejected `UnknownInstrument` if the hub answered; if it did
  not, or the feed has released nothing yet in the run (QA P49), it is refused `IngressFull` (the venue could not be asked; the
  client may send it again), untaped either way;
- a record whose instrument the catalog lacks is held and retried every
  100 ms; it is never rendered with a guessed tick. Only that one record
  is held: nothing more is taken from the session's bounded live queue
  while it waits, so a hub that stays unable to answer ends in the queue's
  overflow and the session's `SlowConsumer` close (8.3, I13), never in an
  unbounded buffer at the edge. A hold cannot be permanent while the hub
  answers: a record's instrument always reaches the account's feed view,
  because every order passed S2 against that view. Fixtures:
  fix_view_stalled_holds_and_retries, fix_view_stalled_overflow_closes_slow.
- a session whose live queue the hub marked slow is closed `SlowConsumer`
  by its connection task (the one close, through
  `Outbound::take_slow_close`), and the client gets a `Logout` with `Text`
  `SlowConsumer`.

### 12.7 Cross-session cancel by `OrderId` (section 5.4)

`F` with `OrderID (37)` of another session's order of the account. The
requester gets `ExecType = 4` with its `ClOrdID` (S6 item 1). The owner,
if live, gets an unsolicited `ExecType = 4`, `Text` `Requested` (S6 item
2); if it is closed, every live session of the account gets it (item 3).
Each report carries `OwnerSession`. An order of another account gives
`9` with `NotOwner`.

### 12.8 Report recovery and liquidation reports (S6, S7)

| Message | FIX |
|---|---|
| request | `U1` AccountReportRequest: `AccountReportReqID (20003)`, `FromAccountSeq (20004)` |
| replayed report | the `8` or `9` rendered from the record (S7), with `PossResend (97) = Y`, `AccountSeq`, `OwnerSession`, `AccountReportReqID` |
| gap marker | `U2` with `AccountReportStatusType (20005) = 0`, `AccountSeq` = the oldest kept |
| end marker | `U2` with `AccountReportStatusType = 1`, `AccountSeq` = `through`, `LatestAccountSeq (20007)` = `latest` |
| liquidation | `U3` LiquidationReport: `LiquidationStatus (20008)`, `LiquidationOutcome (20009)` (the `LiquidationRecord` outcome name), `AccountSeq`, `TransactTime`; replayed like a report |

One answer holds at most 1,000 reports (S7); the client sends a new
`U1` from `through + 1` until `through = latest`. Rejected alternatives:
`ResendRequest` (per FIX session, cannot reach a closed session's
reports) and `AF` (order status only).

**Readings chosen in XM4-11b.**
- `LiquidationStatus (20008)` is `0` for `Started` and `1` for `Ended`;
  `LiquidationOutcome (20009)` is on the `U3` of an `Ended` only. An
  `Ended` that leaves work (`Open`, `PlanUnavailable`) is `0` with its
  outcome: the venue goes on at the next mark (QA N35; the same on SBE
  123 and on the WebSocket and REST `state`). A `U3` carries
  `Account (1)` and `OwnerSession` (0, the venue) beside `AccountSeq` and
  `TransactTime`. `Plan`, `Adl` and `Earmark` records have no FIX message:
  the liquidation orders and ADL closes they cause are reported as `8`s.
- An ADL `8` has `ClOrdID (11) = NONE` (FIX 4.4 requires the field; the
  close has no order). `AdlCash (20012)` is published as a string, since
  it is a signed integer of quanta that may not fit 64 bits.
- `U1`, `U2` and `U3` are added to the enumerations of `MsgType (35)` and
  `RefMsgType (372)` in the published dictionary, so the engine accepts a
  `U1` and a `Reject` may name it. The engine's validation checks that
  `AccountReportReqID` and `FromAccountSeq` are present; a `U1` whose
  values still cannot be read is answered by `j` (`Unsupported`).
  `FromAccountSeq 0` is read as 1.
- A session has at most one `U1` served and one pending (review of
  !118): `U1` does not pass ingress, so its queue is bounded at the edge.
  A further `U1` is answered by a `j` with `BusinessRejectReason (380) =
  0` and `Text` `SessionLimit:recovery` (the existing S1 name with a
  suffix, as WS writes `SessionLimit:subscribers`; no new S1 number), and
  is dropped. A request counts until its end `U2` is written; it is read
  before it takes a slot, so an unreadable one (answered `j Unsupported`)
  takes none. Fixtures: fix_u1_flood, fix_u1_unreadable_takes_no_slot.
- An `AdlClose` record without the side of the position before it (a
  hub defect, S7) is not rendered; the edge counts it
  (`FixEdge::adl_without_side`), which `serve` reports in `diag/`.
- An answer is taken from the store in slices of 64 records, each only
  while the live queue is below half its capacity, with the live queue
  drained between slices (review of !118), so a replay cannot push the
  live queue into `SlowConsumer`.
- `LiquidationOutcome` names come from a pinned table of the outcomes,
  not from `Debug`.
- The connection task answers one `U1` at a time, in arrival order, and
  takes the answer only while the session's live queue is below half its
  capacity (S7); the answer's records are rendered like live ones, behind
  the catalog rule of 12.6 (a record on an unknown instrument waits).
- A replayed record is rendered with no viewer (S7): the response form of
  a request is shown to any session of the account. Replayed `Accepted`
  records do not enter the session's `ClOrdId` map (S5 keeps a session's
  own orders, and a replayed order belongs to an earlier session).

Custom tags, all in the user defined range: `20001`
`CancelOnDisconnect`, `20002` `AccountSeq`, `20003`
`AccountReportReqID`, `20004` `FromAccountSeq`, `20005`
`AccountReportStatusType`, `20006` `OwnerSession`, `20007`
`LatestAccountSeq`, `20008` `LiquidationStatus`, `20009`
`LiquidationOutcome`, `20010` `AdlLots`, `20011` `AdlPosition`, `20012`
`AdlCash`, `20013` `AdlAtMark`, `20014` `LotSize`, `20016`
`MaxTradeVol`, `20017` `CashDecimals`, `20018` `XyzQuantum`, `20019`
`TriggerSource`, `20020` `TriggerDirection`; plus the standard `969`
and the `ExecType` value `L` added to the 4.4 dictionary.

### 12.9 Time fields (D9, `SendingTime` part)

- `SendingTime (52)` and `OrigSendingTime (122)` are stamped by IronFix
  from the wall clock, and inbound `SendingTime` is validated by the
  engine; both go to `diag/gateway.jsonl` only, never to a record (D9
  (a): no wait for UP-9).
- A message with `PossDupFlag (43)` `Y` needs `OrigSendingTime (122)`, no
  later than its `SendingTime`: else a session `Reject (3)` with
  `SessionRejectReason (373)` `1` or `10`, and the session goes on. One
  whose `MsgSeqNum` is below the expected is dropped with no answer,
  whatever its fields. A `TestRequest (1)` needs `TestReqID (112)` (QA
  P27).
- `TransactTime (60)` outbound is the simulated `t` of the input whose
  output the message carries, in UTC with all nine fractional digits
  (`YYYYMMDD-HH:MM:SS.nnnnnnnnn`; IronFix accepts up to 12), so it is
  exact and matches the `t` SBE and WS carry.
- Inbound `TransactTime` and every other client time are ignored and
  logged to `diag/`.

Two runs that differ only in `SendingTime` give the same input hash
(I15).

### 12.10 Fixtures for XM4-11

Socketless, over `serve_stream` on `tokio::io::duplex`, each with the
expected ingress item (or none) and the expected outbound message:

| Fixture | Checks |
|---|---|
| `fix_logon_ok` | one `SessionOpen`; the ack only after `SessionOpened`; 141=Y required; the Logon response carries `CashDecimals (20017)` and `XyzQuantum (20018)` |
| `fix_logon_bad_password` | `Logout` with `NotAuthorized`, nothing pushed |
| `fix_logon_over_limit` | the client sees `Logout (5)` with `Text (58) = SessionLimit`, then the disconnect; nothing pushed |
| `fix_logon_open_wait_expired` | `Logout` with `SessionLimit`; the later `SessionOpened` yields one registry `SessionClose { Disconnect }` |
| `fix_logon_duplicate_while_live` | a second Logon on a live CompID pair: refused by the engine, **nothing pushed**, the live session unaffected (H2) |
| `fix_d_limit`, `fix_d_market`, `fix_d_ioc`, `fix_d_fok` | one `New` each |
| `fix_d_gtd`, `fix_d_day` | `Unsupported`, untaped |
| `fix_d_iceberg` (ADR 0031) | `MaxFloor (111)` is the display quantity of a `New`; a `G` may restate it, not change it; a trigger takes none |
| `fix_d_exec_inst_6_is_post_only` (issue #20) | `ExecInst 6` is a post-only `New` |
| `fix_d_position_effect_names_the_leg`, `fix_g_cannot_change_the_leg`, `fix_d_of_a_hedged_account_names_its_leg` (ADR 0028) | `77` with `Side` is the leg of an order and of a trigger; a `G` keeps it; the core's refusals by the position mode |
| `fix_d_oco_group_on_a_trigger`, `fix_trigger_oco_group` (issue #23) | `OcoGroup (20021)` on a trigger `D` is its group; when the stop loss fires the take profit of its group is cancelled and reported with `Text Oco`, both carrying the group |
| `fix_q_is_one_mass_cancel` (issue #22) | a `q` of type `1` or `7` with an optional `Side` is one own-orders `MassCancel` with triggers; another type is `Unsupported` |
| `fix_r_answers_a_mass_cancel` (issue #22) | the `r` goes to the requester only, with `531` and `533`; a refusal is `531 = 0` |
| `fix_d_by_symbol`, `fix_d_by_security_id`, `fix_d_symbol_id_mismatch`, `fix_d_not_in_feed` | S2 |
| `fix_d_bad_clordid`, `fix_d_bad_price`, `fix_d_bad_qty`, `fix_d_account_mismatch` | edge rejects with the S1 name, no `AccountSeq` |
| `fix_d_price_above_2_96` | S4 wide conversion, both directions |
| `fix_d_duplicate_clordid` | taped `DuplicateClOrdId` |
| `fix_f_by_origclordid`, `fix_f_by_orderid`, `fix_f_unknown_ref`, `fix_f_other_session` | S5 and 12.7, routing by S6 |
| `fix_g_replace`, `fix_g_change_side` | `Replace` with the open quantity; `Unsupported` |
| `fix_8_required_fields` | every `8`, `9`, `y` (969, 20014, 20016 and 562 in the related symbol group), `f`, `U2` and `U3` validates against the published dictionary with the IronFix `Initiator`'s inbound validation |
| `fix_logon_no_reset` | a Logon without `141=Y`, or with `MsgSeqNum` above 1, or `HeartBtInt` out of range: `Logout` with `Unsupported`, nothing pushed |
| `fix_u1_as_of` | an order filled in three parts, replayed after a reconnect: each replayed `8` shows the `CumQty`, `AvgPx` and `OrdStatus` of its own fill |
| `fix_8_fill_maker_taker`, `fix_8_unsolicited_cancel`, `fix_8_adl`, `fix_8_liquidation_order`, `fix_u3_liquidation` | 12.6, `OwnerSession`, `L<n>`, ns `TransactTime` |
| `fix_9_cancel_reject`, `fix_9_replace_reject` | |
| `fix_j_unsupported` | `H` answered with `j` |
| `fix_x_snapshot`, `fix_x_subscribe_listing`, `fix_f_status_expiry` | 12.5 for each product |
| `fix_u1_replay`, `fix_u1_gap`, `fix_u1_large_store` | 12.8; the large store test of S7: no `SessionClose` |
| `fix_close_reasons` | each row of 12.3 through the connection task: `Err` from `serve_stream` with and without an accepted open, `wait_closed` with each `close_reason()` and with `None` |
| `fix_ingress_full`, `fix_run_ended`, `fix_sending_time_excluded` | as named |

Each fixture also runs the shared conformance suite of section 11 where
it applies.

## 13. Market data, SBE and WS and REST (XM4-03)

This section is XM4-03's. It fixes the content of a released feed view,
the market data messages, the SBE schema and transport, the SBE order
entry messages and their FIXP mapping (D3 (b)), and the WS and REST
protocol, for market data, queries, order entry and account views.
The order entry rules that FIX, SBE and WS share are section 12.1
(S1 to S7, written by XM4-02); 13.1 cites them and gives only their SBE
and WS carriage.

Sources, at the versions the design is referenced to:

- IronSBE at `d769d1d`, the v0.8.0 release commit, read through
  `git show` (the local checkout is on an older v0.7.0 line and is not
  what this design uses);
- IronFix at tag v0.5.1 (`71c6566` on `main`), `ironfix-fixp` and the
  `fixp` module of `ironfix-engine`, read through `git show` (the local
  checkout is v0.5.0);
- the core types on `main`: `xynthex_core::outputs`,
  `xynthex_core::venue::VenueOutput`, `xynthex_core::orders`,
  `xynthex_core::liquidation::LiquidationRecord`,
  `xynthex_core::router::InstrumentStatus`,
  `xynthex_types::{Ticks, Lots, SimTime, InstrumentSpec}` and
  `xynthex_driver::feed::Conflation`.

Names written in **bold** are new; the implementing slice picks the
final name.

Every rule here sits on the edge side of section 1. Nothing in a
subscription, a query, a replay request, a market data connection or a
transport timestamp creates an ingress item or reaches a record or a
hash; the only ingress items an order entry edge pushes are the ones
section 5 lists (`SessionOpen`, `Command`, `SessionClose`), one per
accepted application message **(contract)**.

**Gateway configuration entries this section adds** (section 7.2 rules:
never recorded, listed in `diag/config.json` without secrets):
`sbe_secret` per account (the SBE order entry secret, compared in
constant time, never logged); `collateral_held` (default 64 held
collateral views per account, 13.8.4); `auth_timeout` (default 5 wall seconds:
an SBE market data or WS connection that has not authenticated by then
is closed; on WS and REST it counts from accept, so it also bounds the
HTTP request headers and the upgrade, and from each response to the
next request's headers it bounds an idle keep-alive connection);
`ws_max_message` (default 64 KiB: the largest WS message or frame a
client may send, set at the upgrade; a larger one closes the
connection with 1009, 13.8.1); `write_timeout` (default 5 wall seconds: a WS frame not
written by then, a client that stopped reading, closes the connection
and frees its slot); `hub_answer_timeout` (default 10 wall seconds: how
long the WS edge waits for the hub's answer to a request); `open_wait`
and `close_drain` (WS order sessions, 13.8.4);
`fixp_max_message` (default 4 KiB: the FIXP frame ceiling,
`with_max_message_size`); `heartbeat_ms` (default 1,000);
`snapshot_part_levels` (default 2,048); `trades_kept` (default 1,000 per
instrument).

**Accept loops.** No upstream acceptor caps connections (IronFix's
registry leaves it to the consumer, `FixpAcceptor::serve` has no cap,
and IronSBE's TCP server ignores its `max_connections`). `xynthex-sbe`
and `xynthex-ws` run their own accept loops, count every connection
against `max_connections` (section 7.2) before any read, and hand an
accepted stream to the protocol: `FixpAcceptor` per stream for SBE order
entry, the 13.5.1 task for SBE market data, the HTTP server for WS and
REST.

### 13.1 Order entry rules shared by FIX, SBE and WS

The rules every order entry edge shares are written once, in section
12.1, items S1 to S7; this section cites them and does not restate
them. What SBE and WS add is only their carriage:

- **S1, reason names.** SBE carries a reason as a plain `uint16` field
  `reason` whose value is the explicit number of the name in the S1
  table (append only); the part after the colon of `BookRefused` (the
  book's code) and of `AdmissionOther` (the static name) goes in
  `subCode` (`uint16`, the upstream discriminant) and `text`. WS carries
  the name as a string and the suffix in `text`. Cancel reasons of a
  `Done` with terminal `Cancelled` are the `uint8` field `cancelReason`,
  numbered from 0 in the order of the core enum plus `SessionClose`
  (section 5.3): `Requested`, `IocRemainder`, `EngineAbort`,
  `ResidualRefused`, `SelfTradePrevention`, `MassCancel`, `Liquidation`,
  `AutoDeleverage`, `ReplaceRejected`, `SessionClose`, then `ReduceOnly`
  (10, issue #21: a resting reduce-only order its position no longer
  covers; also a resting order cancelled at a collateral view, that adds
  risk to a stressed account, QA N25, or whose loss against the mark the
  account can no longer pay, QA N32) and `Expired` (11, ADR 0025: a resting order cancelled by the
  settlement of its instrument's expiry; the core records it as a
  `MassCancel` of the expiry input and the gateway's report store marks
  it, `Record::expired`, so every edge names it; FIX tag 58 `Expired`)
  and `PriceBand` (12, ADR 0027: the unfilled remainder of a market
  order, an IOC or a FOK that the price band clipped; FIX tag 58
  `PriceBand`, WS `priceBand`).
  Section 13.5
  states how these and every other enumerated field decode.
- **S2, instruments.** SBE and WS name an instrument by its
  `InstrumentId` only; the symbol is in the definitions (13.4). S2's one
  rule for all dialects applies: an instrument not in the released view
  of the account's `feed` (section 7.1) is `UnknownInstrument` at the
  edge, untaped.
- **S3, `ClOrdId`.** SBE carries a `uint64` and WS a decimal string;
  0 is `InvalidClOrdId` at the edge.
- **S4, prices and quantities.** SBE and WS carry integer ticks and
  lots (13.3); a value that does not decode or does not fit is
  `InvalidPrice` or `InvalidQuantity` at the edge.
- **S5, order references.** `CancelOrder` and `ReplaceOrder` (13.6.3)
  carry `by` (`OrderId` or `ClOrdId`) and both fields; the edge
  resolves by S5. A mass cancel (issue #22) names no order: SBE
  `MassCancel` (107) and WS `massCancel` carry the filters only, and the
  core cancels the sender's own live orders on them (CORE 5.2).
- **S6, routing.** Each SBE and WS report names its owner `session`
  (13.6.4), so a client sees which session an order belongs to after a
  reconnect or a cross session cancel. `session = 0` names the venue
  (an `Owner::Liquidation` order or an `AdlClose`, as in 12.1);
  `SessionId`s start at 1 (section 5.2), so 0 is free. How the hub finds the account of a
  liquidation order's outputs is S6's.
- **S7, recovery.** The four S7 messages are, on SBE,
  **`ReportReplayRequest { from }`** (104), the `replayed` flag on every
  report, **`ReplayGap { oldest }`** (119) and
  **`ReplayComplete { through, latest }`** (120); on WS, the same names
  in JSON (13.8.4). One answer holds at most 1,000 reports (S7);
  `through` is the last position sent and `latest` the store's latest
  position when the answer was built, and a client with
  `through < latest` asks again from `through + 1`. The store belongs to
  the hub; the connection task reads it through its own replay cursor
  and writes replayed reports to the socket itself, only while the live
  outbound queue is below half its capacity (S7). The queue holds live
  reports only, so a replay never fills it and never closes the
  session (I23); live traffic can only delay a replay. The account sequence number is the field
  `acctSeq` on every stored report, beside `seq` and `t` of the core
  input that produced it (`(seq, index)` is the core `ExecId`, CORE
  7.1). Live reports with `acctSeq > through` keep flowing during a
  replay, unflagged; the client applies each `acctSeq` once. One replay
  at a time per session; a second request during one is
  `IngressFull`. Positions are always `acctSeq`, never a FIXP sequence
  number, since those are per transport (13.6.6). Which outputs are in
  the store, and so take an `acctSeq`, is S7's list. A member
  that a dialect has no message for takes its position all the same:
  `SessionOpened` on SBE and WS, for one, and a position mode change on
  SBE (WS sends `positionModeChanged`). So a
  replay, or a live flow, has a hole in `acctSeq` there, and a hole is
  not a loss: `through` and `latest` tell what the answer covered. With two
  live sessions each receives only what S6 routes to it, so a live flow
  may skip positions; a client resyncs on a jump only after a reconnect,
  never on a live jump alone.
  Every report, live or replayed, is rendered from its store record
  (S7) alone, a self-contained record with the order's state as of that
  output; never from per connection state or the current order table,
  so a replayed report equals the live one. A liquidation order's `clOrdId` is the venue's
  own counter; with `session = 0` the pair is unique (S6).

### 13.2 The released feed view

Section 6.2 releases, for each declared external feed `f`, the view of
`f` up to a core `seq`. This is its content.

**External feeds are `EveryDelta`.** The driver's feeds today have a
conflation rule, `Conflation::EveryDelta` or `TopOfBook { interval }`,
and a fixed instrument set (`xynthex-driver/src/feed.rs`). An external
feed must be `EveryDelta`; config validation at start refuses any other
rule for a feed an external account or `operator_feed` names. Reason: a
full depth view released from a `TopOfBook` feed would show an external
client more than an agent on the same feed sees, against the reason of
section 6.2; designing top of book messages for X-M4 adds a second
stream shape for no gate item. A later slice may add them.

**Instrument sets.** A feed carries the instruments its set names. A
set that grows with listings ("every listed instrument", "every option
of expiry `T`") is not in the driver today; it is needed by gate item
7 on a calendar with rolls, and is assigned to XM4-09 with the CORE 5.3
and 10.2 text that declares it. This section reads a feed's set as
whatever the driver says it is at each release, and an instrument that
joins it arrives as a definition (below).

**What a feed carries.** The outputs of an input belong to `f` when they
are, for an instrument in `f`'s set: a book level change
(`CoreOutput::Level`), a trade (`CoreOutput::Trade`), a mark
(`VenueOutput::Mark`), a funding record (`VenueOutput::Funding`), a
listing (`VenueOutput::Listed`) or a status change of the instrument;
and, for every feed whatever its instruments: the index
(`VenueOutput::Index`), fixings (`VenueOutput::Fixing`), expiry
settlement records (`VenueOutput::Expiry`, price only) and option
forwards (`VenueOutput::Forward`). Private outputs never belong to a
feed: postings, acks, rejects, fills, `Done`, collateral views,
liquidation and ADL records go only to the account they concern
(section 6.3, S6). `VenueOutput::Fundamental` and `VenueOutput::Vol` are
not published in X-M4 (the first is the hidden process, the second a
mark internal); `VenueOutput::Roll` reaches clients as the definitions
and status changes it causes.

**Statuses.** `InstrumentStatus` on `main` is `Active`, `Halted`,
`Settling`, `Expired`; the wire carries all four. A status message is
sent when an output changes the status. Today the expiry path changes
it (to `Settling`, then `Expired`), and no output announces `Halted`;
if the core emits one later, the hub publishes it with no wire change.

**The view.** The hub keeps, per feed, the state obtained by applying
the feed's outputs of every input up to the released `seq`:

- per instrument: its definition and status, every book level (full
  depth: `(side, price) -> qty`), the last mark, the last funding record,
  and the last `trades_kept` trades;
- per feed: the last index value with its `stale` flag, the last
  forward of each live option expiry, the fixings of open settlement
  windows and the last settlement price of each expiry.

**Released messages.** At each `Release { feed, seq, t }` notice the hub
publishes, to every subscriber of `f`, the difference between the view
at the previous release and the view at `seq`:

- new definitions and status changes, first;
- for each instrument whose book changed: one book delta listing every
  level touched since the previous release, with the **resulting**
  quantity (0 removes the level). Several changes to one level between
  two releases give one entry, so reapplying a delta is harmless. They
  may cancel out: an entry can repeat the quantity the client already
  has, or be 0 for a level it never had (added and removed between the
  two releases). A client applies both as they come: neither is a sign of
  a lost message, which only a gap in `instSeq` is;
- every trade of the released inputs, in output order (never merged);
- the last mark and funding record of each instrument whose value
  changed, and the last index value, forwards, fixings and settlements
  that changed;
- one **release end** marker.

Every agent's order moves the stream (Option-Chain-OrderBook-Backend.md,
the requote gap): the deltas come from `CoreOutput::Level`, which the
core emits for every book mutation whatever its owner (agents, sessions,
liquidation, expiry and session close cancels; CORE 17 item 6). The hub
does not filter by owner, and the replica check of I21 would catch a
missing delta.

**Two times.** Every released message carries `feedSeq` (the release's
`seq`) and **`releaseT`**, the simulated instant of the class 4
`FeedRelease` (section 6.2): when the feed saw it. A message that comes
from one output also carries **`eventT`**, the `t` of the core input
that produced it: a trade, a mark, a funding record, an index value, a
forward, a fixing, a settlement, a status change and a definition. A
book delta can merge levels of several inputs, so it carries only
`releaseT`.

**Sequences.** Three counters per feed, all hub state, never recorded:

- `instSeq`: per (feed, instrument), for the instrument's market
  messages: book delta, trade, mark, funding. A new instrument's
  `instSeq` is 0 at its definition, and **a definition implies an
  empty book at `instSeq` 0**: a subscriber under scope `All` applies
  the first delta of a new listing (`instSeq` 1) with no snapshot;
- `defSeq`: per feed, for definitions and status changes of every
  instrument, so a `Definitions` subscriber, which gets no deltas, sees
  no false gap;
- `refSeq`: per feed, for the messages that belong to no instrument
  (index, forward, fixing, settlement).

They count messages, not core inputs, so they depend on the feed's
release schedule (taped through `t` and the feed's `LAT_MD` stream) and
not on subscribers. The client's state at the release end of
`feedSeq = s` equals the feed view at `s`, which is what I21 tests.

**Snapshots (I19).** A snapshot is the view at the last release the hub
has processed, never the at-commit replica: a book snapshot (full
depth, the instrument's `instSeq`, `feedSeq`), a reference snapshot
(index, forwards, open fixings, `refSeq`), and the instrument list
(`defSeq`). The hub is one thread and serves a subscribe between two
releases, so a snapshot and the deltas after it are consistent: the
first message a new subscriber gets for an instrument has
`instSeq = snapshot + 1`.

**Queries at a release boundary.** REST queries and account view
snapshots are served the same way: the `xynthex-ws` handler sends the
hub a request on a bounded channel (full, or no answer within
`hub_answer_timeout`: REST answers HTTP 503 and WS sends `error`
`IngressFull:hub` then closes, since a WS connection has no HTTP status
after the upgrade; nothing else happens; once the run is over, from the
`sealing` phase on or once a seal is seen, the reason is
`RunEnded:sealing` or `RunEnded` instead, section 13.8.2), the hub
answers it between two releases from its feed view,
and the answer carries the `feedSeq` and `releaseT` it is current to.
No query reads hub state from another thread.

**Instrument definitions.** A definition carries the ECON 3.1 fields:
`instrument`, `symbol`, `kind` (`Spot`, `Future`, `Perpetual`,
`Option`), underlying, quote and settlement currency, `contractSize`,
`tick`, `lot` (published `Decimal`s, as in the spec; the lot is in
units of the underlying for spot and in contracts otherwise),
`minQty` and `maxQty` (lots), `feeSchedule`, and for dated instruments
`expiry`, `listingTime`; for options `strike` (the `Decimal` price the
symbol encodes) and `putCall`. WS and REST definitions of a dated
instrument also carry `settlementWindow` (ns, XM8-16): the instrument
settles in cash at the index TWAP of the fixings in
`(T - settlementWindow, T]` (ECON 7).
Initial listings come from the manifest
specs; later ones from the `Listed` outputs, released like any output.
An expired instrument stays in the list with that status for the run
(ids are never reused), so a client can still read its last trades and
settlement.

**Simulated time only.** No market data message carries a wall time,
except `RunStatus` (13.4), whose `lagNs` is a wall duration shown apart
(XM4-18) and labelled as such.

**Which feed a connection reads.** Each external account declares its
`feed` (section 7.1). Every connection authenticated as that account,
order entry or market data, SBE or WS or REST, reads that feed's
released view only, so a client cannot pick a faster feed than its
account's. The operator token reads `operator_feed` (section 7.2).

### 13.3 Units on every wire (the wire unit contract)

One contract for SBE, WS and REST, after plan edge rule 5, ECON 2.1 and
ADR 0015 decision 5:

| Quantity | Core type | SBE | JSON (WS, REST) |
|---|---|---|---|
| price | `Ticks(u128)` | composite `Ticks128 { lo: uint64, hi: uint64 }` | decimal digit string |
| quantity | `Lots(u64)` | `uint64` | decimal digit string |
| position | lots, `i64` | `int64` | signed decimal digit string |
| cash amount | quanta, `i128` | composite `Quanta128 { lo: uint64, hi: int64 }` | signed decimal digit string |
| published value (index, mark, forward, fixing, settlement, funding rate, `contractSize`, `tick`, `lot`, `strike`) | `Decimal` | composite `Dec128 { lo: uint64, hi: int64, scale: uint8 }`: the signed mantissa and the scale, exactly as `rust_decimal` holds them | canonical decimal string, as published (no trailing zero added or removed) |
| simulated time | `SimTime(u64)` ns | `uint64` | decimal digit string |
| ids: `Seq`, `OrderId`, `ClOrdId`, `TradeId`, `acctSeq`, `instSeq`, `defSeq`, `refSeq`, `reqRef` | `u64` | `uint64` | decimal digit string |
| `InstrumentId`, `AccountId`, `SessionId` | `u32` | `uint32` | number (exact below 2^53) |

No binary float on any wire. A `Decimal` is never converted to or from a
float at the edge: SBE copies its mantissa and scale; JSON uses its
`Display` and `FromStr`. The 128 bit composites exist because SBE 1.0
and IronSBE have no 128 bit primitive (`PrimitiveType` stops at
`Uint64`); two plain primitive members stay inside reuse item 1.

**The frontend's one conversion site (plan XM4-17).** The client keeps
every value above as received (`bigint` under branded types, or a
branded decimal string; ADR 0015 decision 5) and converts in one
`units` module only:

- display: `price = ticks * tick`, `quantity = lots * lot`, by exact
  `bigint` scaling with the instrument definition's `tick` and `lot`;
- entry: ticket text to ticks and lots by the inverse scaling; text that
  is not a whole number of ticks or lots is refused before sending;
- published values are shown as published and never recomputed (ECON
  2.2 rule 3). There is no derived P&L display in X-M4 (13.8.4).

The `units` module has golden vectors shared with `xynthex-ws`: the
same JSON fixtures decode in Rust and in TypeScript to the same values
(ADR 0015 decision 6).

### 13.4 Market data messages

Each message is listed once, with its SBE template id. SBE (13.5) and
JSON (13.8) carry the same fields under the same names (camelCase in
JSON). Every released message also carries `feedSeq` and `releaseT`
(13.2), not repeated in the table. So do the snapshot and list messages
sent on subscribe (`BookSnapshot`, `RefSnapshot`, and the
`InstrumentDefinition` and `InstrumentStatus` of a list): they carry the
`feedSeq` and `releaseT` of the release whose view they come from.

| Id | Message | Fields | When |
|---|---|---|---|
| 1 | **`MdLogon`** | `token` (data) | client, first frame (13.5.1) |
| 2 | **`MdLogonAck`** | `feed`, `protocolVersion`, `heartbeatMs`, `snapshotPartLevels`, `cashDecimals`, `xyzQuantum` | answer to 1 |
| 3 | **`MdLogonReject`** | `reason` | answer to 1, then close |
| 4 | **`Subscribe`** | `requestId`, `scope`, since version 6 `orders` (0 or 1: `BookOrders` too, ADR 0032), group `instruments { instrument }` | client |
| 5 | **`Unsubscribe`** | `requestId`, `scope`, group `instruments { instrument }` | client |
| 6 | **`SubscribeAck`** | `requestId` | answer to 4 or 5 |
| 7 | **`SubscribeReject`** | `requestId`, `reason`, `instrument` | answer to 4, an id not in the feed |
| 8 | **`InstrumentDefinition`** | `defSeq`, `eventT`, `instrument`, `symbol`, `kind`, `underlying`, `quote`, `settlement`, `contractSize`, `tick`, `lot`, `minQty`, `maxQty`, `feeSchedule`, `expiry` (0: none), `listingTime` (0: initial listing), `strike` (0 with scale 0: none), `putCall` (`None`, `Call`, `Put`), `status` | on subscribe to `Definitions` or `All` or an instrument; on a release that lists one |
| 9 | **`InstrumentStatus`** | `defSeq`, `eventT`, `instrument`, `status` | on a release with a status change |
| 10 | **`BookSnapshot`** | `instrument`, `instSeq`, `part`, `lastPart`, group `levels { side, price, qty }` best first per side | on subscribe; on resync |
| 11 | **`BookDelta`** | `instrument`, `instSeq`, `part`, `lastPart` (SBE only), group `levels { side, price, qty }`, `qty` the resulting level quantity, 0 removes (also a level the client never had: 13.2) | on a release that changed the book |
| 12 | **`Trade`** | `instrument`, `instSeq`, `eventT`, `tradeId`, `price`, `qty`, `takerSide` | one per trade of a released input |
| 13 | **`Mark`** | `instrument`, `instSeq`, `eventT`, `value`, `openInterest` (XM8-14, optional) | on a release with a new mark, or with a new open interest (then the last mark again) |
| 14 | **`FundingRate`** | `instrument`, `instSeq`, `eventT`, `rate`, `premium`, `interest`, `mark` | on a release with a funding record (perpetual) |
| 15 | **`IndexValue`** | `refSeq`, `eventT`, `value`, `stale` | on a release with an index update |
| 16 | **`OptionForward`** | `refSeq`, `eventT`, `expiry`, `value` | on a release with a forward |
| 17 | **`Fixing`** | `refSeq`, `eventT`, `expiry`, `k`, `value` | on a release with a TWAP sample |
| 18 | **`Settlement`** | `refSeq`, `eventT`, `expiry`, `price` | on a release with an expiry |
| 19 | **`RefSnapshot`** | `refSeq`, the last index value with its `eventT` and `stale`, group `forwards { expiry, eventT, value }`, group `fixings { expiry, k, value }` | on subscribe to `Reference` |
| 20 | **`ReleaseEnd`** | (the common fields only) | after the messages of each release that sent any |
| 21 | **`Heartbeat`** | `feedSeq` and `releaseT` of the last release | every `heartbeat_ms` of wall time with no other message |
| 22 | **`RunStatus`** | `k`, `lagNs`, `lateCount`, `sealed` | each status notice of section 3.3; `lagNs` is wall time, never shown as simulated time. The WS form adds the run's phase and times (13.8.2) |
| 23 | **`RunEnded`** | `feedSeq` of the last release | after `Sealed` (section 6.4), then the connection closes |
| 24 | **`DefinitionsEnd`** | `requestId`, `defSeq` (the list's counter) | after the instrument list sent for a `Definitions` or `All` subscription, before any later definition or status |
| 25 | **`BookOrders`** (version 6, ADR 0032) | `instrument`, `instSeq`, `part`, `lastPart`, group `orders { side, price, orderId, qty }`: one row per order, a level's rows together and in queue order. The queues of the levels of the `BookSnapshot` or `BookDelta` with the same `instSeq`, which they replace; a level with no row is empty | after each of those messages' last part, for a subscription with `orders` 1 |

A book snapshot is split in parts of at most `snapshot_part_levels`
levels, so a frame stays below the transport's 64 KiB frame limit (a
2,048 level part is about 51 KB) and a group below the 65,535 entries of
the 4 byte group header; the client applies the parts in order and the
book is valid at `lastPart`. On SBE a `BookDelta` with more levels than
that is split the same way (XM4-13): every part carries the delta's
`instSeq` and release, part 0 moves the client's `instSeq`, the next
parts follow in order, and the book is valid at `lastPart`. A message
the server generates never closes a connection for its size.

**The end of the instrument list.** A `Definitions` or `All`
subscription gets the list as definitions and status, then
`DefinitionsEnd { requestId, defSeq }`. The scope is `syncing` until it
and `live` from it; `defSeq` contiguity (13.7) is checked from its
`defSeq` on. A definition or status of the list carries a `defSeq` at
most the end's. After the end, a status with a `defSeq` at or below the
one held is old and dropped, while a definition at or below it is
applied again without moving the counter (a definition is full state,
and an `Instruments` subscription re-sends it). A definition sent in a list, or
re-sent for an `Instruments` subscription, carries the `defSeq` of the
instrument's last definition or status change, never its original one,
so it is never older than a status the client already holds for it. A
client clears its per instrument `defSeq` guard when the connection is
lost: the list sent after a reconnect is authoritative.

**Operating condition.** The list of a `Definitions` or `All`
subscription is queued in one go, and expired instruments stay in it
for the run (ids are never reused), so the list must fit the outbound
queue (8,192 messages, section 8.3). At X-M4 run lengths (about 650
listed instruments and the rolls of a run) it does; a run whose
listings approach the queue size needs a larger outbound queue or a
paged list, which a later slice would add.

**The scale of cash amounts.** An amount in quanta (13.3) is a count of
`c_q = 10^-cashDecimals` USDC (ECON 2.1; one cash quantum for the run,
part of the manifest), or, for the collateral view's `xyz`, of the
`xyzQuantum` base quantum (the spot lot, ECON 2.1), a published
`Decimal`. Both are run constants, so they travel once per connection:
in `MdLogonAck` and the WS `welcome`, and in `SessionInfo` (110) for an
SBE order entry session, whose `AdlClose.cash` is in quanta. FIX needs
the same once per session for its quanta tags (12.6, `AdlCash`); that
line is section 12's.

### 13.5 The SBE schema

One Xynthex schema, `xynthex-sbe/schema/xynthex.xml`, generated in
`build.rs` by `ironsbe-codegen` 0.8.0 (plan XM4-13). `build.rs` calls
`ironsbe_schema::validation::validate_schema` itself before generating, since
`generate_from_xml` does not. The schema stays inside IronSBE.md reuse
item 1, and so needs none of IronSBE.md issues 1 to 3:

- SBE 1.0 namespace; `byteOrder="littleEndian"` (the only order the
  codegen emits);
- the standard 8 byte `messageHeader` (`blockLength`, `templateId`,
  `schemaId`, `version`, all `uint16`) and the 4 byte
  `groupSizeEncoding` (`blockLength`, `numInGroup`, `uint16`), the two
  the codegen hard codes;
- composites of plain primitive members only (`Ticks128`, `Quanta128`,
  `Dec128`; 13.3); no constant member, no nested composite, no `ref`.
  No IronSBE test compiles a composite used as a field, so the XM4-13
  round trip covers it;
- no field with `presence="optional"` or `"constant"`, since the codegen
  ignores presence: a missing value is an explicit sentinel named in
  13.4 (`expiry = 0`, `putCall = None`);
- **no SBE `<enum>` type at all.** IronSBE 0.8.0 maps a wire value that
  is not declared to the first variant, with no error
  (`ironsbe-codegen/src/rust/enums.rs`, "Default to first variant for
  unknown values"), so a `NewOrder` with `side = 7` would decode as a
  real side and be taped. Every enumerated field (`side`, `ordType`,
  `tif`, `by`, `cod`, `scope`, `kind`, `putCall`, `status`, `liquidity`,
  `terminal`, `cancelReason`, `state`, `outcome`, `closeReason`) is a
  plain `uint8`, and `reason` a plain `uint16`; their values are listed
  in this section and in 13.1. **Inbound**, the edge maps each one by
  hand and answers a value it does not list with an edge reject (the
  S1 name of the field: `InvalidPrice`, `InvalidQuantity`, or
  `Unsupported` for every other field), untaped. **Outbound**, a client
  must treat a value it does not know as unknown: keep the number, show
  it as such, and never map it to a default. Values are only appended,
  and an appended value comes with a schema `version` bump, so a client
  can tell from the header that it may see one;
- fixed `char` arrays for short text (`symbol: char[32]`, currencies
  `char[8]`), and `<data>` with a `uint16` length for credentials,
  tokens and reject text only;
- `schemaId` 22617 (0x5859; the parser reads the attribute as a decimal
  number) and `version` 6. Version 2 (XM8-14) added `Fill.fee` and
  `Mark.openInterest` with its presence flag, both `sinceVersion` 2; a
  version 1 reader strides over them by the block length. Version 3
  (XM8-15b) adds the trigger templates, 105 and 106 inbound and 125 to
  129 outbound (13.6.3, 13.6.4), all `sinceVersion` 3: the edge refuses a
  105 or 106 whose header names an older version (`EdgeReject`
  `Unsupported`). A client of version 2 never sends one, but it can still
  receive trigger reports of other sessions of its account (the cancels
  of a closing session's triggers go to every live session) and must
  skip template ids it does not know, as SBE requires. Version 4 (issues
  #20 to #22) adds `NewOrder.execInst` and the templates 107 and 130.
  Version 5 (ADR 0028) adds the leg of a hedged account: two bits of
  `execInst`, `positionSide` at the end of `PlaceTrigger` and of the
  reports 111 to 117, 122 and 125, and `TriggerRejected.reason` 8; and
  `OrderDone.reqRef` and `reqSession`. Version 6 (ADR 0031) adds
  `displayQty` at the end of `NewOrder` and of `OrderAccepted`, and (ADR 0032)
  `Subscribe.orders` and `BookOrders` (25). The edge takes the leg's bits from
  a header of version 5 or later only, so an older client's frame means
  what it did. The server writes the current version in every header, and
  an older client reads its own fields where they were, striding by the
  wire's block length. A change adds fields with `sinceVersion` at
  the end of a block, or adds templates; IronSBE honours `sinceVersion`
  for fields only (not for groups or var data) and strides by the wire
  block length. A removal or re-layout is a new `schemaId`.

**Market data values (XM4-13).** Each enumerated `uint8` of 13.4 is
numbered from 0 in the order this document lists it: `scope` 0
`Instruments`, 1 `All`, 2 `Reference`, 3 `Definitions`; a level's `side`
and `takerSide` 0 bid (buy), 1 ask (sell); `kind` 0 `Spot`, 1 `Future`,
2 `Perpetual`, 3 `Option`; `putCall` 0 `None`, 1 `Call`, 2 `Put`;
`status` 0 `Active`, 1 `Halted`, 2 `Settling`, 3 `Expired`; `lastPart`,
`stale`, `sealed` and `hasIndex` 0 or 1. `RefSnapshot` carries
`hasIndex` (0: no index yet, and the index fields are zero). A
`Subscribe` or `Unsubscribe` whose `scope` is not listed, or a `Subscribe`
whose `orders` is not 0 or 1, closes the connection (market data has no
edge reject). The schema states every
field's `offset` and every message's and group's `blockLength`:
IronSBE 0.8.0 validates them only when declared.

Template ids: market data 1 to 99 (13.4), order entry 100 to 199
(13.6). The FIXP session messages are IronFix's own schema (id 2748);
`FixpConnection::send` refuses a payload that names it, so the two
schemas cannot be mixed up.

Decoders are IronSBE's panic free generated readers, reached through
`decode()` (which checks template id, schema id and block length), not
`wrap()` (reuse item 2). A frame that fails to decode is an edge reject
on order entry (the S1 name of the bad field, or `Unsupported` for an
unknown template) and a closed connection on market data, never an
ingress item.

#### 13.5.1 SBE market data transport (D11)

**Decision D11 (a), with one precision.** Framed TCP from the IronSBE
0.8.0 tokio TCP transport, 4 byte little endian length prefix
(`ironsbe-transport` `tcp/framing.rs`, 64 KiB default frame limit,
enforced before allocation), snapshot on subscribe; no multicast
(IronSBE has no multicast publisher and no packet layer: IronSBE.md
issue 7 stays unneeded).

Departure: connections are IronSBE's `TcpConnection` (the
`ironsbe-transport` implementation of its `Connection` trait), accepted
by the accept loop of 13 and driven by `xynthex-sbe`'s own task per
connection, not by `ironsbe-server`'s `Server`. Reason, from the source
at `d769d1d`: `ironsbe-server` queues each session's outbound frames on
a `tokio::sync::mpsc::unbounded_channel` (`builder.rs:335`), and
`ServerHandle::send_to` is fire and forget (and drops a frame silently
when its control channel is full). A stalled reader then grows that
queue without bound and the hub cannot see it, so the slow consumer
policy of section 8.3 (a bounded outbound queue, drop on full) cannot be
enforced. `TcpConnection::send` is awaited, so a per connection task
that drains the hub's bounded queue into it sees a stalled socket as a
full queue. The framing, codecs and transport are IronSBE's either way.
`TcpConnection::from_framed` needs a real `TcpStream` and IronSBE ships
no in memory transport, so XM4-13 writes the connection task generic
over the `Connection` trait and drives it in tests with an in memory
implementation, and runs the end to end publisher tests on loopback.
Upstream gap, stated: a bounded outbound queue, or a queue depth or full
signal, on `ironsbe-server` (suggested as a new IronSBE issue; not
needed by X-M4).

Connection protocol, all frames SBE (ids in 13.4):

1. client: `MdLogon`; the server answers `MdLogonAck` or
   `MdLogonReject` (`NotAuthorized`) and closes. Nothing is read before
   the logon (section 7.2), and a connection with no logon within
   `auth_timeout` is closed; the token's account feed binds the
   connection (13.2);
2. client: `Subscribe`, `scope` one of `Instruments` (the listed ids),
   `All` (every instrument of the feed, later listings included),
   `Reference`, `Definitions` (definitions and status only). The server
   answers `SubscribeAck`, then the snapshots: the instrument list for
   `Definitions` and `All`, closed by `DefinitionsEnd`, per instrument
   its definition and book snapshot, the `RefSnapshot` for
   `Reference`; or `SubscribeReject`
   for an id not in the feed;
3. `Unsubscribe`, answered by `SubscribeAck`;

**How the edge serves a subscription (XM4-13).** The connection keeps no
copy of the view. For each `Subscribe` it asks the hub for its released
view (`HubRequest::View`, a release boundary `H`, I19) and writes the
snapshot from it, a bounded step at a time; the releases up to `H` still
in the connection's queue are already in that snapshot, so the new
subscription skips them, and a release that arrives while the snapshot is
written is held and sent after it. The first message per instrument after
a snapshot has `instSeq = snapshot + 1`. The edge limits are those of WS
(13.8): the logon deadline counts from accept, frames over `max_frame`
(64 KiB) close the connection, a write past `write_timeout` closes it,
connections over `max_connections` are closed at accept, and a closed
connection sends `HubRequest::Unsubscribe`. A refused hub subscription is
`MdLogonReject` with `SessionLimit` (feed full), `Unsupported` (unknown
feed), `IngressFull` (full request queue, no answer within
`hub_answer_timeout`, or a hub gone mid run) or 26 `RunEnded` (the hub is
gone or did not answer once the driver's run ended, a flag `serve` sets at
the seal notice before the hub reads it; XM8-BE1): SBE carries the S1 number
only, so the WS suffix is not on this wire;
4. the server sends the released messages; `Heartbeat` when idle;
   `RunEnded` then close at the seal.

A full outbound queue drops the connection (section 8.3); the client
reconnects and subscribes again, which is the resync path of 13.7.

### 13.6 SBE order entry over FIXP (D3 (b), slice XM4-13b)

The session layer is IronFix's `FixpAcceptor` (`ironfix-engine` 0.5.2,
feature `fixp`; `ironfix-fixp` 0.5.2 is on `ironsbe-core` 0.8, which
closes IronSBE.md issue 12) over SOFH framing. The application messages are the order entry templates of
the Xynthex schema, sent as SOFH encoding `SbeV1LittleEndian`.
`xynthex-sbe` implements `FixpApplication` and runs `FixpAcceptor` on
each stream its accept loop admits (13), with `fixp_max_message` as the
frame ceiling, so an unauthenticated peer cannot make the driver read
1 MiB frames before Negotiate. The engine's own `serve` has no connection
cap, so the edge accepts and calls `accept_stream` per admitted stream;
`handshake_timeout` is `auth_timeout`, and the engine's write timeout is
the edge's `write_timeout`.

**As built (XM4-13b).** The wire values not numbered above follow the
design order from 0: `closeReason` 0 `Logout`, 1 `Disconnect`, 2
`HeartbeatTimeout`, 3 `SlowConsumer`, 4 `Operator`; `cancelReason` as
13.1; `terminal`, `liquidity`, `state`, `atMark` and `replayed` as listed
in 13.6.4. Template 124 is named `OrderRunEnded` in the schema (the
market data `RunEnded` is template 23; names must be unique), and its
`feedSeq` is 0 (an order session reads no feed). A client Terminate
waits until the session has no command in flight and every command it
pushed has had a report back (its `reqRef`), or `close_drain`: a command
leaves `in_flight` at its dispatch, but its outputs are routed at its
commit. Open item: the `EdgeReject RunEnded` for admitted and
undispatched items at the seal (13.6.4) needs the ingress's list per
session, which the gateway does not expose yet; the edge sends
`RunEnded` (124) then Terminate.

#### 13.6.1 What the upstream acceptor provides, and what it does not

From IronFix v0.5.1:

- Negotiate and Establish are decided by the application
  (`on_negotiate`, `on_establish`), each in its own task bounded by
  `handshake_timeout` (default 10 s). When the deadline lapses or the
  peer disconnects first, the task is **aborted**, the peer gets
  NegotiationReject or EstablishmentReject, and the transport is
  closed; the application is not told. Any bookkeeping of a pending
  open therefore lives in the registry, not in the task (section 5.2
  step 8);
- credentials are opaque bytes in both Negotiate and Establish; their
  format is the application's;
- flows `Recoverable`, `Idempotent`, `Unsequenced`, `None`. On a
  Recoverable server flow the driver keeps the last
  `retransmit_capacity` sent messages (default 10,000) and answers a
  client `RetransmitRequest` itself, up to `max_retransmit_count`
  (default 1,000) per request. On an Idempotent client flow a gap is
  reported with `NotApplied` and the session continues; a sequence
  number lower than expected is a protocol violation and terminates
  the session (`ironfix-fixp` `session.rs`);
- keepalive (`Sequence`, `UnsequencedHeartbeat`) and its lapse
  (`Event::KeepaliveLapsed`), Terminate, `on_event` and `on_closed`.
  `on_closed` carries no reason, and it is called also for a transport
  that never reached `on_established`;
- **not provided: re-establishing a FIXP session on a new transport.**
  The acceptor forgets a session whose transport closed without
  finalization and refuses a later Establish of it with `Unnegotiated`
  (`fixp/acceptor.rs`, type comment). A FIXP session therefore lives
  for one transport, and its sequence numbers restart with the next
  Negotiate;
- **not provided: cancel on disconnect** as a session field. FIXP 1.1
  has none; the Xynthex application carries the request in its
  credentials (13.6.2) and the core applies it (section 5.5).

#### 13.6.2 Negotiate and Establish

**Credentials.** The credentials bytes, in Negotiate and in every
Establish, are one SBE message of the Xynthex schema,
**`Credentials { account: uint32, cod: uint8, secret: data }`**
(template 100), `cod` one of 0 `AccountDefault`, 1 `On`, 2 `Off`.
`secret` is the account's `sbe_secret` (13), compared in constant time,
never logged and never recorded.

**Negotiate** (`on_negotiate`). Accepted when the credentials decode,
the account is a declared external account with an `sbe_secret`, the
secret matches, and the client flow is `Idempotent` (recommended) or
`Unsequenced`. The server flow is `Recoverable`. Otherwise
NegotiationReject `Credentials` (bad credentials, unknown or non
external account) or `FlowTypeNotSupported` (any other client flow).
Negotiate pushes nothing.

**Establish** (`on_establish`):

1. the credentials must name the same account as the Negotiate, or the
   answer is EstablishmentReject `Credentials`;
2. the registry checks the account's `max_sessions` (section 5.2 step
   2); over it, EstablishmentReject `Unspecified` with reason text
   `SessionLimit`, untaped;
3. the registry records a pending open bound to this connection, and the
   edge pushes `SessionOpen { account, cancel_on_disconnect }`, the
   flag being the account default for `AccountDefault`, else the
   client's `On` or `Off` (section 7.1);
4. `on_establish` awaits the hub's pairing of the open (section 5.2 step
   6). On `SessionOpened { session }` it returns `Accept`: the
   EstablishmentAck completes the logon, and the first application
   message the server sends on the flow is `SessionInfo` (13.6.4). On
   `SessionOpenRejected { reason }` it returns EstablishmentReject
   `Unspecified` with the S1 name of the reason as text;
5. if the task is aborted first (13.6.1), the registry still holds the
   pending open; when its `SessionOpened` arrives and the connection is
   gone, it closes the session as a dead pending open (section 5.2 step
   8). The operating condition of section 5.2 (review R6) applies: the
   client's handshake timeout must exceed the expected lag, and `serve`
   sets `handshake_timeout` from the gateway configuration.

An Establish arrives once per transport (13.6.1), so one FIXP
connection is exactly one `SessionId`.

#### 13.6.3 Application messages, client to server

Each accepted application message becomes exactly one ingress item,
except a `ReportReplayRequest` (none) and an edge reject (none).

| Id | Template | Fields | Ingress item |
|---|---|---|---|
| 101 | **`NewOrder`** | `clOrdId`, `instrument`, `side` (0 `Buy`, 1 `Sell`), `qty`, `ordType` (0 `Limit`, 1 `Market`), `price` (`Ticks128`; must be 0 for market), `tif` (0 `Gtc`, 1 `Ioc`, 2 `Fok`; ignored for market); since version 4, `execInst` (`uint8`, block length 40: bit 0 post only, bit 1 reduce only; since version 5 bit 2 (value 4) the long leg and bit 3 (value 8) the short one, ADR 0028; both legs, any other bit, or a leg's bit under an older header `Unsupported`). A frame of version 3 or older (block length 39) has no flag. Since version 6 `displayQty` (`uint64`, block length 48): the lots an iceberg order shows at a time, 0 for an order that shows whole (ADR 0031) | `Command(New(NewOrder { owner: Session(s), account, flags, .. }))` |
| 102 | **`CancelOrder`** | `by` (0 `OrderId`, 1 `ClOrdId`), `orderId`, `clOrdId` | `Command(Cancel(CancelOrder { owner: Session(s), order }))`, the order resolved by S5 |
| 103 | **`ReplaceOrder`** | `by`, `orderId`, `clOrdId`, `price`, `qty` | `Command(Replace(ReplaceOrder { .. }))`, own orders only |
| 104 | **`ReportReplayRequest`** | `from` (`acctSeq`) | none: served by the hub's account store (S7) |
| 105 | **`PlaceTrigger`** (since version 3) | `clOrdId`, `instrument`, `side`, `qty`, `source` (0 `Last`, 1 `Mark`, 2 `Index`), `op` (0 `AtOrAbove`, 1 `AtOrBelow`), `level` (`Ticks128`, not 0), `ordType` (0 `Limit`, 1 `Market`: the child), `price` (`Ticks128`; must be 0 for market, not 0 for limit), `tif` (as `NewOrder`; ignored for market), `reduceOnly` (0 or 1), `oco` (`uint64`, 0 for none); since version 5, `positionSide` (`uint8`, block length 67: 0 no leg, 1 long, 2 short; any other value `Unsupported`) | `Trigger(Place(PlaceTrigger { owner: Session(s), account, .. }))` (core-sequencer 8.3.5) |
| 106 | **`CancelTrigger`** (since version 3) | `clOrdId` (the trigger's) | `Trigger(Cancel(CancelTrigger { owner: Session(s), account, .. }))` |
| 107 | **`MassCancel`** (since version 4, issue #22) | `scope` (0 every instrument, 1 `instrument` only), `instrument`, `side` (0 `Buy`, 1 `Sell`, 2 both), `triggers` (0 or 1: also the open triggers) | `Command(MassCancel(MassCancel { owner: Session(s), account, instrument, side, triggers }))`, own orders only |

Owner, session and account come from the session's `IngressHandle`,
never from the message (section 4.1). A limit with price 0 is passed
through: the core rejects it (`ZeroPrice`, taped). Every enumerated
field is checked by hand (13.5). The FIXP inbound sequence number is the
message's request reference **`reqRef`** (0 on an Unsequenced flow); it
goes to `diag/gateway.jsonl` under the item's `trace`, and back to the
client in an `EdgeReject` and in the response reports of 13.6.4.

**Cancel or replace by `ClOrdId`: the window before `Accepted`.** The
edge resolves a `ClOrdId` from the session's own map, which learns an
order from its first report (`OrderAccepted`) and drops it at a terminal
one (filled, cancelled), so the map holds the session's live orders only.
A `CancelOrder` or `ReplaceOrder` by `ClOrdId` sent after its `NewOrder`
but before that order's `OrderAccepted` has reached the edge finds no
entry: the edge answers `EdgeReject` `UnknownOrderRef`, nothing is taped,
and the order is not cancelled. The same holds for a `ClOrdId` whose
order has ended. A client that must cancel at once waits for the
`OrderAccepted` (or cancels by the `OrderId` it carries); by `OrderId`
there is no such window, the core resolves it.

#### 13.6.4 Application messages, server to client

One message per output routed to the session (section 6.3, S6), in
output order, rendered from its S7 store record
`{ acct_seq, seq, index, t, output, owner_session, requesting_session,
request_ref, as_of }` alone. The wire names are `acctSeq` (`acct_seq`),
`seq`, `index`, `t`, `session` (`owner_session`), `reqRef` (the SBE or
WS part of `request_ref`) and the `as_of` fields below. Each stored
report carries `acctSeq`, `seq`, `index` (the output's index in its
input, so `(seq, index)` is the `ExecId` on every report), `t`,
`session` (the owner) and `replayed` (13.1). A report on an order
(templates 111 to 117) also carries the record's as-of fields:
`orderId`, `clOrdId`, `instrument`, `side`, `cumQty` (lots), `cumCash`
(`Quanta128`), `leaves` and `status` (0 `New`, 1 `PartiallyFilled`,
2 `Filled`, 3 `Cancelled`, 4 `Rejected`, 5 `Replaced`): S7's `as_of`,
the order's state just after that output. Since version 5 they end with
`positionSide` (`uint8`: 0 no leg, 1 long, 2 short; ADR 0028), the leg
the order trades; of a refused order, the leg it named. A response (ack, reject,
replace, cancel report or cancel reject) is replayed in its response
form, with the requester's `reqRef` from the record's `request_ref`, to
any session of the account that asks. A response report also carries
`reqSession`, the record's `requesting_session`, since a `reqRef` (a
per transport FIXP number, a per connection WS `reqId`) names a request
only together with the session that sent it; `reqRef` is 0 when the
request came over another dialect (its reference is not an SBE or WS
one). `OrderDone` carries them too, for the request that ended the
order: absent from the JSON form when none did, and in template 114
(since version 5) both 0 then. Only a cancel of that order
(`cancelReason` 0) counts: a mass cancel is answered by its own report
(130) and a failed replace by `ReplaceRejected`, so the `OrderDone` of
those has none. `session` is the record's
`owner_session`: 0 for the venue (a liquidation order, an `AdlClose`),
and the requesting session for a reject on an unknown order, which
carries no order fields (they are 0).
`execIndex` below is `index`.

| Id | Template | From core output | Fields besides the common ones |
|---|---|---|---|
| 110 | **`SessionInfo`** | `SessionOpened` | `session`, `account`, `cod`, `cashDecimals`, `xyzQuantum` |
| 111 | **`OrderAccepted`** | `Accepted` | `orderId`, `clOrdId`, `session` (the owner; 0 for liquidation), `instrument`, `limit`; since version 6 `displayQty`, 0 for an order that shows whole |
| 112 | **`OrderRejected`** | `Rejected` | `clOrdId`, `session`, `instrument`, `side` (from the store record's request reference, S7), `reason`, `subCode`, `text` |
| 113 | **`Fill`** | `Fill` | `execIndex`, `tradeId`, `orderId`, `session`, `instrument`, `side`, `liquidity` (0 `Maker`, 1 `Taker`), `price`, `qty`, `leaves`, `fee` (quanta, signed; since version 2) |
| 114 | **`OrderDone`** | `Done` | `orderId`, `session`, `terminal` (0 `Filled`, 1 `Cancelled`), `cancelReason`; since version 5, `reqRef`, `reqSession` |
| 115 | **`OrderReplaced`** | `Replaced` | `orderId`, `session`, `price`, `qty` |
| 116 | **`ReplaceRejected`** | `ReplaceRejected` | `orderId`, `session`, `reason`, `subCode` |
| 117 | **`CancelRejected`** | `CancelRejected` | `orderId`, `session`, `reason` |
| 118 | **`EdgeReject`** | none: an untaped S1 name | `refTemplate`, `reqRef`, `clOrdId`, `orderId`, `reason`, `text`; no `acctSeq` (not in the store) |
| 119 | **`ReplayGap`** | none | `oldest` |
| 120 | **`ReplayComplete`** | none | `through`, `latest` |
| 121 | **`SessionClosed`** | `SessionClosed` | `session`, `closeReason`, `cancelled` |
| 122 | **`AdlClose`** | `AdlClose` | `execIndex`, `instrument`, `side` (of the position before the close, from `as_of`), `lots`, `position` (after the close), `cash` (`Quanta128`, gross, signed), `atMark` (`uint8`, 0 or 1); since version 5, `positionSide` (the leg closed, 0 in one way mode; `position` stays the net one) |
| 123 | **`LiquidationStatus`** | `LiquidationRecord::Started`, `Ended` of the account | `state` (0 started, 1 ended; 0 too after a pass that ends `Open` or `PlanUnavailable`, QA N35), `outcome` (0 none on `Started`, 1 `Recovered`, 2 `Open`, 3 `Uncovered`, 4 `PlanUnavailable`, 5 `ClosedCovered`, 6 `ClosedByAdl`: the core `Outcome` variants) |
| 124 | **`RunEnded`** | `Sealed` notice | `feedSeq` |
| 125 | **`TriggerAccepted`** (since version 3) | `TriggerEvent::Accepted` | response: `reqRef`, `reqSession`; `triggerId`, then the trigger as 105 gave it: `clOrdId`, `instrument`, `side`, `qty`, `source`, `op`, `level`, `ordType`, `price`, `tif`, `reduceOnly`, `oco`; since version 5, `positionSide` |
| 126 | **`TriggerRejected`** (since version 3) | `TriggerEvent::Rejected` | response: `reqRef`, `reqSession`; `clOrdId`, `reason` (0 `UnknownAccount`, 1 `UnknownInstrument`, 2 `Invalid`, 3 `DuplicateClOrdId`, 4 `UnknownTrigger`, 5 `NotOwner`, 6 `Session`, 7 `QuantityOutOfRange`, XM8-18; since version 5, 8 `PositionSide`: a leg named in one way mode or on spot; one missing in hedge mode is 2) |
| 127 | **`TriggerFired`** (since version 3) | `TriggerEvent::Fired` | `triggerId`, `clOrdId` (the child's: the trigger's own, which the child order's reports then carry), `qty` (the child's: a reduce-only child's is clipped to the position) |
| 128 | **`TriggerCancelled`** (since version 3) | `TriggerEvent::Cancelled` | `reqRef` and `reqSession` when it answers a 106 (0 otherwise); `triggerId`, `reason` (0 `Requested`, 1 `Liquidation`, 2 `ReduceOnly`, 3 `Oco`, 4 `Expired`, 5 `SessionClosed`) |
| 129 | **`TriggerDeferred`** (since version 3) | `TriggerEvent::Deferred` | `triggerId`: past the cascade cap, it fires at the next input |
| 130 | **`MassCancelReport`** (since version 4, issue #22) | `MassCancelled`, `MassCancelRejected` | response: `reqRef`, `reqSession`; the request's `scope`, `instrument`, `side`, `triggers`; `outcome` (0 applied, 1 rejected), `orders` and `triggersCancelled` (the counts, after each cancel's own report), `reason` (S1 number on a rejection, `NotOwner`, `SessionNotOpen` or `UnknownInstrument`; 0 when applied, so `outcome` tells it from `UnknownInstrument`, S1 0) |

A trigger report goes to the trigger's owner session (13.8.4 routes the
same way). The SBE edge has no account snapshot, so a client learns its
open triggers from these reports, or from `GET /api/v1/triggers`
(13.8.4).

`session` names the owner session (0 for `Owner::Liquidation`), so a
client of an account with several sessions, after a reconnect, or under
liquidation, sees whose order it is. `AdlClose` has no price: the core's
`AdlFill` carries lots, the position after and gross cash, and dividing
the cash would not be exact (ECON 2.2 rule 4). The full collateral
figures stay in the account view (13.8.4); `LiquidationStatus` only says
that the account entered and left liquidation. Fees and ledger postings
are not order entry messages. Since XM8-14 each fill report carries the
fee the ledger charged that side (`Fill.fee`, quanta, negative for a
rebate); the collateral view's `cash` (13.8.4) holds them as before.

An `EdgeReject` names the request by `refTemplate` and `reqRef`, and by
`clOrdId` and `orderId` as the request gave them (0 when absent), so a
client can match a reject of a cancel by `OrderId`, or one of two
requests in flight. When the run ends, every item of the session that
was admitted and never dispatched (section 4.3) gets an `EdgeReject`
`RunEnded`, then the session gets `RunEnded` (124), then Terminate
(section 6.4).

#### 13.6.5 Terminate, keepalive and the close

| Connection event | FIXP | `SessionClose` reason |
|---|---|---|
| client Terminate | `Event::Terminated` by the peer | `Logout` |
| keepalive lapse | `Event::KeepaliveLapsed` | `HeartbeatTimeout` |
| protocol violation (for example a lower `NextSeqNo`) | `Event::ProtocolViolation`, then Terminate | `Disconnect` |
| transport lost without Terminate | `on_closed` with no earlier end event | `Disconnect` |
| outbound queue full | the edge stops sending, calls `terminate("slow consumer")` | `SlowConsumer` |
| operator closes the session | `terminate("operator")` | `Operator` |
| another logon of the account takes the session over (5.2 step 2a) | `SessionClosed` (121), then `terminate("SessionTakenOver")` | `Logout`, pushed by the registry |
| run sealed | `RunEnded`, then `terminate("run ended")` | none: nothing is dispatched after a stop (section 5.5) |

The close is keyed by connection: the edge pushes the one `SessionClose`
of a connection (I12) only when that connection's own open was accepted
(`SessionOpened` paired with it), when it first observes the end, from
`on_event` or `on_closed`, whichever comes first, and ignores the other.
An `on_closed` for a connection with no accepted open pushes nothing (a
pending open is the registry's, step 5 of 13.6.2). Cancel on disconnect
is the core's, applied to the `SessionClose` by the session's
`cancel_on_disconnect` flag (section 5.5); nothing in FIXP does it.

#### 13.6.6 Sequencing, retransmission and recovery

- **Within one transport.** The server flow is Recoverable. A client
  that sees a gap sends a FIXP `RetransmitRequest`; IronFix answers it
  from its retransmit buffer (13.6.1). Nothing in Xynthex is involved,
  and nothing is pushed. On the Idempotent client flow, Xynthex sees
  each accepted message once; a client resending with a lower sequence
  number ends its own session (13.6.5).
- **Across a reconnect.** The FIXP session ends with its transport
  (13.6.1), so the new connection negotiates a new FIXP session with
  sequence numbers from 1, and gets a new `SessionId` (section 5.6 item
  1). Missed reports are recovered with `ReportReplayRequest` from the
  last `acctSeq` the client applied (S7), served from the account store
  in bounded answers. A FIXP `RetransmitRequest` cannot reach an earlier
  transport's messages, and Xynthex does not try to make it.
- **Inbound idempotence across a reconnect** is the client's: before
  resending an order whose ack it did not see, it replays the account's
  reports and looks for the `ClOrdId` under its old session. A resend
  in the new session is a new order (a new `ClOrdId` space).

This is the reading of section 5.6 item 5 for SBE: FIXP sequence
numbers belong to a FIXP session, and `FixpAcceptor` ends a FIXP session
with its transport, so account level continuity comes from `acctSeq`
and the account store, the same for SBE, FIX and WS. Section 5.6 item 5
is amended accordingly by XM4-02. Upstream gap, stated: re-establishment
of a FIXP session on a new transport (FIXP 1.1 section 4.3) in
`FixpAcceptor`. If a later IronFix release adds it, a slice may map one
FIXP session per account onto successive `SessionId`s; `acctSeq` stays.

#### 13.6.7 What XM4-13b can rely on, and what it waits for

XM4-13b needs the IronFix release that carries IronSBE.md issue 12 (the
FIXP crates on `ironsbe-core` 0.8), as the plan says. Nothing else in
this design needs an upstream change. The two upstream gaps of this
section (13.5.1, 13.6.6) are recorded, not waited for.

### 13.7 Gap detection and resync

The same rules on SBE and WS, after Option-Chain-OrderBook-FrontEnd.md
("Copy") and ADR 0015 decision 2:

- a subscription is `syncing` until its snapshot is applied, then
  `live`; `disconnected` wins over both. A new listing under `All` is
  `live` at its definition, with an empty book at `instSeq` 0 (13.2);
- a delta, trade, mark or funding message is applied only when its
  `instSeq` is the held `instSeq + 1`; one with `instSeq <=` held is a
  duplicate and dropped, except a mark or funding message at the held
  `instSeq` (the last mark and funding rate a WS snapshot sends after
  its book, 13.8.2), which is applied without moving the counter; one with a larger `instSeq` is a gap: the
  client marks the instrument `syncing` and re-subscribes to it, which
  sends a fresh snapshot (from the released view; I19). The same holds
  for `refSeq` and the reference stream, re-subscribed on its scope;
- `defSeq` contiguity is checked only under `Definitions` or `All`,
  which receive every definition and status change of the feed; a gap
  there re-subscribes that scope. Under `Instruments` a subscriber gets
  the status messages of its own instruments only, so it applies a
  status message when its `defSeq` is above the last one held for that
  instrument, and never treats a jump as a gap;
- a delta for an instrument with no snapshot and no definition held is
  dropped;
- a heartbeat missing for three announced intervals marks the stream
  stale; the client reconnects with backoff, jitter and a cap, and
  replays its desired subscription set on every open, so reconnect and
  resync share one path;
- in the first seconds of a run a feed has released nothing yet and its
  view is empty, which does not say that an instrument does not exist
  (QA P49). A WS or SBE subscribe that names instruments waits for the
  first release, and the connection's later requests wait behind it; the
  answer and the snapshots come then. REST answers 503
  `IngressFull:hub` for an instrument, and FIX refuses `IngressFull`
  an order or a security list request, as when the hub does not answer:
  the client asks again. `UnknownInstrument` is only said after a
  release;
- at a run's end the process goes and the next one binds the ports again.
  The FIX and SBE servers close a connection that has sent nothing yet
  with a reset, not a FIN (QA P50): the public venue's TLS proxy dials
  the server before its client has finished the handshake, and on a FIN
  in that window it cannot tell the client, which stayed connected and
  silent until its second write. A client still puts a time limit on its
  logon and connects again;
- the server never sends a gap on a live TCP or WS connection: the hub
  drops a connection instead of dropping a message (section 8.3). A gap
  therefore means a client bug or a server bug, and the resync makes
  the client correct either way.

Trades are deduplicated by `tradeId` across a resync. A snapshot does
not carry trade history; the trade list of the REST query (13.8.3) does.

Resync, subscribe and unsubscribe are hub and edge actions. None of
them pushes an ingress item (section 8.4, D6) **(contract)**.

### 13.8 WS and REST

One HTTP origin served by `xynthex-ws` (plan D1), which also serves the
frontend bundle (ADR 0015 decision 1). JSON in UTF-8; units as 13.3.

#### 13.8.1 WS connection

Path `/ws`. The first client frame is
`{"type":"hello","protocol":1,"token":"..."}`, within `auth_timeout`
of the upgrade or the connection is closed. The server answers
`{"type":"welcome","protocol":1,"feed":..,"heartbeatMs":..,"account":..|null,"runId":"..","cashDecimals":6,"xyzQuantum":"0.001"}`
or `{"type":"error","reason":"NotAuthorized"}` and closes; a protocol
mismatch is `{"type":"error","reason":"Unsupported"}` and close (ADR
0015 decision 6: the client refuses a mismatch too). A later frame the
server cannot read is `error` `Unsupported` with the `id`, `reqId` and
`clOrdId` the frame carries, each only if it can be read. A binary frame is
not read: `error` `Unsupported` with no ids, and as the hello it closes the
connection with 1003. A message or frame over `ws_max_message` closes it with
1009, a text that is not UTF-8 with 1007 and any other frame against RFC 6455
with 1002, each with a short reason; a client that sent one should not send it
again after it reconnects. Nothing is read
before the hello (section 7.2). `account` is the token's account, or
`null` for the operator token. The welcome also carries `cashDecimals`
and `xyzQuantum`, as `MdLogonAck` does (13.4), and, under `serve`, the
run's start instant `startT` and its planned end `endT` (simulated
nanoseconds, digit strings; XM8-BE1). Both are optional: a client keeps
working without them, and an older client ignores them.

Under `serve` the welcome also carries the run's `economics` (XM8-14;
optional, so an older client ignores it), the inputs a client needs to
repeat the ledger's fee and the gate's margin to the quantum (ECON 10.4,
11.2):
`{"fees":{"linear":{"makerBps":"-1","takerBps":"5","basis":"notional"},"option":{"makerBps":"3","takerBps":"3","basis":"underlyingCapped","cap":"0.125"}},"margin":{"rule":"xynthex-scenario-pm/1","imRate":"0.10","mmRate":"0.05","optIm":"0.15","optFloor":"0.10","pm":{"imPriceMoves":[..],"mmPriceMoves":[..],"volMoves":[..],"shortOptionFloorIm":"..","shortOptionFloorMm":"..","linearSpreadFloorIm":"..","linearSpreadFloorMm":".."}}}`.
The fees are one schedule per class (spot, futures and perpetuals share
`linear`), as the run declares them; `basis` is `notional`,
`underlyingCapped` (with `cap`) or `premium`. `margin.rule` names the
run's rule; `pm` is absent under the M2 rule. Every value is a published
decimal. `GET /api/v1/run` answers the same object. The frontend's
pre-trade preview is checked against vectors the venue's own ledger and
gate produce (`frontend/test/vectors/preview.json`).

Every server frame has `type`; every message of 13.4 and 13.6.4 is the
JSON object of its fields with `type` its name in camelCase
(`bookDelta`, `trade`, `orderAccepted`, ...). Book levels are
`{"side":"bid"|"ask","price":"..","qty":".."}`; enumerated fields are
their names as strings, and a client keeps a name it does not know as
unknown and shows it as such, as on SBE (13.5): that includes a level's
`side` and a trade's `takerSide`, which are not decode errors (a client
cannot place a level of an unknown side, so it shows the instrument in
error until a resync). Every `u64` is a decimal digit string (13.3),
including `runStatus.lagNs` and `lateCount`. The request id has one
name in JSON, `id`, in `subscribe`, `unsubscribe`, `subscribed`,
`error` and `definitionsEnd` (the SBE field is `requestId`). `error`
carries `id` when it answers a request and omits it otherwise (a refused
`hello`). A refused `subscribe` may also carry `instrument`,
the id it refuses (as SBE `SubscribeReject` does); a client that
subscribed a batch then retries the others, and with no `instrument`
it retries the batch one id at a time.

**Two connections in the frontend.** A WS connection has one outbound
queue, so a browser tab too slow for market data would close an order
session on it (`SlowConsumer`, and cancel on disconnect). The frontend
therefore opens one WS connection for market data and a second one for
its order session and account view (XM4-17, XM4-19). The protocol allows
both on one connection for other clients, and states the risk.

#### 13.8.2 WS market data

- `{"type":"subscribe","id":n,"scope":"instruments","instruments":[..]}`,
  scopes as 13.5.1 (`instruments`, `all`, `reference`, `definitions`),
  answered by `subscribed` or `error` with the request `id`, then the
  snapshots, written as they are rendered (one instrument's book at a
  time; after an instrument's last `bookSnapshot` part, its last `mark`
  and `fundingRate` the view holds, each at the snapshot's `instSeq`, so
  a perpetual shows its funding rate before the next funding event); the `instruments` list is deduplicated, and one longer than the
  feed's instrument count is refused `Unsupported:instruments`;
- with `"greeks":true` (scopes `instruments` and `all`; ADR 0024 section
  7) every `mark` of an option, live or after a book snapshot, carries
  `"greeks":{"forward":"..","iv":"..","delta":"..","gamma":"..","vega":"..","theta":".."}`
  per unit of the underlying, computed at that mark on the connection's
  task as REST's `unit` (13.8.4); `iv` is absent when no volatility
  prices the mark. The last `subscribe` of an instrument decides. With
  `definitions` or `reference` it is `error` `Unsupported:greeks`;
- with `"orders":true` (same scopes; ADR 0032) every level of a
  `bookSnapshot` or `bookDelta` carries `"orders":[{"orderId":"..","qty":".."}]`,
  the level's whole queue, first to trade first, empty for a level that
  emptied; the quantities sum to the level's `qty`. The last `subscribe` of
  an instrument decides. With `definitions` or `reference` it is `error`
  `Unsupported:orders`;
- `unsubscribe` likewise;
- `heartbeat`, `runStatus` and `runEnded` as 13.4. After `runEnded` the
  server closes with 1001, `the run is over`.

**Predicted funding (QA item 10).** A funding record exists only at a
funding instant, every `H` (8 h by default, ECON 15.3), so a run shorter
than `H`, as a live run of the `seconds` preset (20 minutes) that reaches no
funding instant, publishes none
and a perpetual had no rate to show. Under `serve` the edge knows the
run's funding terms (the venue's `FundingParams` and its first funding
instant, `RFullConfig::first_funding`, the one the scheduler arms; for
the `seconds` and `short` presets on the epoch grid of `H`, 00:00, 08:00
and 16:00 UTC, so across runs that continue the simulated clock the next
instant stays put; one that falls on a run's end is paid one second into
the next run, which starts on it, and announced so there; ECON 15.3 as
implemented, QA item 58), and
every `mark` of a perpetual, live or after a book snapshot, carries an
optional object:

`"predictedFunding":{"rate":"0.0000456621","premium":"0","interest":"..","nextFundingT":".."}`

`rate` is what the next funding event would publish if the premium held
until then: one premium sample (ECON 15.1) of the released view at the
mark's release (the impact bid and ask of `funding.impact_qty` against
the view's book, over its last index) put through the venue's rate
(ECON 15.2, `xynthex_core::funding::rate_of`, the function the funding
event uses), 10 decimals; `premium` is that sample at 10 decimals, 0 when
a side lacks the impact depth or no index is out yet (no valid sample,
so the rate is the interest's); `interest` is `i`; `nextFundingT` is the
next funding instant after the release. It is an estimate, never a
record: the `fundingRate` message still comes from the funding event. It
reads only the released view, so every connection at one release gets
the same value, and it moves no counter and reaches no record or hash.
It is WS only: the SBE `Mark` (13.5) and FIX are unchanged, and an
older client ignores the field (13.8.1). The frontend's perpetual header
shows the predicted rate with the time to `nextFundingT`, the last
published rate in its title once a funding event happened.
`GET /api/v1/funding/{id}` answers the same prediction, at the REST
view's release, as `predicted` beside the last record `funding` (QA item
58); `null` for an instrument that is not a perpetual or without the
run's funding terms.

**`runStatus` (XM8-BE1).** The edge reads the hub's status (the driver's
last status notice, section 3.3, and the time of the last committed
input) every `status_poll` (250 ms) and sends every connection past its
welcome one `runStatus` right away, then one at once when `k`, `sealed`
or the phase changes and otherwise one every `status_period` (1 s). A
`runStatus` does not count as a message for the heartbeat of 13.4: it
carries no `feedSeq` or `releaseT`, which a connection with quiet
subscriptions learns from the heartbeat alone, so the heartbeat keeps
its own cadence whatever `runStatus` sends:

`{"type":"runStatus","k":"1","lagNs":"..","lateCount":"..","sealed":false,"phase":"live","t":"..","startT":"..","endT":"..","startWall":"..","endWall":".."}`

`k`, `lagNs`, `lateCount` and `sealed` are as 13.4; the rest is optional
(absent, or `null`, when unknown), protocol 1 unchanged. A client ignores
a field it does not know: the TypeScript client always has, and the Rust
wire types (`xynthex_ws::wire::Server`) do from the release after 0.1.0.
A Rust client on the 0.1.0 wire types refuses these fields (it decodes
with `deny_unknown_fields`) and must upgrade to the next 0.x. `phase` is
one of `names::PHASES`; another name is kept as unknown, as every
enumerated field:

| Field | Meaning |
|---|---|
| `phase` | `starting` (the edge is up, the driver not yet taking inputs), `live`, `sealing` (the run has ended and its files are written), `ended` (sealed; `serve` stops the edges right after, so a client sees it for moments at most and then a refused connection) |
| `t` | the simulated time the run has reached: the last committed input |
| `startT`, `endT` | the run start instant and its planned end (simulated) |
| `startWall` | when the driver started taking inputs (Unix nanoseconds, wall) |
| `endWall` | while `live`, the estimate `now + (endT - t) / k` (it moves with the lag); after, when the run ended (Unix nanoseconds, wall) |
| `previous` | optional (XM8-21): the run before this one, `{runId, verification, outputHash?, reason?}`, `verification` one of `verifying`, `verified`, `mismatch`, `unverifiable` (a client keeps an unknown value as unknown), `outputHash` once verified and `reason` (`build`, `inputs`, `config`, `replay`) when unverifiable (`docs/design/seal-async.md` 3). Sent again when it changes |
| `verifyMismatch`, `verifyUnverifiable` | optional (XM8-21): the counts of past run directories whose verification failed and of those that could not be verified, any run, not only `previous`; a client ignores a value that is not a non-negative integer. Sent again when they change |

A countdown to the end is `endWall - now` in wall time, or `endT - t` in
simulated time. The wall fields are readings of the server's system
clock for display; like `lagNs` they never enter a record or a hash.

**Refusals once the run is over (XM8-BE1).** A subscribe the hub can no
longer answer because the run has ended (from the `sealing` phase on, or
once a seal is seen), a hello's subscription, an account view
subscribe and an unanswered order session open included, is answered `error` with `RunEnded:sealing` while the run's
files are written and `RunEnded` once it is sealed, then the
connection is closed. A hello's subscription (the market stream a
client opens right after `welcome`) gets the run's `runStatus` first,
with its phase (`sealing` or `ended`), `k`, `t` and the wall times
(XM8-18), then the `error`: a client reads the end from the status and
the refusal as its consequence, so the first frame after `welcome` is
not the answer there. The account view subscribe and the order session
open refusals carry no `runStatus`: their `error` is the next frame.
Before XM8-BE1 both were `IngressFull:hub`, which
now means only that the hub's request queue was full or it did not
answer in time while the run was live, or that the hub is gone mid run
(it panicked: the run aborts unsealed, it does not end). The reasons use the `name:suffix`
form of 12.1 with S1 26 `RunEnded`: no new S1 number. SBE market data,
which carries the S1 number only, refuses such a subscribe with 26
`RunEnded` instead of 19 `IngressFull` once the driver's run has ended.

A subscribe the hub refuses is answered by `error` and the connection is
closed. The reason takes the `name:suffix` form of 12.1 with no new S1
number: a feed at its subscriber limit is `SessionLimit:subscribers`,
which a client tells apart from the account's session limit by the
suffix; an unknown feed is `Unsupported:feed`, a server configuration
fault the client cannot fix. FIX and SBE market data use the same two
reasons.

The book snapshot parts of 13.4 also apply here, with the same part
size.

A snapshot carries no trades, so a client that subscribes mid run reads
the earlier trades as candles from `GET /api/v1/candles/{symbol|id}`
(13.8.3, XM8-24): one second bars up to a cut, the `instSeq` of the last
trade in them. It keeps the live trades past the cut; a live trade at or
before it is in the bars. The answer's `viewSeq` must be at least the
snapshot's `instSeq`, else the REST view has not applied that release
yet and the client asks again (`docs/design/candle-history.md` 5).

#### 13.8.3 REST queries

All `GET`, all with `Authorization: Bearer <token>`, all served by the
hub between two of its messages (13.2). The market data paths answer
from the released view of the token's feed (I19) and carry the
`feedSeq` and `releaseT` they are current to. The private account view
(`/api/v1/account`, issue #38) is a view at commit and carries the
commit `seq` and `t` it is current to (the input of the account's last
record, which does not move with the marks: the WS `accountSnapshot`'s
`seq`); its `collateral`, and `/api/v1/positions`, carry the `seq` and
`t` of the collateral view they read (the last one released by the I29
rule; it moves with the marks, as the WS `collateral` message's). The
account routes answer a query or path parameter that is not valid with
400 `{"reason": "Unsupported", "param", "detail"}` (`/positions`,
`/positions/{positionId}`, `/fills`; QA 35; and the order reads
`/orders/{orderId}`, `/client-orders/{clOrdId}` for an id that is not a
`u64`, QA 39): `reason` unchanged, `param` the parameter and `detail`
what it takes. Unknown query parameters are
ignored on every route but the mass cancel (`DELETE /api/v1/orders`), which
refuses them, and a repeated one, with 400 (QA P20, P21):

| Path | Answer |
|---|---|
| `/api/v1/instruments` | every definition with its status and `defSeq`, `?status=active` filters; `?status=all` adds `past`, the history store's symbols the run does not list, with their listing and last status, only those this feed has released (a status change it has not released is null) (XM9-M1b) |
| `/api/v1/instruments/{id}` | one definition |
| `/api/v1/book/{id}?orders=` | full depth snapshot with `instSeq`; `orders=true` adds each level's orders (ADR 0032) |
| `/api/v1/trades/{id}?limit=n` | the last trades kept (13.2), newest first, `n <= trades_kept` |
| `/api/v1/reference` | index, live forwards, open fixings, last settlements |
| `/api/v1/marks?includeGreeks=` | the last mark of every instrument, with `instSeq`, and `openInterest` for a future, perpetual or option (XM8-14). `includeGreeks=true` adds to an option's the `greeks` of the WS `mark` (13.8.2; ADR 0024 section 7); a value that is not `true` or `false`, or two of them, is 400 `Unsupported` with `param` |
| `/api/v1/funding/{id}` | the last funding record of the perpetual (`funding`, null before the first), and its predicted funding at the view's release (`predicted`: `rate`, `premium`, `interest`, `nextFundingT`, as the WS `mark`'s `predictedFunding`, 13.8.2; null for another instrument) |
| `/api/v1/run` | `runId`, `sealed`, `k`, `lagNs`, `lateCount`, the run's `phase`, `t`, `startT`, `endT`, `startWall` and `endWall` (as the WS `runStatus`, 13.8.2), the last `feedSeq` and `releaseT`, and `cashDecimals` and `xyzQuantum`, so a REST-only client learns the scale of amounts, and `economics` as the WS `welcome` (XM8-14) (the tier and clock mode are not answered); with `previous`, `verifyMismatch`, `verifyUnverifiable`, `waitingFor` and `waitingOn` as `/api/v1/status` (XM8-21) |
| `/api/v1/status` | **public, no token** (XM8-BE1): `phase`, `runId`, `sealed`, `k`, `t`, `startT`, `endT`, `startWall`, `endWall` and `previous` as the WS `runStatus` (13.8.2), with `verifyMismatch` and `verifyUnverifiable` (the run directories whose verification failed, and those that could not be verified; also on the WS `runStatus`), and `waitingFor: "verification"` and `waitingOn` (the run id it waits for) while the backlog cap holds the run (XM8-21). With the history store, `history`: `state` (`ok`, `warning` after `restart_warn` runs in a row went back in time, `failed`), `written`, `dropped`, `skipped`, `restartStreak` and `failed` (XM9-M1b). Under `serve`, `arbitrage`: `started` and `executed`, the packages of the run's own arbitrageurs since it began and those of them with a fill on every leg, digit strings; the run writes them after each report to an arbitrageur and never reads them, so no record or hash depends on them. It reads only memory: `serve` reads the run directories every 2 s. It reads no feed and names no account, for a login screen |
| `/api/v1/account` | the token's account (issue #38, ADR 0024): `{seq, t, positionMode, positionCount, collateral, liquidation, settled}` at the `seq` of its store: the WS `accountSnapshot` (13.8.4) converted by the same function (`AccountView::of_snapshot`, from `HubRequest::AccountView`), with its collateral view's totals (`seq`, `t`, `cash`, `xyz`, `equity`, `collateral`, `im`, `mm`, `closed`; null before the first) and a count of its positions (not to be read while `collateral` is null: the carried positions may not be counted yet); no positions, orders, triggers or equity curve (their own paths) |
| `/api/v1/positions?instrument=&underlying=&kind=&positionId=&ids=&limit=&cursor=&includeGreeks=` | the token's account's open positions at its last released collateral view (issue #38, ADR 0024; `HubRequest::Positions`), with that view's `seq` and `t`: rows `{positionId, instrument, lots, basis, entryPrice, mark, upnl, realised, fees, funding, im, mm, greeks}` (13.8.4) in instrument order; `lots` in lots, `basis`, `upnl`, `realised`, `fees`, `funding`, `im` and `mm` in cash quanta, `entryPrice` and `mark` decimal USDC per unit (not ticks). `im` and `mm` are on every row under the M2 rules (`"0"` for spot and a long option) and on none under the scenario rule. Filters combine: `instrument`, `underlying` (asset code or an instrument id on it), `kind` (`spot`, `future`, `perpetual`, `option`, any case), ids (`positionId` repeated and `ids` comma separated, at most 200; ids with no open position in `missing`). `limit` 1 to 1,000 (100), `next` an opaque cursor for `cursor`. `includeGreeks=true` (exactly `true` or `false`) prices each option's Greeks and adds `greeks`, the portfolio's totals per underlying over every selected position: the options' Greeks plus each spot, future and perpetual position's delta, `lots * lot * contractSize` (ADR 0024 section 3); otherwise none is priced. 400 `Unsupported` with `param` and `detail` for a parameter that is not valid; 403 for an account with no collateral views |
| `/api/v1/positions/{positionId}?includeGreeks=` | one row as above, `{seq, t, position}`; 400 `Unsupported` with `param` `positionId` for an id that is not a position id's shape, 404 `UnknownPosition` for a well formed id with no open position (a flat one). A `positionId` is opaque and stable for the run: the instrument id, or `"9:long"` and `"9:short"` for the legs of an account in hedge mode (ADR 0028) |
| `/api/v1/account/position-mode` | `GET`: `{"mode": "oneWay"}` or `{"mode": "hedge"}`, the `positionMode` of `/api/v1/account`. `PUT` with the same body sets it (13.8.5) |
| `/api/v1/triggers` | the token's account: its sessions' open triggers as `{"triggers":[rows]}`, the rows of 13.8.4 (XM8-15b); an operator token is refused (403) |
| `/api/v1/equity` | the token's account: its equity curve as `{"equity":[{t, equity}]}`, the snapshot's `equityHistory` (13.8.4, XM8-16); an operator token, or an account with no collateral views, is refused (403) |
| `/api/v1/candles/{symbol\|id}?tf=&from=&to=&limit=` | the instrument's candle history in the token's feed (XM8-24, `docs/design/candle-history.md`): bars of `tf` (`1s`, `5s`, `15s`, `1m`, `5m`, `15m`; default `1s`) starting in `[from, to)` (simulated ns), the newest `limit` (at most 2,000, the default), oldest first, as `{t, open, high, low, close, volume, pq, trades}`; with `older` (bars before them exist), the cut `instSeq` and `tradeId` of the last trade in the store, the run totals `sinceT`, `totalVolume` and `totalPq`, `viewSeq` (the REST view's `instSeq` of the instrument), `complete` (false once the view subscribed again and trades may be missing), `dropped` (trades the store left out) and `runId`. Empty bars are not sent; past the window, a coarse bar the window cut into is not sent. A query out of range is 400 `Unsupported`, with `param` and `detail` for `tf` (the supported timeframes), `from`, `to` and `limit`; an unknown instrument 404 `UnknownInstrument`. Kept for `gateway.candle_history_s` seconds (default 7,200, at most one year) and answered after the seal; a client merges live trades with `instSeq` above the cut. With the history store (XM9-M1b, `docs/design/history-store.md`): `tf` adds `1h`, `4h`, `1d`; bars before the run's start come from the store, the bucket holding the start folds both; a symbol the run does not list is answered from the store (`instrument` null, `symbol`) up to the latest event the token's feed released, and 404 when the store does not know it either; seconds the view's window trimmed are answered from the store; the answer adds `runStart` and `gaps` (`{from, to, reason, releases}`); `?segment=<n>` reads an earlier segment of the store as written (a timeline a run that went back abandoned), 400 for one not earlier; 503 `Unsupported:history` when a store read fails or the store did not open |
| `/api/v1/index?tf=&from=&to=&limit=` | the index's candles from the history store (XM9-M1b), paged as candles, as decimal strings `{t, open, high, low, close}` with `older` and `gaps`, up to the latest event the token's feed released (whole buckets); `?segment=<n>` as for candles; 503 `Unsupported:history` without a store or when it did not open |

**As built (XM4-14).** REST reads one mirror of each feed in
`xynthex-ws`, fed by a hub subscription and updated a whole release at a
time under a lock, so every answer is the released view at a release
boundary (I19); before its first snapshot a path answers 503. Answers are
JSON objects with `feedSeq` and `releaseT` added: `instruments` (and
`defSeq`), `instrument`, `book` (one `bookSnapshot`, all levels), `trades`
(`{tradeId, price, qty, takerSide}`, newest first: the view keeps no
`eventT` per trade), `reference` (a `refSnapshot` and the `settlements`),
`marks` (`{instrument, instSeq, value, status}`), `funding`. `/run`
answers `runId`, `sealed`, `cashDecimals` and `xyzQuantum`, and since
XM8-BE1 `k`, `lagNs`, `lateCount` and the fields of the WS `runStatus`
(`phase`, `t`, `startT`, `endT`, `startWall`, `endWall`); the tier and
clock mode are still not answered. `/api/v1/status` is the one path with
no token: the same run fields and `runId`, nothing of an account or a
feed.

A query reads hub state; it never reaches ingress. Order entry over REST
is 13.8.5 (issue #24): it goes through the account's REST session, which
the edge opens and keeps for the run. The operator endpoints (speed,
stop, session close) are XM4-16's (section 6.4). Until issue #24 an
implicit per account session was rejected because it would have no
connection to close; ADR 0022 gives its close and its cancel on
disconnect a meaning (the session's close, `DELETE /api/v1/session`)
and keeps a slot for it beside the interactive sessions.

Errors are HTTP 400, 401 (`NotAuthorized`), 404 (`UnknownInstrument`
in the view) and 503 (`IngressFull:hub`: the hub's request channel is
full, it did not answer in time, the feed's view is being
resubscribed after its queue was dropped, or the feed has released
nothing yet in the run; `RunEnded:sealing` or
`RunEnded` instead when there is no view because the run is over), with
`{"reason":name}` from S1.

**Run control (XM4-16).** With the operator token only:
`POST /api/v1/run/speed` with `{"k":"2.5"}` (a published decimal string
that the pacing accepts, section 3.1) and `POST /api/v1/run/stop`. Both
answer `202 {"accepted":true}` when the control is queued for ingress,
not applied: the speed change is taped and applies when dispatched, and
the stop shows as `sealed` in `GET /api/v1/run` and as the WS seal.
Refusals carry `{"reason":name}`: 401 without a valid token, 403
`NotAuthorized` for an account token, 400 `Unsupported` for a `k` that
is not such a decimal (never queued), 409 `RunEnded` after the seal, 503
`IngressFull` when it cannot be queued now, 503 with the reason
"waiting for verification of run <id>" while the run holds for a past
run's verification (XM8-21; there is no run to control yet), and 404 when `serve` gave
the edge no run control. The edge holds no operator handle: `serve`
implements the `RunControl` trait the server is started with.

The REST view of a feed resubscribes from a fresh snapshot when its
queue is dropped or closed, at most ten failed attempts in a row, after
which the feed answers 503 for the rest of the run.

#### 13.8.4 WS order entry and account views (slice XM4-15)

On a `welcome` with an account, the client may open **one** order
session per WS connection:

- `{"type":"openSession","id":n,"cod":"accountDefault"|"on"|"off"}`,
  with an optional `"takeover":true` (false when absent; section 5.2
  step 2a: over the account's limit, the account's session held by
  another connection is closed as a `Logout`, with its cancel on
  disconnect, and this one opens once that close is seen; that session's
  connection gets `sessionClosed` with `closeReason` `takenOver`):
  the edge follows section 5.2 (registry limit, `SessionOpen`, wait for
  the pairing) and answers `sessionInfo {session, account, cod,
  cashDecimals, xyzQuantum}` or `error {id, reason}` (`SessionLimit` at
  the edge, or the S1 name of the core's `SessionOpenRejected` reason). The token's hello is the one
  authentication (`Credentials::authenticate`, the account token being
  the account's secret), so a connection opens at most one session: a
  second `openSession`, even after `closeSession`, is `SessionLimit`. No
  answer within `open_wait` (gateway configuration, default 5 wall
  seconds) is `IngressFull:hub`; the dropped pending open is closed by
  its guard if the core opens it (I12);
- `newOrder`, `cancelOrder`, `replaceOrder`, `reportReplayRequest {from}`:
  the fields of 13.6.3, each one ingress item except the replay. Each
  carries a client `reqId`, a `u64` decimal string of the client's
  choice (the edge refuses anything else as `Unsupported`), which the
  client keeps unique on the connection: the edge does not check that,
  and two requests with one `reqId` get answers it cannot tell apart. It
  comes back as the `reqRef` of the response
  reports and of an `edgeReject`;
- the server sends the reports of 13.6.4 as JSON (`orderAccepted`,
  `fill`, `adlClose`, `liquidationStatus`, ...), with `acctSeq`, `seq`,
  `t`, `replayed`; and `edgeReject`, then `runEnded`, at the end of the
  run, as in 13.6.4;
- `{"type":"closeSession"}` pushes `SessionClose { Logout }`; a WS close
  frame or a dropped socket pushes `Disconnect`. A client asked close
  (`closeSession` or a WS close frame) is taken only once the session has
  no command in flight (`GatewaySession::in_flight`), or after
  `close_drain` (gateway configuration, default 2 wall seconds): once a
  close is taken the session hears only its own `SessionClosed` (S6), so
  this lets the acks of orders sent just before it reach the session. A
  dropped socket, a heartbeat timeout and a slow consumer close at once,
  and send no `sessionClosed` frame (the peer is gone or not reading):
  the client learns the close from the store, by a recovery on its next
  session. A slow consumer is any queue of the connection dropped as
  full (market data, the session's reports, the account records or held
  views): each pushes `SlowConsumer`. The edge never blocks its
  connection on its own waits (the open's answer, the account snapshot):
  it reads frames and sends pings meanwhile, so a slow open or a long
  recovery is not a heartbeat timeout. The open and the account view's
  snapshot wait apart: a client may send `subscribe {scope:"account"}`
  and `openSession` back to back and gets both answers; a second
  `openSession` while one is pending is `SessionLimit` and a second
  account `subscribe` while one is pending `Unsupported`, as after their
  answers. A `closeSession` sent while the open is
  pending closes the session right after it opens; one with no session
  open or pending is `NotLoggedOn`. After 64 hub wakes in
  a row the connection gives its tick and its snapshot or recovery step a
  turn, so a busy feed cannot starve the heartbeat.
  A recovery (`reportReplayRequest`) reads the account's store
  a thousand records a step, only while the session's live queue is
  below half (S7), so a long recovery never closes the session. One
  recovery runs at a time per session: a new `reportReplayRequest`
  replaces the one in progress, so `replayGap` and `replayComplete` carry
  no `reqRef` (13.6.4). No pong within three
  heartbeat intervals closes the connection with 4008 `HeartbeatTimeout`
  and pushes that reason; a full outbound queue closes it with 4009
  `SlowConsumer` and pushes that one, if the client still reads (a write
  blocked for `write_timeout`, 5 s by default, ends the connection first
  with no close frame: a slow client often sees that and not 4009); an
  operator close pushes `Operator`. Exactly one per open session (I12).
  When the connection outlives its session (a `closeSession`, an operator
  close, a takeover) it gets the `sessionClosed` report that names it,
  before the session leaves the routing. A client leaves its open state on
  that report, or on the connection's loss. After `closeSession` the connection stays open for market data
  and the account view.

A message that needs a session before `sessionInfo` is an edge reject
`NotLoggedOn`.

**JSON forms (fixed by XM4-19; vectors in `frontend/test/vectors/ws-orders.json`).**
Building the client showed what the list above left open:

- `openSession` carries a request `id`, like `subscribe`; a refusal is
  `error {id, reason}`, and the answer is `sessionInfo {session, account,
  cod, cashDecimals, xyzQuantum}` (template 110). The client never opens
  a session by itself, also not after a reconnect: a lost connection
  ends the session (section 5.5) and the user opens a new one. A
  connection opens one session at most, so the web client sends the
  user's Open on a new connection when the current one already sent its
  `openSession` (a reopen after `closeSession`, QA 29): it drops the
  socket, connects again and sends the open once welcomed. That open is
  the user's click, carried over; a loss of the new socket before its
  welcome drops it, as for Connect.
- Requests: `newOrder {reqId, clOrdId, instrument, side, qty, ordType,
  price, tif, postOnly?, reduceOnly?, displayQty?}` (`price` in ticks, `"0"` for a
  market order; `tif` always sent and ignored for a market order, as SBE's
  and FIX's are: the order type decides, and clients send the ticket's
  time in force with a market order (REST, whose `tif` may be left out,
  refuses one on a market order instead: QA N24); `postOnly` (issue #20) and `reduceOnly` (issue #21)
  booleans, false when absent and left out when false; `displayQty` the lots
  an iceberg order shows at a time, absent for one that shows whole, and
  then in `orderAccepted` and in the open orders' rows: ADR 0031),
  `cancelOrder {reqId, by, orderId, clOrdId}` (`"0"` for the field `by`
  does not name), `replaceOrder {reqId, by, orderId, clOrdId, price,
  qty}`, `reportReplayRequest {reqId, from}`, `closeSession {}`. `reqId`
  is a decimal digit string the client chooses and keeps unique on the
  connection (the edge does not check it); it comes back as the `reqRef` of the response reports and
  of an `edgeReject`, whose `refTemplate` is the request's `type`.
- Enumerated values are lower camel case names: `side` `buy`, `sell`;
  `ordType` `limit`, `market`; `tif` `gtc`, `ioc`, `fok`; `by`
  `orderId`, `clOrdId`; `cod` `accountDefault`, `on`, `off`; `status`
  `new`, `partiallyFilled`, `filled`, `cancelled`, `rejected`,
  `replaced`; `terminal` `filled`, `cancelled`; `liquidity` `maker`,
  `taker`; `cancelReason` the 13.1 list in lower camel case (`null` when
  the terminal is `filled`); `closeReason` `logout`, `disconnect`,
  `heartbeatTimeout`, `slowConsumer`, `operator`; liquidation `state`
  `started` (while the venue works on the account, so also with
  `outcome` `open` or `planUnavailable`), `ended` and `outcome` `none`, `recovered`, `open`,
  `uncovered`, `planUnavailable`, `closedCovered`, `closedByAdl`. `reason` is the S1
  name as written in 12.1. A name the client does not know is kept as
  unknown (13.8.1).
- Replay answers: `replayGap {oldest}`, then the reports with `replayed:
  true`, then `replayComplete {through, latest}`; a client with
  `through < latest` asks again from `through + 1`, and after a gap it
  continues from `oldest`.
- The account view (`subscribe {id, scope: "account"}`, optionally with
  `greeks: true`, no session needed) sends `accountSnapshot {id, seq, t, orders, positions,
  collateral, liquidation, equityHistory}` (`liquidation` is `{state, outcome, seq, t}`
  as of the snapshot, or `null` when the account has none, so a client
  that connects during a liquidation shows it without a session;
  `equityHistory` is the account's equity since the run started,
  `[{t, equity}]` oldest first, one point per simulated second (the last
  view of that second); past 3,600 points the hub thins it, every other
  point, keeping the first (the run's start) and the last; absent when
  none; XM8-16), then
  `openOrder`, `position` and `collateral` updates.
  An open order is `{orderId, clOrdId, session, instrument, side, price,
  leaves, cumQty, status}` (the limit in ticks); one whose status is
  terminal or whose `leaves` is 0 leaves the view. A position is
  `{instrument, lots}`; a collateral view `{seq, t, cash, xyz, equity,
  collateral, im, mm}` (quanta). `seq` and `t` are the commit `seq` and
  `t` the message is current to. A live `collateral` update also carries
  `margins: [{instrument, im, mm}]` (XM8-16): each position's margin
  under the M2 rule (ECON 11.2), priced by the hub when the view's input
  is committed, from the positions, index and marks of that same input,
  with the core's rule (`position_margin_of`). Under M2 they sum to the
  view's `im` and `mm`. A position with no margin (spot, a long option)
  is not listed. Under the scenario rule the field is never sent: the
  account is margined as one netted portfolio, with no per-position
  split. The snapshot's `collateral` carries the same field as the live
  updates; it is absent when no position is listed.
- Closed positions (QA N55): a `collateral` view, live or in the
  snapshot, carries `closed: {realised, fees, funding}`, the same
  counters summed over the instruments the account holds no position in
  at that point (closed by a fill, an ADL close or an expiry). A position
  carried from the previous run counts from its carried basis. With the
  rows of `positions` they are the account's totals of the run.
- Position economics (issue #38, ADR 0024): a `collateral` view, live
  or in the snapshot, also carries `positions: [{positionId, instrument,
  lots, basis, entryPrice, mark, upnl, realised, fees, funding}]`, one
  per open position, priced by the hub at the same point as `margins`:
  the ledger's counters (ECON 10.3; `basis`, `realised`, `fees`,
  `funding` in quanta), followed by the hub from the committed outputs
  with the ledger's own functions (`apply_to_position`,
  `apply_adl_to_position`, the funding rounding of `round_flow`), so
  they are the core's; `entryPrice` is `basis / (lots * lot *
  contractSize)` as a decimal string rounded half to even to 12 places;
  `mark` the instrument's last mark and `upnl` the ledger's `upnl` at it
  (both absent before the first mark). The field is absent when empty,
  and a client before it ignores it (no server frame denies unknown
  fields). REST `GET /api/v1/positions` serves the same rows with each
  position's `im` and `mm` (under the M2 rules on every row, `"0"` for a
  position with no margin). The WS view sends Greeks to a
  connection that subscribed with `"greeks":true` (ADR 0024 section 4), on
  its option rows and, per underlying, on the collateral message; REST
  prices them on request (`includeGreeks=true`), both the same way: for an
  option, `greeks: {forward, iv, unit, position}`, each set `{delta,
  gamma, vega, theta}`, the undiscounted Black-76 (`b76`) at the forward
  published with the option's last mark, its strike and the time from
  that mark to expiry in years of 365 days, at the volatility that
  prices the mark (`iv`, inverted on the out of the money side through
  parity); `delta` in units of the underlying, `vega` per volatility
  point, `theta` per day; `position` is `unit` times `lots * lot *
  contractSize`. With no such volatility the Greeks are the intrinsic
  limit and `iv` is absent. The answer's per underlying `greeks` are
  the portfolio's: the selected options' `position` Greeks plus each
  selected spot, future and perpetual position's delta, its size `lots *
  lot * contractSize` in units of the underlying (gamma, vega and theta
  0; a linear row carries no `greeks` object). They are edge views: no
  core input, record or hash changes.
- Fills and fees: the account view has no fills message of its own; the
  `fill` reports (13.6.4) are the account's fills, recovered with
  `reportReplayRequest` like every report, and the client keeps a recent
  fills list from them. Each `fill` carries `fee` (quanta, signed, a
  rebate negative; XM8-14), the amount the ledger charged that side, so
  a fill's cash after its fee is exact; the collateral view's `cash`
  holds the sum.
- Settlements (XM8-18): when an instrument expires, the account view
  sends one `settled {seq, t, instrument, lots, price, cash}` per
  position it closed, then the `position` update that clears it. In
  hedge mode there is one of each per open leg, a matched pair's
  included, the `settled` with its `positionSide` and the leg's own
  `cash`.
  `lots` is the position closed (signed, its side), `price` the
  settlement price `A_T` as published, `cash` the amount moved to the
  account (quanta, negative when paid): a future's realised amount, an
  option's exercise cash, 0 for an option that expired out of the
  money. For a leg `cash` is what it settled for on its own, against its
  own entry, so with the `realised` of its fills it adds up to what the
  leg earned. For a future it is not the cash moved at the expiry: that
  is the net position's, which had realised its part already when a fill
  opened one leg against the other. A long of 2 from 100 and a short of 1
  from 110 that expire at 120 are two rows, 40 and -10; the ledger moves
  20 at the expiry and moved 10 at the crossing. They come
  from the expiry's settlement record, which the hub routes to each account with its own rows only. The account snapshot
  carries the last 64 as `settled` (oldest first, omitted when none),
  so a reload shows them. A position carried from the previous run whose
  instrument expired between the runs (ADR 0026, point 5) is settled
  before the run; the run tells it at its grid listing of `t_0`
  (`VenueOutput::CarrySettled`, after the carried positions): one
  `settled` row with `instrument` 0 (the run does not list it),
  `atRunStart` its symbol, `price` the index the previous run ended at
  and `cash` the amount already in the opening balance; no `position`
  update follows. `atRunStart` is absent from every other row.
- The account view is the state of open orders, positions, collateral
  and the liquidation status; a client orders each by its `seq` and
  ignores an older update. Reports, live or replayed, are events: they
  never overwrite the view. On one connection a report is
  written before the view update its record causes (`orderAccepted`
  before that order's `openOrder`, XM8-18), but the write order of the
  view's own kinds is not their `seq` order: a `collateral` update can
  be written after `position` updates of a later `seq`, or before them.
  A client that orders by `seq` sees one consistent state.
- `adlClose` and `liquidationStatus` also go to the account view, in the
  same JSON as the reports and with the same `acctSeq`, so an account
  with no open session still sees its liquidation (QA P74). An `adlClose`
  is written before the `position` it causes. A connection with a session
  and the view hears each once, as it does `positionModeChanged`; a
  client with two connections, or one that asks for a recovery, applies
  each `acctSeq` once. They are events: a snapshot holds the last
  liquidation status and the positions left, not the closes, which a
  client that was away reads with `GET /api/v1/fills?adl=true` or, in a
  session, `reportReplayRequest`.

**Account views** need the account's token and no session (section
8.4). `{"type":"subscribe","id":n,"scope":"account"}` sends a snapshot
(served at a release boundary, 13.2) then updates, all from committed
private outputs (section 6.3), never market data. The snapshot is the
hub's per-account view (`HubRequest::AccountSnapshot`, XM4-09e): one hub
step answers the state as of the store's last record and registers the
connection's record and held view queues, so no record or view is lost
or doubled between the snapshot and the updates. Every update carries the
`seq` and `t` of the input that made it; the snapshot's `seq` is the
client's floor:

- open orders: built from the account's `Accepted`, `Replaced`, `Fill`
  and `Done` outputs, with owner session (0 for liquidation), price,
  open and filled lots;
- no fills: they are the `fill` reports of a session, or
  `GET /api/v1/fills`;
- ADL closes and liquidation records, as their reports;
- positions: per instrument, `lots` (signed), from the account's
  `Fill`, `AdlClose` and expiry settlement outputs. No cash figure per
  instrument: a futures or perpetual fill posts no cash (ECON 10.3), its
  entry cost is the ledger's `basis`, which no output carries;
- collateral: the account's `VenueOutput::Collateral` view (`cash`,
  `xyz`, `equity`, `collateral`, `im`, `mm`, in quanta), with the `seq`
  and `t` of the input that produced it. **A view of `seq` s is held
  until no committed input with seq at most s that carries outputs of
  the account's feed is still unreleased.** A collateral view is
  computed at the at-commit marks, so sending it at commit would show an
  account a mark before its feed releases it. A 2.8 input has no public
  output and so no `FeedRelease` of its own; the rule waits only for
  earlier inputs that do, so on a quiet feed the view goes at once.
  Releases come in seq order (I17), so every mark the view used is out
  when it goes. **Fail closed (review of !105, M1):** an account whose
  feed has no view never gets a view: its views are held and dropped,
  never sent. The hub refuses to start with an account whose feed is not
  declared (`with_feeds`, `UndeclaredFeed`), `serve` refuses an R-FULL
  run with external accounts and no declared feed
  (`RFullConfig::validate_serve`), and an account view connection for an
  account with no declared feed is closed at once. R-M2 declares
  external feeds as R-FULL does (XM4-09e: config schema 8, written only
  for a run that declares one; `Rm2Config::validate_serve`); an R-M2 run
  with external accounts and no feed gives them no collateral view. The held views of an account are a FIFO, bounded
  (`collateral_held`, gateway configuration, default 64; on overflow the
  oldest is dropped and counted in `diag/gateway.jsonl`); at `Sealed`
  they are dropped, like the market data never released, and every
  account view connection is closed (L6); a feed subscriber after the
  seal gets `Sealed` at once. Since a view
  can follow a fill of a later seq, the client orders collateral by its
  own `seq`, not by arrival. Holding is edge state only and changes no
  record; I19 and I29 cover it.
  `LiquidationStatus` carries no figure and goes at commit; the
  collateral figures of a `Started` record go only in the held view.

**Hedge mode (ADR 0028).** An account in hedge mode holds a long and a
short leg in each derivative, and the wire names them:

- **Requests.** `newOrder` and `placeTrigger` take an optional
  `positionSide`, `long` or `short`; any other value is `edgeReject`
  `Unsupported`. The core refuses one that is missing on a derivative in
  hedge mode, or present in one way mode or on spot: `orderRejected`
  `PositionSide` (S1 35), `triggerRejected` `positionSide`.
- **Reports.** `orderAccepted`, `orderRejected`, `fill`, `orderDone`,
  `orderReplaced`, the replace and cancel rejects, `openOrder`, the open
  orders and the trigger rows carry `positionSide` when the order names a
  leg, and omit it otherwise. A liquidation order names none, so its
  reports have none; the `position` updates show the leg it closed. An
  `adlClose` of a hedged account names the leg it closed, and its
  `position` stays the net one after it.
- **Positions.** A derivative has one row per open leg, in the snapshot,
  in `position` updates and in `collateral.positions`: `positionId`
  `"<instrument>:long"` or `"<instrument>:short"`, `positionSide`, and
  the leg's own lots (the short one's negative), `basis`, `entryPrice`,
  `upnl`, `realised`, `fees` and `funding`. A leg that closes gets a
  `position` update with `lots` 0. A one way account's rows have the
  fields they had. The counters start at zero when the mode is set; what
  the net positions counted before stays in `closed`.
- **Margin** is the net position's. `collateral.margins` stays one entry
  per instrument. On the REST rows `im` and `mm` are on the leg on the
  side of the net and `"0"` on the other, both `"0"` for a matched pair:
  the sum of the rows is the account's. No message carries a liquidation
  price; a client that works one out uses the net position, and shows the
  same one on both legs (none for a matched pair).
- **The mode.** `accountSnapshot` carries `positionMode`, `oneWay` or
  `hedge`. A session sets it with
  `{"type":"setPositionMode","reqId","mode"}`, answered by
  `positionModeChanged {reqRef, reqSession, mode}` or
  `positionModeRejected {reqRef, reqSession, reason}` (`OpenPosition`,
  `LiveOrder`, `OpenTrigger` or `UnknownAccount`; an order or a trigger
  on the spot book does not count), both with the header
  of a report and `session` 0 on the change, which belongs to the
  account. Every other session of the account and every account view
  hears the change too, a connection with both once. Setting the mode the
  account already has is answered `positionModeChanged`. An unknown mode
  is `edgeReject` `Unsupported`. It takes an order entry token (issue
  #27) as an order does.
- **On the tape** the change is the class 3 input `PositionMode`, at the
  instant an order admitted with it would have: after the session's
  earlier commands and before its later ones, also when one drain admits
  them all. Replay applies it as any input.
- **What was realised.** The history's rows, the settlements and
  `previousRun` count by leg. The history keeps the leg of a settlement
  (`cash.position_side`). `previousRun.realised` is what the legs
  realised in the run, plus what the net positions did before the mode
  was set, so a pair opened in one run and closed in the next counts its
  profit once. A pair whose instrument expired between the runs is
  settled as its net position (one `atRunStart` row, or none for a
  matched pair); what the crossing had realised is then added to that
  `previousRun`, since no later run counts it.
- **FIX and SBE** name the leg with `PositionEffect (77)` (12.4) and with
  `execInst` and `positionSide` (13.6.3), and their reports tell it (12.6,
  13.6.4). An order of theirs that names none on a derivative of a hedged
  account is refused by the core and reported `Unsupported` (12.1), a
  trigger `Invalid`, as to a client older than the legs; cancels, mass
  cancels and spot orders need none. They have no position reports, and
  the mode is read and set over REST and WS.

**Mass cancel (issue #22).** A session sends
`{"type":"massCancel","reqId","instrument"?,"side"?,"triggers"?}`:
`instrument` and `side` (`buy`, `sell`) narrow it, each absent for
all, and `triggers: true` also cancels the session's open triggers. It
cancels the session's own live orders only (CORE 5.2), each with its
`orderDone` (`cancelReason` `massCancel`), then answers with
`massCancelReport` (`reqRef`, `reqSession`, the filters, `orders` and
`triggersCancelled`) or `massCancelRejected` (the filters and `reason`,
`NotOwner`, `SessionNotOpen` or `UnknownInstrument` for an `instrument`
the venue does not list, QA N27: refused as a new order on it is, never
answered as a cancel of nothing). An unknown side is `edgeReject`
`Unsupported`. The web client's Cancel all sends one `massCancel` for the
session's own open orders (on the "This instrument" filter's instrument)
and one `cancelOrder` by `OrderId` for each order of another session.

**Trigger orders (XM8-15b).** A session sends
`{"type":"placeTrigger","reqId","clOrdId","instrument","side","qty","source","op","level","ordType","price","tif","reduceOnly","oco"}`
with `source` one of `last`, `mark`, `index`, `op` one of `atOrAbove`,
`atOrBelow`, `ordType` `market` (price 0, `tif` empty) or `limit`, and
`oco` the group, `"0"` for none, scoped by the session (two sessions of
one account may use the same number); and
`{"type":"cancelTrigger","reqId","clOrdId"}`. The edge refuses a zero
client id, a zero quantity or level, a price or a `tif` on a market
child (`InvalidPrice`, `Unsupported`), no price on a limit child, and an
unknown name, as `edgeReject`; the venue checks the rest (CORE 8.3.5). The owner is the
session, the account the session's. Reports are account records like
order reports: `triggerAccepted` (the request's `reqRef`, and the row),
`triggerRejected` (`reqRef`, `clOrdId`, `reason`: `unknownAccount`,
`unknownInstrument`, `invalid`, `duplicateClOrdId`, `unknownTrigger`,
`notOwner`, `session`, `quantityOutOfRange` or `positionSide`; REST serves them
PascalCase, 13.8.5), `triggerFired`
(`triggerId`, `clOrdId` the child's, `qty` the child's quantity: a
reduce-only child's is clipped to the position at fire time),
`triggerCancelled` (`reqRef` when the owner asked, `reason` one of
`requested`, `liquidation`, `reduceOnly`, `expired`, `sessionClosed`,
`oco`; `reduceOnly` when a reduce-only trigger fired with no position
to reduce, or an input closed its position or turned it to the
trigger's side, CORE 8.3.5: every edge reports it the same way, FIX
`Text` `ReduceOnly`, SBE `reason` 2) and `triggerDeferred`. A trigger row carries `triggerId`,
`clOrdId`, `session`, `instrument`, `side`, `qty`, `source`, `op`,
`level`, `ordType`, `price`, `tif`, `reduceOnly` and `oco`. The hub keeps
the open triggers of external sessions (filled on `Accepted`, emptied on
`Fired` and `Cancelled`); the account snapshot has them as `triggers`
(omitted when none), and an update `openTrigger` carries `seq`, `t`,
`status` (`open`, `fired`, `cancelled`) and the row. A fired trigger's
child is the owner's order: its `orderAccepted` or `orderRejected` follows
the `triggerFired` in the same input, answers no request (`reqRef` 0),
and goes to the owner, or to the account's live sessions when the owner
is gone. The hub takes the child's side from the trigger and its
quantity from `Fired` (a reduce-only child may be clipped, CORE 8.3.5),
never from the request of the input it fired in; an order output takes
a request's fields only when its owner and client id are the request's.
The child is then an open order like any other, cancellable by client
id. FIX carries the same triggers in `D`, `F` and `8` (12.4, 12.6), and
SBE in templates 105, 106 and 125 to 129 (13.6).

Marks and the index shown beside positions come from the feed view
(I19). X-M4 had no P&L display: a correct one needs the entry cost of
futures and the perpetual, which no output carries. Since issue #38 the
hub follows it from the outputs with the ledger's functions and the
collateral view carries it (`positions`, above). The account's
`equity`, `collateral`, `im` and `mm` come from the collateral view.

#### 13.8.5 REST order entry (issue #24)

Every order and trigger action of the WS order entry (13.8.4), over
HTTPS with the account's token as `Authorization: Bearer`, answered
synchronously. The decision and its alternatives are ADR 0022
(`docs/adr/0022-rest-order-entry.md`); the user walkthrough is
`docs/user/rest-orders.md`; the schemas are the OpenAPI document's
(tag `Orders`).

| Method and path | Action | WS frame |
|---|---|---|
| `POST /api/v1/orders` | a limit (`tif` `gtc` by default, `ioc`, `fok`) or market order (no `price`, no `tif`: a `tif` on it is 400 `Unsupported` naming `tif`, QA N24) | `newOrder` |
| `GET /api/v1/orders` | the account's open orders, every session's | `accountSnapshot` rows |
| `GET /api/v1/orders/{orderId}` | one order: its open row (or `null`) and its kept reports | |
| `PUT /api/v1/orders/{orderId}` | replace: `price` and `qty` both required, a full cancel and replace as FIX `35=G` | `replaceOrder` by `orderId` |
| `DELETE /api/v1/orders/{orderId}` | cancel; also another session's order of the account (5.4) | `cancelOrder` by `orderId` |
| `GET`, `PUT`, `DELETE /api/v1/client-orders/{clOrdId}` | the same by the REST session's `clOrdId` | by `clOrdId` |
| `POST /api/v1/triggers` | stop, stop limit, take profit on `last`, `mark` or `index`, `reduceOnly`, `oco` | `placeTrigger` |
| `GET /api/v1/triggers` | the account's open triggers (13.8.3) | |
| `DELETE /api/v1/triggers/{clOrdId}` | cancel a trigger of the REST session | `cancelTrigger` |
| `GET /api/v1/fills?from=&limit=&adl=` | the account's fills from the report store (S7), paged by `acctSeq`; a liquidation order's fill has `session` 0; `adl=true` adds the account's ADL closes in place (issue #38, ADR 0024). The WS units: `price` in ticks, `qty` in lots, `cumCash` and `fee` in cash quanta. A bad parameter is 400 `Unsupported` with `param` and `detail` | `fill`, `adlClose` |
| `GET /api/v1/fills?runId=` | an earlier run's fills, from the history store (ADR 0026 addendum): the same fields, paging and `acctSeq`s as that run served, `latest` the account's last store position of the run as written at its end (its last report, a fill or not; the last stored fill for an `interrupted` run), `oldest` where retention cut it; a `runId` that is not a UUID 400 `Unsupported` with `param` `runId`, a well formed unknown run 404 `UnknownRun` with `param` `runId`, no store 503 `Unsupported:history` | `fill`, `adlClose` |
| `GET /api/v1/runs?before=&limit=` | the history store's runs, newest first: `runId`, `status` (`running`, `ended`, `interrupted`), `startWall`, `endWall` (Unix ns), `startT`, `endT` (simulated ns); `next` is the `before` of the older page | |
| `GET`, `DELETE /api/v1/session` | the REST session; its close | `closeSession` |
| `GET /api/v1/account` | balances, collateral and margin totals, liquidation, settlements and a position count (13.8.3; issue #38) | `accountSnapshot` |
| `GET`, `PUT /api/v1/account/position-mode` | the position mode (ADR 0028): `{"mode"}`, `oneWay` or `hedge`. `PUT` answers 200 with the mode, also when it had it; 409 `OpenPosition`, `LiveOrder` or `OpenTrigger` when it cannot change now; 400 `Unsupported` with `param` `mode`; 202 `Pending` past the wait. It takes the order writes' limits | `setPositionMode` |
| `GET /api/v1/positions`, `GET /api/v1/positions/{positionId}` | open positions with their economics and margin, filtered and paged, Greeks on request (13.8.3; issue #38) | `collateral.positions` |

**The REST session.** The first order request of an account opens its
REST session (a logon of kind `Rest`, `Registry::logon_kind`) with the
token's proof; the edge keeps it for the run and sends every order
request of the account through it, so its orders, `clOrdId`s and
triggers stay manageable over REST. With REST order entry on
(`gateway.rest_orders.enabled`, on in `serve`) and a WS or REST
listener, every external account has a REST slot beside its
interactive sessions (ADR 0022 as amended by QA 90): a configured,
kept or `admin/account/open` account's `max_sessions` is its
interactive sessions (WS, FIX, SBE), and the run declares it to the
core with one more (`serve::with_rest_slots` at the run's start,
`admin/account/open` during it). The registry counts the kinds apart:
interactive logons against `max_sessions` minus 1, at most one REST
session; an account declared to the core with 1 shares it. Cancel on disconnect is
`gateway.rest_orders.cod` (`on` by default) and applies at the REST
session's close: `DELETE /api/v1/session` (after the requests in flight
drain), an operator close, or the edge's end. The next order request
opens a new session. The core sees a plain session: no input, tape or
encoding changes.

**Answers.** An account's order requests go one at a time; each is
converted to its WS frame and then by `orders::command` or
`orders::trigger`, so refusals carry the WS reason strings. It waits
up to `gateway.rest_orders.wait_ms` (5,000) until the venue answered
and the hub routed every report of that input, then answers
`{outcome, reason?, param?, detail?, orderId?, clOrdId?, triggerId?,
status?, cumQty?, leaves?, reports}` with the reports as WS frames
(`reqRef` is the request's number in the REST session), except that a
`triggerRejected`'s `reason` is PascalCase there (`UnknownTrigger`, not
`unknownTrigger`), as the answer's `reason` and every other reject
reason are (QA 92, QA N28). Cancel reasons (`cancelReason`, a
`triggerCancelled`'s `reason`) are lower camel on every wire. The
mapping is done when the answer is built: stored reports hold the
core's enums, so no recorded byte changes. Before the
conversion the REST layer puts the enumerated names of the body and of
the mass cancel's `side` in their canonical case (`side`, `ordType`,
`tif`, `source`, `op`: `IOC` is `ioc`, as the GET routes take `kind`);
the WS frames stay case sensitive. Idempotency compares the body after
this, so `IOC` and `ioc` are the same body:

| Code | When |
|---|---|
| 200 | `accepted` |
| 202 | `pending`: no answer within the wait |
| 400 | `rejected`: an `edgeReject` (`InvalidClOrdId`, `UnknownOrderRef`, ...), or `Unsupported` with no report for a body that is not the JSON, a path id that is not a `u64` or, on the mass cancel, an unknown or repeated query parameter. Both add `param` (the body field, query parameter or path id, as written; `body` for a body that is not a JSON object) and `detail` (what it takes, for people) (QA 39 N15) |
| 401 | `NotAuthorized` |
| 403 | `NotExternal`, `NotAuthorized` (an operator token, an account that cannot trade) |
| 404 | `Unsupported` (REST order entry off), `SessionNotOpen` (`DELETE /api/v1/session` with none), `UnknownOrder` (a read) |
| 409 | `DuplicateClOrdId` (another body under a used `clOrdId`), `SessionLimit`, `SessionNotOpen`, `RunEnded` |
| 413 | `Unsupported` with `param` `body`: a body over 2 MB |
| 422 | the venue's `orderRejected`, `replaceRejected`, `cancelRejected`, `triggerRejected` with its reason |
| 429 | `RateLimited` |
| 503 | `IngressFull`, `IngressFull:hub` |

**Idempotency.** The REST session keeps its last 10,000 requests. A
`POST` with a `clOrdId` already used and the same body is answered
with the first answer and `Idempotency-Replayed: true`; another body is
409 `DuplicateClOrdId`; past the kept requests the venue refuses the
reused id (`DuplicateClOrdId`, 422).

**Rate limit.** `gateway.rest_orders.rate_limit`
(`{max_commands, window_ms, exempt_cancels}`, none by default) is an
`AccountRateLimiter` of the REST order routes only, cancels exempt when
it says so; the gateway's ingress limiter (#27) is apart.

**Tests.** `crates/xynthex-scenarios/tests/rest_orders.rs` runs the
server against a live paced run: every action above, the reasons
against a WS session's for the same requests, coexistence with a WS
session, the close's cancel on disconnect, the rate limit and the
routes off.

### 13.9 Invariants and tests

New invariants, in the form of section 11:

| Id | Invariant |
|---|---|
| I21 | For each `EveryDelta` external feed and each release with `feedSeq = s`, a client that applies the snapshots and every message up to the `ReleaseEnd` of `s` holds, for every subscribed instrument, a book, definition and status equal to the feed view at `s`, and the feed view's book at `s` equals the at-commit replica at `s` for the feed's instruments |
| I22 | Every `CoreOutput::Level` of a feed's instrument, whatever the owner of the order (agent, session, liquidation, core cancel), is reflected in that feed's next release |
| I23 | No subscribe, unsubscribe, resync, query, account view or replay request pushes an ingress item, and none can make the hub close a connection that keeps reading: a replay answer holds at most 1,000 reports. A run with any number of these, and the same scripted admission order, has the same input and output hashes |
| I24 | No market data or report message carries a wall time; `RunStatus.lagNs` and the WS `runStatus` wall times (`startWall`, `endWall`, 13.8.2; with `/api/v1/run` and `/api/v1/status`) are the only wall values on a wire, and none is ever in a record |
| I25 | Each SBE or WS order entry message accepted at the edge is exactly one ingress item; an undecodable one, one with an enumerated field out of range, or an edge rejected one is none |
| I26 | Every stored report carries `acctSeq`; per account, `acctSeq` is contiguous from 1 in commit order in the store, and a replay on SBE and WS skips only the members that dialect has no message for (`SessionOpened`, and on SBE a position mode change, among them); a live flow may skip positions routed to another session (S6); and a replay request from `from` returns exactly the kept reports from `max(from, oldest)` to `through`, at most 1,000, after a `ReplayGap` when `from` is older than the oldest kept, with `latest` the store's latest position |
| I27 | `instSeq`, `defSeq` and `refSeq` are contiguous per feed; the first message after a snapshot carries the snapshot's counter plus 1; a new listing's first market message has `instSeq` 1 |
| I28 | The SBE `reason` values follow the explicit S1 numbers and the `cancelReason` and other enumerated values follow the lists of 13.1 and 13.6; all are append-only: a golden list of `(field, value, name)` fails when a value changes meaning or disappears, or when an S1 name or a core `Outcome` variant has no value |
| I29 | A collateral view of `seq` s reaches a connection only when no committed input with seq at most s that carries outputs of the account's feed is unreleased, and then without waiting for a later release; held views are dropped at `Sealed` (an extension of I19) |

Tests each later slice carries (in addition to section 11):

| Slice | Tests |
|---|---|
| XM4-13 (SBE market data) | `build.rs` validates and generates the schema with `ironsbe-codegen` 0.8.0, and a check on the XML finds no `<enum>`, no optional or constant presence, no nested composite, no non-standard header; round trip of every template, with `Ticks128` above `u64::MAX`, `Quanta128` negative, `Dec128` at scale 0 and 28, and a composite as a field; I21 with a reader on the generated decoders, at every release of an R-M2 run, on a feed with zero latency and one with a fixed latency; config validation refuses a `TopOfBook` external feed; I22 with an agent that only requotes; I27, with a listing during the run under `All` and a `Definitions` subscriber that sees status changes and no gap; snapshot parts across the part size; a stalled reader is dropped and its reconnect resyncs (I13 holds); a connection that sends no logon is closed after `auth_timeout`; connections over `max_connections` are refused before any read; I23 for SBE market data; I24 on every template; I19 at the publisher: a test that would see a delta before its release fails |
| XM4-13b (SBE order entry) | the section 11 conformance suite; Negotiate with bad credentials, a non external account, a wrong flow, and a frame above `fixp_max_message`; Establish with another account; Establish over `max_sessions` refused untaped; `cod` `On`, `Off` and default reach `SessionOpen`; each client to server template is one ingress item (I25); **one test per enumerated inbound field (`side`, `ordType`, `tif`, `by`, `cod`) at an out of range value: edge reject, nothing pushed**; every server template from its core output, `AdlClose` and `LiquidationStatus` included, and `session = 0` on a liquidation order's reports; `session` names the owner after a reconnect; every 13.6.5 row gives one `SessionClose` with its reason, an `on_closed` with no accepted open gives none, and an aborted Establish whose open is later accepted gives one registry close; an `EdgeReject` of a cancel by `OrderId` carries that `orderId` and the FIXP `reqRef`; undispatched items get `EdgeReject RunEnded` before `RunEnded`; a FIXP `RetransmitRequest` within a transport is served without any ingress item; after a reconnect, a replay recovers a fill made while disconnected (I26), with and without a `ReplayGap`; **a store of 50,000 reports, more than the outbound capacity, replayed from 1 in successive bounded requests, with no `SessionClose`, no replayed report ever in the outbound queue, and every report received once (I23)**; a fill replayed after two later fills shows the `cumQty` of its own time (R1); a replayed report equals the live one byte for byte except `replayed`; a re-establish of a closed FIXP session is refused and a new Negotiate succeeds (gate item 9); the `subCode` of `BookRefused` and the `reason` values match the pinned releases and S1 (I28) |
| XM4-14 (WS and REST market data) | the same I21, I22, I27 as XM4-13 on the JSON stream; golden JSON vectors for every message, decoded in Rust and in the TypeScript client (ADR 0015 decision 6); every integer field above 2^53 survives the round trip as a string; a gap injected by a fault in a test client triggers resync; the protocol mismatch, the missing hello and a hello after `auth_timeout` close the connection; every REST query answers from the released view (I19), checked by a run where the at-commit replica and the view differ, and carries the `feedSeq` of a release boundary; a full hub request channel, or no answer in time, answers 503 on REST and `IngressFull:hub` then close on WS; a WS message over `ws_max_message` closes; a silent socket and an idle keep-alive connection close at `auth_timeout` from accept; a write past `write_timeout` closes; I23 and I24 |
| XM4-15 (WS order entry and views) | the section 11 conformance suite on WS; one session per connection; `closeSession` keeps market data flowing; the 13.6.4 reports as JSON, with an unknown enumerated name refused inbound; `reqId` echoed in `edgeReject`; the bounded replay of XM4-13b on WS (I23, I26); account views equal a fold of the account's committed outputs, and the position `lots` of each instrument equal the ledger's position in lots for the account after every input of a scripted run; I29 with a feed latency above zero, on a quiet feed (the view goes at once) and at the end of the run (held views dropped), and the FIFO bound; a mark beside a position comes from the feed view (I19); I25 |
| XM4-17 (frontend base) | the `units` module is the only place that turns ticks, lots or published decimals into display text or back (a lint rule plus a test); ticket text that is not a whole tick or lot is refused; the golden vectors of XM4-14 decode to the same values; an unknown enumerated name is kept as unknown; separate WS connections for market data and orders; the stream state machine of 13.7 against a fake WS client: snapshot, delta, duplicate, gap, resync, a new listing under `All`, disconnect, heartbeat staleness at three intervals, and an `Instruments` subscriber that receives status messages with `defSeq` jumps and does not resync (N2 of the !90 re-review), the `definitions` scope `syncing` until `DefinitionsEnd`, and a collateral amount shown with the welcome's `cashDecimals` |
| XM4-18 and XM4-19 | published values shown byte for byte as received; `RunStatus.lagNs` shown apart from simulated time; a rejection shows its S1 name; a slow market data tab does not close the order session |

### 13.10 Decisions closed and departures

| Id | Decision | Reason | Alternative and why not |
|---|---|---|---|
| D11 | (a): framed TCP from IronSBE 0.8.0, 4 byte length prefix, snapshot on subscribe, on `TcpConnection` with `xynthex-sbe`'s own accept loop and connection tasks (13.5.1) | IronSBE has no multicast publisher or packet layer; a bounded queue per connection needs an awaited send | (b) multicast needs IronSBE.md issue 7; `ironsbe-server` itself has an unbounded per session queue |
| D3 | (b), decided by the owner: the messages and FIXP mapping are 13.6 | | |

Departures from the plan and from earlier sections, each stated where it
applies:

1. The SBE market data transport is `ironsbe-transport`'s
   `TcpConnection`, not `ironsbe-server` (13.5.1), for its unbounded
   per session outbound queue.
2. FIXP sequencing per account across sessions (section 5.6 item 5)
   cannot be built on `FixpAcceptor` v0.5.1, which does not
   re-establish a session on a new transport; account continuity comes
   from `acctSeq` and the account store (13.6.6). XM4-02 amends 5.6.
3. External feeds must be `EveryDelta` (13.2); product scoped instrument
   sets are XM4-09's.
4. No SBE `<enum>` type: every enumerated field is a plain integer
   checked by hand (13.5), because of IronSBE's first variant fallback.
5. No REST order entry (13.8.3): order entry needs a session, and a
   session is a connection.
6. No mass cancel message: the core had no such command (13.1).
   Superseded by issue #22: `OrderCommand::MassCancel` (FIX `q`, SBE
   107, WS `massCancel`).

Upstream gaps found, none blocking X-M4:

- IronFix `FixpAcceptor`: no re-establishment of a FIXP session on a new
  transport (refused with `Unnegotiated`).
- IronSBE `ironsbe-server`: per session outbound queue unbounded, with no
  depth or full signal for a slow consumer policy.
- IronSBE codegen: an undeclared enum value decodes as the first variant
  (`enums.rs`), with no error.
- No upstream acceptor caps connections or bounds the time to
  authenticate; Xynthex does both (13).

## 14. The owner decisions D1 and D3

- **D1.** The edge crates are `xynthex-fix`, `xynthex-sbe` and
  `xynthex-ws`; each holds `IngressHandle`s from `xynthex-gateway` and
  reads the hub, and none depends on another edge crate. The dependency
  test of plan edge rule 1 lists all four. The rules here are stated on
  the driver and edge boundary, which this layout keeps.
- **D3 (b), SBE order entry.** An SBE FIXP connection is one more
  session producer under section 5.6, with no record change. FIXP session
  state is in memory only (IronFix.md gap 7): there is no session resume
  across a venue restart, which section 5.6 states. The message design
  is XM4-03's; the slice is XM4-13b of the plan.
