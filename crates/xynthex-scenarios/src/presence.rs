//! Quote presence per market maker and instrument (plan `x-m3.md` 6.1,
//! x-m2 3.6, ECON 3.11): counted over the collateral views at which the
//! instrument is `Active`, from `max(t_warm, t_list + W_list)` on.

use std::collections::BTreeMap;
use xynthex_types::{AccountId, Decimal, InstrumentId, SimDuration, SimTime};

/// The declared criteria. The manifest rejects a run unless
/// `0 < r_quote <= 1` and `G_quote >= 1`; `W_list` is a duration, so it is
/// never negative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceParams {
    /// Longest run of consecutive counted views with a side missing.
    pub g_quote: u64,
    /// Least share of counted views with both sides.
    pub r_quote: Decimal,
    /// Delay from an instrument's listing to its first counted view.
    pub w_list: SimDuration,
    /// End of the scenario's warm-up.
    pub t_warm: SimTime,
}

impl PresenceParams {
    /// The manifest rule on the criteria.
    ///
    /// # Errors
    ///
    /// The name of the first field out of its domain.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.g_quote < 1 {
            return Err("G_quote");
        }
        if self.r_quote <= Decimal::ZERO || self.r_quote > Decimal::ONE {
            return Err("r_quote");
        }
        Ok(())
    }
}

/// The counts of one market maker on one instrument.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Presence {
    /// Views counted.
    pub views: u64,
    /// Views with both a resting bid and a resting ask.
    pub both: u64,
    /// The current run of views with a side missing.
    pub run: u64,
    /// The longest such run.
    pub longest: u64,
}

impl Presence {
    /// True if the counts meet the criteria (vacuously, with no view).
    #[must_use]
    pub fn passes(&self, p: &PresenceParams) -> bool {
        self.longest <= p.g_quote
            && (self.views == 0
                || Decimal::from(self.both) >= p.r_quote * Decimal::from(self.views))
    }
}

/// One collateral view of one market maker on one `Active` instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct View {
    /// The market maker.
    pub mm: AccountId,
    /// The instrument.
    pub instrument: InstrumentId,
    /// Its listing instant.
    pub t_list: SimTime,
    /// The view's instant.
    pub t: SimTime,
    /// A resting bid of `mm`.
    pub bid: bool,
    /// A resting ask of `mm`.
    pub ask: bool,
}

/// The counter over a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PresenceCounter {
    counts: BTreeMap<(AccountId, InstrumentId), Presence>,
}

impl PresenceCounter {
    /// Records one collateral view. A view before
    /// `max(t_warm, t_list + W_list)` is not counted.
    pub fn view(&mut self, p: &PresenceParams, v: View) {
        let View {
            mm,
            instrument,
            t_list,
            t,
            bid,
            ask,
        } = v;
        let first = SimTime(t_list.0.saturating_add(p.w_list.0)).max(p.t_warm);
        if t < first {
            return;
        }
        let c = self.counts.entry((mm, instrument)).or_default();
        c.views += 1;
        if bid && ask {
            c.both += 1;
            c.run = 0;
        } else {
            c.run += 1;
            c.longest = c.longest.max(c.run);
        }
    }

    /// The counts of `mm` on `instrument`.
    #[must_use]
    pub fn get(&self, mm: AccountId, instrument: InstrumentId) -> Presence {
        self.counts
            .get(&(mm, instrument))
            .copied()
            .unwrap_or_default()
    }

    /// Every pair that fails the criteria, in key order.
    #[must_use]
    pub fn failures(&self, p: &PresenceParams) -> Vec<(AccountId, InstrumentId, Presence)> {
        self.counts
            .iter()
            .filter(|(_, c)| !c.passes(p))
            .map(|((a, i), c)| (*a, *i, *c))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(w_list: u64) -> PresenceParams {
        PresenceParams {
            g_quote: 2,
            r_quote: Decimal::new(9, 1),
            w_list: SimDuration(w_list),
            t_warm: SimTime(0),
        }
    }

    const MM: AccountId = AccountId(1);
    const I: InstrumentId = InstrumentId(7);

    /// ECON 3.11 required test: a view before `t_list + W_list` is not
    /// counted, the view at exactly `t_list + W_list` is, and `W_list = 0`
    /// counts the view of the listing instant.
    #[test]
    fn the_listing_window() {
        let p = params(2);
        let mut c = PresenceCounter::default();
        c.view(
            &p,
            View {
                mm: MM,
                instrument: I,
                t_list: SimTime(100),
                t: SimTime(101),
                bid: false,
                ask: false,
            },
        );
        assert_eq!(c.get(MM, I).views, 0);
        c.view(
            &p,
            View {
                mm: MM,
                instrument: I,
                t_list: SimTime(100),
                t: SimTime(102),
                bid: true,
                ask: true,
            },
        );
        assert_eq!(c.get(MM, I).views, 1);
        let p0 = params(0);
        let mut c = PresenceCounter::default();
        c.view(
            &p0,
            View {
                mm: MM,
                instrument: I,
                t_list: SimTime(100),
                t: SimTime(100),
                bid: false,
                ask: true,
            },
        );
        assert_eq!(
            c.get(MM, I),
            Presence {
                views: 1,
                both: 0,
                run: 1,
                longest: 1
            }
        );
    }

    #[test]
    fn warm_up_and_criteria() {
        let mut p = params(0);
        p.t_warm = SimTime(50);
        let mut c = PresenceCounter::default();
        c.view(
            &p,
            View {
                mm: MM,
                instrument: I,
                t_list: SimTime(0),
                t: SimTime(49),
                bid: false,
                ask: false,
            },
        );
        assert_eq!(c.get(MM, I).views, 0);
        for (t, both) in [(50, true), (51, false), (52, false), (53, true)] {
            c.view(
                &p,
                View {
                    mm: MM,
                    instrument: I,
                    t_list: SimTime(0),
                    t: SimTime(t),
                    bid: both,
                    ask: true,
                },
            );
        }
        let got = c.get(MM, I);
        assert_eq!((got.views, got.both, got.longest), (4, 2, 2));
        assert!(!got.passes(&p), "share 0.5 is below 0.9");
        p.r_quote = Decimal::new(5, 1);
        assert!(got.passes(&p));
        p.g_quote = 1;
        assert_eq!(c.failures(&p).len(), 1);
    }

    #[test]
    fn manifest_rule() {
        let mut p = params(0);
        p.validate().unwrap();
        p.g_quote = 0;
        assert_eq!(p.validate(), Err("G_quote"));
        p.g_quote = 1;
        p.r_quote = Decimal::ZERO;
        assert_eq!(p.validate(), Err("r_quote"));
        p.r_quote = Decimal::new(11, 1);
        assert_eq!(p.validate(), Err("r_quote"));
    }
}
