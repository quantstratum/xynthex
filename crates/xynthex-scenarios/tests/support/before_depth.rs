//! The roster of ADR 0035 before its makers took lots past their limits and
//! before its arbitrageurs were all of relations: what pins a hash of a run
//! with three arbitrageurs of parity.

use xynthex_scenarios::roster::{Entry, factory};

/// The factory roster with the actors of `before_depth.json` as they were and
/// without those that came after them.
pub fn actors() -> Vec<Entry> {
    let before: Vec<Entry> =
        serde_json::from_str(include_str!("before_depth.json")).expect("a roster");
    let was = |id: &str| before.iter().find(|e| e.id == id).cloned();
    let mut all = Vec::new();
    for e in factory() {
        if e.id == "arb-relation-1" {
            all.extend((1..=3).filter_map(|n| was(&format!("arb-parity-{n}"))));
        }
        if !["arb-relation-5", "arb-relation-6", "arb-relation-7"].contains(&e.id.as_str()) {
            all.push(was(&e.id).unwrap_or(e));
        }
    }
    all
}

/// The first arbitrageur of parity of it.
#[allow(dead_code, reason = "not every test file that has this needs it")]
pub fn parity() -> Entry {
    let all = actors();
    let found = all.into_iter().find(|e| e.id == "arb-parity-1");
    found.expect("the first of parity")
}
