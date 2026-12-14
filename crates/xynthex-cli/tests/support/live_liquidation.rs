//! XM4-09d with the live session path (in the `rm3` gate
//! binary): a live liquidation of
//! an external account with a session open. The leveraged account of the
//! covered liquidation variant is declared external instead; its agent's
//! orders, recorded from a plain run of the variant, are pushed by a
//! session through the registry's ingress during a paced run with the hub
//! inline. The account becomes due as in the variant, and the liquidation's
//! reports (S6: the cancels with reason `Liquidation`, `Started`, `Ended`,
//! any ADL close) reach the open session and land in the account's store in
//! order (S7). The liquidation closes `ClosedCovered` as in the variant.

use std::collections::VecDeque;
use std::sync::Arc;
use xynthex_core::exchange::CoreInput;
use xynthex_core::liquidation::{LiquidationRecord, Outcome};
use xynthex_core::orders::{OrderCommand, Owner};
use xynthex_core::outputs::{CancelReason, CoreOutput, Terminal};
use xynthex_core::sessions::ExternalAccount;
use xynthex_core::venue::VenueInput;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::{
    Afap, ClockMode, IngressClock, IngressLimits, Paced, ScriptedWall, Slowed, Speed, Wait,
    WallNanos,
};
use xynthex_gateway::hub::InlineHub;
use xynthex_gateway::reports::Record;
use xynthex_gateway::{
    Authenticated, Credentials, GatewaySession, LogonOutcome, PendingLogon, Registry, RequestRef,
};
use xynthex_scenarios::rfull::{LEVERED, RFullConfig, run_with_ingress_and_hub, run_with_mode};
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimTime};

const ACCOUNT: AccountId = AccountId(LEVERED);

/// The ingress side's `diag/` lines.
#[derive(Clone, Default)]
struct Lines(Arc<std::sync::Mutex<Vec<String>>>);
impl xynthex_driver::scheduler::IngressDiag for Lines {
    fn line(&mut self, line: xynthex_driver::scheduler::IngressLine) {
        self.0.lock().unwrap().push(format!("{line:?}"));
    }
}

/// The edge: a clock mode that logs on at its first wait and pushes the
/// recorded orders as simulated time reaches them, draining the session's
/// live queue on every wait as a connection task would.
struct Edge<M> {
    inner: M,
    registry: Arc<Registry>,
    auth: Option<Authenticated>,
    pending: Option<PendingLogon>,
    session: Option<GatewaySession>,
    orders: VecDeque<(SimTime, OrderCommand)>,
    heard: Vec<Arc<Record>>,
}

impl<M> Edge<M> {
    fn step(&mut self, t: SimTime) {
        if let Some(auth) = self.auth.take() {
            self.pending = Some(self.registry.logon(auth, Some(false)).unwrap());
        }
        if let Some(p) = &self.pending
            && let Some(outcome) = p.try_answer()
        {
            self.pending = None;
            match outcome {
                LogonOutcome::Opened(s) => self.session = Some(s),
                other => panic!("the logon failed: {other:?}"),
            }
        }
        let Some(session) = &self.session else {
            return;
        };
        while self.orders.front().is_some_and(|(at, _)| *at <= t) {
            let (_, command) = self.orders.pop_front().unwrap();
            session.command(command, RequestRef::default()).unwrap();
        }
        self.heard.extend(session.reports().drain());
    }
}

impl<M: ClockMode> ClockMode for Edge<M> {
    fn start(&mut self) {
        self.inner.start();
    }
    fn wait_until(&mut self, t: SimTime) -> Wait {
        self.step(t);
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

fn is_liquidation_cancel(r: &Record) -> bool {
    matches!(
        r.output,
        VenueOutput::Core(CoreOutput::Done {
            terminal: Terminal::Cancelled(CancelReason::Liquidation),
            ..
        })
    )
}

fn position(heard: &[Arc<Record>], f: impl Fn(&Record) -> bool) -> Option<usize> {
    heard.iter().position(|r| f(r))
}

#[test]
#[ignore = "release gate: make gate"]
fn a_live_liquidation_reaches_the_open_session_and_the_store() {
    let mut variant = RFullConfig::rm3_liquidation(6, true);
    variant.measured = xynthex_types::SimDuration(7 * xynthex_scenarios::rfull::RM3_DAY.0);
    let levered = variant.levered.expect("the variant's leveraged account");

    // The leveraged agent's orders, from a plain run of the variant.
    let plain = run_with_mode(&variant, &mut Afap, true);
    let orders: VecDeque<(SimTime, OrderCommand)> = plain
        .recorded
        .as_ref()
        .unwrap()
        .iter()
        .filter_map(|(_, key, input)| match input {
            VenueInput::Order(CoreInput::Order(c)) => {
                let owner = match c {
                    OrderCommand::New(o) => o.owner,
                    OrderCommand::Cancel(o) => o.owner,
                    OrderCommand::Replace(o) => o.owner,
                };
                (owner == Owner::Agent(xynthex_types::AgentId(LEVERED))).then_some((key.t, *c))
            }
            _ => None,
        })
        .collect();
    assert!(!orders.is_empty(), "the leveraged agent sent orders");

    // The same run with that agent off and its account external.
    let mut cfg = variant.clone();
    cfg.levered = None;
    cfg.external = vec![ExternalAccount {
        account: ACCOUNT,
        cash: CashQ(levered.endowment),
        base: BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: false,
        feed: FeedId(0),
    }];
    let ingress_lines = Lines::default();
    let (mut ingress, registry) = Registry::with_ingress(
        IngressLimits::default(),
        cfg.start,
        ingress_lines.clone(),
        cfg.external.clone(),
    );
    let (wall, script) = ScriptedWall::new(0);
    let paced = Paced::new(wall, Speed::new(Decimal::from(1_000)).unwrap(), cfg.start)
        .with_signal(ingress.signal());
    let auth = Credentials::new([(ACCOUNT, b"pw".to_vec())])
        .unwrap()
        .authenticate(ACCOUNT, b"pw")
        .unwrap();
    let proof = auth.view_proof();
    let mut edge = Edge {
        inner: Slowed {
            inner: paced,
            script,
            cost: 1,
        },
        registry: Arc::clone(&registry),
        auth: Some(auth),
        pending: None,
        session: None,
        orders,
        heard: Vec::new(),
    };
    let mut hub = InlineHub::new(Arc::clone(&registry));
    let live = run_with_ingress_and_hub(&cfg, &mut edge, &mut ingress, &mut hub);
    assert!(live.results.is_some(), "the run completes");
    assert!(edge.orders.is_empty(), "every recorded order was pushed");
    let session = edge.session.take().expect("the session opened");
    edge.heard.extend(session.reports().drain());
    let heard = edge.heard;
    assert!(
        !ingress_lines
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.starts_with("Undispatched")),
        "every command the session pushed was dispatched"
    );

    // S6: the liquidation's reports reach the open session, in order. The
    // first 2.9 input cancels the account's resting order (reason
    // `Liquidation`) before its `Started`; each round is a `Started` and an
    // `Ended` of the same input, with the round's liquidation orders and
    // any ADL close between them.
    let is_started = |r: &Record| {
        matches!(
            &r.output,
            VenueOutput::Liquidation(LiquidationRecord::Started(v)) if v.account == ACCOUNT
        )
    };
    let is_ended = |r: &Record| {
        matches!(
            &r.output,
            VenueOutput::Liquidation(LiquidationRecord::Ended { account, .. }) if *account == ACCOUNT
        )
    };
    let first = position(&heard, is_started).expect("the session heard Started");
    let cancels: Vec<&Arc<Record>> = heard.iter().filter(|r| is_liquidation_cancel(r)).collect();
    assert!(
        !cancels.is_empty(),
        "the resting order was cancelled for the liquidation"
    );
    assert!(
        cancels
            .iter()
            .all(|c| c.seq == heard[first].seq && c.acct_seq < heard[first].acct_seq),
        "the cancels come in the first round's input, before its Started"
    );
    let mut rounds = 0;
    let mut liquidation_orders = 0;
    let mut open: Option<&Arc<Record>> = None;
    for r in &heard {
        if is_started(r) {
            assert!(open.is_none(), "a Started inside a round");
            open = Some(r);
            rounds += 1;
        } else if is_ended(r) {
            let s = open.take().expect("an Ended with no Started");
            assert_eq!(s.seq, r.seq, "a round is one input");
        } else if let Some(s) = open {
            assert_eq!(s.seq, r.seq, "inside a round, only the round's input");
            match &r.output {
                VenueOutput::Core(CoreOutput::Accepted {
                    owner: Owner::Liquidation,
                    ..
                }) => liquidation_orders += 1,
                VenueOutput::Core(CoreOutput::AdlClose(_)) => {
                    assert!(r.position_side.is_some(), "an ADL close carries its side");
                }
                _ => {}
            }
        }
    }
    assert!(open.is_none(), "the last round ended");
    // The liquidation closes as in the agent-driven variant: every pass but
    // the last ends `Open`, the last `ClosedCovered` (the fund covers the
    // shortfall, ADR 0014), and the session hears it.
    let outcomes: Vec<Outcome> = heard
        .iter()
        .filter_map(|r| match &r.output {
            VenueOutput::Liquidation(LiquidationRecord::Ended { account, outcome })
                if *account == ACCOUNT =>
            {
                Some(*outcome)
            }
            _ => None,
        })
        .collect();
    assert_eq!(outcomes.last(), Some(&Outcome::ClosedCovered));
    assert!(
        outcomes[..outcomes.len() - 1]
            .iter()
            .all(|o| *o == Outcome::Open)
    );
    assert!(rounds > 1, "the liquidation ran several rounds");
    assert!(
        liquidation_orders > 0,
        "the session heard the plan's orders"
    );
    assert!(
        heard
            .iter()
            .filter(|r| matches!(
                r.output,
                VenueOutput::Core(CoreOutput::Accepted {
                    owner: Owner::Liquidation,
                    ..
                })
            ))
            .all(|r| r.owner_session == 0),
        "a liquidation order has no owner session"
    );

    // S7: every record heard is in the store, at its place, in order.
    let store = registry.store(&proof).expect("the account's store");
    let kept = store.replay(1, usize::MAX);
    assert!(kept.gap.is_none(), "nothing evicted in this run");
    let seqs: Vec<u64> = kept.records.iter().map(|r| r.acct_seq).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
    for r in &heard {
        let stored = &kept.records[usize::try_from(r.acct_seq - 1).unwrap()];
        assert_eq!(**stored, **r);
    }
    assert!(heard.windows(2).all(|w| w[0].acct_seq < w[1].acct_seq));
    // Nothing of the liquidation is missing from the session: it was open
    // through every round.
    let in_store = |f: &dyn Fn(&Record) -> bool| kept.records.iter().filter(|r| f(r)).count();
    let in_heard = |f: &dyn Fn(&Record) -> bool| heard.iter().filter(|r| f(r)).count();
    assert_eq!(
        in_store(&is_liquidation_cancel),
        in_heard(&is_liquidation_cancel)
    );
    assert_eq!(in_store(&is_started), in_heard(&is_started));
    assert_eq!(in_store(&is_ended), in_heard(&is_ended));
}
