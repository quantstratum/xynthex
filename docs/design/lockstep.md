# Lockstep: the step protocol (DES-LOCK)

X-M5 slice XM5-01. This document fixes the lockstep clock mode of CORE
4.2: how a controlled agent's actions become core inputs, what a
decision point is, the order and determinism rules, how an episode ends,
what the manifest records, and the tests XM5-08 must pass. It closes
X-M5 decisions D1 and D2 with the options the owner accepted:

- **D1 (a).** A controlled agent's actions enter through the CORE 5.4
  path only: no ingress queue, no thread. A command submitted at a
  decision at `t` arrives at `t + max(think + L, 1 ns)`.
- **D2 (a).** Each episode is one run, with its own seed, `RunId` and
  tape.

Sources: CORE (`docs/design/core-sequencer.md`) 2.1, 2.3, 4.2, 5.4,
5.6, 7.3, 10.1 to 10.3 and 11; `docs/design/gateway.md` 3.5 and 4.2;
ADR 0016 (`docs/adr/0016-rl-environment.md`); the driver as of `main`
(`crates/xynthex-driver/src/scheduler/run.rs`, `agent.rs`). ADR 0016
was drafted assuming D1 (a) and D2 (a), and its model holds: it decides
on the recurring timer at `b_j` and builds the account view from the
reports (ADR 0016 sections 3 and 4), which is the split of section 1.
Two of its texts need an edit, recorded as an XM5-02 follow-up and not
made here: its assumption paragraph (ADR 0016 line 16) goes stale once
this document is merged, and its section 5 must state `max_commands`
(section 4.1). The CORE amendments are in the same MR (section 9).

## 1. Model

Lockstep is AFAP (CORE 4.1) with one or more **controlled agents**. A
controlled agent is an in-process agent (CORE 5.1) whose `on_event`
body is replaced by a shim and an outside controller: the driver
delivers its class 4 events as usual, and the commands it would have
submitted in those calls are supplied by the controller instead.

A controlled agent's deliveries are of two kinds:

- **Decision deliveries** are those of its **decision schedule**: its
  timers, and the subscriptions its descriptor declares as decision
  triggers (CORE 4.2). Each one makes a decision point (section 3). A
  fixed step of `step_ns` is a recurring timer the shim re-arms at each
  delivery. The schedule is part of the run configuration and is served
  by the driver, not chosen by the controller per step.
- **Other deliveries** (execution reports and every other account
  event, CORE 5.5; feed messages of a subscription that is not a
  decision trigger) make no decision point. The shim records them: a
  feed message updates the agent's feed replica, and a report is kept
  and returned with the agent's next decision delivery (section 3).

This is the model of ADR 0016: the agent decides on its timer at `b_j`,
and its account view is built from the reports it received before.

Consequences, all deliberate:

- **A step is one decision.** `run_until_decision` returns only at a
  decision point, so ADR 0016 `step` is exactly `submit` followed by
  `run_until_decision` (section 2). An agent's **decision count** is
  the number of decisions in which it appears; `max_steps` truncates on
  it.
- **Equivalence.** A controlled agent is equivalent to an in-process
  agent that submits only in `on_event` calls for decision deliveries,
  and reads reports and the feed at those calls only (section 10 test
  2). An in-process agent that submits on an execution report has no
  controlled equivalent: under lockstep its reaction waits for its next
  decision.
- There is no ingress queue (CORE 7.3) and no other thread. The
  controller calls the driver; the driver never runs while the
  controller holds a decision. Lockstep has no wall clock, so no
  `t_now` and no `IngressClock` (`run.rs:202`).
- The action sequence and the instant of the controller's `end`
  (section 6) are the only inputs from outside the run. Every core
  input an action causes is an ordinary class 3 agent arrival, and the
  end is a class 0 stop; both are taped like any other input (CORE
  7.2).
- A controlled agent has an `AgentSlot` (`agent.rs:121`), an account, a
  descriptor with `think`, an inbound latency and its own `ClOrdId`
  counter, exactly as an in-process agent. Its descriptor declares tier
  `External` (CORE 5.6), so the run tier is `External`.
- Actions are order commands only (`AgentCommand`, `agent.rs`): new,
  cancel, replace. An action cannot set a timer.

## 2. The driver API

```text
LockstepRun::start(config, seed) -> Result<LockstepRun, config error>
run.run_until_decision()  -> Result<Step, LockstepError>
run.submit(&actions)      -> Result<(), LockstepError>
run.end(reason)           -> Result<LockstepResults, LockstepError>
run.feed(agent)           -> Option<&Feed>   // None: unknown agent

LockstepResults = { run: RunResults, lockstep: LockstepOutcome }
Step     = Decision(Decision) | Ended(LockstepResults)
Decision = { t, agents: [ (AgentId, [DecisionDelivery]) ] }  // key order
DecisionDelivery = { event, feed: FeedSnapshot, reports: [report] }
actions  = [ (AgentId, [ (delivery index, [AgentCommand]) ]) ]
reason   = Terminated | Truncated | Abandoned
```

The run is a state machine with three states: **Running**, **Pending**
(a decision is held) and **Sealed**.

| Call | Allowed in | Effect | Next state |
|---|---|---|---|
| `run_until_decision` | Running | dispatches until the next decision point (section 3) or a run end | Pending, or Sealed |
| `submit` | Pending | pushes the arrivals of the actions (section 4) | Running |
| `end` | Running, Pending | stops and seals the run (section 6) | Sealed |
| `feed` | any | reads the agent's live feed replica | unchanged |

A call in the wrong state is refused with a typed error and changes
nothing (section 7). `run_until_decision` in Pending is refused, so a
decision cannot be skipped silently. `submit` takes exactly the set of
agents in the decision (ADR 0016 section 7): an agent that does not act
is listed with no commands.

`start` builds a fresh run from the configuration and the seed (one
episode, section 5), writes the manifest and runs nothing. ADR 0016
`reset(seed)` is `start` followed by `run_until_decision`; `step` is
`submit` followed by `run_until_decision`.

## 3. Decision points

The driver dispatches events in key order `(t, class, sub, ins)` (CORE
2.1), exactly as AFAP. A **decision point** is an instant `t` at which
at least one decision delivery (section 1) is made to a controlled
agent.

When a class 4 event reaches a controlled agent, the driver calls that
agent's shim in place of `on_event`, at the point where the agent's
`on_event` would have been called. For a decision delivery the shim:

1. snapshots the agent's feed replica, which is the market state the
   agent sees as of this delivery;
2. takes the reports recorded since the agent's previous decision
   delivery;
3. **reserves an insertion block** (section 4.1);
4. re-arms the agent's recurring timer if it has one. As built, the
   scenario's hook re-arms it right after the shim call, at the point
   where the in-process agent re-arms it after its submissions, so the
   timer's `ins` follows the block either way;
5. records the delivery, with its snapshot and reports, in the pending
   decision.

For any other delivery it records it as section 1 says. Other agents
run normally and may submit.

The driver dispatches every event at `t` in key order and stops when
the next event in the queue has a key at a later `t`, or the queue is
empty. Class 4 is the last class of an instant, so by then every core
input at `t` has been taped and applied, and every class 4 event at `t`
has been delivered. It returns `Decision { t, agents }`: every
controlled agent that had at least one decision delivery at `t`, in the
key order of its first one, each with all its decision deliveries at
`t` in key order.

Several controlled agents with decision deliveries at the same `t` form
one batch, as CORE 4.2 requires.

**The observation of a decision delivery is the state as of that
delivery**, not the end of instant `t`: its event, its feed snapshot and
its reports. A class 4 event dispatched later at `t` (a feed message,
another report) is not part of it; a feed message updates the replica
and appears in the snapshot of the next decision delivery, and a report
is returned with the next one. This is what an in-process agent sees in
its `on_event` call. `run.feed(agent)` returns the live replica, which
in Pending is the state at the end of `t`; it is for diagnostics, and
the ADR 0016 observation reads the snapshot (`Feed::top`, `Feed::level`
on either, ADR 0016 section 4). No action taken at `t` can change any of
this state: an action becomes an arrival at `t + 1 ns` or later.

If the class 4 limit per instant (CORE 2.3) is reached at `t`, the run
aborts as in AFAP and `run_until_decision` returns `Ended`. That abort
is the only run end that can follow a controlled delivery at `t`: a
stop is class 0 and a fatal output comes from a core input of class 0
to 3, and all of those at `t` were dispatched before any class 4 event
at `t`. The pending decision is then discarded.

## 4. Submitting actions

`submit(actions)` validates the whole batch before it pushes anything
(section 7). It then, for each agent in the order of the decision, for
each of its entries `(delivery index, commands)` in increasing delivery
index, and for each command in the order given, does what
`AgentApi::submit` does (CORE 5.4, `agent.rs:178`): assigns the next
`ClOrdId` when none is given, takes the inbound latency `L`, and pushes
a class 3 arrival at `t + max(think + L, 1 ns)` with the `ins` of
section 4.1, where `t` is the decision instant. Today the in-process
path has only the fixed inbound latency of the descriptor
(`agent.rs:8-9`, `:128`); XM5-08 adds a drawn one to the in-process
path too, and a `Fixed` model draws nothing, so the goldens keep their
hashes. `ClOrdId` assignment and any `L` draws thus follow delivery
order, then command order, as the agent's successive `on_event` calls
at `t` would. Then the run is
Running again; the arrivals are in the queue when the loop resumes
(CORE 2.3).

### 4.1 Order of the arrivals

The arrivals must sort exactly where the agent's own `on_event` calls
would have put them. With equal arrival instants, CORE 2.1 orders them
by `ins`, the insertion counter, so the order depends on when they are
pushed relative to other agents' pushes at `t`. Pushing them after the
whole instant would put them after every push made later at `t` by
other agents, which an in-process agent would not.

So each decision delivery reserves a block of `max_commands`
consecutive `ins` values, and the counter moves past the block. The
reservation is made **in place, at the shim's call**, inside whatever
code delivers the event, not when the event is popped from the queue.
A scenario hook may deliver one class 4 event to several agents in
turn: the R-M2 hook delivers each second's marks to the market maker,
then wakes the noise trader with the same event
(`crates/xynthex-scenarios/src/rm2.rs:1337-1355`). If one of them is
controlled, its block must sit between the pushes of the agents called
before it and those called after it, as its own pushes would. A block
reserved at the pop would sort before every push of that event.

At `submit`, the commands given for a delivery take the first values
of that delivery's block, in the order given. Unused values are
skipped. `ins` is never taped; only the resulting order is, and that
order is the one the in-process agent produces. With actions per
delivery, a controller that returns an in-process agent's commands
reproduces its run exactly, with no condition on how many deliveries
the agent has at `t` (section 10 test 2).

`max_commands`, the most commands one agent may submit for one
decision delivery, is a run limit declared in the manifest (section 8).
The environment derives it from the action space; ADR 0016 section 5
must state it (follow-up, see the sources).

### 4.2 Latency and the next decision

`L` is drawn from the agent's latency stream (CORE 6) at submission,
in the order of section 4. Nothing requires an arrival to come before
the next decision: an arrival whose instant equals a later decision
instant is dispatched first, since class 3 arrivals at an instant are
dispatched before its class 4 events, and it is then reported to the
agent like any other execution. In the gate profile of ADR 0016
section 3, the decision schedule is the timer alone and validation
requires `think + L_max < step_ns`, so there every command arrives
before the next decision.

## 5. Episodes (D2 a)

- **One episode is one run.** It has its own run seed, its own `RunId`
  (CORE 7.1) and its own run directory with `manifest.xm`, `inputs.xt`
  and `index.xt`. Episodes share nothing at run time: no checkpoint
  exists (CORE 10.1), and none is needed.
- **Seed.** The seed of training episode `k` is chosen by the
  environment (ADR 0016 section 3). The driver sees an ordinary run
  seed.
- **Reset** is a new `start`. The previous run must be Sealed first;
  the environment calls `end` before it starts the next episode.
- **Replay.** Each episode replays on its own: CORE 11 item 1 holds per
  episode, and nothing links two episodes' tapes.

### 5.1 Retention

- **The gate run** (X-M5 section 6 item 1): every episode keeps
  `manifest.xm`, `inputs.xt` and `index.xt`. `outputs.xt` is not
  persisted; the manifest keeps `output_hash` and the index keeps the
  checkpoints, as CORE 10.1 allows. Every kept episode must replay to
  its `output_hash`.
- **Other runs** (exploratory training, evaluation outside the gate):
  every episode keeps `manifest.xm` with `input_hash` and
  `output_hash`. Its `inputs.xt` may be deleted once the episode is
  sealed. Such an episode is then a record of results only: its tier is
  `External`, so it cannot be re-simulated (CORE 11 item 2) and,
  without its tape, cannot be replayed. The registry (DES-REG, D11)
  states which episodes it stores with their tape.

## 6. Ending a run

A lockstep run ends by one of the CORE 2.3 ends, or by `end`.

- **Run ends inside the driver.** The queue drains, the scenario's
  scheduled stop is dispatched, an output is fatal or the run aborts,
  during `run_until_decision`, which seals the tape and returns
  `Ended(results)`, exactly as in AFAP. The scheduled stop is recorded
  as `Completed`, as in every run (`end_reason`,
  `crates/xynthex-scenarios/src/run_files.rs:2052-2062`).
- **`end(reason)`** is how the controller ends an episode before the
  scenario stop: on termination (the controlled account is in `Default`
  or every instrument has settled, ADR 0016 section 3), on truncation
  (`max_steps` decisions, section 1), or because it gives up
  (`Abandoned`). The driver pushes a class 0 stop at `t_last + 1 ns`,
  where `t_last` is the time of the last dispatched event, or at the
  run start if nothing was dispatched yet (as the ingress floor does,
  `crates/xynthex-driver/src/scheduler/ingress.rs:989-995`), and runs
  the loop until the run ends. Class 0 is first in its instant (CORE
  2.2), so no event of a later class at that instant, and no arrival
  pushed by an earlier `submit`, runs before it. The stop is taped like
  any other input, and the run end is recorded like an operator stop:
  `Stopped`. In Pending, `end` discards the pending decision: no
  arrival is pushed.
- **A tie at the end instant.** If a class 0 event is already queued at
  that instant (the scenario's scheduled stop, or another scheduled
  class 0 input), the smaller `ins` dispatches first, and the queued
  event was pushed earlier. If it is the scheduled stop, it ends the
  run as `Completed`, and the stop of `end` is never dispatched and not
  taped. The results still record the lockstep end, so they show that
  `end` was called and that the scenario stop ended the run.
- **`reason`** is not a core input. The manifest records it in the
  results as the lockstep end (section 8), so two tapes that differ
  only by reason have the same `input_hash`.
- **Dropping** a run that is not Sealed calls `end(Abandoned)`; if
  that fails the tape is left unsealed, which replay treats as an
  interrupted run (CORE 10.1).

Replay checks scheduled inputs against the schedule derived from the
config (CORE 7.2). A stop from `end` is not in that schedule, like an
operator stop from ingress. CORE 10.3 is amended to accept it when the
manifest declares a controlled agent (section 9). The acceptance is
keyed on the controlled agent, not on the clock mode, which the
manifest records for information only (CORE 4, 10.2;
`crates/xynthex-tape/src/manifest.rs:153`). The code that changes is
`check_ingress` (`crates/xynthex-scenarios/src/run_files.rs:1640-1663`),
which today accepts an early stop only when external participants were
admitted.

## 7. Errors

`submit` is atomic: it validates the whole batch, then pushes. A
refused `submit` pushes nothing, consumes no `ClOrdId` and no latency
draw, and leaves the run Pending with the same decision.

| Error | When |
|---|---|
| `NotPending` | `submit` with no decision held |
| `Pending` | `run_until_decision` with a decision held |
| `Sealed` | any call after the run is sealed |
| `NotInDecision(AgentId)` | an agent in `actions` is not in the decision |
| `Missing(AgentId)` | an agent in the decision is not in `actions` |
| `Repeated(AgentId)` | an agent appears twice in `actions` |
| `OutOfOrder` | `actions` does not follow the decision's order |
| `UnknownDelivery { agent, index }` | the index names no decision delivery of that agent at `t` |
| `DeliveryOrder { agent, index }` | an agent's delivery indexes are not strictly increasing |
| `TooManyCommands { agent, index, n, max }` | more than `max_commands` commands for one delivery |
| `DuplicateClOrdId(agent, id)` | a supplied `ClOrdId` is not above the agent's last (CORE 5.4) |
| `ClOrdIdExhausted(agent)` | the agent's `ClOrdId` counter overflows |
| `TimeExhausted` (abort) | an arrival instant of `submit`, or the stop instant of `end`, overflows simulated time |

An invalid order (a bad price, an unknown instrument, a cancel of an
unknown order) is not a `submit` error. It is a core input like any
other and produces a reject output when its arrival is dispatched,
exactly as for an in-process agent.

`TimeExhausted` is a schedule error, not a refusal. The run aborts with
cause `Schedule`, the tape is sealed, and `submit` or `end` returns the
abort; the next call returns `Sealed`. Arrivals of the batch pushed
before the error are never dispatched, so they are never taped.

A tape failure (`RunError`) leaves the run unsealed, as in AFAP.

## 8. Manifest

A lockstep run records, in CORE 10.2 terms:

- **Run:** clock mode `Lockstep` (`ClockMode::Lockstep`,
  `xynthex-tape/src/manifest.rs:159`), information only; tier
  `External`; external participants `false`, since there is no ingress
  queue; run limits, which gain `max_commands`.
- **Agents:** a `controlled` flag per agent, recorded as the ids of the
  controlled agents in the lockstep group (see the note below). A controlled agent's kind,
  crate and version name the controller's shim (the environment crate),
  its parameters are the decision schedule, and its tier is `External`.
- **Results:** the end reason of CORE 2.3 (`Stopped` for the stop of
  `end`, `Completed` for the scheduled stop), and for a lockstep run
  the lockstep end: `Terminated`, `Truncated` or `Abandoned` when `end`
  was called, absent otherwise; and the decision count of each
  controlled agent.

`resim` refuses the run, since its tier is `External` (CORE 11; checked
in XM5-09). `replay` accepts it (CORE 11 item 1).

As built (XM5-08): the agents block is opaque to the tape crate, so the
manifest carries the controlled agents in a `lockstep` group
(`xynthex_tape::manifest::Lockstep`), present only when the run has a
controlled agent: `max_commands`; per run, the evaluation `role` and
`training_ref`; per controlled agent in ascending `AgentId` order, its id
(the `controlled` flag) and its `policy_hash` (`docs/design/registry.md`
2.3). The results gain an optional `lockstep` record (`LockstepOutcome`):
the lockstep end and the decision count of each controlled agent, keyed
by the controlled ids. Both are written after the results only when
present, so a run without a controlled agent keeps its bytes; decoding
refuses an empty extension, an empty controlled set, `max_commands` 0,
repeated ids, lockstep results without the group, and decision counts
whose agents are not the controlled ones. The driver side is
`crates/xynthex-driver/src/lockstep.rs`; replay keys the acceptance of an
early stop on the group (`check_ingress`).

As built (XM5-14), the agents record of a controlled agent is in the
scenario's agents block, which the scenario owns. In the R-M2 variant
(section 11), config schema 9 appends the controlled agent's record to
the agents block: its id, its account, the controller's kind, crate and
version, tier `External`, `think`, and its parameters, which are the
decision schedule (the step of its recurring timer). Config schema 10
(XM5-14b) follows it with a second controlled agent's record (agent 3 on
the noise trader's account) and the venue rate limit, and is written
only for a run with one of them (ADR 0016 section 13). Both `step` and
`think` are whole milliseconds, as every R-M2 duration, with
`think < step` and `step` at most the run length;
validation refuses any other value. The agents block
enters the scenario hash, so the decision step enters the `RunId`: two
runs that differ only by their step never share one.

**Requirement on XM5-06 (scenario hash).** A controlled run and an
in-process run of the same scenario and seed must not share a `RunId`.
So the controlled agent ids of the lockstep group enter the scenario
hash (DES-SCEN 6.1), and an absent group hashes differently from any
present one. `role`, `training_ref`, `policy_hash` and `max_commands`
never enter it: the first three so the evaluations of one seed share
the `RunId` (registry.md 2.3), `max_commands` because it is a run
limit, like the class 4 limit per instant.

## 9. CORE amendments (this MR)

- **2.1** `ins` increments on every push, and also when a decision
  delivery reserves a block, which moves it past the block. A `submit`
  pushes with reserved values and does not move it. The pushes are made
  during dispatch, at ingress, at a `submit` (with values reserved
  during dispatch) or at an `end` (outside dispatch, a function of the
  history and of the end call, which is taped). `ins` stays a function
  of the prior history and the taped outside inputs.
- **4.2** points to this document and states the decision point, the
  split of deliveries, the batch and the insertion block.
- **5.6** The run tier is `External` when the run has a controlled
  agent, as well as when it has an ingress queue.
- **7.3** Lockstep controllers are no longer ingress producers. The
  section is titled "Ingress (paced)".
- **2.3** The pseudocode comment and the lockstep paragraph match.
- **10.2** The run tier row names the controlled agent; the run limits
  gain `max_commands`; results gain the lockstep end and the decision
  counts.
- **10.3** A stop that is not in the derived schedule is accepted when
  the manifest declares a controlled agent, as when external
  participants were admitted.
- **17** Review decision 21 no longer says the lockstep wording of 7.3
  is unchanged. `docs/design/gateway.md` 3.5 points here.

## 10. Tests XM5-08 must pass

All in `crates/xynthex-driver/tests/` with a scripted controller, a
small scenario, and at least one non-controlled in-process agent that
submits at the same instants as the controlled agent.

1. **Replay.** A lockstep run with a scripted controller replays its
   input tape under AFAP to the recorded `output_hash` (CORE 9 item 4,
   CORE 11 item 1). Negative: a copy with one flipped action byte in
   `inputs.xt` is refused.
2. **Equivalence with in-process (D1 a).** A controller that returns
   the decisions of an in-process agent `A` (run in the controller, fed
   each decision delivery with its snapshot and reports, its commands
   returned per delivery) gives the `input_hash` and `output_hash` of
   the run where `A` is an ordinary in-process agent that submits only
   on decision deliveries and re-arms its timer after its submissions
   (as the hook does after the shim call, section 3), for the same seed. The scenario must contain:
   an agent that submits before `A` at the same `t` with an arrival tie
   against `A`; an agent called between two decision deliveries of `A`
   at the same `t` that submits with a tie; an inbound latency drawn
   from a distribution, not fixed; and a decision instant equal to an
   arrival instant of `A`. A variant with two controlled agents at the
   same `t` holds too, and one in which `A` is delivered inside a hook
   that calls several agents (section 4.1).
3. **Silence.** A controlled agent that submits no commands at every
   decision gives the hashes of a reference run: the same
   configuration and seed, where that agent is an in-process agent with
   the same descriptor, account and decision schedule whose `on_event`
   never submits (CORE 9 item 6).
4. **Manifest.** The manifest records `Lockstep`, tier `External`,
   external participants `false`, `max_commands`, the `controlled`
   flags, and after `end` the lockstep end and the decision counts.
5. **End.** `end(Terminated)` in Running and in Pending seals a tape
   whose last input is a class 0 stop at `t_last + 1 ns`, with end
   reason `Stopped`; a pending decision's actions are not taped; the
   tape replays to its `output_hash` (the replay accepts the
   unscheduled stop). `end` before the first dispatch puts the stop at
   the run start. `end` when the scheduled stop is queued at
   `t_last + 1 ns` ends the run `Completed` with the lockstep end
   recorded and no second stop taped. A run that reaches the scenario
   stop returns `Ended` from `run_until_decision` with end reason
   `Completed`. Dropping a Running run seals it as `end(Abandoned)`.
6. **Errors.** Each row of section 7 is produced by a test, the
   `TimeExhausted` abort included, and each refused `submit` leaves the
   decision and the hashes unchanged: a later valid `submit` gives the
   hashes of a run with no refused call. A delivery with exactly
   `max_commands` commands is accepted.
7. **Batch.** Two controlled agents with decision deliveries at the
   same `t` appear in one `Decision`, in the order of their first ones,
   each with all its decision deliveries at `t`; their reports and feed
   messages make no decision.
8. **Episodes.** Two episodes with different seeds have different
   `RunId`s and run directories, and each replays on its own.

That `resim` refuses a lockstep run is checked in XM5-09.

## 11. The R-M2 lockstep variant (XM5-14)

The host piece is `xynthex_scenarios::lockstep` (as built). It runs R-M2
without the arbitrageur. The controlled agent, `AgentId(2)`, trades the
arbitrageur's account `ARB`. `Rm2Config::controlled` declares it with
its descriptor and decision step; config schema 9 records it (section 8).
The R-M2 hooks run unchanged and are wrapped:

- The decision schedule is one recurring timer (`Delivery::Decide`) every
  `step` from the run start. The timer is re-armed after the shim call.
- Execution reports to the controlled agent, and the published marks, are
  recorded as reports. The decision feed snapshot is the R-M2 feed replica.
- The stop of `end` is `Control::EndStop`, recorded as an operator stop.

A controlled agent that never submits leaves the AFAP tape of R-M2
without the arbitrageur (section 10 test 3; `tests/lockstep.rs` of
`xynthex-scenarios`).

A sealed episode is written by `run_files::write_lockstep_run`. Its
manifest has clock mode `Lockstep`, tier `External`, config schema 9 and
the lockstep group, which go together: the writer refuses a configuration
without the controlled agent or a group whose ids are not exactly it, the
AFAP writer and runner refuse a controlled agent, and the reader refuses
schema 9 without the group or the group without schema 9. The run
replays with `run_files::replay_run_dir` like any R-M2 run. As built it persists `outputs.xt`, as every R-M2 run
directory does; section 5.1 allows the gate run to keep only the
`output_hash`, and the registry (XM5-09) decides what it stores.

The RL environment (ADR 0016) quotes the R-M2 future in this variant and
hedges on the perpetual, not on spot: R-M2's noise trader takes liquidity
only on the future, so quotes on spot are never filled. That is a decision
of the coordinator (XM5-14).
