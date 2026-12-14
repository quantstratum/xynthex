//! Rolls of the expiry grid (ECON 3.8; XM3-07).
//!
//! At every settlement instant `T` the listed expiries become the grid at
//! the cut-off `T` ([`grid_at`]). [`roll`] computes that step and its record
//! from the grid before; [`cascade`] is the stateful form of ECON 3.8 fact
//! 3, kept separate so a test can show that both give the same grid.

use crate::calendar::{Calendar, CalendarError, Grid, Owned, Rule, grid_at};
use xynthex_types::SimTime;

/// Why a roll is refused. It halts the run (ECON 2.2 rule 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RollError {
    /// The calendar or a date out of range.
    #[error(transparent)]
    Calendar(#[from] CalendarError),
    /// `T` is not the first `D` date of the grid (ECON 3.8 fact 1).
    #[error("the settling expiry is not the first daily date")]
    NotFirstDaily,
    /// The grid after the roll breaks an ECON 3.8 invariant.
    #[error("roll invariant: {0}")]
    Invariant(&'static str),
}

/// One side of a roll: the rules whose dates changed, in order, the new
/// date and the rule that lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// Rules whose owned dates changed, in the order `D, W, M, Q`.
    pub cascade: Vec<Rule>,
    /// Day number of the new date.
    pub day: i64,
    /// The rule that lists it.
    pub rule: Rule,
}

/// The roll record of ECON 3.8.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollRecord {
    /// Day number of the settled expiry.
    pub settled: i64,
    /// Its class.
    pub class: Rule,
    /// The new option expiry.
    pub option: Listed,
    /// The new future, when a future settled.
    pub future: Option<Listed>,
}

fn days_of(v: &[Owned], rule: Rule) -> Vec<i64> {
    v.iter().filter(|o| o.rule == rule).map(|o| o.day).collect()
}

fn listed_side(before: &[Owned], after: &[Owned], rules: &[Rule]) -> Result<Listed, RollError> {
    let new: Vec<&Owned> = after
        .iter()
        .filter(|a| !before.iter().any(|b| b.day == a.day))
        .collect();
    let [new] = new.as_slice() else {
        return Err(RollError::Invariant("exactly one new date per roll"));
    };
    let cascade = rules
        .iter()
        .copied()
        .filter(|r| days_of(before, *r) != days_of(after, *r))
        .collect();
    Ok(Listed {
        cascade,
        day: new.day,
        rule: new.rule,
    })
}

/// The roll at the settlement of the first option expiry of `before`: the
/// grid after it, `grid_at(cal, T)`, and its record. The invariants of
/// ECON 3.8 are checked: the settled date is the first `D` date, every other
/// listed expiry stays, exactly one option date is new, and one future is
/// new exactly when a future settled.
///
/// # Errors
///
/// [`RollError`].
pub fn roll(
    cal: &Calendar,
    before: &Grid,
    second_weekly: bool,
) -> Result<(RollRecord, Grid), RollError> {
    let settled = *before
        .option_days()
        .first()
        .ok_or(RollError::Invariant("an empty grid"))?;
    if days_of(&before.options, Rule::Daily).first() != Some(&settled) {
        return Err(RollError::NotFirstDaily);
    }
    let t: SimTime = cal.expiry(settled)?;
    let after = grid_at(cal, t, second_weekly)?;
    let kept = |b: &[Owned], a: &[Owned]| {
        b.iter()
            .filter(|o| o.day != settled)
            .all(|o| a.iter().any(|x| x.day == o.day))
    };
    if !kept(&before.options, &after.options) || !kept(&before.futures, &after.futures) {
        return Err(RollError::Invariant("a listed expiry was dropped"));
    }
    let option = listed_side(&before.options, &after.options, &Rule::ALL)?;
    let future_settled = before.futures.iter().any(|o| o.day == settled);
    let future = if future_settled {
        Some(listed_side(
            &before.futures,
            &after.futures,
            &[Rule::Weekly, Rule::Monthly, Rule::Quarterly],
        )?)
    } else {
        if before.future_days() != after.future_days() {
            return Err(RollError::Invariant(
                "futures changed with no futures settlement",
            ));
        }
        None
    };
    if after
        .future_days()
        .iter()
        .any(|d| !after.option_days().contains(d))
    {
        return Err(RollError::Invariant("E_fut is not a subset of E_opt"));
    }
    Ok((
        RollRecord {
            settled,
            class: Rule::class_of(settled),
            option,
            future,
        },
        after,
    ))
}

/// The stateful cascade of ECON 3.8 fact 3 over one rule set: the first
/// rule loses `settled` and takes its next date `x`; if another rule owns
/// `x`, that rule hands it over and takes its own next date not yet listed,
/// and so on. Returns the owned dates after the roll, in rule order.
#[must_use]
pub fn cascade(before: &[Owned], rules: &[Rule], settled: i64) -> Vec<Owned> {
    let mut owned: Vec<Owned> = before
        .iter()
        .copied()
        .filter(|o| o.day != settled)
        .collect();
    let order = |r: Rule| rules.iter().position(|x| *x == r).unwrap_or(usize::MAX);
    let mut taker = rules[0];
    // Each hand-over moves to a later rule, so the loop ends within
    // `rules.len()` steps; the bound only guards a broken invariant.
    for _ in 0..=rules.len() {
        let last = owned
            .iter()
            .filter(|o| o.rule == taker)
            .map(|o| o.day)
            .max()
            .unwrap_or(settled);
        // The taker's next date that it or an earlier rule does not own.
        let mut x = last + 1;
        while !taker.matches(x)
            || owned
                .iter()
                .any(|o| o.day == x && order(o.rule) <= order(taker))
        {
            x += 1;
        }
        match owned.iter().position(|o| o.day == x) {
            None => {
                owned.push(Owned {
                    day: x,
                    rule: taker,
                });
                break;
            }
            Some(i) => {
                // The owner hands the date over and becomes the taker.
                core::mem::swap(&mut owned[i].rule, &mut taker);
            }
        }
    }
    let mut out = Vec::new();
    for r in rules {
        let mut days: Vec<Owned> = owned.iter().copied().filter(|o| o.rule == *r).collect();
        days.sort_by_key(|o| o.day);
        out.extend(days);
    }
    out
}
