# ADR 0031: iceberg orders

Status: accepted (28 December 2026).

## Context

A participant that works a large resting order tells the market its size. An
iceberg order shows a part and hides the rest. The books come from
`orderbook-rs`, which has the order type already, so the venue exposes it and
builds no matching of its own.

## Decision

### 1. The order

A new order may carry a **display quantity**. The book shows that many lots at
a time. When what shows is filled, the same quantity shows again, at the back
of the queue of its price, until the order is filled. It is a flag of the
order (`OrderFlags::display`), as post only and reduce only are (ADR 0023), and
goes with both and with a leg (ADR 0028).

It is refused (`InvalidDisplayQty`, S1 36) when it is 0, under the
instrument's minimum quantity, over the order's quantity, under a hundredth of
it, or on an order that does not rest (a market order, an IOC or a FOK). The
hundredth bounds the fills that one incoming order can make of another: each
tranche it takes is a trade of its own.

### 2. The book's order type

`orderbook-rs` has two types that hide a part. Its `IcebergOrder` refills with
the quantity that showed before the last match, so a partial fill shrinks every
later tranche. Its `ReserveOrder` with `replenish_amount` set refills with a
fixed quantity. The venue submits the second, with a threshold of one lot and
automatic replenishment. An order whose display quantity is its whole quantity
is a plain order in the book.

### 3. A replace

The order keeps its display quantity. The engine sizes only the visible part of
such an order in place, so a replace that changes the price or the quantity, a
smaller one too, cancels the order and adds it again: it shows a full tranche
and goes to the back of the queue. A replace that changes nothing keeps its
place. A quantity over a hundred tranches is refused `InvalidDisplayQty`, and
the order stays as it was.

### 4. An order that trades on entry

What does not trade rests. What shows of it is what the match left of the first
tranche, or a new one, never more than the display quantity.

### 5. What the market sees

The hidden quantity is in no public data: the levels, the depth, the best
prices' quantities and the liquidation's view of the book count what shows. The
average price that the marks and the index of premiums use does too: from the
engine's simulated order it would have moved with a hidden quantity, so where a
level hides one the venue walks the visible levels instead. A fill or kill
order does count it, since it can trade with it; its answer says no more than
trading would.

The owner is told: `displayQty` in the open orders and in `orderAccepted`,
`MaxFloor (111)` in FIX reports.

### 6. The protocols

| Protocol | Field |
|---|---|
| WebSocket, REST | `displayQty` of `newOrder` and of `POST /api/v1/orders`, absent for a plain order |
| SBE | `NewOrder.displayQty`, `OrderAccepted.displayQty`, schema version 6, 0 for a plain order |
| FIX | `MaxFloor (111)` on a `D`; on a `G` it may restate the order's, not change it |

A trigger's child shows whole: none of the trigger messages takes the field.

### 7. Recorded runs

An order with no display quantity keeps its bytes on the input tape and in the
checkpoint. One with it sets bit 4 of the flags' byte, and the quantity follows.
A checkpoint keeps how much of the order shows, so a restored venue answers the
next order as the one that wrote it.

## Consequences

- In the aggregated book a client learns of a hidden quantity only by trading
  with it. The book by orders shows each refill (ADR 0032).
- No participant of the simulated market sends iceberg orders yet, so recorded
  runs do not change.
