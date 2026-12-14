//! The declared profile and the spaces (ADR 0016 sections 4, 5 and 9 test 1).
//!
//! The profile is a market-maker-rs [`RlProfile`] (XM5-02b) with the venue
//! instrument of each of its entries. Every space comes from the crate: the
//! [`RlSpec`] of [`RlProfile::spec`], its [`SpecId`], the feature count and
//! the action head sizes. `xynthex-rl` keeps no copy (ADR 0011); it only
//! states them as `tessera-rl-core` spaces.

use market_maker_rs::rl::{
    ACTION_HEAD_COUNT, InstrumentRole, InstrumentSpace, ObservationScales, QuoteExpiry, RewardMark,
    RlConfig, RlProfile, RlSpec, SpecId,
};
use rust_decimal::Decimal;
use tessera_rl_core::space::{BoxBounds, DType, Space};
use xynthex_types::{InstrumentId, Ticks, ValidatedSpec};

/// Why a profile is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProfileError {
    /// market-maker-rs refuses the profile.
    #[error("the M4-01 specification refuses the profile: {0}")]
    Spec(String),
    /// The venue instruments are not one per profile instrument, or repeat.
    #[error("one distinct venue instrument per profile instrument is required")]
    Instruments,
    /// The specification is not the one expected.
    #[error("unknown specification: {0}")]
    SpecId(String),
    /// The reward is not marked at the venue mark (ADR 0016 section 6).
    #[error("the reward must be declared at the external venue mark")]
    RewardMark,
    /// No decision step (ADR 0016 section 3).
    #[error("the profile declares no step_ns")]
    Step,
    /// A size does not fit the venue's lots.
    #[error("a space size does not fit")]
    Size,
    /// An action the environment does not map: the expiring quote or the
    /// hedge in a second instrument (ADR 0016 section 5, amended).
    #[error("the profile offers an action the environment does not map: {0}")]
    Unsupported(&'static str),
    /// A profile instrument's tick or lot is not the venue's.
    #[error("profile instrument {0}: tick or lot differs from the venue's")]
    Venue(usize),
}

/// A declared profile: the M4-01 profile and the venue instrument of each
/// of its instruments, in profile order.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    rl: RlProfile,
    venue: Vec<InstrumentId>,
    spec: RlSpec,
}

impl Profile {
    /// The profile `rl` over the venue instruments `venue`.
    ///
    /// # Errors
    ///
    /// [`ProfileError`] for a profile market-maker-rs refuses, a reward not
    /// at the venue mark, no `step_ns`, or instruments that do not match.
    pub fn new(rl: RlProfile, venue: Vec<InstrumentId>) -> Result<Self, ProfileError> {
        let spec = rl.spec().map_err(|e| ProfileError::Spec(e.to_string()))?;
        if venue.len() != rl.instruments.len()
            || venue
                .iter()
                .enumerate()
                .any(|(i, id)| venue.iter().take(i).any(|o| o == id))
        {
            return Err(ProfileError::Instruments);
        }
        if rl.reward_mark != RewardMark::ExternalVenueMark {
            return Err(ProfileError::RewardMark);
        }
        if rl.step_ns.is_none() {
            return Err(ProfileError::Step);
        }
        if spec.action.expiry != QuoteExpiry::NotModelled {
            return Err(ProfileError::Unsupported("the expiring quote"));
        }
        if spec.action.cross_hedge.is_some() {
            return Err(ProfileError::Unsupported(
                "the hedge in a second instrument",
            ));
        }
        Ok(Self { rl, venue, spec })
    }

    /// Checks each profile instrument against the venue's listed spec: the
    /// same tick, and a lot of `lot * contract_size` base units.
    ///
    /// # Errors
    ///
    /// [`ProfileError::Venue`] for the first that differs or is not listed.
    pub fn check_venue(&self, listed: &[(ValidatedSpec, Ticks)]) -> Result<(), ProfileError> {
        for (i, (id, space)) in self.venue.iter().zip(&self.rl.instruments).enumerate() {
            let spec = listed
                .iter()
                .map(|(s, _)| s.spec())
                .find(|s| s.id == *id)
                .ok_or(ProfileError::Venue(i))?;
            let lot = spec
                .lot
                .checked_mul(spec.contract_size)
                .ok_or(ProfileError::Venue(i))?;
            if spec.tick != space.tick_size || lot != space.lot_size {
                return Err(ProfileError::Venue(i));
            }
        }
        Ok(())
    }

    /// Checks the specification against the [`SpecId`] a trainer was built
    /// for, before any step (ADR 0016 section 9 test 1; `RlSpec::ensure`).
    ///
    /// # Errors
    ///
    /// [`ProfileError::SpecId`].
    pub fn ensure(&self, expected: SpecId) -> Result<(), ProfileError> {
        self.spec
            .ensure(expected)
            .map_err(|e| ProfileError::SpecId(e.to_string()))
    }

    /// The M4-01 profile.
    #[must_use]
    pub const fn rl(&self) -> &RlProfile {
        &self.rl
    }

    /// The specification.
    #[must_use]
    pub const fn spec(&self) -> &RlSpec {
        &self.spec
    }

    /// Its id.
    #[must_use]
    pub fn spec_id(&self) -> SpecId {
        self.spec.id()
    }

    /// The venue instruments, in profile order.
    #[must_use]
    pub fn venue(&self) -> &[InstrumentId] {
        &self.venue
    }

    /// The profile instrument spaces, in profile order.
    #[must_use]
    pub fn instruments(&self) -> &[InstrumentSpace] {
        &self.rl.instruments
    }

    /// `max_steps`.
    #[must_use]
    pub const fn max_steps(&self) -> u64 {
        self.rl.max_steps
    }

    /// `step_ns`.
    #[must_use]
    pub fn step_ns(&self) -> u64 {
        self.rl.step_ns.unwrap_or(0)
    }

    /// The largest `max_orders` of the instruments.
    #[must_use]
    pub fn max_orders(&self) -> u64 {
        self.rl
            .instruments
            .iter()
            .map(|i| u64::from(i.max_orders))
            .max()
            .unwrap_or(0)
    }

    /// `max_commands = 2 * max_orders + 1` (ADR 0016 section 5;
    /// `docs/design/lockstep.md` 4.1): the hedge is the largest action.
    #[must_use]
    pub fn max_commands(&self) -> u64 {
        self.max_orders().saturating_mul(2).saturating_add(1)
    }

    /// The penalty per taped rejection (ADR 0016 section 6).
    #[must_use]
    pub const fn penalty(&self) -> Decimal {
        self.rl.config.invalid_action_penalty
    }

    /// `f32_unit`.
    #[must_use]
    pub const fn f32_unit(&self) -> Decimal {
        self.rl.config.f32_unit
    }

    /// The observation space: a `Box` of `f32` in `[-1, 1]`, as long as the
    /// specification's feature count (ADR 0016 section 4).
    ///
    /// # Errors
    ///
    /// [`ProfileError::Size`] if the count does not fit a `u32`.
    pub fn observation_space(&self) -> Result<Space, ProfileError> {
        let n = self.spec.shape().features;
        let shape = u32::try_from(n).map_err(|_| ProfileError::Size)?;
        Ok(Space::Box {
            shape: vec![shape],
            dtype: DType::F32,
            bounds: BoxBounds::Float {
                low: vec![-1.0; n],
                high: vec![1.0; n],
            },
        })
    }

    /// The action space: `MultiDiscrete` over the specification's head sizes,
    /// in the order of `ActionHead::ALL` (ADR 0016 section 5).
    ///
    /// # Errors
    ///
    /// [`ProfileError::Size`] if a head size does not fit a `u32`.
    pub fn action_space(&self) -> Result<Space, ProfileError> {
        let sizes: [usize; ACTION_HEAD_COUNT] = self.spec.action_head_sizes();
        let nvec = sizes
            .iter()
            .map(|n| u32::try_from(*n).map_err(|_| ProfileError::Size))
            .collect::<Result<Vec<u32>, _>>()?;
        Ok(Space::MultiDiscrete { nvec })
    }
}

/// The gate profile over R-FULL and the library scenarios (XM6-23): the
/// spaces of [`gate_profile`] on the near future, quoted, and the
/// perpetual, the hedge. Both have R-M2's terms in R-FULL's grid (tick
/// 0.01; lots of 0.01 and 1 base units), which the environment checks
/// against the listing at `t_0`.
///
/// # Errors
///
/// As [`Profile::new`].
pub fn rfull_gate_profile(max_steps: u64) -> Result<Profile, ProfileError> {
    let p = gate_profile(max_steps)?;
    Profile::new(
        p.rl().clone(),
        vec![
            xynthex_scenarios::rfull::NEAR_FUTURE,
            xynthex_scenarios::rfull::PERP,
        ],
    )
}

/// The gate profile (ADR 0016 sections 3 and 4): the R-M2 future quoted
/// (the instrument R-M2's noise trader takes liquidity on), the perpetual as
/// the hedge instrument, one decision a second for `max_steps`
/// decisions, the reward at the venue mark with no penalty.
///
/// # Errors
///
/// As [`Profile::new`].
pub fn gate_profile(max_steps: u64) -> Result<Profile, ProfileError> {
    // Lots of the future are 0.01 base units (contract size 0.01).
    let future = InstrumentSpace::new(
        InstrumentRole::Quoted,
        Decimal::new(1, 2),
        Decimal::new(1, 2),
        Decimal::from(1_000),
        Decimal::from(10),
        vec![0, 5, 20],
        vec![0, 5, 20],
        vec![10, 100],
    );
    let mut perp = InstrumentSpace::new(
        InstrumentRole::Hedge,
        Decimal::new(1, 2),
        Decimal::ONE,
        Decimal::from(1_000),
        Decimal::from(10),
        Vec::new(),
        Vec::new(),
        vec![1, 2],
    );
    perp.max_orders = 1;
    let scales = ObservationScales {
        spread_ticks: Decimal::from(100),
        mid_change_ticks: Decimal::from(100),
        row_gap_ms: Decimal::from(1_000),
        size_lots: Decimal::from(1_000),
        position: Decimal::from(10),
        entry_gap: Decimal::ONE,
    };
    let config = RlConfig::new(scales, Decimal::ONE)
        .with_hedge_actions()
        .with_cancel_action();
    let rl = RlProfile::new(vec![future, perp], config, 4, max_steps)
        .with_step_ns(1_000_000_000)
        .with_reward_mark(RewardMark::ExternalVenueMark);
    Profile::new(
        rl,
        vec![
            xynthex_scenarios::rm2::FUT_ID,
            xynthex_scenarios::rm2::PERP_ID,
        ],
    )
}
