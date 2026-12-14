//! B2: scheduler push and pop (core-sequencer.md sections 2.1 and 14).
//!
//! The queue is a binary heap on the order key `(t, class, sub, ins)`, as
//! DES-CORE section 2.1 specifies. The benchmark is the classic hold model:
//! the queue is filled with `pending` events, then each step pops the
//! minimum and pushes one new event later in time, so the size stays
//! constant. The cost reported is one pop plus one push.

use crate::rng::SplitMix64;
use crate::stats::{self, Spread};
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::time::Instant;

/// Total order key of a pending event (DES-CORE section 2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    /// Simulated time, ns.
    pub t: u64,
    /// Same-instant class.
    pub class: u8,
    /// Sub-step within class 2, 0 elsewhere.
    pub sub: u8,
    /// Global insertion counter.
    pub ins: u64,
}

/// A pending event: key plus a small payload handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pending {
    /// Order key; compared first.
    pub key: Key,
    /// Index into an event arena (opaque here).
    pub payload: u32,
}

/// Min-queue on [`Key`] with the insertion counter owned by the queue.
#[derive(Debug, Default)]
pub struct Scheduler {
    heap: BinaryHeap<Reverse<Pending>>,
    ins: u64,
}

impl Scheduler {
    /// An empty scheduler with room for `capacity` events.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            heap: BinaryHeap::with_capacity(capacity),
            ins: 0,
        }
    }

    /// Pushes an event; `ins` is assigned here.
    pub fn push(&mut self, t: u64, class: u8, sub: u8, payload: u32) {
        let key = Key {
            t,
            class,
            sub,
            ins: self.ins,
        };
        self.ins += 1;
        self.heap.push(Reverse(Pending { key, payload }));
    }

    /// Pops the minimum event.
    pub fn pop(&mut self) -> Option<Pending> {
        self.heap.pop().map(|Reverse(p)| p)
    }

    /// Number of pending events.
    #[must_use]
    pub fn len(&self) -> usize {
        self.heap.len()
    }

    /// True when no event is pending.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.heap.is_empty()
    }
}

/// Parameters of one B2 run.
#[derive(Debug, Clone, Copy)]
pub struct Params {
    /// Queue size held during the measurement.
    pub pending: usize,
    /// Number of measured pop plus push steps per round.
    pub steps: usize,
    /// Rounds.
    pub rounds: usize,
    /// Seed of the synthetic load.
    pub seed: u64,
}

/// Result of one B2 run.
#[derive(Debug, Clone)]
pub struct Report {
    /// Queue size.
    pub pending: usize,
    /// Batch ns per step (pop plus push), over rounds.
    pub ns_per_step: Spread,
    /// Per-step latency p50, ns, median over rounds (timer included).
    pub p50: u64,
    /// Per-step latency p99, ns, median over rounds (timer included).
    pub p99: u64,
    /// Checksum of popped keys, identical for every run with the same seed.
    pub checksum: u64,
}

/// A time increment drawn from a mix that mimics DES-CORE loads: market
/// data and wakeups a few microseconds ahead, timers milliseconds ahead and
/// GTD deadlines seconds to hours ahead.
fn delta_ns(rng: &mut SplitMix64) -> u64 {
    match rng.below(100) {
        0..=59 => 1_000 + rng.below(100_000), // 1 us to 0.1 ms
        60..=89 => 1_000_000 + rng.below(1_000_000_000), // 1 ms to 1 s
        _ => 1_000_000_000 + rng.below(3_600_000_000_000), // 1 s to 1 h
    }
}

fn class_and_sub(rng: &mut SplitMix64) -> (u8, u8) {
    match rng.below(10) {
        0 => (2, 1 + rng.below(8) as u8),
        1 => (1, 0),
        2..=6 => (3, 0),
        _ => (4, 0),
    }
}

fn fill(sched: &mut Scheduler, rng: &mut SplitMix64, pending: usize) {
    for i in 0..pending {
        let (class, sub) = class_and_sub(rng);
        sched.push(delta_ns(rng), class, sub, i as u32);
    }
}

/// Runs B2 for one queue size.
#[must_use]
pub fn run(p: Params) -> Report {
    let mut batch = Vec::with_capacity(p.rounds);
    let mut p50s = Vec::with_capacity(p.rounds);
    let mut p99s = Vec::with_capacity(p.rounds);
    let mut checksum = 0u64;
    for round in 0..p.rounds {
        // Batch pass: no per-step timer.
        let mut rng = SplitMix64::new(p.seed ^ round as u64);
        let mut sched = Scheduler::with_capacity(p.pending + 1);
        fill(&mut sched, &mut rng, p.pending);
        let mut sum = 0u64;
        let start = Instant::now();
        for _ in 0..p.steps {
            let Some(ev) = sched.pop() else { break };
            sum = sum.wrapping_mul(31).wrapping_add(ev.key.t ^ ev.key.ins);
            let (class, sub) = class_and_sub(&mut rng);
            sched.push(ev.key.t + delta_ns(&mut rng), class, sub, ev.payload);
        }
        let elapsed = start.elapsed().as_nanos() as f64;
        batch.push(elapsed / p.steps as f64);
        if round == 0 {
            checksum = sum;
        }

        // Latency pass: same load, a timer around each step.
        let mut rng = SplitMix64::new(p.seed ^ round as u64);
        let mut sched = Scheduler::with_capacity(p.pending + 1);
        fill(&mut sched, &mut rng, p.pending);
        let mut h = stats::histogram();
        for _ in 0..p.steps {
            let a = Instant::now();
            let Some(ev) = sched.pop() else { break };
            let (class, sub) = class_and_sub(&mut rng);
            sched.push(ev.key.t + delta_ns(&mut rng), class, sub, ev.payload);
            stats::record(&mut h, a.elapsed().as_nanos() as u64);
        }
        p50s.push(h.value_at_quantile(0.5) as f64);
        p99s.push(h.value_at_quantile(0.99) as f64);
    }
    Report {
        pending: p.pending,
        ns_per_step: Spread::of(&batch),
        p50: Spread::of(&p50s).median as u64,
        p99: Spread::of(&p99s).median as u64,
        checksum,
    }
}

#[cfg(test)]
mod tests {
    use super::{Params, Scheduler, run};

    #[test]
    fn pops_in_key_order_with_insertion_tiebreak() {
        let mut s = Scheduler::with_capacity(8);
        s.push(10, 3, 0, 0);
        s.push(10, 2, 3, 1);
        s.push(10, 2, 1, 2);
        s.push(5, 4, 0, 3);
        s.push(10, 3, 0, 4);
        let order: Vec<u32> = std::iter::from_fn(|| s.pop().map(|p| p.payload)).collect();
        assert_eq!(order, vec![3, 2, 1, 0, 4]);
        assert!(s.is_empty());
    }

    #[test]
    fn deterministic_checksum() {
        let p = Params {
            pending: 1000,
            steps: 5000,
            rounds: 1,
            seed: 1,
        };
        assert_eq!(run(p).checksum, run(p).checksum);
    }
}
