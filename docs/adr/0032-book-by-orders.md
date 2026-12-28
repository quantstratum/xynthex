# ADR 0032: the book by orders

Status: accepted (28 December 2026).

## Context

The market data gives each price level's total quantity. A strategy that rests
orders needs its place in the queue, and research on order flow needs each
order's arrival, change and end. Exchanges publish it as level 3 data.

## Decision

### 1. A level carries its queue

A client that asks receives, with every level, its orders, first to trade
first: each with its `orderId` and the lots it shows. A change of a level sends
the level's whole queue again, not the change of one order. The client replaces
what it had, so it needs no rule of priority of its own, and the quantities of a
queue always sum to the level's.

The queue comes with the level, in the same release and under the same
`instSeq`. The counters do not depend on who asks, and a client that does not
ask receives what it did before.

### 2. How it is asked for

| Protocol | Asked with | Received |
|---|---|---|
| WebSocket | `"orders": true` in a market data `subscribe` with scope `instruments` or `all` | `orders` in each level of `bookSnapshot` and `bookDelta` |
| REST | `GET /api/v1/book/{id}?orders=true` | `orders` in each level |
| SBE | `Subscribe.orders` 1 (schema version 6) | `BookOrders` (25) after each `BookSnapshot` and `BookDelta` |

FIX has no market data session.

### 3. Where it comes from

The hub derives the queues from the core's committed outputs, with the book's
own rules: a new or moved order goes to the back, a smaller quantity at the
same price keeps the place, an iceberg order goes to the back at each refill.
`Accepted` carries the order's side, quantity and display quantity for this.
They are left out of the stable encoding of outputs and of its `Debug` text, as
a fill's fee is, so no recorded hash changes. A test drives a random flow
through both kinds of book and compares every derived queue with the engine's.

The queue of a level is taken when its input commits and served when the feed
releases that input, as the level is (I19).

### 4. What it tells

The `orderId` is the one the owner's own reports carry, so a participant finds
its place. No owner, account or session is published. The hidden part of an
iceberg order (ADR 0031) is not in the queue. Its refills keep the `orderId`,
as on CME: whoever reads the queues can tell that such an order hides more.

## Consequences

- An iceberg order is hidden from the aggregated book, and recognisable in the
  book by orders after its first refill.
- The stream is larger for a client that asks: every order of a changed level.
- The agents of the simulated market do not read it.
