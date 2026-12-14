//! Declared external feeds and their release schedule (CORE 5.3, 5.5;
//! `docs/design/gateway.md` 6.2 and 13.2; XM4-09).
//!
//! An external feed has the settings of an agent feed: a latency (fixed or
//! drawn on the feed's own `LAT_MD` stream), the conflation rule, which
//! must be [`Conflation::EveryDelta`], and an instrument set. When the core
//! emits outputs at `t` of which some belong to the feed, the feed asks for
//! one class 4 `FeedRelease { feed, seq }` at `max(t + latency, previous
//! release)`: the releases of one feed come in seq order (I17).
//!
//! **A set that grows with listings** ([`FeedSet::Listed`],
//! [`FeedSet::OptionsOf`]): an instrument joins at its `Listed` output, and
//! its definition reaches the feed in that same release. The set at an
//! input is decided by the listings up to that input, so the schedule is a
//! function of the manifest and the tape alone: never of subscribers. A run
//! with subscribers and one without schedule the same class 4 events
//! (contract).
//!
//! **Streams.** The feed's `LAT_MD` stream is keyed by
//! [`EXTERNAL_FEED_OWNER`] plus its id, apart from every agent feed's key,
//! so an external feed never moves an agent's draws (CORE 9 item 7).

use std::collections::{BTreeMap, BTreeSet};

use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::VenueOutput;
use xynthex_kernels::rng::Domain;
use xynthex_types::{InstrumentId, InstrumentKind, SimDuration, SimTime};

use crate::feed::{Conflation, FeedError, Latency, LatencyModel};

/// The top bit of a `LAT_MD` stream owner marks an external feed; agent
/// feeds use owners below it.
pub const EXTERNAL_FEED_OWNER: u32 = 1 << 31;

/// The most external feeds a run declares: at most
/// this many `FeedRelease` deliveries share an instant, one per feed.
pub const MAX_EXTERNAL_FEEDS: usize = 16;

/// The largest feed latency, fixed or as an exponential's floor or mean:
/// the bound of an external account's inbound
/// latency (`xynthex_core::sessions::MAX_INBOUND_LATENCY_NS`), so a draw
/// stays far inside the run's horizon.
pub const MAX_FEED_LATENCY: SimDuration = SimDuration(60_000_000_000);

/// The most instruments a fixed set names.
pub const MAX_FIXED_SET: usize = 4_096;

/// Which instruments a feed carries (gateway.md 13.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedSet {
    /// A fixed set, as agent feeds have.
    Fixed(BTreeSet<InstrumentId>),
    /// Every instrument listed, at its listing.
    Listed,
    /// Every option of expiry `T`, at its listing.
    OptionsOf(SimTime),
}

/// A declared external feed (gateway.md 7.1, 13.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalFeedSpec {
    /// Its id, unique among external feeds.
    pub id: u32,
    /// Its instruments.
    pub set: FeedSet,
    /// Its latency.
    pub latency: LatencyModel,
    /// Its conflation: [`Conflation::EveryDelta`] only.
    pub conflation: Conflation,
}

/// Why an external feed is refused at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ExternalFeedError {
    /// An external feed must be `EveryDelta` (gateway.md 13.2).
    #[error("external feed {0} must be EveryDelta")]
    Conflation(u32),
    /// Two feeds share an id.
    #[error("external feed id {0} is declared twice")]
    Duplicate(u32),
    /// The id would collide with the stream marker.
    #[error("external feed id {0} is out of range")]
    Id(u32),
    /// More than [`MAX_EXTERNAL_FEEDS`] feeds.
    #[error("more than {MAX_EXTERNAL_FEEDS} external feeds")]
    Count,
    /// A latency, fixed, floor or mean, above [`MAX_FEED_LATENCY`].
    #[error("external feed {0} has a latency above the bound")]
    Latency(u32),
    /// A fixed set that is empty or larger than [`MAX_FIXED_SET`].
    #[error("external feed {0} has an empty or oversized fixed set")]
    FixedSet(u32),
}

/// Checks the declared external feeds at start.
///
/// # Errors
///
/// The first [`ExternalFeedError`].
pub fn validate(feeds: &[ExternalFeedSpec]) -> Result<(), ExternalFeedError> {
    if feeds.len() > MAX_EXTERNAL_FEEDS {
        return Err(ExternalFeedError::Count);
    }
    let mut ids = BTreeSet::new();
    for f in feeds {
        let too_long = match f.latency {
            LatencyModel::Fixed(d) => d > MAX_FEED_LATENCY,
            LatencyModel::Exponential { floor, mean } => {
                floor > MAX_FEED_LATENCY || mean > MAX_FEED_LATENCY
            }
        };
        if too_long {
            return Err(ExternalFeedError::Latency(f.id));
        }
        if let FeedSet::Fixed(set) = &f.set
            && (set.is_empty() || set.len() > MAX_FIXED_SET)
        {
            return Err(ExternalFeedError::FixedSet(f.id));
        }
        if f.conflation != Conflation::EveryDelta {
            return Err(ExternalFeedError::Conflation(f.id));
        }
        if f.id >= EXTERNAL_FEED_OWNER {
            return Err(ExternalFeedError::Id(f.id));
        }
        if !ids.insert(f.id) {
            return Err(ExternalFeedError::Duplicate(f.id));
        }
    }
    Ok(())
}

/// Which outputs belong to a feed, with its set as the listings grow
/// (gateway.md 13.2). The driver's schedule and the hub's view use the same
/// filter, so they agree on every input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedFilter {
    set: FeedSet,
    members: BTreeSet<InstrumentId>,
}

impl FeedFilter {
    /// The filter of `set`, before any listing.
    #[must_use]
    pub fn new(set: &FeedSet) -> Self {
        let members = match set {
            FeedSet::Fixed(ids) => ids.clone(),
            FeedSet::Listed | FeedSet::OptionsOf(_) => BTreeSet::new(),
        };
        Self {
            set: set.clone(),
            members,
        }
    }

    /// Its instruments now.
    #[must_use]
    pub const fn members(&self) -> &BTreeSet<InstrumentId> {
        &self.members
    }

    fn joins(&self, kind: InstrumentKind, expiry: Option<SimTime>) -> bool {
        match &self.set {
            FeedSet::Fixed(_) => false,
            FeedSet::Listed => true,
            FeedSet::OptionsOf(t) => {
                matches!(kind, InstrumentKind::Option { .. }) && expiry == Some(*t)
            }
        }
    }

    /// Follows one output, in emission order: a listing of an instrument
    /// the set takes joins it first; then whether the output belongs to
    /// the feed.
    pub fn admit(&mut self, out: &VenueOutput) -> bool {
        if let VenueOutput::Listed(spec, ..) = out {
            let s = spec.spec();
            if self.joins(s.kind, s.dated.map(|d| d.expiry)) {
                self.members.insert(s.id);
            }
        }
        let mine = |id: InstrumentId| self.members.contains(&id);
        match out {
            VenueOutput::Core(CoreOutput::Level(d)) => mine(d.instrument),
            VenueOutput::Core(CoreOutput::Trade(t)) => mine(t.instrument),
            VenueOutput::Mark(m) => mine(m.instrument),
            VenueOutput::Funding(f) => mine(f.instrument),
            VenueOutput::Listed(spec, ..) => mine(spec.spec().id),
            VenueOutput::Index(_)
            | VenueOutput::Fixing(_)
            | VenueOutput::Expiry(_)
            | VenueOutput::Forward(_) => true,
            _ => false,
        }
    }
}

/// One external feed's schedule state.
#[derive(Debug, Clone)]
pub struct ExternalFeed {
    id: u32,
    filter: FeedFilter,
    latency: Latency,
    last_release: Option<SimTime>,
    /// Scheduled releases not dispatched yet: instant to the last input
    /// they release. One delivery per instant.
    scheduled: BTreeMap<SimTime, u64>,
}

impl ExternalFeed {
    /// The feed of `spec` in a run of `run_seed`.
    #[must_use]
    pub fn new(spec: &ExternalFeedSpec, run_seed: u64) -> Self {
        Self {
            id: spec.id,
            filter: FeedFilter::new(&spec.set),
            latency: Latency::new(
                spec.latency,
                run_seed,
                Domain::LAT_MD,
                EXTERNAL_FEED_OWNER | spec.id,
            ),
            last_release: None,
            scheduled: BTreeMap::new(),
        }
    }

    /// Its id.
    #[must_use]
    pub const fn id(&self) -> u32 {
        self.id
    }

    /// Its instruments now.
    #[must_use]
    pub const fn members(&self) -> &BTreeSet<InstrumentId> {
        self.filter.members()
    }

    /// Follows the outputs of input `seq` at `t`: listings join the set,
    /// then, if any output belongs to the feed, schedules its release at
    /// `max(t + latency, previous release)`, one draw per input. Returns
    /// the instant when it needs a new `FeedRelease` delivery; an input
    /// whose release lands on the instant already scheduled joins that
    /// release (its seq becomes the release's), so a feed has at most one
    /// delivery per instant and the releases stay in seq order (I17).
    ///
    /// # Errors
    ///
    /// [`FeedError::Overflow`].
    pub fn on_outputs<'a>(
        &mut self,
        t: SimTime,
        seq: u64,
        outputs: impl IntoIterator<Item = &'a VenueOutput>,
    ) -> Result<Option<SimTime>, FeedError> {
        let mut any = false;
        for out in outputs {
            any |= self.filter.admit(out);
        }
        if !any {
            return Ok(None);
        }
        let drawn = self.latency.after(t)?;
        let at = self.last_release.map_or(drawn, |last| drawn.max(last));
        let new = !self.scheduled.contains_key(&at);
        self.last_release = Some(at);
        self.scheduled.insert(at, seq);
        Ok(new.then_some(at))
    }

    /// The last input the release at `at` covers.
    #[must_use]
    pub fn release_seq(&self, at: SimTime) -> Option<u64> {
        self.scheduled.get(&at).copied()
    }

    /// The release at `at` was dispatched.
    pub fn released(&mut self, at: SimTime) {
        self.scheduled.remove(&at);
    }
}
