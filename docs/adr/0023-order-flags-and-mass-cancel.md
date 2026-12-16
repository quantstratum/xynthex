# ADR 0023: order flags, mass cancel and OCO over FIX

Status: accepted (issues #20, #21, #22, #23).

## Context

- The core had one order kind per `NewOrder` (`OrderKind::Limit` or
  `Market`) and no flag on an order. CORE 5.2 lists a `PostOnly` kind and
  a `MassCancel { scope }` command that were never built; the FIX edge
  refused `ExecInst (18) = 6` and offered no `q` (gateway.md 12.2,
  12.4); SBE and WS had no mass cancel message (gateway.md 13.1, S5).
- Reduce only exists on triggers only (`PlaceTrigger::reduce_only`,
  clipped at fire time by `closable`, `crates/xynthex-core/src/triggers.rs`).
- Inputs are taped (`crates/xynthex-scenarios/src/run_files.rs`), outputs
  hashed (`stable.rs`) and the state checkpointed
  (`crates/xynthex-core/src/checkpoint`); goldens and the R-M3 and R-M4
  fingerprints must not move for runs that do not use a new feature.
  Precedent: a feature that is not used encodes to the old bytes
  (`Triggers::to_bytes` is empty when pristine; `funding_on_grid` in
  1.0.5 takes a new block version only when set).

## Decision

### 1. `OrderFlags` on `NewOrder` (issues #20, #21)

`NewOrder` and the resting `OrderEntry` gain one field, `flags:
OrderFlags { post_only, reduce_only }` (`crates/xynthex-core/src/orders.rs`).
Flags are a property of the order as submitted: a replace keeps them.
`OrderFlags::NONE` is the old behaviour, so every existing caller passes
`NONE` and nothing else changes. Bits: 0 post only, 1 reduce
only; an unknown bit is refused by every decoder.

**Tape.** A flagless order keeps input tag 10, byte for byte. A flagged
order is the new tag 22: the tag 10 fields then the flags byte, which is
never 0 (tags are append only). A recorded run with no flag keeps its
input hash.

**Checkpoint.** `CHECKPOINT_SCHEMA` is 2 (`SCHEMA_ORDER_FLAGS`). The order
table section appends the map `OrderId -> OrderFlags` of the live flagged
orders, non empty, only when there is one; a state with no flagged order
is written as schema 1 byte for byte, so the schema 1 fixtures and the
writer tests do not move. The reader takes schemas 1 and 2 and refuses
an empty map, a flag of an order that is not live, and a schema 1 header
over a map.

### 2. Post only (issue #20)

In `Exchange::admit`, after the limit is known (the collar limit of a
market order), a post-only order whose limit reaches the best opposite
price is rejected `RejectReason::PostOnlyWouldCross` before any book
call: nothing trades, nothing rests. **Reject, not reprice**: a slide
would change the price the client asked for and needs a new report on
every edge. A post-only market order therefore always fails when the
other side has a price. A replace of a post-only order to a new price
that would cross is `ReplaceReject::PostOnlyWouldCross` and the order
stays as it was (price, quantity and queue place). S1 number 32
`PostOnlyWouldCross`; `xenc` tags `RejectReason` 13 and
`ReplaceReject` 9.

Edges: WS `newOrder.postOnly` (optional, left out when false); FIX
`ExecInst (18) = 6` on a plain `D`; SBE schema version 4,
`NewOrder.execInst` (bit 0) with block length 40, a version 3 frame of
block length 39 still decodes with no flag. The frontend ticket has a
Post only box on Limit (under More).

### 3. Reduce only (issue #21)

**Reject, not cap.** A reduce-only order is admitted only when its side
reduces the account's position on the instrument and its quantity, plus
the open quantity of the account's other live reduce-only orders on that
side, is at most the position's size; otherwise it is rejected
`RejectReason::ReduceOnlyWouldIncrease` (S1 33, distinct from S1 31
`ReduceOnly`, which is the account's state). Capping would change the
quantity the client sent and need an amended report on every edge; a
reject keeps every report as it is and the client resends the size it
wants. A replace may shrink a reduce-only order freely; growing it past
the position is `ReplaceReject::ReduceOnlyWouldIncrease` and the order
stays as it was.

The position comes from the ledger: `LedgeredExchange::apply_admitted_from`
reads it for a reduce-only `New` or a replace of a reduce-only order and
hands it to the order flow through `Admission::reduce_only_position` (the
gate's per-input value, like `closes_position`). Without a ledger
(`AdmitAll`) it is unknown and a reduce-only order is refused.

**Resting orders.** After every input (after the triggers), when any
reduce-only order rests, the venue walks them per account, instrument and
side in `OrderId` order, keeps each while the cumulative open quantity
fits in the position on its reducing side, and cancels the rest whole
with the new `CancelReason::ReduceOnly` (`xenc` terminal tag 10; WS
`reduceOnly`, FIX `Text` `ReduceOnly`, SBE `cancelReason` 10). Cut
rather than resize was rejected for the same reason as the cap. The live
reduce-only orders are an index of the order table, rebuilt on restore
and never recorded; with none resting the pass reads nothing and emits
nothing, so runs without reduce-only orders keep their outputs.

**Limit.** The check is at admission and after each input, not inside a
sweep: an order that matches several resting orders of the account in
one input (a plain order and a reduce-only one on the same side, both
hit by one sweep) can still overshoot within that input. The pass then
cancels what is left uncovered. Trigger children keep their own rule
(`closable` at fire time) and are not flagged. A resting reduce-only
trigger is not trimmed to the position (its child is clipped when it
fires), but it is cancelled with `TriggerCancelReason::ReduceOnly`
after an input that changed its position and left it flat or on its
side (CORE 8.3.5), at the same point of the input as a resting
reduce-only order; otherwise a stop left from a closed position stayed
armed and closed the next position opened on the instrument.

Edges: WS `newOrder.reduceOnly`; FIX `ExecInst (18) = E` on a plain `D`
(`6 E` for both flags); SBE `NewOrder.execInst` bit 1. The ticket has a
Reduce only box on Limit and Market (under More).

### 4. Mass cancel (issue #22)

`OrderCommand::MassCancel(MassCancel { owner, account, instrument, side,
triggers })` cancels the sender's own live orders on its account, each
filter optional (`None` is all), in `OrderId` order with the existing
`CancelReason::MassCancel`, then the L2 deltas, as `SessionClose` does.
With `triggers` the sender's open triggers on the same filters are
cancelled after the orders, in trigger id order
(`TriggerCancelReason::Requested`). One input, one answer: the last
output is `CoreOutput::MassCancelled(MassCancelReport { command, orders,
triggers })` with the counts, or `CoreOutput::MassCancelRejected {
command, reason }` with `CancelReject::SessionNotOpen` (the session is
closed) or `NotOwner` (a session naming another account than its own).
A mass cancel that reaches nothing still answers, with zero counts.

**Own orders only.** CORE 5.2 already says so; the cross-session
exception of a cancel by `OrderId` (gateway 5.4) is not extended: a
session's mass cancel never touches another session's orders of the same
account. The web client's Cancel all therefore sends one mass cancel for
its own session's orders and one cancel by `OrderId` per order of another
session.

**No gate.** A mass cancel only removes orders, so the risk gate gives it
no verdict (like a cancel) and it is not rate limited; the venue handles
it before the exchange's command path, like a session close, which keeps
the admission holds of the cancelled orders released by the same
`cancel_orders` call.

**Replay.** Input tape tag 23: owner, account, `Option<InstrumentId>`,
side (0 none, 1 buy, 2 sell), the triggers flag. Output tags 12
(`MassCancelled`: the command as on the tape, then the two counts) and
13 (`MassCancelRejected`: the command, then the cancel reject tag). Both
are new tags, written only when the command is used, so recorded runs and
goldens without it keep their bytes.

Edges: FIX `q` (`MassCancelRequestType` 1 or 7, optional `Side`,
triggers always, since FIX counts stop orders as orders) answered by `r`
with `TotalAffectedOrders`; SBE `MassCancel` (107) and
`MassCancelReport` (130), schema version 4; WS `massCancel` with
`massCancelReport` or `massCancelRejected`. The expiry scope CORE 5.2
lists is not built: no client asked for it, and the instrument filter
covers one expiry's instrument.

### 5. OCO groups over FIX (issue #23)

WS and SBE already place a trigger in a group (`PlaceTrigger.oco`); FIX
now does too, with a custom tag on each leg's `D`: `OcoGroup (20021)`,
the next free tag after `TriggerDirection (20020)`, a decimal `u64`
(`0` or absent for none). The core is unchanged: the venue already
cancels a fired trigger's partners (`TriggerCancelReason::Oco`).

**Custom tag, not `NewOrderList`.** `NewOrderList (E)` with
`ContingencyType (1385) = 1` is the standard form, but `1385` is a FIX
5.0 SP1 field outside the 4.4 dictionary the edge speaks, and a list
message brings list status (`N`) and list cancel (`K`) flows the edge
does not have; one `D` per leg keeps one `ClOrdID` and one `T<id>`
per trigger, so cancels and reports stay as they are. QuickFIX,
QuickFIX/J and IronFix clients send a custom tag after one dictionary
entry (`dict/xynthex-fix44.xml` has it on `D` and `8`).

Every `8` of a grouped trigger carries the group, whichever dialect
placed it; the partner's cancel is an unsolicited `8` `ExecType 4` with
`Text Oco`, as before. A plain (non trigger) `D` with the tag is
`Unsupported`.
