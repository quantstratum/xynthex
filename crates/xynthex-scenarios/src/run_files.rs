//! R-M2 as a run directory (CORE 10.1) and the replay oracle over it
//! (CORE 10.3, plan section 6 item 4), in AFAP mode.
//!
//! Inputs and outputs are encoded with `xenc` ([`crate::stable`]). A listing
//! body holds the encoded listing, and replay rebuilds the listing from the
//! configuration and refuses different bytes. The manifest's initial config,
//! agents and fundamental blocks (CORE 10.2) are `xenc` records of the
//! configuration ([`config_of`] reads them back), and replay builds the venue
//! from them (CORE 10.3 step 2). They enter the manifest hash and no tape
//! hash. Each input's journal
//! entries (CORE 10.2) follow its lines as `xenc` frames, so the journal is
//! read back from the tape, not recomputed. The endowments, applied before
//! the first input, are stored with that input and keep their own `seq`.

use crate::Lines;
use crate::rfull::{MarketProfile, RFullConfig, RFullRun, Reserves};
use crate::rm2::{
    ARB, Constants, FUNDAMENTAL_STREAM, GridConfig, Lifecycle, Recorded, ReplayError, Rm2Config,
    Rm2Run, START, agents, constants, fundamental_params, listings, replay_venue_paced,
};
use crate::stable::listing_bytes;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use xynthex_agents::relation_arb::{RelArbParams, Relation, Slippage};
use xynthex_core::book_vol::{BookVolParams, VolSource};
use xynthex_core::calendar::{Calendar, StrikeParams};
use xynthex_core::exchange::CoreInput;
use xynthex_core::ledger::collateral::MarginParams;
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::ledger::{Asset, Cause, JournalEntry, LedgerAccount, Refs, replay_journal};
use xynthex_core::liquidation::{FundParams, LiquidationParams, Order, Target};
use xynthex_core::orders::{
    CancelOrder, MassCancel, NewOrder, OrderCommand, OrderFlags, OrderKind, Owner, ReplaceOrder,
    Side, Tif,
};
use xynthex_core::reference::{FuturesBasis, IndexSource, ReferenceParams, VolSurface};
use xynthex_core::scenario_margin::{
    M2_RULE_ID, M2_V2_RULE_ID, M2_V3_RULE_ID, M2_V4_RULE_ID, MarginRule, PmParams,
    SCENARIO_PM_RULE_ID,
};
use xynthex_core::sessions::{CloseReason, ExternalAccount, SessionClose, SessionOpen};
use xynthex_core::venue::{Venue, VenueInput, VenueStep};
use xynthex_driver::feed::LatencyModel;
pub use xynthex_driver::fundamental::Feedback;
use xynthex_driver::fundamental::{FeedbackKinds, LinearImpactParams};
use xynthex_driver::scheduler::{Afap, ClockMode as Pacing, OrderKey, RunEnd};
use xynthex_kernels::fundamental::GbmJumpParams;
use xynthex_tape::compat::{self, Conformance};
use xynthex_tape::diag::{DIAG, DRIVER, DiagFile};
use xynthex_tape::identity;
use xynthex_tape::manifest::{
    Block, Build, ClockMode, CrateRef, Dependencies, EndReason, FingerprintInput, Format, Manifest,
    Run, StopCondition, Tier, hash_bytes,
};
use xynthex_tape::reader::{InputReader, OutputReader};
use xynthex_tape::run::{self, RunWriter};
use xynthex_tape::writer::{Sink, TapeWriter};
use xynthex_tape::{InputHeader, OutputMode, TapeError};
use xynthex_types::xenc::{
    Decode, Decoder, Encode, SortedVec, XencError, from_bytes, put_tag, to_bytes,
};
use xynthex_types::{
    AccountId, AgentId, ClOrdId, Decimal, ExecId, InstrumentId, Lots, OrderId, PublicationDecimals,
    Seq, SessionId, SimDuration, SimTime, Ticks, TradeId,
};
use xynthex_types::{BaseQ, CashQ, FeedId};

const KIND_OUTPUT_LINE: u16 = 1;
const KIND_JOURNAL_ENTRY: u16 = 2;

/// Why a run directory cannot be written or replayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunFileError {
    /// The tape refused the run: corrupt, torn or incompatible.
    Tape(TapeError),
    /// The input tape cannot be opened.
    Io(String),
    /// An input body does not decode.
    Body(XencError),
    /// The run is not sealed, so there is no output hash to compare with.
    Unsealed,
    /// The directory was recorded with another configuration, or a block of
    /// its manifest is not the encoding of the configuration it decodes to.
    ConfigMismatch,
    /// A configuration block of the manifest has a schema or a version this
    /// build does not read.
    ConfigSchema {
        /// The manifest group: `initial_config`, `agents` or `fundamental`.
        block: &'static str,
        /// The recorded schema id.
        schema: u16,
        /// The recorded schema version.
        version: u16,
    },
    /// A configuration block of the manifest does not decode.
    ConfigBlock {
        /// The manifest group.
        block: &'static str,
        /// Why.
        source: XencError,
    },
    /// The manifest's configuration decodes, but no venue can be built from
    /// it.
    InvalidConfig {
        /// The field out of range.
        field: &'static str,
    },
    /// A listing body is not the listing of the configuration.
    ListingMismatch {
        /// The input.
        seq: u64,
    },
    /// The recorded inputs do not form a valid sequence.
    Replay(ReplayError),
    /// The gate parameters of a gated chain are refused: `q_min` does not
    /// cover one package on a leg (DES-METRICS 6).
    Gate(xynthex_metrics::parity::GateParamsError),
    /// The live run has no results.
    NotSealedLive,
    /// An output line has no input sequence.
    BadOutputLine,
    /// Replaying gave another output hash (CORE 10.3).
    OutputHashMismatch,
    /// A journal entry belongs to no input of the run being written.
    BadJournal,
    /// The journal on the tape does not rebuild the final balances.
    BalancesMismatch,
    /// An ingress-origin input (a session open or close, a speed change,
    /// an order of a session) in a run whose manifest says no external
    /// participants (gateway.md I16; CORE 10.3 step 3).
    UnexpectedIngress {
        /// The input.
        seq: u64,
    },
    /// The risk record pins another margin-rs release than this build's
    /// core set (CORE 10.2; ADR 0008): the margin rule would not compute
    /// the same figures.
    MarginRsPin {
        /// The recorded `version checksum`.
        recorded: String,
        /// This build's.
        running: String,
    },
    /// The run group's `run_id` is not the `RunId` of the manifest
    /// (CORE 7.1; registry.md 2.1): UUIDv5 of the scenario hash and the
    /// seed.
    RunIdMismatch {
        /// The recorded `run_id`.
        recorded: String,
        /// The `RunId` the manifest gives.
        expected: String,
    },
    /// Re-simulation gave another input hash (CORE 10.3).
    InputHashMismatch,
}

impl From<TapeError> for RunFileError {
    fn from(e: TapeError) -> Self {
        Self::Tape(e)
    }
}

/// What a replay from files left.
pub struct ReplayedRun {
    /// The configuration read from the manifest.
    pub config: Rm2Config,
    /// The output lines, with the sealed hash already checked.
    pub outputs: Lines,
    /// The venue after the last input.
    pub venue: Venue,
    /// The inputs read.
    pub recorded: Vec<Recorded>,
    /// The sealed output hash.
    pub output_hash: [u8; 32],
    /// The journal read from the tape.
    pub journal: Vec<JournalEntry>,
    /// Whether the replay can certify: non-conforming only under
    /// `--allow-core-drift` with another core fingerprint (CORE 10.3 step 1).
    pub conformance: Conformance,
    /// The refused actions of a lockstep run, as the manifest records
    /// them (ADR 0016 section 15); empty for any other run.
    pub refusals: Vec<(AgentId, SimTime)>,
}

/// The space-separated fields of each `;`-terminated record.
fn records(text: &'static str) -> impl Iterator<Item = std::str::SplitWhitespace<'static>> {
    text.split_terminator(';').map(str::split_whitespace)
}

/// The fingerprint input of this build (CORE 10.2), from what `build.rs`
/// recorded. A core crate with uncommitted changes has `+dirty` after its
/// tree, so two different dirty states of a crate are not told apart: such a
/// build also records `build.dirty`, which covers `crates/`, `Cargo.toml` and
/// `Cargo.lock`. Outside git the values are declared (`build.rs`).
#[must_use]
pub fn fingerprint_input() -> FingerprintInput {
    FingerprintInput {
        tape_format: Format::CURRENT.tape_format,
        xenc: Format::CURRENT.xenc,
        source_trees: SortedVec::new(
            records(env!("XYNTHEX_SOURCE_TREES"))
                .map(|mut f| {
                    let name = f.next().unwrap_or_default().to_owned();
                    (name, f.next().unwrap_or_default().to_owned())
                })
                .collect(),
        )
        .expect("sorted by build.rs"),
        core_set: SortedVec::new(
            records(env!("XYNTHEX_CORE_SET"))
                .map(|mut f| CrateRef {
                    name: f.next().unwrap_or_default().to_owned(),
                    version: f.next().unwrap_or_default().to_owned(),
                    checksum: f.next().unwrap_or_default().to_owned(),
                })
                .collect(),
        )
        .expect("sorted by build.rs"),
        rustc: env!("XYNTHEX_RUSTC").to_owned(),
        profile: env!("XYNTHEX_PROFILE").to_owned(),
        opt_level: env!("XYNTHEX_OPT_LEVEL").to_owned(),
        features: SortedVec::new(Vec::new()).expect("empty"),
        config_schema: CONFIG_SCHEMA,
    }
}

/// The config schema version this build writes (CORE 10.2): the version of
/// each configuration block, and the config schema version of the core
/// fingerprint. [`config_of`] reads every version from
/// [`MIN_CONFIG_SCHEMA`] up to this one, each with its own layout.
///
/// Version 2 is the R-M2 blocks: the M2 per-position margin rule and no
/// liquidation. Version 3 adds the lifecycle fields (XM3-06): an optional
/// grid record after the version 2 initial config, absent for `declared`;
/// a version 2 manifest reads as `declared`. Version 4 (XM3-08) appends
/// the reference record (`option_mark_interval` and `index.source`); a
/// version 2 or 3 manifest reads with their X-M2 values (1 s,
/// `fundamental`). Version 5 (XM3-13) appends the risk record: `margin.rule`
/// with the margin-rs version and checksum it is computed by, `pm.*`,
/// `liq.*`, `insurance.endowment_usdc` and `adl.max_shift`; a version 2 to
/// 4 manifest reads as the M2 per-position rule with no liquidation and no
/// fund (CORE 10.2). Version 6 (XM3-20a) appends the volatility record
/// (`option_mark.vol_source` and `book_vol.*`) to the initial config and
/// the relation arbitrageur's record to the agents block; a version 2 to
/// 5 manifest reads as `fundamental` with no relation arbitrageur. Version
/// 7 (XM4-07b) appends the declared external accounts to the initial
/// config (gateway.md 7.1); a version 2 to 6 manifest reads with none.
/// Version 8 ([`CONFIG_SCHEMA_FEEDS`], XM4-09e) appends the declared external
/// feeds and is written only for a run that declares one; a version 2 to 7
/// manifest reads with none.
/// Version 9 ([`CONFIG_SCHEMA_LOCKSTEP`], XM5-14) records the controlled
/// agent of the lockstep variant and is written only for such a run.
/// Version 10 ([`CONFIG_SCHEMA_LOCKSTEP_EXT`], XM5-14b) adds a second
/// controlled agent and the rate limit, and is written only for a lockstep
/// run that declares one of them.
/// Version 11 (`liq.order = cash-first`, ADR 0014 section 4.1) does not
/// exist yet: XM6-19 refuses `cash-first` at validation, and the version,
/// with margin-rs taken from the release that offers the ordering, comes
/// with the follow up. A version 11 manifest is refused as unknown.
/// Version 12 ([`CONFIG_SCHEMA_RM2_FEEDBACK`], XM6-23) is a fundamental block
/// version only: the block of a feedback run, over a base of 7 to 10 that
/// the other two blocks keep.
/// Version 1 was debug text and is refused.
pub const CONFIG_SCHEMA: u16 = 7;

/// The oldest config schema version [`config_of`] reads.
pub const MIN_CONFIG_SCHEMA: u16 = 2;

/// Schema id of the R-M2 initial config block.
const SCHEMA_INITIAL: u16 = 1;
/// Schema id of the R-M2 agents block.
const SCHEMA_AGENTS: u16 = 2;
/// Schema id of the R-M2 fundamental block.
const SCHEMA_FUNDAMENTAL: u16 = 3;

/// Implements `Encode` and `Decode` for a struct, field by field in
/// declaration order.
macro_rules! record {
    ($t:ident { $($f:ident: $ft:ty),* $(,)? }) => {
        impl Encode for $t {
            fn encode(&self, out: &mut Vec<u8>) -> Result<(), XencError> {
                $(self.$f.encode(out)?;)*
                Ok(())
            }
        }
        impl Decode for $t {
            const MIN_SIZE: usize = 0 $(+ <$ft as Decode>::MIN_SIZE)*;
            fn decode(d: &mut Decoder<'_>) -> Result<Self, XencError> {
                Ok(Self { $($f: <$ft>::decode(d)?,)* })
            }
        }
    };
}

/// The initial config block: what the venue of R-M2 is built from, with the
/// run's seed and stop of the manifest's run group.
struct InitialConfig {
    /// Expiry of the chain and the future, after the start.
    expiry: SimDuration,
    /// TWAP window.
    window: SimDuration,
    /// Funding interval.
    funding: SimDuration,
    /// Strikes of the chain.
    strikes: Vec<u64>,
    /// The instrument set: every spec with its seed mark, in id order, as
    /// in a listing body.
    instruments: Vec<u8>,
    /// What the scenario fixes ([`constants_bytes`]): fees, margin rates,
    /// reference and funding parameters, endowments and latency models.
    constants: Vec<u8>,
}
record!(InitialConfig {
    expiry: SimDuration,
    window: SimDuration,
    funding: SimDuration,
    strikes: Vec<u64>,
    instruments: Vec<u8>,
    constants: Vec<u8>,
});

/// The `grid` fields of `lifecycle.listing` (CORE 10.2 "Lifecycle
/// parameters"), at config schema version 3.
struct GridRecord {
    day: SimDuration,
    anchor_instant: SimTime,
    anchor_day: u64,
    expiry_time_of_day: SimDuration,
    min_listing_lead: SimDuration,
    second_weekly: bool,
    s0: Decimal,
    count: u32,
    spacing_bps: Vec<u32>,
    spacing_days: Vec<u64>,
    /// `None` is `off`.
    refresh_interval: Option<SimDuration>,
}
record!(GridRecord {
    day: SimDuration,
    anchor_instant: SimTime,
    anchor_day: u64,
    expiry_time_of_day: SimDuration,
    min_listing_lead: SimDuration,
    second_weekly: bool,
    s0: Decimal,
    count: u32,
    spacing_bps: Vec<u32>,
    spacing_days: Vec<u64>,
    refresh_interval: Option<SimDuration>,
});

/// The initial config block at version 3: version 2's, then the grid
/// record, `None` for `declared`.
struct InitialConfigV3 {
    v2: InitialConfig,
    grid: Option<GridRecord>,
}
record!(InitialConfigV3 {
    v2: InitialConfig,
    grid: Option<GridRecord>,
});

/// The reference run parameters of config schema version 4.
struct ReferenceRecord {
    option_mark_interval: SimDuration,
    /// 0 `fundamental`; 1 `spot_book`, with its fields.
    source: u8,
    spot: InstrumentId,
    max_spread_bps: Decimal,
    max_move_bps: Option<Decimal>,
}
record!(ReferenceRecord {
    option_mark_interval: SimDuration,
    source: u8,
    spot: InstrumentId,
    max_spread_bps: Decimal,
    max_move_bps: Option<Decimal>,
});

/// The initial config block at version 4: version 3's, then the reference
/// record.
struct InitialConfigV4 {
    v3: InitialConfigV3,
    reference: ReferenceRecord,
}
record!(InitialConfigV4 {
    v3: InitialConfigV3,
    reference: ReferenceRecord,
});

/// `pm.*` (ADR 0014 section 6), at config schema version 5.
struct PmRecord {
    im_price_moves: Vec<Decimal>,
    mm_price_moves: Vec<Decimal>,
    vol_moves: Vec<Decimal>,
    short_option_floor_im: Decimal,
    short_option_floor_mm: Decimal,
    linear_spread_floor_im: Decimal,
    linear_spread_floor_mm: Decimal,
}
record!(PmRecord {
    im_price_moves: Vec<Decimal>,
    mm_price_moves: Vec<Decimal>,
    vol_moves: Vec<Decimal>,
    short_option_floor_im: Decimal,
    short_option_floor_mm: Decimal,
    linear_spread_floor_im: Decimal,
    linear_spread_floor_mm: Decimal,
});

/// `liq.*` (ADR 0014 sections 3 and 4).
struct LiqRecord {
    max_slippage: Decimal,
    max_levels: u32,
    /// 0 `Maintenance`, 1 `Initial`, 2 `Flat`.
    target: u8,
}
record!(LiqRecord {
    max_slippage: Decimal,
    max_levels: u32,
    target: u8,
});

/// `insurance.endowment_usdc` (quanta) and `adl.max_shift`.
struct FundRecord {
    endowment: i128,
    max_shift: Decimal,
}
record!(FundRecord {
    endowment: i128,
    max_shift: Decimal,
});

/// The risk record of config schema version 5: `margin.rule` (id and
/// version), the margin-rs release it is computed by (CORE 10.2; ADR 0008),
/// its `pm.*` under the scenario rule, and the optional `liq.*` and fund.
struct RiskRecord {
    /// The Xynthex rule id (`xynthex-m2/1`, `xynthex-m2/2`, `xynthex-m2/3`, `xynthex-m2/4`, or
    /// `xynthex-scenario-pm/1`).
    rule: String,
    /// The margin-rs version of the core set.
    margin_rs_version: String,
    /// Its `Cargo.lock` checksum.
    margin_rs_checksum: String,
    pm: Option<PmRecord>,
    liq: Option<LiqRecord>,
    fund: Option<FundRecord>,
}
record!(RiskRecord {
    rule: String,
    margin_rs_version: String,
    margin_rs_checksum: String,
    pm: Option<PmRecord>,
    liq: Option<LiqRecord>,
    fund: Option<FundRecord>,
});

/// The initial config block at version 5: version 4's, then the risk
/// record.
struct InitialConfigV5 {
    v4: InitialConfigV4,
    risk: RiskRecord,
}
record!(InitialConfigV5 {
    v4: InitialConfigV4,
    risk: RiskRecord,
});

/// `book_vol.*` (ECON 6.6), at config schema version 6.
struct BookVolRecord {
    min_qty: Lots,
    max_spread_rel: Decimal,
    min_time_value: Decimal,
    half_life: SimDuration,
    max_age: SimDuration,
    min_strikes: u32,
    arb_tol: Decimal,
    sigma_max: Decimal,
    tol_v: Decimal,
    n_max: u32,
    iv_dp: u32,
    iv_price_dp: u32,
}
record!(BookVolRecord {
    min_qty: Lots,
    max_spread_rel: Decimal,
    min_time_value: Decimal,
    half_life: SimDuration,
    max_age: SimDuration,
    min_strikes: u32,
    arb_tol: Decimal,
    sigma_max: Decimal,
    tol_v: Decimal,
    n_max: u32,
    iv_dp: u32,
    iv_price_dp: u32,
});

/// The initial config block at version 6: version 5's, then
/// `option_mark.vol_source`, `None` for `fundamental` and the `book_vol.*`
/// fields for `book`.
/// One declared external account in the initial config (version 7).
pub(crate) struct ExternalRecord {
    account: AccountId,
    cash: CashQ,
    base: BaseQ,
    inbound_latency_ns: u64,
    max_sessions: u32,
    cancel_on_disconnect: bool,
    feed: u32,
}
record!(ExternalRecord {
    account: AccountId,
    cash: CashQ,
    base: BaseQ,
    inbound_latency_ns: u64,
    max_sessions: u32,
    cancel_on_disconnect: bool,
    feed: u32,
});

/// The initial config at version 7: version 6's, then the external
/// accounts, ascending by id.
struct InitialConfigV7 {
    v6: InitialConfigV6,
    external: Vec<ExternalRecord>,
}
record!(InitialConfigV7 {
    v6: InitialConfigV6,
    external: Vec<ExternalRecord>,
});

/// The R-M2 initial config at schema 8 (XM4-09e): version 7's, then the
/// declared external feeds, as R-FULL's version 5.
struct InitialConfigV8 {
    v7: InitialConfigV7,
    external_feeds: Vec<ExternalFeedRecord>,
}
record!(InitialConfigV8 {
    v7: InitialConfigV7,
    external_feeds: Vec<ExternalFeedRecord>,
});

/// The R-M2 config schema of a run that declares external feeds (XM4-09e).
/// It is written only for such a run, so every other
/// manifest, and [`CONFIG_SCHEMA`] in the core fingerprint, is unchanged.
pub const CONFIG_SCHEMA_FEEDS: u16 = 8;

/// The R-M2 config schema of a lockstep run (XM5-14;
/// `docs/design/lockstep.md` 8, 11): version 7's initial config and
/// fundamental blocks, and the agents block of version 6 followed by the
/// controlled agent's record, whose decision step thus enters the scenario
/// hash and the `RunId`. It is written only for such a run, so every other
/// manifest, and [`CONFIG_SCHEMA`] in the core fingerprint, is unchanged.
pub const CONFIG_SCHEMA_LOCKSTEP: u16 = 9;

/// The R-M2 config schema of a lockstep run with a second controlled agent
/// or a rate limit (XM5-14b; ADR 0016 section 9 tests 4 and 7): version 9's
/// blocks, the agents block followed by the second agent's record and the
/// rate limit. It is written only for such a run, so every version 9
/// manifest is unchanged.
pub const CONFIG_SCHEMA_LOCKSTEP_EXT: u16 = 10;

/// The R-M2 fundamental block version of a run with feedback on (XM6-23;
/// ADR 0017 section 2): the fundamental block with mode 1
/// (`linear-impact`) followed by the feedback record, whose `base` is the
/// version of the initial config and agents blocks, which keep their
/// layout and version. It composes with every R-M2 base, the lockstep
/// versions included, and is written only for a feedback run, so every
/// exogenous manifest is unchanged; every other version reads as
/// `exogenous`. The bases are those the writer produces, 7 to 10; any other
/// is refused. Version 11 stays reserved for `liq.order = cash-first`
/// (ADR 0014 section 4.1).
pub const CONFIG_SCHEMA_RM2_FEEDBACK: u16 = 12;

/// True for the config schema versions of a lockstep run.
const fn is_lockstep(version: u16) -> bool {
    version == CONFIG_SCHEMA_LOCKSTEP || version == CONFIG_SCHEMA_LOCKSTEP_EXT
}

/// The lockstep version of `c`: 10 with a second agent or a rate limit.
const fn lockstep_version(c: &crate::rm2::ControlledConfig) -> u16 {
    if c.second || c.rate_limit.is_some() {
        CONFIG_SCHEMA_LOCKSTEP_EXT
    } else {
        CONFIG_SCHEMA_LOCKSTEP
    }
}

/// The controlled agent's record (lockstep.md 8): agent 2 on account `ARB`,
/// its descriptor and its decision schedule.
struct ControlledRecord {
    id: AgentId,
    account: AccountId,
    kind: String,
    crate_name: String,
    version: String,
    tier: Tier,
    think: SimDuration,
    /// The decision timer's period: the agent's parameters.
    step: SimDuration,
}
record!(ControlledRecord {
    id: AgentId,
    account: AccountId,
    kind: String,
    crate_name: String,
    version: String,
    tier: Tier,
    think: SimDuration,
    step: SimDuration,
});

/// The agents block at version 9: version 6's, then the controlled agent.
struct AgentsConfigV9 {
    v6: AgentsConfigV6,
    controlled: ControlledRecord,
}
record!(AgentsConfigV9 {
    v6: AgentsConfigV6,
    controlled: ControlledRecord,
});

/// The rate limit's record (XM5-14b).
struct RateRecord {
    window: SimDuration,
    max_orders: u32,
}
record!(RateRecord {
    window: SimDuration,
    max_orders: u32,
});

/// The agents block at version 10: version 9's, then the second controlled
/// agent, if any, and the rate limit, if any.
struct AgentsConfigV10 {
    v9: AgentsConfigV9,
    second: Option<ControlledRecord>,
    rate_limit: Option<RateRecord>,
}
record!(AgentsConfigV10 {
    v9: AgentsConfigV9,
    second: Option<ControlledRecord>,
    rate_limit: Option<RateRecord>,
});

fn controlled_record(c: &crate::rm2::ControlledConfig) -> ControlledRecord {
    controlled_record_of(c, ARB)
}

fn controlled_record_of(c: &crate::rm2::ControlledConfig, account: AccountId) -> ControlledRecord {
    ControlledRecord {
        id: AgentId(account.get()),
        account,
        kind: c.kind.clone(),
        crate_name: c.crate_name.clone(),
        version: c.version.clone(),
        tier: Tier::External,
        think: c.think,
        step: c.step,
    }
}

pub(crate) fn external_records(external: &[ExternalAccount]) -> Vec<ExternalRecord> {
    external
        .iter()
        .map(|e| ExternalRecord {
            account: e.account,
            cash: e.cash,
            base: e.base,
            inbound_latency_ns: e.inbound_latency_ns,
            max_sessions: e.max_sessions,
            cancel_on_disconnect: e.cancel_on_disconnect,
            feed: e.feed.0,
        })
        .collect()
}

pub(crate) fn external_accounts(records: Vec<ExternalRecord>) -> Vec<ExternalAccount> {
    records
        .into_iter()
        .map(|r| ExternalAccount {
            account: r.account,
            cash: r.cash,
            base: r.base,
            inbound_latency_ns: r.inbound_latency_ns,
            max_sessions: r.max_sessions,
            cancel_on_disconnect: r.cancel_on_disconnect,
            feed: FeedId(r.feed),
        })
        .collect()
}

struct InitialConfigV6 {
    v5: InitialConfigV5,
    book_vol: Option<BookVolRecord>,
}
record!(InitialConfigV6 {
    v5: InitialConfigV5,
    book_vol: Option<BookVolRecord>,
});

fn book_vol_record(source: VolSource) -> Option<BookVolRecord> {
    match source {
        VolSource::Fundamental => None,
        VolSource::Book(p) => Some(BookVolRecord {
            min_qty: p.min_qty,
            max_spread_rel: p.max_spread_rel,
            min_time_value: p.min_time_value,
            half_life: p.half_life,
            max_age: p.max_age,
            min_strikes: p.min_strikes,
            arb_tol: p.arb_tol,
            sigma_max: p.sigma_max,
            tol_v: p.tol_v,
            n_max: p.n_max,
            iv_dp: p.iv_dp,
            iv_price_dp: p.iv_price_dp,
        }),
    }
}

fn vol_source(r: Option<BookVolRecord>) -> VolSource {
    r.map_or(VolSource::Fundamental, |r| {
        VolSource::Book(BookVolParams {
            min_qty: r.min_qty,
            max_spread_rel: r.max_spread_rel,
            min_time_value: r.min_time_value,
            half_life: r.half_life,
            max_age: r.max_age,
            min_strikes: r.min_strikes,
            arb_tol: r.arb_tol,
            sigma_max: r.sigma_max,
            tol_v: r.tol_v,
            n_max: r.n_max,
            iv_dp: r.iv_dp,
            iv_price_dp: r.iv_price_dp,
        })
    })
}

/// The relation arbitrageur's parameters (XM3-17), at config schema
/// version 6, in the agents block.
struct RelArbRecord {
    tau: Decimal,
    package: Decimal,
    deadline: SimDuration,
    option_cap: Decimal,
    funding_interval: SimDuration,
    basis_intervals: u32,
    unwind_retries: u32,
    scan_interval: SimDuration,
    /// Spot, perpetual, future and option ticks.
    slippage: Vec<u32>,
    /// The relations, by tag: 0 cash and carry, 1 perp basis, 2 calendar,
    /// 3 synthetic, 4 box; ascending.
    relations: Vec<u8>,
}
record!(RelArbRecord {
    tau: Decimal,
    package: Decimal,
    deadline: SimDuration,
    option_cap: Decimal,
    funding_interval: SimDuration,
    basis_intervals: u32,
    unwind_retries: u32,
    scan_interval: SimDuration,
    slippage: Vec<u32>,
    relations: Vec<u8>,
});

/// The agents block at version 6: version 5's, then the relation
/// arbitrageur's record, `None` when it is off.
struct AgentsConfigV6 {
    v5: AgentsConfig,
    relation_arb: Option<RelArbRecord>,
}
record!(AgentsConfigV6 {
    v5: AgentsConfig,
    relation_arb: Option<RelArbRecord>,
});

const fn relation_tag(r: Relation) -> u8 {
    match r {
        Relation::CashAndCarry => 0,
        Relation::PerpBasis => 1,
        Relation::Calendar => 2,
        Relation::Synthetic => 3,
        Relation::Box => 4,
    }
}

fn rel_arb_record(p: &RelArbParams) -> RelArbRecord {
    RelArbRecord {
        tau: p.tau,
        package: p.package,
        deadline: p.deadline,
        option_cap: p.option_cap,
        funding_interval: p.funding_interval,
        basis_intervals: p.basis_intervals,
        unwind_retries: p.unwind_retries,
        scan_interval: p.scan_interval,
        slippage: vec![
            p.slippage.spot,
            p.slippage.perpetual,
            p.slippage.future,
            p.slippage.option,
        ],
        relations: p.relations.iter().map(|r| relation_tag(*r)).collect(),
    }
}

fn rel_arb_params(r: RelArbRecord) -> Result<RelArbParams, RunFileError> {
    let invalid = |field| RunFileError::InvalidConfig { field };
    let [spot, perpetual, future, option] = r.slippage[..] else {
        return Err(invalid("relation_arb.slippage"));
    };
    let mut relations = std::collections::BTreeSet::new();
    for tag in r.relations {
        relations.insert(match tag {
            0 => Relation::CashAndCarry,
            1 => Relation::PerpBasis,
            2 => Relation::Calendar,
            3 => Relation::Synthetic,
            4 => Relation::Box,
            _ => return Err(invalid("relation_arb.relations")),
        });
    }
    Ok(RelArbParams {
        tau: r.tau,
        package: r.package,
        deadline: r.deadline,
        option_cap: r.option_cap,
        funding_interval: r.funding_interval,
        basis_intervals: r.basis_intervals,
        unwind_retries: r.unwind_retries,
        scan_interval: r.scan_interval,
        slippage: Slippage {
            spot,
            perpetual,
            future,
            option,
        },
        relations,
    })
}

/// The margin-rs `(version, checksum)` of this build's core set.
fn margin_rs_pin() -> (String, String) {
    fingerprint_input()
        .core_set
        .as_slice()
        .iter()
        .find(|c| c.name == "margin-rs")
        .map(|c| (c.version.clone(), c.checksum.clone()))
        .expect("margin-rs is in the core set (build.rs)")
}

fn risk_record(cfg: &Rm2Config) -> RiskRecord {
    let (margin_rs_version, margin_rs_checksum) = margin_rs_pin();
    RiskRecord {
        rule: cfg.margin_rule.id().to_owned(),
        margin_rs_version,
        margin_rs_checksum,
        pm: cfg.margin_rule.pm().map(|p| PmRecord {
            im_price_moves: p.im_price_moves.clone(),
            mm_price_moves: p.mm_price_moves.clone(),
            vol_moves: p.vol_moves.clone(),
            short_option_floor_im: p.short_option_floor_im,
            short_option_floor_mm: p.short_option_floor_mm,
            linear_spread_floor_im: p.linear_spread_floor_im,
            linear_spread_floor_mm: p.linear_spread_floor_mm,
        }),
        liq: cfg.liquidation.map(|l| LiqRecord {
            max_slippage: l.max_slippage,
            max_levels: l.max_levels,
            target: match l.target {
                Target::Maintenance => 0,
                Target::Initial => 1,
                Target::Flat => 2,
                Target::MaintenanceBuffer => 3,
            },
        }),
        fund: cfg.fund.map(|f| FundRecord {
            endowment: f.endowment,
            max_shift: f.max_shift,
        }),
    }
}

/// The risk fields a risk record decodes to.
type Risk = (MarginRule, Option<LiquidationParams>, Option<FundParams>);

fn risk_of(r: RiskRecord) -> Result<Risk, RunFileError> {
    let invalid = |field| RunFileError::InvalidConfig { field };
    let (version, checksum) = margin_rs_pin();
    if (r.margin_rs_version.as_str(), r.margin_rs_checksum.as_str())
        != (version.as_str(), checksum.as_str())
    {
        return Err(RunFileError::MarginRsPin {
            recorded: format!("{} {}", r.margin_rs_version, r.margin_rs_checksum),
            running: format!("{version} {checksum}"),
        });
    }
    let rule = match (r.rule.as_str(), r.pm) {
        (M2_RULE_ID, None) => MarginRule::M2,
        (M2_V2_RULE_ID, None) => MarginRule::M2V2,
        (M2_V3_RULE_ID, None) => MarginRule::M2V3,
        (M2_V4_RULE_ID, None) => MarginRule::M2V4,
        (SCENARIO_PM_RULE_ID, Some(p)) => MarginRule::ScenarioPm(PmParams {
            im_price_moves: p.im_price_moves,
            mm_price_moves: p.mm_price_moves,
            vol_moves: p.vol_moves,
            short_option_floor_im: p.short_option_floor_im,
            short_option_floor_mm: p.short_option_floor_mm,
            linear_spread_floor_im: p.linear_spread_floor_im,
            linear_spread_floor_mm: p.linear_spread_floor_mm,
        }),
        _ => return Err(invalid("margin.rule")),
    };
    let liq = r
        .liq
        .map(|l| {
            Ok(LiquidationParams {
                max_slippage: l.max_slippage,
                // Recorded around the fundamental block, not here.
                option_max_slippage: None,
                max_levels: l.max_levels,
                target: match l.target {
                    0 => Target::Maintenance,
                    1 => Target::Initial,
                    2 => Target::Flat,
                    3 => Target::MaintenanceBuffer,
                    _ => return Err(invalid("liq.target")),
                },
                order: Order::LargestMm,
                bankrupt_wait: None,
            })
        })
        .transpose()?;
    let fund = r.fund.map(|f| FundParams {
        endowment: f.endowment,
        max_shift: f.max_shift,
    });
    Ok((rule, liq, fund))
}

fn reference_record(cfg: &Rm2Config) -> ReferenceRecord {
    let (source, spot, max_spread_bps, max_move_bps) = match cfg.index_source {
        IndexSource::Fundamental => (0, InstrumentId(0), Decimal::ZERO, None),
        IndexSource::SpotBook {
            spot,
            max_spread_bps,
            max_move_bps,
        } => (1, spot, max_spread_bps, max_move_bps),
    };
    ReferenceRecord {
        option_mark_interval: cfg.option_mark_interval,
        source,
        spot,
        max_spread_bps,
        max_move_bps,
    }
}

fn index_source(r: &ReferenceRecord) -> Result<IndexSource, RunFileError> {
    match r.source {
        0 => Ok(IndexSource::Fundamental),
        1 => Ok(IndexSource::SpotBook {
            spot: r.spot,
            max_spread_bps: r.max_spread_bps,
            max_move_bps: r.max_move_bps,
        }),
        _ => Err(RunFileError::InvalidConfig {
            field: "index.source",
        }),
    }
}

fn grid_record(g: &GridConfig) -> Result<GridRecord, XencError> {
    let bad = |what| XencError::Invalid { what };
    Ok(GridRecord {
        day: g.calendar.day,
        anchor_instant: g.calendar.anchor_instant,
        anchor_day: u64::try_from(g.calendar.anchor_day).map_err(|_| bad("anchor day"))?,
        expiry_time_of_day: g.calendar.expiry_time_of_day,
        min_listing_lead: g.calendar.min_listing_lead,
        second_weekly: g.second_weekly,
        s0: g.strikes.s0,
        count: g.strikes.count,
        spacing_bps: g.strikes.spacing_bps.clone(),
        spacing_days: g
            .strikes
            .spacing_days
            .iter()
            .map(|d| u64::try_from(*d).map_err(|_| bad("spacing days")))
            .collect::<Result<_, _>>()?,
        refresh_interval: g.strikes.refresh_interval,
    })
}

fn grid_config(r: GridRecord) -> Result<GridConfig, RunFileError> {
    let bad = |field| RunFileError::InvalidConfig { field };
    Ok(GridConfig {
        calendar: Calendar {
            day: r.day,
            anchor_instant: r.anchor_instant,
            anchor_day: i64::try_from(r.anchor_day).map_err(|_| bad("calendar"))?,
            expiry_time_of_day: r.expiry_time_of_day,
            min_listing_lead: r.min_listing_lead,
        },
        second_weekly: r.second_weekly,
        strikes: StrikeParams {
            s0: r.s0,
            count: r.count,
            spacing_bps: r.spacing_bps,
            spacing_days: r
                .spacing_days
                .into_iter()
                .map(|d| i64::try_from(d).map_err(|_| bad("strikes")))
                .collect::<Result<_, _>>()?,
            refresh_interval: r.refresh_interval,
        },
    })
}

/// One agent of the agents block.
struct AgentRecord {
    id: AgentId,
    account: AccountId,
    kind: String,
    crate_name: String,
    version: String,
    tier: Tier,
    think: SimDuration,
    direct_view: bool,
}
record!(AgentRecord {
    id: AgentId,
    account: AccountId,
    kind: String,
    crate_name: String,
    version: String,
    tier: Tier,
    think: SimDuration,
    direct_view: bool,
});

/// The agents block: the scenario's agent parameters and one record per
/// agent, in agent id order. The arbitrageur is on when it has a record.
struct AgentsConfig {
    /// The arbitrageur's `tau`.
    tau: Decimal,
    /// The noise trader's period; 0 is off.
    noise_every: u64,
    agents: Vec<AgentRecord>,
}
record!(AgentsConfig {
    tau: Decimal,
    noise_every: u64,
    agents: Vec<AgentRecord>,
});

/// The process tag of a GBM with jumps.
const PROCESS_GBM_JUMP: u16 = 0;
/// The mode tag of an exogenous fundamental (ADR 0006).
const MODE_EXOGENOUS: u16 = 0;
/// The mode tag of the `linear-impact` feedback (ADR 0017 section 2).
const MODE_LINEAR_IMPACT: u16 = 1;

/// The fundamental block. Its stream key is the run seed with `stream`.
struct FundamentalConfig {
    process: u16,
    s0: Decimal,
    mu: Decimal,
    sigma: Decimal,
    jump_rate: Decimal,
    jump_mean: Decimal,
    jump_std: Decimal,
    start: SimTime,
    step: SimDuration,
    stream: u32,
    mode: u16,
    tier: Tier,
}
record!(FundamentalConfig {
    process: u16,
    s0: Decimal,
    mu: Decimal,
    sigma: Decimal,
    jump_rate: Decimal,
    jump_mean: Decimal,
    jump_std: Decimal,
    start: SimTime,
    step: SimDuration,
    stream: u32,
    mode: u16,
    tier: Tier,
});

/// The feedback record of a `linear-impact` run (ADR 0017 section 2),
/// appended to the fundamental block of R-FULL config schema
/// [`RFULL_CONFIG_SCHEMA_FEEDBACK`]: `base` is the version the run would
/// write without feedback, and the initial config and agents blocks carry
/// it.
struct FeedbackRecord {
    base: u16,
    lambda: Decimal,
    instruments: u8,
    cap: Decimal,
}
record!(FeedbackRecord {
    base: u16,
    lambda: Decimal,
    instruments: u8,
    cap: Decimal,
});

/// The market profile of a run (XM8-26), [`crate::rfull::MarketProfile`]
/// field by field.
struct MarketRecord {
    linear_size_spot: u64,
    linear_size_future: u64,
    linear_size_perpetual: u64,
    linear_half_spread: Decimal,
    linear_levels: u32,
    linear_step: u64,
    options_half_spread: Decimal,
    sigma_base: Decimal,
    a: Decimal,
    c: Decimal,
    f_min: Decimal,
    f_max: Decimal,
    tau_ref: SimDuration,
    beta: Decimal,
    noise_spot: u32,
    noise_future: u32,
    noise_perpetual: u32,
}
record!(MarketRecord {
    linear_size_spot: u64,
    linear_size_future: u64,
    linear_size_perpetual: u64,
    linear_half_spread: Decimal,
    linear_levels: u32,
    linear_step: u64,
    options_half_spread: Decimal,
    sigma_base: Decimal,
    a: Decimal,
    c: Decimal,
    f_min: Decimal,
    f_max: Decimal,
    tau_ref: SimDuration,
    beta: Decimal,
    noise_spot: u32,
    noise_future: u32,
    noise_perpetual: u32,
});

impl MarketRecord {
    fn of(m: &crate::rfull::MarketProfile) -> Self {
        let VolSurface {
            sigma_base,
            a,
            c,
            f_min,
            f_max,
            tau_ref,
            beta,
        } = m.vol;
        // Normalised, so equal values at different scales record the same
        // bytes and scenario hash.
        Self {
            linear_size_spot: m.linear_size.spot.0,
            linear_size_future: m.linear_size.future.0,
            linear_size_perpetual: m.linear_size.perpetual.0,
            linear_half_spread: m.linear_half_spread.normalize(),
            linear_levels: m.linear_ladder.levels,
            linear_step: m.linear_ladder.step,
            options_half_spread: m.options_half_spread.normalize(),
            sigma_base: sigma_base.normalize(),
            a: a.normalize(),
            c: c.normalize(),
            f_min: f_min.normalize(),
            f_max: f_max.normalize(),
            tau_ref,
            beta: beta.normalize(),
            noise_spot: m.noise_weights.spot,
            noise_future: m.noise_weights.future,
            noise_perpetual: m.noise_weights.perpetual,
        }
    }

    fn profile(&self) -> crate::rfull::MarketProfile {
        crate::rfull::MarketProfile {
            linear_size: crate::rfull::LinearSizes {
                spot: Lots(self.linear_size_spot),
                future: Lots(self.linear_size_future),
                perpetual: Lots(self.linear_size_perpetual),
            },
            linear_half_spread: self.linear_half_spread,
            linear_makers: crate::rfull::LinearMakers::NONE,
            linear_refill: SimDuration(0),
            linear_ladder: xynthex_agents::market_maker::Ladder {
                levels: self.linear_levels,
                step: self.linear_step,
            },
            options_half_spread: self.options_half_spread,
            vol: VolSurface {
                sigma_base: self.sigma_base,
                a: self.a,
                c: self.c,
                f_min: self.f_min,
                f_max: self.f_max,
                tau_ref: self.tau_ref,
                beta: self.beta,
            },
            noise_weights: crate::rfull::NoiseWeights {
                spot: self.noise_spot,
                future: self.noise_future,
                perpetual: self.noise_perpetual,
            },
        }
    }
}

/// The fundamental block of a run with a market profile, version
/// [`RFULL_CONFIG_SCHEMA_MARKET`].
struct FundamentalConfigMarket {
    v1: FundamentalConfig,
    base: u16,
    feedback: Option<FeedbackRecord>,
    market: MarketRecord,
}
record!(FundamentalConfigMarket {
    v1: FundamentalConfig,
    base: u16,
    feedback: Option<FeedbackRecord>,
    market: MarketRecord,
});

/// One extra linear maker of a market profile,
/// [`crate::rfull::MakerLayout`] field by field.
struct MakerRecord {
    levels: u32,
    step: u64,
    size: u64,
    size_step: u64,
    half_spread: Decimal,
    skew: Decimal,
    limit: u64,
    requote_move: Decimal,
    refill: SimDuration,
}
record!(MakerRecord {
    levels: u32,
    step: u64,
    size: u64,
    size_step: u64,
    half_spread: Decimal,
    skew: Decimal,
    limit: u64,
    requote_move: Decimal,
    refill: SimDuration,
});

/// The roster of linear makers of a market profile: the base makers'
/// refill delay and the extra makers of each book kind
/// ([`crate::rfull::LinearMakers`]).
struct MakersRecord {
    refill: SimDuration,
    spot: Vec<MakerRecord>,
    future: Vec<MakerRecord>,
    perpetual: Vec<MakerRecord>,
}
record!(MakersRecord {
    refill: SimDuration,
    spot: Vec<MakerRecord>,
    future: Vec<MakerRecord>,
    perpetual: Vec<MakerRecord>,
});

impl MakersRecord {
    fn of(m: &crate::rfull::MarketProfile) -> Self {
        // Normalised, as the profile's own decimals.
        let set = |makers: &[crate::rfull::MakerLayout]| {
            makers
                .iter()
                .map(|l| MakerRecord {
                    levels: l.levels,
                    step: l.step,
                    size: l.size.0,
                    size_step: l.size_step,
                    half_spread: l.half_spread.normalize(),
                    skew: l.skew.normalize(),
                    limit: l.limit,
                    requote_move: l.requote_move.normalize(),
                    refill: l.refill,
                })
                .collect()
        };
        let r = &m.linear_makers;
        Self {
            refill: m.linear_refill,
            spot: set(r.spot.as_slice()),
            future: set(r.future.as_slice()),
            perpetual: set(r.perpetual.as_slice()),
        }
    }

    /// `profile` with this roster; `None` for a book with more makers than
    /// a profile holds.
    fn apply(&self, profile: MarketProfile) -> Option<MarketProfile> {
        let set = |records: &[MakerRecord]| {
            let makers: Vec<crate::rfull::MakerLayout> = records
                .iter()
                .map(|r| crate::rfull::MakerLayout {
                    levels: r.levels,
                    step: r.step,
                    size: Lots(r.size),
                    size_step: r.size_step,
                    half_spread: r.half_spread,
                    skew: r.skew,
                    limit: r.limit,
                    requote_move: r.requote_move,
                    refill: r.refill,
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                })
                .collect();
            crate::rfull::MakerSet::try_of(&makers)
        };
        Some(MarketProfile {
            linear_makers: crate::rfull::LinearMakers {
                spot: set(&self.spot)?,
                future: set(&self.future)?,
                perpetual: set(&self.perpetual)?,
            },
            linear_refill: self.refill,
            ..profile
        })
    }
}

/// A latency model of a taker profile's arbitrageur (feat/takers): kind 0
/// is `Fixed(a)`, kind 1 `Exponential { floor: a, mean: b }` (`b` is 0 for
/// a fixed one).
struct LatencyRecord {
    kind: u8,
    a: SimDuration,
    b: SimDuration,
}
record!(LatencyRecord {
    kind: u8,
    a: SimDuration,
    b: SimDuration,
});

impl LatencyRecord {
    const fn of(m: LatencyModel) -> Self {
        match m {
            LatencyModel::Fixed(a) => Self {
                kind: 0,
                a,
                b: SimDuration(0),
            },
            LatencyModel::Exponential { floor, mean } => Self {
                kind: 1,
                a: floor,
                b: mean,
            },
        }
    }

    fn model(&self) -> Result<LatencyModel, RunFileError> {
        match self.kind {
            0 if self.b.0 == 0 => Ok(LatencyModel::Fixed(self.a)),
            1 => Ok(LatencyModel::Exponential {
                floor: self.a,
                mean: self.b,
            }),
            _ => Err(RunFileError::InvalidConfig {
                field: "takers.latency",
            }),
        }
    }
}

/// A noise trader of a taker profile, [`crate::takers::NoiseSpec`] field by
/// field.
struct TakerNoiseRecord {
    mean_gap: SimDuration,
    min_lots: u64,
    max_lots: u64,
    buy_per_mille: u16,
    spot: u32,
    future: u32,
    perpetual: u32,
    option: u32,
}
record!(TakerNoiseRecord {
    mean_gap: SimDuration,
    min_lots: u64,
    max_lots: u64,
    buy_per_mille: u16,
    spot: u32,
    future: u32,
    perpetual: u32,
    option: u32,
});

/// A signal taker of a taker profile,
/// [`xynthex_agents::signal_taker::SignalConfig`] field by field; `reversion`
/// is true for a mean reverting one.
struct TakerSignalRecord {
    reversion: bool,
    instrument: InstrumentId,
    lookback: u32,
    threshold_bps: u32,
    cooldown: SimDuration,
    min_lots: u64,
    max_lots: u64,
    max_position: u64,
}
record!(TakerSignalRecord {
    reversion: bool,
    instrument: InstrumentId,
    lookback: u32,
    threshold_bps: u32,
    cooldown: SimDuration,
    min_lots: u64,
    max_lots: u64,
    max_position: u64,
});

/// A limit order taker of a taker profile,
/// [`xynthex_agents::limit_taker::LimitConfig`] field by field.
struct TakerLimitRecord {
    instrument: InstrumentId,
    tick: Decimal,
    mean_gap: SimDuration,
    buy_per_mille: u16,
    min_lots: u64,
    max_lots: u64,
    gtc_per_mille: u16,
    improve_ticks: u64,
    timeout: SimDuration,
    max_outstanding: u32,
    max_position: u64,
    band_bps: u32,
}
record!(TakerLimitRecord {
    instrument: InstrumentId,
    tick: Decimal,
    mean_gap: SimDuration,
    buy_per_mille: u16,
    min_lots: u64,
    max_lots: u64,
    gtc_per_mille: u16,
    improve_ticks: u64,
    timeout: SimDuration,
    max_outstanding: u32,
    max_position: u64,
    band_bps: u32,
});

/// A parity arbitrageur of a taker profile,
/// [`crate::takers::ParitySpec`] field by field.
struct TakerParityRecord {
    rank: u8,
    tau: Decimal,
    package: Decimal,
    deadline: SimDuration,
    market_data: LatencyRecord,
    orders: SimDuration,
    reports: LatencyRecord,
    scan: SimDuration,
    max_packages: u64,
}
record!(TakerParityRecord {
    rank: u8,
    tau: Decimal,
    package: Decimal,
    deadline: SimDuration,
    market_data: LatencyRecord,
    orders: SimDuration,
    reports: LatencyRecord,
    scan: SimDuration,
    max_packages: u64,
});

/// A relation arbitrageur of a taker profile,
/// [`crate::takers::RelationSpec`] field by field; `relations` has bit 0
/// for cash and carry, bit 1 for the perpetual basis, bit 2 for calendars.
struct TakerRelationRecord {
    relations: u8,
    tau: Decimal,
    package: Decimal,
    deadline: SimDuration,
    slippage: u32,
    market_data: LatencyRecord,
    orders: SimDuration,
    reports: LatencyRecord,
    scan: SimDuration,
    basis_intervals: u32,
    max_packages: u64,
}
record!(TakerRelationRecord {
    relations: u8,
    tau: Decimal,
    package: Decimal,
    deadline: SimDuration,
    slippage: u32,
    market_data: LatencyRecord,
    orders: SimDuration,
    reports: LatencyRecord,
    scan: SimDuration,
    basis_intervals: u32,
    max_packages: u64,
});

/// A taker profile (feat/takers), [`crate::takers::TakerProfile`] field by
/// field.
struct TakersRecord {
    noise: Vec<TakerNoiseRecord>,
    signal: Vec<TakerSignalRecord>,
    limit: Vec<TakerLimitRecord>,
    parity: Vec<TakerParityRecord>,
    relation: Vec<TakerRelationRecord>,
}
record!(TakersRecord {
    noise: Vec<TakerNoiseRecord>,
    signal: Vec<TakerSignalRecord>,
    limit: Vec<TakerLimitRecord>,
    parity: Vec<TakerParityRecord>,
    relation: Vec<TakerRelationRecord>,
});

/// The relations of a relation record's bits, in bit order.
const RELATION_BITS: [(u8, xynthex_agents::relation_arb::Relation); 3] = [
    (1, xynthex_agents::relation_arb::Relation::CashAndCarry),
    (2, xynthex_agents::relation_arb::Relation::PerpBasis),
    (4, xynthex_agents::relation_arb::Relation::Calendar),
];

impl TakersRecord {
    fn of(t: &crate::takers::TakerProfile) -> Self {
        use xynthex_agents::signal_taker::Signal;
        Self {
            noise: t
                .noise
                .iter()
                .map(|n| TakerNoiseRecord {
                    mean_gap: n.mean_gap,
                    min_lots: n.min_lots,
                    max_lots: n.max_lots,
                    buy_per_mille: n.buy_per_mille,
                    spot: n.weights.spot,
                    future: n.weights.future,
                    perpetual: n.weights.perpetual,
                    option: n.weights.option,
                })
                .collect(),
            signal: t
                .signal
                .iter()
                .map(|s| TakerSignalRecord {
                    reversion: s.signal == Signal::MeanReversion,
                    instrument: s.instrument,
                    lookback: s.lookback,
                    threshold_bps: s.threshold_bps,
                    cooldown: s.cooldown,
                    min_lots: s.min_lots.0,
                    max_lots: s.max_lots.0,
                    max_position: s.max_position,
                })
                .collect(),
            limit: t
                .limit
                .iter()
                .map(|l| TakerLimitRecord {
                    instrument: l.instrument,
                    tick: l.tick.normalize(),
                    mean_gap: l.mean_gap,
                    buy_per_mille: l.buy_per_mille,
                    min_lots: l.min_lots.0,
                    max_lots: l.max_lots.0,
                    gtc_per_mille: l.gtc_per_mille,
                    improve_ticks: l.improve_ticks,
                    timeout: l.timeout,
                    max_outstanding: l.max_outstanding,
                    max_position: l.max_position,
                    band_bps: l.band_bps,
                })
                .collect(),
            parity: t
                .parity
                .iter()
                .map(|p| TakerParityRecord {
                    rank: p.rank,
                    tau: p.tau.normalize(),
                    package: p.package.normalize(),
                    deadline: p.deadline,
                    market_data: LatencyRecord::of(p.latency.market_data),
                    orders: p.latency.orders,
                    reports: LatencyRecord::of(p.latency.reports),
                    scan: p.scan,
                    max_packages: p.max_packages,
                })
                .collect(),
            relation: t
                .relation
                .iter()
                .map(|r| TakerRelationRecord {
                    relations: RELATION_BITS
                        .iter()
                        .filter(|(_, x)| r.relations.contains(x))
                        .map(|(b, _)| *b)
                        .fold(0, |a, b| a | b),
                    tau: r.tau.normalize(),
                    package: r.package.normalize(),
                    deadline: r.deadline,
                    slippage: r.slippage,
                    market_data: LatencyRecord::of(r.latency.market_data),
                    orders: r.latency.orders,
                    reports: LatencyRecord::of(r.latency.reports),
                    scan: r.scan,
                    basis_intervals: r.basis_intervals,
                    max_packages: r.max_packages,
                })
                .collect(),
        }
    }

    fn profile(&self) -> Result<crate::takers::TakerProfile, RunFileError> {
        use crate::takers::{ArbLatency, KindWeights, NoiseSpec, ParitySpec, RelationSpec};
        use xynthex_agents::signal_taker::{Signal, SignalConfig};
        let relations = |bits: u8| {
            if bits & !7 != 0 {
                return Err(RunFileError::InvalidConfig {
                    field: "takers.relation",
                });
            }
            Ok(RELATION_BITS
                .iter()
                .filter(|(b, _)| bits & b != 0)
                .map(|(_, r)| *r)
                .collect())
        };
        Ok(crate::takers::TakerProfile {
            noise: self
                .noise
                .iter()
                .map(|n| NoiseSpec {
                    mean_gap: n.mean_gap,
                    min_lots: n.min_lots,
                    max_lots: n.max_lots,
                    buy_per_mille: n.buy_per_mille,
                    weights: KindWeights {
                        spot: n.spot,
                        future: n.future,
                        perpetual: n.perpetual,
                        option: n.option,
                    },
                })
                .collect(),
            signal: self
                .signal
                .iter()
                .map(|s| SignalConfig {
                    signal: if s.reversion {
                        Signal::MeanReversion
                    } else {
                        Signal::Momentum
                    },
                    instrument: s.instrument,
                    lookback: s.lookback,
                    threshold_bps: s.threshold_bps,
                    cooldown: s.cooldown,
                    min_lots: Lots(s.min_lots),
                    max_lots: Lots(s.max_lots),
                    max_position: s.max_position,
                })
                .collect(),
            limit: self
                .limit
                .iter()
                .map(|l| xynthex_agents::limit_taker::LimitConfig {
                    instrument: l.instrument,
                    tick: l.tick,
                    mean_gap: l.mean_gap,
                    buy_per_mille: l.buy_per_mille,
                    min_lots: Lots(l.min_lots),
                    max_lots: Lots(l.max_lots),
                    gtc_per_mille: l.gtc_per_mille,
                    improve_ticks: l.improve_ticks,
                    timeout: l.timeout,
                    max_outstanding: l.max_outstanding,
                    max_position: l.max_position,
                    band_bps: l.band_bps,
                })
                .collect(),
            parity: self
                .parity
                .iter()
                .map(|p| {
                    Ok(ParitySpec {
                        rank: p.rank,
                        tau: p.tau,
                        package: p.package,
                        deadline: p.deadline,
                        latency: ArbLatency {
                            market_data: p.market_data.model()?,
                            orders: p.orders,
                            reports: p.reports.model()?,
                        },
                        scan: p.scan,
                        max_packages: p.max_packages,
                    })
                })
                .collect::<Result<_, RunFileError>>()?,
            relation: self
                .relation
                .iter()
                .map(|r| {
                    Ok(RelationSpec {
                        relations: relations(r.relations)?,
                        tau: r.tau,
                        package: r.package,
                        deadline: r.deadline,
                        slippage: r.slippage,
                        latency: ArbLatency {
                            market_data: r.market_data.model()?,
                            orders: r.orders,
                            reports: r.reports.model()?,
                        },
                        scan: r.scan,
                        basis_intervals: r.basis_intervals,
                        max_packages: r.max_packages,
                    })
                })
                .collect::<Result<_, RunFileError>>()?,
            // Version 16 adds the activity after the profile, version 17
            // the arbitrage desks' terms, version 20 the value agents.
            activity: None,
            arbitrage: None,
            value: Vec::new(),
        })
    }
}

impl MakersRecord {
    /// No roster: no refill delay and no extra maker.
    const fn none() -> Self {
        Self {
            refill: SimDuration(0),
            spot: Vec::new(),
            future: Vec::new(),
            perpetual: Vec::new(),
        }
    }
}

impl TakersRecord {
    /// No taker profile: a profile has at least one noise trader, so an
    /// empty record stands for none.
    const fn none() -> Self {
        Self {
            noise: Vec::new(),
            signal: Vec::new(),
            limit: Vec::new(),
            parity: Vec::new(),
            relation: Vec::new(),
        }
    }

    fn is_none(&self) -> bool {
        self.noise.is_empty()
            && self.signal.is_empty()
            && self.limit.is_empty()
            && self.parity.is_empty()
            && self.relation.is_empty()
    }
}

/// The fundamental block of a run with a market profile and a population
/// of its own, version [`RFULL_CONFIG_SCHEMA_MARKET_POPULATION`]: the block
/// of version 14, then the roster of linear makers (empty without one),
/// then the taker profile (empty without one).
struct FundamentalConfigPopulation {
    market: FundamentalConfigMarket,
    makers: MakersRecord,
    takers: TakersRecord,
}
record!(FundamentalConfigPopulation {
    market: FundamentalConfigMarket,
    makers: MakersRecord,
    takers: TakersRecord,
});

/// The market activity of a taker profile (feat/volume-activity),
/// [`crate::activity::ActivitySpec`] field by field: the process (its grid
/// step, half life, standard deviation, excitation half life and cap,
/// normaliser, floor, cap and the 24 hourly values), then the triggers.
struct ActivityRecord {
    step: SimDuration,
    half_life: SimDuration,
    sd_milli: u32,
    excite_half_life: SimDuration,
    excite_cap_milli: u32,
    norm_milli: u32,
    floor_milli: u32,
    cap_milli: u32,
    hourly_milli: Vec<u16>,
    move_threshold: u32,
    move_jump: u32,
    perp_lots: u64,
    spot_lots: u64,
    trade_jump: u32,
    max_jump: u32,
}
record!(ActivityRecord {
    step: SimDuration,
    half_life: SimDuration,
    sd_milli: u32,
    excite_half_life: SimDuration,
    excite_cap_milli: u32,
    norm_milli: u32,
    floor_milli: u32,
    cap_milli: u32,
    hourly_milli: Vec<u16>,
    move_threshold: u32,
    move_jump: u32,
    perp_lots: u64,
    spot_lots: u64,
    trade_jump: u32,
    max_jump: u32,
});

impl ActivityRecord {
    fn of(a: &crate::activity::ActivitySpec) -> Self {
        let p = &a.process;
        Self {
            step: SimDuration(p.step_ns),
            half_life: SimDuration(p.half_life_ns),
            sd_milli: p.sd_milli,
            excite_half_life: SimDuration(p.excite_half_life_ns),
            excite_cap_milli: p.excite_cap_milli,
            norm_milli: p.norm_milli,
            floor_milli: p.floor_milli,
            cap_milli: p.cap_milli,
            hourly_milli: p.hourly_milli.to_vec(),
            move_threshold: a.move_threshold,
            move_jump: a.move_jump,
            perp_lots: a.perp_lots,
            spot_lots: a.spot_lots,
            trade_jump: a.trade_jump,
            max_jump: a.max_jump,
        }
    }

    fn spec(&self) -> Result<crate::activity::ActivitySpec, RunFileError> {
        let hourly_milli = <[u16; 24]>::try_from(self.hourly_milli.as_slice()).map_err(|_| {
            RunFileError::InvalidConfig {
                field: "takers.activity",
            }
        })?;
        Ok(crate::activity::ActivitySpec {
            process: xynthex_kernels::activity::ActivityParams {
                step_ns: self.step.0,
                half_life_ns: self.half_life.0,
                sd_milli: self.sd_milli,
                excite_half_life_ns: self.excite_half_life.0,
                excite_cap_milli: self.excite_cap_milli,
                norm_milli: self.norm_milli,
                floor_milli: self.floor_milli,
                cap_milli: self.cap_milli,
                hourly_milli,
            },
            move_threshold: self.move_threshold,
            move_jump: self.move_jump,
            perp_lots: self.perp_lots,
            spot_lots: self.spot_lots,
            trade_jump: self.trade_jump,
            max_jump: self.max_jump,
        })
    }
}

/// The fundamental block of a run whose taker profile has a market
/// activity, version [`RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY`]: the block of
/// version 15, then the activity.
struct FundamentalConfigActivity {
    population: FundamentalConfigPopulation,
    activity: ActivityRecord,
}
record!(FundamentalConfigActivity {
    population: FundamentalConfigPopulation,
    activity: ActivityRecord,
});

/// The arbitrage desks' terms of a taker profile (feat/arb-packages),
/// [`crate::takers::ArbitrageSpec`] field by field.
struct ArbitrageRecord {
    taker_bps: Decimal,
}
record!(ArbitrageRecord { taker_bps: Decimal });

/// The fundamental block of a run whose taker profile has an activity and
/// the arbitrage desks' terms, version
/// [`RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE`]: the block of version 16,
/// then the terms.
struct FundamentalConfigArbitrage {
    activity: FundamentalConfigActivity,
    arbitrage: ArbitrageRecord,
}
record!(FundamentalConfigArbitrage {
    activity: FundamentalConfigActivity,
    arbitrage: ArbitrageRecord,
});

/// The fundamental block of a run with a transient order flow impact,
/// version [`RFULL_CONFIG_SCHEMA_MARKET_IMPACT`]: the block of version 17,
/// then the impact's half life in fundamental steps.
struct FundamentalConfigImpact {
    arbitrage: FundamentalConfigArbitrage,
    half_life: u32,
}
record!(FundamentalConfigImpact {
    arbitrage: FundamentalConfigArbitrage,
    half_life: u32,
});

/// The fundamental block of a run whose transient impact is bounded, version
/// [`RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP`]: the block of version 18, then
/// the largest impact level in log units.
struct FundamentalConfigImpactCap {
    impact: FundamentalConfigImpact,
    level_cap: Decimal,
}
record!(FundamentalConfigImpactCap {
    impact: FundamentalConfigImpact,
    level_cap: Decimal,
});

/// A value agent of a taker profile (ADR 0029),
/// [`crate::takers::ValueSpec`] field by field.
struct TakerValueRecord {
    instrument: InstrumentId,
    tick: Decimal,
    mean_gap: SimDuration,
    noise_bps: u32,
    weight: u32,
    threshold_bps: u32,
    exit_bps: u32,
    min_lots: u64,
    max_lots: u64,
    max_position: u64,
    delay: SimDuration,
}
record!(TakerValueRecord {
    instrument: InstrumentId,
    tick: Decimal,
    mean_gap: SimDuration,
    noise_bps: u32,
    weight: u32,
    threshold_bps: u32,
    exit_bps: u32,
    min_lots: u64,
    max_lots: u64,
    max_position: u64,
    delay: SimDuration,
});

impl TakerValueRecord {
    fn of(v: &crate::takers::ValueSpec) -> Self {
        let c = &v.config;
        Self {
            instrument: c.instrument,
            tick: c.tick.normalize(),
            mean_gap: c.mean_gap,
            noise_bps: c.noise_bps,
            weight: c.weight,
            threshold_bps: c.threshold_bps,
            exit_bps: c.exit_bps,
            min_lots: c.min_lots.0,
            max_lots: c.max_lots.0,
            max_position: c.max_position,
            delay: v.delay,
        }
    }

    const fn spec(&self) -> crate::takers::ValueSpec {
        crate::takers::ValueSpec {
            config: xynthex_agents::value_taker::ValueConfig {
                instrument: self.instrument,
                tick: self.tick,
                mean_gap: self.mean_gap,
                noise_bps: self.noise_bps,
                weight: self.weight,
                threshold_bps: self.threshold_bps,
                exit_bps: self.exit_bps,
                min_lots: Lots(self.min_lots),
                max_lots: Lots(self.max_lots),
                max_position: self.max_position,
            },
            delay: self.delay,
        }
    }
}

/// The fundamental block of a run with value agents, version
/// [`RFULL_CONFIG_SCHEMA_MARKET_VALUE`]: the block of version 19, then the
/// agents.
struct FundamentalConfigValue {
    cap: FundamentalConfigImpactCap,
    value: Vec<TakerValueRecord>,
}
record!(FundamentalConfigValue {
    cap: FundamentalConfigImpactCap,
    value: Vec<TakerValueRecord>,
});

/// The quoting of the linear books of a [`DeskRecord`].
struct DeskLinearRecord {
    levels: u32,
    step: u64,
    size: Decimal,
    limit: Decimal,
    half_spread: Decimal,
    skew: Decimal,
    requote_move: Decimal,
    refill: SimDuration,
}
record!(DeskLinearRecord {
    levels: u32,
    step: u64,
    size: Decimal,
    limit: Decimal,
    half_spread: Decimal,
    skew: Decimal,
    requote_move: Decimal,
    refill: SimDuration,
});

/// The quoting of the options of a [`DeskRecord`].
struct DeskOptionsRecord {
    size: u64,
    half_spread: Decimal,
    skew: Decimal,
    limit: u64,
    requote_move: Decimal,
    requote_interval: SimDuration,
}
record!(DeskOptionsRecord {
    size: u64,
    half_spread: Decimal,
    skew: Decimal,
    limit: u64,
    requote_move: Decimal,
    requote_interval: SimDuration,
});

/// One market maker of several books, [`crate::desks::DeskLayout`].
struct DeskRecord {
    /// A bit a book: 1 spot, 2 the perpetual, 4 the futures, 8 the options.
    books: u8,
    linear: Option<DeskLinearRecord>,
    options: Option<DeskOptionsRecord>,
    /// 0 none, 1 spot, 2 the perpetual, 3 the nearest future.
    hedge: u8,
    band: Decimal,
    limit: Decimal,
    gap: SimDuration,
}
record!(DeskRecord {
    books: u8,
    linear: Option<DeskLinearRecord>,
    options: Option<DeskOptionsRecord>,
    hedge: u8,
    band: Decimal,
    limit: Decimal,
    gap: SimDuration,
});

impl DeskRecord {
    fn of(d: &crate::desks::DeskLayout) -> Self {
        use xynthex_agents::desk_mm::HedgeBook;
        let b = d.books;
        // Normalised, as every decimal of the block.
        Self {
            books: u8::from(b.spot)
                | u8::from(b.perpetual) << 1
                | u8::from(b.future) << 2
                | u8::from(b.option) << 3,
            linear: d.linear.map(|l| DeskLinearRecord {
                levels: l.levels,
                step: l.step,
                size: l.size.normalize(),
                limit: l.limit.normalize(),
                half_spread: l.half_spread.normalize(),
                skew: l.skew.normalize(),
                requote_move: l.requote_move.normalize(),
                refill: l.refill,
            }),
            options: d.options.map(|o| DeskOptionsRecord {
                size: o.size.0,
                half_spread: o.half_spread.normalize(),
                skew: o.skew.normalize(),
                limit: o.limit,
                requote_move: o.requote_move.normalize(),
                requote_interval: o.requote_interval,
            }),
            hedge: match d.hedge.book {
                None => 0,
                Some(HedgeBook::Spot) => 1,
                Some(HedgeBook::Perpetual) => 2,
                Some(HedgeBook::Future) => 3,
            },
            band: d.hedge.band.normalize(),
            limit: d.hedge.limit.normalize(),
            gap: d.hedge.gap,
        }
    }

    /// `None` for a book it does not know.
    fn layout(&self) -> Option<crate::desks::DeskLayout> {
        use xynthex_agents::desk_mm::HedgeBook;
        if self.books > 0b1111 {
            return None;
        }
        let book = match self.hedge {
            0 => None,
            1 => Some(HedgeBook::Spot),
            2 => Some(HedgeBook::Perpetual),
            3 => Some(HedgeBook::Future),
            _ => return None,
        };
        Some(crate::desks::DeskLayout {
            books: crate::desks::DeskBooks {
                spot: self.books & 1 != 0,
                perpetual: self.books & 2 != 0,
                future: self.books & 4 != 0,
                option: self.books & 8 != 0,
            },
            linear: self.linear.as_ref().map(|l| crate::desks::DeskLinear {
                levels: l.levels,
                step: l.step,
                size: l.size,
                limit: l.limit,
                half_spread: l.half_spread,
                skew: l.skew,
                requote_move: l.requote_move,
                refill: l.refill,
            }),
            options: self.options.as_ref().map(|o| crate::desks::DeskOptions {
                size: Lots(o.size),
                half_spread: o.half_spread,
                skew: o.skew,
                limit: o.limit,
                requote_move: o.requote_move,
                requote_interval: o.requote_interval,
                own_move: None,
                mark_inside: false,
            }),
            hedge: crate::desks::DeskHedge {
                book,
                band: self.band,
                limit: self.limit,
                gap: self.gap,
            },
        })
    }
}

/// The fundamental block of a run with market makers of several books,
/// version [`RFULL_CONFIG_SCHEMA_MARKET_DESKS`]: the block of version 20,
/// then the makers.
struct FundamentalConfigDesks {
    value: FundamentalConfigValue,
    desks: Vec<DeskRecord>,
}
record!(FundamentalConfigDesks {
    value: FundamentalConfigValue,
    desks: Vec<DeskRecord>,
});

/// The fundamental block of a run with market makers of several books whose
/// series follow their own marks, version
/// [`RFULL_CONFIG_SCHEMA_MARKET_DESKS_OWN_MOVE`]: the block of version 21,
/// then the move of each maker, in their order.
struct FundamentalConfigDesksOwnMove {
    desks: FundamentalConfigDesks,
    own_moves: Vec<Option<Decimal>>,
}
record!(FundamentalConfigDesksOwnMove {
    desks: FundamentalConfigDesks,
    own_moves: Vec<Option<Decimal>>,
});

/// The fundamental block of a run with reserve accounts, version
/// [`RFULL_CONFIG_SCHEMA_MARKET_RESERVES`]: the block it has without them,
/// then the makers', the takers', the arbitrageurs' and the desks'.
struct FundamentalConfigReserves {
    version: u16,
    block: Vec<u8>,
    reserves: (u32, u32, u32, u32),
}
record!(FundamentalConfigReserves {
    version: u16,
    block: Vec<u8>,
    reserves: (u32, u32, u32, u32),
});

/// The fundamental block of a run whose liquidation has a slippage cap of its
/// own on options, version [`RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE`]: the block
/// it has without it, then the cap.
struct FundamentalConfigOptionSlippage {
    version: u16,
    block: Vec<u8>,
    option_max_slippage: Decimal,
}
record!(FundamentalConfigOptionSlippage {
    version: u16,
    block: Vec<u8>,
    option_max_slippage: Decimal,
});

/// The fundamental block of a run with a maker that quotes around the fair
/// price, one of several books that keeps the marks of its series inside its
/// quotes, or a basis rule of its own for the futures, version [`RFULL_CONFIG_SCHEMA_MARKET_FAIR`]: the block it has
/// without them, then the weights of the extra makers of spot, the futures and
/// the perpetual, whether each maker of several books does, in their order, and
/// the basis rule: the half life in ns, the furthest and the largest step.
struct FundamentalConfigFair {
    version: u16,
    block: Vec<u8>,
    weights: FairWeights,
    marks_inside: Vec<bool>,
    futures_basis: Option<(u64, Decimal, Decimal)>,
}
record!(FundamentalConfigFair {
    version: u16,
    block: Vec<u8>,
    weights: FairWeights,
    marks_inside: Vec<bool>,
    futures_basis: Option<(u64, Decimal, Decimal)>,
});

/// The fundamental block of a run whose liquidation bounds how long an account
/// stays with a shortfall, version [`RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT`]: the
/// block it has without the bound, then the bound.
struct FundamentalConfigBankruptWait {
    version: u16,
    block: Vec<u8>,
    bankrupt_wait: SimDuration,
}
record!(FundamentalConfigBankruptWait {
    version: u16,
    block: Vec<u8>,
    bankrupt_wait: SimDuration,
});

/// The continuous market settings of a run (XM9-M4),
/// [`crate::rfull::Continuous`] field by field.
struct ContinuousRecord {
    pull: Decimal,
    top_up_cash: i128,
    top_up_base: i128,
}
record!(ContinuousRecord {
    pull: Decimal,
    top_up_cash: i128,
    top_up_base: i128,
});

/// The fundamental block of a continuous run, version
/// [`RFULL_CONFIG_SCHEMA_CONTINUOUS`]: the market block's fields with an
/// optional profile, and the continuous record.
struct FundamentalConfigContinuous {
    v1: FundamentalConfig,
    base: u16,
    feedback: Option<FeedbackRecord>,
    market: Option<MarketRecord>,
    continuous: ContinuousRecord,
}
record!(FundamentalConfigContinuous {
    v1: FundamentalConfig,
    base: u16,
    feedback: Option<FeedbackRecord>,
    market: Option<MarketRecord>,
    continuous: ContinuousRecord,
});

/// The fundamental block with the feedback record.
struct FundamentalConfigFeedback {
    v1: FundamentalConfig,
    feedback: FeedbackRecord,
}
record!(FundamentalConfigFeedback {
    v1: FundamentalConfig,
    feedback: FeedbackRecord,
});

pub(crate) fn encode_fees(f: &FeeSchedule, out: &mut Vec<u8>) -> Result<(), XencError> {
    let FeeSchedule {
        maker_bps,
        taker_bps,
        basis,
    } = f;
    maker_bps.encode(out)?;
    taker_bps.encode(out)?;
    match basis {
        FeeBasis::Notional => put_tag(out, 0),
        FeeBasis::UnderlyingCapped { cap } => {
            put_tag(out, 1);
            cap.encode(out)?;
        }
        FeeBasis::Premium => put_tag(out, 2),
    }
    Ok(())
}

fn encode_latency(m: &LatencyModel, out: &mut Vec<u8>) -> Result<(), XencError> {
    match m {
        LatencyModel::Fixed(d) => {
            put_tag(out, 0);
            d.encode(out)
        }
        LatencyModel::Exponential { floor, mean } => {
            put_tag(out, 1);
            floor.encode(out)?;
            mean.encode(out)
        }
    }
}

fn encode_decimals(d: &PublicationDecimals, out: &mut Vec<u8>) -> Result<(), XencError> {
    let PublicationDecimals {
        index,
        mark,
        forward,
        funding_rate,
    } = d;
    (*index, *mark, *forward, *funding_rate).encode(out)
}

fn encode_reference(p: &ReferenceParams, out: &mut Vec<u8>) -> Result<(), XencError> {
    let ReferenceParams {
        decimals,
        source,
        initial_index,
        index_interval,
        mark_interval,
        // A run parameter since config schema 4 (XM3-08), recorded in the
        // initial config's reference record, not in the pinned constants.
        option_mark_interval: _,
        // A run parameter since config schema 6 (XM3-20a), recorded in the
        // initial config's volatility record, not in the pinned constants.
        vol_source: _,
        fixing_interval,
        r,
        q,
        mark_max_spread_bps,
        impact_qty,
        half_life,
        fut_max_basis,
        perp_max_basis,
        vol,
    } = p;
    encode_decimals(decimals, out)?;
    match source {
        IndexSource::Fundamental => put_tag(out, 0),
        IndexSource::SpotBook {
            spot,
            max_spread_bps,
            max_move_bps,
        } => {
            put_tag(out, 1);
            (*spot, *max_spread_bps, *max_move_bps).encode(out)?;
        }
    }
    initial_index.encode(out)?;
    (*index_interval, *mark_interval, *fixing_interval).encode(out)?;
    (*r, *q, *mark_max_spread_bps, *impact_qty).encode(out)?;
    (*half_life, *fut_max_basis, *perp_max_basis).encode(out)?;
    let VolSurface {
        sigma_base,
        a,
        c,
        f_min,
        f_max,
        tau_ref,
        beta,
    } = vol;
    (*sigma_base, *a, *c, *f_min).encode(out)?;
    (*f_max, *tau_ref, *beta).encode(out)
}

/// The `xenc` encoding of the scenario's constants, as the initial config
/// block of config schema version 2 holds it. Every struct is taken apart
/// field by field, so a new field does not compile until it is encoded.
///
/// A test pins the hash of these bytes: a change to a constant, or to this
/// encoding, needs a new config schema version.
///
/// # Errors
///
/// Encoding errors.
pub fn constants_bytes(k: &Constants) -> Result<Vec<u8>, XencError> {
    let Constants {
        namespace,
        margin,
        decimals,
        linear_fees,
        option_fees,
        endowments,
        reference,
        premium_interval,
        funding_impact_qty,
        funding_c1,
        funding_cap,
        feed_latency,
        marks_latency,
        inbound_latency,
        report_latency,
    } = k;
    let mut out = Vec::new();
    namespace.encode(&mut out)?;
    let MarginParams {
        im_rate,
        mm_rate,
        opt_im,
        opt_floor,
        base_quantum,
    } = margin;
    (*im_rate, *mm_rate, *opt_im, *opt_floor).encode(&mut out)?;
    base_quantum.encode(&mut out)?;
    encode_decimals(decimals, &mut out)?;
    encode_fees(linear_fees, &mut out)?;
    encode_fees(option_fees, &mut out)?;
    endowments.encode(&mut out)?;
    encode_reference(reference, &mut out)?;
    (
        *premium_interval,
        *funding_impact_qty,
        *funding_c1,
        *funding_cap,
    )
        .encode(&mut out)?;
    encode_latency(feed_latency, &mut out)?;
    (*marks_latency, *inbound_latency).encode(&mut out)?;
    u32::try_from(report_latency.len())
        .map_err(|_| XencError::Invalid {
            what: "report latency",
        })?
        .encode(&mut out)?;
    for (agent, model) in report_latency {
        agent.encode(&mut out)?;
        encode_latency(model, &mut out)?;
    }
    Ok(out)
}

fn block<T: Encode>(schema: u16, version: u16, value: &T) -> Result<Block, XencError> {
    Ok(Block {
        schema,
        version,
        bytes: to_bytes(value)?,
    })
}

/// The initial config, agents and fundamental blocks of a run of `cfg`, at
/// the version this build writes.
fn config_blocks(cfg: &Rm2Config) -> Result<[Block; 3], XencError> {
    let version = if let Some(c) = &cfg.controlled {
        lockstep_version(c)
    } else if cfg.external_feeds.is_empty() {
        CONFIG_SCHEMA
    } else {
        CONFIG_SCHEMA_FEEDS
    };
    config_blocks_at(cfg, version)
}

/// The three blocks of `cfg` in the layout of config schema `version`.
/// Version 2 has no lifecycle fields, so it encodes only `declared`.
fn config_blocks_at(cfg: &Rm2Config, version: u16) -> Result<[Block; 3], XencError> {
    let initial = InitialConfig {
        expiry: cfg.expiry,
        window: cfg.window,
        funding: cfg.funding,
        strikes: cfg.strikes.clone(),
        instruments: listing_bytes(&listings(cfg))?,
        constants: constants_bytes(&constants())?,
    };
    let agents = AgentsConfig {
        tau: cfg.tau,
        noise_every: cfg.noise_every,
        agents: agents(cfg)
            .into_iter()
            .map(|(id, account, d)| AgentRecord {
                id,
                account,
                kind: d.kind,
                crate_name: d.crate_name,
                version: d.version,
                tier: d.tier,
                think: d.think,
                direct_view: false,
            })
            .collect(),
    };
    let p = fundamental_params();
    let fundamental = FundamentalConfig {
        process: PROCESS_GBM_JUMP,
        s0: p.s0,
        mu: p.mu,
        sigma: p.sigma,
        jump_rate: p.jump_rate,
        jump_mean: p.jump_mean,
        jump_std: p.jump_std,
        start: START,
        step: cfg.step,
        stream: FUNDAMENTAL_STREAM,
        mode: MODE_EXOGENOUS,
        tier: Tier::CrossPlatform,
    };
    // Versions 2 and 3 have no reference record: they hold only the X-M2
    // values, 1 s and `fundamental`.
    let x_m2_reference = cfg.option_mark_interval == SimDuration(1_000_000_000)
        && cfg.index_source == IndexSource::Fundamental;
    let grid = match &cfg.lifecycle {
        Lifecycle::Declared => None,
        Lifecycle::Grid(g) => Some(grid_record(g)?),
    };
    // Versions 2 to 4 have no risk record: they mean the M2 rule with no
    // liquidation and no fund.
    let x_m2_risk = cfg.margin_rule == MarginRule::M2
        && cfg.liquidation.is_none()
        && cfg.fund.is_none()
        && cfg.vol_source == VolSource::Fundamental
        && cfg.relation_arb.is_none();
    // Versions 2 to 5 have no volatility or relation record either.
    let x_m3_13 = cfg.vol_source == VolSource::Fundamental && cfg.relation_arb.is_none();
    // No R-M2 version records a slippage cap of its own on options: a run
    // that declares one is refused, not written without it.
    if cfg
        .liquidation
        .is_some_and(|l| l.option_max_slippage.is_some())
    {
        return Err(XencError::Invalid {
            what: "liq.option_max_slippage",
        });
    }
    // Nor how long an account may stay with a shortfall.
    if cfg.liquidation.is_some_and(|l| l.bankrupt_wait.is_some()) {
        return Err(XencError::Invalid {
            what: "liq.bankrupt_wait",
        });
    }
    // Versions 2 to 6 have no external accounts.
    if version < 7 && !cfg.external.is_empty() {
        return Err(XencError::Invalid {
            what: "config schema version",
        });
    }
    // Only version 8 has external feeds, and it is written only with some;
    // only versions 9 and 10 have a controlled agent, and they are written
    // only with one; version 10 only with a second agent or a rate limit.
    if (version == CONFIG_SCHEMA_FEEDS) == cfg.external_feeds.is_empty()
        || is_lockstep(version) != cfg.controlled.is_some()
        || cfg
            .controlled
            .as_ref()
            .is_some_and(|c| lockstep_version(c) != version)
    {
        return Err(XencError::Invalid {
            what: "config schema version",
        });
    }
    let v6 = |initial, grid| InitialConfigV6 {
        v5: InitialConfigV5 {
            v4: InitialConfigV4 {
                v3: InitialConfigV3 { v2: initial, grid },
                reference: reference_record(cfg),
            },
            risk: risk_record(cfg),
        },
        book_vol: book_vol_record(cfg.vol_source),
    };
    let initial = match version {
        2 if grid.is_none() && x_m2_reference && x_m2_risk => block(SCHEMA_INITIAL, 2, &initial)?,
        3 if x_m2_reference && x_m2_risk => {
            block(SCHEMA_INITIAL, 3, &InitialConfigV3 { v2: initial, grid })?
        }
        4 if x_m2_risk => block(
            SCHEMA_INITIAL,
            4,
            &InitialConfigV4 {
                v3: InitialConfigV3 { v2: initial, grid },
                reference: reference_record(cfg),
            },
        )?,
        5 if x_m3_13 => block(
            SCHEMA_INITIAL,
            5,
            &InitialConfigV5 {
                v4: InitialConfigV4 {
                    v3: InitialConfigV3 { v2: initial, grid },
                    reference: reference_record(cfg),
                },
                risk: risk_record(cfg),
            },
        )?,
        6 => block(SCHEMA_INITIAL, 6, &v6(initial, grid))?,
        7 => block(
            SCHEMA_INITIAL,
            7,
            &InitialConfigV7 {
                v6: v6(initial, grid),
                external: external_records(&cfg.external),
            },
        )?,
        8 => block(
            SCHEMA_INITIAL,
            8,
            &InitialConfigV8 {
                v7: InitialConfigV7 {
                    v6: v6(initial, grid),
                    external: external_records(&cfg.external),
                },
                external_feeds: cfg.external_feeds.iter().map(feed_record).collect(),
            },
        )?,
        CONFIG_SCHEMA_LOCKSTEP | CONFIG_SCHEMA_LOCKSTEP_EXT => block(
            SCHEMA_INITIAL,
            version,
            &InitialConfigV7 {
                v6: v6(initial, grid),
                external: external_records(&cfg.external),
            },
        )?,
        _ => {
            return Err(XencError::Invalid {
                what: "config schema version",
            });
        }
    };
    Ok([
        initial,
        if let (CONFIG_SCHEMA_LOCKSTEP_EXT, Some(c)) = (version, &cfg.controlled) {
            block(
                SCHEMA_AGENTS,
                version,
                &AgentsConfigV10 {
                    v9: AgentsConfigV9 {
                        v6: AgentsConfigV6 {
                            v5: agents,
                            relation_arb: cfg.relation_arb.as_ref().map(rel_arb_record),
                        },
                        controlled: controlled_record(c),
                    },
                    second: c
                        .second
                        .then(|| controlled_record_of(c, crate::rm2::SECOND)),
                    rate_limit: c.rate_limit.map(|r| RateRecord {
                        window: r.window,
                        max_orders: r.max_orders,
                    }),
                },
            )?
        } else if let (CONFIG_SCHEMA_LOCKSTEP, Some(c)) = (version, &cfg.controlled) {
            block(
                SCHEMA_AGENTS,
                version,
                &AgentsConfigV9 {
                    v6: AgentsConfigV6 {
                        v5: agents,
                        relation_arb: cfg.relation_arb.as_ref().map(rel_arb_record),
                    },
                    controlled: controlled_record(c),
                },
            )?
        } else if version >= 6 {
            block(
                SCHEMA_AGENTS,
                version,
                &AgentsConfigV6 {
                    v5: agents,
                    relation_arb: cfg.relation_arb.as_ref().map(rel_arb_record),
                },
            )?
        } else {
            block(SCHEMA_AGENTS, version, &agents)?
        },
        match cfg.feedback {
            Feedback::Exogenous => block(SCHEMA_FUNDAMENTAL, version, &fundamental)?,
            Feedback::LinearImpact(p) => block(
                SCHEMA_FUNDAMENTAL,
                CONFIG_SCHEMA_RM2_FEEDBACK,
                &FundamentalConfigFeedback {
                    v1: FundamentalConfig {
                        mode: MODE_LINEAR_IMPACT,
                        ..fundamental
                    },
                    feedback: FeedbackRecord {
                        base: version,
                        // Normalised, as R-FULL records it.
                        lambda: p.lambda.normalize(),
                        instruments: p.instruments.bits(),
                        cap: p.cap.normalize(),
                    },
                },
            )?,
        },
    ])
}

fn decode_block<T: Decode>(b: &Block, name: &'static str) -> Result<T, RunFileError> {
    from_bytes(&b.bytes).map_err(|source| RunFileError::ConfigBlock {
        block: name,
        source,
    })
}

/// The config schema version of a manifest's three configuration blocks:
/// each has its schema id, and all three have one version.
fn config_version(manifest: &Manifest) -> Result<u16, RunFileError> {
    let version = manifest.initial_config.version;
    for (b, name, schema) in [
        (&manifest.initial_config, "initial_config", SCHEMA_INITIAL),
        (&manifest.agents, "agents", SCHEMA_AGENTS),
        (&manifest.fundamental, "fundamental", SCHEMA_FUNDAMENTAL),
    ] {
        // A feedback run's fundamental block is version 12 over the base
        // version of the other two (XM6-23).
        let feedback = name == "fundamental" && b.version == CONFIG_SCHEMA_RM2_FEEDBACK;
        if b.schema != schema || (b.version != version && !feedback) {
            return Err(RunFileError::ConfigSchema {
                block: name,
                schema: b.schema,
                version: b.version,
            });
        }
    }
    Ok(version)
}

/// The configuration a manifest records, from its run group and its initial
/// config, agents and fundamental blocks (CORE 10.3 step 2).
///
/// Each config schema version from [`MIN_CONFIG_SCHEMA`] to
/// [`CONFIG_SCHEMA`] is read with its own layout (CORE 10.2): version 2
/// as `declared`, version 3 with its lifecycle fields. The blocks must be exactly the blocks of the
/// configuration they decode to: the parts of a block the scenario fixes
/// (the instrument set, the constants, the agent records, the fundamental's
/// process) are checked that way.
///
/// # Errors
///
/// [`RunFileError::ConfigSchema`] for a block with another schema id, or a
/// version this build does not read (version 1, or one above its own);
/// [`RunFileError::ConfigBlock`] for a block that does not decode;
/// [`RunFileError::InvalidConfig`] for values no venue can be built from;
/// and [`RunFileError::ConfigMismatch`] for blocks that are not the
/// encoding of what they decode to.
pub fn config_of(manifest: &Manifest) -> Result<Rm2Config, RunFileError> {
    let mut cfg = config_of_blocks(manifest)?;
    cfg.trigger_cap = trigger_cap_of(manifest)?;
    Ok(cfg)
}

/// The trigger cascade cap of `manifest` (XM8-15a): its trigger block, or
/// the default without one. A block that records the default is not
/// canonical.
fn trigger_cap_of(manifest: &Manifest) -> Result<u32, RunFileError> {
    match manifest.trigger_cap {
        None => Ok(xynthex_core::triggers::DEFAULT_CASCADE_CAP),
        Some(c) if c == xynthex_core::triggers::DEFAULT_CASCADE_CAP => {
            Err(RunFileError::InvalidConfig {
                field: "trigger cascade cap",
            })
        }
        Some(c) => Ok(c),
    }
}

/// The recorded trigger block of a cap: none for the default.
fn trigger_block_of(cap: u32) -> Option<u32> {
    (cap != xynthex_core::triggers::DEFAULT_CASCADE_CAP).then_some(cap)
}

/// [`config_of`] from the three configuration blocks.
fn config_of_blocks(manifest: &Manifest) -> Result<Rm2Config, RunFileError> {
    match config_version(manifest)? {
        2 => {
            let initial: InitialConfig = decode_block(&manifest.initial_config, "initial_config")?;
            config_from(
                manifest,
                2,
                initial,
                Lifecycle::Declared,
                None,
                None,
                Later::default(),
            )
        }
        3 => {
            let v3: InitialConfigV3 = decode_block(&manifest.initial_config, "initial_config")?;
            let lifecycle = match v3.grid {
                None => Lifecycle::Declared,
                Some(r) => Lifecycle::Grid(grid_config(r)?),
            };
            config_from(manifest, 3, v3.v2, lifecycle, None, None, Later::default())
        }
        4 => {
            let v4: InitialConfigV4 = decode_block(&manifest.initial_config, "initial_config")?;
            let lifecycle = match v4.v3.grid {
                None => Lifecycle::Declared,
                Some(r) => Lifecycle::Grid(grid_config(r)?),
            };
            config_from(
                manifest,
                4,
                v4.v3.v2,
                lifecycle,
                Some(v4.reference),
                None,
                Later::default(),
            )
        }
        5 => {
            let v5: InitialConfigV5 = decode_block(&manifest.initial_config, "initial_config")?;
            let lifecycle = match v5.v4.v3.grid {
                None => Lifecycle::Declared,
                Some(r) => Lifecycle::Grid(grid_config(r)?),
            };
            let risk = risk_of(v5.risk)?;
            config_from(
                manifest,
                5,
                v5.v4.v3.v2,
                lifecycle,
                Some(v5.v4.reference),
                Some(risk),
                Later::default(),
            )
        }
        6..=CONFIG_SCHEMA_LOCKSTEP_EXT => {
            let mut external_feeds = Vec::new();
            let (v6, external) = if version_is(manifest, 8) {
                let v8: InitialConfigV8 = decode_block(&manifest.initial_config, "initial_config")?;
                if v8.external_feeds.is_empty() {
                    return Err(RunFileError::InvalidConfig {
                        field: "external_feeds",
                    });
                }
                external_feeds = v8
                    .external_feeds
                    .into_iter()
                    .map(feed_spec)
                    .collect::<Result<_, _>>()?;
                (v8.v7.v6, external_accounts(v8.v7.external))
            } else if version_is(manifest, 7) || is_lockstep(manifest.initial_config.version) {
                let v7: InitialConfigV7 = decode_block(&manifest.initial_config, "initial_config")?;
                (v7.v6, external_accounts(v7.external))
            } else {
                (
                    decode_block::<InitialConfigV6>(&manifest.initial_config, "initial_config")?,
                    Vec::new(),
                )
            };
            let version = manifest.initial_config.version;
            let v5 = v6.v5;
            let lifecycle = match v5.v4.v3.grid {
                None => Lifecycle::Declared,
                Some(r) => Lifecycle::Grid(grid_config(r)?),
            };
            let risk = risk_of(v5.risk)?;
            config_from(
                manifest,
                version,
                v5.v4.v3.v2,
                lifecycle,
                Some(v5.v4.reference),
                Some(risk),
                Later {
                    vol: Some(vol_source(v6.book_vol)),
                    external,
                    external_feeds,
                },
            )
        }
        version => Err(RunFileError::ConfigSchema {
            block: "initial_config",
            schema: manifest.initial_config.schema,
            version,
        }),
    }
}

/// The records of config schema 6 and later: the volatility source
/// (version 6), the external accounts (version 7) and the external feeds
/// (version 8).
#[derive(Default)]
struct Later {
    vol: Option<VolSource>,
    external: Vec<ExternalAccount>,
    external_feeds: Vec<xynthex_driver::external::ExternalFeedSpec>,
}

fn version_is(manifest: &Manifest, v: u16) -> bool {
    manifest.initial_config.version == v
}

/// [`config_of`] for one version, from its decoded initial config.
fn config_from(
    manifest: &Manifest,
    version: u16,
    initial: InitialConfig,
    lifecycle: Lifecycle,
    reference: Option<ReferenceRecord>,
    risk: Option<Risk>,
    later: Later,
) -> Result<Rm2Config, RunFileError> {
    let Later {
        vol,
        external,
        external_feeds,
    } = later;
    let (margin_rule, liquidation, fund) = risk.unwrap_or_default();
    let vol_source = vol.unwrap_or_default();
    let (option_mark_interval, index_source) = match &reference {
        None => (SimDuration(1_000_000_000), IndexSource::Fundamental),
        Some(r) => (r.option_mark_interval, index_source(r)?),
    };
    let (agents, relation_arb, controlled) = if is_lockstep(version) {
        let (v9, second, rate_limit) = if version == CONFIG_SCHEMA_LOCKSTEP_EXT {
            let v10: AgentsConfigV10 = decode_block(&manifest.agents, "agents")?;
            (v10.v9, v10.second, v10.rate_limit)
        } else {
            (
                decode_block::<AgentsConfigV9>(&manifest.agents, "agents")?,
                None,
                None,
            )
        };
        let c = v9.controlled;
        if c.id != AgentId(ARB.get()) || c.account != ARB || c.tier != Tier::External {
            return Err(RunFileError::InvalidConfig {
                field: "controlled",
            });
        }
        let controlled = crate::rm2::ControlledConfig {
            second: second.is_some(),
            rate_limit: rate_limit.map(|r| xynthex_core::risk::RateLimit {
                window: r.window,
                max_orders: r.max_orders,
            }),
            kind: c.kind,
            crate_name: c.crate_name,
            version: c.version,
            think: c.think,
            step: c.step,
        };
        // The second agent shares the first's descriptor and step; the
        // re-encoding below checks it field by field.
        (
            v9.v6.v5,
            v9.v6.relation_arb.map(rel_arb_params).transpose()?,
            Some(controlled),
        )
    } else if version >= 6 {
        let v6: AgentsConfigV6 = decode_block(&manifest.agents, "agents")?;
        (
            v6.v5,
            v6.relation_arb.map(rel_arb_params).transpose()?,
            None,
        )
    } else {
        (
            decode_block::<AgentsConfig>(&manifest.agents, "agents")?,
            None,
            None,
        )
    };
    let (fundamental, feedback) = rm2_fundamental_of(&manifest.fundamental, version)?;
    let StopCondition::AtTime(end) = manifest.run.stop else {
        return Err(RunFileError::InvalidConfig { field: "run.stop" });
    };
    let arb = AgentId(ARB.get());
    let cfg = Rm2Config {
        // Set from the trigger block by the caller.
        trigger_cap: xynthex_core::triggers::DEFAULT_CASCADE_CAP,
        seed: manifest.run.seed,
        duration: SimDuration(end.0),
        expiry: initial.expiry,
        window: initial.window,
        funding: initial.funding,
        step: fundamental.step,
        strikes: initial.strikes,
        tau: agents.tau,
        arbitrageur: agents.agents.iter().any(|a| a.id == arb),
        noise_every: agents.noise_every,
        option_mark_interval,
        index_source,
        lifecycle,
        margin_rule,
        liquidation,
        fund,
        relation_arb,
        vol_source,
        external,
        external_feeds,
        controlled,
        feedback,
    };
    cfg.validate()
        .map_err(|field| RunFileError::InvalidConfig { field })?;
    let [i, a, f] = config_blocks_at(&cfg, version).map_err(RunFileError::Body)?;
    if i != manifest.initial_config || a != manifest.agents || f != manifest.fundamental {
        return Err(RunFileError::ConfigMismatch);
    }
    // Config schema 9 is written with the lockstep group, and only with it.
    if is_lockstep(version) != manifest.lockstep.is_some() {
        return Err(RunFileError::InvalidConfig { field: "lockstep" });
    }
    if manifest.library.is_some() {
        return Err(RunFileError::InvalidConfig { field: "library" });
    }
    Ok(cfg)
}

/// The R-M2 fundamental block of a manifest whose other blocks carry
/// `version`, with the feedback it declares (XM6-23): version
/// [`CONFIG_SCHEMA_RM2_FEEDBACK`] holds the feedback record, whose `base`
/// must be `version`; any other block is `version` and reads as
/// `exogenous`.
fn rm2_fundamental_of(
    b: &Block,
    version: u16,
) -> Result<(FundamentalConfig, Feedback), RunFileError> {
    if b.version != CONFIG_SCHEMA_RM2_FEEDBACK {
        let f: FundamentalConfig = decode_block(b, "fundamental")?;
        if f.mode != MODE_EXOGENOUS {
            return Err(RunFileError::InvalidConfig {
                field: "fundamental.mode",
            });
        }
        return Ok((f, Feedback::Exogenous));
    }
    let f: FundamentalConfigFeedback = decode_block(b, "fundamental")?;
    let r = f.feedback;
    if r.base != version || !(CONFIG_SCHEMA..=CONFIG_SCHEMA_LOCKSTEP_EXT).contains(&r.base) {
        return Err(RunFileError::InvalidConfig {
            field: "feedback.base",
        });
    }
    if f.v1.mode != MODE_LINEAR_IMPACT {
        return Err(RunFileError::InvalidConfig {
            field: "fundamental.mode",
        });
    }
    let instruments =
        FeedbackKinds::from_bits(r.instruments).map_err(|_| RunFileError::InvalidConfig {
            field: "feedback.instruments",
        })?;
    Ok((
        f.v1,
        Feedback::LinearImpact(LinearImpactParams {
            lambda: r.lambda,
            instruments,
            cap: r.cap,
        }),
    ))
}

/// The manifest of a new run of `cfg`, without results.
///
/// # Errors
///
/// A [`TapeError`] if the fingerprint cannot be computed.
pub fn manifest(cfg: &Rm2Config, input: FingerprintInput) -> Result<Manifest, TapeError> {
    let mut m = manifest_without_run_id(cfg, input)?;
    // `RunId` (CORE 7.1): UUIDv5 of the scenario hash and the seed.
    identity::assign_run_id(&mut m)?;
    Ok(m)
}

/// [`manifest`] with an empty `run_id`, for a caller that changes the
/// scenario first and then assigns it.
fn manifest_without_run_id(
    cfg: &Rm2Config,
    input: FingerprintInput,
) -> Result<Manifest, TapeError> {
    let [initial_config, agents, fundamental] =
        config_blocks(cfg).map_err(|source| TapeError::Xenc {
            file: run::MANIFEST,
            source,
        })?;
    let m = Manifest {
        format: Format::CURRENT,
        run: Run {
            run_id: String::new(),
            seed: cfg.seed,
            start: SimTime(0),
            stop: StopCondition::AtTime(SimTime(cfg.duration.0)),
            clock_mode: ClockMode::Afap,
            speed_factor: Decimal::ONE,
            tier: Tier::CrossPlatform,
            external_participants: false,
        },
        build: running_build(&input),
        dependencies: Dependencies {
            core_set: input.core_set.clone(),
            agents: SortedVec::new(Vec::new()).expect("empty"),
        },
        core_fingerprint: input.fingerprint()?,
        fingerprint_input: input,
        initial_config,
        agents,
        fundamental,
        lockstep: None,
        library: None,
        refusals: None,
        benchmark: None,
        trigger_cap: trigger_block_of(cfg.trigger_cap),
        carry: None,
        results: None,
    };
    Ok(m)
}

/// One input body.
struct Body<'a>(&'a VenueInput);
/// A decoded body; a listing is resolved against the configuration.
enum Decoded {
    Input(VenueInput),
    Listing(Vec<u8>),
}

/// The tape body of one input, as [`write_run`] records it.
///
/// # Errors
///
/// An [`XencError`] if a value does not encode.
pub fn input_bytes(input: &VenueInput) -> Result<Vec<u8>, XencError> {
    to_bytes(&Body(input))
}

/// An input decoded from its tape body. A declared listing body is
/// resolved against its configuration by the replay of a run directory,
/// so it is refused here.
///
/// # Errors
///
/// An [`XencError`] for bytes that are not a canonical body, or a declared
/// listing.
pub fn input_from_bytes(bytes: &[u8]) -> Result<VenueInput, XencError> {
    match from_bytes::<Decoded>(bytes)? {
        Decoded::Input(input) => Ok(input),
        Decoded::Listing(_) => Err(XencError::Invalid {
            what: "a declared listing body",
        }),
    }
}

fn tag(out: &mut Vec<u8>, t: u8) -> Result<(), XencError> {
    t.encode(out)
}

fn encode_new(o: &NewOrder, out: &mut Vec<u8>) -> Result<(), XencError> {
    encode_owner(o.owner, out)?;
    o.account.encode(out)?;
    o.cl_ord_id.encode(out)?;
    o.instrument.encode(out)?;
    tag(out, matches!(o.side, Side::Sell).into())?;
    o.qty.encode(out)?;
    match o.kind {
        OrderKind::Limit { price, tif } => {
            tag(out, 0)?;
            price.encode(out)?;
            tag(
                out,
                match tif {
                    Tif::Gtc => 0,
                    Tif::Ioc => 1,
                    Tif::Fok => 2,
                },
            )
        }
        OrderKind::Market => tag(out, 1),
    }
}

/// True for an input that only ingress can produce (gateway.md 4, 5): a
/// session open or close, a speed change, or an order command of a
/// session. A stop is decided by [`check_ingress`], which knows the
/// scheduled stop. The matches are exhaustive, so a new input or command
/// variant does not compile until it is classified here.
#[must_use]
pub fn is_ingress_origin(input: &VenueInput) -> bool {
    match input {
        VenueInput::SessionOpen(_)
        | VenueInput::SessionClose(_)
        | VenueInput::SpeedChange(_)
        | VenueInput::PositionMode(_) => true,
        // An operator's adjustment comes through ingress, the driver's top
        // up of an agent does not: neither is ingress only.
        VenueInput::Stop
        | VenueInput::Fundamental(_)
        | VenueInput::Step(_)
        | VenueInput::AccountAdjust(_)
        | VenueInput::AccountOpen(_) => false,
        VenueInput::Order(CoreInput::Order(cmd)) => {
            let owner = match cmd {
                OrderCommand::New(o) => o.owner,
                OrderCommand::Cancel(c) => c.owner,
                OrderCommand::Replace(r) => r.owner,
                OrderCommand::MassCancel(m) => m.owner,
            };
            match owner {
                Owner::Session(_) => true,
                Owner::Agent(_) | Owner::Liquidation => false,
            }
        }
        VenueInput::Trigger(cmd) => match cmd.owner() {
            Owner::Session(_) => true,
            Owner::Agent(_) | Owner::Liquidation => false,
        },
    }
}

/// I16 (CORE 10.3 step 3): refuses an ingress-origin input in a run with no
/// external participants. A stop counts as one when it comes before the
/// scheduled stop of `stop` (`AtTime`), or when the run has no scheduled
/// stop (`Manual`); a stop condition by input count schedules its stop.
///
/// With `controlled` (the manifest declares a controlled agent, CORE 10.3
/// step 3; `docs/design/lockstep.md` 6) a stop before the scheduled one is
/// accepted: it is the stop of the controller's `end`. Every other
/// ingress-origin input is still refused. The clock mode does not key this
/// check.
///
/// # Errors
///
/// [`RunFileError::UnexpectedIngress`] at the first such input.
pub fn check_ingress<'a>(
    external_participants: bool,
    controlled: bool,
    stop: &StopCondition,
    inputs: impl IntoIterator<Item = (u64, SimTime, &'a VenueInput)>,
) -> Result<(), RunFileError> {
    if external_participants {
        return Ok(());
    }
    let early = |t: SimTime| match stop {
        StopCondition::AtTime(end) => t < *end,
        StopCondition::Manual => true,
        // No host accepts an `AfterInputs` manifest yet; when one does, this
        // arm must compare the stop's seq with the count instead.
        StopCondition::AfterInputs(_) => false,
    };
    for (seq, t, input) in inputs {
        let ingress = match input {
            VenueInput::Stop => !controlled && early(t),
            other => is_ingress_origin(other),
        };
        if ingress {
            return Err(RunFileError::UnexpectedIngress { seq });
        }
    }
    Ok(())
}

/// The `xenc` tag of a session close reason (XM4-07a); append only.
pub(crate) const fn close_reason_tag(r: CloseReason) -> u8 {
    match r {
        CloseReason::Logout => 0,
        CloseReason::Disconnect => 1,
        CloseReason::HeartbeatTimeout => 2,
        CloseReason::SlowConsumer => 3,
        CloseReason::Operator => 4,
    }
}

fn decode_close_reason(d: &mut Decoder<'_>) -> Result<CloseReason, XencError> {
    match u8::decode(d)? {
        0 => Ok(CloseReason::Logout),
        1 => Ok(CloseReason::Disconnect),
        2 => Ok(CloseReason::HeartbeatTimeout),
        3 => Ok(CloseReason::SlowConsumer),
        4 => Ok(CloseReason::Operator),
        _ => Err(XencError::Invalid {
            what: "close reason",
        }),
    }
}

pub(crate) fn encode_owner(o: Owner, out: &mut Vec<u8>) -> Result<(), XencError> {
    match o {
        Owner::Agent(a) => {
            tag(out, 0)?;
            a.encode(out)
        }
        Owner::Session(s) => {
            tag(out, 1)?;
            s.encode(out)
        }
        Owner::Liquidation => tag(out, 2),
    }
}

fn decode_owner(d: &mut Decoder<'_>) -> Result<Owner, XencError> {
    match u8::decode(d)? {
        0 => Ok(Owner::Agent(AgentId::decode(d)?)),
        1 => Ok(Owner::Session(SessionId::decode(d)?)),
        2 => Ok(Owner::Liquidation),
        _ => Err(XencError::Invalid { what: "owner" }),
    }
}

/// A new order of tag 10, with no flag; tag 22 appends its flags.
fn decode_new(d: &mut Decoder<'_>) -> Result<NewOrder, XencError> {
    Ok(NewOrder {
        flags: OrderFlags::NONE,
        owner: decode_owner(d)?,
        account: AccountId::decode(d)?,
        cl_ord_id: ClOrdId::decode(d)?,
        instrument: InstrumentId::decode(d)?,
        side: match u8::decode(d)? {
            0 => Side::Buy,
            1 => Side::Sell,
            _ => return Err(XencError::Invalid { what: "side" }),
        },
        qty: Lots::decode(d)?,
        kind: match u8::decode(d)? {
            0 => OrderKind::Limit {
                price: Ticks::decode(d)?,
                tif: match u8::decode(d)? {
                    0 => Tif::Gtc,
                    1 => Tif::Ioc,
                    2 => Tif::Fok,
                    _ => return Err(XencError::Invalid { what: "tif" }),
                },
            },
            1 => OrderKind::Market,
            _ => return Err(XencError::Invalid { what: "order kind" }),
        },
    })
}

impl Encode for Body<'_> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), XencError> {
        match self.0 {
            VenueInput::Stop => tag(out, 0),
            VenueInput::SpeedChange(k) => {
                tag(out, 16)?;
                k.encode(out)
            }
            VenueInput::SessionOpen(o) => {
                tag(out, 17)?;
                o.account.encode(out)?;
                o.cancel_on_disconnect.encode(out)
            }
            VenueInput::SessionClose(c) => {
                tag(out, 18)?;
                c.session.encode(out)?;
                tag(out, close_reason_tag(c.reason))
            }
            VenueInput::Fundamental(v) => {
                tag(out, 1)?;
                v.encode(out)
            }
            VenueInput::Step(step) => match step {
                VenueStep::Index => tag(out, 2),
                VenueStep::Fixings => tag(out, 3),
                VenueStep::Marks => tag(out, 4),
                VenueStep::PremiumSample => tag(out, 5),
                VenueStep::Funding => tag(out, 6),
                VenueStep::Expiry => tag(out, 7),
                VenueStep::Listing(list) => {
                    tag(out, 8)?;
                    listing_bytes(list)?.encode(out)
                }
                VenueStep::Collateral => tag(out, 9),
                // The grid listing is rebuilt from the manifest parameters
                // and the index at `t`, so the input carries no specs.
                VenueStep::GridListing => tag(out, 13),
                VenueStep::GridLifecycle => tag(out, 14),
                VenueStep::Liquidation => tag(out, 15),
            },
            VenueInput::Trigger(c) => {
                tag(out, 19)?;
                xynthex_core::triggers::encode_command(c, out)
            }
            VenueInput::AccountAdjust(a) => {
                tag(out, 20)?;
                a.account.encode(out)?;
                a.cash.encode(out)?;
                a.base.encode(out)
            }
            VenueInput::AccountOpen(a) => {
                tag(out, 21)?;
                a.account.encode(out)?;
                a.max_sessions.encode(out)?;
                a.cash.encode(out)?;
                a.base.encode(out)
            }
            VenueInput::PositionMode(c) => {
                tag(out, 24)?;
                c.account.encode(out)?;
                c.hedge.encode(out)
            }
            VenueInput::Order(CoreInput::Order(cmd)) => match cmd {
                // An order with no flag keeps tag 10 and its bytes; one
                // with flags (post only, reduce only: issues #20, #21) is
                // tag 22, the same fields, then the flags' bits and, for an
                // iceberg order (ADR 0031), its display quantity.
                OrderCommand::New(o) if o.flags.is_none() => {
                    tag(out, 10)?;
                    encode_new(o, out)
                }
                OrderCommand::New(o) => {
                    tag(out, 22)?;
                    encode_new(o, out)?;
                    tag(out, o.flags.bits())?;
                    match o.flags.display {
                        None => Ok(()),
                        Some(display) => display.encode(out),
                    }
                }
                OrderCommand::Cancel(c) => {
                    tag(out, 11)?;
                    encode_owner(c.owner, out)?;
                    c.order.encode(out)
                }
                OrderCommand::Replace(r) => {
                    tag(out, 12)?;
                    encode_owner(r.owner, out)?;
                    r.order.encode(out)?;
                    r.price.encode(out)?;
                    r.qty.encode(out)
                }
                // Issue #22: owner, account, the instrument filter, the
                // side filter (0 none, 1 buy, 2 sell), the triggers flag.
                OrderCommand::MassCancel(m) => {
                    tag(out, 23)?;
                    encode_owner(m.owner, out)?;
                    m.account.encode(out)?;
                    m.instrument.encode(out)?;
                    tag(
                        out,
                        match m.side {
                            None => 0,
                            Some(Side::Buy) => 1,
                            Some(Side::Sell) => 2,
                        },
                    )?;
                    m.triggers.encode(out)
                }
            },
        }
    }
}

impl Decode for Decoded {
    const MIN_SIZE: usize = 1;
    fn decode(d: &mut Decoder<'_>) -> Result<Self, XencError> {
        let step = |s| Ok(Self::Input(VenueInput::Step(s)));
        let order = |c| Ok(Self::Input(VenueInput::Order(CoreInput::Order(c))));
        match u8::decode(d)? {
            0 => Ok(Self::Input(VenueInput::Stop)),
            1 => Ok(Self::Input(VenueInput::Fundamental(Decimal::decode(d)?))),
            2 => step(VenueStep::Index),
            3 => step(VenueStep::Fixings),
            4 => step(VenueStep::Marks),
            5 => step(VenueStep::PremiumSample),
            6 => step(VenueStep::Funding),
            7 => step(VenueStep::Expiry),
            8 => Ok(Self::Listing(Vec::<u8>::decode(d)?)),
            9 => step(VenueStep::Collateral),
            10 => order(OrderCommand::New(decode_new(d)?)),
            22 => {
                let mut o = decode_new(d)?;
                // Tag 22 carries at least one known flag: a flagless order
                // is tag 10, so every order has one encoding.
                let invalid = XencError::Invalid {
                    what: "order flags",
                };
                let bits = u8::decode(d)?;
                let shows = bits & OrderFlags::DISPLAY_BIT != 0;
                let Some(mut flags) = OrderFlags::from_bits(bits & !OrderFlags::DISPLAY_BIT) else {
                    return Err(invalid);
                };
                if shows {
                    flags.display = Some(Lots::decode(d)?);
                }
                if flags.is_none() {
                    return Err(invalid);
                }
                o.flags = flags;
                order(OrderCommand::New(o))
            }
            11 => order(OrderCommand::Cancel(CancelOrder {
                owner: decode_owner(d)?,
                order: OrderId::decode(d)?,
            })),
            12 => order(OrderCommand::Replace(ReplaceOrder {
                owner: decode_owner(d)?,
                order: OrderId::decode(d)?,
                price: Ticks::decode(d)?,
                qty: Lots::decode(d)?,
            })),
            23 => order(OrderCommand::MassCancel(MassCancel {
                owner: decode_owner(d)?,
                account: AccountId::decode(d)?,
                instrument: Option::<InstrumentId>::decode(d)?,
                side: match u8::decode(d)? {
                    0 => None,
                    1 => Some(Side::Buy),
                    2 => Some(Side::Sell),
                    _ => return Err(XencError::Invalid { what: "side" }),
                },
                triggers: bool::decode(d)?,
            })),
            13 => step(VenueStep::GridListing),
            14 => step(VenueStep::GridLifecycle),
            15 => step(VenueStep::Liquidation),
            16 => Ok(Self::Input(VenueInput::SpeedChange(Decimal::decode(d)?))),
            17 => Ok(Self::Input(VenueInput::SessionOpen(SessionOpen {
                account: AccountId::decode(d)?,
                cancel_on_disconnect: bool::decode(d)?,
            }))),
            18 => Ok(Self::Input(VenueInput::SessionClose(SessionClose {
                session: SessionId::decode(d)?,
                reason: decode_close_reason(d)?,
            }))),
            19 => Ok(Self::Input(VenueInput::Trigger(
                xynthex_core::triggers::decode_command(d)?,
            ))),
            20 => Ok(Self::Input(VenueInput::AccountAdjust(
                xynthex_core::venue::AccountAdjust {
                    account: AccountId::decode(d)?,
                    cash: i128::decode(d)?,
                    base: i128::decode(d)?,
                },
            ))),
            21 => Ok(Self::Input(VenueInput::AccountOpen(
                xynthex_core::venue::AccountOpen {
                    account: AccountId::decode(d)?,
                    max_sessions: u32::decode(d)?,
                    cash: i128::decode(d)?,
                    base: i128::decode(d)?,
                },
            ))),
            24 => Ok(Self::Input(VenueInput::PositionMode(
                xynthex_core::venue::PositionModeChange {
                    account: AccountId::decode(d)?,
                    hedge: bool::decode(d)?,
                },
            ))),
            _ => Err(XencError::Invalid { what: "input body" }),
        }
    }
}

/// One journal entry in `xenc`.
pub(crate) struct Entry<'a>(pub(crate) &'a JournalEntry);
/// A decoded journal entry.
struct DecodedEntry(JournalEntry);

fn encode_account(a: LedgerAccount, out: &mut Vec<u8>) -> Result<(), XencError> {
    match a {
        LedgerAccount::Participant(id) => {
            tag(out, 0)?;
            id.encode(out)
        }
        LedgerAccount::Ccp => tag(out, 1),
        LedgerAccount::Fees => tag(out, 2),
        LedgerAccount::External => tag(out, 3),
        LedgerAccount::Insurance => tag(out, 4),
    }
}

fn decode_account(d: &mut Decoder<'_>) -> Result<LedgerAccount, XencError> {
    match u8::decode(d)? {
        0 => Ok(LedgerAccount::Participant(AccountId::decode(d)?)),
        1 => Ok(LedgerAccount::Ccp),
        2 => Ok(LedgerAccount::Fees),
        3 => Ok(LedgerAccount::External),
        4 => Ok(LedgerAccount::Insurance),
        _ => Err(XencError::Invalid { what: "account" }),
    }
}

fn encode_refs(refs: Refs, out: &mut Vec<u8>) -> Result<(), XencError> {
    match refs {
        Refs::Fill {
            trade,
            exec,
            instrument,
        } => {
            tag(out, 0)?;
            trade.encode(out)?;
            exec.encode(out)?;
            instrument.encode(out)
        }
        Refs::FundingInstant(t) => {
            tag(out, 1)?;
            t.encode(out)
        }
        Refs::Settlement { instrument, expiry } => {
            tag(out, 2)?;
            instrument.encode(out)?;
            expiry.encode(out)
        }
        Refs::Endowment => tag(out, 3),
        Refs::Adl { instrument, exec } => {
            tag(out, 4)?;
            instrument.encode(out)?;
            exec.encode(out)
        }
        Refs::Account(a) => {
            tag(out, 5)?;
            a.encode(out)
        }
    }
}

/// A cause and what it refers to, as in a journal entry.
pub(crate) fn encode_cause_refs(
    cause: Cause,
    refs: Refs,
    out: &mut Vec<u8>,
) -> Result<(), XencError> {
    tag(out, cause_tag(cause))?;
    encode_refs(refs, out)
}

const fn cause_tag(c: Cause) -> u8 {
    match c {
        Cause::Endowment => 0,
        Cause::SpotTrade => 1,
        Cause::Premium => 2,
        Cause::Fee => 3,
        Cause::Rebate => 4,
        Cause::Realise => 5,
        Cause::Funding => 6,
        Cause::Exercise => 7,
        Cause::FuturesSettlement => 8,
        Cause::InsuranceDraw => 9,
        Cause::Adl => 10,
        Cause::Adjust => 11,
    }
}

fn decode_cause(d: &mut Decoder<'_>) -> Result<Cause, XencError> {
    Ok(match u8::decode(d)? {
        0 => Cause::Endowment,
        1 => Cause::SpotTrade,
        2 => Cause::Premium,
        3 => Cause::Fee,
        4 => Cause::Rebate,
        5 => Cause::Realise,
        6 => Cause::Funding,
        7 => Cause::Exercise,
        8 => Cause::FuturesSettlement,
        9 => Cause::InsuranceDraw,
        10 => Cause::Adl,
        11 => Cause::Adjust,
        _ => return Err(XencError::Invalid { what: "cause" }),
    })
}

impl Encode for Entry<'_> {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), XencError> {
        let e = self.0;
        e.seq.encode(out)?;
        e.t.encode(out)?;
        tag(out, cause_tag(e.cause))?;
        tag(out, matches!(e.asset, Asset::Base).into())?;
        encode_account(e.debit, out)?;
        encode_account(e.credit, out)?;
        e.amount.encode(out)?;
        encode_refs(e.refs, out)
    }
}

impl Decode for DecodedEntry {
    const MIN_SIZE: usize = 8 + 8 + 1 + 1 + 1 + 1 + 16 + 1;
    fn decode(d: &mut Decoder<'_>) -> Result<Self, XencError> {
        Ok(Self(JournalEntry {
            seq: Seq::decode(d)?,
            t: SimTime::decode(d)?,
            cause: decode_cause(d)?,
            asset: match u8::decode(d)? {
                0 => Asset::Quote,
                1 => Asset::Base,
                _ => return Err(XencError::Invalid { what: "asset" }),
            },
            debit: decode_account(d)?,
            credit: decode_account(d)?,
            amount: i128::decode(d)?,
            refs: match u8::decode(d)? {
                0 => Refs::Fill {
                    trade: TradeId::decode(d)?,
                    exec: ExecId::decode(d)?,
                    instrument: InstrumentId::decode(d)?,
                },
                1 => Refs::FundingInstant(SimTime::decode(d)?),
                2 => Refs::Settlement {
                    instrument: InstrumentId::decode(d)?,
                    expiry: SimTime::decode(d)?,
                },
                3 => Refs::Endowment,
                4 => Refs::Adl {
                    instrument: InstrumentId::decode(d)?,
                    exec: ExecId::decode(d)?,
                },
                5 => Refs::Account(AccountId::decode(d)?),
                _ => return Err(XencError::Invalid { what: "refs" }),
            },
        }))
    }
}

/// Appends every input with its outputs, in order.
fn append<S: Sink>(
    tape: &mut TapeWriter<S>,
    recorded: &[Recorded],
    outputs: &[(u64, Vec<u8>)],
    journal: &[JournalEntry],
) -> Result<(), RunFileError> {
    let mut lines = outputs.iter().peekable();
    let mut entries = journal.iter().peekable();
    for r in recorded {
        let body = to_bytes(&Body(&r.input)).map_err(RunFileError::Body)?;
        let header = InputHeader {
            seq: Seq(r.seq),
            t: r.key.t,
            class: r.key.class,
            sub: r.key.sub,
        };
        tape.begin_input(header, u16::from(body[0]) + 1, &body)?;
        while let Some((_, line)) = lines.next_if(|(seq, _)| *seq == r.seq) {
            tape.append_output(KIND_OUTPUT_LINE, line)?;
        }
        while let Some(entry) = entries.next_if(|e| e.seq.get() <= r.seq) {
            let bytes = to_bytes(&Entry(entry)).map_err(RunFileError::Body)?;
            tape.append_output(KIND_JOURNAL_ENTRY, &bytes)?;
        }
        tape.end_input()?;
    }
    if lines.next().is_some() {
        return Err(RunFileError::BadOutputLine);
    }
    if entries.next().is_some() {
        return Err(RunFileError::BadJournal);
    }
    Ok(())
}

/// Writes a finished run to the new directory `dir` and seals it.
///
/// The recorded form of a run's end (CORE 10.2), for every end the driver
/// returns: no wildcard, so a new end cannot be recorded as `Completed` by
/// default (XM4-09 review R2). The scheduled stop condition is recorded as
/// `Completed`, the stop condition met; the operator's stop (run control)
/// as `Stopped` (XM4-16). A schedule rejection is recorded with its error's own encoding
/// ([`ScheduleError::encode`](xynthex_driver::scheduler::ScheduleError::encode)),
/// so every end is written.
#[must_use]
pub fn end_reason(end: RunEnd) -> EndReason {
    use xynthex_driver::scheduler::AbortCause as Driver;
    use xynthex_tape::manifest::AbortCause as Recorded;
    match end {
        RunEnd::Completed { .. }
        | RunEnd::Stopped {
            by_operator: false, ..
        } => EndReason::Completed,
        RunEnd::Stopped {
            by_operator: true, ..
        } => EndReason::Stopped,
        RunEnd::Fatal { seq } => EndReason::Fatal { seq: Seq(seq) },
        RunEnd::Aborted { cause, .. } => EndReason::Aborted {
            cause: match cause {
                Driver::Class4Limit { t, limit } => Recorded::Class4Limit { t, limit },
                Driver::SeqExhausted => Recorded::SeqExhausted,
                Driver::HubGone => Recorded::HubGone,
                Driver::Schedule(error) => Recorded::Schedule {
                    error: error.encode(),
                },
            },
        },
    }
}

/// The directory gets the execution line in `diag/` ([`write_execution_line`])
/// unless the run had an ingress queue: such a run brings its own `diag/`,
/// and without one from the caller it has no `ExecutionId`.
///
/// # Errors
///
/// A [`RunFileError`] if the run is not sealed or the tape refuses it.
pub fn write_run(
    dir: &Path,
    cfg: &Rm2Config,
    live: &Rm2Run,
    input: FingerprintInput,
) -> Result<Manifest, RunFileError> {
    let results = live
        .tape
        .sealed
        .as_ref()
        .ok_or(RunFileError::NotSealedLive)?;
    // A controlled agent runs only in lockstep: its runs are written by
    // [`write_lockstep_run`].
    if cfg.controlled.is_some() {
        return Err(RunFileError::InvalidConfig {
            field: "controlled",
        });
    }
    let end = end_reason(results.end);
    let mut m = manifest(cfg, input)?;
    if live.ingress {
        // A run with an ingress queue accepts external participants, set at
        // start, whatever its tape holds (gateway.md 3.5; CORE 10.2).
        m.run.external_participants = true;
        m.run.tier = Tier::External;
    }
    let mut w = RunWriter::create(dir, m, OutputMode::Persist, false)?;
    append(
        w.tape(),
        &live.tape.recorded,
        &live.tape.encoded,
        live.venue.exchange().ledger().journal(),
    )?;
    let manifest = w.seal(end)?.manifest;
    if !live.ingress {
        // A run with an ingress queue brings its own `diag/`.
        write_execution_line(dir);
    }
    Ok(manifest)
}

/// True if `t` is a decision instant `b_j = (j + 1) * step` of the
/// controlled agents of `cfg` (ADR 0016 sections 3 and 15).
fn decision_instant(cfg: &Rm2Config, t: SimTime) -> bool {
    cfg.controlled
        .as_ref()
        .is_some_and(|c| c.step.0 > 0 && t.0 > 0 && t.0.is_multiple_of(c.step.0))
}

/// Writes a finished lockstep R-M2 episode ([`crate::lockstep`]) to the new
/// directory `dir` and seals it with its lockstep outcome
/// (`docs/design/lockstep.md` 8): the manifest of `cfg`, whose config
/// schema 9 records the controlled agent and its decision step, with clock
/// mode `Lockstep`, tier `External` and the lockstep `group`; the controlled
/// ids and the step enter the scenario hash and so the `RunId`. It replays
/// with [`replay_run_dir`] like any R-M2 run.
///
/// As built, `outputs.xt` is persisted (`OutputMode::Persist`), as for every
/// R-M2 run directory; lockstep.md 5.1 allows the gate run to keep the
/// `output_hash` only, and the registry (XM5-09) decides what it stores.
///
/// # Errors
///
/// A [`RunFileError`] if the tape refuses the run.
#[allow(clippy::too_many_arguments)]
pub fn write_lockstep_run(
    dir: &Path,
    cfg: &Rm2Config,
    tape: &crate::rm2::Tape,
    journal: &[JournalEntry],
    group: xynthex_tape::manifest::Lockstep,
    outcome: xynthex_tape::manifest::LockstepOutcome,
    end: RunEnd,
    input: FingerprintInput,
) -> Result<Manifest, RunFileError> {
    write_lockstep_run_refused(dir, cfg, tape, journal, group, outcome, &[], end, input)
}

/// As [`write_lockstep_run`], with the refused actions of the episode
/// (ADR 0016 section 15): each `(agent, b_j)` whose action the environment
/// refused. Empty, the manifest is that of [`write_lockstep_run`], byte
/// for byte.
///
/// # Errors
///
/// As [`write_lockstep_run`], and [`RunFileError::InvalidConfig`] for a
/// refusal of an agent that is not controlled or a repeated one.
#[allow(clippy::too_many_arguments)]
pub fn write_lockstep_run_refused(
    dir: &Path,
    cfg: &Rm2Config,
    tape: &crate::rm2::Tape,
    journal: &[JournalEntry],
    group: xynthex_tape::manifest::Lockstep,
    outcome: xynthex_tape::manifest::LockstepOutcome,
    refusals: &[(AgentId, SimTime)],
    end: RunEnd,
    input: FingerprintInput,
) -> Result<Manifest, RunFileError> {
    write_lockstep_with_mode(
        dir,
        cfg,
        tape,
        journal,
        (group, outcome, refusals),
        end,
        input,
        OutputMode::Persist,
    )
}

/// As [`write_lockstep_run_refused`], with no `outputs.xt`: the outputs are
/// hashed only (`OutputMode::HashOnly`), as a benchmark episode entry
/// stores them (`docs/design/registry.md` 12.3, form `episode`). The
/// replay rebuilds them to `output_hash`.
///
/// # Errors
///
/// As [`write_lockstep_run_refused`].
#[expect(
    clippy::too_many_arguments,
    reason = "the run, its tape, journal, group, end and build"
)]
pub fn write_lockstep_episode(
    dir: &Path,
    cfg: &Rm2Config,
    tape: &crate::rm2::Tape,
    journal: &[JournalEntry],
    group: xynthex_tape::manifest::Lockstep,
    outcome: xynthex_tape::manifest::LockstepOutcome,
    refusals: &[(AgentId, SimTime)],
    end: RunEnd,
    input: FingerprintInput,
) -> Result<Manifest, RunFileError> {
    write_lockstep_with_mode(
        dir,
        cfg,
        tape,
        journal,
        (group, outcome, refusals),
        end,
        input,
        OutputMode::HashOnly,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "the run, its tape, journal, group, end and build"
)]
fn write_lockstep_with_mode(
    dir: &Path,
    cfg: &Rm2Config,
    tape: &crate::rm2::Tape,
    journal: &[JournalEntry],
    (group, outcome, refusals): (
        xynthex_tape::manifest::Lockstep,
        xynthex_tape::manifest::LockstepOutcome,
        &[(AgentId, SimTime)],
    ),
    end: RunEnd,
    input: FingerprintInput,
    mode: OutputMode,
) -> Result<Manifest, RunFileError> {
    // Schema 9 and the lockstep group go together: the group's controlled
    // ids are exactly the configuration's controlled agent.
    if cfg.controlled.is_none() {
        return Err(RunFileError::InvalidConfig {
            field: "controlled",
        });
    }
    let ids: Vec<u32> = cfg
        .controlled
        .as_ref()
        .map(|c| c.agents().iter().map(|(a, _)| a.0).collect())
        .unwrap_or_default();
    if group.controlled().collect::<Vec<u32>>() != ids {
        return Err(RunFileError::InvalidConfig { field: "lockstep" });
    }
    let mut m = manifest_without_run_id(cfg, input)?;
    m.run.clock_mode = ClockMode::Lockstep;
    m.run.tier = Tier::External;
    m.lockstep = Some(group);
    if refusals.iter().any(|(_, t)| !decision_instant(cfg, *t)) {
        return Err(RunFileError::InvalidConfig { field: "refusals" });
    }
    if !refusals.is_empty() {
        let list: Vec<(u32, SimTime)> = refusals.iter().map(|(a, t)| (a.0, *t)).collect();
        m.refusals = Some(
            SortedVec::from_unsorted(list)
                .map_err(|_| RunFileError::InvalidConfig { field: "refusals" })?,
        );
    }
    identity::assign_run_id(&mut m)?;
    let mut w = RunWriter::create(dir, m, mode, false)?;
    append(w.tape(), &tape.recorded, &tape.encoded, journal)?;
    let manifest = w.seal_with(end_reason(end), Some(outcome))?.manifest;
    write_execution_line(dir);
    Ok(manifest)
}

/// The seed free scenario hash (CORE 7.1) of the lockstep runs of `cfg`
/// with controlled agents `controlled`: the hash [`write_lockstep_run`]
/// gives every episode of the configuration, whatever its seed, role or
/// policy. A training block declares it before any episode runs.
///
/// # Errors
///
/// As [`write_lockstep_run`] for the configuration and its manifest.
pub fn lockstep_scenario_hash(
    cfg: &Rm2Config,
    max_commands: u64,
    input: FingerprintInput,
) -> Result<[u8; 32], RunFileError> {
    let ids: Vec<(u32, [u8; 32])> = cfg
        .controlled
        .as_ref()
        .map(|c| c.agents().iter().map(|(a, _)| (a.0, [0; 32])).collect())
        .ok_or(RunFileError::InvalidConfig {
            field: "controlled",
        })?;
    let mut m = manifest_without_run_id(cfg, input)?;
    m.run.clock_mode = ClockMode::Lockstep;
    m.run.tier = Tier::External;
    m.lockstep = Some(xynthex_tape::manifest::Lockstep {
        max_commands,
        role: xynthex_tape::manifest::EvalRole::Training,
        training_ref: None,
        agents: xynthex_types::xenc::SortedVec::new(ids)
            .map_err(|_| RunFileError::InvalidConfig { field: "lockstep" })?,
    });
    Ok(identity::scenario_hash(&m)?)
}

/// The journal of a replayed run: the frames of `outputs.xt` when the run
/// directory holds it, else the replay's own journal, which the replayed
/// `output_hash` already covers (an episode entry stores no `outputs.xt`;
/// `docs/design/registry.md` 12.3).
fn journal_of(dir: &Path, replayed: &[JournalEntry]) -> Result<Vec<JournalEntry>, RunFileError> {
    if dir.join(run::OUTPUTS).exists() {
        read_journal(dir)
    } else {
        Ok(replayed.to_vec())
    }
}

/// Reads the journal frames of `outputs.xt`.
fn read_journal(dir: &Path) -> Result<Vec<JournalEntry>, RunFileError> {
    let file = File::open(dir.join(run::OUTPUTS)).map_err(|e| RunFileError::Io(e.to_string()))?;
    let mut reader = OutputReader::new(BufReader::new(file));
    let mut journal = Vec::new();
    while let Some(rec) = reader.next_output()? {
        if rec.kind == KIND_JOURNAL_ENTRY {
            let entry = from_bytes::<DecodedEntry>(&rec.body).map_err(RunFileError::Body)?;
            journal.push(entry.0);
        }
    }
    Ok(journal)
}

/// Checks that `journal` rebuilds `balances` (plan section 6 item 3).
///
/// # Errors
///
/// [`RunFileError::BalancesMismatch`] if it does not.
pub fn check_journal_balances(
    journal: &[JournalEntry],
    balances: BTreeMap<LedgerAccount, [i128; 2]>,
) -> Result<(), RunFileError> {
    let rebuilt = replay_journal(journal).map_err(|_| RunFileError::BalancesMismatch)?;
    if non_zero(rebuilt) != non_zero(balances) {
        return Err(RunFileError::BalancesMismatch);
    }
    Ok(())
}

/// The balances without the accounts at zero: a journal names only the
/// accounts it moved.
fn non_zero(balances: BTreeMap<LedgerAccount, [i128; 2]>) -> BTreeMap<LedgerAccount, [i128; 2]> {
    balances.into_iter().filter(|(_, b)| *b != [0, 0]).collect()
}

/// Verifies `dir` and replays its input tape on a fresh venue built from
/// its manifest (CORE 10.3), checking the sealed output hash.
///
/// # Errors
///
/// A [`RunFileError`] for a corrupt, torn, unsealed or incompatible run, a
/// manifest whose configuration cannot be read ([`config_of`]), a different
/// output hash, a sum that is not zero after an input, or a journal on the
/// tape that does not rebuild the final balances.
pub fn replay_run_dir(dir: &Path, running: &FingerprintInput) -> Result<ReplayedRun, RunFileError> {
    replay_checked(dir, None, running, &mut Afap, false)
}

/// As [`replay_run_dir`], for a directory that must hold a run of `cfg`.
///
/// # Errors
///
/// As [`replay_run_dir`], and [`RunFileError::ConfigMismatch`] if the
/// manifest records another configuration.
pub fn replay_dir(
    dir: &Path,
    cfg: &Rm2Config,
    running: &FingerprintInput,
) -> Result<ReplayedRun, RunFileError> {
    replay_dir_with_mode(dir, cfg, running, &mut Afap)
}

/// As [`replay_dir`], with `mode` deciding when each input is applied.
///
/// # Errors
///
/// As [`replay_dir`].
pub fn replay_dir_with_mode<W: Pacing>(
    dir: &Path,
    cfg: &Rm2Config,
    running: &FingerprintInput,
    mode: &mut W,
) -> Result<ReplayedRun, RunFileError> {
    replay_checked(dir, Some(cfg), running, mode, false)
}

fn replay_checked<W: Pacing>(
    dir: &Path,
    expected: Option<&Rm2Config>,
    running: &FingerprintInput,
    mode: &mut W,
    allow_core_drift: bool,
) -> Result<ReplayedRun, RunFileError> {
    let report = run::verify_dir(dir, running, allow_core_drift)?;
    if !report.sealed {
        return Err(RunFileError::Unsealed);
    }
    let config = config_of(&report.manifest)?;
    if expected.is_some_and(|e| *e != config) {
        return Err(RunFileError::ConfigMismatch);
    }
    let cfg = &config;
    let refusals: Vec<(AgentId, SimTime)> = report
        .manifest
        .refusals
        .as_ref()
        .map(|r| {
            r.as_slice()
                .iter()
                .map(|(a, t)| (AgentId(*a), *t))
                .collect()
        })
        .unwrap_or_default();
    if refusals.iter().any(|(_, t)| !decision_instant(cfg, *t)) {
        return Err(RunFileError::Tape(TapeError::Xenc {
            file: run::MANIFEST,
            source: XencError::Invalid {
                what: "a refusal at an instant that is not a decision instant",
            },
        }));
    }
    let results = report.manifest.results.ok_or(RunFileError::Unsealed)?;
    let file = File::open(dir.join(run::INPUTS)).map_err(|e| RunFileError::Io(e.to_string()))?;
    let mut reader = InputReader::new(BufReader::new(file));
    let mut recorded = Vec::new();
    while let Some(rec) = reader.next_input()? {
        let seq = rec.header.seq.get();
        let input = match from_bytes::<Decoded>(&rec.body).map_err(RunFileError::Body)? {
            Decoded::Input(input) => input,
            Decoded::Listing(text) => {
                let list = listings(cfg);
                if listing_bytes(&list).map_err(RunFileError::Body)? != text {
                    return Err(RunFileError::ListingMismatch { seq });
                }
                VenueInput::Step(VenueStep::Listing(list))
            }
        };
        recorded.push(Recorded {
            seq,
            key: OrderKey {
                t: rec.header.t,
                class: rec.header.class,
                sub: rec.header.sub,
                ins: seq,
            },
            input,
        });
    }
    check_ingress(
        report.manifest.run.external_participants,
        report.manifest.lockstep.is_some(),
        &report.manifest.run.stop,
        recorded.iter().map(|r| (r.seq, r.key.t, &r.input)),
    )?;
    let (outputs, encoded, venue) =
        replay_venue_paced(cfg, &recorded, mode).map_err(RunFileError::Replay)?;
    let mut again = TapeWriter::new(Vec::new(), None, Vec::new(), false);
    let ledger = venue.exchange().ledger();
    append(&mut again, &recorded, &encoded, ledger.journal())?;
    let summary = again.seal()?;
    if summary.output_hash != results.output_hash {
        return Err(RunFileError::OutputHashMismatch);
    }
    // The output hash covers the journal frames, so the journal read here is
    // the replay's.
    let journal = journal_of(dir, ledger.journal())?;
    check_journal_balances(&journal, ledger.balances())?;
    Ok(ReplayedRun {
        conformance: report.conformance,
        config,
        journal,
        outputs,
        venue,
        recorded,
        output_hash: results.output_hash,
        refusals,
    })
}

/// The account of each controlled agent of a lockstep run, by `AgentId`
/// (XM5-09b; plan 6.1, the scored account): in the R-M2 lockstep variant
/// agent 2 trades on the arbitrageur's account [`ARB`]. `None` for a run
/// with no lockstep group or of a family that has no controlled agent.
#[must_use]
pub fn controlled_accounts(manifest: &Manifest) -> Option<Vec<(u32, AccountId)>> {
    let lockstep = manifest.lockstep.as_ref()?;
    if is_rfull(manifest) {
        // XM6-22: the accounts the configuration declares for the
        // controlled agents, looked up by id.
        let cfg = rfull_config_of(manifest).ok()?;
        let agents = cfg.controlled.as_ref()?.agents();
        return lockstep
            .controlled()
            .map(|a| {
                agents
                    .iter()
                    .find(|(id, _)| id.0 == a)
                    .map(|(_, account)| (a, *account))
            })
            .collect();
    }
    let cfg = config_of(manifest).ok()?;
    let slots = cfg.controlled.as_ref()?.agents();
    // Each controlled agent's own account: [`ARB`] for agent 2, the second
    // slot's for agent 3 (XM6-25: a format 2 block reads every slot).
    lockstep
        .controlled()
        .map(|a| {
            slots
                .iter()
                .find(|(id, _)| id.0 == a)
                .map(|(_, acc)| (a, *acc))
        })
        .collect()
}

/// A verified run directory as `xynthex-metrics` reads it (XM5-09b;
/// DES-METRICS 2, "Inputs", and 9.1): each input with its instant, the
/// outputs a replay gives for it, the journal of the replay (which the
/// sealed `output_hash` covers), the run's option chains (DES-METRICS 6)
/// and its reference price intervals (DES-METRICS 4).
pub struct RunSteps {
    /// Each input: its seq, its instant and the input.
    pub inputs: Vec<(u64, SimTime, VenueInput)>,
    /// The outputs of each input, in order.
    pub outputs: Vec<Vec<xynthex_core::venue::VenueOutput>>,
    /// The journal, in tape order.
    pub journal: Vec<JournalEntry>,
    /// The option chains, one per listed expiry: the one gated chain of
    /// an R-M2 run, every chain of an R-FULL family run.
    pub chains: Vec<xynthex_metrics::tape::ParityChain>,
    /// The reference price intervals, each lane's `D_max`.
    pub intervals: xynthex_metrics::pnl::Intervals,
}

/// Replays `dir` (as [`replay_any`] does, without core drift) and returns
/// its steps for the results file.
///
/// # Errors
///
/// The replay's [`RunFileError`].
pub fn run_steps(dir: &Path, running: &FingerprintInput) -> Result<RunSteps, RunFileError> {
    let bytes =
        std::fs::read(dir.join(run::MANIFEST)).map_err(|e| RunFileError::Io(e.to_string()))?;
    let manifest = Manifest::from_file(&bytes).ok().map(|(m, _)| m);
    if manifest.as_ref().is_some_and(is_rfull) {
        let r = replay_rfull_checked(dir, running, false)?;
        let recorded = read_unverified_inputs(dir)?;
        let (outputs, venue) =
            crate::rfull::replay_outputs(&r.config, &recorded).map_err(RunFileError::Io)?;
        let inputs: Vec<(u64, SimTime, VenueInput)> = recorded
            .into_iter()
            .map(|(seq, key, input)| (seq, key.t, input))
            .collect();
        return Ok(RunSteps {
            chains: crate::rfull::parity_chains(&r.config, &inputs, &outputs)
                .map_err(RunFileError::Gate)?,
            intervals: crate::rfull::reference_intervals(),
            inputs,
            outputs,
            journal: venue.exchange().ledger().journal().to_vec(),
        });
    }
    let r = replay_checked(dir, None, running, &mut Afap, false)?;
    let outputs =
        crate::rm2::replay_outputs(&r.config, &r.recorded).map_err(RunFileError::Replay)?;
    Ok(RunSteps {
        chains: crate::rm2::parity_chains(&r.config).map_err(RunFileError::Gate)?,
        intervals: crate::rm2::reference_intervals(&r.config),
        inputs: r
            .recorded
            .into_iter()
            .map(|x| (x.seq, x.key.t, x.input))
            .collect(),
        outputs,
        journal: r.journal,
    })
}

// ---- R-FULL and R-M3 run files (XM3-20b) ----

/// Schema id of the R-FULL initial config block (R-FULL and R-M3).
const SCHEMA_RFULL_INITIAL: u16 = 4;
/// Schema id of the R-FULL agents block.
const SCHEMA_RFULL_AGENTS: u16 = 5;
/// Schema id of the R-FULL fundamental block.
const SCHEMA_RFULL_FUNDAMENTAL: u16 = 6;
/// The R-FULL config schema version this build writes. Version 1 (XM3-20b)
/// is read too: it means the M2 rule, no liquidation, no fund and no
/// leveraged account. Version 2 (XM3-20c) appends the risk record (as R-M2
/// version 5) to the initial config and the leveraged account to the
/// agents block.
///
/// Version 3 (XM3-20d) appends the noise focus of the relation variant to
/// the agents block; a version 1 or 2 manifest reads with no focus.
///
/// Version 4 (XM4-07b) appends the declared external accounts to the
/// initial config; the agents block keeps the version 3 layout. A version
/// 1 to 3 manifest reads with none.
pub const RFULL_CONFIG_SCHEMA: u16 = 4;

/// The R-FULL block version of a run with declared external feeds (XM4-09,
/// after XM4-07b's version 4): version 4's blocks, the initial config
/// followed by the feeds (`docs/design/gateway.md` 7.1). A run without
/// external feeds keeps version 4, so its manifest is unchanged.
pub const RFULL_CONFIG_SCHEMA_FEEDS: u16 = 5;

/// The R-FULL block version of a library scenario (XM5-10, DES-SCEN 6.2):
/// version 4's blocks, with the manifest's library extension (the scenario
/// block, schema id 7, and the occurrence block, schema id 8) required. It
/// is written only for a library scenario, so every other manifest, and
/// [`CONFIG_SCHEMA`] in the core fingerprint, is unchanged (as
/// [`RFULL_CONFIG_SCHEMA_FEEDS`]).
pub const RFULL_CONFIG_SCHEMA_LIBRARY: u16 = 6;

/// The R-FULL fundamental block version of a run with feedback on (XM6-13,
/// ADR 0017 section 2): the fundamental block, with mode 1
/// (`linear-impact`), followed by the feedback record (`base`, `lambda`,
/// `instruments`, `cap`). Unlike versions 5 and 6, which exclude each
/// other, it composes with every base: the initial config and agents
/// blocks, and the library extension, are those of version `base` (4, 5,
/// 6 or [`RFULL_CONFIG_SCHEMA_LOCKSTEP`], 8) and carry version `base`. It is written only for a feedback run,
/// so every exogenous manifest is unchanged; versions 1 to 6 read as
/// `exogenous`.
/// `lambda` and `cap` are recorded normalised.
///
/// Only the R-FULL host runs the live adapter (ADR 0017 section 2); the
/// R-M2 lockstep host gets its feedback record with XM6-22 and XM6-23.
pub const RFULL_CONFIG_SCHEMA_FEEDBACK: u16 = 7;

/// The R-FULL block version of a lockstep run (XM6-22; ADR 0016 section
/// 13, DES-MARL 3): version 4's initial config, the agents block of
/// version 3 followed by the controlled agents' record, so their ids,
/// descriptor and decision step enter the scenario hash and the `RunId`.
/// The library extension is present for a library scenario and absent
/// otherwise. A feedback run writes its fundamental block at version
/// [`RFULL_CONFIG_SCHEMA_FEEDBACK`] over base 8, so a lockstep run with
/// feedback has both. It is written only for a run with controlled agents, so
/// every other manifest is unchanged.
///
/// Version 10 since XM6-27: the controlled record carries the decision
/// offset; version 8 (no offset, decisions on the step grid) is no longer
/// read, its runs being off the current schedule.
pub const RFULL_CONFIG_SCHEMA_LOCKSTEP: u16 = 10;

/// The R-FULL block version of an in process baseline run (XM6-17b;
/// DES-BENCH 10.1): version 8's blocks, the agents block followed by the
/// baseline record (roster id, parameters, `max_commands`, `max_steps`), so the
/// baselines enter the scenario hash and the `RunId`. Written only for a
/// run with a baseline block, so every other manifest is unchanged.
///
/// Version 11 since XM6-27 (version 9's blocks with the decision offset in
/// the controlled record); version 9 is no longer read.
pub const RFULL_CONFIG_SCHEMA_BASELINE: u16 = 11;

/// The R-FULL fundamental block version of a run with a market profile
/// (XM8-26): the fundamental block followed by the base version of the
/// other blocks, the feedback record of a feedback run (as version
/// [`RFULL_CONFIG_SCHEMA_FEEDBACK`]) or none, and the profile. Like
/// version 7 it composes with every base, whose version the initial
/// config and agents blocks carry. It is written only for a run with a
/// profile (the `serve` presets `seconds` and `short`), so every other
/// manifest is unchanged.
pub const RFULL_CONFIG_SCHEMA_MARKET: u16 = 12;

/// The R-FULL fundamental block version of a continuous run (XM9-M4;
/// continuous market design 6, 9.3): like [`RFULL_CONFIG_SCHEMA_MARKET`]
/// (the base version of the other blocks, the feedback record or none, the
/// market profile or none) with the continuous record: the pull and the
/// agent top up thresholds. Only the fundamental block carries it.
pub const RFULL_CONFIG_SCHEMA_CONTINUOUS: u16 = 13;

/// The R-FULL fundamental block version of a run with a market profile
/// that funds on the epoch grid (QA item 58,
/// [`crate::rfull::RFullConfig::funding_on_grid`]): the block of
/// [`RFULL_CONFIG_SCHEMA_MARKET`] field by field, whose version says that
/// the premium samples and the funding instants are on the epoch grid of
/// their intervals (ECON 15.3) rather than counted from the start, a grid
/// instant at the start paid one second in
/// ([`crate::rfull::RFullConfig::first_funding`]). Written
/// by the `serve` presets `seconds` and `short`; a version 12 block keeps
/// its funding `H` after the start, so every run recorded before replays
/// as it ran.
pub const RFULL_CONFIG_SCHEMA_MARKET_GRID: u16 = 14;

/// The R-FULL fundamental block version of a run with a market profile
/// that funds on the epoch grid and has a population of its own: a roster
/// of linear makers ([`crate::rfull::MarketProfile::has_roster`]: extra
/// makers on a linear book, or a refill delay), a taker profile
/// ([`crate::rfull::RFullConfig::takers`]), or both. It is the block of
/// [`RFULL_CONFIG_SCHEMA_MARKET_GRID`] field by field, then the roster
/// (the base makers' refill delay, then the extra makers of the spot book,
/// of each future and of the perpetual, each with its levels, step, size,
/// size step, half spread, skew, inventory limit, requote threshold and
/// refill delay; decimals normalised; empty without a roster), then the
/// taker profile (every noise trader, signal taker, limit taker, parity
/// and relation arbitrageur with its parameters and latencies; empty
/// without a profile). It funds on the epoch grid as version 14, and a
/// roster or a taker profile is refused without it. Written by the `serve`
/// presets `seconds` and `short` ([`crate::rfull::MarketProfile::LAYERED`]
/// and [`crate::takers::TakerProfile::live`]); a run with neither keeps
/// version 12 or 14, so every run recorded before replays with one maker a
/// book and B4's noise traders, as it ran. The ids of the extra makers and
/// of the takers are in the agents block with every agent's.
pub const RFULL_CONFIG_SCHEMA_MARKET_POPULATION: u16 = 15;

/// The R-FULL fundamental block version of a run whose taker profile has a
/// market activity (feat/volume-activity,
/// [`crate::takers::TakerProfile::activity`]): the block of
/// [`RFULL_CONFIG_SCHEMA_MARKET_POPULATION`] field by field, then the
/// activity (the process: its grid step, half life and standard deviation
/// in thousandths, the excitation's half life and cap, the normaliser,
/// floor and cap in thousandths and the 24 hourly values; then the
/// triggers: the index move threshold in hundredths of a basis point and
/// its jump, the perpetual's and spot's lot thresholds, the trade jump and
/// the largest jump). Written by the `serve` presets `seconds` and `short`
/// ([`crate::takers::TakerProfile::live`]); a profile without an activity
/// keeps version 15 byte for byte, so every run recorded before replays
/// and re-simulates with the base rates, as it ran.
pub const RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY: u16 = 16;

/// The R-FULL fundamental block version of a run whose taker profile has a
/// market activity and the arbitrage desks' terms (feat/arb-packages,
/// [`crate::takers::TakerProfile::arbitrage`]): the block of
/// [`RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY`] field by field, then the desks'
/// taker rate in basis points. With it the profile's arbitrageurs pay that
/// tier when they take, and its relation arbitrageurs count one contract a
/// lot, read the tops a package sweeps and the funding rate before the
/// first record. Written by the `serve` presets `seconds` and `short`
/// ([`crate::takers::TakerProfile::live`]); a profile without the terms
/// keeps version 15 or 16 byte for byte, so every run recorded before
/// replays and re-simulates with its arbitrageurs as they ran.
pub const RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE: u16 = 17;

/// The R-FULL fundamental block version of a run with a transient order
/// flow impact (feat/liquidation-impact, ADR 0017 amendment,
/// [`crate::rfull::RFullConfig::impact_half_life`]): the block of
/// [`RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE`] field by field, its feedback
/// record `linear-impact`, then the impact's half life in fundamental
/// steps. Written by the `serve` presets `seconds` and `short`; a run
/// without a half life keeps version 17 (or the one before) byte for
/// byte, so every run recorded before replays and re-simulates as it ran.
pub const RFULL_CONFIG_SCHEMA_MARKET_IMPACT: u16 = 18;

/// The R-FULL fundamental block version of a run whose transient order flow
/// impact is bounded (QA N37, ADR 0017 section 2.1,
/// [`crate::rfull::RFullConfig::impact_level_cap`]): the block of
/// [`RFULL_CONFIG_SCHEMA_MARKET_IMPACT`] field by field, then the largest
/// impact level. Written by the `serve` presets `seconds` and `short`; a
/// run without a bound keeps version 18 (or the one before) byte for byte,
/// so every run recorded before replays and re-simulates as it ran.
pub const RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP: u16 = 19;

/// The R-FULL fundamental block version of a run whose taker profile has
/// value agents (ADR 0029, [`crate::takers::TakerProfile::value`]): the
/// block of [`RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP`] field by field, then
/// the agents. Written by the `serve` presets `seconds` and `short`; a run
/// without them keeps version 19 (or the one before) byte for byte, so
/// every run recorded before replays and re-simulates as it ran.
pub const RFULL_CONFIG_SCHEMA_MARKET_VALUE: u16 = 20;

/// The R-FULL fundamental block version of a run with market makers of
/// several books (ADR 0034, [`crate::rfull::RFullConfig::desks`]): the block
/// of [`RFULL_CONFIG_SCHEMA_MARKET_VALUE`] field by field, its value agents
/// possibly none, then the makers, at least one. A run without them keeps
/// version 20 (or the one before) byte for byte, so every run recorded
/// before replays and re-simulates as it ran.
pub const RFULL_CONFIG_SCHEMA_MARKET_DESKS: u16 = 21;

/// The R-FULL fundamental block version of a run where a market maker of
/// several books requotes each series by the move of its own mark
/// ([`crate::desks::DeskOptions::own_move`]): the block of
/// [`RFULL_CONFIG_SCHEMA_MARKET_DESKS`] field by field, then that move for each
/// maker, at least one of them set. A run of version 21 has none, so it
/// replays and re-simulates as it ran.
pub const RFULL_CONFIG_SCHEMA_MARKET_DESKS_OWN_MOVE: u16 = 22;

/// The R-FULL fundamental block version of a run with reserve accounts
/// (ADR 0033, [`crate::rfull::RFullConfig::reserves`]): the version and the
/// bytes of the block the same run without them has, then how many of each
/// there are, at least one. A run without them keeps that block byte for
/// byte, so every run recorded before replays and re-simulates as it ran.
pub const RFULL_CONFIG_SCHEMA_MARKET_RESERVES: u16 = 23;

/// The R-FULL fundamental block version of a run whose liquidation has a
/// slippage cap of its own on options (ADR 0014 section 4.2,
/// [`LiquidationParams::option_max_slippage`]): the version and the bytes of
/// the block the same run without it has, then the cap. With reserve accounts,
/// version [`RFULL_CONFIG_SCHEMA_MARKET_RESERVES`] goes around this one. The
/// cap is here and not in the risk record, whose layout has no version of its
/// own, so a reader that does not know it refuses the run. A run without it
/// keeps its block byte for byte, so every run recorded before replays and
/// re-simulates as it ran.
pub const RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE: u16 = 24;

/// The R-FULL fundamental block version of a run with a linear maker that
/// quotes around the fair price or takes lots past its limit (ADR 0035,
/// [`crate::rfull::MakerLayout::fair_weight`],
/// [`crate::rfull::MakerLayout::past_limit`]), a maker of several books
/// that keeps the marks of its series inside its quotes
/// ([`crate::desks::DeskOptions::mark_inside`]) or a basis rule of its own
/// for the futures ([`crate::rfull::RFullConfig::futures_basis`]): the
/// version and the bytes of the block the same run has without them, then the
/// weight and the lots of each linear maker, for each maker of several books,
/// whether it does, and the basis rule; at least one of the four. It goes around version
/// [`RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE`], and the reserve accounts of
/// version 23 around it. A run without any keeps that block byte for byte, so
/// every run recorded before replays and re-simulates as it ran.
pub const RFULL_CONFIG_SCHEMA_MARKET_FAIR: u16 = 25;

/// The R-FULL fundamental block version of a run whose liquidation bounds how
/// long an account with positions stays with a shortfall (ADR 0014 section
/// 5.1, [`LiquidationParams::bankrupt_wait`]): the version and the bytes of
/// the block the same run without the bound has, then the bound. It goes
/// around version [`RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE`], and version
/// [`RFULL_CONFIG_SCHEMA_MARKET_RESERVES`] goes around it. A run without it
/// keeps its block byte for byte, so every run recorded before replays and
/// re-simulates as it ran. Version
/// [`RFULL_CONFIG_SCHEMA_MARKET_FAIR`] goes around it too.
pub const RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT: u16 = 26;

/// True for a fundamental block version only the fundamental block
/// carries (a market profile or a continuous run), the other blocks
/// keeping their base version.
const fn fundamental_only(version: u16) -> bool {
    version == RFULL_CONFIG_SCHEMA_CONTINUOUS || is_market_version(version)
}

/// The fundamental block version of a run of `cfg` with a market profile:
/// [`RFULL_CONFIG_SCHEMA_MARKET_POPULATION`] with a roster of makers or a
/// taker profile, else as [`market_version`] without one.
fn market_version_of(cfg: &RFullConfig) -> u16 {
    if !cfg.desks.is_empty() {
        let own_move =
            |d: &crate::desks::DeskLayout| d.options.is_some_and(|o| o.own_move.is_some());
        return if cfg.desks.iter().any(own_move) {
            RFULL_CONFIG_SCHEMA_MARKET_DESKS_OWN_MOVE
        } else {
            RFULL_CONFIG_SCHEMA_MARKET_DESKS
        };
    }
    if cfg.takers.as_ref().is_some_and(|t| !t.value.is_empty()) {
        return RFULL_CONFIG_SCHEMA_MARKET_VALUE;
    }
    if cfg.impact_level_cap.is_some() {
        return RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP;
    }
    if cfg.impact_half_life.is_some() {
        return RFULL_CONFIG_SCHEMA_MARKET_IMPACT;
    }
    if cfg.takers.as_ref().is_some_and(|t| t.arbitrage.is_some()) {
        return RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE;
    }
    if cfg.takers.as_ref().is_some_and(|t| t.activity.is_some()) {
        return RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY;
    }
    let population = cfg.takers.is_some() || cfg.market.is_some_and(|m| m.has_roster());
    market_version(cfg.funding_on_grid, population)
}

/// True for the fundamental block versions of a run with a market profile
/// outside a continuous run: 12 and 14 to 22.
const fn is_market_version(v: u16) -> bool {
    v == RFULL_CONFIG_SCHEMA_MARKET
        || v == RFULL_CONFIG_SCHEMA_MARKET_GRID
        || v == RFULL_CONFIG_SCHEMA_MARKET_POPULATION
        || v == RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY
        || v == RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE
        || v == RFULL_CONFIG_SCHEMA_MARKET_IMPACT
        || v == RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP
        || v == RFULL_CONFIG_SCHEMA_MARKET_VALUE
        || has_desks(v)
}

/// True for the fundamental block versions with market makers of several
/// books.
const fn has_desks(v: u16) -> bool {
    v == RFULL_CONFIG_SCHEMA_MARKET_DESKS || v == RFULL_CONFIG_SCHEMA_MARKET_DESKS_OWN_MOVE
}

/// The market makers of several books a fundamental block records, and the
/// block of version 20 they follow.
fn desks_block(b: &Block) -> Result<FundamentalConfigDesksOwnMove, RunFileError> {
    if b.version == RFULL_CONFIG_SCHEMA_MARKET_DESKS_OWN_MOVE {
        return decode_block(b, "fundamental");
    }
    let desks: FundamentalConfigDesks = decode_block(b, "fundamental")?;
    let own_moves = vec![None; desks.desks.len()];
    Ok(FundamentalConfigDesksOwnMove { desks, own_moves })
}

/// The fundamental block version of a run with a market profile: `grid`
/// is [`crate::rfull::RFullConfig::funding_on_grid`], `population` true
/// with a roster of makers ([`crate::rfull::MarketProfile::has_roster`]) or
/// a taker profile (either needs the grid).
const fn market_version(grid: bool, population: bool) -> u16 {
    if population {
        RFULL_CONFIG_SCHEMA_MARKET_POPULATION
    } else if grid {
        RFULL_CONFIG_SCHEMA_MARKET_GRID
    } else {
        RFULL_CONFIG_SCHEMA_MARKET
    }
}

/// True for the R-FULL versions with controlled slots: 10 and 11.
const fn rfull_slotted(version: u16) -> bool {
    version == RFULL_CONFIG_SCHEMA_LOCKSTEP || version == RFULL_CONFIG_SCHEMA_BASELINE
}

/// The baseline record of the agents block at version 11.
struct RFullBaselinesRecord {
    roster: String,
    params: Vec<(String, Decimal)>,
    max_commands: u64,
    max_steps: u64,
    initial: Vec<(InstrumentId, bool, u64)>,
}
record!(RFullBaselinesRecord {
    roster: String,
    params: Vec<(String, Decimal)>,
    max_commands: u64,
    max_steps: u64,
    initial: Vec<(InstrumentId, bool, u64)>,
});

/// The R-FULL agents at version 11: version 10's, then the baselines.
struct RFullAgentsV11 {
    v10: RFullAgentsV10,
    baselines: RFullBaselinesRecord,
}
record!(RFullAgentsV11 {
    v10: RFullAgentsV10,
    baselines: RFullBaselinesRecord,
});

/// The version of the scenario block (schema id 7) of a scenario without
/// agent windows (XM5-10).
pub const LIBRARY_BLOCK_VERSION: u16 = 1;
/// The version of the scenario block of a scenario with agent windows
/// (XM5-11, DES-SCEN 6.2): version 1's layout, with `agents` a list of
/// window records. An empty list encodes as in version 1, so a scenario
/// without windows keeps version 1 and its bytes.
pub const LIBRARY_BLOCK_VERSION_WINDOWS: u16 = 2;
/// The version of the occurrence block (schema id 8) this build writes.
pub const OCCURRENCE_BLOCK_VERSION: u16 = 1;

/// A fundamental regime (DES-SCEN 3.1).
struct RegimeRecord {
    sigma: Decimal,
    jump_rate: Decimal,
    jump_mean: Decimal,
    jump_std: Decimal,
    pull: Option<PullRecord>,
}
record!(RegimeRecord {
    sigma: Decimal,
    jump_rate: Decimal,
    jump_mean: Decimal,
    jump_std: Decimal,
    pull: Option<PullRecord>,
});
struct PullRecord {
    target: Decimal,
    strength: Decimal,
}
record!(PullRecord {
    target: Decimal,
    strength: Decimal
});
struct ScheduledRegime {
    step: u64,
    regime: RegimeRecord,
}
record!(ScheduledRegime {
    step: u64,
    regime: RegimeRecord
});
struct ScheduledJump {
    step: u64,
    log_jump: Decimal,
}
record!(ScheduledJump {
    step: u64,
    log_jump: Decimal
});
struct ChainRecord {
    regimes: Vec<RegimeRecord>,
    start: u32,
    transitions: Vec<Vec<u32>>,
}
record!(ChainRecord {
    regimes: Vec<RegimeRecord>,
    start: u32,
    transitions: Vec<Vec<u32>>,
});
/// An agent window (DES-SCEN 4): the agent, `from` and `to` from the
/// start, and the behaviour (0 `focus`, 1 `withdraw`).
struct WindowRecord {
    agent: u32,
    from: SimDuration,
    to: SimDuration,
    behaviour: u8,
}
record!(WindowRecord {
    agent: u32,
    from: SimDuration,
    to: SimDuration,
    behaviour: u8,
});
/// The scenario block (DES-SCEN 6.2). `agents` holds the agent windows of
/// section 4, ascending by agent id then `from`: empty in version 1,
/// non-empty in version 2.
struct ScenarioRecord {
    name: String,
    version: u16,
    schedule: Vec<ScheduledRegime>,
    jumps: Vec<ScheduledJump>,
    chain: Option<ChainRecord>,
    agents: Vec<WindowRecord>,
    tier: Tier,
}
record!(ScenarioRecord {
    name: String,
    version: u16,
    schedule: Vec<ScheduledRegime>,
    jumps: Vec<ScheduledJump>,
    chain: Option<ChainRecord>,
    agents: Vec<WindowRecord>,
    tier: Tier,
});
/// The occurrence block (DES-SCEN 6.2): a tag, then the thresholds.
struct OccurrenceRecord(crate::library::Occurrence);
impl Encode for OccurrenceRecord {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), XencError> {
        use crate::library::Occurrence as O;
        match &self.0 {
            O::JumpCrash {
                before,
                after,
                max_ratio,
                account,
                due_from,
                due_to,
            } => {
                0u8.encode(out)?;
                before.encode(out)?;
                after.encode(out)?;
                max_ratio.encode(out)?;
                account.encode(out)?;
                due_from.encode(out)?;
                due_to.encode(out)
            }
            O::VolSpike {
                high,
                base,
                min_ratio,
            } => {
                1u8.encode(out)?;
                high.0.encode(out)?;
                high.1.encode(out)?;
                base.0.encode(out)?;
                base.1.encode(out)?;
                min_ratio.encode(out)
            }
            O::FundingSqueeze {
                instrument,
                at,
                rate,
            } => {
                2u8.encode(out)?;
                instrument.encode(out)?;
                at.encode(out)?;
                rate.encode(out)
            }
            O::ExpiryPinning {
                expiry,
                strike,
                tolerance,
            } => {
                3u8.encode(out)?;
                expiry.encode(out)?;
                strike.encode(out)?;
                tolerance.encode(out)
            }
            O::LiquidityWithdrawal {
                books,
                base,
                during,
                max_ratio,
                empty,
            } => {
                4u8.encode(out)?;
                books.encode(out)?;
                for (a, b) in [base, during, empty] {
                    a.encode(out)?;
                    b.encode(out)?;
                }
                max_ratio.encode(out)
            }
        }
    }
}
impl Decode for OccurrenceRecord {
    const MIN_SIZE: usize = 1;
    fn decode(d: &mut Decoder<'_>) -> Result<Self, XencError> {
        use crate::library::Occurrence as O;
        Ok(Self(match u8::decode(d)? {
            0 => O::JumpCrash {
                before: Decode::decode(d)?,
                after: Decode::decode(d)?,
                max_ratio: Decode::decode(d)?,
                account: Decode::decode(d)?,
                due_from: Decode::decode(d)?,
                due_to: Decode::decode(d)?,
            },
            1 => O::VolSpike {
                high: (Decode::decode(d)?, Decode::decode(d)?),
                base: (Decode::decode(d)?, Decode::decode(d)?),
                min_ratio: Decode::decode(d)?,
            },
            2 => O::FundingSqueeze {
                instrument: Decode::decode(d)?,
                at: Decode::decode(d)?,
                rate: Decode::decode(d)?,
            },
            3 => O::ExpiryPinning {
                expiry: Decode::decode(d)?,
                strike: Decode::decode(d)?,
                tolerance: Decode::decode(d)?,
            },
            4 => O::LiquidityWithdrawal {
                books: Decode::decode(d)?,
                base: (Decode::decode(d)?, Decode::decode(d)?),
                during: (Decode::decode(d)?, Decode::decode(d)?),
                empty: (Decode::decode(d)?, Decode::decode(d)?),
                max_ratio: Decode::decode(d)?,
            },
            _ => {
                return Err(XencError::Invalid {
                    what: "occurrence kind",
                });
            }
        }))
    }
}

fn regime_record(r: &xynthex_kernels::fundamental::Regime) -> RegimeRecord {
    RegimeRecord {
        sigma: r.sigma,
        jump_rate: r.jump_rate,
        jump_mean: r.jump_mean,
        jump_std: r.jump_std,
        pull: r.pull.map(|p| PullRecord {
            target: p.target,
            strength: p.strength,
        }),
    }
}

fn regime_of(r: RegimeRecord) -> xynthex_kernels::fundamental::Regime {
    xynthex_kernels::fundamental::Regime {
        sigma: r.sigma,
        jump_rate: r.jump_rate,
        jump_mean: r.jump_mean,
        jump_std: r.jump_std,
        pull: r.pull.map(|p| xynthex_kernels::fundamental::Pull {
            target: p.target,
            strength: p.strength,
        }),
    }
}

/// The manifest's library extension of `library` (DES-SCEN 6.2).
fn library_blocks(
    library: &crate::library::Library,
) -> Result<xynthex_tape::manifest::Library, XencError> {
    let r = &library.regimes;
    let scenario = ScenarioRecord {
        name: library.name.clone(),
        version: library.version,
        schedule: r
            .schedule
            .iter()
            .map(|(step, regime)| ScheduledRegime {
                step: *step,
                regime: regime_record(regime),
            })
            .collect(),
        jumps: r
            .jumps
            .iter()
            .map(|(step, log_jump)| ScheduledJump {
                step: *step,
                log_jump: *log_jump,
            })
            .collect(),
        chain: r
            .chain
            .as_ref()
            .map(|c| -> Result<ChainRecord, XencError> {
                Ok(ChainRecord {
                    regimes: c.regimes.iter().map(regime_record).collect(),
                    start: u32::try_from(c.start).map_err(|_| XencError::Invalid {
                        what: "chain start",
                    })?,
                    transitions: c.transitions.clone(),
                })
            })
            .transpose()?,
        agents: library
            .windows
            .iter()
            .map(|w| WindowRecord {
                agent: w.agent,
                from: w.from,
                to: w.to,
                behaviour: match w.behaviour {
                    crate::library::Behaviour::Focus => 0,
                    crate::library::Behaviour::Withdraw => 1,
                },
            })
            .collect(),
        tier: library.tier,
    };
    let version = if library.windows.is_empty() {
        LIBRARY_BLOCK_VERSION
    } else {
        LIBRARY_BLOCK_VERSION_WINDOWS
    };
    let blocks = xynthex_tape::manifest::Library {
        scenario: block(identity::SCHEMA_SCENARIO, version, &scenario)?,
        occurrence: block(
            identity::SCHEMA_OCCURRENCE,
            OCCURRENCE_BLOCK_VERSION,
            &OccurrenceRecord(library.occurrence.clone()),
        )?,
    };
    blocks.check()?;
    Ok(blocks)
}

/// The library scenario of a manifest's library extension.
fn library_of(
    blocks: &xynthex_tape::manifest::Library,
) -> Result<crate::library::Library, RunFileError> {
    for (b, name, versions) in [
        (
            &blocks.scenario,
            "scenario",
            [LIBRARY_BLOCK_VERSION, LIBRARY_BLOCK_VERSION_WINDOWS],
        ),
        (
            &blocks.occurrence,
            "occurrence",
            [OCCURRENCE_BLOCK_VERSION, OCCURRENCE_BLOCK_VERSION],
        ),
    ] {
        if !versions.contains(&b.version) {
            return Err(RunFileError::ConfigSchema {
                block: name,
                schema: b.schema,
                version: b.version,
            });
        }
    }
    let s: ScenarioRecord = decode_block(&blocks.scenario, "scenario")?;
    let o: OccurrenceRecord = decode_block(&blocks.occurrence, "occurrence")?;
    // Version 1 has no window, version 2 at least one.
    if s.agents.is_empty() != (blocks.scenario.version == LIBRARY_BLOCK_VERSION) {
        return Err(RunFileError::InvalidConfig {
            field: "library.agents",
        });
    }
    let windows = s
        .agents
        .into_iter()
        .map(|w| {
            Ok(crate::library::AgentWindow {
                agent: w.agent,
                from: w.from,
                to: w.to,
                behaviour: match w.behaviour {
                    0 => crate::library::Behaviour::Focus,
                    1 => crate::library::Behaviour::Withdraw,
                    _ => {
                        return Err(RunFileError::InvalidConfig {
                            field: "library.agents",
                        });
                    }
                },
            })
        })
        .collect::<Result<Vec<_>, RunFileError>>()?;
    let chain = s
        .chain
        .map(|c| -> Result<_, RunFileError> {
            Ok(xynthex_kernels::fundamental::RegimeChain {
                regimes: c.regimes.into_iter().map(regime_of).collect(),
                start: usize::try_from(c.start).map_err(|_| RunFileError::InvalidConfig {
                    field: "library.chain",
                })?,
                transitions: c.transitions,
            })
        })
        .transpose()?;
    Ok(crate::library::Library {
        name: s.name,
        version: s.version,
        regimes: xynthex_kernels::fundamental::Regimes {
            schedule: s
                .schedule
                .into_iter()
                .map(|r| (r.step, regime_of(r.regime)))
                .collect(),
            jumps: s.jumps.into_iter().map(|j| (j.step, j.log_jump)).collect(),
            chain,
        },
        windows,
        tier: s.tier,
        occurrence: o.0,
    })
}

/// The R-FULL initial config: the run calendar and listing terms, the
/// run's spans, and the scenario constants it shares with R-M2.
struct RFullInitial {
    warm_up: SimDuration,
    measured: SimDuration,
    day: SimDuration,
    anchor_instant: SimTime,
    anchor_day: i64,
    expiry_time_of_day: SimDuration,
    min_listing_lead: SimDuration,
    window: SimDuration,
    funding: SimDuration,
    premium_interval: SimDuration,
    s0: Decimal,
    count: u32,
    spacing_bps: Vec<u32>,
    spacing_days: Vec<i64>,
    refresh_interval: Option<SimDuration>,
    allow_roll: bool,
    constants: Vec<u8>,
}
record!(RFullInitial {
    warm_up: SimDuration,
    measured: SimDuration,
    day: SimDuration,
    anchor_instant: SimTime,
    anchor_day: i64,
    expiry_time_of_day: SimDuration,
    min_listing_lead: SimDuration,
    window: SimDuration,
    funding: SimDuration,
    premium_interval: SimDuration,
    s0: Decimal,
    count: u32,
    spacing_bps: Vec<u32>,
    spacing_days: Vec<i64>,
    refresh_interval: Option<SimDuration>,
    allow_roll: bool,
    constants: Vec<u8>,
});

/// The R-FULL agents: their parameters and ids, in id order.
struct RFullAgents {
    requote_interval: SimDuration,
    requote_refresh: bool,
    ladder_levels: u32,
    ladder_step: u64,
    options_mms: u32,
    extra_feeds: u32,
    latency_agents: u32,
    noise_traders: u32,
    arbitrageur: bool,
    relation_arb: Option<RelArbRecord>,
    ids: Vec<u32>,
}
record!(RFullAgents {
    requote_interval: SimDuration,
    requote_refresh: bool,
    ladder_levels: u32,
    ladder_step: u64,
    options_mms: u32,
    extra_feeds: u32,
    latency_agents: u32,
    noise_traders: u32,
    arbitrageur: bool,
    relation_arb: Option<RelArbRecord>,
    ids: Vec<u32>,
});

/// The leveraged account of a liquidation variant (XM3-20c).
struct LeveredRecord {
    endowment: i128,
    lots: u64,
    orders: u32,
    at: SimDuration,
    every: SimDuration,
}
record!(LeveredRecord {
    endowment: i128,
    lots: u64,
    orders: u32,
    at: SimDuration,
    every: SimDuration,
});

/// The R-FULL initial config at version 2: version 1's, then the risk
/// record.
struct RFullInitialV2 {
    v1: RFullInitial,
    risk: RiskRecord,
}
record!(RFullInitialV2 {
    v1: RFullInitial,
    risk: RiskRecord,
});

/// The R-FULL initial config at version 4: version 2's, then the external
/// accounts.
struct RFullInitialV4 {
    v2: RFullInitialV2,
    external: Vec<ExternalRecord>,
}
record!(RFullInitialV4 {
    v2: RFullInitialV2,
    external: Vec<ExternalRecord>,
});

/// The R-FULL agents at version 2: version 1's, then the leveraged account.
struct RFullAgentsV2 {
    v1: RFullAgents,
    levered: Option<LeveredRecord>,
}
record!(RFullAgentsV2 {
    v1: RFullAgents,
    levered: Option<LeveredRecord>,
});

/// The noise focus of the relation variant (XM3-20d).
struct NoiseFocusRecord {
    instrument: InstrumentId,
    buy_per_mille: u16,
    max_lots: u64,
    maker_skew: Decimal,
    maker_limit: u64,
}
record!(NoiseFocusRecord {
    instrument: InstrumentId,
    buy_per_mille: u16,
    max_lots: u64,
    maker_skew: Decimal,
    maker_limit: u64,
});

/// The R-FULL agents at version 3: version 2's, then the noise focus.
struct RFullAgentsV3 {
    v2: RFullAgentsV2,
    noise_focus: Option<NoiseFocusRecord>,
}
record!(RFullAgentsV3 {
    v2: RFullAgentsV2,
    noise_focus: Option<NoiseFocusRecord>,
});

/// A declared external feed (XM4-09; gateway.md 6.2, 7.1, 13.2). The
/// conflation is not recorded: an external feed is `EveryDelta`.
struct ExternalFeedRecord {
    id: u32,
    /// 0 a fixed set, 1 every listed instrument, 2 every option of
    /// `expiry`.
    set: u8,
    instruments: Vec<InstrumentId>,
    expiry: Option<SimTime>,
    /// 0 fixed, 1 `floor` plus an exponential draw of mean `mean`.
    latency: u8,
    floor: SimDuration,
    mean: SimDuration,
}
record!(ExternalFeedRecord {
    id: u32,
    set: u8,
    instruments: Vec<InstrumentId>,
    expiry: Option<SimTime>,
    latency: u8,
    floor: SimDuration,
    mean: SimDuration,
});

/// The controlled agents of a lockstep R-FULL run (XM6-22): agents
/// `first .. first + count`, each on the account of its number.
struct RFullControlledRecord {
    first: AgentId,
    count: u32,
    kind: String,
    crate_name: String,
    version: String,
    tier: Tier,
    think: SimDuration,
    step: SimDuration,
    decision_offset: SimDuration,
}
record!(RFullControlledRecord {
    first: AgentId,
    count: u32,
    kind: String,
    crate_name: String,
    version: String,
    tier: Tier,
    think: SimDuration,
    step: SimDuration,
    decision_offset: SimDuration,
});

/// The R-FULL agents at version 10: version 3's, then the controlled
/// agents (with the decision offset).
struct RFullAgentsV10 {
    v3: RFullAgentsV3,
    controlled: RFullControlledRecord,
}
record!(RFullAgentsV10 {
    v3: RFullAgentsV3,
    controlled: RFullControlledRecord,
});

fn rfull_controlled_record(c: &crate::rfull::RFullControlled) -> RFullControlledRecord {
    RFullControlledRecord {
        first: AgentId(crate::rfull::CONTROLLED_FIRST),
        count: c.count,
        kind: c.kind.clone(),
        crate_name: c.crate_name.clone(),
        version: c.version.clone(),
        tier: Tier::External,
        think: c.think,
        step: c.step,
        decision_offset: c.decision_offset,
    }
}

fn rfull_controlled(
    r: RFullControlledRecord,
) -> Result<crate::rfull::RFullControlled, RunFileError> {
    if r.first != AgentId(crate::rfull::CONTROLLED_FIRST) || r.tier != Tier::External {
        return Err(RunFileError::InvalidConfig {
            field: "controlled",
        });
    }
    Ok(crate::rfull::RFullControlled {
        count: r.count,
        kind: r.kind,
        crate_name: r.crate_name,
        version: r.version,
        think: r.think,
        step: r.step,
        decision_offset: r.decision_offset,
    })
}

/// The R-FULL initial config at version 5: version 4's, then the external
/// feeds.
struct RFullInitialV5 {
    v4: RFullInitialV4,
    external_feeds: Vec<ExternalFeedRecord>,
}
record!(RFullInitialV5 {
    v4: RFullInitialV4,
    external_feeds: Vec<ExternalFeedRecord>,
});

fn feed_record(f: &xynthex_driver::external::ExternalFeedSpec) -> ExternalFeedRecord {
    use xynthex_driver::external::FeedSet;
    use xynthex_driver::feed::LatencyModel;
    let (set, instruments, expiry) = match &f.set {
        FeedSet::Fixed(ids) => (0, ids.iter().copied().collect(), None),
        FeedSet::Listed => (1, Vec::new(), None),
        FeedSet::OptionsOf(t) => (2, Vec::new(), Some(*t)),
    };
    let (latency, floor, mean) = match f.latency {
        LatencyModel::Fixed(d) => (0, d, SimDuration(0)),
        LatencyModel::Exponential { floor, mean } => (1, floor, mean),
    };
    ExternalFeedRecord {
        id: f.id,
        set,
        instruments,
        expiry,
        latency,
        floor,
        mean,
    }
}

fn feed_spec(
    r: ExternalFeedRecord,
) -> Result<xynthex_driver::external::ExternalFeedSpec, RunFileError> {
    use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
    use xynthex_driver::feed::{Conflation, LatencyModel};
    let bad = |field| RunFileError::InvalidConfig { field };
    let set = match (r.set, r.expiry) {
        // A fixed set is written ascending with no repeat (a `BTreeSet`):
        // any other list is not one this writer made.
        (0, None) if r.instruments.windows(2).all(|w| w[0] < w[1]) => {
            FeedSet::Fixed(r.instruments.into_iter().collect())
        }
        (1, None) if r.instruments.is_empty() => FeedSet::Listed,
        (2, Some(t)) if r.instruments.is_empty() => FeedSet::OptionsOf(t),
        _ => return Err(bad("external_feeds.set")),
    };
    let latency = match r.latency {
        0 if r.mean.0 == 0 => LatencyModel::Fixed(r.floor),
        1 => LatencyModel::Exponential {
            floor: r.floor,
            mean: r.mean,
        },
        _ => return Err(bad("external_feeds.latency")),
    };
    Ok(ExternalFeedSpec {
        id: r.id,
        set,
        latency,
        conflation: Conflation::EveryDelta,
    })
}

/// The risk fields of an R-FULL configuration, as a risk record.
fn rfull_risk_record(cfg: &RFullConfig) -> RiskRecord {
    let mut probe = Rm2Config::short(cfg.seed);
    probe.margin_rule = cfg.margin_rule.clone();
    probe.liquidation = cfg.liquidation;
    probe.fund = cfg.fund;
    risk_record(&probe)
}

/// The three blocks of an R-FULL run of `cfg`, at the version this build
/// writes.
/// The version an R-FULL run of `cfg` writes without feedback.
fn rfull_base_version(cfg: &RFullConfig) -> u16 {
    if cfg.baselines.is_some() {
        RFULL_CONFIG_SCHEMA_BASELINE
    } else if cfg.controlled.is_some() {
        RFULL_CONFIG_SCHEMA_LOCKSTEP
    } else if cfg.library.is_some() {
        RFULL_CONFIG_SCHEMA_LIBRARY
    } else if cfg.external_feeds.is_empty() {
        RFULL_CONFIG_SCHEMA
    } else {
        RFULL_CONFIG_SCHEMA_FEEDS
    }
}

fn rfull_blocks(cfg: &RFullConfig) -> Result<[Block; 3], XencError> {
    wrapped(cfg, rfull_blocks_at(cfg, rfull_fundamental_version(cfg))?)
}

/// `blocks` of `cfg` with what is recorded around the fundamental one: the
/// slippage cap of options, then the bound on a shortfall, then the weights of
/// the fair price, then the reserve accounts.
fn wrapped(cfg: &RFullConfig, blocks: [Block; 3]) -> Result<[Block; 3], XencError> {
    let blocks = with_bankrupt_wait(cfg, with_option_slippage(cfg, blocks)?)?;
    with_reserves(cfg, with_fair(cfg, blocks)?)
}

/// `blocks` of `cfg` with its bound on how long an account stays with a
/// shortfall recorded around the fundamental one, if it has one.
fn with_bankrupt_wait(cfg: &RFullConfig, blocks: [Block; 3]) -> Result<[Block; 3], XencError> {
    let Some(wait) = cfg.liquidation.and_then(|l| l.bankrupt_wait) else {
        return Ok(blocks);
    };
    let [initial, agents, inner] = blocks;
    let fundamental = block(
        SCHEMA_RFULL_FUNDAMENTAL,
        RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT,
        &FundamentalConfigBankruptWait {
            version: inner.version,
            block: inner.bytes,
            bankrupt_wait: wait,
        },
    )?;
    Ok([initial, agents, fundamental])
}

/// The fundamental block of a run without its bound on how long an account
/// stays with a shortfall, and it.
fn without_bankrupt_wait(b: Block) -> Result<(Block, Option<SimDuration>), RunFileError> {
    if b.schema != SCHEMA_RFULL_FUNDAMENTAL || b.version != RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT {
        return Ok((b, None));
    }
    let f: FundamentalConfigBankruptWait = decode_block(&b, "fundamental")?;
    if f.version == RFULL_CONFIG_SCHEMA_MARKET_RESERVES
        || f.version == RFULL_CONFIG_SCHEMA_MARKET_FAIR
        || f.version >= RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT
    {
        return Err(RunFileError::InvalidConfig {
            field: "liq.bankrupt_wait",
        });
    }
    let inner = Block {
        schema: b.schema,
        version: f.version,
        bytes: f.block,
    };
    Ok((inner, Some(f.bankrupt_wait)))
}

/// `blocks` of `cfg` with the slippage cap of its liquidation on options
/// recorded around the fundamental one, if it has one.
fn with_option_slippage(cfg: &RFullConfig, blocks: [Block; 3]) -> Result<[Block; 3], XencError> {
    let Some(cap) = cfg.liquidation.and_then(|l| l.option_max_slippage) else {
        return Ok(blocks);
    };
    let [initial, agents, inner] = blocks;
    let fundamental = block(
        SCHEMA_RFULL_FUNDAMENTAL,
        RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE,
        &FundamentalConfigOptionSlippage {
            version: inner.version,
            block: inner.bytes,
            option_max_slippage: cap,
        },
    )?;
    Ok([initial, agents, fundamental])
}

/// `blocks` of `cfg` with the weights of the fair price of its makers, the
/// desks that keep their marks inside and the basis rule of its futures
/// recorded around the fundamental one, if there is any.
fn with_fair(cfg: &RFullConfig, blocks: [Block; 3]) -> Result<[Block; 3], XencError> {
    let Some(m) = &cfg.market else {
        return Ok(blocks);
    };
    let weights = |set: &crate::rfull::MakerSet| -> Vec<(Decimal, u64)> {
        let makers = set.as_slice().iter();
        makers
            .map(|l| (l.fair_weight.normalize(), l.past_limit))
            .collect()
    };
    let r = &m.linear_makers;
    let weights = (weights(&r.spot), weights(&r.future), weights(&r.perpetual));
    let (spot, future, perpetual) = &weights;
    let inside = |d: &crate::desks::DeskLayout| d.options.is_some_and(|o| o.mark_inside);
    let marks_inside: Vec<bool> = cfg.desks.iter().map(inside).collect();
    if [spot, future, perpetual]
        .into_iter()
        .flatten()
        .all(|(w, past)| w.is_zero() && *past == 0)
        && !marks_inside.contains(&true)
        && cfg.futures_basis.is_none()
    {
        return Ok(blocks);
    }
    let [initial, agents, inner] = blocks;
    let fundamental = block(
        SCHEMA_RFULL_FUNDAMENTAL,
        RFULL_CONFIG_SCHEMA_MARKET_FAIR,
        &FundamentalConfigFair {
            version: inner.version,
            block: inner.bytes,
            weights,
            marks_inside,
            futures_basis: cfg
                .futures_basis
                .map(|b| (b.half_life.0, b.max.normalize(), b.max_step.normalize())),
        },
    )?;
    Ok([initial, agents, fundamental])
}

/// The fundamental block of a run without the slippage cap of its liquidation
/// on options, and it.
fn without_option_slippage(b: Block) -> Result<(Block, Option<Decimal>), RunFileError> {
    if b.schema != SCHEMA_RFULL_FUNDAMENTAL || b.version != RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE {
        return Ok((b, None));
    }
    let f: FundamentalConfigOptionSlippage = decode_block(&b, "fundamental")?;
    // The block inside is one that is never around another.
    if f.version >= RFULL_CONFIG_SCHEMA_MARKET_RESERVES {
        return Err(RunFileError::InvalidConfig {
            field: "liq.option_max_slippage",
        });
    }
    let inner = Block {
        schema: b.schema,
        version: f.version,
        bytes: f.block,
    };
    Ok((inner, Some(f.option_max_slippage)))
}

/// The weight of the fair price and the lots past the limit of each extra
/// maker of spot, the futures and the perpetual.
type FairWeights = (
    Vec<(Decimal, u64)>,
    Vec<(Decimal, u64)>,
    Vec<(Decimal, u64)>,
);

/// What version 25 records around the fundamental block.
struct Fair {
    weights: FairWeights,
    marks_inside: Vec<bool>,
    futures_basis: Option<FuturesBasis>,
}

/// The fundamental block of a run without the weights of the fair price of
/// its makers, the desks that keep their marks inside and the basis rule of
/// its futures, and they: at least one weight above zero, one such desk or the
/// rule.
fn without_fair(b: Block) -> Result<(Block, Option<Fair>), RunFileError> {
    if b.schema != SCHEMA_RFULL_FUNDAMENTAL || b.version != RFULL_CONFIG_SCHEMA_MARKET_FAIR {
        return Ok((b, None));
    }
    let f: FundamentalConfigFair = decode_block(&b, "fundamental")?;
    let (spot, future, perpetual) = &f.weights;
    let all = [spot, future, perpetual];
    let any = all
        .into_iter()
        .flatten()
        .any(|(w, past)| !w.is_zero() || *past > 0);
    let any = any || f.marks_inside.contains(&true) || f.futures_basis.is_some();
    let inner = is_market_version(f.version)
        || [
            RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE,
            RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT,
        ]
        .contains(&f.version);
    if !inner || !any {
        return Err(RunFileError::InvalidConfig {
            field: "market.linear_makers",
        });
    }
    let inner = Block {
        schema: b.schema,
        version: f.version,
        bytes: f.block,
    };
    let fair = Fair {
        weights: f.weights,
        marks_inside: f.marks_inside,
        futures_basis: f.futures_basis.map(|(h, max, max_step)| FuturesBasis {
            half_life: SimDuration(h),
            max,
            max_step,
        }),
    };
    Ok((inner, Some(fair)))
}

/// `market` with the weights of the fair price of its makers: one each;
/// anything else is not what a run writes.
fn with_weights(
    market: Option<MarketProfile>,
    weights: Option<FairWeights>,
) -> Result<Option<MarketProfile>, RunFileError> {
    let Some((spot, future, perpetual)) = weights else {
        return Ok(market);
    };
    let set = |makers: crate::rfull::MakerSet, weights: &[(Decimal, u64)]| {
        let mut makers = makers.as_slice().to_vec();
        if makers.len() != weights.len() {
            return None;
        }
        for (m, (w, past)) in makers.iter_mut().zip(weights) {
            m.fair_weight = *w;
            m.past_limit = *past;
        }
        crate::rfull::MakerSet::try_of(&makers)
    };
    market
        .and_then(|m| {
            let r = m.linear_makers;
            Some(MarketProfile {
                linear_makers: crate::rfull::LinearMakers {
                    spot: set(r.spot, &spot)?,
                    future: set(r.future, &future)?,
                    perpetual: set(r.perpetual, &perpetual)?,
                },
                ..m
            })
        })
        .map(Some)
        .ok_or(RunFileError::InvalidConfig {
            field: "market.linear_makers",
        })
}

/// `blocks` of `cfg` with its reserve accounts recorded around the
/// fundamental one, if it has any.
fn with_reserves(cfg: &RFullConfig, blocks: [Block; 3]) -> Result<[Block; 3], XencError> {
    let r = cfg.reserves;
    if r == Reserves::NONE {
        return Ok(blocks);
    }
    let [initial, agents, inner] = blocks;
    let fundamental = block(
        SCHEMA_RFULL_FUNDAMENTAL,
        RFULL_CONFIG_SCHEMA_MARKET_RESERVES,
        &FundamentalConfigReserves {
            version: inner.version,
            block: inner.bytes,
            reserves: (r.makers, r.takers, r.arbitrageurs, r.desks),
        },
    )?;
    Ok([initial, agents, fundamental])
}

/// The fundamental block of a run without its reserve accounts, and they.
fn without_reserves(b: &Block) -> Result<(Block, Reserves), RunFileError> {
    if b.schema != SCHEMA_RFULL_FUNDAMENTAL || b.version != RFULL_CONFIG_SCHEMA_MARKET_RESERVES {
        return Ok((b.clone(), Reserves::NONE));
    }
    let f: FundamentalConfigReserves = decode_block(b, "fundamental")?;
    let (makers, takers, arbitrageurs, desks) = f.reserves;
    let reserves = Reserves {
        makers,
        takers,
        arbitrageurs,
        desks,
    };
    let inner = is_market_version(f.version)
        || [
            RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE,
            RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT,
            RFULL_CONFIG_SCHEMA_MARKET_FAIR,
        ]
        .contains(&f.version);
    if reserves == Reserves::NONE || !inner {
        return Err(RunFileError::InvalidConfig { field: "reserves" });
    }
    let inner = Block {
        schema: b.schema,
        version: f.version,
        bytes: f.block,
    };
    Ok((inner, reserves))
}

/// The fundamental block version of `cfg`: [`RFULL_CONFIG_SCHEMA_MARKET`]
/// with a market profile ([`RFULL_CONFIG_SCHEMA_MARKET_GRID`] when it funds
/// on the epoch grid), [`RFULL_CONFIG_SCHEMA_FEEDBACK`] with feedback,
/// its base version otherwise.
fn rfull_fundamental_version(cfg: &RFullConfig) -> u16 {
    if cfg.continuous.is_some() {
        return RFULL_CONFIG_SCHEMA_CONTINUOUS;
    }
    match (cfg.market, cfg.feedback) {
        (Some(_), _) => market_version_of(cfg),
        (None, Feedback::Exogenous) => rfull_base_version(cfg),
        (None, Feedback::LinearImpact(_)) => RFULL_CONFIG_SCHEMA_FEEDBACK,
    }
}

/// The feedback record of `cfg` over `base`, `None` for an exogenous run.
fn feedback_record(cfg: &RFullConfig, base: u16) -> Option<FeedbackRecord> {
    match cfg.feedback {
        Feedback::Exogenous => None,
        Feedback::LinearImpact(p) => Some(FeedbackRecord {
            base,
            // Normalised, so equal values at different scales record the
            // same bytes and scenario hash.
            lambda: p.lambda.normalize(),
            instruments: p.instruments.bits(),
            cap: p.cap.normalize(),
        }),
    }
}

/// The blocks of `cfg` at `version`. Version
/// [`RFULL_CONFIG_SCHEMA_FEEDBACK`] is that of a feedback run, over the
/// base version of the rest of `cfg`; every other version is that of an
/// exogenous run.
fn rfull_blocks_at(cfg: &RFullConfig, version: u16) -> Result<[Block; 3], XencError> {
    let invalid = || XencError::Invalid {
        what: "R-FULL config schema version",
    };
    // The grid is recorded only beside a market profile (version 14); a
    // continuous run funds on it whatever the flag says (version 13).
    if cfg.funding_on_grid && (cfg.market.is_none() || cfg.continuous.is_some()) {
        return Err(invalid());
    }
    // A roster of makers and a taker profile are recorded only in version
    // 15, beside a market profile that funds on the grid.
    if (cfg.market.is_some_and(|m| m.has_roster()) || cfg.takers.is_some())
        && (cfg.market.is_none() || !cfg.funding_on_grid || cfg.continuous.is_some())
    {
        return Err(invalid());
    }
    // The makers of several books are recorded after the bound of the
    // impact (version 21).
    if !cfg.desks.is_empty() && (cfg.takers.is_none() || cfg.impact_level_cap.is_none()) {
        return Err(invalid());
    }
    if let Some(c) = cfg.continuous {
        if version != RFULL_CONFIG_SCHEMA_CONTINUOUS {
            return Err(invalid());
        }
        let base = rfull_base_version(cfg);
        let feedback = feedback_record(cfg, base);
        return rfull_blocks_base(
            cfg,
            base,
            feedback,
            cfg.market.as_ref().map(MarketRecord::of),
            None,
            Some(ContinuousRecord {
                pull: c.pull.normalize(),
                top_up_cash: c.top_up_cash,
                top_up_base: c.top_up_base,
            }),
        );
    }
    match (cfg.market, cfg.feedback, version) {
        (Some(m), _, v) if v == market_version_of(cfg) => {
            let base = rfull_base_version(cfg);
            let feedback = feedback_record(cfg, base);
            rfull_blocks_base(
                cfg,
                base,
                feedback,
                Some(MarketRecord::of(&m)),
                m.has_roster().then(|| MakersRecord::of(&m)),
                None,
            )
        }
        (None, Feedback::Exogenous, v)
            if v != RFULL_CONFIG_SCHEMA_FEEDBACK && !fundamental_only(v) =>
        {
            rfull_blocks_base(cfg, version, None, None, None, None)
        }
        (None, Feedback::LinearImpact(_), RFULL_CONFIG_SCHEMA_FEEDBACK) => {
            let base = rfull_base_version(cfg);
            rfull_blocks_base(cfg, base, feedback_record(cfg, base), None, None, None)
        }
        _ => Err(invalid()),
    }
}

fn rfull_blocks_base(
    cfg: &RFullConfig,
    version: u16,
    feedback: Option<FeedbackRecord>,
    market: Option<MarketRecord>,
    makers: Option<MakersRecord>,
    continuous: Option<ContinuousRecord>,
) -> Result<[Block; 3], XencError> {
    let c = cfg.calendar;
    let initial = RFullInitial {
        warm_up: cfg.warm_up,
        measured: cfg.measured,
        day: c.day,
        anchor_instant: c.anchor_instant,
        anchor_day: c.anchor_day,
        expiry_time_of_day: c.expiry_time_of_day,
        min_listing_lead: c.min_listing_lead,
        window: cfg.window,
        funding: cfg.funding,
        premium_interval: cfg.premium_interval,
        s0: cfg.strikes.s0,
        count: cfg.strikes.count,
        spacing_bps: cfg.strikes.spacing_bps.clone(),
        spacing_days: cfg.strikes.spacing_days.clone(),
        refresh_interval: cfg.strikes.refresh_interval,
        allow_roll: cfg.allow_roll,
        constants: constants_bytes(&constants())?,
    };
    let agents = RFullAgents {
        requote_interval: cfg.requote_interval,
        requote_refresh: cfg.requote_refresh,
        ladder_levels: cfg.ladder.levels,
        ladder_step: cfg.ladder.step,
        options_mms: cfg.options_mms,
        extra_feeds: cfg.extra_feeds,
        latency_agents: cfg.latency_agents,
        noise_traders: cfg.noise_traders,
        arbitrageur: cfg.arbitrageur,
        relation_arb: cfg.relation_arb.as_ref().map(rel_arb_record),
        ids: crate::rfull::agent_ids(cfg),
    };
    let p = cfg.fundamental;
    let fundamental = FundamentalConfig {
        process: PROCESS_GBM_JUMP,
        s0: p.s0,
        mu: p.mu,
        sigma: p.sigma,
        jump_rate: p.jump_rate,
        jump_mean: p.jump_mean,
        jump_std: p.jump_std,
        start: cfg.start,
        step: cfg.step,
        stream: FUNDAMENTAL_STREAM,
        mode: MODE_EXOGENOUS,
        tier: Tier::CrossPlatform,
    };
    let v1 = cfg.margin_rule == MarginRule::M2
        && cfg.liquidation.is_none()
        && cfg.fund.is_none()
        && cfg.levered.is_none()
        && cfg.noise_focus.is_none();
    if version < 4 && !cfg.external.is_empty() {
        return Err(XencError::Invalid {
            what: "R-FULL config schema version",
        });
    }
    let (initial, agents) = match version {
        1 if v1 => (
            block(SCHEMA_RFULL_INITIAL, 1, &initial)?,
            block(SCHEMA_RFULL_AGENTS, 1, &agents)?,
        ),
        2..=6 | RFULL_CONFIG_SCHEMA_LOCKSTEP | RFULL_CONFIG_SCHEMA_BASELINE
            if (version >= 3 || cfg.noise_focus.is_none())
                && (version == 5 || cfg.external_feeds.is_empty())
                && (rfull_slotted(version) || (version == 6) == cfg.library.is_some())
                && (rfull_slotted(version) == cfg.controlled.is_some())
                && ((version == RFULL_CONFIG_SCHEMA_BASELINE) == cfg.baselines.is_some()) =>
        {
            let v2 = RFullAgentsV2 {
                v1: agents,
                levered: cfg.levered.map(|l| LeveredRecord {
                    endowment: l.endowment,
                    lots: l.lots,
                    orders: l.orders,
                    at: l.at,
                    every: l.every,
                }),
            };
            let v2_initial = RFullInitialV2 {
                v1: initial,
                risk: rfull_risk_record(cfg),
            };
            let initial = if version >= 4 {
                let v4 = RFullInitialV4 {
                    v2: v2_initial,
                    external: external_records(&cfg.external),
                };
                if version == 5 {
                    block(
                        SCHEMA_RFULL_INITIAL,
                        5,
                        &RFullInitialV5 {
                            v4,
                            external_feeds: cfg.external_feeds.iter().map(feed_record).collect(),
                        },
                    )?
                } else {
                    block(SCHEMA_RFULL_INITIAL, version, &v4)?
                }
            } else {
                block(SCHEMA_RFULL_INITIAL, version, &v2_initial)?
            };
            let agents = if version >= 3 {
                let v3 = RFullAgentsV3 {
                    v2,
                    noise_focus: cfg.noise_focus.map(|f| NoiseFocusRecord {
                        instrument: f.instrument,
                        buy_per_mille: f.buy_per_mille,
                        max_lots: f.max_lots,
                        maker_skew: f.maker_skew,
                        maker_limit: f.maker_limit,
                    }),
                };
                match (&cfg.controlled, &cfg.baselines) {
                    (Some(c), Some(b)) => block(
                        SCHEMA_RFULL_AGENTS,
                        version,
                        &RFullAgentsV11 {
                            v10: RFullAgentsV10 {
                                v3,
                                controlled: rfull_controlled_record(c),
                            },
                            baselines: RFullBaselinesRecord {
                                roster: b.roster.clone(),
                                params: b
                                    .params
                                    .iter()
                                    .map(|(n, v)| (n.clone(), v.normalize()))
                                    .collect(),
                                max_commands: b.max_commands,
                                max_steps: b.max_steps,
                                initial: b.initial.clone(),
                            },
                        },
                    )?,
                    (Some(c), None) => block(
                        SCHEMA_RFULL_AGENTS,
                        version,
                        &RFullAgentsV10 {
                            v3,
                            controlled: rfull_controlled_record(c),
                        },
                    )?,
                    _ => block(SCHEMA_RFULL_AGENTS, version, &v3)?,
                }
            } else {
                block(SCHEMA_RFULL_AGENTS, 2, &v2)?
            };
            (initial, agents)
        }
        _ => {
            return Err(XencError::Invalid {
                what: "R-FULL config schema version",
            });
        }
    };
    let fundamental = match (feedback, market, continuous) {
        (feedback, market, Some(continuous)) => block(
            SCHEMA_RFULL_FUNDAMENTAL,
            RFULL_CONFIG_SCHEMA_CONTINUOUS,
            &FundamentalConfigContinuous {
                v1: FundamentalConfig {
                    mode: if feedback.is_some() {
                        MODE_LINEAR_IMPACT
                    } else {
                        fundamental.mode
                    },
                    ..fundamental
                },
                base: version,
                feedback,
                market,
                continuous,
            },
        )?,
        (feedback, Some(market), None) => {
            let block_market = FundamentalConfigMarket {
                v1: FundamentalConfig {
                    mode: if feedback.is_some() {
                        MODE_LINEAR_IMPACT
                    } else {
                        fundamental.mode
                    },
                    ..fundamental
                },
                base: version,
                feedback,
                market,
            };
            let takers = cfg.takers.as_ref().map(TakersRecord::of);
            let activity = cfg
                .takers
                .as_ref()
                .and_then(|t| t.activity.as_ref())
                .map(ActivityRecord::of);
            let arbitrage =
                cfg.takers
                    .as_ref()
                    .and_then(|t| t.arbitrage)
                    .map(|a| ArbitrageRecord {
                        taker_bps: a.taker_bps.normalize(),
                    });
            match (makers, takers, activity) {
                (makers, takers, Some(activity)) if arbitrage.is_some() => {
                    let arbitrage = FundamentalConfigArbitrage {
                        activity: FundamentalConfigActivity {
                            population: FundamentalConfigPopulation {
                                market: block_market,
                                makers: makers.unwrap_or_else(MakersRecord::none),
                                takers: takers.unwrap_or_else(TakersRecord::none),
                            },
                            activity,
                        },
                        arbitrage: arbitrage.unwrap_or(ArbitrageRecord {
                            taker_bps: Decimal::ZERO,
                        }),
                    };
                    match cfg.impact_half_life {
                        Some(half_life) => {
                            let impact = FundamentalConfigImpact {
                                arbitrage,
                                half_life,
                            };
                            match cfg.impact_level_cap {
                                Some(cap) => {
                                    let cap = FundamentalConfigImpactCap {
                                        impact,
                                        level_cap: cap.normalize(),
                                    };
                                    let value: Vec<_> = cfg
                                        .takers
                                        .iter()
                                        .flat_map(|t| &t.value)
                                        .map(TakerValueRecord::of)
                                        .collect();
                                    if !cfg.desks.is_empty() {
                                        let desks = FundamentalConfigDesks {
                                            value: FundamentalConfigValue { cap, value },
                                            desks: cfg.desks.iter().map(DeskRecord::of).collect(),
                                        };
                                        let own_moves: Vec<_> = cfg
                                            .desks
                                            .iter()
                                            .map(|d| d.options?.own_move.map(|m| m.normalize()))
                                            .collect();
                                        if own_moves.iter().all(Option::is_none) {
                                            block(
                                                SCHEMA_RFULL_FUNDAMENTAL,
                                                RFULL_CONFIG_SCHEMA_MARKET_DESKS,
                                                &desks,
                                            )?
                                        } else {
                                            block(
                                                SCHEMA_RFULL_FUNDAMENTAL,
                                                RFULL_CONFIG_SCHEMA_MARKET_DESKS_OWN_MOVE,
                                                &FundamentalConfigDesksOwnMove { desks, own_moves },
                                            )?
                                        }
                                    } else if value.is_empty() {
                                        block(
                                            SCHEMA_RFULL_FUNDAMENTAL,
                                            RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP,
                                            &cap,
                                        )?
                                    } else {
                                        block(
                                            SCHEMA_RFULL_FUNDAMENTAL,
                                            RFULL_CONFIG_SCHEMA_MARKET_VALUE,
                                            &FundamentalConfigValue { cap, value },
                                        )?
                                    }
                                }
                                None => block(
                                    SCHEMA_RFULL_FUNDAMENTAL,
                                    RFULL_CONFIG_SCHEMA_MARKET_IMPACT,
                                    &impact,
                                )?,
                            }
                        }
                        None => block(
                            SCHEMA_RFULL_FUNDAMENTAL,
                            RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE,
                            &arbitrage,
                        )?,
                    }
                }
                (None, None, None) => block(
                    SCHEMA_RFULL_FUNDAMENTAL,
                    market_version(cfg.funding_on_grid, false),
                    &block_market,
                )?,
                (makers, takers, None) => block(
                    SCHEMA_RFULL_FUNDAMENTAL,
                    RFULL_CONFIG_SCHEMA_MARKET_POPULATION,
                    &FundamentalConfigPopulation {
                        market: block_market,
                        makers: makers.unwrap_or_else(MakersRecord::none),
                        takers: takers.unwrap_or_else(TakersRecord::none),
                    },
                )?,
                (makers, takers, Some(activity)) => block(
                    SCHEMA_RFULL_FUNDAMENTAL,
                    RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY,
                    &FundamentalConfigActivity {
                        population: FundamentalConfigPopulation {
                            market: block_market,
                            makers: makers.unwrap_or_else(MakersRecord::none),
                            takers: takers.unwrap_or_else(TakersRecord::none),
                        },
                        activity,
                    },
                )?,
            }
        }
        (None, None, None) => block(SCHEMA_RFULL_FUNDAMENTAL, version, &fundamental)?,
        (Some(feedback), None, None) => block(
            SCHEMA_RFULL_FUNDAMENTAL,
            RFULL_CONFIG_SCHEMA_FEEDBACK,
            &FundamentalConfigFeedback {
                v1: FundamentalConfig {
                    mode: MODE_LINEAR_IMPACT,
                    ..fundamental
                },
                feedback,
            },
        )?,
    };
    Ok([initial, agents, fundamental])
}

/// The fundamental's feedback a manifest records (ADR 0017 section 2;
/// XM6-23): an R-FULL run's, read from its blocks (a lockstep run with
/// feedback writes the version 7 fundamental block over base 8) and an
/// R-M2 run's from its fundamental block (version 12 with feedback, XM6-23).
///
/// # Errors
///
/// As [`rfull_config_of`] for an R-FULL manifest and [`config_of`] for
/// any other.
pub fn feedback_of(manifest: &Manifest) -> Result<Feedback, RunFileError> {
    if is_rfull(manifest) {
        Ok(rfull_config_of(manifest)?.feedback)
    } else {
        // An R-M2 manifest of a schema this build reads; any other is an
        // error, never `exogenous`.
        Ok(config_of(manifest)?.feedback)
    }
}

/// True if `manifest` records an R-FULL run (R-FULL or R-M3).
#[must_use]
pub fn is_rfull(manifest: &Manifest) -> bool {
    manifest.initial_config.schema == SCHEMA_RFULL_INITIAL
}

/// The R-FULL configuration a manifest records.
///
/// # Errors
///
/// [`RunFileError::ConfigSchema`] for blocks of another schema or version,
/// [`RunFileError::ConfigBlock`], [`RunFileError::InvalidConfig`] and
/// [`RunFileError::ConfigMismatch`] as for [`config_of`].
pub fn rfull_config_of(manifest: &Manifest) -> Result<RFullConfig, RunFileError> {
    let mut cfg = rfull_config_of_blocks(manifest)?;
    cfg.trigger_cap = trigger_cap_of(manifest)?;
    let carry = carried_of(manifest)?;
    (cfg.carried, cfg.carry_settled, cfg.carried_fixings) =
        (carry.carried, carry.settled, carry.windows);
    (cfg.hedged, cfg.carried_legs) = (carry.hedged, carry.legs);
    if !cfg.hedged.is_empty() && cfg.validate().is_err() {
        return Err(RunFileError::InvalidConfig { field: "hedged" });
    }
    if (!cfg.carried.is_empty() || !cfg.carry_settled.is_empty()) && cfg.validate().is_err() {
        return Err(RunFileError::InvalidConfig { field: "carried" });
    }
    if !cfg.carried_fixings.is_empty() && cfg.validate().is_err() {
        return Err(RunFileError::InvalidConfig {
            field: "carried_fixings",
        });
    }
    Ok(cfg)
}

/// The version of the carry block (ADR 0026): carried positions only.
pub const CARRY_VERSION: u16 = 1;

/// The version of the carry block with positions settled at the run
/// change (ADR 0026): the carried positions, then the settled ones.
pub const CARRY_VERSION_SETTLED: u16 = 2;

/// The version of the carry block with settlement windows carried from
/// earlier runs (ADR 0025 addendum): the carried positions, the settled
/// ones, then the windows.
pub const CARRY_VERSION_WINDOWS: u16 = 3;

/// The version of the carry block with accounts in hedge mode (ADR 0028):
/// the three lists of [`CARRY_VERSION_WINDOWS`], any of them empty, the
/// hedged accounts, then their legs.
pub const CARRY_VERSION_HEDGE: u16 = 4;

/// A carried position's row of the carry block: `(account, symbol, q,
/// basis)`.
type CarryRow = (u32, String, i64, i128);

/// A settled position's row of the carry block: `(account, symbol, q,
/// (price, cash))` (`xenc` tuples have at most four fields).
type SettledRow = (u32, String, i64, (Decimal, i128));

/// A carried window's row of the carry block: `(expiry, start, count,
/// sum)`, instants in ns.
type WindowRow = (u64, u64, u64, Decimal);

/// The three lists of a carry block before its hedged accounts.
type CarryLists = (Vec<CarryRow>, Vec<SettledRow>, Vec<WindowRow>);

/// A hedged account's legs in the carry block: `(account, symbol, long,
/// short)`, each leg its signed lots and basis.
type LegsRow = (u32, String, (i64, i128), (i64, i128));

/// What a run carries from the runs before it, as its manifest's carry
/// block records it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct CarryRows {
    carried: Vec<xynthex_core::venue::CarryIn>,
    settled: Vec<xynthex_core::venue::CarrySettled>,
    windows: Vec<xynthex_core::reference::CarriedFixings>,
    hedged: Vec<AccountId>,
    legs: Vec<xynthex_core::venue::CarryLegsIn>,
}

/// The carry block of `carried`, `settled` and `windows` (ADR 0025
/// addendum, ADR 0026): schema id [`xynthex_tape::identity::SCHEMA_CARRY`].
/// With positions only, version [`CARRY_VERSION`], the `xenc` of
/// `(account, symbol, q, basis)` per position, in the configuration's
/// order (the bytes of every run before the settled positions were told);
/// with settled positions and no window, version [`CARRY_VERSION_SETTLED`],
/// the `xenc` of those rows and then of `(account, symbol, q, price, cash)`
/// per settled position; with a window, version [`CARRY_VERSION_WINDOWS`],
/// the `xenc` of the two lists and then of `(expiry, start, count, sum)`
/// per window; with a hedged account, version [`CARRY_VERSION_HEDGE`], the
/// `xenc` of the three lists, then of the hedged accounts and of their legs
/// (ADR 0028). None when no list has a row, so every other manifest keeps
/// its bytes.
fn carry_block_of(
    cfg: &RFullConfig,
) -> Result<Option<xynthex_tape::manifest::Block>, xynthex_types::xenc::XencError> {
    let (carried, settled, windows) = (&cfg.carried, &cfg.carry_settled, &cfg.carried_fixings);
    if carried.is_empty() && settled.is_empty() && windows.is_empty() && cfg.hedged.is_empty() {
        return Ok(None);
    }
    let rows: Vec<CarryRow> = carried
        .iter()
        .map(|c| (c.account.0, c.symbol.clone(), c.q, c.basis))
        .collect();
    let settled: Vec<SettledRow> = settled
        .iter()
        .map(|c| (c.account.0, c.symbol.clone(), c.q, (c.price, c.cash)))
        .collect();
    let windows: Vec<WindowRow> = windows
        .iter()
        .map(|w| (w.expiry.0, w.start.0, w.count, w.sum))
        .collect();
    let (version, bytes) = if !cfg.hedged.is_empty() {
        let hedged: Vec<u32> = cfg.hedged.iter().map(|a| a.0).collect();
        let legs: Vec<LegsRow> = cfg
            .carried_legs
            .iter()
            .map(|c| (c.account.0, c.symbol.clone(), c.long, c.short))
            .collect();
        (
            CARRY_VERSION_HEDGE,
            xynthex_types::xenc::to_bytes(&((rows, settled, windows), hedged, legs))?,
        )
    } else if !windows.is_empty() {
        (
            CARRY_VERSION_WINDOWS,
            xynthex_types::xenc::to_bytes(&(rows, settled, windows))?,
        )
    } else if settled.is_empty() {
        (CARRY_VERSION, xynthex_types::xenc::to_bytes(&rows)?)
    } else {
        (
            CARRY_VERSION_SETTLED,
            xynthex_types::xenc::to_bytes(&(rows, settled))?,
        )
    };
    Ok(Some(xynthex_tape::manifest::Block {
        schema: xynthex_tape::identity::SCHEMA_CARRY,
        version,
        bytes,
    }))
}

/// The carried and the settled positions and the carried windows of
/// `manifest`'s carry block; none without one. A block with no row is not
/// canonical, nor a version [`CARRY_VERSION_SETTLED`] block with no
/// settled row, nor a version [`CARRY_VERSION_WINDOWS`] block with no
/// window, nor a version [`CARRY_VERSION_HEDGE`] block with no hedged
/// account.
fn carried_of(manifest: &Manifest) -> Result<CarryRows, RunFileError> {
    let Some(b) = &manifest.carry else {
        return Ok(CarryRows::default());
    };
    let invalid = || RunFileError::InvalidConfig { field: "carried" };
    let (mut hedged, mut legs) = (Vec::new(), Vec::new());
    let (rows, settled, windows): (Vec<CarryRow>, Vec<SettledRow>, Vec<WindowRow>) = match b.version
    {
        CARRY_VERSION => {
            let rows: Vec<CarryRow> =
                xynthex_types::xenc::from_bytes(&b.bytes).map_err(|_| invalid())?;
            if rows.is_empty() {
                return Err(invalid());
            }
            (rows, Vec::new(), Vec::new())
        }
        CARRY_VERSION_SETTLED => {
            let (rows, settled): (Vec<CarryRow>, Vec<SettledRow>) =
                xynthex_types::xenc::from_bytes(&b.bytes).map_err(|_| invalid())?;
            if settled.is_empty() {
                return Err(invalid());
            }
            (rows, settled, Vec::new())
        }
        CARRY_VERSION_WINDOWS => {
            let (rows, settled, windows): (Vec<CarryRow>, Vec<SettledRow>, Vec<WindowRow>) =
                xynthex_types::xenc::from_bytes(&b.bytes).map_err(|_| invalid())?;
            if windows.is_empty() {
                return Err(invalid());
            }
            (rows, settled, windows)
        }
        CARRY_VERSION_HEDGE => {
            let (lists, accounts, held): (CarryLists, Vec<u32>, Vec<LegsRow>) =
                xynthex_types::xenc::from_bytes(&b.bytes).map_err(|_| invalid())?;
            if accounts.is_empty() {
                return Err(invalid());
            }
            (hedged, legs) = (accounts, held);
            lists
        }
        _ => {
            return Err(RunFileError::ConfigSchema {
                block: "carry",
                schema: b.schema,
                version: b.version,
            });
        }
    };
    Ok(CarryRows {
        hedged: hedged.into_iter().map(AccountId).collect(),
        legs: legs
            .into_iter()
            .map(
                |(account, symbol, long, short)| xynthex_core::venue::CarryLegsIn {
                    account: AccountId(account),
                    symbol,
                    long,
                    short,
                },
            )
            .collect(),
        carried: rows
            .into_iter()
            .map(|(account, symbol, q, basis)| xynthex_core::venue::CarryIn {
                account: AccountId(account),
                symbol,
                q,
                basis,
            })
            .collect(),
        settled: settled
            .into_iter()
            .map(
                |(account, symbol, q, (price, cash))| xynthex_core::venue::CarrySettled {
                    account: AccountId(account),
                    symbol,
                    q,
                    price,
                    cash,
                },
            )
            .collect(),
        windows: windows
            .into_iter()
            .map(
                |(expiry, start, count, sum)| xynthex_core::reference::CarriedFixings {
                    expiry: SimTime(expiry),
                    start: SimTime(start),
                    count,
                    sum,
                },
            )
            .collect(),
    })
}

/// [`rfull_config_of`] from the three configuration blocks.
fn rfull_config_of_blocks(manifest: &Manifest) -> Result<RFullConfig, RunFileError> {
    let version = manifest.initial_config.version;
    let (recorded, reserves) = without_reserves(&manifest.fundamental)?;
    let (recorded, fair) = without_fair(recorded)?;
    let (recorded, bankrupt_wait) = without_bankrupt_wait(recorded)?;
    let (recorded, option_max_slippage) = without_option_slippage(recorded)?;
    // What goes around the slippage cap is of a run with a market.
    if !is_market_version(recorded.version) {
        if reserves != Reserves::NONE {
            return Err(RunFileError::InvalidConfig { field: "reserves" });
        }
        if fair.is_some() {
            return Err(RunFileError::InvalidConfig {
                field: "market.linear_makers",
            });
        }
    }
    let futures_basis = fair.as_ref().and_then(|f| f.futures_basis);
    let (weights, marks_inside) = fair.map(|f| (f.weights, f.marks_inside)).unzip();
    // A feedback run's fundamental block is version 7 and names the base
    // version of the other blocks (ADR 0017 section 2).
    let (f, feedback, market, continuous, takers, impact) =
        rfull_fundamental_of(&recorded, version)?;
    let market = with_weights(market, weights)?;
    for (b, name, schema) in [
        (
            &manifest.initial_config,
            "initial_config",
            SCHEMA_RFULL_INITIAL,
        ),
        (&manifest.agents, "agents", SCHEMA_RFULL_AGENTS),
    ] {
        if b.schema != schema
            || b.version != version
            || !((1..=RFULL_CONFIG_SCHEMA_LIBRARY).contains(&version) || rfull_slotted(version))
        {
            return Err(RunFileError::ConfigSchema {
                block: name,
                schema: b.schema,
                version: b.version,
            });
        }
    }
    let mut external_feeds = Vec::new();
    let mut controlled = None;
    let mut baselines = None;
    let (i, a, risk, levered, focus, external) = if version == 1 {
        let i: RFullInitial = decode_block(&manifest.initial_config, "initial_config")?;
        let a: RFullAgents = decode_block(&manifest.agents, "agents")?;
        (i, a, None, None, None, Vec::new())
    } else {
        let (i, external) = if version >= 4 {
            let i: RFullInitialV4 = if version == 5 {
                let i: RFullInitialV5 = decode_block(&manifest.initial_config, "initial_config")?;
                // Version 5 is written only for a run that declares feeds.
                if i.external_feeds.is_empty() {
                    return Err(RunFileError::InvalidConfig {
                        field: "external_feeds",
                    });
                }
                external_feeds = i
                    .external_feeds
                    .into_iter()
                    .map(feed_spec)
                    .collect::<Result<_, _>>()?;
                i.v4
            } else {
                decode_block(&manifest.initial_config, "initial_config")?
            };
            (i.v2, external_accounts(i.external))
        } else {
            (
                decode_block::<RFullInitialV2>(&manifest.initial_config, "initial_config")?,
                Vec::new(),
            )
        };
        let (a, focus) = if version == 2 {
            (
                decode_block::<RFullAgentsV2>(&manifest.agents, "agents")?,
                None,
            )
        } else if version == RFULL_CONFIG_SCHEMA_LOCKSTEP {
            let a: RFullAgentsV10 = decode_block(&manifest.agents, "agents")?;
            controlled = Some(rfull_controlled(a.controlled)?);
            (a.v3.v2, a.v3.noise_focus)
        } else if version == RFULL_CONFIG_SCHEMA_BASELINE {
            let a: RFullAgentsV11 = decode_block(&manifest.agents, "agents")?;
            controlled = Some(rfull_controlled(a.v10.controlled)?);
            baselines = Some(crate::rfull::RFullBaselines {
                roster: a.baselines.roster,
                params: a.baselines.params,
                max_commands: a.baselines.max_commands,
                max_steps: a.baselines.max_steps,
                initial: a.baselines.initial,
            });
            (a.v10.v3.v2, a.v10.v3.noise_focus)
        } else {
            let a: RFullAgentsV3 = decode_block(&manifest.agents, "agents")?;
            (a.v2, a.noise_focus)
        };
        (
            i.v1,
            a.v1,
            Some(risk_of(i.risk)?),
            a.levered,
            focus,
            external,
        )
    };
    let (margin_rule, mut liquidation, fund) = risk.unwrap_or_default();
    if option_max_slippage.is_some() {
        liquidation
            .as_mut()
            .ok_or(RunFileError::InvalidConfig {
                field: "liq.option_max_slippage",
            })?
            .option_max_slippage = option_max_slippage;
    }
    if bankrupt_wait.is_some() {
        liquidation
            .as_mut()
            .ok_or(RunFileError::InvalidConfig {
                field: "liq.bankrupt_wait",
            })?
            .bankrupt_wait = bankrupt_wait;
    }
    let cfg = RFullConfig {
        // Set from the trigger block by the caller.
        trigger_cap: xynthex_core::triggers::DEFAULT_CASCADE_CAP,
        // Set from the carry block by the caller.
        carried: Vec::new(),
        carry_settled: Vec::new(),
        hedged: Vec::new(),
        carried_legs: Vec::new(),
        carried_fixings: Vec::new(),
        seed: manifest.run.seed,
        start: f.start,
        warm_up: i.warm_up,
        measured: i.measured,
        step: f.step,
        requote_interval: a.requote_interval,
        requote_refresh: a.requote_refresh,
        ladder: xynthex_agents::market_maker::Ladder {
            levels: a.ladder_levels,
            step: a.ladder_step,
        },
        options_mms: a.options_mms,
        extra_feeds: a.extra_feeds,
        latency_agents: a.latency_agents,
        noise_traders: a.noise_traders,
        arbitrageur: a.arbitrageur,
        relation_arb: a.relation_arb.map(rel_arb_params).transpose()?,
        allow_roll: i.allow_roll,
        feedback,
        impact_half_life: impact.map(|(h, _)| h),
        impact_level_cap: impact.and_then(|(_, cap)| cap),
        futures_basis,
        calendar: Calendar {
            day: i.day,
            anchor_instant: i.anchor_instant,
            anchor_day: i.anchor_day,
            expiry_time_of_day: i.expiry_time_of_day,
            min_listing_lead: i.min_listing_lead,
        },
        window: i.window,
        funding: i.funding,
        premium_interval: i.premium_interval,
        strikes: StrikeParams {
            s0: i.s0,
            count: i.count,
            spacing_bps: i.spacing_bps,
            spacing_days: i.spacing_days,
            refresh_interval: i.refresh_interval,
        },
        margin_rule,
        liquidation,
        fund,
        fundamental: GbmJumpParams {
            s0: f.s0,
            mu: f.mu,
            sigma: f.sigma,
            jump_rate: f.jump_rate,
            jump_mean: f.jump_mean,
            jump_std: f.jump_std,
        },
        levered: levered.map(|l| crate::rfull::Levered {
            endowment: l.endowment,
            lots: l.lots,
            orders: l.orders,
            at: l.at,
            every: l.every,
        }),
        noise_focus: focus.map(|f| crate::rfull::NoiseFocus {
            instrument: f.instrument,
            buy_per_mille: f.buy_per_mille,
            max_lots: f.max_lots,
            maker_skew: f.maker_skew,
            maker_limit: f.maker_limit,
        }),
        external,
        external_feeds,
        library: match (&manifest.library, version) {
            (
                Some(blocks),
                RFULL_CONFIG_SCHEMA_LIBRARY
                | RFULL_CONFIG_SCHEMA_LOCKSTEP
                | RFULL_CONFIG_SCHEMA_BASELINE,
            ) => Some(library_of(blocks)?),
            (None, v) if v != RFULL_CONFIG_SCHEMA_LIBRARY => None,
            _ => return Err(RunFileError::InvalidConfig { field: "library" }),
        },
        controlled,
        baselines,
        market,
        continuous,
        // Version 14 is version 12 with the funding on the epoch grid;
        // version 15 is version 14 with the roster of linear makers and
        // the taker profile; version 16 is version 15 with the profile's
        // activity; version 17 is version 16 with the arbitrage desks'
        // terms.
        funding_on_grid: matches!(
            recorded.version,
            RFULL_CONFIG_SCHEMA_MARKET_GRID
                | RFULL_CONFIG_SCHEMA_MARKET_POPULATION
                | RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY
                | RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE
                | RFULL_CONFIG_SCHEMA_MARKET_IMPACT
                | RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP
                | RFULL_CONFIG_SCHEMA_MARKET_VALUE
                | RFULL_CONFIG_SCHEMA_MARKET_DESKS
                | RFULL_CONFIG_SCHEMA_MARKET_DESKS_OWN_MOVE
        ),
        takers,
        desks: with_marks_inside(rfull_desks_of(&recorded)?, marks_inside)?,
        reserves,
    };
    cfg.validate()
        .map_err(|field| RunFileError::InvalidConfig { field })?;
    let StopCondition::AtTime(end) = manifest.run.stop else {
        return Err(RunFileError::InvalidConfig { field: "run.stop" });
    };
    if end != cfg.end() || manifest.run.start != cfg.start {
        return Err(RunFileError::ConfigMismatch);
    }
    let at = match (cfg.continuous, cfg.market, cfg.feedback) {
        (Some(_), _, _) => RFULL_CONFIG_SCHEMA_CONTINUOUS,
        (None, Some(_), _) => market_version_of(&cfg),
        (None, None, Feedback::Exogenous) => version,
        (None, None, Feedback::LinearImpact(_)) => RFULL_CONFIG_SCHEMA_FEEDBACK,
    };
    let [i, a, f] = rfull_blocks_at(&cfg, at)
        .and_then(|b| wrapped(&cfg, b))
        .map_err(RunFileError::Body)?;
    if i != manifest.initial_config || a != manifest.agents || f != manifest.fundamental {
        return Err(RunFileError::ConfigMismatch);
    }
    let library = cfg
        .library
        .as_ref()
        .map(library_blocks)
        .transpose()
        .map_err(RunFileError::Body)?;
    if library != manifest.library {
        return Err(RunFileError::ConfigMismatch);
    }
    Ok(cfg)
}

/// The fundamental block of an R-FULL manifest whose other blocks carry
/// `version`, with the feedback it declares: version
/// [`RFULL_CONFIG_SCHEMA_FEEDBACK`] holds the feedback record, whose `base`
/// must be `version`; any other block version must be `version` and reads
/// as `exogenous`.
fn rfull_fundamental_of(b: &Block, version: u16) -> Result<FundamentalOf, RunFileError> {
    let schema = || RunFileError::ConfigSchema {
        block: "fundamental",
        schema: b.schema,
        version: b.version,
    };
    if b.schema != SCHEMA_RFULL_FUNDAMENTAL {
        return Err(schema());
    }
    if b.version == RFULL_CONFIG_SCHEMA_CONTINUOUS {
        // Version 13 is the fundamental block only, as version 12.
        if fundamental_only(version) {
            return Err(schema());
        }
        let f: FundamentalConfigContinuous = decode_block(b, "fundamental")?;
        if f.base != version || !rfull_base(f.base) {
            return Err(RunFileError::InvalidConfig {
                field: "continuous.base",
            });
        }
        let feedback = match &f.feedback {
            None if f.v1.mode == MODE_EXOGENOUS => Feedback::Exogenous,
            Some(r) if f.v1.mode == MODE_LINEAR_IMPACT => feedback_record_of(r, version)?,
            _ => {
                return Err(RunFileError::InvalidConfig {
                    field: "fundamental.mode",
                });
            }
        };
        let c = &f.continuous;
        return Ok((
            f.v1,
            feedback,
            f.market.as_ref().map(MarketRecord::profile),
            Some(crate::rfull::Continuous {
                pull: c.pull,
                top_up_cash: c.top_up_cash,
                top_up_base: c.top_up_base,
            }),
            None,
            None,
        ));
    }
    if is_market_version(b.version) {
        // Versions 12, 14 and 15 are the fundamental block only; the other
        // blocks carry the base version.
        if is_market_version(version) {
            return Err(schema());
        }
        let population = |t: FundamentalConfigPopulation| -> Result<_, RunFileError> {
            let takers = if t.takers.is_none() {
                None
            } else {
                Some(t.takers.profile()?)
            };
            Ok((t.market, Some(t.makers), takers))
        };
        let mut impact = None;
        let (f, makers, takers) = if b.version == RFULL_CONFIG_SCHEMA_MARKET_POPULATION {
            population(decode_block(b, "fundamental")?)?
        } else if b.version == RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY {
            // Version 16: version 15 with the profile's activity; a block
            // without a taker profile is refused.
            let a: FundamentalConfigActivity = decode_block(b, "fundamental")?;
            let activity = a.activity.spec()?;
            let (f, makers, takers) = population(a.population)?;
            let Some(mut takers) = takers else {
                return Err(RunFileError::InvalidConfig {
                    field: "takers.activity",
                });
            };
            takers.activity = Some(activity);
            (f, makers, Some(takers))
        } else if b.version == RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE
            || b.version == RFULL_CONFIG_SCHEMA_MARKET_IMPACT
            || b.version == RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP
            || b.version == RFULL_CONFIG_SCHEMA_MARKET_VALUE
            || has_desks(b.version)
        {
            // Version 17: version 16 with the arbitrage desks' terms;
            // version 18: version 17 with the impact's half life; version
            // 19: version 18 with the bound of its level; version 20:
            // version 19 with the value agents; version 21: version 20
            // with the makers of several books ([`rfull_desks_of`]); version
            // 22: version 21 with the own move of each.
            let mut value = Vec::new();
            let a: FundamentalConfigArbitrage =
                if b.version == RFULL_CONFIG_SCHEMA_MARKET_VALUE || has_desks(b.version) {
                    let v = if has_desks(b.version) {
                        desks_block(b)?.desks.value
                    } else {
                        decode_block::<FundamentalConfigValue>(b, "fundamental")?
                    };
                    value = v.value.iter().map(TakerValueRecord::spec).collect();
                    let i = v.cap;
                    impact = Some((i.impact.half_life, Some(i.level_cap)));
                    i.impact.arbitrage
                } else if b.version == RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP {
                    let i: FundamentalConfigImpactCap = decode_block(b, "fundamental")?;
                    impact = Some((i.impact.half_life, Some(i.level_cap)));
                    i.impact.arbitrage
                } else if b.version == RFULL_CONFIG_SCHEMA_MARKET_IMPACT {
                    let i: FundamentalConfigImpact = decode_block(b, "fundamental")?;
                    impact = Some((i.half_life, None));
                    i.arbitrage
                } else {
                    decode_block(b, "fundamental")?
                };
            let activity = a.activity.activity.spec()?;
            let (f, makers, takers) = population(a.activity.population)?;
            let Some(mut takers) = takers else {
                return Err(RunFileError::InvalidConfig {
                    field: "takers.arbitrage",
                });
            };
            takers.activity = Some(activity);
            takers.arbitrage = Some(crate::takers::ArbitrageSpec {
                taker_bps: a.arbitrage.taker_bps,
            });
            takers.value = value;
            (f, makers, Some(takers))
        } else {
            (
                decode_block::<FundamentalConfigMarket>(b, "fundamental")?,
                None,
                None,
            )
        };
        if f.base != version || !rfull_base(f.base) {
            return Err(RunFileError::InvalidConfig {
                field: "market.base",
            });
        }
        let feedback = match &f.feedback {
            None if f.v1.mode == MODE_EXOGENOUS => Feedback::Exogenous,
            Some(r) if f.v1.mode == MODE_LINEAR_IMPACT => feedback_record_of(r, version)?,
            _ => {
                return Err(RunFileError::InvalidConfig {
                    field: "fundamental.mode",
                });
            }
        };
        // An empty roster applies as none: the profile as version 14 has it.
        let market = match makers {
            Some(m) => m
                .apply(f.market.profile())
                .ok_or(RunFileError::InvalidConfig {
                    field: "market.linear_makers",
                })?,
            None => f.market.profile(),
        };
        // A half life needs the term (18 and 19 are `linear-impact` only).
        if impact.is_some() && feedback == Feedback::Exogenous {
            return Err(RunFileError::InvalidConfig {
                field: "feedback.half_life",
            });
        }
        return Ok((f.v1, feedback, Some(market), None, takers, impact));
    }
    if b.version != RFULL_CONFIG_SCHEMA_FEEDBACK {
        if b.version != version {
            return Err(schema());
        }
        let f: FundamentalConfig = decode_block(b, "fundamental")?;
        if f.mode != MODE_EXOGENOUS {
            return Err(RunFileError::InvalidConfig {
                field: "fundamental.mode",
            });
        }
        return Ok((f, Feedback::Exogenous, None, None, None, None));
    }
    let f: FundamentalConfigFeedback = decode_block(b, "fundamental")?;
    if f.v1.mode != MODE_LINEAR_IMPACT {
        return Err(RunFileError::InvalidConfig {
            field: "fundamental.mode",
        });
    }
    Ok((
        f.v1,
        feedback_record_of(&f.feedback, version)?,
        None,
        None,
        None,
        None,
    ))
}

/// The market makers of several books a fundamental block declares: none
/// before version 21, at least one there. A version 22 block has one own move
/// a maker, none for one without options, and at least one set: anything else
/// is not what a run writes.
fn rfull_desks_of(b: &Block) -> Result<Vec<crate::desks::DeskLayout>, RunFileError> {
    if !has_desks(b.version) {
        return Ok(Vec::new());
    }
    let refused = RunFileError::InvalidConfig { field: "desks" };
    let f = desks_block(b)?;
    let desks: Option<Vec<_>> = f.desks.desks.iter().map(DeskRecord::layout).collect();
    let Some(mut desks) = desks.filter(|d| !d.is_empty()) else {
        return Err(refused);
    };
    let any = f.own_moves.iter().any(Option::is_some);
    if f.own_moves.len() != desks.len()
        || any != (b.version == RFULL_CONFIG_SCHEMA_MARKET_DESKS_OWN_MOVE)
    {
        return Err(refused);
    }
    for (desk, own_move) in desks.iter_mut().zip(f.own_moves) {
        match &mut desk.options {
            Some(o) => o.own_move = own_move,
            None if own_move.is_some() => return Err(refused),
            None => {}
        }
    }
    Ok(desks)
}

/// `desks` with those that keep the marks of their series inside their quotes
/// as version 25 records them: one each, and only for one whose series follow
/// their own marks; anything else is not what a run writes.
fn with_marks_inside(
    mut desks: Vec<crate::desks::DeskLayout>,
    marks_inside: Option<Vec<bool>>,
) -> Result<Vec<crate::desks::DeskLayout>, RunFileError> {
    let Some(marks_inside) = marks_inside else {
        return Ok(desks);
    };
    let refused = RunFileError::InvalidConfig { field: "desks" };
    if marks_inside.len() != desks.len() {
        return Err(refused);
    }
    for (desk, inside) in desks.iter_mut().zip(marks_inside) {
        match &mut desk.options {
            Some(o) if o.own_move.is_some() => o.mark_inside = inside,
            _ if inside => return Err(refused),
            _ => {}
        }
    }
    Ok(desks)
}

/// What a fundamental block declares: the block, the feedback, the market
/// profile, the continuous settings, the taker profile and the transient
/// impact's half life and level bound.
type FundamentalOf = (
    FundamentalConfig,
    Feedback,
    Option<MarketProfile>,
    Option<crate::rfull::Continuous>,
    Option<crate::takers::TakerProfile>,
    Option<(u32, Option<Decimal>)>,
);

/// True for a base version a feedback or market record may name.
fn rfull_base(base: u16) -> bool {
    (RFULL_CONFIG_SCHEMA..=RFULL_CONFIG_SCHEMA_LIBRARY).contains(&base) || rfull_slotted(base)
}

/// The feedback a feedback record declares over the blocks of `version`.
fn feedback_record_of(r: &FeedbackRecord, version: u16) -> Result<Feedback, RunFileError> {
    if r.base != version || !rfull_base(r.base) {
        return Err(RunFileError::InvalidConfig {
            field: "feedback.base",
        });
    }
    let instruments =
        FeedbackKinds::from_bits(r.instruments).map_err(|_| RunFileError::InvalidConfig {
            field: "feedback.instruments",
        })?;
    Ok(Feedback::LinearImpact(LinearImpactParams {
        lambda: r.lambda,
        instruments,
        cap: r.cap,
    }))
}

/// The manifest of a new R-FULL run of `cfg`, without results. Its `RunId`
/// is UUIDv5 of the scenario hash and the seed (CORE 7.1), so an R-FULL and
/// an R-M3 run of one configuration and seed share it.
///
/// # Errors
///
/// A [`TapeError`] if the fingerprint cannot be computed.
pub fn rfull_manifest(cfg: &RFullConfig, input: FingerprintInput) -> Result<Manifest, TapeError> {
    let mut m = rfull_manifest_without_run_id(cfg, input)?;
    identity::assign_run_id(&mut m)?;
    Ok(m)
}

fn rfull_manifest_without_run_id(
    cfg: &RFullConfig,
    input: FingerprintInput,
) -> Result<Manifest, TapeError> {
    let [initial_config, agents, fundamental] =
        rfull_blocks(cfg).map_err(|source| TapeError::Xenc {
            file: run::MANIFEST,
            source,
        })?;
    let mut m = manifest_without_run_id(&Rm2Config::short(cfg.seed), input)?;
    m.trigger_cap = trigger_block_of(cfg.trigger_cap);
    m.carry = carry_block_of(cfg).map_err(|source| TapeError::Xenc {
        file: run::MANIFEST,
        source,
    })?;
    m.run.seed = cfg.seed;
    m.run.start = cfg.start;
    m.run.stop = StopCondition::AtTime(cfg.end());
    m.initial_config = initial_config;
    m.agents = agents;
    m.fundamental = fundamental;
    m.library = cfg
        .library
        .as_ref()
        .map(library_blocks)
        .transpose()
        .map_err(|source| TapeError::Xenc {
            file: run::MANIFEST,
            source,
        })?;
    Ok(m)
}

/// Writes a finished R-FULL run to the new directory `dir` and seals it:
/// the recorded inputs are replayed into the run's tape, whose output hash
/// must be the live one.
///
/// # Errors
///
/// [`RunFileError::NotSealedLive`] without the live results or the
/// recorded inputs, [`RunFileError::OutputHashMismatch`] if the written
/// tape is not the live one, and tape errors.
pub fn write_rfull_run(
    dir: &Path,
    cfg: &RFullConfig,
    live: &RFullRun,
    input: FingerprintInput,
) -> Result<Manifest, RunFileError> {
    write_rfull_run_as(dir, cfg, live, input, None)
}

/// [`write_rfull_run`] for a run paced at the starting speed `k` (`serve`):
/// the manifest records the paced clock mode and `k` (information only,
/// never read by replay).
///
/// # Errors
///
/// As [`write_rfull_run`].
pub fn write_rfull_run_paced(
    dir: &Path,
    cfg: &RFullConfig,
    live: &RFullRun,
    input: FingerprintInput,
    k: Decimal,
) -> Result<Manifest, RunFileError> {
    write_rfull_run_as(dir, cfg, live, input, Some(k))
}

fn write_rfull_run_as(
    dir: &Path,
    cfg: &RFullConfig,
    live: &RFullRun,
    input: FingerprintInput,
    paced: Option<Decimal>,
) -> Result<Manifest, RunFileError> {
    // `rfull_run_manifest` refuses a controlled agent (its runs are
    // written by [`write_rfull_lockstep_run`]) before anything else.
    let (m, end) = rfull_run_manifest(cfg, live, input, paced)?;
    let recorded = live.recorded.as_ref().ok_or(RunFileError::NotSealedLive)?;
    let mut w = RunWriter::create(dir, m, OutputMode::Persist, false)?;
    crate::rfull::replay_into(cfg, recorded, w.tape())?;
    let sealed = w.seal(end)?;
    let hash = sealed.manifest.results.as_ref().map(|r| r.output_hash);
    if hash != Some(live.tape.output_hash) {
        return Err(RunFileError::OutputHashMismatch);
    }
    if paced.is_none() && !live.ingress {
        // `serve` (paced) and a run with an ingress queue write their own
        // `diag/` with the driver's lines.
        write_execution_line(dir);
    }
    Ok(sealed.manifest)
}

/// The manifest (without results) of the live run `live` of `cfg` and its
/// end reason, as [`write_rfull_run_paced`] seals it; `paced` is the speed
/// factor of a paced run.
///
/// # Errors
///
/// [`RunFileError::InvalidConfig`] for a controlled agent,
/// [`RunFileError::NotSealedLive`] for a run with no results, and the
/// manifest's errors.
pub fn rfull_run_manifest(
    cfg: &RFullConfig,
    live: &RFullRun,
    input: FingerprintInput,
    paced: Option<Decimal>,
) -> Result<(Manifest, EndReason), RunFileError> {
    if cfg.controlled.is_some() {
        return Err(RunFileError::InvalidConfig {
            field: "controlled",
        });
    }
    let results = live.results.as_ref().ok_or(RunFileError::NotSealedLive)?;
    let end = end_reason(results.end);
    let mut m = rfull_manifest(cfg, input)?;
    if let Some(k) = paced {
        m.run.clock_mode = ClockMode::Paced;
        m.run.speed_factor = k;
    }
    if live.ingress {
        // As for R-M2: a run with an ingress queue accepts external
        // participants, set at start (gateway.md 3.5; CORE 10.2).
        m.run.external_participants = true;
        m.run.tier = Tier::External;
    }
    Ok((m, end))
}

/// Writes a finished in process baseline run ([`crate::baseline_run`];
/// XM6-17b) to the new directory `dir` and seals it: the manifest of `cfg`
/// at config version [`RFULL_CONFIG_SCHEMA_BASELINE`], clock mode `Afap`,
/// tier `CrossPlatform`, no lockstep group, outputs persisted, and the
/// benchmark `group` of a baseline or tuning entry (DES-BENCH 10.1), which
/// must name the block's baseline and the slot accounts. The run's
/// inputs are replayed into the tape, whose output hash must be the
/// run's. It replays with [`replay_rfull_dir`] and re-simulates with
/// [`resim_into`].
///
/// # Errors
///
/// [`RunFileError::InvalidConfig`] without a baseline block,
/// [`RunFileError::NotSealedLive`] for a run not sealed,
/// [`RunFileError::OutputHashMismatch`] if the written tape is not the
/// run's, and tape errors.
pub fn write_rfull_baseline_run(
    dir: &Path,
    cfg: &RFullConfig,
    run: &crate::baseline_run::BaselineRun,
    group: Option<xynthex_tape::manifest::BenchmarkGroup>,
    input: FingerprintInput,
) -> Result<Manifest, RunFileError> {
    let b = cfg
        .baselines
        .as_ref()
        .ok_or(RunFileError::InvalidConfig { field: "baselines" })?;
    // The group names the block's baseline and the slots' accounts.
    if let Some(g) = &group {
        let slots: Vec<(u32, u32)> = cfg
            .controlled
            .as_ref()
            .map(|c| c.agents().iter().map(|(a, c)| (a.0, c.0)).collect())
            .unwrap_or_default();
        if g.baseline != b.roster || g.agents != slots {
            return Err(RunFileError::InvalidConfig { field: "benchmark" });
        }
    }
    let tape = run.run.tape();
    let live = tape.summary.as_ref().ok_or(RunFileError::NotSealedLive)?;
    let mut m = rfull_manifest_without_run_id(cfg, input)?;
    m.benchmark = group;
    identity::assign_run_id(&mut m)?;
    let mut w = RunWriter::create(dir, m, OutputMode::Persist, false)?;
    crate::rfull::replay_into(cfg, tape.recorded(), w.tape())?;
    let sealed = w.seal(end_reason(run.results.run.end))?;
    let hash = sealed.manifest.results.as_ref().map(|r| r.output_hash);
    if hash != Some(live.output_hash) {
        return Err(RunFileError::OutputHashMismatch);
    }
    write_execution_line(dir);
    Ok(sealed.manifest)
}

/// True if `t` is a decision instant `b_j = start + (j + 1) * step +
/// decision_offset` of the controlled agents of `cfg` inside the run (ADR
/// 0016 sections 3 and 15; XM6-27).
fn rfull_decision_instant(cfg: &RFullConfig, t: SimTime) -> bool {
    cfg.controlled.as_ref().is_some_and(|c| {
        let first = cfg.start.0.saturating_add(c.decision_offset.0);
        c.step.0 > 0 && t.0 > first && t <= cfg.end() && (t.0 - first).is_multiple_of(c.step.0)
    })
}

/// The manifest of a lockstep R-FULL run of `cfg` before its seal (XM6-22):
/// clock mode `Lockstep`, tier `External` (DES-MARL 1), the lockstep
/// `group`, whose controlled ids must be the configuration's, and the
/// refusals, each at a decision instant `start + (j + 1) * step`.
fn rfull_lockstep_manifest(
    cfg: &RFullConfig,
    group: xynthex_tape::manifest::Lockstep,
    refusals: &[(AgentId, SimTime)],
    input: FingerprintInput,
) -> Result<Manifest, RunFileError> {
    let c = cfg.controlled.as_ref().ok_or(RunFileError::InvalidConfig {
        field: "controlled",
    })?;
    let ids: Vec<u32> = c.agents().iter().map(|(a, _)| a.0).collect();
    if group.controlled().collect::<Vec<u32>>() != ids {
        return Err(RunFileError::InvalidConfig { field: "lockstep" });
    }
    if refusals
        .iter()
        .any(|(a, t)| !ids.contains(&a.0) || !rfull_decision_instant(cfg, *t))
    {
        return Err(RunFileError::InvalidConfig { field: "refusals" });
    }
    let mut m = rfull_manifest_without_run_id(cfg, input)?;
    m.run.clock_mode = ClockMode::Lockstep;
    m.run.tier = Tier::External;
    m.lockstep = Some(group);
    if !refusals.is_empty() {
        let list: Vec<(u32, SimTime)> = refusals.iter().map(|(a, t)| (a.0, *t)).collect();
        m.refusals = Some(
            SortedVec::from_unsorted(list)
                .map_err(|_| RunFileError::InvalidConfig { field: "refusals" })?,
        );
    }
    identity::assign_run_id(&mut m)?;
    Ok(m)
}

/// Writes a finished lockstep R-FULL episode
/// ([`crate::lockstep_rfull`]) to the new directory `dir` and seals it with
/// its lockstep outcome (XM6-22; `docs/design/lockstep.md` 8): the manifest
/// of `cfg` at config version [`RFULL_CONFIG_SCHEMA_LOCKSTEP`], clock mode
/// `Lockstep`, tier `External`, the lockstep `group` and the refused
/// actions (ADR 0016 section 15). The episode's inputs are replayed into
/// the run's tape, whose output hash must be the episode's. It replays
/// with [`replay_rfull_dir`] like any R-FULL run.
///
/// # Errors
///
/// [`RunFileError::InvalidConfig`] for a configuration without controlled
/// agents, a group of other ids or a refusal off a decision instant;
/// [`RunFileError::NotSealedLive`] for an episode not sealed;
/// [`RunFileError::OutputHashMismatch`] if the written tape is not the
/// episode's; and tape errors.
#[allow(clippy::too_many_arguments)]
pub fn write_rfull_lockstep_run(
    dir: &Path,
    cfg: &RFullConfig,
    tape: &crate::lockstep_rfull::RFullEpisodeTape,
    group: xynthex_tape::manifest::Lockstep,
    outcome: xynthex_tape::manifest::LockstepOutcome,
    refusals: &[(AgentId, SimTime)],
    end: RunEnd,
    input: FingerprintInput,
) -> Result<Manifest, RunFileError> {
    let live = tape.summary.as_ref().ok_or(RunFileError::NotSealedLive)?;
    let m = rfull_lockstep_manifest(cfg, group, refusals, input)?;
    // An episode keeps its `output_hash` only (lockstep.md 5.1): a replay
    // recomputes the outputs and the journal it covers.
    let mut w = RunWriter::create(dir, m, OutputMode::HashOnly, false)?;
    crate::rfull::replay_into(cfg, tape.recorded(), w.tape())?;
    let sealed = w.seal_with(end_reason(end), Some(outcome))?;
    let hash = sealed.manifest.results.as_ref().map(|r| r.output_hash);
    if hash != Some(live.output_hash) {
        return Err(RunFileError::OutputHashMismatch);
    }
    write_execution_line(dir);
    Ok(sealed.manifest)
}

/// The seed free scenario hash (CORE 7.1) of the lockstep R-FULL runs of
/// `cfg`: the hash [`write_rfull_lockstep_run`] gives every episode of the
/// configuration, whatever its seed, role, policy or `max_commands`, which
/// the scenario hash does not cover (`xynthex_tape::identity`).
///
/// # Errors
///
/// As [`write_rfull_lockstep_run`] for the configuration and its manifest.
pub fn lockstep_rfull_scenario_hash(
    cfg: &RFullConfig,
    input: FingerprintInput,
) -> Result<[u8; 32], RunFileError> {
    let ids: Vec<(u32, [u8; 32])> = cfg
        .controlled
        .as_ref()
        .map(|c| c.agents().iter().map(|(a, _)| (a.0, [0; 32])).collect())
        .ok_or(RunFileError::InvalidConfig {
            field: "controlled",
        })?;
    let group = xynthex_tape::manifest::Lockstep {
        max_commands: 1,
        role: xynthex_tape::manifest::EvalRole::Training,
        training_ref: None,
        agents: SortedVec::new(ids)
            .map_err(|_| RunFileError::InvalidConfig { field: "lockstep" })?,
    };
    let m = rfull_lockstep_manifest(cfg, group, &[], input)?;
    Ok(identity::scenario_hash(&m)?)
}

/// What a replay of an R-FULL run directory left.
pub struct ReplayedRFull {
    /// The configuration read from the manifest.
    pub config: RFullConfig,
    /// The sealed output hash, equal to the replay's.
    pub output_hash: [u8; 32],
    /// The venue after the last input.
    pub venue: Venue,
    /// Whether the replay can certify (as [`ReplayedRun::conformance`]).
    pub conformance: Conformance,
    /// The refused actions of a lockstep run, each `(agent, b_j)` (ADR
    /// 0016 section 15); empty otherwise.
    pub refusals: Vec<(AgentId, SimTime)>,
}

/// The inputs of a run directory's `inputs.xt`, in order, as a replay
/// takes them, unverified: it checks each frame, not the run (no
/// manifest, hash or seal check). [`replay_rfull_dir`] verifies first.
///
/// # Errors
///
/// [`RunFileError::Io`] and the tape's and the bodies' errors.
pub fn read_unverified_inputs(
    dir: &Path,
) -> Result<Vec<(u64, OrderKey, VenueInput)>, RunFileError> {
    let file = File::open(dir.join(run::INPUTS)).map_err(|e| RunFileError::Io(e.to_string()))?;
    let mut reader = InputReader::new(BufReader::new(file));
    let mut recorded = Vec::new();
    while let Some(rec) = reader.next_input()? {
        let seq = rec.header.seq.get();
        let input = input_from_bytes(&rec.body).map_err(RunFileError::Body)?;
        recorded.push((
            seq,
            OrderKey {
                t: rec.header.t,
                class: rec.header.class,
                sub: rec.header.sub,
                ins: seq,
            },
            input,
        ));
    }
    Ok(recorded)
}

/// Verifies an R-FULL run directory and replays its input tape on a fresh
/// venue built from its manifest (CORE 10.3), checking the sealed output
/// hash and that the journal on the tape rebuilds the final balances.
///
/// # Errors
///
/// As [`replay_run_dir`].
pub fn replay_rfull_dir(
    dir: &Path,
    running: &FingerprintInput,
) -> Result<ReplayedRFull, RunFileError> {
    replay_rfull_checked(dir, running, false)
}

fn replay_rfull_checked(
    dir: &Path,
    running: &FingerprintInput,
    allow_core_drift: bool,
) -> Result<ReplayedRFull, RunFileError> {
    let report = run::verify_dir(dir, running, allow_core_drift)?;
    if !report.sealed {
        return Err(RunFileError::Unsealed);
    }
    let config = rfull_config_of(&report.manifest)?;
    let refusals: Vec<(AgentId, SimTime)> = report
        .manifest
        .refusals
        .as_ref()
        .map(|r| {
            r.as_slice()
                .iter()
                .map(|(a, t)| (AgentId(*a), *t))
                .collect()
        })
        .unwrap_or_default();
    let ids: Vec<u32> = config
        .controlled
        .as_ref()
        .map(|c| c.agents().iter().map(|(a, _)| a.0).collect())
        .unwrap_or_default();
    if refusals
        .iter()
        .any(|(a, t)| !ids.contains(&a.0) || !rfull_decision_instant(&config, *t))
    {
        return Err(RunFileError::Tape(TapeError::Xenc {
            file: run::MANIFEST,
            source: XencError::Invalid {
                what: "a refusal at an instant that is not a decision instant",
            },
        }));
    }
    // A baseline run (XM6-17b) stops where the environment truncates a
    // policy episode, before the scheduled stop, as a lockstep run does.
    let baseline = rfull_config_of(&report.manifest).is_ok_and(|c| c.baselines.is_some());
    let results = report.manifest.results.ok_or(RunFileError::Unsealed)?;
    let recorded = read_unverified_inputs(dir)?;
    check_ingress(
        report.manifest.run.external_participants,
        report.manifest.lockstep.is_some() || baseline,
        &report.manifest.run.stop,
        recorded
            .iter()
            .map(|(seq, key, input)| (*seq, key.t, input)),
    )?;
    crate::rm2::check_sequence(recorded.iter().map(|(seq, key, input)| (*seq, *key, input)))
        .map_err(RunFileError::Replay)?;
    let mut writer = TapeWriter::new(Vec::new(), None, Vec::new(), false);
    let venue = crate::rfull::replay_into(&config, &recorded, &mut writer)?;
    let summary = writer.seal()?;
    if summary.output_hash != results.output_hash {
        return Err(RunFileError::OutputHashMismatch);
    }
    let journal = journal_of(dir, venue.exchange().ledger().journal())?;
    check_journal_balances(&journal, venue.exchange().ledger().balances())?;
    Ok(ReplayedRFull {
        conformance: report.conformance,
        config,
        output_hash: results.output_hash,
        venue,
        refusals,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Version 5 is written only with feeds, so a
    /// version 5 block with none is refused; a fixed set is written
    /// ascending with no repeat, so any other list is refused.
    #[test]
    fn version_5_refuses_no_feeds_and_unsorted_fixed_sets() {
        use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
        use xynthex_driver::feed::{Conflation, LatencyModel};
        let fixed = |ids: &[u32]| ExternalFeedSpec {
            id: 1,
            set: FeedSet::Fixed(ids.iter().map(|i| InstrumentId(*i)).collect()),
            latency: LatencyModel::Fixed(SimDuration(1)),
            conflation: Conflation::EveryDelta,
        };
        let mut cfg = RFullConfig::seconds(7, 1);
        cfg.external_feeds = vec![fixed(&[1, 2])];
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(m.initial_config.version, 5);
        assert_eq!(rfull_config_of(&m).unwrap(), cfg);
        let rewrite = |f: &dyn Fn(&mut RFullInitialV5)| {
            let mut i: RFullInitialV5 = decode_block(&m.initial_config, "initial_config").unwrap();
            f(&mut i);
            let mut m2 = m.clone();
            m2.initial_config = block(SCHEMA_RFULL_INITIAL, 5, &i).unwrap();
            rfull_config_of(&m2)
        };
        assert!(rewrite(&|_| {}).is_ok());
        assert!(matches!(
            rewrite(&|i| i.external_feeds.clear()),
            Err(RunFileError::InvalidConfig {
                field: "external_feeds"
            })
        ));
        for ids in [vec![2, 1], vec![1, 1]] {
            assert!(matches!(
                rewrite(&|i| i.external_feeds[0].instruments =
                    ids.iter().map(|i| InstrumentId(*i)).collect()),
                Err(RunFileError::InvalidConfig {
                    field: "external_feeds.set"
                })
            ));
        }
    }

    /// XM6-22: version 7 is the feedback fundamental block
    /// only, so an initial or agents block at 7 is refused; and a feedback
    /// record whose base is not the other blocks' version is refused.
    #[test]
    fn version_7_blocks_and_a_foreign_feedback_base_are_refused() {
        use xynthex_driver::fundamental::{FeedbackKinds, LinearImpactParams};
        let mut cfg = RFullConfig::seconds(7, 6);
        cfg.controlled = Some(crate::rfull::RFullControlled {
            count: 1,
            kind: "k".to_owned(),
            crate_name: "c".to_owned(),
            version: "0".to_owned(),
            think: SimDuration(0),
            step: SimDuration(1_000_000_000),
            decision_offset: crate::rfull::LIBRARY_DECISION_OFFSET,
        });
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(m.agents.version, RFULL_CONFIG_SCHEMA_LOCKSTEP);
        assert_eq!(rfull_config_of(&m).unwrap(), cfg);
        for which in ["initial", "agents"] {
            let mut bad = m.clone();
            match which {
                "initial" => bad.initial_config.version = RFULL_CONFIG_SCHEMA_FEEDBACK,
                _ => bad.agents.version = RFULL_CONFIG_SCHEMA_FEEDBACK,
            }
            assert!(
                matches!(
                    rfull_config_of(&bad),
                    Err(RunFileError::ConfigSchema { .. })
                ),
                "{which} at 7"
            );
        }
        let mut both = m.clone();
        both.initial_config.version = RFULL_CONFIG_SCHEMA_FEEDBACK;
        both.agents.version = RFULL_CONFIG_SCHEMA_FEEDBACK;
        both.fundamental.version = RFULL_CONFIG_SCHEMA_FEEDBACK;
        assert!(rfull_config_of(&both).is_err(), "every block at 7");

        cfg.feedback = Feedback::LinearImpact(LinearImpactParams {
            lambda: Decimal::new(1, 5),
            instruments: FeedbackKinds::DEFAULT,
            cap: Decimal::new(1, 2),
        });
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_FEEDBACK);
        assert_eq!(rfull_config_of(&m).unwrap(), cfg);
        for base in [RFULL_CONFIG_SCHEMA, RFULL_CONFIG_SCHEMA_LIBRARY, 7, 9] {
            let mut f: FundamentalConfigFeedback =
                decode_block(&m.fundamental, "fundamental").unwrap();
            f.feedback.base = base;
            let mut bad = m.clone();
            bad.fundamental =
                block(SCHEMA_RFULL_FUNDAMENTAL, RFULL_CONFIG_SCHEMA_FEEDBACK, &f).unwrap();
            assert!(
                matches!(
                    rfull_config_of(&bad),
                    Err(RunFileError::InvalidConfig {
                        field: "feedback.base"
                    })
                ),
                "base {base}"
            );
        }
    }

    /// `cfg` with one slippage cap for every liquidation order and no bound on
    /// a shortfall, as the runs recorded before version 24 have: the versions
    /// below it are written by those alone.
    fn one_cap(mut cfg: RFullConfig) -> RFullConfig {
        if let Some(l) = &mut cfg.liquidation {
            l.option_max_slippage = None;
            l.bankrupt_wait = None;
        }
        cfg
    }

    /// XM8-26: a market profile is the fundamental block at version 12 over
    /// the base of the other blocks, alone, with external feeds and with
    /// feedback; each reads back to the same config, a run without one
    /// keeps its manifest, and a foreign base or a profile that breaks a
    /// rule is refused.
    #[test]
    fn a_market_profile_round_trips_at_version_12() {
        use crate::rfull::MarketProfile;
        use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
        use xynthex_driver::feed::{Conflation, LatencyModel};
        use xynthex_driver::fundamental::{FeedbackKinds, LinearImpactParams};
        let plain = RFullConfig::seconds(7, 1);
        let before = rfull_manifest(&plain, fingerprint_input()).unwrap();
        assert_eq!(before.fundamental.version, RFULL_CONFIG_SCHEMA);
        let mut cfg = plain.clone().with_market(MarketProfile::LIQUID);
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET);
        assert_eq!(m.initial_config, before.initial_config);
        assert_eq!(m.agents, before.agents);
        assert_ne!(m.run.run_id, before.run.run_id);
        assert_eq!(rfull_config_of(&m).unwrap(), cfg);
        cfg.external_feeds = vec![ExternalFeedSpec {
            id: 1,
            set: FeedSet::Fixed([InstrumentId(1)].into_iter().collect()),
            latency: LatencyModel::Fixed(SimDuration(1)),
            conflation: Conflation::EveryDelta,
        }];
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(m.initial_config.version, RFULL_CONFIG_SCHEMA_FEEDS);
        assert_eq!(rfull_config_of(&m).unwrap(), cfg);
        cfg.feedback = Feedback::LinearImpact(LinearImpactParams {
            lambda: Decimal::new(1, 5),
            instruments: FeedbackKinds::DEFAULT,
            cap: Decimal::new(1, 2),
        });
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET);
        assert_eq!(rfull_config_of(&m).unwrap(), cfg);
        let rewrite = |f: &dyn Fn(&mut FundamentalConfigMarket)| {
            let mut b: FundamentalConfigMarket =
                decode_block(&m.fundamental, "fundamental").unwrap();
            f(&mut b);
            let mut m2 = m.clone();
            m2.fundamental =
                block(SCHEMA_RFULL_FUNDAMENTAL, RFULL_CONFIG_SCHEMA_MARKET, &b).unwrap();
            rfull_config_of(&m2)
        };
        assert!(rewrite(&|_| {}).is_ok());
        assert!(matches!(
            rewrite(&|b| b.base = RFULL_CONFIG_SCHEMA),
            Err(RunFileError::InvalidConfig {
                field: "market.base"
            })
        ));
        assert!(matches!(
            rewrite(&|b| b.feedback = None),
            Err(RunFileError::InvalidConfig {
                field: "fundamental.mode"
            })
        ));
        assert!(matches!(
            rewrite(&|b| b.market.linear_levels = 0),
            Err(RunFileError::InvalidConfig {
                field: "market.linear_ladder"
            })
        ));
        assert!(matches!(
            rewrite(&|b| b.market.options_half_spread = Decimal::ONE),
            Err(RunFileError::InvalidConfig {
                field: "market.options_half_spread"
            })
        ));
        // What the makers and the reference engine would refuse, or run
        // degenerate on: a size over the inventory limit, a half spread
        // whose skew reaches 1, a surface far out of range.
        type Alter<'a> = &'a dyn Fn(&mut FundamentalConfigMarket);
        let refused: [(Alter, &str); 9] = [
            (
                &|b| b.market.linear_size_spot = 20_000,
                "market.linear_size",
            ),
            (
                &|b| b.market.linear_size_perpetual = 1_001,
                "market.linear_size",
            ),
            (&|b| b.market.linear_size_future = 0, "market.linear_size"),
            (
                &|b| b.market.options_half_spread = Decimal::new(995, 3),
                "market.options_half_spread",
            ),
            (
                &|b| b.market.beta = Decimal::from(100_000_000_000_i64),
                "market.vol",
            ),
            (&|b| b.market.a = Decimal::from(11), "market.vol"),
            (&|b| b.market.sigma_base = Decimal::from(11), "market.vol"),
            (&|b| b.market.f_max = Decimal::from(101), "market.vol"),
            (&|b| b.market.noise_perpetual = 0, "market.noise_weights"),
        ];
        for (alter, field) in refused {
            let got = rewrite(alter);
            assert!(
                matches!(got, Err(RunFileError::InvalidConfig { field: f }) if f == field),
                "{field}: {got:?}"
            );
        }
        // It composes with a library base (6) and a lockstep base (10).
        let library = RFullConfig::jump_crash(51).with_market(MarketProfile::LIQUID);
        let m = rfull_manifest(&library, fingerprint_input()).unwrap();
        assert_eq!(m.initial_config.version, RFULL_CONFIG_SCHEMA_LIBRARY);
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET);
        assert_eq!(rfull_config_of(&m).unwrap(), library);
        let mut lockstep = RFullConfig::seconds(7, 6).with_market(MarketProfile::LIQUID);
        lockstep.controlled = Some(crate::rfull::RFullControlled {
            count: 1,
            kind: "k".to_owned(),
            crate_name: "c".to_owned(),
            version: "0".to_owned(),
            think: SimDuration(0),
            step: SimDuration(1_000_000_000),
            decision_offset: crate::rfull::LIBRARY_DECISION_OFFSET,
        });
        let m = rfull_manifest(&lockstep, fingerprint_input()).unwrap();
        assert_eq!(m.agents.version, RFULL_CONFIG_SCHEMA_LOCKSTEP);
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET);
        assert_eq!(rfull_config_of(&m).unwrap(), lockstep);
    }

    /// A profile with a roster of linear makers writes the block of version
    /// 14 followed by the roster at version 15, with the extra makers' ids
    /// in the agents block, and reads back to the same config; a run
    /// recorded before reads with one maker a book, as it ran. A foreign
    /// base, a roster that breaks a rule, or a version 15 block with no
    /// roster (which a writer records at version 14) is refused.
    #[test]
    fn a_roster_of_linear_makers_round_trips_at_version_15() {
        use crate::rfull::MarketProfile;
        let grid = RFullConfig::seconds(7, 1)
            .with_market(MarketProfile::LIQUID)
            .with_funding_on_grid();
        let before = rfull_manifest(&grid, fingerprint_input()).unwrap();
        assert_eq!(before.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_GRID);
        let cfg = RFullConfig {
            market: Some(MarketProfile::LAYERED),
            ..grid.clone()
        };
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_POPULATION);
        // The profile's own fields are those of the roster free one.
        assert!(m.fundamental.bytes.starts_with(&before.fundamental.bytes));
        assert!(m.fundamental.bytes.len() > before.fundamental.bytes.len());
        assert_eq!(m.initial_config, before.initial_config);
        // The agents block lists the extra makers with every agent.
        assert_ne!(m.agents, before.agents);
        assert_ne!(m.run.run_id, before.run.run_id);
        let read = rfull_config_of(&m).unwrap();
        assert_eq!(read, cfg);
        assert!(read.funds_on_epoch_grid());
        assert_eq!(rfull_config_of(&before).unwrap(), grid);
        // A refill delay of the base makers alone is a roster too.
        let refill = RFullConfig {
            market: Some(MarketProfile {
                linear_refill: SimDuration(5_000_000),
                ..MarketProfile::LIQUID
            }),
            ..grid.clone()
        };
        let mr = rfull_manifest(&refill, fingerprint_input()).unwrap();
        assert_eq!(
            mr.fundamental.version,
            RFULL_CONFIG_SCHEMA_MARKET_POPULATION
        );
        assert_eq!(mr.agents, before.agents);
        assert_eq!(rfull_config_of(&mr).unwrap(), refill);
        // Off the grid a roster has no block version.
        let off = RFullConfig {
            funding_on_grid: false,
            ..cfg.clone()
        };
        assert!(rfull_blocks(&off).is_err());
        let rewrite = |f: &dyn Fn(&mut FundamentalConfigPopulation)| {
            let mut b: FundamentalConfigPopulation =
                decode_block(&m.fundamental, "fundamental").unwrap();
            f(&mut b);
            let mut m2 = m.clone();
            m2.fundamental = block(
                SCHEMA_RFULL_FUNDAMENTAL,
                RFULL_CONFIG_SCHEMA_MARKET_POPULATION,
                &b,
            )
            .unwrap();
            rfull_config_of(&m2)
        };
        assert!(rewrite(&|_| {}).is_ok());
        assert!(matches!(
            rewrite(&|b| b.market.base = RFULL_CONFIG_SCHEMA_MARKET_GRID),
            Err(RunFileError::InvalidConfig {
                field: "market.base"
            })
        ));
        type Alter<'a> = &'a dyn Fn(&mut FundamentalConfigPopulation);
        let refused: [(Alter, &str); 7] = [
            (
                // Nine makers on a book.
                &|b| {
                    let more: Vec<MakerRecord> = (0..9)
                        .map(|k| MakerRecord {
                            levels: 1,
                            step: 1,
                            size: 1,
                            size_step: 0,
                            half_spread: Decimal::new(20 + k, 4),
                            skew: Decimal::ZERO,
                            limit: 10,
                            requote_move: Decimal::ZERO,
                            refill: SimDuration(0),
                        })
                        .collect();
                    b.makers.spot = more;
                },
                "market.linear_makers",
            ),
            (
                &|b| b.makers.perpetual[0].levels = 0,
                "market.linear_makers",
            ),
            (
                &|b| b.makers.perpetual[5].limit = 2_499,
                "market.linear_makers",
            ),
            (
                &|b| b.makers.future[1].requote_move = b.makers.future[1].half_spread,
                "market.linear_makers",
            ),
            (
                &|b| b.makers.spot[0].refill = SimDuration(1_500_000),
                "market.linear_makers",
            ),
            (
                &|b| b.makers.spot[1].half_spread = b.makers.spot[0].half_spread,
                "market.linear_makers",
            ),
            (
                &|b| b.makers.refill = SimDuration(1),
                "market.linear_refill",
            ),
        ];
        for (alter, field) in refused {
            let got = rewrite(alter);
            assert!(
                matches!(got, Err(RunFileError::InvalidConfig { field: f }) if f == field),
                "{field}: {got:?}"
            );
        }
        // As deep as a ladder goes, in the same block: 128 levels were the
        // most when the version was made, and they read as before.
        for levels in [128, 250] {
            let read = rewrite(&|b| b.makers.perpetual[0].levels = levels).unwrap();
            let makers = read.market.unwrap().linear_makers;
            assert_eq!(makers.perpetual.as_slice()[0].levels, levels);
        }
        assert!(rewrite(&|b| b.makers.perpetual[0].levels = 251).is_err());
        // No roster at version 15: the writer's version is 14.
        assert!(matches!(
            rewrite(&|b| {
                b.makers.refill = SimDuration(0);
                b.makers.spot.clear();
                b.makers.future.clear();
                b.makers.perpetual.clear();
            }),
            Err(RunFileError::ConfigMismatch)
        ));
        // A decimal at another scale is not the writer's normalised bytes.
        assert!(matches!(
            rewrite(&|b| b.makers.perpetual[0].half_spread = Decimal::new(50, 6)),
            Err(RunFileError::ConfigMismatch)
        ));
    }

    /// A roster of makers and a taker profile share version 15: a run with
    /// either or with both writes the block of version 14 followed by the
    /// two records, reads back to its own configuration, and the three
    /// blocks differ. Both records empty is not a block the writer makes.
    #[test]
    fn a_roster_and_a_taker_profile_share_version_15() {
        use crate::rfull::MarketProfile;
        use crate::takers::TakerProfile;
        let grid = RFullConfig::seconds(7, 1)
            .with_market(MarketProfile::LIQUID)
            .with_funding_on_grid()
            .with_roll();
        let plain = rfull_manifest(&grid, fingerprint_input()).unwrap();
        assert_eq!(plain.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_GRID);
        // The profile without its activity (feat/volume-activity), which
        // is recorded at version 16.
        let takers = grid.clone().with_takers(TakerProfile {
            activity: None,
            arbitrage: None,
            ..TakerProfile::live()
        });
        let roster = RFullConfig {
            market: Some(MarketProfile::LAYERED),
            ..grid.clone()
        };
        let both = RFullConfig {
            market: Some(MarketProfile::LAYERED),
            ..takers.clone()
        };
        let mut blocks = Vec::new();
        for cfg in [&takers, &roster, &both] {
            let m = rfull_manifest(cfg, fingerprint_input()).unwrap();
            assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_POPULATION);
            assert!(m.fundamental.bytes.starts_with(&plain.fundamental.bytes));
            assert_ne!(m.agents, plain.agents);
            assert_eq!(&rfull_config_of(&m).unwrap(), cfg);
            blocks.push(m.fundamental.bytes.clone());
        }
        assert_ne!(blocks[0], blocks[1]);
        assert_ne!(blocks[1], blocks[2]);
        assert_ne!(blocks[0], blocks[2]);
        // The makers and the takers of the two are in the agents block.
        // Ascending, so no id twice, and a venue restored from a checkpoint
        // lists the accounts as the run registered them.
        let ids = crate::rfull::agent_ids(&both);
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "{ids:?}");
        assert!(ids.contains(&crate::rfull::LMM_EXTRA_FIRST));
        assert!(ids.contains(&crate::takers::SIGNAL_FIRST));
        // Neither record at version 15: not the writer's block.
        let m = rfull_manifest(&both, fingerprint_input()).unwrap();
        let mut b: FundamentalConfigPopulation =
            decode_block(&m.fundamental, "fundamental").unwrap();
        b.makers = MakersRecord::none();
        b.takers = TakersRecord::none();
        let mut m2 = m.clone();
        m2.fundamental = block(
            SCHEMA_RFULL_FUNDAMENTAL,
            RFULL_CONFIG_SCHEMA_MARKET_POPULATION,
            &b,
        )
        .unwrap();
        assert!(rfull_config_of(&m2).is_err());
    }

    /// A taker profile with its market activity writes version 16: the
    /// block of version 15 of the same profile without it, then the
    /// activity; it reads back to the configuration. A version 16 block
    /// without a taker profile, with an activity out of range or with
    /// another number of hours is refused; one read as version 15 is not
    /// the writer's block.
    #[test]
    fn a_taker_activity_is_recorded_at_version_16() {
        use crate::rfull::MarketProfile;
        use crate::takers::TakerProfile;
        let grid = RFullConfig::seconds(7, 1)
            .with_market(MarketProfile::LAYERED)
            .with_funding_on_grid()
            .with_roll();
        // The profile without the desks' terms (feat/arb-packages), which
        // are recorded at version 17.
        let cfg = grid.clone().with_takers(TakerProfile {
            arbitrage: None,
            ..TakerProfile::live()
        });
        let flat = grid.with_takers(TakerProfile {
            activity: None,
            arbitrage: None,
            ..TakerProfile::live()
        });
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        let f = rfull_manifest(&flat, fingerprint_input()).unwrap();
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY);
        assert_eq!(f.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_POPULATION);
        assert!(m.fundamental.bytes.starts_with(&f.fundamental.bytes));
        assert_eq!(rfull_config_of(&m).unwrap(), cfg);
        assert_eq!(rfull_config_of(&f).unwrap(), flat);
        assert!(rfull_config_of(&m).unwrap().funds_on_epoch_grid());
        let rewrite = |alter: &dyn Fn(&mut FundamentalConfigActivity)| {
            let mut b: FundamentalConfigActivity =
                decode_block(&m.fundamental, "fundamental").unwrap();
            alter(&mut b);
            let mut m2 = m.clone();
            m2.fundamental = block(
                SCHEMA_RFULL_FUNDAMENTAL,
                RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY,
                &b,
            )
            .unwrap();
            rfull_config_of(&m2)
        };
        assert!(rewrite(&|_| {}).is_ok());
        type Alter<'a> = &'a dyn Fn(&mut FundamentalConfigActivity);
        let refused: [Alter; 4] = [
            &|b| b.population.takers = TakersRecord::none(),
            &|b| b.activity.hourly_milli.push(1_000),
            &|b| b.activity.hourly_milli[0] = 1_001,
            &|b| b.activity.norm_milli = 999,
        ];
        for alter in refused {
            assert!(matches!(
                rewrite(alter),
                Err(RunFileError::InvalidConfig {
                    field: "takers.activity"
                })
            ));
        }
        // The same bytes declared as version 15 do not decode to the
        // writer's block.
        let mut m15 = m.clone();
        m15.fundamental.version = RFULL_CONFIG_SCHEMA_MARKET_POPULATION;
        assert!(rfull_config_of(&m15).is_err());
    }

    /// The live profile, with the arbitrage desks' terms
    /// (feat/arb-packages), writes version 17: the block of version 16 of
    /// the same profile without them, then the tier; it reads back to the
    /// configuration and keeps the run's identity. A tier out of range is
    /// refused; the same bytes read as version 16 are not the writer's
    /// block, and a version 16 block read back has no terms.
    #[test]
    fn the_arbitrage_terms_are_recorded_at_version_17() {
        use crate::rfull::MarketProfile;
        use crate::takers::TakerProfile;
        let grid = RFullConfig::seconds(7, 1)
            .with_market(MarketProfile::LAYERED)
            .with_funding_on_grid()
            .with_roll();
        let cfg = grid.clone().with_takers(TakerProfile::live());
        let before = grid.with_takers(TakerProfile {
            arbitrage: None,
            ..TakerProfile::live()
        });
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        let b = rfull_manifest(&before, fingerprint_input()).unwrap();
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE);
        assert_eq!(b.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY);
        assert!(m.fundamental.bytes.starts_with(&b.fundamental.bytes));
        assert!(m.fundamental.bytes.len() > b.fundamental.bytes.len());
        assert_eq!(m.initial_config, b.initial_config);
        assert_eq!(m.agents, b.agents);
        assert_eq!(rfull_config_of(&m).unwrap(), cfg);
        let read = rfull_config_of(&b).unwrap();
        assert_eq!(read, before);
        assert!(read.takers.is_some_and(|t| t.arbitrage.is_none()));
        assert!(rfull_config_of(&m).unwrap().funds_on_epoch_grid());
        let rewrite = |bps: Decimal| {
            let mut f: FundamentalConfigArbitrage =
                decode_block(&m.fundamental, "fundamental").unwrap();
            f.arbitrage.taker_bps = bps;
            let mut m2 = m.clone();
            m2.fundamental = block(
                SCHEMA_RFULL_FUNDAMENTAL,
                RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE,
                &f,
            )
            .unwrap();
            rfull_config_of(&m2)
        };
        assert!(rewrite(Decimal::ZERO).is_ok());
        for bad in [Decimal::NEGATIVE_ONE, Decimal::from(10_001)] {
            assert!(matches!(
                rewrite(bad),
                Err(RunFileError::InvalidConfig {
                    field: "takers.arbitrage"
                })
            ));
        }
        let mut m16 = m.clone();
        m16.fundamental.version = RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY;
        assert!(rfull_config_of(&m16).is_err());
    }

    /// ADR 0034: a run with a market maker of several books writes version
    /// 21: the block of version 20, its value agents possibly none, then the
    /// makers. The same run without them writes what it wrote before. A
    /// block with none, with a book it does not know or with one out of its
    /// bounds is refused, and so are its bytes under another version.
    #[test]
    fn the_makers_of_several_books_are_recorded_at_version_21() {
        use crate::desks::{DeskBooks, DeskHedge, DeskLayout, DeskLinear, DeskOptions};
        let desk = DeskLayout {
            books: DeskBooks {
                spot: true,
                perpetual: false,
                future: true,
                option: true,
            },
            linear: Some(DeskLinear {
                levels: 2,
                step: 3,
                size: Decimal::new(25, 2),
                limit: Decimal::from(20),
                half_spread: Decimal::new(35, 5),
                skew: Decimal::new(5, 4),
                requote_move: Decimal::new(1, 4),
                refill: SimDuration(100_000_000),
            }),
            options: Some(DeskOptions {
                size: Lots(5),
                half_spread: Decimal::new(15, 3),
                skew: Decimal::new(1, 2),
                limit: 100,
                requote_move: Decimal::new(1, 3),
                requote_interval: SimDuration(5_000_000_000),
                own_move: None,
                mark_inside: false,
            }),
            hedge: DeskHedge {
                book: Some(xynthex_agents::desk_mm::HedgeBook::Perpetual),
                band: Decimal::ONE,
                limit: Decimal::from(30),
                gap: SimDuration(2_000_000_000),
            },
        };
        let plain = one_cap(RFullConfig::live_market(7, 1));
        let mut no_value = plain.clone();
        no_value.takers.as_mut().unwrap().value.clear();
        for base in [plain, no_value] {
            let before = rfull_manifest(&base, fingerprint_input()).unwrap();
            assert!(before.fundamental.version <= RFULL_CONFIG_SCHEMA_MARKET_VALUE);
            let cfg = base.clone().with_desks(vec![desk]);
            let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
            assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_DESKS);
            assert_eq!(rfull_config_of(&m).unwrap(), cfg);
            assert!(rfull_config_of(&m).unwrap().funds_on_epoch_grid());
            assert!(rfull_config_of(&before).unwrap().desks.is_empty());
            let rewrite = |alter: &dyn Fn(&mut Vec<DeskRecord>)| {
                let mut f: FundamentalConfigDesks =
                    decode_block(&m.fundamental, "fundamental").unwrap();
                alter(&mut f.desks);
                let mut m2 = m.clone();
                m2.fundamental = block(
                    SCHEMA_RFULL_FUNDAMENTAL,
                    RFULL_CONFIG_SCHEMA_MARKET_DESKS,
                    &f,
                )
                .unwrap();
                rfull_config_of(&m2)
            };
            assert!(rewrite(&|_| {}).is_ok());
            type Alter<'a> = &'a dyn Fn(&mut Vec<DeskRecord>);
            let deep = |levels| {
                rewrite(&|d: &mut Vec<DeskRecord>| {
                    let l = d[0].linear.as_mut().unwrap();
                    l.levels = levels;
                    l.limit = Decimal::from(100);
                })
            };
            for levels in [20, 250] {
                let read = deep(levels).unwrap().desks[0];
                assert_eq!(read.linear.unwrap().levels, levels);
            }
            assert!(deep(251).is_err());
            let refused: [Alter; 8] = [
                &|d| d.clear(),
                &|d| d[0].books |= 16,
                &|d| d[0].books = 0,
                &|d| d[0].hedge = 4,
                &|d| d[0].linear = None,
                &|d| d[0].gap = SimDuration(0),
                &|d| d[0].band = Decimal::from(31),
                &|d| d[0].options.as_mut().unwrap().limit = 1_001,
            ];
            for (n, alter) in refused.into_iter().enumerate() {
                let got = rewrite(alter);
                assert!(
                    matches!(got, Err(RunFileError::InvalidConfig { field: "desks" })),
                    "{n}: {got:?}"
                );
            }
            let mut m20 = m.clone();
            m20.fundamental.version = RFULL_CONFIG_SCHEMA_MARKET_VALUE;
            assert!(rfull_config_of(&m20).is_err());
            let mut m21 = before.clone();
            m21.fundamental.version = RFULL_CONFIG_SCHEMA_MARKET_DESKS;
            assert!(rfull_config_of(&m21).is_err());
        }
    }

    /// ADR 0034: version 22 is version 21 with the own move of each maker,
    /// written when one has it. A block with none set, with one for a maker
    /// without options, or with more or fewer than the makers is refused.
    #[test]
    fn the_own_move_of_a_desk_is_recorded_at_version_22() {
        use crate::desks::{DeskLayout, OWN_MOVE};
        let mut now = DeskLayout::LIVE_OPTIONS;
        now.options.as_mut().unwrap().mark_inside = false;
        let mut before = now;
        let options = before.options.as_mut().unwrap();
        (options.own_move, options.half_spread) = (None, Decimal::new(5, 3));
        let base = one_cap(RFullConfig::live_market(7, 1));
        let version = |desks: &[DeskLayout]| {
            let cfg = base.clone().with_desks(desks.to_vec());
            let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
            assert_eq!(rfull_config_of(&m).unwrap(), cfg);
            m.fundamental.version
        };
        assert_eq!(version(&[before]), RFULL_CONFIG_SCHEMA_MARKET_DESKS);
        for desks in [[now, before], [before, now]] {
            assert_eq!(version(&desks), RFULL_CONFIG_SCHEMA_MARKET_DESKS_OWN_MOVE);
        }
        let cfg = base.with_desks(vec![now]);
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        let rewrite = |own_moves: Vec<Option<Decimal>>, options: bool| {
            let mut f: FundamentalConfigDesksOwnMove =
                decode_block(&m.fundamental, "fundamental").unwrap();
            f.own_moves = own_moves;
            if !options {
                f.desks.desks[0].options = None;
            }
            let mut m2 = m.clone();
            m2.fundamental = block(
                SCHEMA_RFULL_FUNDAMENTAL,
                RFULL_CONFIG_SCHEMA_MARKET_DESKS_OWN_MOVE,
                &f,
            )
            .unwrap();
            rfull_config_of(&m2)
        };
        assert_eq!(rewrite(vec![Some(OWN_MOVE)], true).unwrap(), cfg);
        for (own_moves, options) in [
            (vec![], true),
            (vec![None], true),
            (vec![Some(OWN_MOVE); 2], true),
            (vec![Some(Decimal::TWO)], true),
            (vec![Some(OWN_MOVE)], false),
        ] {
            let got = rewrite(own_moves.clone(), options);
            assert!(
                matches!(got, Err(RunFileError::InvalidConfig { field: "desks" })),
                "{own_moves:?} {options}: {got:?}"
            );
        }
        let mut m21 = m.clone();
        m21.fundamental.version = RFULL_CONFIG_SCHEMA_MARKET_DESKS;
        assert!(rfull_config_of(&m21).is_err());
    }

    /// ADR 0035: version 25 is the block of the same run with every weight of
    /// the fair price and the lots past the limits at zero, then both; the
    /// reserve accounts of version 23 go around it. Lots alone need it too. One
    /// with none above zero, with more or
    /// fewer than the makers, or out of its domain is refused, and so is a
    /// block inside that is no market's.
    #[test]
    fn the_weights_of_the_fair_price_are_recorded_at_version_25() {
        // Without the bound on a shortfall, whose version 26 goes between.
        let mut cfg = RFullConfig::hosted_market(7, 1);
        cfg.liquidation.as_mut().unwrap().bankrupt_wait = None;
        let weightless = |mut cfg: RFullConfig| {
            let m = cfg.market.as_mut().unwrap();
            let set = |s: &crate::rfull::MakerSet| {
                let mut makers = s.as_slice().to_vec();
                for l in &mut makers {
                    l.fair_weight = Decimal::ZERO;
                    l.past_limit = 0;
                }
                crate::rfull::MakerSet::of(&makers)
            };
            let r = &mut m.linear_makers;
            (r.spot, r.future, r.perpetual) = (set(&r.spot), set(&r.future), set(&r.perpetual));
            for o in cfg.desks.iter_mut().flat_map(|d| &mut d.options) {
                o.mark_inside = false;
            }
            cfg.futures_basis = None;
            cfg
        };
        let plain = weightless(cfg.clone());
        let p = rfull_manifest(&plain, fingerprint_input()).unwrap();
        // The slippage cap of options is inside (version 24), read alone.
        assert_eq!(p.fundamental.version, RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE);
        let inner: FundamentalConfigOptionSlippage =
            decode_block(&p.fundamental, "fundamental").unwrap();
        assert_eq!(inner.version, RFULL_CONFIG_SCHEMA_MARKET_DESKS_OWN_MOVE);
        // Its far makers rest more than their limits, which only the lots past
        // them allow: alone it runs with higher limits.
        assert!(rfull_config_of(&p).is_err());
        let mut whole = plain.clone();
        let r = &mut whole.market.as_mut().unwrap().linear_makers;
        for set in [&mut r.spot, &mut r.future, &mut r.perpetual] {
            let mut makers = set.as_slice().to_vec();
            for l in &mut makers {
                l.limit = l.limit.max(l.side_lots().unwrap());
            }
            *set = crate::rfull::MakerSet::of(&makers);
        }
        let w = rfull_manifest(&whole, fingerprint_input()).unwrap();
        assert_eq!(w.fundamental.version, RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE);
        assert_eq!(rfull_config_of(&w).unwrap(), whole);
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_FAIR);
        // The other way round, the cap around the weights, is refused.
        let mut turned = m.clone();
        turned.fundamental = block(
            SCHEMA_RFULL_FUNDAMENTAL,
            RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE,
            &FundamentalConfigOptionSlippage {
                version: m.fundamental.version,
                block: m.fundamental.bytes.clone(),
                option_max_slippage: inner.option_max_slippage,
            },
        )
        .unwrap();
        assert!(matches!(
            rfull_config_of(&turned),
            Err(RunFileError::InvalidConfig {
                field: "liq.option_max_slippage"
            })
        ));
        assert_eq!(rfull_config_of(&m).unwrap(), cfg);
        assert_eq!(
            (&m.initial_config, &m.agents),
            (&p.initial_config, &p.agents)
        );
        let f: FundamentalConfigFair = decode_block(&m.fundamental, "fundamental").unwrap();
        assert_eq!(
            (f.version, &f.block),
            (p.fundamental.version, &p.fundamental.bytes)
        );
        // With the reserve accounts around it.
        let reserved = RFullConfig {
            reserves: Reserves::LIVE,
            ..cfg.clone()
        };
        let r = rfull_manifest(&reserved, fingerprint_input()).unwrap();
        assert_eq!(r.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_RESERVES);
        assert_eq!(rfull_config_of(&r).unwrap(), reserved);
        // Lots past a limit and nothing else.
        let mut lots = whole.clone();
        let m3 = lots.market.as_mut().unwrap();
        let mut spot = m3.linear_makers.spot.as_slice().to_vec();
        spot[2].past_limit = 7;
        m3.linear_makers.spot = crate::rfull::MakerSet::of(&spot);
        let l = rfull_manifest(&lots, fingerprint_input()).unwrap();
        assert_eq!(l.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_FAIR);
        assert_eq!(rfull_config_of(&l).unwrap(), lots);
        // A run with the weights and one cap for all has no version 24.
        let mut one = cfg.clone();
        one.liquidation.as_mut().unwrap().option_max_slippage = None;
        let o = rfull_manifest(&one, fingerprint_input()).unwrap();
        assert_eq!(o.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_FAIR);
        assert_eq!(rfull_config_of(&o).unwrap(), one);

        let rewrite = |alter: &dyn Fn(&mut FundamentalConfigFair)| {
            let mut f: FundamentalConfigFair = decode_block(&m.fundamental, "fundamental").unwrap();
            alter(&mut f);
            let mut m2 = m.clone();
            m2.fundamental = block(
                SCHEMA_RFULL_FUNDAMENTAL,
                RFULL_CONFIG_SCHEMA_MARKET_FAIR,
                &f,
            )
            .unwrap();
            rfull_config_of(&m2)
        };
        assert_eq!(rewrite(&|_| {}).unwrap(), cfg);
        type Alter<'a> = &'a dyn Fn(&mut FundamentalConfigFair);
        let refused: [Alter; 6] = [
            &|f| {
                let (spot, future, perpetual) = &mut f.weights;
                for w in [spot, future, perpetual].into_iter().flatten() {
                    *w = (Decimal::ZERO, 0);
                }
                f.marks_inside.fill(false);
                f.futures_basis = None;
            },
            &|f| f.weights.0.truncate(2),
            &|f| f.weights.2.push((Decimal::ONE, 0)),
            &|f| f.weights.1[0].0 = Decimal::TWO,
            &|f| f.weights.1[0].0 = Decimal::NEGATIVE_ONE,
            &|f| f.version = RFULL_CONFIG_SCHEMA_MARKET_FAIR,
        ];
        for (n, alter) in refused.into_iter().enumerate() {
            let got = rewrite(alter);
            assert!(
                matches!(
                    got,
                    Err(RunFileError::InvalidConfig {
                        field: "market.linear_makers"
                    })
                ),
                "{n}: {got:?}"
            );
        }
        // The makers of several books that keep their marks inside: one each,
        // and only with an own move. Alone they are enough for the version.
        for marks in [vec![], vec![true; 2]] {
            let got = rewrite(&|f| f.marks_inside.clone_from(&marks));
            assert!(
                matches!(got, Err(RunFileError::InvalidConfig { field: "desks" })),
                "{marks:?}: {got:?}"
            );
        }
        let mut inside = whole.clone();
        inside.desks.clone_from(&cfg.desks);
        let i = rfull_manifest(&inside, fingerprint_input()).unwrap();
        assert_eq!(i.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_FAIR);
        assert_eq!(rfull_config_of(&i).unwrap(), inside);
        // So is the basis rule of the futures, within its bounds.
        let average = RFullConfig {
            futures_basis: cfg.futures_basis,
            ..whole
        };
        let a = rfull_manifest(&average, fingerprint_input()).unwrap();
        assert_eq!(a.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_FAIR);
        assert_eq!(rfull_config_of(&a).unwrap(), average);
        let (second, bp) = (1_000_000_000_u64, Decimal::new(1, 4));
        for rule in [
            (0, bp, bp),
            (1, bp, bp),
            (3_601 * second, bp, bp),
            (second, Decimal::new(501, 4), bp),
            (second, bp, Decimal::ZERO),
            (second, bp, Decimal::new(2, 4)),
        ] {
            let got = rewrite(&|f| f.futures_basis = Some(rule));
            assert!(
                matches!(
                    got,
                    Err(RunFileError::InvalidConfig {
                        field: "futures_basis"
                    })
                ),
                "{rule:?}: {got:?}"
            );
        }
        let mut still = plain;
        still.desks[0].options.as_mut().unwrap().own_move = None;
        let s = rfull_manifest(&still, fingerprint_input()).unwrap();
        let mut f: FundamentalConfigFair = decode_block(&i.fundamental, "fundamental").unwrap();
        (f.version, f.block) = (s.fundamental.version, s.fundamental.bytes.clone());
        let mut m2 = i.clone();
        m2.fundamental = block(
            SCHEMA_RFULL_FUNDAMENTAL,
            RFULL_CONFIG_SCHEMA_MARKET_FAIR,
            &f,
        )
        .unwrap();
        assert!(matches!(
            rfull_config_of(&m2),
            Err(RunFileError::InvalidConfig { field: "desks" })
        ));
        let mut m22 = m.clone();
        m22.fundamental.version = RFULL_CONFIG_SCHEMA_MARKET_DESKS_OWN_MOVE;
        assert!(rfull_config_of(&m22).is_err());
    }

    /// feat/liquidation-impact: the live preset, with liquidation on and
    /// the transient order flow impact, writes version 18: the block of
    /// version 17 of the same run with its `linear-impact` record, then the
    /// half life. Liquidation and the fund ride in the risk record of the
    /// initial config block, which every R-FULL version from 2 carries, so
    /// a run with liquidation and no impact stays at version 17. Each reads
    /// back to its configuration. A zero half life, a half life with an
    /// exogenous index, and the version 18 bytes read as 17 are refused.
    #[test]
    fn a_transient_impact_is_recorded_at_version_18() {
        use crate::rfull::MarketProfile;
        use crate::takers::TakerProfile;
        let plain = RFullConfig::seconds(7, 1)
            .with_market(MarketProfile::LAYERED)
            .with_funding_on_grid()
            .with_roll()
            .with_takers(TakerProfile::live());
        let liq = one_cap(plain.clone().with_live_liquidation());
        let cfg = RFullConfig {
            impact_level_cap: None,
            ..liq.clone().with_live_impact()
        };
        let p = rfull_manifest(&plain, fingerprint_input()).unwrap();
        let l = rfull_manifest(&liq, fingerprint_input()).unwrap();
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(p.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE);
        assert_eq!(l.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE);
        assert_eq!(l.fundamental, p.fundamental);
        assert_ne!(l.initial_config, p.initial_config);
        assert_eq!(l.initial_config.version, p.initial_config.version);
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_IMPACT);
        assert_eq!(m.initial_config, l.initial_config);
        assert_eq!(m.agents, l.agents);
        for (manifest, c) in [(&p, &plain), (&l, &liq), (&m, &cfg)] {
            assert_eq!(&rfull_config_of(manifest).unwrap(), c);
        }
        // Version 17 with the impact's record and no half life is the run
        // with a permanent impact, as every feedback run recorded before.
        let permanent = RFullConfig {
            impact_half_life: None,
            ..cfg.clone()
        };
        let k = rfull_manifest(&permanent, fingerprint_input()).unwrap();
        assert_eq!(k.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE);
        assert!(m.fundamental.bytes.starts_with(&k.fundamental.bytes));
        assert_eq!(rfull_config_of(&k).unwrap(), permanent);
        let rewrite = |alter: &dyn Fn(&mut FundamentalConfigImpact)| {
            let mut f: FundamentalConfigImpact =
                decode_block(&m.fundamental, "fundamental").unwrap();
            alter(&mut f);
            let mut m2 = m.clone();
            m2.fundamental = block(
                SCHEMA_RFULL_FUNDAMENTAL,
                RFULL_CONFIG_SCHEMA_MARKET_IMPACT,
                &f,
            )
            .unwrap();
            rfull_config_of(&m2)
        };
        assert!(rewrite(&|f| f.half_life = 60).is_ok());
        assert!(matches!(
            rewrite(&|f| f.half_life = 0),
            Err(RunFileError::InvalidConfig {
                field: "feedback.half_life"
            })
        ));
        assert!(matches!(
            rewrite(&|f| {
                f.arbitrage.activity.population.market.feedback = None;
                f.arbitrage.activity.population.market.v1.mode = MODE_EXOGENOUS;
            }),
            Err(RunFileError::InvalidConfig {
                field: "feedback.half_life"
            })
        ));
        let mut m17 = m.clone();
        m17.fundamental.version = RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE;
        assert!(rfull_config_of(&m17).is_err());
        // The config refuses a half life without the term or the desks.
        let mut bad = cfg.clone();
        bad.feedback = Feedback::Exogenous;
        assert_eq!(bad.validate(), Err("feedback.half_life"));
        let mut bad = cfg;
        if let Some(t) = bad.takers.as_mut() {
            t.arbitrage = None;
        }
        assert_eq!(bad.validate(), Err("feedback.half_life"));
    }

    /// QA N37: the live preset bounds the impact's level and writes version
    /// 19: the version 18 block of the same run, then the bound. Each reads
    /// back to its configuration, so a run recorded before replays without
    /// a bound; a bound out of its domain or without a half life is refused.
    #[test]
    fn the_live_market_is_recorded_at_version_19() {
        use crate::rfull::{LIVE_IMPACT_LEVEL_CAP, LIVE_LIQUIDATION, MarketProfile};
        use crate::takers::TakerProfile;
        let cfg = one_cap(
            RFullConfig::seconds(7, 1)
                .with_market(MarketProfile::LAYERED)
                .with_funding_on_grid()
                .with_roll()
                .with_takers(TakerProfile::live())
                .with_live_liquidation()
                .with_live_impact(),
        );
        assert_eq!(cfg.impact_level_cap, Some(LIVE_IMPACT_LEVEL_CAP));
        let unbounded = RFullConfig {
            impact_level_cap: None,
            ..cfg.clone()
        };
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        let m18 = rfull_manifest(&unbounded, fingerprint_input()).unwrap();
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP);
        assert_eq!(m18.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_IMPACT);
        assert!(m.fundamental.bytes.starts_with(&m18.fundamental.bytes));
        assert_eq!(m.initial_config, m18.initial_config);
        assert_eq!(rfull_config_of(&m).unwrap(), cfg);
        assert_eq!(rfull_config_of(&m18).unwrap(), unbounded);
        // The buffered target rides in the risk record; the target of a run
        // recorded before reads back as it was (QA N34).
        let old = RFullConfig {
            liquidation: Some(LiquidationParams {
                target: Target::Maintenance,
                option_max_slippage: None,
                bankrupt_wait: None,
                ..LIVE_LIQUIDATION
            }),
            ..cfg.clone()
        };
        let o = rfull_manifest(&old, fingerprint_input()).unwrap();
        assert_eq!(o.initial_config.version, m.initial_config.version);
        assert_ne!(o.initial_config, m.initial_config);
        assert_eq!(rfull_config_of(&o).unwrap(), old);
        // So does the slippage cap: a run recorded before QA P70 reads back
        // with its 5 %, whatever the live value is now.
        let old = RFullConfig {
            liquidation: Some(LiquidationParams {
                max_slippage: Decimal::new(5, 2),
                option_max_slippage: None,
                bankrupt_wait: None,
                ..LIVE_LIQUIDATION
            }),
            ..cfg.clone()
        };
        let o = rfull_manifest(&old, fingerprint_input()).unwrap();
        assert_eq!(o.initial_config.version, m.initial_config.version);
        assert_ne!(o.initial_config, m.initial_config);
        assert_eq!(rfull_config_of(&o).unwrap(), old);
        for cap in [Decimal::ZERO, Decimal::from(3)] {
            let bad = RFullConfig {
                impact_level_cap: Some(cap),
                ..cfg.clone()
            };
            assert_eq!(bad.validate(), Err("feedback.level_cap"));
        }
        let bad = RFullConfig {
            impact_half_life: None,
            ..cfg
        };
        assert_eq!(bad.validate(), Err("feedback.level_cap"));
    }

    /// QA P70: the slippage cap of options is recorded at version 24, around
    /// the block of the same run without it, and inside the reserve accounts'
    /// version 23. A run without it keeps its blocks, so one recorded before
    /// reads back with one cap for all. A cap out of its domain, one without
    /// a liquidation, and a wrapper inside another are refused.
    #[test]
    fn the_slippage_cap_of_options_is_recorded_at_version_24() {
        // As 1.2.121 recorded it, with no bound on a shortfall.
        const LIVE_LIQUIDATION: LiquidationParams = LiquidationParams {
            bankrupt_wait: None,
            ..crate::rfull::LIVE_LIQUIDATION
        };
        let capped = |cap: Option<Decimal>, cfg: &RFullConfig| RFullConfig {
            liquidation: Some(LiquidationParams {
                option_max_slippage: cap,
                ..LIVE_LIQUIDATION
            }),
            ..cfg.clone()
        };
        // Without what version 25 records, which goes around this one.
        let presets = [
            RFullConfig::live_market(7, 1),
            RFullConfig::continuous(7, Some(1)).with_live_liquidation(),
            RFullConfig::b4(7).with_live_liquidation(),
        ]
        .map(|cfg| capped(LIVE_LIQUIDATION.option_max_slippage, &cfg));
        for cfg in &presets {
            assert_eq!(cfg.liquidation, Some(LIVE_LIQUIDATION));
            let plain = capped(None, cfg);
            let p = rfull_manifest(&plain, fingerprint_input()).unwrap();
            assert!(p.fundamental.version < RFULL_CONFIG_SCHEMA_MARKET_RESERVES);
            assert_eq!(rfull_config_of(&p).unwrap(), plain);
            let m = rfull_manifest(cfg, fingerprint_input()).unwrap();
            assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE);
            assert_eq!(rfull_config_of(&m).unwrap(), *cfg);
            assert_eq!(
                (&m.initial_config, &m.agents),
                (&p.initial_config, &p.agents)
            );
            assert_ne!(m.run.run_id, p.run.run_id);
            let f: FundamentalConfigOptionSlippage =
                decode_block(&m.fundamental, "fundamental").unwrap();
            assert_eq!(
                (f.version, &f.block),
                (p.fundamental.version, &p.fundamental.bytes)
            );
        }
        let cfg = &presets[0];
        let reserved = RFullConfig {
            reserves: Reserves::LIVE,
            ..cfg.clone()
        };
        let r = rfull_manifest(&reserved, fingerprint_input()).unwrap();
        assert_eq!(r.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_RESERVES);
        assert_eq!(rfull_config_of(&r).unwrap(), reserved);

        let m = rfull_manifest(cfg, fingerprint_input()).unwrap();
        let rewrite = |from: &Manifest, alter: &dyn Fn(&mut FundamentalConfigOptionSlippage)| {
            let mut f: FundamentalConfigOptionSlippage =
                decode_block(&m.fundamental, "fundamental").unwrap();
            alter(&mut f);
            let mut m2 = from.clone();
            m2.fundamental = block(
                SCHEMA_RFULL_FUNDAMENTAL,
                RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE,
                &f,
            )
            .unwrap();
            rfull_config_of(&m2)
        };
        let refused = |r: Result<RFullConfig, RunFileError>| {
            matches!(
                r,
                Err(RunFileError::InvalidConfig {
                    field: "liq.option_max_slippage"
                })
            )
        };
        assert_eq!(rewrite(&m, &|_| {}).unwrap(), *cfg);
        for cap in [Decimal::ONE, Decimal::new(-1, 2)] {
            assert!(
                refused(rewrite(&m, &|f| f.option_max_slippage = cap)),
                "{cap}"
            );
        }
        for version in [
            RFULL_CONFIG_SCHEMA_MARKET_RESERVES,
            RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE,
            RFULL_CONFIG_SCHEMA_MARKET_FAIR,
        ] {
            assert!(refused(rewrite(&m, &|f| f.version = version)), "{version}");
        }
        let idle = RFullConfig {
            liquidation: None,
            ..cfg.clone()
        };
        let idle = rfull_manifest(&idle, fingerprint_input()).unwrap();
        assert!(refused(rewrite(&idle, &|_| {})));

        // No R-M2 version records it.
        let mut rm2 = Rm2Config::short(7);
        rm2.liquidation = Some(LIVE_LIQUIDATION);
        assert!(manifest(&rm2, fingerprint_input()).is_err());
        rm2.liquidation = capped(None, cfg).liquidation;
        assert!(manifest(&rm2, fingerprint_input()).is_ok());
    }

    /// QA P71: the bound on a shortfall is recorded at version 26, around the
    /// block of the same run without it (version 24 in the live market) and
    /// inside the reserve accounts' version 23. A run without it keeps its
    /// blocks. A bound of zero, one without a liquidation, and a wrapper
    /// inside another are refused, and no R-M2 version records it.
    #[test]
    fn the_bound_on_a_shortfall_is_recorded_at_version_26() {
        use crate::rfull::LIVE_LIQUIDATION;
        // Without what version 25 records, which goes around this one.
        let cfg = RFullConfig::live_market(7, 1);
        assert_eq!(cfg.liquidation, Some(LIVE_LIQUIDATION));
        let hosted = RFullConfig::hosted_market(7, 1);
        let h = rfull_manifest(&hosted, fingerprint_input()).unwrap();
        assert_eq!(h.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_FAIR);
        let around: FundamentalConfigFair = decode_block(&h.fundamental, "fundamental").unwrap();
        assert_eq!(around.version, RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT);
        assert_eq!(rfull_config_of(&h).unwrap(), hosted);
        assert_eq!(
            LIVE_LIQUIDATION.bankrupt_wait,
            Some(SimDuration(30_000_000_000))
        );
        let unbounded = |option_max_slippage| RFullConfig {
            liquidation: Some(LiquidationParams {
                option_max_slippage,
                bankrupt_wait: None,
                ..LIVE_LIQUIDATION
            }),
            ..cfg.clone()
        };
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT);
        assert_eq!(rfull_config_of(&m).unwrap(), cfg);
        let plain = unbounded(LIVE_LIQUIDATION.option_max_slippage);
        let p = rfull_manifest(&plain, fingerprint_input()).unwrap();
        assert_eq!(p.fundamental.version, RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE);
        assert_eq!(rfull_config_of(&p).unwrap(), plain);
        assert_eq!(
            (&m.initial_config, &m.agents),
            (&p.initial_config, &p.agents)
        );
        assert_ne!(m.run.run_id, p.run.run_id);
        let f: FundamentalConfigBankruptWait = decode_block(&m.fundamental, "fundamental").unwrap();
        assert_eq!(
            (f.version, &f.block),
            (p.fundamental.version, &p.fundamental.bytes)
        );
        // Without the options' cap it goes around the market's own block.
        let mut alone = cfg.clone();
        alone.liquidation.as_mut().unwrap().option_max_slippage = None;
        let a = rfull_manifest(&alone, fingerprint_input()).unwrap();
        assert_eq!(a.fundamental.version, RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT);
        assert_eq!(rfull_config_of(&a).unwrap(), alone);
        let reserved = RFullConfig {
            reserves: Reserves::LIVE,
            ..cfg.clone()
        };
        let r = rfull_manifest(&reserved, fingerprint_input()).unwrap();
        assert_eq!(r.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_RESERVES);
        assert_eq!(rfull_config_of(&r).unwrap(), reserved);

        let rewrite = |from: &Manifest, alter: &dyn Fn(&mut FundamentalConfigBankruptWait)| {
            let mut f: FundamentalConfigBankruptWait =
                decode_block(&m.fundamental, "fundamental").unwrap();
            alter(&mut f);
            let mut m2 = from.clone();
            m2.fundamental = block(
                SCHEMA_RFULL_FUNDAMENTAL,
                RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT,
                &f,
            )
            .unwrap();
            rfull_config_of(&m2)
        };
        let refused = |r: Result<RFullConfig, RunFileError>| {
            matches!(
                r,
                Err(RunFileError::InvalidConfig {
                    field: "liq.bankrupt_wait"
                })
            )
        };
        assert_eq!(rewrite(&m, &|_| {}).unwrap(), cfg);
        assert!(refused(rewrite(&m, &|f| f.bankrupt_wait = SimDuration(0))));
        for version in [
            RFULL_CONFIG_SCHEMA_MARKET_RESERVES,
            RFULL_CONFIG_SCHEMA_MARKET_FAIR,
            RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT,
        ] {
            assert!(refused(rewrite(&m, &|f| f.version = version)), "{version}");
        }
        let idle = RFullConfig {
            liquidation: None,
            ..cfg.clone()
        };
        let idle = rfull_manifest(&idle, fingerprint_input()).unwrap();
        let inner = idle.fundamental.clone();
        assert!(refused(rewrite(&idle, &|f| {
            f.version = inner.version;
            f.block.clone_from(&inner.bytes);
        })));

        let mut rm2 = Rm2Config::short(7);
        rm2.liquidation = alone.liquidation;
        assert!(manifest(&rm2, fingerprint_input()).is_err());
        rm2.liquidation = unbounded(None).liquidation;
        assert!(manifest(&rm2, fingerprint_input()).is_ok());
    }

    /// ADR 0029: the live preset with its value agents writes version 20:
    /// the version 19 block of the same run without them, then the agents.
    /// It reads back to its configuration; agents without the impact's
    /// bound, an empty list at version 20 and one out of its domain are
    /// refused.
    #[test]
    fn the_value_agents_are_recorded_at_version_20() {
        use crate::rfull::MarketProfile;
        use crate::takers::TakerProfile;
        let without = one_cap(
            RFullConfig::seconds(7, 1)
                .with_market(MarketProfile::LAYERED)
                .with_funding_on_grid()
                .with_roll()
                .with_takers(TakerProfile::live())
                .with_live_liquidation()
                .with_live_impact(),
        );
        let cfg = without.clone().with_value_agents();
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        let m19 = rfull_manifest(&without, fingerprint_input()).unwrap();
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_VALUE);
        assert_eq!(
            m19.fundamental.version,
            RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP
        );
        assert!(m.fundamental.bytes.starts_with(&m19.fundamental.bytes));
        assert_eq!(rfull_config_of(&m).unwrap(), cfg);
        assert_eq!(rfull_config_of(&m19).unwrap(), without);
        assert!(crate::rfull::agent_ids(&cfg).contains(&crate::takers::VALUE_FIRST));
        let rewrite = |alter: &dyn Fn(&mut FundamentalConfigValue)| {
            let mut f: FundamentalConfigValue =
                decode_block(&m.fundamental, "fundamental").unwrap();
            alter(&mut f);
            let mut m2 = m.clone();
            m2.fundamental = block(
                SCHEMA_RFULL_FUNDAMENTAL,
                RFULL_CONFIG_SCHEMA_MARKET_VALUE,
                &f,
            )
            .unwrap();
            rfull_config_of(&m2)
        };
        assert!(rewrite(&|_| {}).is_ok());
        assert!(rewrite(&|f| f.value.clear()).is_err());
        assert!(matches!(
            rewrite(&|f| f.value[0].weight = 0),
            Err(RunFileError::InvalidConfig {
                field: "takers.value"
            })
        ));
        let bad = RFullConfig {
            impact_level_cap: None,
            ..cfg
        };
        assert_eq!(bad.validate(), Err("takers.value"));
    }

    /// QA item 58: a profile that funds on the epoch grid writes the same
    /// fundamental block at version 14, and each version reads back to its
    /// own config: 14 funds on the grid, 12 (every run recorded before)
    /// `H` after its start, so both replay as they ran. Without a profile,
    /// or in a continuous run, the flag is refused rather than dropped.
    #[test]
    fn a_market_profile_funding_on_the_grid_round_trips_at_version_14() {
        use crate::rfull::MarketProfile;
        const H: u64 = 8 * 3_600 * 1_000_000_000;
        let plain = RFullConfig::seconds(7, 1).with_market(MarketProfile::LIQUID);
        let before = rfull_manifest(&plain, fingerprint_input()).unwrap();
        assert_eq!(before.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET);
        let grid = plain.clone().with_funding_on_grid();
        let m = rfull_manifest(&grid, fingerprint_input()).unwrap();
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_GRID);
        assert_eq!(m.fundamental.bytes, before.fundamental.bytes);
        assert_eq!(m.initial_config, before.initial_config);
        assert_eq!(m.agents, before.agents);
        assert_ne!(m.run.run_id, before.run.run_id);
        let read = rfull_config_of(&m).unwrap();
        assert_eq!(read, grid);
        assert!(read.funds_on_epoch_grid());
        let old = rfull_config_of(&before).unwrap();
        assert_eq!(old, plain);
        assert!(!old.funds_on_epoch_grid());
        // From the preset's 09:00 UTC start: 16:00 on the grid, 17:00 from
        // the start.
        let start = grid.start;
        assert_eq!(read.first_funding(start).unwrap().0, start.0 + 7 * H / 8);
        assert_eq!(old.first_funding(start).unwrap().0, start.0 + H);
        // A version 14 block over a foreign base is refused as 12's.
        let mut f: FundamentalConfigMarket = decode_block(&m.fundamental, "fundamental").unwrap();
        f.base = RFULL_CONFIG_SCHEMA_MARKET;
        let mut bad = m.clone();
        bad.fundamental = block(
            SCHEMA_RFULL_FUNDAMENTAL,
            RFULL_CONFIG_SCHEMA_MARKET_GRID,
            &f,
        )
        .unwrap();
        assert!(matches!(
            rfull_config_of(&bad),
            Err(RunFileError::InvalidConfig {
                field: "market.base"
            })
        ));
        // The flag needs a profile, and a continuous run has its own.
        let bare = RFullConfig::seconds(7, 1).with_funding_on_grid();
        assert_eq!(bare.validate(), Err("funding_on_grid"));
        assert!(rfull_manifest(&bare, fingerprint_input()).is_err());
        let continuous = RFullConfig::continuous(7, Some(1)).with_funding_on_grid();
        assert_eq!(continuous.validate(), Err("funding_on_grid"));
        assert!(rfull_manifest(&continuous, fingerprint_input()).is_err());
        assert!(RFullConfig::continuous(7, Some(1)).funds_on_epoch_grid());
    }

    /// The refusals of an R-M2 feedback block over a
    /// lockstep base.
    #[test]
    fn an_r_m2_feedback_block_is_checked() {
        let mut cfg = Rm2Config::short(17);
        cfg.arbitrageur = false;
        cfg.controlled = Some(crate::rm2::ControlledConfig {
            kind: "k".to_owned(),
            crate_name: "c".to_owned(),
            version: "0".to_owned(),
            think: SimDuration(0),
            step: SimDuration(1_000_000_000),
            second: false,
            rate_limit: None,
        });
        cfg.feedback = Feedback::LinearImpact(LinearImpactParams {
            lambda: Decimal::new(1, 5),
            instruments: FeedbackKinds::DEFAULT,
            cap: Decimal::new(1, 2),
        });
        let mut m = manifest(&cfg, fingerprint_input()).unwrap();
        m.lockstep = Some(xynthex_tape::manifest::Lockstep {
            max_commands: 3,
            role: xynthex_tape::manifest::EvalRole::Training,
            training_ref: None,
            agents: SortedVec::new(vec![(2, [1; 32])]).unwrap(),
        });
        assert_eq!(m.agents.version, CONFIG_SCHEMA_LOCKSTEP);
        assert_eq!(m.fundamental.version, CONFIG_SCHEMA_RM2_FEEDBACK);
        assert_eq!(config_of(&m).unwrap(), cfg);
        let rewrite = |f: &dyn Fn(&mut FundamentalConfigFeedback)| {
            let mut b: FundamentalConfigFeedback =
                decode_block(&m.fundamental, "fundamental").unwrap();
            f(&mut b);
            let mut m2 = m.clone();
            m2.fundamental = block(SCHEMA_FUNDAMENTAL, CONFIG_SCHEMA_RM2_FEEDBACK, &b).unwrap();
            config_of(&m2)
        };
        let field = |r: Result<Rm2Config, RunFileError>| match r {
            Err(RunFileError::InvalidConfig { field }) => field,
            other => panic!("{other:?}"),
        };
        assert!(rewrite(&|_| {}).is_ok());
        // A base-7 record in a base-9 lockstep manifest.
        assert_eq!(field(rewrite(&|b| b.feedback.base = 7)), "feedback.base");
        assert_eq!(field(rewrite(&|b| b.feedback.base = 11)), "feedback.base");
        assert_eq!(
            field(rewrite(&|b| b.v1.mode = MODE_EXOGENOUS)),
            "fundamental.mode"
        );
        assert_eq!(
            field(rewrite(&|b| b.feedback.instruments = 0xff)),
            "feedback.instruments"
        );
        // Every block at the feedback version is no base at all.
        let mut all = m.clone();
        all.initial_config.version = CONFIG_SCHEMA_RM2_FEEDBACK;
        all.agents.version = CONFIG_SCHEMA_RM2_FEEDBACK;
        assert!(matches!(
            config_of(&all),
            Err(RunFileError::ConfigSchema { .. })
        ));
    }

    #[test]
    fn an_entry_after_the_last_input_is_a_bad_journal() {
        let recorded = [Recorded {
            seq: 1,
            key: OrderKey {
                t: SimTime(0),
                class: 0,
                sub: 0,
                ins: 1,
            },
            input: VenueInput::Stop,
        }];
        let entry = JournalEntry {
            seq: Seq(2),
            t: SimTime(0),
            cause: Cause::Fee,
            asset: Asset::Quote,
            debit: LedgerAccount::Ccp,
            credit: LedgerAccount::Fees,
            amount: 1,
            refs: Refs::Endowment,
        };
        let mut tape = TapeWriter::new(Vec::new(), None, Vec::new(), false);
        assert_eq!(
            append(&mut tape, &recorded, &[], &[entry]).unwrap_err(),
            RunFileError::BadJournal
        );
    }

    // R-M2 short books no spot trade and no funding flow, so the encoding of
    // every variant is checked here.
    #[test]
    fn every_journal_variant_round_trips() {
        let causes = [
            Cause::Endowment,
            Cause::SpotTrade,
            Cause::Premium,
            Cause::Fee,
            Cause::Rebate,
            Cause::Realise,
            Cause::Funding,
            Cause::Exercise,
            Cause::FuturesSettlement,
            Cause::InsuranceDraw,
            Cause::Adl,
        ];
        let accounts = [
            LedgerAccount::Participant(AccountId(9)),
            LedgerAccount::Ccp,
            LedgerAccount::Fees,
            LedgerAccount::External,
            LedgerAccount::Insurance,
        ];
        let refs = [
            Refs::Fill {
                trade: TradeId(1),
                exec: ExecId {
                    seq: Seq(1),
                    index: 2,
                },
                instrument: InstrumentId(2),
            },
            Refs::FundingInstant(SimTime(3)),
            Refs::Settlement {
                instrument: InstrumentId(4),
                expiry: SimTime(5),
            },
            Refs::Endowment,
            Refs::Adl {
                instrument: InstrumentId(6),
                exec: ExecId {
                    seq: Seq(8),
                    index: 9,
                },
            },
            Refs::Account(AccountId(10)),
        ];
        for (i, cause) in causes.into_iter().enumerate() {
            for debit in accounts {
                for reference in refs {
                    let entry = JournalEntry {
                        seq: Seq(7),
                        t: SimTime(8),
                        cause,
                        asset: if i % 2 == 0 {
                            Asset::Quote
                        } else {
                            Asset::Base
                        },
                        debit,
                        credit: LedgerAccount::Ccp,
                        amount: i128::MAX,
                        refs: reference,
                    };
                    let bytes = to_bytes(&Entry(&entry)).unwrap();
                    assert_eq!(from_bytes::<DecodedEntry>(&bytes).unwrap().0, entry);
                }
            }
        }
    }
}

// ---- Identity, re-simulation and the execution line (XM5-07) ----

/// Checks that the run group's `run_id` is the `RunId` of `manifest`
/// (CORE 7.1; registry.md 2.1), so a run directory names its scenario and
/// seed truthfully.
///
/// # Errors
///
/// [`RunFileError::RunIdMismatch`], or a tape error if the scenario hash
/// cannot be computed.
pub fn check_run_id(manifest: &Manifest) -> Result<(), RunFileError> {
    let expected = identity::run_id_of(manifest)?;
    if manifest.run.run_id == expected {
        Ok(())
    } else {
        Err(RunFileError::RunIdMismatch {
            recorded: manifest.run.run_id.clone(),
            expected,
        })
    }
}

/// The input and output hashes of a re-simulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resimulated {
    /// BLAKE3 of the regenerated `inputs.xt`.
    pub input_hash: [u8; 32],
    /// BLAKE3 of the regenerated output stream.
    pub output_hash: [u8; 32],
}

/// Re-simulates the run `recorded` records (CORE 10.3, `xynthex resim`):
/// the same agents, seed and configuration, run AFAP in memory, and checks
/// that both the input hash and the output hash equal the recorded ones.
///
/// Before running anything it checks, in order: the format and the core
/// fingerprint (no drift is allowed: a re-simulation certifies); the
/// `RunId`; that the run is sealed; that it is not a lockstep run, refused
/// whatever its tier since its actions came from outside
/// (`docs/design/lockstep.md`); then that the agent crates of this build
/// equal the recorded ones and that the tier allows this build
/// (`compat::check_resim`, CORE 11 item 2).
///
/// # Errors
///
/// [`RunFileError::Tape`] with [`TapeError::Incompatible`] naming the
/// field for a refusal, [`RunFileError::RunIdMismatch`],
/// [`RunFileError::Unsealed`], the configuration errors of [`config_of`]
/// and [`rfull_config_of`], [`RunFileError::InputHashMismatch`] and
/// [`RunFileError::OutputHashMismatch`].
pub fn resim(recorded: &Manifest, running: &FingerprintInput) -> Result<Resimulated, RunFileError> {
    resim_streams(recorded, running, false).map(|(r, _)| r)
}

/// As [`resim`], and writes the re-simulated run to `dir`: `manifest_bytes`
/// (the recorded `manifest.xm`) as `manifest.xm`, the regenerated
/// `inputs.xt`, `index.xt` and, when the recorded run persisted them,
/// `outputs.xt`. `dir` is then a run directory [`run_steps`] reads: the
/// registry computes the results of a tapeless entry from it
/// (`docs/design/registry.md` 12.3).
///
/// # Errors
///
/// As [`resim`], and [`RunFileError::Io`].
pub fn resim_into(
    recorded: &Manifest,
    manifest_bytes: &[u8],
    running: &FingerprintInput,
    dir: &Path,
) -> Result<Resimulated, RunFileError> {
    let (r, (inputs, outputs, index)) = resim_streams(recorded, running, true)?;
    let io = |e: std::io::Error| RunFileError::Io(e.to_string());
    std::fs::create_dir_all(dir).map_err(io)?;
    std::fs::write(dir.join(run::MANIFEST), manifest_bytes).map_err(io)?;
    std::fs::write(dir.join(run::INPUTS), inputs).map_err(io)?;
    std::fs::write(dir.join(run::INDEX), index).map_err(io)?;
    if let Some(o) = outputs {
        std::fs::write(dir.join(run::OUTPUTS), o).map_err(io)?;
    }
    Ok(r)
}

type Streams = (Vec<u8>, Option<Vec<u8>>, Vec<u8>);

fn resim_streams(
    recorded: &Manifest,
    running: &FingerprintInput,
    keep: bool,
) -> Result<(Resimulated, Streams), RunFileError> {
    compat::check(recorded, running, false)?;
    check_run_id(recorded)?;
    let results = recorded.results.as_ref().ok_or(RunFileError::Unsealed)?;
    if recorded.lockstep.is_some() {
        return Err(TapeError::Incompatible {
            field: "lockstep".to_owned(),
            recorded: "a lockstep run (reproducible only through the tape)".to_owned(),
            running: "re-simulation".to_owned(),
        }
        .into());
    }
    let outputs = (keep && results.outputs_persisted).then(Vec::new);
    let mut writer = TapeWriter::new(Vec::new(), outputs, Vec::new(), false);
    if is_rfull(recorded) {
        let cfg = rfull_config_of(recorded)?;
        let fresh = rfull_manifest(&cfg, running.clone())?;
        compat::check_resim(recorded, &fresh.build, &fresh.dependencies.agents)?;
        if cfg.baselines.is_some() {
            // An in process baseline run (XM6-17b): its baselines drive the
            // controlled slots again, in this crate.
            let run = crate::baseline_run::run(&cfg).map_err(RunFileError::Io)?;
            crate::rfull::replay_into(&cfg, run.run.tape().recorded(), &mut writer)?;
        } else {
            let live = crate::rfull::run_with_mode(&cfg, &mut Afap, true);
            let inputs = live.recorded.as_ref().ok_or(RunFileError::NotSealedLive)?;
            crate::rfull::replay_into(&cfg, inputs, &mut writer)?;
        }
    } else {
        let cfg = config_of(recorded)?;
        let fresh = manifest(&cfg, running.clone())?;
        compat::check_resim(recorded, &fresh.build, &fresh.dependencies.agents)?;
        let live = crate::rm2::run(&cfg);
        append(
            &mut writer,
            &live.tape.recorded,
            &live.tape.encoded,
            live.venue.exchange().ledger().journal(),
        )?;
    }
    let summary = writer.seal()?;
    if summary.input_hash != results.input_hash {
        return Err(RunFileError::InputHashMismatch);
    }
    if summary.output_hash != results.output_hash {
        return Err(RunFileError::OutputHashMismatch);
    }
    let (inputs, outputs, index) = writer.into_sinks();
    Ok((
        Resimulated {
            input_hash: summary.input_hash,
            output_hash: summary.output_hash,
        },
        (inputs.unwrap_or_default(), outputs, index),
    ))
}

/// Writes `diag/driver.jsonl` in `dir` with the execution line alone: a
/// new `ExecutionId` (CORE 7.1; registry.md 2.1), random and never hashed.
/// Every AFAP run directory this crate writes has one; `serve` and runs
/// with an ingress queue write their own with the driver's lines. The writer never fails
/// its caller (`xynthex_tape::diag`); the id is returned.
pub fn write_execution_line(dir: &Path) -> String {
    let id = crate::serve::execution_id();
    let mut file = DiagFile::create(&dir.join(DIAG), DRIVER, &id);
    file.flush();
    id
}

/// The build group of this build (CORE 10.2): the one an R-M2 manifest
/// written now records, and what `xynthex registry add` compares a run's
/// build with (`docs/design/registry.md` 4.1 step 4).
#[must_use]
pub fn running_build(input: &FingerprintInput) -> Build {
    Build {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        git_commit: env!("XYNTHEX_GIT_COMMIT").to_owned(),
        dirty: matches!(env!("XYNTHEX_GIT_DIRTY"), "true"),
        rustc: env!("XYNTHEX_RUSTC").to_owned(),
        target_triple: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
        profile: input.profile.clone(),
        opt_level: input.opt_level.clone(),
        features: SortedVec::new(Vec::new()).expect("empty"),
        cargo_lock: hash_bytes(include_bytes!(concat!(env!("OUT_DIR"), "/Cargo.lock"))),
    }
}

/// What `xynthex replay` reports.
#[derive(Debug)]
pub struct ReplayReport {
    /// The sealed output hash, equal to the replay's.
    pub output_hash: [u8; 32],
    /// Whether the replay can certify.
    pub conformance: Conformance,
    /// The recorded `run_id` is not a UUID: a run written before `RunId`
    /// (XM5-06), replayed non-conforming, whose free text id is not checked.
    pub legacy_run_id: Option<String>,
}

/// `xynthex replay <run-dir>` (CORE 10.3 steps 1 to 5) for a run directory
/// of any scenario this build reads: the manifest's configuration blocks
/// choose the R-FULL replay (R-FULL, R-M3, R-M4 and the library scenarios
/// built on R-M3) or the R-M2 one. A lockstep run replays like any other
/// (`docs/design/lockstep.md`; CORE 11 item 1). After the replay, the
/// `RunId` is checked ([`check_run_id`]). A free text `run_id` (a run
/// written before `RunId`, XM5-06) is reported, not refused, only by a
/// non-conforming replay, which can never certify. With `allow_core_drift`, a
/// different core fingerprint alone does not refuse the run, and the
/// report is [`Conformance::NonConforming`]: it can never certify.
///
/// # Errors
///
/// As [`replay_run_dir`] and [`replay_rfull_dir`], and
/// [`RunFileError::RunIdMismatch`].
pub fn replay_any(
    dir: &Path,
    running: &FingerprintInput,
    allow_core_drift: bool,
) -> Result<ReplayReport, RunFileError> {
    // The dispatch reads the manifest; the replay verifies it.
    let bytes =
        std::fs::read(dir.join(run::MANIFEST)).map_err(|e| RunFileError::Io(e.to_string()))?;
    let manifest = Manifest::from_file(&bytes).ok().map(|(m, _)| m);
    let (output_hash, conformance) = if manifest.as_ref().is_some_and(is_rfull) {
        let r = replay_rfull_checked(dir, running, allow_core_drift)?;
        (r.output_hash, r.conformance)
    } else {
        let r = replay_checked(dir, None, running, &mut Afap, allow_core_drift)?;
        (r.output_hash, r.conformance)
    };
    // The replay accepted the manifest, so it decodes.
    let mut legacy_run_id = None;
    if let Some(m) = &manifest {
        let free_text = uuid::Uuid::try_parse(&m.run.run_id).is_err();
        if free_text && matches!(conformance, Conformance::NonConforming { .. }) {
            // A diagnostic replay of a run written before `RunId`.
            legacy_run_id = Some(m.run.run_id.clone());
        } else {
            check_run_id(m)?;
        }
    }
    Ok(ReplayReport {
        output_hash,
        conformance,
        legacy_run_id,
    })
}

/// The in process scenario hash of a baseline or tuning run (XM6-17c2;
/// DES-REG 12.5 item 4): the scenario hash of its R-FULL configuration
/// without the baseline block, so that every member and point of a row's
/// scenario binds to the one hash of its name. Any other manifest's
/// scenario hash is returned as is.
///
/// # Errors
///
/// A configuration that does not read, and tape errors.
pub fn baseline_scenario_hash(manifest: &Manifest) -> Result<[u8; 32], RunFileError> {
    if is_rfull(manifest) {
        let mut cfg = rfull_config_of(manifest)?;
        if cfg.baselines.take().is_some() {
            let m = rfull_manifest(&cfg, fingerprint_input())?;
            return Ok(identity::scenario_hash(&m)?);
        }
    }
    Ok(identity::scenario_hash(manifest)?)
}

/// The in process scenario hash of the baseline runs of `scenario` on
/// `slots` ([`baseline_scenario_hash`] of any of them).
///
/// # Errors
///
/// A configuration that does not validate, and tape errors.
pub fn baseline_scenario_hash_of(
    scenario: &RFullConfig,
    slots: crate::rfull::RFullControlled,
) -> Result<[u8; 32], RunFileError> {
    let cfg = RFullConfig {
        controlled: Some(slots),
        baselines: None,
        ..scenario.clone()
    };
    let m = rfull_manifest(&cfg, fingerprint_input())?;
    Ok(identity::scenario_hash(&m)?)
}

/// XM7-05: the build values of the origin `build.rs` chose. From an
/// unpacked `.crate` every core tree is `crate-<version>` and the commit
/// and dirty flag are those of `.cargo_vcs_info.json`; in the git
/// workspace no tree is a declared marker (`tests/run_files.rs` checks the
/// git values themselves).
#[cfg(test)]
mod build_origin {
    use super::{fingerprint_input, running_build};

    /// `(sha1, dirty)` of the package's `.cargo_vcs_info.json`, if any.
    fn vcs_info() -> Option<(String, bool)> {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/.cargo_vcs_info.json");
        let text = std::fs::read_to_string(path).ok()?;
        let info: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        let sha = info["git"]["sha1"].as_str().expect("git.sha1").to_owned();
        let dirty = info["git"]["dirty"].as_bool().unwrap_or(false);
        Some((sha, dirty))
    }

    #[test]
    fn the_build_values_follow_the_origin() {
        let input = fingerprint_input();
        let build = running_build(&input);
        let trees = input.source_trees.as_slice();
        assert_eq!(trees.len(), 4, "the four core crates");
        // `scripts/package-check.sh` states the origin it tests, so a wrong
        // origin cannot pass through the other arm.
        if let Ok(expected) = std::env::var("XYNTHEX_EXPECT_BUILD_ORIGIN") {
            assert_eq!(
                env!("XYNTHEX_BUILD_ORIGIN"),
                expected,
                "the expected origin"
            );
        }
        match env!("XYNTHEX_BUILD_ORIGIN") {
            "package" => {
                let marker = format!("crate-{}", env!("CARGO_PKG_VERSION"));
                for (name, tree) in trees {
                    assert_eq!(tree, &marker, "{name}");
                }
                let (commit, dirty) = vcs_info().unwrap_or(("unknown".to_owned(), true));
                assert_eq!(build.git_commit, commit);
                assert_eq!(build.dirty, dirty);
            }
            "workspace" => {
                for (name, tree) in trees {
                    assert!(!tree.starts_with("crate-"), "{name}: {tree}");
                }
            }
            other => panic!("origin {other}"),
        }
    }
}
