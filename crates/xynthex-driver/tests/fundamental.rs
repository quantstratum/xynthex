//! The fundamental source (XM2-14): whole-millisecond steps on the clock.

use xynthex_driver::fundamental::{FundamentalSource, SourceError};
use xynthex_kernels::fundamental::GbmJumpParams;
use xynthex_types::{Decimal, SimDuration, SimTime};

fn params() -> GbmJumpParams {
    GbmJumpParams {
        s0: Decimal::ONE_HUNDRED,
        mu: Decimal::ZERO,
        sigma: Decimal::new(5, 1),
        jump_rate: Decimal::ZERO,
        jump_mean: Decimal::ZERO,
        jump_std: Decimal::ZERO,
    }
}

#[test]
fn updates_come_one_step_apart_and_repeat_for_a_seed() {
    let start = SimTime::from_millis(1_000).unwrap();
    let step = SimDuration::from_millis(100).unwrap();
    let run = || {
        let mut s = FundamentalSource::new(params(), start, step, 9, 1).unwrap();
        (0..5).map(|_| s.advance().unwrap()).collect::<Vec<_>>()
    };
    let path = run();
    assert_eq!(path, run());
    for (n, update) in (1_u64..).zip(&path) {
        assert_eq!(update.t, SimTime::from_millis(1_000 + 100 * n).unwrap());
    }
}

#[test]
fn a_step_that_is_not_a_whole_millisecond_is_refused() {
    let start = SimTime::from_millis(0).unwrap();
    assert_eq!(
        FundamentalSource::new(params(), start, SimDuration(1), 1, 1).unwrap_err(),
        SourceError::NotWholeMs
    );
}

// XM6-12: the live adapter (ADR 0017 section 1).
mod live {
    use super::params;
    use xynthex_driver::fundamental::{FundamentalSource, LiveFundamental, LogTerm, NoTerm};
    use xynthex_kernels::fundamental::FundamentalError;
    use xynthex_types::{SimDuration, SimTime};

    fn source(seed: u64) -> FundamentalSource {
        let start = SimTime::from_millis(0).unwrap();
        let step = SimDuration::from_millis(100).unwrap();
        FundamentalSource::new(params(), start, step, seed, 1).unwrap()
    }

    #[test]
    fn with_no_term_the_path_is_the_source_s() {
        let mut plain = source(9);
        let mut live = LiveFundamental::new(source(9), NoTerm);
        for n in 0_u32..200 {
            live.observe([n, n + 1]);
            assert_eq!(plain.advance().unwrap(), live.advance().unwrap());
        }
        assert_eq!(live.observed(), 400);
    }

    /// Records each window and adds `+0.001` per output.
    struct Count(Vec<(SimTime, Vec<u32>)>);

    impl LogTerm<u32> for Count {
        fn log_term(
            &mut self,
            t: SimTime,
            window: &[u32],
        ) -> Result<Option<f64>, FundamentalError> {
            self.0.push((t, window.to_vec()));
            Ok((!window.is_empty()).then_some(0.001 * window.len() as f64))
        }
    }

    #[test]
    fn each_step_reads_the_window_since_the_previous_one() {
        let mut live = LiveFundamental::new(source(9), Count(Vec::new()));
        let mut plain = source(9);
        live.observe([1]);
        let first = live.advance().unwrap();
        let second = live.advance().unwrap();
        live.observe([2, 3]);
        let third = live.advance().unwrap();
        let seen = &live.term().0;
        assert_eq!(seen[0], (first.t, vec![1]));
        assert_eq!(seen[1], (second.t, vec![]));
        assert_eq!(seen[2], (third.t, vec![2, 3]));
        // A nonempty window moves the value; the times are the source's.
        let p1 = plain.advance().unwrap();
        assert_eq!(p1.t, first.t);
        assert_ne!(p1.value, first.value);
    }
}

/// XM6-13: the `linear-impact` term counts only the declared kinds, and a
/// counted listing whose `lot * contract_size` has more than 9 decimals is
/// a fault that stops the run at the next step (ADR 0017 section 2 (c)).
mod linear_impact {
    use xynthex_driver::fundamental::{
        Feedback, FeedbackKinds, LinearImpactParams, LogTerm, feedback_factor,
    };
    use xynthex_kernels::fundamental::FundamentalError;
    use xynthex_types::{
        AssetCode, CashQuantum, Decimal, FeeScheduleId, InstrumentId, InstrumentKind,
        InstrumentSpec, Lots, SimTime, ValidatedSpec,
    };

    fn spec(kind: InstrumentKind, contract_size: Decimal, lot: Decimal) -> ValidatedSpec {
        let mut spec = InstrumentSpec {
            id: InstrumentId(0),
            symbol: String::new(),
            kind,
            underlying: AssetCode::new("XYZ").unwrap(),
            quote: AssetCode::new("USDC").unwrap(),
            settlement: AssetCode::new("USDC").unwrap(),
            contract_size,
            tick: Decimal::new(1, 2),
            lot,
            min_qty: Lots(1),
            max_qty: Lots(1_000_000),
            fee_schedule: FeeScheduleId(0),
            dated: None,
        };
        spec.symbol = spec.canonical_symbol().unwrap();
        spec.validate(CashQuantum::new(Decimal::new(1, 12)).unwrap())
            .unwrap()
    }

    fn term(instruments: FeedbackKinds) -> xynthex_driver::fundamental::LinearImpactTerm {
        Feedback::LinearImpact(LinearImpactParams {
            lambda: Decimal::new(1, 3),
            instruments,
            cap: Decimal::ONE,
        })
        .term()
        .unwrap()
        .unwrap()
    }

    #[test]
    fn the_factor_has_at_most_9_decimals() {
        assert_eq!(
            feedback_factor(Decimal::new(1, 3), Decimal::ONE),
            Some(Decimal::new(1, 3))
        );
        assert_eq!(
            feedback_factor(Decimal::new(1, 5), Decimal::new(1, 5)),
            None
        );
    }

    #[test]
    fn a_listing_the_term_cannot_count_stops_the_run() {
        let fine = spec(InstrumentKind::Spot, Decimal::ONE, Decimal::new(1, 3));
        let bad = spec(
            InstrumentKind::Perpetual,
            Decimal::new(1, 5),
            Decimal::new(1, 5),
        );
        let mut t = term(FeedbackKinds::DEFAULT);
        t.list(&fine);
        let none: [xynthex_core::outputs::Trade; 0] = [];
        assert_eq!(t.log_term(SimTime(0), &none), Ok(None));
        t.list(&bad);
        assert_eq!(
            t.log_term(SimTime(0), &none),
            Err(FundamentalError::InvalidParam("feedback.instruments"))
        );
        // The same listing of a kind not counted is ignored.
        let mut spot_only = term(FeedbackKinds::SPOT);
        spot_only.list(&bad);
        assert_eq!(spot_only.log_term(SimTime(0), &none), Ok(None));
    }
}
