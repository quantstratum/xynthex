//! The perpetual book at the lockstep decision instants (XM6-27): with the
//! library rows' decision offset, both sides are present at every decision
//! except in the one sided windows DES-BENCH 4.1 documents, and those are
//! pinned, so a scenario change cannot bring back the timing artifact (a
//! decision on the mark instant, before the maker's refill) silently.

use std::num::NonZeroU64;
use xynthex_core::orders::{OrderKind, Side};
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::lockstep::Step;
use xynthex_scenarios::lockstep_rfull::{LockstepRFull, LockstepRFullRun};
use xynthex_scenarios::rfull::{PERP, RFullConfig};
use xynthex_types::{Lots, SimDuration};

/// The perpetual book of the decision feed at each of 16 decisions (seed
/// 11), each slot buying and selling one lot at market every decision: `B`
/// a bid, `A` an ask, `-` an empty side.
fn sides(base: RFullConfig) -> Vec<String> {
    let ls = LockstepRFull {
        base: RFullConfig {
            controlled: Some(xynthex_bench::slots(
                "rl-controlled",
                "xynthex-rl",
                "0.1.0",
                SimDuration(0),
            )),
            ..base
        },
        max_commands: NonZeroU64::new(9).expect("nonzero"),
    };
    let mut run = LockstepRFullRun::start(&ls, 11).expect("start");
    let mut out = Vec::new();
    loop {
        match run.run_until_decision().expect("runs") {
            Step::Decision(_) if out.len() == 16 => break,
            Step::Decision(d) => {
                let (_, del) = &d.agents[0];
                let t = format!("{:?}", del.last().expect("a delivery").feed);
                let has =
                    |side: &str| t.contains(&format!("(InstrumentId({}), {side}, Ticks(", PERP.0));
                out.push(format!(
                    "{}{}",
                    if has("Buy") { "B" } else { "-" },
                    if has("Sell") { "A" } else { "-" }
                ));
                let new = |side| AgentCommand::New {
                    instrument: PERP,
                    side,
                    qty: Lots(1),
                    kind: OrderKind::Market,
                    cl_ord_id: None,
                };
                let actions = d
                    .agents
                    .iter()
                    .map(|(a, del)| {
                        (
                            *a,
                            vec![(del.len() - 1, vec![new(Side::Buy), new(Side::Sell)])],
                        )
                    })
                    .collect();
                run.submit(&actions).expect("submit");
            }
            Step::Ended(_) => break,
        }
    }
    out
}

fn pinned(s: &str) -> Vec<String> {
    s.split_whitespace().map(str::to_owned).collect()
}

#[test]
fn the_perpetual_book_at_the_decisions() {
    let both = pinned(&"BA ".repeat(16));
    assert_eq!(
        sides(RFullConfig::vol_spike(0)),
        both,
        "vol spike: both sides"
    );
    assert_eq!(
        sides(RFullConfig::expiry_pinning(0)),
        both,
        "expiry pinning: both sides"
    );
    // Jump crash: both sides until the crash at t_0 + 10.5 s (decision 10
    // is at t_0 + 10.25 s); then the levered account's liquidation takes the
    // bids between marks, genuine flow (DES-BENCH 4.1).
    let mut jump = pinned(&"BA ".repeat(10));
    jump.extend(pinned("-A BA -A BA -A BA"));
    assert_eq!(sides(RFullConfig::jump_crash(0)), jump, "jump crash");
    assert_eq!(
        sides(RFullConfig {
            levered: None,
            ..RFullConfig::jump_crash(0)
        }),
        both,
        "jump crash without the levered account: both sides"
    );
    // Funding squeeze: the squeeze's noise buys lift the ask at 13 and 14.
    let mut squeeze = pinned(&"BA ".repeat(12));
    squeeze.extend(pinned("B- B- BA BA"));
    assert_eq!(
        sides(RFullConfig::funding_squeeze(0)),
        squeeze,
        "funding squeeze"
    );
    // Liquidity withdrawal: both sides empty in the withdrawal window.
    let mut withdrawal = pinned(&"BA ".repeat(4));
    withdrawal.extend(pinned("-- -- --"));
    withdrawal.extend(pinned(&"BA ".repeat(9)));
    assert_eq!(
        sides(RFullConfig::liquidity_withdrawal(0)),
        withdrawal,
        "liquidity withdrawal"
    );
}
