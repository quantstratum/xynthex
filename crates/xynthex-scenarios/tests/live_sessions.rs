//! XM4-07b-2: the live session path on both hosts (`docs/design/gateway.md`
//! 4 and 5). An edge pushes session items through the ingress queue during
//! a paced run, with handles made from the declared external accounts; the
//! open is a class 0 input at its `t_adm`, the commands and the close class
//! 3 at exactly `t_adm + L`; the tape replays from its run directory to the
//! recorded output hash, and the manifest records external participants
//! and tier `External`.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use xynthex_core::exchange::CoreInput;
use xynthex_core::orders::{CancelOrder, NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
use xynthex_core::sessions::{CloseReason, ExternalAccount};
use xynthex_core::venue::VenueInput;
use xynthex_driver::agent::AgentArrival;
use xynthex_driver::scheduler::{
    AdmissionLine, ClockMode, Ingress, IngressClock, IngressDiag, IngressLimits, IngressLine,
    OrderKey, Paced, Producer, ScriptedWall, Slowed, Speed, Wait, WallNanos,
};
use xynthex_scenarios::live::{Arrival, DeclaredHandles, IngressSession};
use xynthex_scenarios::rm2::{Rm2Config, Rm2Run, START};
use xynthex_scenarios::run_files::is_ingress_origin;
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    AccountId, BaseQ, CashQ, ClOrdId, Decimal, FeedId, InstrumentId, Lots, OrderId, SessionId,
    SimDuration, SimTime, Ticks,
};

const EXT: AccountId = AccountId(100);
const LATENCY: SimDuration = SimDuration(1_000);

fn external(max_sessions: u32) -> ExternalAccount {
    ExternalAccount {
        account: EXT,
        cash: CashQ(10_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: LATENCY.0,
        max_sessions,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }
}

/// What the edge pushes on one wait.
#[derive(Clone, Copy)]
enum Step {
    Open,
    /// A buy by `session`: a market order, or a limit at 1 tick (it rests).
    Buy {
        session: u32,
        market: bool,
        cl: u64,
    },
    /// A command through `session`'s handle naming another session and
    /// account (F1).
    Impersonate {
        session: u32,
        cl: u64,
    },
    Cancel {
        session: u32,
        order: OrderId,
    },
    Close {
        session: u32,
    },
    /// The operator's stop and a close of `session`, in one drain.
    StopThenClose {
        session: u32,
    },
}

/// The admission lines of the ingress side.
#[derive(Clone, Default)]
struct Admissions(Rc<RefCell<Vec<AdmissionLine>>>);

impl IngressDiag for Admissions {
    fn line(&mut self, line: IngressLine) {
        if let IngressLine::Admission(a) = line {
            self.0.borrow_mut().push(a);
        }
    }
}

/// The edge: a clock mode that pushes session items on the waits of its
/// plan, as a gateway thread would between two dispatches.
struct Edge<M> {
    inner: M,
    handles: DeclaredHandles,
    instrument: InstrumentId,
    qty: Lots,
    plan: Vec<(usize, Step)>,
    calls: usize,
}

impl<M> Edge<M> {
    fn buy(&self, cl: u64, market: bool, owner: Owner, account: AccountId) -> IngressSession {
        IngressSession::Command(OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner,
            account,
            cl_ord_id: ClOrdId(cl),
            instrument: self.instrument,
            side: Side::Buy,
            qty: self.qty,
            kind: if market {
                OrderKind::Market
            } else {
                OrderKind::Limit {
                    price: Ticks(1),
                    tif: Tif::Gtc,
                }
            },
        }))
    }

    fn push(&mut self) {
        self.calls += 1;
        while let Some(i) = self.plan.iter().position(|(n, _)| *n == self.calls) {
            let step = self.plan.remove(i).1;
            let session = |s: u32| self.handles.session(SessionId(s), EXT).unwrap();
            match step {
                Step::Open => {
                    self.handles
                        .pending(EXT)
                        .unwrap()
                        .open(IngressSession::Open {
                            cancel_on_disconnect: true,
                        })
                        .map_err(|(e, _)| e)
                        .unwrap();
                }
                Step::Buy {
                    session: s,
                    market,
                    cl,
                } => {
                    let item = self.buy(cl, market, Owner::Session(SessionId(s)), EXT);
                    session(s).command(item).unwrap();
                }
                Step::Impersonate { session: s, cl } => {
                    let item =
                        self.buy(cl, false, Owner::Session(SessionId(s + 1)), AccountId(101));
                    session(s).command(item).unwrap();
                }
                Step::Cancel { session: s, order } => {
                    session(s)
                        .command(IngressSession::Command(OrderCommand::Cancel(CancelOrder {
                            owner: Owner::Session(SessionId(s)),
                            order,
                        })))
                        .unwrap();
                }
                Step::Close { session: s } => {
                    session(s)
                        .close(IngressSession::Close(CloseReason::Logout))
                        .unwrap();
                }
                Step::StopThenClose { session: s } => {
                    self.handles.operator().stop().unwrap();
                    session(s)
                        .close(IngressSession::Close(CloseReason::Logout))
                        .unwrap();
                }
            }
        }
    }
}

impl<M: ClockMode> ClockMode for Edge<M> {
    fn start(&mut self) {
        self.inner.start();
    }
    fn wait_until(&mut self, t: SimTime) -> Wait {
        self.push();
        self.inner.wait_until(t)
    }
    fn on_speed_change(&mut self, k: Speed) {
        self.inner.on_speed_change(k);
    }
    fn on_seal(&mut self) {
        self.inner.on_seal();
    }
}

impl<M: IngressClock> IngressClock for Edge<M> {
    fn t_now(&mut self) -> (SimTime, WallNanos) {
        self.inner.t_now()
    }
    fn wait_ingress(&mut self) -> Wait {
        self.inner.wait_ingress()
    }
}

type Mode = Edge<Slowed<Paced<ScriptedWall>>>;

fn edge(
    start: SimTime,
    ingress: &Ingress<IngressSession, Admissions>,
    external: &[ExternalAccount],
    (instrument, qty): (InstrumentId, Lots),
    (k, cost): (u32, u64),
    plan: Vec<(usize, Step)>,
) -> Mode {
    let (wall, script) = ScriptedWall::new(0);
    let paced = Paced::new(wall, Speed::new(Decimal::from(k)).unwrap(), start)
        .with_signal(ingress.signal());
    Edge {
        inner: Slowed {
            inner: paced,
            script,
            cost,
        },
        handles: DeclaredHandles::new(ingress.handles(), external),
        instrument,
        qty,
        plan,
        calls: 0,
    }
}

fn rm2_cfg(max_sessions: u32) -> Rm2Config {
    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let mut cfg = Rm2Config::short(7);
    cfg.duration = m(3);
    cfg.expiry = m(2);
    cfg.funding = m(1);
    cfg.strikes = vec![100];
    cfg.external = vec![external(max_sessions)];
    cfg
}

/// The instrument and size of the first agent order of `cfg`'s run.
fn template(cfg: &Rm2Config) -> (InstrumentId, Lots) {
    xynthex_scenarios::rm2::run(cfg)
        .tape
        .recorded
        .iter()
        .find_map(|r| match &r.input {
            VenueInput::Order(CoreInput::Order(OrderCommand::New(o))) => {
                Some((o.instrument, o.qty))
            }
            _ => None,
        })
        .unwrap()
}

struct Live {
    run: Rm2Run,
    admissions: Vec<AdmissionLine>,
    undispatched: usize,
}

fn rm2_live(cfg: &Rm2Config, plan: Vec<(usize, Step)>) -> Live {
    let diag = Admissions::default();
    let mut ingress: Ingress<IngressSession, Admissions> =
        Ingress::with_diag(IngressLimits::default(), START, diag.clone());
    let mut mode = edge(
        START,
        &ingress,
        &cfg.external,
        template(cfg),
        (100, 2_000_000),
        plan,
    );
    let run = xynthex_scenarios::rm2::try_run_with_ingress(cfg, &mut mode, &mut ingress).unwrap();
    assert!(mode.plan.is_empty(), "the run ended before the plan");
    let undispatched = ingress.undispatched().len();
    let admissions = diag.0.borrow().clone();
    Live {
        run,
        admissions,
        undispatched,
    }
}

/// The session inputs of a tape, in order, with their keys.
fn session_inputs(recorded: &[(u64, OrderKey, VenueInput)]) -> Vec<(u64, OrderKey, VenueInput)> {
    recorded
        .iter()
        .filter(|(_, _, i)| is_ingress_origin(i))
        .cloned()
        .collect()
}

fn rm2_recorded(run: &Rm2Run) -> Vec<(u64, OrderKey, VenueInput)> {
    run.tape
        .recorded
        .iter()
        .map(|r| (r.seq, r.key, r.input.clone()))
        .collect()
}

/// F4: the open at exactly its `t_adm` on class 0, every command and close
/// at exactly `t_adm + L` on class 3, matched to the admission lines in push
/// order.
fn check_instants(inputs: &[(u64, OrderKey, VenueInput)], admissions: &[AdmissionLine]) {
    let session_lines: Vec<&AdmissionLine> = admissions
        .iter()
        .filter(|a| a.from != Producer::Operator)
        .collect();
    assert_eq!(session_lines.len(), inputs.len());
    for ((_, key, input), line) in inputs.iter().zip(session_lines) {
        if matches!(input, VenueInput::SessionOpen(_)) {
            assert_eq!((key.class, key.t), (0, line.t_adm), "{input:?}");
            assert_eq!(line.latency, SimDuration(0));
        } else {
            assert_eq!(key.class, 3, "{input:?}");
            assert_eq!(line.latency, LATENCY);
            assert_eq!(key.t, line.t_adm.checked_add(LATENCY).unwrap(), "{input:?}");
        }
    }
}

fn outputs_of(run: &Rm2Run, seq: u64) -> Vec<&String> {
    let p = format!("{seq} ");
    run.tape
        .outputs
        .iter()
        .filter(|l| l.starts_with(&p))
        .collect()
}

/// Writes the run and replays its directory: the same output hash, and the
/// manifest records `External`. The replay checks the ledger's zero sum
/// after every input.
fn rm2_replays(cfg: &Rm2Config, run: &Rm2Run, name: &str) {
    use xynthex_scenarios::run_files::{fingerprint_input, replay_dir, write_run};
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    let manifest = write_run(&dir, cfg, run, fingerprint_input()).unwrap();
    assert!(manifest.run.external_participants);
    assert_eq!(manifest.run.tier, Tier::External);
    let replayed = replay_dir(&dir, cfg, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, manifest.results.unwrap().output_hash);
}

#[test]
fn rm2_a_session_opens_trades_closes_and_replays() {
    let cfg = rm2_cfg(1);
    let live = rm2_live(
        &cfg,
        vec![
            (200, Step::Open),
            (
                400,
                Step::Buy {
                    session: 1,
                    market: true,
                    cl: 1,
                },
            ),
            (
                600,
                Step::Buy {
                    session: 1,
                    market: true,
                    cl: 2,
                },
            ),
            (800, Step::Close { session: 1 }),
        ],
    );
    let inputs = session_inputs(&rm2_recorded(&live.run));
    check_instants(&inputs, &live.admissions);
    let out = &live.run.tape.outputs;
    assert!(out
        .iter()
        .any(|l| l.contains("SessionOpened { session: SessionId(1), account: AccountId(100) }")));
    assert!(
        out.iter()
            .any(|l| l.contains("Fill(") && l.contains("account: AccountId(100)")),
        "the session traded"
    );
    assert!(
        out.iter()
            .any(|l| l.contains("SessionClosed { session: SessionId(1), reason: Logout"))
    );
    assert_eq!(live.run.zero_sum_broken, None);
    rm2_replays(&cfg, &live.run, "live-rm2");
}

/// A resting order closed with cancel on disconnect through the live path:
/// the cancel, its L2 delta, the close; the run replays.
#[test]
fn rm2_cancel_on_disconnect_through_ingress() {
    let cfg = rm2_cfg(1);
    let live = rm2_live(
        &cfg,
        vec![
            (200, Step::Open),
            (
                400,
                Step::Buy {
                    session: 1,
                    market: false,
                    cl: 1,
                },
            ),
            (800, Step::Close { session: 1 }),
        ],
    );
    let inputs = session_inputs(&rm2_recorded(&live.run));
    check_instants(&inputs, &live.admissions);
    let close = outputs_of(&live.run, inputs[2].0);
    assert!(close[0].contains("Cancelled(SessionClose)"), "{close:#?}");
    assert!(close.iter().any(|l| l.contains("Level(")));
    assert!(close.last().unwrap().contains("cancelled: 1"));
    assert_eq!(live.run.zero_sum_broken, None);
    rm2_replays(&cfg, &live.run, "live-rm2-cod");
}

/// F5: a command pushed before its open is taped `SessionNotOpen`.
#[test]
fn rm2_a_command_before_its_open() {
    let cfg = rm2_cfg(1);
    let live = rm2_live(
        &cfg,
        vec![
            (
                100,
                Step::Buy {
                    session: 1,
                    market: false,
                    cl: 1,
                },
            ),
            (400, Step::Open),
        ],
    );
    let inputs = session_inputs(&rm2_recorded(&live.run));
    assert!(matches!(inputs[0].2, VenueInput::Order(_)));
    let o = outputs_of(&live.run, inputs[0].0);
    assert!(o[0].contains("SessionNotOpen"), "{o:#?}");
}

/// F1 and F5: a command through session 1's handle that names session 2 and
/// account 101 is taped as session 1's, on account 100.
#[test]
fn rm2_a_handle_cannot_act_as_another_session() {
    let cfg = rm2_cfg(1);
    let live = rm2_live(
        &cfg,
        vec![
            (200, Step::Open),
            (400, Step::Impersonate { session: 1, cl: 1 }),
        ],
    );
    let inputs = session_inputs(&rm2_recorded(&live.run));
    let VenueInput::Order(CoreInput::Order(OrderCommand::New(o))) = &inputs[1].2 else {
        panic!("{:?}", inputs[1]);
    };
    assert_eq!((o.owner, o.account), (Owner::Session(SessionId(1)), EXT));
}

/// F5: two sessions of one account; session 2 cancels session 1's resting
/// order by `OrderId`.
#[test]
fn rm2_two_sessions_one_cancels_the_others_order() {
    let cfg = rm2_cfg(2);
    let base = vec![
        (200, Step::Open),
        (250, Step::Open),
        (
            400,
            Step::Buy {
                session: 1,
                market: false,
                cl: 1,
            },
        ),
    ];
    // The order's id, from a run of the same plan: the scripted wall makes
    // it the same run up to the cancel.
    let probe = rm2_live(&cfg, base.clone());
    let order = probe
        .run
        .tape
        .outputs
        .iter()
        .find_map(|l| {
            if !l.contains("owner: Session(SessionId(1)), cl_ord_id: ClOrdId(1)") {
                return None;
            }
            l.split("OrderId(").nth(1)?.split(')').next()?.parse().ok()
        })
        .map(OrderId)
        .unwrap();
    let mut plan = base;
    plan.push((600, Step::Cancel { session: 2, order }));
    let live = rm2_live(&cfg, plan);
    let inputs = session_inputs(&rm2_recorded(&live.run));
    let cancel = outputs_of(&live.run, inputs.last().unwrap().0);
    let done = format!("Done {{ order: {order:?}, terminal: Cancelled(Requested) }}");
    assert!(cancel.iter().any(|l| l.contains(&done)), "{cancel:#?}");
    rm2_replays(&cfg, &live.run, "live-rm2-two");
}

/// F5, I20: a run stopped by the operator with a session open and its close
/// admitted behind the stop: the close is never dispatched and never taped,
/// and the session stays open.
#[test]
fn rm2_a_close_behind_the_stop_is_never_taped() {
    let cfg = rm2_cfg(1);
    let live = rm2_live(
        &cfg,
        vec![
            (200, Step::Open),
            // Late enough that the open (admitted ahead of the lagging run)
            // is dispatched before the stop.
            (2_000, Step::StopThenClose { session: 1 }),
        ],
    );
    assert_eq!(live.undispatched, 1);
    assert!(
        !live
            .run
            .tape
            .recorded
            .iter()
            .any(|r| matches!(r.input, VenueInput::SessionClose(_)))
    );
    assert!(matches!(
        live.run.tape.sealed.unwrap().end,
        xynthex_driver::scheduler::RunEnd::Stopped { .. }
    ));
    assert_eq!(
        live.run.venue.sessions().open_account(SessionId(1)),
        Some(EXT)
    );
}

/// F3: handles exist only for declared accounts, with the declared
/// latency (the instants above check `L`).
#[test]
fn handles_come_from_the_declaration() {
    let ingress: Ingress<IngressSession> = Ingress::new(IngressLimits::default(), START);
    let handles = DeclaredHandles::new(ingress.handles(), &[external(1)]);
    assert!(handles.pending(EXT).is_some());
    assert!(handles.pending(AccountId(7)).is_none());
    assert!(handles.session(SessionId(1), AccountId(7)).is_none());
}

/// F6: an agent's arrival keeps its size in the host payload.
#[test]
fn the_agent_arrival_keeps_its_size() {
    assert_eq!(
        std::mem::size_of::<Arrival>(),
        std::mem::size_of::<AgentArrival>()
    );
}

#[test]
fn rfull_a_session_opens_trades_closes_and_replays() {
    use xynthex_scenarios::rfull::{RFullConfig, run_with_ingress, run_with_mode};
    use xynthex_scenarios::run_files::{fingerprint_input, replay_rfull_dir, write_rfull_run};
    let mut cfg = RFullConfig::seconds(7, 2);
    cfg.external = vec![external(1)];
    let plain = run_with_mode(&cfg, &mut xynthex_driver::scheduler::Afap, true);
    let (instrument, qty) = plain
        .recorded
        .as_ref()
        .unwrap()
        .iter()
        .find_map(|(_, _, i)| match i {
            VenueInput::Order(CoreInput::Order(OrderCommand::New(o))) => {
                Some((o.instrument, o.qty))
            }
            _ => None,
        })
        .unwrap();
    let diag = Admissions::default();
    let mut ingress: Ingress<IngressSession, Admissions> =
        Ingress::with_diag(IngressLimits::default(), cfg.start, diag.clone());
    // A 2 s run: the scripted wall must stay well inside it at `k = 1`.
    let mut mode = edge(
        cfg.start,
        &ingress,
        &cfg.external,
        (instrument, qty),
        (1, 100_000),
        vec![
            (200, Step::Open),
            (
                400,
                Step::Buy {
                    session: 1,
                    market: true,
                    cl: 1,
                },
            ),
            (
                600,
                Step::Buy {
                    session: 1,
                    market: true,
                    cl: 2,
                },
            ),
            (800, Step::Close { session: 1 }),
        ],
    );
    let live = run_with_ingress(&cfg, &mut mode, &mut ingress);
    assert!(mode.plan.is_empty(), "the run ended before the plan");
    let recorded = live.recorded.clone().unwrap();
    check_instants(&session_inputs(&recorded), &diag.0.borrow());
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("live-rfull");
    let _ = std::fs::remove_dir_all(&dir);
    let manifest = write_rfull_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    assert!(manifest.run.external_participants);
    assert_eq!(manifest.run.tier, Tier::External);
    let replayed = replay_rfull_dir(&dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, manifest.results.unwrap().output_hash);
    // F4: fills of the account, not the endowment's journal entries.
    let fills = replayed
        .venue
        .exchange()
        .ledger()
        .journal()
        .iter()
        .filter(|e| {
            let text = format!("{e:?}");
            text.contains("Fill {") && text.contains("Participant(AccountId(100))")
        })
        .count();
    assert!(fills > 0, "the session traded");
}
