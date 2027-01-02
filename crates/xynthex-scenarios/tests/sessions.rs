//! XM4-07a: the core session lifecycle (CORE 2.2, 7.1, 7.3;
//! `docs/design/gateway.md` sections 5 and 11).
//!
//! The ingress queue (XM4-06) is not on `main` yet, so these tests put the
//! session inputs into a recorded tape by hand, at the keys the driver
//! would give them (class 0 for an open, class 3 for a close), and replay
//! it on a venue with declared external accounts.

use xynthex_core::exchange::CoreInput;
use xynthex_core::orders::{CancelOrder, ReplaceOrder};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::{CancelReason, CoreOutput, Terminal};
use xynthex_core::scenario_margin::{MarginRule, PmParams};
use xynthex_core::sessions::{CloseReason, ExternalAccount, OpenReject, SessionClose, SessionOpen};
use xynthex_core::venue::Venue;
use xynthex_core::venue::{VenueInput, VenueOutput};
use xynthex_driver::scheduler::OrderKey;
use xynthex_scenarios::rm2::{
    Recorded, ReplayError, Rm2Config, replay_venue, replay_venue_external, run,
};
use xynthex_scenarios::run_files::{CONFIG_SCHEMA, config_of, fingerprint_input, manifest};
use xynthex_scenarios::run_files::{
    RunFileError, check_ingress, input_bytes, input_from_bytes, is_ingress_origin,
};
use xynthex_scenarios::stable::Stable;
use xynthex_tape::manifest::StopCondition;
use xynthex_types::xenc::to_bytes;
use xynthex_types::{AccountId, ClOrdId, Decimal, SessionId, SimDuration, SimTime, Ticks};
use xynthex_types::{BaseQ, CashQ, FeedId, Lots, OrderId};

/// The declared external account of these tests (config schema 7).
const EXT: AccountId = AccountId(100);

fn external(cash: i128) -> ExternalAccount {
    ExternalAccount {
        account: EXT,
        cash: CashQ(cash),
        base: BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }
}

fn tiny() -> Rm2Config {
    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let mut cfg = Rm2Config::short(7);
    cfg.duration = m(3);
    cfg.expiry = m(2);
    cfg.funding = m(1);
    cfg.strikes = vec![100];
    cfg.external = vec![external(10_000_000_000_000)];
    cfg
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The recorded tape of the tiny run, and the first agent order in it.
fn base() -> (Rm2Config, Vec<Recorded>, NewOrder) {
    let cfg = tiny();
    let live = run(&cfg);
    let recorded = live.tape.recorded;
    let order = recorded
        .iter()
        .find_map(|r| match &r.input {
            VenueInput::Order(CoreInput::Order(OrderCommand::New(o))) => Some(*o),
            _ => None,
        })
        .expect("an agent order");
    (cfg, recorded, order)
}

/// `inserts` placed after the first input `i` whose successor is at least
/// `inserts.len() + 1` ns later, each at `t_i + n` ns with its class; seqs
/// and `ins` renumbered.
fn splice(recorded: &[Recorded], inserts: &[(u8, VenueInput)]) -> (Vec<Recorded>, u64) {
    let gap = inserts.len() as u64 + 1;
    let i = recorded
        .windows(2)
        .position(|w| {
            w[0].key.t.0 + gap < w[1].key.t.0 && matches!(w[0].input, VenueInput::Order(_))
        })
        .expect("a gap");
    let t0 = recorded[i].key.t.0;
    let mut out: Vec<Recorded> = recorded[..=i].to_vec();
    for (n, (class, input)) in inserts.iter().enumerate() {
        out.push(Recorded {
            seq: 0,
            key: OrderKey {
                t: SimTime(t0 + n as u64 + 1),
                class: *class,
                sub: 0,
                ins: 0,
            },
            input: input.clone(),
        });
    }
    out.extend(recorded[i + 1..].iter().cloned());
    for (n, r) in out.iter_mut().enumerate() {
        r.seq = n as u64 + 1;
        r.key.ins = r.seq;
    }
    (out, i as u64 + 2)
}

fn open(account: AccountId) -> VenueInput {
    VenueInput::SessionOpen(SessionOpen {
        account,
        cancel_on_disconnect: true,
    })
}

fn close(session: u32) -> VenueInput {
    VenueInput::SessionClose(SessionClose {
        session: SessionId(session),
        reason: CloseReason::Disconnect,
    })
}

/// A buy of `template`'s instrument at 1 tick, owned by session 1: far below
/// the market, so it rests.
fn resting(template: &NewOrder, cl: u64) -> VenueInput {
    VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: Owner::Session(SessionId(1)),
        account: EXT,
        cl_ord_id: ClOrdId(cl),
        side: Side::Buy,
        kind: OrderKind::Limit {
            price: Ticks(1),
            tif: Tif::Gtc,
        },
        ..*template
    })))
}

fn outputs_of(lines: &[String], seq: u64) -> Vec<&String> {
    let p = format!("{seq} ");
    lines.iter().filter(|l| l.starts_with(&p)).collect()
}

/// Golden `xenc` vectors of the session records and the speed change
/// records (gateway.md 11, XM4-07a; the speed change records come from
/// XM4-05). No record carries a time, a latency or a transport field.
#[test]
fn golden_vectors() {
    let k = Decimal::new(25, 2);
    let cases_in: [(VenueInput, &str); 4] = [
        (open(AccountId(7)), "110700000001"),
        (
            VenueInput::SessionOpen(SessionOpen {
                account: AccountId(258),
                cancel_on_disconnect: false,
            }),
            "110201000000",
        ),
        (
            VenueInput::SessionClose(SessionClose {
                session: SessionId(3),
                reason: CloseReason::SlowConsumer,
            }),
            "120300000003",
        ),
        (
            VenueInput::SpeedChange(k),
            "100219000000000000000000000000000000",
        ),
    ];
    for (input, want) in &cases_in {
        let bytes = input_bytes(input).unwrap();
        assert_eq!(hex(&bytes), *want, "{input:?}");
        assert_eq!(&input_from_bytes(&bytes).unwrap(), input);
    }
    let cases_out: [(VenueOutput, &str); 6] = [
        (
            VenueOutput::SessionOpened {
                session: SessionId(1),
                account: AccountId(7),
            },
            "0f0100000007000000",
        ),
        (
            VenueOutput::SessionOpenRejected {
                account: AccountId(7),
                reason: OpenReject::NotExternal,
            },
            "100700000001",
        ),
        (
            VenueOutput::SessionOpenRejected {
                account: AccountId(9),
                reason: OpenReject::UnknownAccount,
            },
            "100900000000",
        ),
        (
            VenueOutput::SessionClosed {
                session: SessionId(1),
                reason: CloseReason::Operator,
                cancelled: 2,
            },
            "11010000000402000000",
        ),
        (
            VenueOutput::SessionCloseRejected {
                session: SessionId(4),
            },
            "1204000000",
        ),
        (
            VenueOutput::SpeedChanged(k),
            "0e0219000000000000000000000000000000",
        ),
    ];
    for (output, want) in &cases_out {
        assert_eq!(
            hex(&to_bytes(&Stable(output)).unwrap()),
            *want,
            "{output:?}"
        );
    }
    // A record with an unknown close reason or an out of range flag does
    // not decode.
    assert!(input_from_bytes(&[18, 3, 0, 0, 0, 5]).is_err());
    assert!(input_from_bytes(&[17, 7, 0, 0, 0, 2]).is_err());
    // Cancel reason 9, `SessionLimit` (2) and close
    // reasons 0, 1 and 2.
    let more_out: [(VenueOutput, &str); 2] = [
        (
            VenueOutput::Core(CoreOutput::Done {
                order: xynthex_types::OrderId(5),
                terminal: Terminal::Cancelled(CancelReason::SessionClose),
            }),
            "070805000000000000000109",
        ),
        (
            VenueOutput::SessionOpenRejected {
                account: AccountId(7),
                reason: OpenReject::SessionLimit,
            },
            "100700000002",
        ),
    ];
    for (output, want) in &more_out {
        assert_eq!(
            hex(&to_bytes(&Stable(output)).unwrap()),
            *want,
            "{output:?}"
        );
    }
    for (reason, want) in [
        (CloseReason::Logout, "120200000000"),
        (CloseReason::Disconnect, "120200000001"),
        (CloseReason::HeartbeatTimeout, "120200000002"),
    ] {
        let input = VenueInput::SessionClose(SessionClose {
            session: SessionId(2),
            reason,
        });
        let bytes = input_bytes(&input).unwrap();
        assert_eq!(hex(&bytes), want, "{input:?}");
        assert_eq!(input_from_bytes(&bytes).unwrap(), input);
    }
}

/// A session open changes no resting order and posts nothing (I8); ids are
/// dense among accepted opens; cancel on disconnect cancels exactly the
/// session's resting orders, with the L2 deltas of the touched levels (I9).
#[test]
fn lifecycle_on_a_replayed_tape() {
    let (cfg, recorded, template) = base();
    let account = EXT;
    let inserts = [
        (0, open(AccountId(999_999))),
        (0, open(account)),
        (0, open(account)),
        (3, resting(&template, 900_001)),
        (3, resting(&template, 900_002)),
        (3, close(1)),
        (3, close(1)),
        (3, close(7)),
    ];
    let (tape, first) = splice(&recorded, &inserts);
    let (lines, _, venue) = replay_venue(&cfg, &tape).unwrap();
    let s = |n: u64| outputs_of(&lines, first + n);
    // Unknown account, then an accepted open with id 1, then the limit.
    assert_eq!(s(0).len(), 1);
    assert!(s(0)[0].contains("SessionOpenRejected") && s(0)[0].contains("UnknownAccount"));
    assert_eq!(s(1).len(), 1);
    assert!(s(1)[0].contains("SessionOpened { session: SessionId(1)"));
    assert!(s(2)[0].contains("SessionLimit"));
    // The two orders rest.
    assert!(s(3).iter().any(|l| l.contains("Accepted")));
    assert!(s(4).iter().any(|l| l.contains("Accepted")));
    // The close cancels both, then the L2 delta of the level, then closes.
    let c = s(5);
    let cancels = c
        .iter()
        .filter(|l| l.contains("Cancelled(SessionClose)"))
        .count();
    assert_eq!(cancels, 2, "{c:#?}");
    assert!(c.iter().any(|l| l.contains("Level(")), "{c:#?}");
    assert!(
        c.last()
            .unwrap()
            .contains("SessionClosed { session: SessionId(1), reason: Disconnect, cancelled: 2 }")
    );
    // A second close, and a close of a session never opened, are rejected.
    assert!(s(6)[0].contains("SessionCloseRejected { session: SessionId(1) }"));
    assert!(s(7)[0].contains("SessionCloseRejected { session: SessionId(7) }"));
    // No order of the session is left; the venue's other orders are those
    // of the run without the session.
    let owner = Owner::Session(SessionId(1));
    assert!(
        venue
            .exchange()
            .exchange()
            .table()
            .iter()
            .all(|e| e.owner != owner)
    );
    let (_, _, plain) = replay_venue(&cfg, &recorded).unwrap();
    let ids = |v: &xynthex_core::venue::Venue| {
        let mut ids: Vec<_> = v
            .exchange()
            .exchange()
            .table()
            .iter()
            .map(|e| e.id)
            .collect();
        ids.sort_unstable();
        ids
    };
    assert_eq!(ids(&venue), ids(&plain));
    assert_eq!(venue.sessions().open_count(account), 0);
}

/// I8 directly: the state after a `SessionOpen` equals the state before it,
/// except for the session table.
#[test]
fn an_open_changes_no_order_and_no_balance() {
    let (cfg, recorded, _) = base();
    let (tape, first) = splice(&recorded, &[(0, open(EXT))]);
    let before = &tape[..usize::try_from(first - 1).unwrap()];
    let after = &tape[..usize::try_from(first).unwrap()];
    let (_, _, a) = replay_venue(&cfg, before).unwrap();
    let (lines, _, b) = replay_venue(&cfg, after).unwrap();
    assert_eq!(outputs_of(&lines, first).len(), 1);
    let table = |v: &xynthex_core::venue::Venue| {
        format!(
            "{:?}",
            v.exchange().exchange().table().iter().collect::<Vec<_>>()
        )
    };
    assert_eq!(table(&a), table(&b));
    assert_eq!(
        format!("{:?}", a.exchange().ledger().balances()),
        format!("{:?}", b.exchange().ledger().balances())
    );
    assert_eq!(
        a.exchange().ledger().journal().len(),
        b.exchange().ledger().journal().len()
    );
    assert_eq!(b.sessions().open_count(EXT), 1);
}

/// A close with no cancel on disconnect leaves the session's orders.
#[test]
fn a_close_without_the_flag_leaves_the_orders() {
    let (cfg, recorded, template) = base();
    let inserts = [
        (
            0,
            VenueInput::SessionOpen(SessionOpen {
                account: EXT,
                cancel_on_disconnect: false,
            }),
        ),
        (3, resting(&template, 900_001)),
        (3, close(1)),
    ];
    let (tape, first) = splice(&recorded, &inserts);
    let (lines, _, _) = replay_venue(&cfg, &tape).unwrap();
    let c = outputs_of(&lines, first + 2);
    assert_eq!(c.len(), 1, "{c:#?}");
    assert!(c[0].contains("cancelled: 0"));
}

/// An agent account not declared external is `NotExternal`; with no
/// declaration every open is refused.
#[test]
fn an_undeclared_account_is_not_external() {
    let (cfg, recorded, template) = base();
    let (tape, first) = splice(&recorded, &[(0, open(template.account))]);
    let (lines, _, _) = replay_venue(&cfg, &tape).unwrap();
    let o = outputs_of(&lines, first);
    assert!(o[0].contains("NotExternal"), "{o:#?}");
}

/// Replay checks the row: an open is class 0, a close class 3.
#[test]
fn the_rows_are_checked() {
    let (cfg, recorded, _) = base();
    for (class, input) in [(3, open(EXT)), (0, close(1))] {
        let (tape, first) = splice(&recorded, &[(class, input)]);
        assert_eq!(
            replay_venue(&cfg, &tape).err(),
            Some(ReplayError::WrongRow { seq: first })
        );
    }
}

/// I16: a run with no external participants refuses ingress-origin inputs;
/// a stop and the agents' orders are not ingress-origin.
#[test]
fn ingress_inputs_need_external_participants() {
    let (_, recorded, template) = base();
    assert!(!recorded.iter().any(|r| is_ingress_origin(&r.input)));
    let (tape, first) = splice(&recorded, &[(0, open(EXT))]);
    let inputs = || tape.iter().map(|r| (r.seq, r.key.t, &r.input));
    let scheduled = StopCondition::AtTime(SimTime(cfg_end()));
    assert!(matches!(
        check_ingress(false, false, &scheduled, inputs()),
        Err(RunFileError::UnexpectedIngress { seq }) if seq == first
    ));
    assert!(check_ingress(true, false, &scheduled, inputs()).is_ok());
    // The recorded run ends with its scheduled stop: accepted.
    let plain = || recorded.iter().map(|r| (r.seq, r.key.t, &r.input));
    assert!(matches!(recorded.last().unwrap().input, VenueInput::Stop));
    assert!(check_ingress(false, false, &scheduled, plain()).is_ok());
    for input in [
        close(1),
        VenueInput::SpeedChange(Decimal::ONE),
        resting(&template, 1),
    ] {
        assert!(is_ingress_origin(&input), "{input:?}");
    }
    assert!(!is_ingress_origin(&VenueInput::Stop));
}

/// CORE 10.3 step 3 (XM5-08, `docs/design/lockstep.md` 6): a stop before
/// the scheduled one is refused in a run with no external participants and
/// no controlled agent, and accepted when the manifest declares a
/// controlled agent, which keys the acceptance; a session input is still
/// refused there.
#[test]
fn an_early_stop_is_accepted_with_a_controlled_agent() {
    let (_, recorded, _) = base();
    let scheduled = StopCondition::AtTime(SimTime(cfg_end()));
    let stop_at = recorded[recorded.len() / 2].key.t;
    let mut early: Vec<(u64, SimTime, VenueInput)> = recorded
        .iter()
        .take_while(|r| r.key.t <= stop_at)
        .map(|r| (r.seq, r.key.t, r.input.clone()))
        .collect();
    let seq = early.last().map_or(1, |(seq, ..)| seq + 1);
    early.push((seq, stop_at, VenueInput::Stop));
    fn inputs(v: &[(u64, SimTime, VenueInput)]) -> Vec<(u64, SimTime, &VenueInput)> {
        v.iter().map(|(seq, t, input)| (*seq, *t, input)).collect()
    }
    assert!(matches!(
        check_ingress(false, false, &scheduled, inputs(&early)),
        Err(RunFileError::UnexpectedIngress { seq: s }) if s == seq
    ));
    assert!(check_ingress(false, true, &scheduled, inputs(&early)).is_ok());
    early.push((seq + 1, stop_at, open(EXT)));
    assert!(matches!(
        check_ingress(false, true, &scheduled, inputs(&early)),
        Err(RunFileError::UnexpectedIngress { seq: s }) if s == seq + 1
    ));
}

/// B3 of the XM4-01 review, both ways (gateway.md 3.5; CORE 10.2): a run
/// started with an ingress queue records tier `External` and external
/// participants even when no item arrived, and replays from its directory;
/// a run without a queue records neither, and a tape of it that holds an
/// ingress-origin input is refused (I16).
#[test]
fn external_participants_follow_the_ingress_queue() {
    use std::path::Path;
    use xynthex_driver::scheduler::{
        Ingress, IngressLimits, NoSession, Paced, ScriptedWall, Slowed, Speed,
    };
    use xynthex_scenarios::rm2::{START, run_with_ingress};
    use xynthex_scenarios::run_files::{fingerprint_input, replay_dir, write_run};
    use xynthex_tape::manifest::Tier;
    let cfg = tiny();
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));

    let mut ingress: Ingress<NoSession> = Ingress::new(IngressLimits::default(), START);
    let (wall, script) = ScriptedWall::new(0);
    let mut mode = Slowed {
        inner: Paced::new(wall, Speed::new(Decimal::from(100)).unwrap(), START)
            .with_signal(ingress.signal()),
        script,
        cost: 2_000_000,
    };
    let live = run_with_ingress(&cfg, &mut mode, &mut ingress);
    assert!(live.ingress);
    assert!(
        !live
            .tape
            .recorded
            .iter()
            .any(|r| is_ingress_origin(&r.input))
    );
    let dir = root.join("sessions-ingress-empty");
    let _ = std::fs::remove_dir_all(&dir);
    let m = write_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    assert!(m.run.external_participants);
    assert_eq!(m.run.tier, Tier::External);
    // CORE 11 item 2: `resim` refuses the run by its tier.
    assert!(xynthex_tape::compat::check_resim(&m, &m.build, &m.dependencies.agents).is_err());
    assert!(replay_dir(&dir, &cfg, &fingerprint_input()).is_ok());

    let mut plain = run(&cfg);
    assert!(!plain.ingress);
    let (tape, first) = splice(
        &plain.tape.recorded,
        &[(0, VenueInput::SpeedChange(Decimal::ONE))],
    );
    plain.tape.recorded = tape;
    let dir = root.join("sessions-no-queue");
    let _ = std::fs::remove_dir_all(&dir);
    let m = write_run(&dir, &cfg, &plain, fingerprint_input()).unwrap();
    assert!(!m.run.external_participants);
    assert_ne!(m.run.tier, Tier::External);
    assert!(matches!(
        replay_dir(&dir, &cfg, &fingerprint_input()),
        Err(RunFileError::UnexpectedIngress { seq }) if seq == first
    ));
}

/// The venue validates the declaration.
#[test]
fn the_declaration_is_validated() {
    let (cfg, recorded, template) = base();
    let a = template.account;
    for (external, field) in [
        (vec![(AccountId(999_999), 1)], "external.account"),
        (vec![(a, 1), (a, 2)], "external.repeated"),
        (vec![(a, 0)], "external.max_sessions"),
        // The venue refuses the reserved id itself.
        (
            vec![(xynthex_core::sessions::RESERVED_ACCOUNT, 1)],
            "external.reserved",
        ),
        (
            vec![(a, 1), (xynthex_core::sessions::RESERVED_ACCOUNT, 1)],
            "external.reserved",
        ),
    ] {
        assert_eq!(
            replay_venue_external(&cfg, &recorded, &external).err(),
            Some(ReplayError::External { field })
        );
    }
}

/// I9 on both backends: two sessions of one
/// account rest orders on a linear book at two levels and on an option
/// leaf; closing session 1 cancels exactly its four orders, in
/// `(InstrumentId, OrderId)` order, with the L2 deltas of every touched
/// level, and session 2's orders stay.
#[test]
fn a_close_cancels_exactly_its_orders_on_both_backends() {
    use xynthex_types::{InstrumentKind, Lots};
    let (cfg, recorded, _) = base();
    let (_, _, plain) = replay_venue(&cfg, &recorded).unwrap();
    let kind = |id| {
        plain
            .exchange()
            .ledger()
            .instrument_spec(id)
            .unwrap()
            .spec()
            .kind
    };
    let news: Vec<NewOrder> = recorded
        .iter()
        .filter_map(|r| match &r.input {
            VenueInput::Order(CoreInput::Order(OrderCommand::New(o))) => Some(*o),
            _ => None,
        })
        .collect();
    let linear = *news
        .iter()
        .find(|o| {
            matches!(
                kind(o.instrument),
                InstrumentKind::Perpetual | InstrumentKind::Future
            )
        })
        .unwrap();
    let option = *news
        .iter()
        .find(|o| matches!(kind(o.instrument), InstrumentKind::Option { .. }))
        .unwrap();
    let a = EXT;
    let order = |t: &NewOrder, s: u32, cl: u64, price: u128, qty: u64| {
        VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Session(SessionId(s)),
            account: a,
            cl_ord_id: ClOrdId(cl),
            side: Side::Buy,
            qty: Lots(qty),
            kind: OrderKind::Limit {
                price: Ticks(price),
                tif: Tif::Gtc,
            },
            ..*t
        })))
    };
    let inserts = [
        (0, open(a)),
        (0, open(a)),
        (3, order(&linear, 1, 1, 1, 3)),
        (3, order(&linear, 1, 2, 2, 4)),
        (3, order(&linear, 2, 1, 1, 5)),
        (3, order(&option, 1, 3, 1, 6)),
        (3, order(&option, 2, 2, 1, 7)),
        (3, order(&linear, 1, 4, 1, 2)),
        (
            3,
            VenueInput::SessionClose(SessionClose {
                session: SessionId(1),
                reason: CloseReason::Logout,
            }),
        ),
    ];
    let (tape, first) = splice(&recorded, &inserts);
    let cut = usize::try_from(first).unwrap() - 1 + inserts.len();
    let (lines, _, venue) = replay_venue_external(&cfg, &tape[..cut], &[(a, 2)]).unwrap();
    let close: Vec<String> = outputs_of(&lines, first + 8)
        .into_iter()
        .map(|l| {
            l.split_once(' ')
                .unwrap()
                .1
                .split_once(' ')
                .unwrap()
                .1
                .to_owned()
        })
        .collect();
    assert_eq!(
        close,
        [
            "Core(Done { order: OrderId(12), terminal: Cancelled(SessionClose) })",
            "Core(Done { order: OrderId(13), terminal: Cancelled(SessionClose) })",
            "Core(Done { order: OrderId(17), terminal: Cancelled(SessionClose) })",
            "Core(Done { order: OrderId(15), terminal: Cancelled(SessionClose) })",
            "Core(Level(LevelDelta { instrument: InstrumentId(1), side: Buy, price: Ticks(1), qty: Lots(5) }))",
            "Core(Level(LevelDelta { instrument: InstrumentId(1), side: Buy, price: Ticks(2), qty: Lots(0) }))",
            "Core(Level(LevelDelta { instrument: InstrumentId(3), side: Buy, price: Ticks(1), qty: Lots(7) }))",
            "SessionClosed { session: SessionId(1), reason: Logout, cancelled: 4 }",
        ],
        "{close:#?}"
    );
    // Instrument 1 is linear and 3 an option leaf: both backends.
    assert!(matches!(
        kind(xynthex_types::InstrumentId(1)),
        InstrumentKind::Perpetual | InstrumentKind::Future
    ));
    assert!(matches!(
        kind(xynthex_types::InstrumentId(3)),
        InstrumentKind::Option { .. }
    ));
    let left: Vec<u32> = venue
        .exchange()
        .exchange()
        .table()
        .iter()
        .filter_map(|e| match e.owner {
            Owner::Session(s) => Some(s.0),
            _ => None,
        })
        .collect();
    assert_eq!(left, [2, 2]);
}

fn cfg_end() -> u64 {
    tiny().duration.0
}

/// CORE 10.3 step 3: a stop before the scheduled
/// one is ingress-origin. An R-M2 directory with no external participants
/// whose tape ends with a stop at 60 s instead of 180 s is refused; the
/// scheduled stop replays.
#[test]
fn an_early_stop_needs_external_participants() {
    use std::path::Path;
    use xynthex_scenarios::run_files::{fingerprint_input, replay_dir, write_run};
    let cfg = tiny();
    let mut live = run(&cfg);
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let dir = root.join("sessions-scheduled-stop");
    let _ = std::fs::remove_dir_all(&dir);
    write_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    assert!(replay_dir(&dir, &cfg, &fingerprint_input()).is_ok());
    // Cut the tape after the last input before 60 s and end it with a stop.
    let at = 60_000_000_000;
    let keep = live
        .tape
        .recorded
        .iter()
        .position(|r| r.key.t.0 >= at)
        .unwrap();
    live.tape.recorded.truncate(keep);
    let seq = live.tape.recorded.last().unwrap().seq + 1;
    live.tape.recorded.push(Recorded {
        seq,
        key: OrderKey {
            t: SimTime(at),
            class: 0,
            sub: 0,
            ins: seq,
        },
        input: VenueInput::Stop,
    });
    // A consistent run of the cut tape: its outputs and its ledger.
    let (_, encoded, venue) = replay_venue(&cfg, &live.tape.recorded).unwrap();
    live.tape.encoded = encoded;
    live.venue = venue;
    let dir = root.join("sessions-early-stop");
    let _ = std::fs::remove_dir_all(&dir);
    write_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    assert!(matches!(
        replay_dir(&dir, &cfg, &fingerprint_input()),
        Err(RunFileError::UnexpectedIngress { seq: s }) if s == seq
    ));
}

/// The checks of the flag: a run with
/// a queue and no item has the same input and output records as the same
/// run without a queue; a paced run without a queue stays CrossPlatform and
/// false.
#[test]
fn the_flag_follows_the_queue_not_the_tape() {
    use std::path::Path;
    use xynthex_driver::scheduler::{
        Ingress, IngressLimits, NoSession, Paced, ScriptedWall, Slowed, Speed,
    };
    use xynthex_scenarios::rm2::{START, run_with_ingress, run_with_mode};
    use xynthex_scenarios::run_files::{fingerprint_input, write_run};
    use xynthex_tape::manifest::Tier;
    let cfg = tiny();
    let paced = |signal| {
        let (wall, script) = ScriptedWall::new(0);
        let p = Paced::new(wall, Speed::new(Decimal::from(100)).unwrap(), START);
        Slowed {
            inner: match signal {
                Some(s) => p.with_signal(s),
                None => p,
            },
            script,
            cost: 2_000_000,
        }
    };
    let mut ingress: Ingress<NoSession> = Ingress::new(IngressLimits::default(), START);
    let mut with_queue = paced(Some(ingress.signal()));
    let queued = run_with_ingress(&cfg, &mut with_queue, &mut ingress);
    let mut without = paced(None);
    let plain = run_with_mode(&cfg, &mut without);
    assert!(queued.ingress && !plain.ingress);
    let inputs = |r: &xynthex_scenarios::rm2::Rm2Run| {
        r.tape
            .recorded
            .iter()
            .map(|x| (x.seq, x.key.t, input_bytes(&x.input).unwrap()))
            .collect::<Vec<_>>()
    };
    assert_eq!(inputs(&queued), inputs(&plain));
    assert_eq!(queued.tape.encoded, plain.tape.encoded);
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let dir = root.join("sessions-paced-no-queue");
    let _ = std::fs::remove_dir_all(&dir);
    let m = write_run(&dir, &cfg, &plain, fingerprint_input()).unwrap();
    assert!(!m.run.external_participants);
    assert_eq!(m.run.tier, Tier::CrossPlatform);
}

fn b_open_with(account: AccountId, cancel_on_disconnect: bool) -> VenueInput {
    VenueInput::SessionOpen(SessionOpen {
        account,
        cancel_on_disconnect,
    })
}

fn b_cmd(c: OrderCommand) -> VenueInput {
    VenueInput::Order(CoreInput::Order(c))
}

/// A buy of `template`'s instrument at 1 tick for `account`, owned by
/// `session`: far below the market, so it rests.
fn b_buy(template: &NewOrder, session: u32, account: AccountId, cl: u64) -> VenueInput {
    b_cmd(OrderCommand::New(NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: Owner::Session(SessionId(session)),
        account,
        cl_ord_id: ClOrdId(cl),
        side: Side::Buy,
        kind: OrderKind::Limit {
            price: Ticks(1),
            tif: Tif::Gtc,
        },
        ..*template
    }))
}

fn b_cancel(session: u32, order: OrderId) -> VenueInput {
    b_cmd(OrderCommand::Cancel(CancelOrder {
        owner: Owner::Session(SessionId(session)),
        order,
    }))
}

fn b_session_orders(v: &Venue, session: u32) -> Vec<OrderId> {
    let owner = Owner::Session(SessionId(session));
    v.exchange()
        .exchange()
        .table()
        .iter()
        .filter(|e| e.owner == owner)
        .map(|e| e.id)
        .collect()
}

/// The per-command checks of gateway.md 5.4, each taped: a session that is
/// not open, an account that is not the session's, a duplicate `ClOrdId`
/// within the session (but not across sessions).
#[test]
fn the_per_command_checks() {
    let mut cfg = tiny();
    cfg.external[0].max_sessions = 2;
    let (_, recorded, template) = base_of(&cfg);
    let replace = b_cmd(OrderCommand::Replace(ReplaceOrder {
        owner: Owner::Session(SessionId(1)),
        order: OrderId(1),
        price: Ticks(2),
        qty: Lots(1),
    }));
    let inserts = [
        (3, b_buy(&template, 1, EXT, 1)),
        (3, b_cancel(1, OrderId(1))),
        (3, replace),
        (0, open(EXT)),
        (0, open(EXT)),
        (3, b_buy(&template, 1, template.account, 2)),
        (3, b_buy(&template, 1, EXT, 3)),
        (3, b_buy(&template, 1, EXT, 3)),
        (3, b_buy(&template, 2, EXT, 3)),
    ];
    // The opens are class 0 at a later instant than the class 3 items
    // before them, so the keys stay ordered.
    let (tape, first) = splice(&recorded, &inserts);
    let (lines, _, _) = replay_venue(&cfg, &tape).unwrap();
    let s = |n: u64| outputs_of(&lines, first + n);
    assert!(s(0)[0].contains("reason: SessionNotOpen"), "{:#?}", s(0));
    assert!(s(1)[0].contains("CancelRejected") && s(1)[0].contains("SessionNotOpen"));
    assert!(s(2)[0].contains("ReplaceRejected") && s(2)[0].contains("SessionNotOpen"));
    assert!(s(5)[0].contains("SessionAccountMismatch"));
    assert!(s(6).iter().any(|l| l.contains("Accepted")));
    assert!(s(7)[0].contains("DuplicateClOrdId"));
    assert!(s(8).iter().any(|l| l.contains("Accepted")), "{:#?}", s(8));
}

/// External orders pass the same collateral check as an agent's, under both
/// margin rules: an account with no cash is refused, and the refusal is
/// taped. The ledger reconciles after every input (the replay checks it).
#[test]
fn collateral_is_checked_under_both_rules() {
    for rule in [MarginRule::M2, MarginRule::ScenarioPm(PmParams::default())] {
        let mut cfg = tiny();
        cfg.margin_rule = rule.clone();
        cfg.external = vec![external(0)];
        let (_, recorded, template) = base_of(&cfg);
        let inserts = [(0, open(EXT)), (3, b_buy(&template, 1, EXT, 1))];
        let (tape, first) = splice(&recorded, &inserts);
        let (lines, _, _) = replay_venue(&cfg, &tape).unwrap();
        let o = outputs_of(&lines, first + 1);
        assert!(o[0].contains("InsufficientCollateral"), "{rule:?}: {o:#?}");
    }
}

/// The cross-session cancel of CORE 5.2 as amended: a session cancels by
/// `OrderId` a resting order of a closed session of its account; a replace
/// of it, and a cancel of an agent's order, are `NotOwner`.
#[test]
fn a_session_cancels_another_sessions_order_of_its_account() {
    let cfg = tiny();
    let (_, recorded, template) = base_of(&cfg);
    let prefix = [
        (0, b_open_with(EXT, false)),
        (3, b_buy(&template, 1, EXT, 1)),
        (3, close(1)),
        (0, open(EXT)),
    ];
    // Learn the order's id from a replay of the prefix.
    let (probe, _) = splice(&recorded, &prefix);
    let (_, _, v) = replay_venue(&cfg, &probe).unwrap();
    let ids = b_session_orders(&v, 1);
    assert_eq!(ids.len(), 1);
    let order = ids[0];
    let agent_order = v
        .exchange()
        .exchange()
        .table()
        .iter()
        .find(|e| matches!(e.owner, Owner::Agent(_)))
        .map(|e| e.id)
        .unwrap();
    let replace = b_cmd(OrderCommand::Replace(ReplaceOrder {
        owner: Owner::Session(SessionId(2)),
        order,
        price: Ticks(2),
        qty: Lots(1),
    }));
    let mut inserts = prefix.to_vec();
    inserts.extend([
        (3, replace),
        (3, b_cancel(2, agent_order)),
        (3, b_cancel(2, order)),
    ]);
    let (tape, first) = splice(&recorded, &inserts);
    let (lines, _, venue) = replay_venue(&cfg, &tape).unwrap();
    let s = |n: u64| outputs_of(&lines, first + n);
    assert!(
        s(4)[0].contains("ReplaceRejected") && s(4)[0].contains("NotOwner"),
        "{:#?}",
        s(4)
    );
    assert!(s(5)[0].contains("CancelRejected") && s(5)[0].contains("NotOwner"));
    assert!(
        s(6).iter().any(|l| l.contains("Cancelled(Requested)")),
        "{:#?}",
        s(6)
    );
    assert!(b_session_orders(&venue, 1).is_empty());
}

/// The manifest records the external accounts (config schema 7) and reads
/// them back; an invalid declaration is refused before any constructor.
#[test]
fn the_manifest_declares_the_external_accounts() {
    let cfg = tiny();
    let m = manifest(&cfg, fingerprint_input()).unwrap();
    assert_eq!(m.initial_config.version, CONFIG_SCHEMA);
    // Declared external accounts alone do not make the run accept ingress.
    assert!(!m.run.external_participants);
    assert_eq!(config_of(&m).unwrap(), cfg);
    for bad in [
        |e: &mut ExternalAccount| e.max_sessions = 0,
        |e: &mut ExternalAccount| e.account = AccountId(1),
        |e: &mut ExternalAccount| e.cash = CashQ(-1),
        |e: &mut ExternalAccount| e.inbound_latency_ns = u64::MAX,
        // Each bound at its edge.
        |e: &mut ExternalAccount| e.cash = CashQ(1_000_000_000_000_001),
        |e: &mut ExternalAccount| e.base = BaseQ(1_000_000_000_000_001),
        |e: &mut ExternalAccount| e.base = BaseQ(-1),
        |e: &mut ExternalAccount| e.inbound_latency_ns = 60_000_000_001,
    ] {
        let mut c = cfg.clone();
        bad(&mut c.external[0]);
        let m = manifest(&c, fingerprint_input()).unwrap();
        assert!(
            matches!(config_of(&m), Err(RunFileError::InvalidConfig { .. })),
            "{:?}",
            c.external
        );
    }
}

fn base_of(cfg: &Rm2Config) -> (Rm2Config, Vec<Recorded>, NewOrder) {
    let live = run(cfg);
    let recorded = live.tape.recorded;
    let order = recorded
        .iter()
        .find_map(|r| match &r.input {
            VenueInput::Order(CoreInput::Order(OrderCommand::New(o))) => Some(*o),
            _ => None,
        })
        .expect("an agent order");
    (cfg.clone(), recorded, order)
}

/// The sequence checks the R-FULL directory replay
/// now runs refuse a session input on the wrong row, and accept a recorded
/// tape as it is.
#[test]
fn the_sequence_check_refuses_a_session_input_on_the_wrong_row() {
    use xynthex_scenarios::rm2::check_sequence;
    let (_, recorded, _) = base();
    let seqs = |t: &[Recorded]| {
        t.iter()
            .map(|r| (r.seq, r.key, r.input.clone()))
            .collect::<Vec<_>>()
    };
    let ok = seqs(&recorded);
    assert!(check_sequence(ok.iter().map(|(s, k, i)| (*s, *k, i))).is_ok());
    for (class, input) in [(3, open(EXT)), (0, close(1))] {
        let (tape, first) = splice(&recorded, &[(class, input)]);
        let bad = seqs(&tape);
        assert_eq!(
            check_sequence(bad.iter().map(|(s, k, i)| (*s, *k, i))),
            Err(ReplayError::WrongRow { seq: first })
        );
    }
}

fn second(account: AccountId) -> ExternalAccount {
    ExternalAccount {
        account,
        ..external(10_000_000_000_000)
    }
}

/// List-level refusals (count, repeated,
/// descending) with their typed field, and the bounds that pass.
#[test]
fn list_level_declarations_are_refused() {
    use xynthex_core::sessions::{MAX_EXTERNAL_ACCOUNTS, validate_external};
    let ok = |n: u32| second(AccountId(1_000 + n));
    let many: Vec<_> = (0..u32::try_from(MAX_EXTERNAL_ACCOUNTS).unwrap() + 1)
        .map(ok)
        .collect();
    assert_eq!(validate_external(&many, &[]), Err("external.count"));
    assert_eq!(
        validate_external(&many[..MAX_EXTERNAL_ACCOUNTS], &[]),
        Ok(())
    );
    assert_eq!(
        validate_external(&[ok(1), ok(1)], &[]),
        Err("external.order")
    );
    assert_eq!(
        validate_external(&[ok(2), ok(1)], &[]),
        Err("external.order")
    );
    let mut edge = ok(1);
    edge.cash = CashQ(1_000_000_000_000_000);
    edge.base = BaseQ(1_000_000_000_000_000);
    edge.inbound_latency_ns = 60_000_000_000;
    assert_eq!(validate_external(&[edge], &[]), Ok(()));
    // Through the manifest: a list in the wrong order is refused on read.
    let mut cfg = tiny();
    cfg.external = vec![second(AccountId(200)), second(AccountId(150))];
    let m = manifest(&cfg, fingerprint_input()).unwrap();
    assert!(matches!(
        config_of(&m),
        Err(RunFileError::InvalidConfig {
            field: "external.order"
        })
    ));
}

/// An invalid declaration is refused with its field
/// before any constructor, on the run path a live session takes.
#[test]
fn an_invalid_declaration_is_refused_before_the_run() {
    use xynthex_scenarios::rm2::try_run_with_mode;
    let mut cfg = tiny();
    cfg.external[0].max_sessions = 0;
    assert_eq!(
        try_run_with_mode(&cfg, &mut xynthex_driver::scheduler::Afap).err(),
        Some("external.max_sessions")
    );
    let mut cfg = tiny();
    cfg.external[0].account = AccountId(1);
    assert_eq!(
        try_run_with_mode(&cfg, &mut xynthex_driver::scheduler::Afap).err(),
        Some("external.account")
    );
}

/// Two external accounts and a live owner session.
/// Another account's session gets `NotOwner` on cancel and replace and
/// `SessionAccountMismatch` on an order for the other account; a live
/// session of the same account gets `NotOwner` on replace and cancels the
/// order; a second cancel is `UnknownOrder`.
#[test]
fn cross_session_cancel_with_two_accounts() {
    const OTHER: AccountId = AccountId(101);
    let mut cfg = tiny();
    cfg.external = vec![
        ExternalAccount {
            max_sessions: 2,
            ..external(10_000_000_000_000)
        },
        ExternalAccount {
            max_sessions: 2,
            ..second(OTHER)
        },
    ];
    let (_, recorded, template) = base_of(&cfg);
    let prefix = [
        (0, open(EXT)),
        (0, open(OTHER)),
        (0, open(EXT)),
        (3, b_buy(&template, 1, EXT, 1)),
    ];
    let (probe, _) = splice(&recorded, &prefix);
    let (_, _, v) = replay_venue(&cfg, &probe).unwrap();
    let ids = b_session_orders(&v, 1);
    assert_eq!(ids.len(), 1);
    let order = ids[0];
    let replace = |s: u32| {
        b_cmd(OrderCommand::Replace(ReplaceOrder {
            owner: Owner::Session(SessionId(s)),
            order,
            price: Ticks(2),
            qty: Lots(1),
        }))
    };
    let mut inserts = prefix.to_vec();
    inserts.extend([
        (3, b_cancel(2, order)),
        (3, replace(2)),
        (3, b_buy(&template, 2, EXT, 7)),
        (3, replace(3)),
        (3, b_cancel(3, order)),
        (3, b_cancel(3, order)),
    ]);
    let (tape, first) = splice(&recorded, &inserts);
    let (lines, _, venue) = replay_venue(&cfg, &tape).unwrap();
    let s = |n: u64| outputs_of(&lines, first + n);
    assert!(
        s(4)[0].contains("CancelRejected") && s(4)[0].contains("NotOwner"),
        "{:#?}",
        s(4)
    );
    assert!(s(5)[0].contains("ReplaceRejected") && s(5)[0].contains("NotOwner"));
    assert!(s(6)[0].contains("SessionAccountMismatch"));
    assert!(s(7)[0].contains("ReplaceRejected") && s(7)[0].contains("NotOwner"));
    assert!(
        s(8).iter().any(|l| l.contains("Cancelled(Requested)")),
        "{:#?}",
        s(8)
    );
    assert!(s(9)[0].contains("CancelRejected") && s(9)[0].contains("UnknownOrder"));
    assert!(b_session_orders(&venue, 1).is_empty());
}

/// R-FULL with an external account: the version 4
/// manifest round trips, the run completes, and the directory replay runs
/// the sequence checks (an agent order taped on class 0 is refused).
#[test]
fn rfull_with_an_external_account() {
    use std::path::Path;
    use xynthex_driver::scheduler::Afap;
    use xynthex_scenarios::rfull::{RFullConfig, run_with_mode};
    use xynthex_scenarios::run_files::{
        RFULL_CONFIG_SCHEMA, replay_rfull_dir, rfull_config_of, rfull_manifest, write_rfull_run,
    };
    let mut cfg = RFullConfig::seconds(7, 1);
    cfg.external = vec![external(10_000_000_000_000)];
    let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
    assert_eq!(m.initial_config.version, RFULL_CONFIG_SCHEMA);
    assert_eq!(RFULL_CONFIG_SCHEMA, 4);
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);
    let live = run_with_mode(&cfg, &mut Afap, true);
    assert!(live.results.is_some(), "the run completes");
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let dir = root.join("sessions-rfull-ext");
    let _ = std::fs::remove_dir_all(&dir);
    write_rfull_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    assert!(replay_rfull_dir(&dir, &fingerprint_input()).is_ok());
    // An agent's order taped on class 0, the wrong row (an input I16 does
    // not refuse first).
    let mut bad = live;
    let rec = bad.recorded.as_mut().unwrap();
    let i = rec
        .windows(2)
        .position(|w| w[0].1.t.0 + 2 < w[1].1.t.0 && w[0].1.class == 3)
        .unwrap();
    let t = rec[i].1.t.0 + 1;
    let agent_order = rec[i].2.clone();
    rec.insert(
        i + 1,
        (
            0,
            OrderKey {
                t: SimTime(t),
                class: 0,
                sub: 0,
                ins: 0,
            },
            agent_order,
        ),
    );
    for (n, r) in rec.iter_mut().enumerate() {
        r.0 = n as u64 + 1;
        r.1.ins = r.0;
    }
    let seq = i as u64 + 2;
    // The writer checks the written hash against the live one: give it the
    // tampered tape's own summary, as a host that taped it would have.
    bad.tape = xynthex_scenarios::rfull::replay(&cfg, bad.recorded.as_ref().unwrap()).unwrap();
    let dir = root.join("sessions-rfull-wrong-row");
    let _ = std::fs::remove_dir_all(&dir);
    write_rfull_run(&dir, &cfg, &bad, fingerprint_input()).unwrap();
    assert!(matches!(
        replay_rfull_dir(&dir, &fingerprint_input()),
        Err(RunFileError::Replay(ReplayError::WrongRow { seq: s })) if s == seq
    ));
}

/// A liquidation of an external account. The stressed
/// tape of the R-M2 liquidation tests, with the short held by a session of
/// `EXT` instead of an agent: at the 120 fundamental `EXT` is due, 2.9
/// cancels its resting session order, the session stays open, and the
/// ledger sums to zero after every input (the replay checks it).
#[test]
fn an_external_account_is_liquidated() {
    use xynthex_core::liquidation::{LiquidationParams, Target};
    use xynthex_core::orders::Tif;
    use xynthex_core::venue::VenueStep;
    use xynthex_scenarios::rm2::{NOISE, listings};
    use xynthex_types::AgentId;
    let mut cfg = tiny();
    cfg.liquidation = Some(LiquidationParams {
        max_slippage: Decimal::new(5, 2),
        option_max_slippage: None,
        max_levels: 10,
        target: Target::Maintenance,
        order: xynthex_core::liquidation::Order::LargestMm,
        bankrupt_wait: None,
    });
    cfg.external = vec![external(1_000_000_000_000)];
    let perp = xynthex_types::InstrumentId(1);
    let sec = |s: u64| SimTime(s * 1_000_000_000);
    let new = |owner: Owner, account, cl, side, qty, price, tif| {
        VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner,
            account,
            cl_ord_id: ClOrdId(cl),
            instrument: perp,
            side,
            qty: Lots(qty),
            kind: OrderKind::Limit {
                price: Ticks(price),
                tif,
            },
        })))
    };
    let session = Owner::Session(SessionId(1));
    let step = VenueInput::Step;
    let inputs: Vec<(SimTime, u8, u8, VenueInput)> = vec![
        (sec(0), 2, 7, step(VenueStep::Listing(listings(&cfg)))),
        (sec(1), 0, 0, open(EXT)),
        (sec(1), 1, 0, VenueInput::Fundamental(Decimal::from(100))),
        (sec(1), 2, 1, step(VenueStep::Index)),
        (sec(1), 2, 2, step(VenueStep::Fixings)),
        (sec(1), 2, 3, step(VenueStep::Marks)),
        (
            sec(1),
            3,
            0,
            new(session, EXT, 1, Side::Sell, 50_000, 10_000, Tif::Gtc),
        ),
        (
            sec(1),
            3,
            0,
            new(session, EXT, 2, Side::Buy, 1, 1, Tif::Gtc),
        ),
        (
            sec(1),
            3,
            0,
            new(
                Owner::Agent(AgentId(NOISE.get())),
                NOISE,
                1,
                Side::Buy,
                50_000,
                10_000,
                Tif::Ioc,
            ),
        ),
        (sec(2), 1, 0, VenueInput::Fundamental(Decimal::from(120))),
        (sec(2), 2, 1, step(VenueStep::Index)),
        (sec(2), 2, 3, step(VenueStep::Marks)),
        (sec(2), 2, 8, step(VenueStep::Collateral)),
        (sec(2), 2, 9, step(VenueStep::Liquidation)),
        // The account stays due: a later 2.8 and 2.9, then two session
        // orders under its ReduceOnly state.
        (sec(3), 1, 0, VenueInput::Fundamental(Decimal::from(120))),
        (sec(3), 2, 1, step(VenueStep::Index)),
        (sec(3), 2, 3, step(VenueStep::Marks)),
        (sec(3), 2, 8, step(VenueStep::Collateral)),
        (sec(3), 2, 9, step(VenueStep::Liquidation)),
        (
            sec(3),
            3,
            0,
            new(session, EXT, 10, Side::Sell, 1, 12_000, Tif::Gtc),
        ),
        (
            sec(3),
            3,
            0,
            new(session, EXT, 11, Side::Buy, 1, 1, Tif::Gtc),
        ),
    ];
    let tape: Vec<Recorded> = inputs
        .into_iter()
        .enumerate()
        .map(|(n, (t, class, sub, input))| Recorded {
            seq: n as u64 + 1,
            key: OrderKey {
                t,
                class,
                sub,
                ins: n as u64 + 1,
            },
            input,
        })
        .collect();
    let (lines, _, venue) = replay_venue(&cfg, &tape).unwrap();
    let at = |seq: u64| outputs_of(&lines, seq);
    // 2.8: EXT is ReduceOnly and due.
    assert!(
        at(13)
            .iter()
            .any(|l| l.contains("account: AccountId(100)") && l.contains("state: ReduceOnly")),
        "{:#?}",
        at(13)
    );
    assert!(at(13).iter().any(|l| l.contains("Due([AccountId(100)])")));
    // 2.9 phase 1 cancels the session's resting order with the liquidation
    // reason (ADR 0014: whoever owns it), then the pass of EXT.
    let liq = at(14);
    assert!(
        liq[0].contains("Done { order: OrderId(2), terminal: Cancelled(Liquidation) }"),
        "{liq:#?}"
    );
    assert!(
        liq.iter()
            .any(|l| l.contains("Started(") && l.contains("AccountId(100)"))
    );
    assert!(
        liq.iter()
            .any(|l| l.contains("Ended { account: AccountId(100)"))
    );
    // The core does not close the session (gateway.md 5.5).
    assert_eq!(venue.sessions().open_account(SessionId(1)), Some(EXT));
    assert!(!lines.iter().any(|l| l.contains("SessionClosed")));
    // Still ReduceOnly at the next 2.8: an order that adds to the short is
    // refused with `ReduceOnly` (XM6-20), a reducing one is accepted.
    assert!(
        at(18)
            .iter()
            .any(|l| l.contains("account: AccountId(100)") && l.contains("state: ReduceOnly"))
    );
    assert!(
        at(20)[0].contains("Rejected") && at(20)[0].contains("ReduceOnly"),
        "{:#?}",
        at(20)
    );
    assert!(at(21)[0].contains("Accepted"), "{:#?}", at(21));
    // Zero sum after every input: `replay_venue` checks it per input.
    assert_eq!(b_session_orders(&venue, 1).len(), 1);
}

/// `AccountId(u32::MAX)` is reserved, so the release-build
/// mapping of a junk open is refused as `UnknownAccount` in every run.
#[test]
fn the_reserved_account_cannot_be_declared() {
    use xynthex_core::sessions::{RESERVED_ACCOUNT, validate_external};
    let reserved = ExternalAccount {
        account: RESERVED_ACCOUNT,
        ..external(10_000_000_000_000)
    };
    assert_eq!(
        validate_external(&[reserved], &[]),
        Err("external.reserved")
    );
    let mut cfg = tiny();
    cfg.external = vec![reserved];
    let m = manifest(&cfg, fingerprint_input()).unwrap();
    assert!(matches!(
        config_of(&m),
        Err(RunFileError::InvalidConfig {
            field: "external.reserved"
        })
    ));
    // In a valid run, an open of the reserved account is `UnknownAccount`.
    let cfg = tiny();
    let (_, recorded, _) = base_of(&cfg);
    let (tape, first) = splice(&recorded, &[(0, open(RESERVED_ACCOUNT))]);
    let (lines, _, _) = replay_venue(&cfg, &tape).unwrap();
    let o = outputs_of(&lines, first);
    assert!(o[0].contains("UnknownAccount"), "{o:#?}");
}
