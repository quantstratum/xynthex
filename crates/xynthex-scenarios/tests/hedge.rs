//! ADR 0028: a run with an account in hedge mode.
//!
//! A recorded run gets the mode change, orders that open both legs, a
//! resting close and a trigger on a leg, and a partial close, as inputs. Its
//! run directory replays to its hashes, a checkpoint taken while both legs
//! are open restores to the same state, and the next run starts from the
//! carry with the same legs, pays them their funding, closes one, and
//! verifies in the same way.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use xynthex_core::exchange::CoreInput;
use xynthex_core::orders::{
    NewOrder, OrderCommand, OrderFlags, OrderKind, Owner, PositionSide, Side, Tif,
};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::triggers::{
    PlaceTrigger, TriggerChild, TriggerCommand, TriggerOp, TriggerSource,
};
use xynthex_core::venue::{PositionModeChange, VenueInput, VenueOutput};
use xynthex_driver::scheduler::{Afap, OrderKey};
use xynthex_gateway::feeds::HeldViews;
use xynthex_scenarios::account_carry::{AccountCarry, restore};
use xynthex_scenarios::board::Board;
use xynthex_scenarios::rfull::{
    PERP, RFullConfig, RFullRun, replay, replay_outputs, replay_split, run_with_mode,
};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::run_files::{
    CARRY_VERSION_HEDGE, fingerprint_input, input_bytes, input_from_bytes, replay_any,
    rfull_config_of, write_rfull_run,
};
use xynthex_scenarios::serve::parse_config;
use xynthex_types::{AccountId, AgentId, ClOrdId, Decimal, Lots, SimTime, Ticks};
use xynthex_ws::render::position_side;
use xynthex_ws::wire::Published;

const HEDGER: AccountId = AccountId(100);
const SEC: u64 = 1_000_000_000;

fn fresh(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("hedge-{}", std::process::id()))
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
    dir
}

/// The `seconds` preset, light enough for a test, with one external
/// account of 1,000,000 USDC.
fn scenario() -> RFullConfig {
    let mut cfg = parse_config(
        r#"{ "run_dir": "/nonexistent/r1", "speed": "1",
             "scenario": { "preset": "seconds", "seed": 7, "length": 60 },
             "external": [ { "account": 100, "cash": "1000000000000", "base": "0",
                 "inbound_latency_ns": 0, "max_sessions": 2,
                 "cancel_on_disconnect": true, "feed": 1 } ],
             "external_feeds": [ { "id": 1, "set": "listed", "latency": { "fixed_ns": 1000000 } } ],
             "gateway": {} }"#,
    )
    .expect("config")
    .scenario;
    cfg.options_mms = 1;
    cfg.extra_feeds = 0;
    cfg.latency_agents = 0;
    cfg.noise_traders = 4;
    cfg.strikes.count = 2;
    cfg
}

/// An order of `qty` perpetuals on `leg`: a limit at `price` ticks, or a
/// market order for price 0.
fn order(id: u64, side: Side, price: u128, qty: u64, leg: PositionSide) -> VenueInput {
    VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
        flags: OrderFlags {
            leg: Some(leg),
            ..OrderFlags::NONE
        },
        owner: Owner::Agent(AgentId(HEDGER.0)),
        account: HEDGER,
        cl_ord_id: ClOrdId(id),
        instrument: PERP,
        side,
        qty: Lots(qty),
        kind: if price == 0 {
            OrderKind::Market
        } else {
            OrderKind::Limit {
                price: Ticks(price),
                tif: Tif::Gtc,
            }
        },
    })))
}

/// Runs `cfg` with `extra`, each batch after the inputs of its second, and
/// verifies the record: its directory replays to its hashes, and a
/// checkpoint at `cut` seconds restores to the state it was taken from.
/// Returns the run and every output.
fn recorded(
    name: &str,
    cfg: &RFullConfig,
    extra: Vec<(u64, Vec<VenueInput>)>,
    cut: u64,
) -> (RFullRun, Vec<VenueOutput>) {
    let mut live = run_with_mode(cfg, &mut Afap, true);
    assert_eq!(live.cycles.fatal, None);
    let mut inputs = live.recorded.take().unwrap();
    for (second, batch) in extra {
        let at = SimTime(cfg.start.0 + second * SEC);
        let i = inputs.iter().position(|(_, k, _)| k.t > at).unwrap();
        // A session's commands, a mode change among them, end the instant (row
        // 3), as the driver would place them.
        let row = OrderKey {
            class: 3,
            sub: 0,
            ..inputs[i - 1].1
        };
        let rows: Vec<_> = batch.iter().map(|b| (0, row, b.clone())).collect();
        for input in &batch {
            let bytes = input_bytes(input).unwrap();
            assert_eq!(&input_from_bytes(&bytes).unwrap(), input, "tape round trip");
        }
        inputs.splice(i..i, rows);
    }
    for (i, r) in inputs.iter_mut().enumerate() {
        r.0 = i as u64 + 1;
    }
    let (outputs, venue) = replay_outputs(cfg, &inputs).unwrap();
    let outputs: Vec<VenueOutput> = outputs.into_iter().flatten().collect();
    assert!(!outputs.iter().any(VenueOutput::is_fatal));
    venue.exchange().ledger().check_zero_sum().unwrap();
    live.tape = replay(cfg, &inputs).unwrap();
    live.venue = venue;

    let mut writer = xynthex_tape::TapeWriter::new(Vec::new(), None, Vec::new(), false);
    let cut = SimTime(cfg.start.0 + cut * SEC);
    let (_, cuts) = replay_split(cfg, &inputs, &[cut], &mut writer).unwrap();
    assert_eq!(cuts.len(), 1);
    assert_eq!(cuts[0].before, cuts[0].after);
    let split = writer.seal().unwrap();
    assert_eq!(split.output_hash, live.tape.output_hash);
    assert_eq!(split.input_hash, live.tape.input_hash);

    live.recorded = Some(inputs);
    // The mode change comes from outside the run.
    live.ingress = true;
    let dir = fresh(name);
    let m = write_rfull_run(&dir, cfg, &live, fingerprint_input()).unwrap();
    let back = rfull_config_of(&m).unwrap();
    assert_eq!(
        (&back.hedged, &back.carried_legs, &back.carried),
        (&cfg.hedged, &cfg.carried_legs, &cfg.carried)
    );
    replay_any(&dir, &fingerprint_input(), false).unwrap();
    (live, outputs)
}

fn legs(live: &RFullRun) -> (i64, i64) {
    let ledger = live.venue.exchange().ledger();
    let l = ledger.legs(HEDGER, PERP);
    assert_eq!(l.long.q + l.short.q, ledger.position(HEDGER, PERP).q);
    (l.long.q, l.short.q)
}

/// What the operator's board shows of the hedger after `outputs`, up to
/// their last collateral view: each leg with the entry price and the
/// unrealised `PnL` the hedger's own view has (ADR 0033, QA N220).
fn on_the_board(cfg: &RFullConfig, outputs: &[VenueOutput]) -> (usize, Vec<(String, i64)>) {
    let views = |o: &VenueOutput| matches!(o, VenueOutput::Collateral(v) if v.account == HEDGER);
    let end = outputs.iter().rposition(views).unwrap();
    let outputs = &outputs[..=end];
    let mut board = Board::new(Arc::default()).with_hedged(cfg.hedged.iter().copied());
    let as_out: Vec<Out> = outputs.iter().cloned().map(Out).collect();
    board.observe(cfg.start, &as_out);
    let now = board.now(cfg.start);
    let a = now.accounts.iter().find(|a| a.id == HEDGER.0).unwrap();
    assert!(a.hedge);
    assert_eq!(a.positions, a.lines.len());

    let mut own = HeldViews::new([(HEDGER, 1)], 1);
    own.set_hedged(cfg.hedged.iter().copied());
    own.on_committed(1, cfg.start, outputs);
    let own = own.release(|_| Some(None));
    let rows = &own.last().unwrap().positions;
    assert_eq!(a.lines.len(), rows.len());
    let number = |p: &Published| p.as_str().parse::<Decimal>().unwrap();
    for (line, row) in a.lines.iter().zip(rows) {
        assert_eq!(line.side, row.leg.map(position_side));
        assert_eq!(line.entry_price.as_ref().map(number), row.entry_price);
        let upnl = row.upnl.map(|q| Decimal::from_i128_with_scale(q, 6));
        assert!(upnl.is_some());
        assert_eq!(line.upnl.as_ref().map(number), upnl);
    }
    let legs = a.lines.iter().map(|l| {
        let whole = number(&l.quantity).normalize().to_string();
        (l.side.unwrap().to_owned(), whole.parse().unwrap())
    });
    let legs: Vec<(String, i64)> = legs.collect();
    let net: i64 = legs.iter().map(|l| l.1).sum();
    assert_eq!(number(&a.net), Decimal::from(net));
    (a.positions, legs)
}

/// The outputs before the hedger's last fill.
fn before_the_last_fill(outputs: &[VenueOutput]) -> &[VenueOutput] {
    let fill = |o: &VenueOutput| matches!(o, VenueOutput::Core(CoreOutput::Fill(f)) if f.account == HEDGER);
    &outputs[..outputs.iter().rposition(fill).unwrap()]
}

#[test]
fn a_hedged_run_replays_restores_and_carries_its_legs() {
    use PositionSide::{Long, Short};
    let first = scenario();
    let mode = VenueInput::PositionMode(PositionModeChange {
        account: HEDGER,
        hedge: true,
    });
    let stop = VenueInput::Trigger(TriggerCommand::Place(PlaceTrigger {
        owner: Owner::Agent(AgentId(HEDGER.0)),
        account: HEDGER,
        cl_ord_id: ClOrdId(10),
        instrument: PERP,
        side: Side::Sell,
        qty: Lots(3),
        source: TriggerSource::Mark,
        op: TriggerOp::AtOrBelow,
        level: Ticks(1),
        child: TriggerChild::Market,
        reduce_only: false,
        oco: None,
        leg: Some(Long),
    }));
    let (live, outputs) = recorded(
        "first",
        &first,
        vec![
            (19, vec![mode]),
            (
                20,
                vec![
                    order(1, Side::Buy, 0, 5, Long),
                    order(2, Side::Sell, 0, 5, Short),
                    order(3, Side::Buy, 1, 2, Short),
                    stop,
                ],
            ),
            (40, vec![order(4, Side::Sell, 0, 1, Long)]),
        ],
        30,
    );
    assert!(
        outputs
            .iter()
            .any(|o| matches!(o, VenueOutput::PositionModeChanged(_)))
    );
    assert_eq!(legs(&live), (4, -5));
    let leg = |side: &str, lots: i64| (side.to_owned(), lots);
    assert_eq!(
        on_the_board(&first, &outputs),
        (2, vec![leg("long", 4), leg("short", -5)])
    );
    // A pair that offsets has no net position, and is there all the same.
    assert_eq!(
        on_the_board(&first, before_the_last_fill(&outputs)),
        (2, vec![leg("long", 5), leg("short", -5)])
    );
    let ledger = live.venue.exchange().ledger();
    let held = *ledger.all_legs().get(&(HEDGER, PERP)).unwrap();

    // The next run starts 30 s before the 16:00 UTC funding, which its
    // carried legs are paid.
    let carry = AccountCarry::of_ledger(
        &first,
        "first",
        live.venue.references().index(),
        ledger,
        &[HEDGER],
        &BTreeMap::new(),
    );
    let carry = AccountCarry::from_json(&carry.to_json()).unwrap();
    // The run's totals are the legs': the pair's net position realised part
    // of it at the opening of the short, which the next run would count
    // again as the legs close.
    let net = ledger.position(HEDGER, PERP);
    let crossed = held.long.basis + held.short.basis - net.basis;
    assert_ne!(crossed, 0);
    let totals = carry.accounts[0].totals.unwrap();
    assert_eq!(totals.realised, held.long.realised + held.short.realised);
    assert_eq!(totals.realised, net.realised + crossed);
    assert_eq!(totals.fees, net.fees);
    let mut second = scenario();
    let eight_hours = 8 * 3_600 * SEC;
    let funding = second.start.0.next_multiple_of(eight_hours);
    second.start = SimTime(funding - 30 * SEC);
    let warnings = restore(&mut second, &carry, &BTreeMap::new());
    assert_eq!(second.hedged, vec![HEDGER], "{warnings:?}");
    assert_eq!(second.carried_legs.len(), 1);
    assert_eq!(second.carried_legs[0].long, (held.long.q, held.long.basis));
    assert_eq!(
        second.carried_legs[0].short,
        (held.short.q, held.short.basis)
    );
    assert_eq!(
        carry.previous_run(&second).totals.get(&HEDGER),
        Some(&totals)
    );
    let m = xynthex_scenarios::run_files::rfull_manifest(&second, fingerprint_input()).unwrap();
    assert_eq!(m.carry.map(|b| b.version), Some(CARRY_VERSION_HEDGE));

    let (live, outputs) = recorded(
        "second",
        &second,
        vec![(40, vec![order(1, Side::Buy, 0, 5, Short)])],
        35,
    );
    assert!(outputs.iter().any(|o| matches!(o, VenueOutput::Funding(_))));
    assert_eq!(legs(&live), (4, 0));
    // The legs carried from the run before, then the short one closed.
    assert_eq!(
        on_the_board(&second, before_the_last_fill(&outputs)),
        (2, vec![leg("long", 4), leg("short", -5)])
    );
    assert_eq!(on_the_board(&second, &outputs), (1, vec![leg("long", 4)]));
    let ledger = live.venue.exchange().ledger();
    let (l, net) = (ledger.legs(HEDGER, PERP), ledger.position(HEDGER, PERP));
    // Each leg has its own funding, of opposite signs, and they add up.
    assert_ne!(l.long.funding, 0);
    assert_ne!(l.short.funding, 0);
    assert_eq!(l.long.funding + l.short.funding, net.funding);
    assert_eq!(l.long.fees + l.short.fees, net.fees);
    // The short closed: what it realised is in this run's totals, once.
    let next = AccountCarry::of_ledger(
        &second,
        "second",
        live.venue.references().index(),
        ledger,
        &[HEDGER],
        &BTreeMap::new(),
    );
    let totals = next.accounts[0].totals.unwrap();
    assert_eq!(totals.realised, l.long.realised + l.short.realised);
    assert_ne!(totals.realised, net.realised);
}
