//! Market efficiency: parity deviation (DES-METRICS section 6, X-M2 plan
//! sections 6.1 and 6.2), moved here from `xynthex-scenarios::gate`.
//!
//! [`ParityReport::sample`] takes the book tops through a function, so the
//! live run reads them from the core's router and [`crate::tape`] reads
//! them from the `Level` outputs of the tape: the same code gives both.

use std::collections::BTreeMap;
use xynthex_agents::arbitrageur::{BookTop, LegTerms, StrikeTerms, executable_edge};
use xynthex_core::ledger::collateral::{AccountState, CollateralView};
use xynthex_types::{AccountId, Decimal, InstrumentId, Lots, SimTime};

/// The declared run parameters of the gate (plan sections 6.1 and 6.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateParams {
    /// Sampling starts at `t_0 + W_warm`.
    pub warm_until: SimTime,
    /// Sampling stops before `T - W`.
    pub window_opens: SimTime,
    /// Least top quantity on each option leg (call and put) for an
    /// applicable view, in lots; at least one package
    /// ([`GateParams::checked`]).
    pub q_min_option: Lots,
    /// Least top quantity on the future leg for an applicable view, in
    /// lots; at least one package ([`GateParams::checked`]).
    pub q_min_future: Lots,
    /// Edge tolerance, USDC per package.
    pub tau: Decimal,
    /// Longest out-of-bound run allowed.
    pub l_max: u64,
    /// Least share of eligible `(t, K)` pairs.
    pub c_min: Decimal,
    /// Least applicable views per gated strike.
    pub n_app: u64,
    /// Least arbitrageur executions.
    pub n_exec: u64,
    /// The arbitrageur's account.
    pub arbitrageur: AccountId,
    /// Least free collateral (`collateral - im`) of the arbitrageur for one
    /// package, in cash quanta.
    pub package_im: i128,
    /// XYZ per package.
    pub package: Decimal,
}

/// A leg of a parity package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParityLeg {
    /// The call.
    Call,
    /// The put.
    Put,
    /// The dated future of the chain's expiry.
    Future,
}

/// Why the gate parameters of a gated chain are refused (DES-METRICS 6,
/// X-M6 plan D11).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum GateParamsError {
    /// `q_min` of a leg is below the lots of one package on that leg.
    #[error("q_min {q_min} lots on the {leg:?} leg is below one package of {n_l} lots")]
    QMinBelowPackage {
        /// The leg.
        leg: ParityLeg,
        /// The declared `q_min`, in lots.
        q_min: u64,
        /// The lots of one package on the leg.
        n_l: u64,
    },
    /// One package is not a whole number of lots on a leg.
    #[error("one package is not a whole number of lots on the {leg:?} leg")]
    PackageNotWhole {
        /// The leg.
        leg: ParityLeg,
    },
}

/// The lots of one package of `package` XYZ on `leg`:
/// `package / (M * lot)`, if it is a positive whole number.
#[must_use]
pub fn package_lots(package: Decimal, leg: &LegTerms) -> Option<u64> {
    let per_lot = leg.contract_size.checked_mul(leg.lot)?;
    if per_lot <= Decimal::ZERO {
        return None;
    }
    // As arbitrage-rs: round the quotient, then require that the rounded
    // lots give the package back exactly.
    let n = package.checked_div(per_lot)?.round();
    if n <= Decimal::ZERO || n.checked_mul(per_lot)? != package {
        return None;
    }
    rust_decimal::prelude::ToPrimitive::to_u64(&n)
}

impl GateParams {
    /// Checks that `q_min` covers one package on every leg of `strikes`
    /// (DES-METRICS 6, X-M6 plan D11): a view is applicable only where
    /// one package is executable on each leg.
    ///
    /// # Errors
    ///
    /// [`GateParamsError::PackageNotWhole`] if one package is not a whole
    /// number of lots on a leg; [`GateParamsError::QMinBelowPackage`] if
    /// `q_min` of a leg is below it.
    pub fn checked(self, strikes: &[StrikeTerms]) -> Result<Self, GateParamsError> {
        for terms in strikes {
            for (leg, terms, q_min) in [
                (ParityLeg::Call, &terms.call, self.q_min_option),
                (ParityLeg::Put, &terms.put, self.q_min_option),
                (ParityLeg::Future, &terms.future, self.q_min_future),
            ] {
                let n_l = package_lots(self.package, terms)
                    .ok_or(GateParamsError::PackageNotWhole { leg })?;
                if q_min.0 < n_l {
                    return Err(GateParamsError::QMinBelowPackage {
                        leg,
                        q_min: q_min.0,
                        n_l,
                    });
                }
            }
        }
        Ok(self)
    }
}

/// The per-strike counts (plan section 6.1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StrikeReport {
    /// Sampled views.
    pub sampled: u64,
    /// Views where the call and the put both had two sides.
    pub eligible: u64,
    /// Applicable views.
    pub applicable: u64,
    /// Applicable views with an edge above `tau`.
    pub out_of_bound: u64,
    /// The longest out-of-bound run.
    pub longest_run: u64,
    /// The longest stretch of views that are not applicable.
    pub longest_not_applicable: u64,
    /// The largest `|d_K|` seen, reported.
    pub max_deviation: Decimal,
    /// Arbitrageur packages at this strike with an entry fill on each leg,
    /// reported (plan section 6.1).
    pub executions: u64,
    pub(crate) run: u64,
    pub(crate) not_applicable: u64,
}

/// The metrics of a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParityReport {
    /// Per strike, by strike.
    pub strikes: BTreeMap<Decimal, StrikeReport>,
    /// The largest forward dispersion seen, reported.
    pub max_dispersion: Decimal,
}

/// The parity report of one option chain (DES-METRICS 6): its expiry,
/// whether it can be gated (a dated future of its expiry and a declared
/// arbitrageur), and its counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainReport {
    /// The chain's expiry `T`.
    pub expiry: SimTime,
    /// It has applicable views and may be gated.
    pub gated: bool,
    /// Its counts.
    pub report: ParityReport,
}

/// The gate's verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateVerdict {
    /// Gate item 2 holds.
    pub passed: bool,
    /// Every reason it does not.
    pub failures: Vec<String>,
}

fn mid(top: &BookTop, tick: Decimal) -> Option<Decimal> {
    let (b, a) = (top.bid?, top.ask?);
    Some((Decimal::from(b.0.0) + Decimal::from(a.0.0)) * tick / Decimal::TWO)
}

impl ParityReport {
    /// One collateral view at `t`: samples every strike if `t` is in the
    /// sampling window.
    #[expect(clippy::too_many_arguments, reason = "one view's published inputs")]
    pub fn sample(
        &mut self,
        params: &GateParams,
        t: SimTime,
        tops: &dyn Fn(InstrumentId) -> BookTop,
        strikes: &[StrikeTerms],
        forward: Option<Decimal>,
        discount: Decimal,
        index: Decimal,
        views: &[CollateralView],
    ) {
        self.sample_chain(
            params, true, t, tops, strikes, forward, discount, index, views,
        );
    }

    /// [`ParityReport::sample`] for a chain that may have no applicable
    /// view: one with no dated future of its expiry or no declared
    /// arbitrageur (`gated` false, DES-METRICS 6). Its deviation and
    /// dispersion are still sampled.
    #[expect(clippy::too_many_arguments, reason = "one view's published inputs")]
    pub fn sample_chain(
        &mut self,
        params: &GateParams,
        gated: bool,
        t: SimTime,
        tops: &dyn Fn(InstrumentId) -> BookTop,
        strikes: &[StrikeTerms],
        forward: Option<Decimal>,
        discount: Decimal,
        index: Decimal,
        views: &[CollateralView],
    ) {
        if t < params.warm_until || t >= params.window_opens {
            return;
        }
        let arb_free = gated
            && views
                .iter()
                .find(|v| v.account == params.arbitrageur)
                .is_some_and(|v| {
                    v.state == AccountState::Healthy && v.collateral - v.im >= params.package_im
                });
        let mut forwards = Vec::new();
        for terms in strikes {
            let ids = [
                terms.call.instrument,
                terms.put.instrument,
                terms.future.instrument,
            ];
            let tops: BTreeMap<InstrumentId, BookTop> =
                ids.iter().map(|id| (*id, tops(*id))).collect();
            let r = self.strikes.entry(terms.strike).or_default();
            r.sampled += 1;
            let (call, put) = (tops[&ids[0]], tops[&ids[1]]);
            let eligible =
                call.bid.is_some() && call.ask.is_some() && put.bid.is_some() && put.ask.is_some();
            if !eligible {
                // A view without two-sided options is not applicable either:
                // it counts in the stretch and leaves the out-of-bound run.
                r.not_applicable += 1;
                r.longest_not_applicable = r.longest_not_applicable.max(r.not_applicable);
                continue;
            }
            r.eligible += 1;
            if let (Some(c), Some(p)) = (mid(&call, terms.call.tick), mid(&put, terms.put.tick)) {
                if let Some(fa) = forward {
                    let d = (c - p) - discount * (fa - terms.strike);
                    r.max_deviation = r.max_deviation.max(d.abs());
                }
                if !discount.is_zero() {
                    forwards.push(terms.strike + (c - p) / discount);
                }
            }
            let deep = |b: &BookTop, q_min: Lots| {
                b.bid.is_some_and(|(_, q)| q >= q_min) && b.ask.is_some_and(|(_, q)| q >= q_min)
            };
            let applicable = arb_free
                && deep(&tops[&ids[0]], params.q_min_option)
                && deep(&tops[&ids[1]], params.q_min_option)
                && deep(&tops[&ids[2]], params.q_min_future);
            if !applicable {
                r.not_applicable += 1;
                r.longest_not_applicable = r.longest_not_applicable.max(r.not_applicable);
                continue;
            }
            r.not_applicable = 0;
            r.applicable += 1;
            let edge = executable_edge(terms, &tops, discount, index, params.package, t);
            if edge.is_some_and(|e| e > params.tau) {
                r.out_of_bound += 1;
                r.run += 1;
                r.longest_run = r.longest_run.max(r.run);
            } else {
                r.run = 0;
            }
        }
        if forwards.len() >= 2 {
            let hi = forwards.iter().copied().fold(Decimal::MIN, Decimal::max);
            let lo = forwards.iter().copied().fold(Decimal::MAX, Decimal::min);
            self.max_dispersion = self.max_dispersion.max(hi - lo);
        }
    }

    /// Gate item 2 with the evidence conditions of section 6.2, every listed
    /// strike gated.
    #[must_use]
    pub fn verdict(&self, params: &GateParams, executions: u64) -> GateVerdict {
        let mut failures = Vec::new();
        if params.warm_until >= params.window_opens {
            failures.push("the sampling window is empty".to_owned());
        }
        let sampled: u64 = self.strikes.values().map(|r| r.sampled).sum();
        let eligible: u64 = self.strikes.values().map(|r| r.eligible).sum();
        if sampled == 0 || Decimal::from(eligible) < params.c_min * Decimal::from(sampled) {
            failures.push(format!("coverage {eligible} of {sampled} is below c_min"));
        }
        for (k, r) in &self.strikes {
            if r.applicable < params.n_app {
                failures.push(format!(
                    "strike {k}: {} applicable views, below n_app",
                    r.applicable
                ));
            }
            if r.longest_run > params.l_max {
                failures.push(format!(
                    "strike {k}: out-of-bound run {} above L_max",
                    r.longest_run
                ));
            }
        }
        if executions < params.n_exec {
            failures.push(format!("{executions} executions, below n_exec"));
        }
        GateVerdict {
            passed: failures.is_empty(),
            failures,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leg(id: u32, m: Decimal) -> LegTerms {
        leg_lot(id, m, Decimal::ONE)
    }

    fn leg_lot(id: u32, m: Decimal, lot: Decimal) -> LegTerms {
        LegTerms {
            instrument: InstrumentId(id),
            tick: Decimal::new(1, 2),
            contract_size: m,
            lot,
            taker_bps: Decimal::ZERO,
        }
    }

    fn strikes(future_m: Decimal) -> Vec<StrikeTerms> {
        vec![StrikeTerms {
            strike: Decimal::from(100),
            call: leg(1, Decimal::new(1, 1)),
            put: leg(2, Decimal::new(1, 1)),
            future: leg(3, future_m),
            option_cap: Decimal::new(125, 3),
            expiry_ms: 0,
        }]
    }

    fn params(option: u64, future: u64) -> GateParams {
        GateParams {
            warm_until: SimTime(0),
            window_opens: SimTime(1),
            q_min_option: Lots(option),
            q_min_future: Lots(future),
            tau: Decimal::ZERO,
            l_max: 1,
            c_min: Decimal::ONE,
            n_app: 1,
            n_exec: 1,
            arbitrageur: AccountId(1),
            package_im: 0,
            package: Decimal::ONE,
        }
    }

    /// One package of 1 XYZ is 10 option lots at M 0.1 and 100 future
    /// lots at M 0.01; `q_min` at those values passes, below them fails.
    #[test]
    fn q_min_covers_one_package_per_leg() {
        let s = strikes(Decimal::new(1, 2));
        assert!(params(10, 100).checked(&s).is_ok());
        assert_eq!(
            params(9, 100).checked(&s),
            Err(GateParamsError::QMinBelowPackage {
                leg: ParityLeg::Call,
                q_min: 9,
                n_l: 10
            })
        );
        assert_eq!(
            params(10, 99).checked(&s),
            Err(GateParamsError::QMinBelowPackage {
                leg: ParityLeg::Future,
                q_min: 99,
                n_l: 100
            })
        );
    }

    /// A package that is not a whole number of lots on a leg is refused.
    #[test]
    fn package_not_whole_is_refused() {
        let s = strikes(Decimal::new(3, 1));
        assert_eq!(
            params(10, 100).checked(&s),
            Err(GateParamsError::PackageNotWhole {
                leg: ParityLeg::Future
            })
        );
    }

    /// With lot 5 at M 0.1, one package of 1 XYZ is 2 lots.
    #[test]
    fn lot_above_one_divides_the_package() {
        let five = leg_lot(1, Decimal::new(1, 1), Decimal::from(5));
        assert_eq!(package_lots(Decimal::ONE, &five), Some(2));
        let mut s = strikes(Decimal::new(1, 2));
        s[0].call = five;
        s[0].put = leg_lot(2, Decimal::new(1, 1), Decimal::from(5));
        assert!(params(2, 100).checked(&s).is_ok());
        assert!(params(1, 100).checked(&s).is_err());
    }

    /// The put leg is checked on its own terms.
    #[test]
    fn put_leg_below_one_package_is_refused() {
        let mut s = strikes(Decimal::new(1, 2));
        s[0].put = leg(2, Decimal::new(1, 2));
        assert_eq!(
            params(10, 100).checked(&s),
            Err(GateParamsError::QMinBelowPackage {
                leg: ParityLeg::Put,
                q_min: 10,
                n_l: 100
            })
        );
    }
}
