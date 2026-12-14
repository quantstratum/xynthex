//! `max_commands` 9 against the real options environment (XM6-17d2): over
//! every library row, two slots run the options mapping for the profile's
//! 16 decisions with a cap far above 9 and a scripted policy that walks
//! every action kind over every slot (so resting orders build up on many
//! series and the window rolls under them). The most commands one decision
//! asks for (sent plus dropped) is pinned per row: at most 8 with this
//! script and seed. The cap can act when more than 7 orders leave the
//! window at once; the drop rule of ADR 0016 section 5 then applies.

use market_maker_rs::rl::{Lane, OptionsAction, OptionsKind};
use std::collections::BTreeMap;
use std::num::NonZeroU64;
use xynthex_driver::lockstep::Step;
use xynthex_rl::options::{OptionsView, gate_max_commands, options_gate_config};
use xynthex_scenarios::lockstep_rfull::{LockstepRFull, LockstepRFullRun};
use xynthex_scenarios::rfull::{
    CONTROLLED_FIRST, LIBRARY_DECISION_OFFSET, RFullConfig, RFullControlled,
};
use xynthex_tape::manifest::LockstepEnd;
use xynthex_types::{AgentId, SimDuration};

const STEPS: u64 = 16;
const CAP: u64 = 64;

/// The decisions run, the largest number of commands one decision of
/// `base` asks for, and the largest window cancel count.
fn widest(base: RFullConfig) -> (u64, u64, u64) {
    let cfg = options_gate_config(STEPS).expect("config");
    let ls = LockstepRFull {
        base: RFullConfig {
            controlled: Some(RFullControlled {
                count: 2,
                kind: "scripted-options".to_owned(),
                crate_name: "xynthex-rl".to_owned(),
                version: "0.1.0".to_owned(),
                think: SimDuration(0),
                step: SimDuration(1_000_000_000),
                decision_offset: LIBRARY_DECISION_OFFSET,
            }),
            ..base
        },
        max_commands: NonZeroU64::new(CAP).expect("nonzero"),
    };
    let mut run = LockstepRFullRun::start(&ls, 11).expect("start");
    let agents = [AgentId(CONTROLLED_FIRST), AgentId(CONTROLLED_FIRST + 1)];
    let mut views: BTreeMap<AgentId, OptionsView> = agents
        .into_iter()
        .map(|a| (a, OptionsView::new(a)))
        .collect();
    let slots = cfg.profile.option_slots();
    let (mut decisions, mut widest, mut window) = (0_u64, 0_u64, 0_u64);
    loop {
        if decisions == STEPS {
            run.end(LockstepEnd::Truncated).expect("end");
            break;
        }
        let d = match run.run_until_decision().expect("runs") {
            Step::Decision(d) => d,
            Step::Ended(_) => break,
        };
        decisions += 1;
        let mut actions = Vec::new();
        for (k, (agent, deliveries)) in d.agents.iter().enumerate() {
            let view = views.get_mut(agent).expect("view");
            for delivery in deliveries {
                for r in &delivery.reports {
                    view.absorb(r);
                }
            }
            let last = deliveries.len() - 1;
            // Every kind over every slot: quotes and one sided quotes walk
            // the slots, a hedge every fifth decision.
            let j = usize::try_from(decisions).expect("usize") + k;
            let slot = j % slots;
            let kind = match j % 5 {
                0 => OptionsKind::Hedge,
                1 | 4 => OptionsKind::Quote,
                2 => OptionsKind::BidOnly,
                _ => OptionsKind::AskOnly,
            };
            let lane = if kind == OptionsKind::Hedge {
                Lane::Hedge
            } else {
                Lane::Option(slot)
            };
            let size = if kind == OptionsKind::Hedge { 2 } else { 0 };
            let row = cfg
                .profile
                .encode_action(&OptionsAction::new(kind, lane, 0, 0, size))
                .expect("a row");
            let info = view
                .map_heads(&cfg, &deliveries[last].feed, &row, d.t, CAP)
                .expect("maps");
            assert_eq!(info.refused, None);
            let asked = u64::try_from(info.commands.len()).expect("u64") + info.dropped;
            widest = widest.max(asked);
            window = window.max(info.window_cancels);
            actions.push((*agent, vec![(last, info.commands)]));
        }
        run.submit(&actions).expect("submit");
    }
    (decisions, widest, window)
}

#[test]
fn max_commands_9_holds_on_every_library_row() {
    let gate = gate_max_commands(&options_gate_config(STEPS).expect("config").profile);
    assert_eq!(gate, 9, "the gate's max_commands");
    for (name, cfg, want) in [
        ("jump-crash", RFullConfig::jump_crash(0), (8, 6)),
        ("vol-spike", RFullConfig::vol_spike(0), (2, 0)),
        ("funding-squeeze", RFullConfig::funding_squeeze(0), (2, 0)),
        ("expiry-pinning", RFullConfig::expiry_pinning(0), (2, 0)),
        (
            "liquidity-withdrawal",
            RFullConfig::liquidity_withdrawal(0),
            (2, 0),
        ),
    ] {
        let (decisions, asked, window) = widest(cfg);
        assert_eq!(decisions, STEPS, "{name}: decisions");
        assert!(
            asked <= gate,
            "{name}: {asked} commands, over max_commands {gate}"
        );
        assert_eq!((asked, window), want, "{name}: commands and window cancels");
    }
}
