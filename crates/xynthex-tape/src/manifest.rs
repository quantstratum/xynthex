//! The run manifest (CORE 10.2).
//!
//! `manifest.xm` is two frames: the manifest itself (kind
//! [`KIND_MANIFEST`]), then its BLAKE3 hash (kind [`KIND_MANIFEST_HASH`]),
//! the `manifest_hash`, which covers the whole first frame, the results
//! block included. The manifest is written at run start without results
//! and rewritten at the seal with them, atomically (see `run`).
//!
//! The initial config, the agents and the fundamental are opaque
//! [`Block`]s here: their owners define and encode them; the manifest
//! hashes them without interpreting them.
//!
//! [`Manifest::to_json`] renders a view for people. It is not
//! authoritative: only `manifest.xm` is read back.

use crate::error::{Result, TapeError};
use crate::frame::{FrameReader, Next, put_frame};
use serde_json::{Value, json};
use xynthex_types::xenc::{
    Decode, Decoder, Encode, SortedVec, XENC_VERSION, XencError, from_bytes, put_tag, to_bytes,
};
use xynthex_types::{Decimal, Seq, SimTime};

/// The tape format this crate writes and reads.
pub const TAPE_FORMAT: u16 = 1;

/// The frame kind of the manifest.
pub const KIND_MANIFEST: u16 = 1;

/// The frame kind of the manifest hash.
pub const KIND_MANIFEST_HASH: u16 = 2;

type XResult<T> = core::result::Result<T, XencError>;

/// Implements `Encode` and `Decode` for a struct, field by field in
/// declaration order.
macro_rules! record {
    ($t:ident { $($f:ident: $ft:ty),* $(,)? }) => {
        impl Encode for $t {
            fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
                $(self.$f.encode(out)?;)*
                Ok(())
            }
        }
        impl Decode for $t {
            const MIN_SIZE: usize = 0 $(+ <$ft as Decode>::MIN_SIZE)*;
            fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
                Ok(Self { $($f: <$ft>::decode(d)?,)* })
            }
        }
    };
}

/// Implements `Encode` and `Decode` for a fieldless enum with `u16` tags.
macro_rules! tags {
    ($t:ident, $what:literal, { $($v:ident = $tag:literal),* $(,)? }) => {
        impl Encode for $t {
            fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
                put_tag(out, match self { $(Self::$v => $tag,)* });
                Ok(())
            }
        }
        impl Decode for $t {
            const MIN_SIZE: usize = 2;
            fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
                match d.tag()? {
                    $($tag => Ok(Self::$v),)*
                    tag => Err(XencError::UnknownTag { what: $what, tag }),
                }
            }
        }
    };
}

/// The hash algorithm of the tape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HashAlgorithm {
    /// BLAKE3, 32-byte digests.
    Blake3,
}
tags!(HashAlgorithm, "hash algorithm", { Blake3 = 0 });

/// The format group; always first in the manifest, so it is read before
/// anything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Format {
    /// Tape format version.
    pub tape_format: u16,
    /// `xenc` version.
    pub xenc: u16,
    /// Hash algorithm.
    pub hash: HashAlgorithm,
}
record!(Format {
    tape_format: u16,
    xenc: u16,
    hash: HashAlgorithm
});

impl Format {
    /// The format this build writes.
    pub const CURRENT: Self = Self {
        tape_format: TAPE_FORMAT,
        xenc: XENC_VERSION,
        hash: HashAlgorithm::Blake3,
    };
}

/// When a run stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StopCondition {
    /// At a simulated instant.
    AtTime(SimTime),
    /// After a number of inputs.
    AfterInputs(u64),
    /// When the operator stops it.
    Manual,
}

impl Encode for StopCondition {
    fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
        match self {
            Self::AtTime(t) => {
                put_tag(out, 0);
                t.encode(out)
            }
            Self::AfterInputs(n) => {
                put_tag(out, 1);
                n.encode(out)
            }
            Self::Manual => {
                put_tag(out, 2);
                Ok(())
            }
        }
    }
}
impl Decode for StopCondition {
    const MIN_SIZE: usize = 2;
    fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
        match d.tag()? {
            0 => Ok(Self::AtTime(SimTime::decode(d)?)),
            1 => Ok(Self::AfterInputs(u64::decode(d)?)),
            2 => Ok(Self::Manual),
            tag => Err(XencError::UnknownTag {
                what: "stop condition",
                tag,
            }),
        }
    }
}

/// The clock mode (CORE 4); information only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClockMode {
    /// As fast as possible.
    Afap,
    /// Lockstep.
    Lockstep,
    /// Paced real time.
    Paced,
}
tags!(ClockMode, "clock mode", { Afap = 0, Lockstep = 1, Paced = 2 });

/// A determinism tier (CORE 5.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    /// Re-simulation is exact on any reference platform.
    CrossPlatform,
    /// Re-simulation is exact on the same target triple and build.
    SamePlatform,
    /// Reproducible only through the tape.
    External,
}
tags!(Tier, "tier", { CrossPlatform = 0, SamePlatform = 1, External = 2 });

/// The run group.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Run {
    /// The run id (a UUID in text form).
    pub run_id: String,
    /// The run seed.
    pub seed: u64,
    /// The simulated start instant.
    pub start: SimTime,
    /// The stop condition.
    pub stop: StopCondition,
    /// The clock mode (information only).
    pub clock_mode: ClockMode,
    /// The initial speed factor (information only).
    pub speed_factor: Decimal,
    /// The run tier: the weakest of its agents and its fundamental.
    pub tier: Tier,
    /// Whether external participants were admitted.
    pub external_participants: bool,
}
record!(Run {
    run_id: String,
    seed: u64,
    start: SimTime,
    stop: StopCondition,
    clock_mode: ClockMode,
    speed_factor: Decimal,
    tier: Tier,
    external_participants: bool,
});

/// The build group.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Build {
    /// Xynthex version.
    pub version: String,
    /// Git commit.
    pub git_commit: String,
    /// Whether the tree had uncommitted changes.
    pub dirty: bool,
    /// `rustc` version.
    pub rustc: String,
    /// Target triple (recorded, not part of compatibility).
    pub target_triple: String,
    /// Cargo profile.
    pub profile: String,
    /// Optimisation level.
    pub opt_level: String,
    /// Enabled features.
    pub features: SortedVec<String>,
    /// BLAKE3 of `Cargo.lock`.
    pub cargo_lock: [u8; 32],
}
record!(Build {
    version: String,
    git_commit: String,
    dirty: bool,
    rustc: String,
    target_triple: String,
    profile: String,
    opt_level: String,
    features: SortedVec<String>,
    cargo_lock: [u8; 32],
});

/// A crate pinned by the run, ordered by name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CrateRef {
    /// Crate name.
    pub name: String,
    /// Exact version.
    pub version: String,
    /// `Cargo.lock` checksum.
    pub checksum: String,
}
record!(CrateRef {
    name: String,
    version: String,
    checksum: String
});

/// The dependencies group.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Dependencies {
    /// The core set (orderbook-rs, pricelevel, option-chain-orderbook,
    /// rust_decimal, libm, blake3, crc32c).
    pub core_set: SortedVec<CrateRef>,
    /// The agent crates, and optionstratlib when agents use it.
    pub agents: SortedVec<CrateRef>,
}
record!(Dependencies { core_set: SortedVec<CrateRef>, agents: SortedVec<CrateRef> });

/// What the core fingerprint hashes (CORE 10.2).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FingerprintInput {
    /// Tape format version.
    pub tape_format: u16,
    /// `xenc` version.
    pub xenc: u16,
    /// Git tree hash of each core crate's source directory, by crate name
    /// (`xynthex-types`, `xynthex-core`, `xynthex-kernels`, `xynthex-tape`).
    pub source_trees: SortedVec<(String, String)>,
    /// The core set's checksums.
    pub core_set: SortedVec<CrateRef>,
    /// `rustc` version.
    pub rustc: String,
    /// Cargo profile.
    pub profile: String,
    /// Optimisation level.
    pub opt_level: String,
    /// Enabled features.
    pub features: SortedVec<String>,
    /// Config schema version.
    pub config_schema: u16,
}
record!(FingerprintInput {
    tape_format: u16,
    xenc: u16,
    source_trees: SortedVec<(String, String)>,
    core_set: SortedVec<CrateRef>,
    rustc: String,
    profile: String,
    opt_level: String,
    features: SortedVec<String>,
    config_schema: u16,
});

impl FingerprintInput {
    /// The core fingerprint: BLAKE3 of the `xenc` encoding.
    ///
    /// # Errors
    ///
    /// Encoding errors (a field longer than `u32::MAX`).
    pub fn fingerprint(&self) -> Result<[u8; 32]> {
        let bytes = to_bytes(self).map_err(TapeError::xenc("manifest.xm"))?;
        Ok(*blake3::hash(&bytes).as_bytes())
    }
}

/// An opaque block defined by its owner.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Block {
    /// The owner's schema id.
    pub schema: u16,
    /// The owner's schema version.
    pub version: u16,
    /// The owner's `xenc` encoding.
    pub bytes: Vec<u8>,
}
record!(Block { schema: u16, version: u16, bytes: Vec<u8> });

/// Why a run was aborted by the driver (CORE 2.3).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AbortCause {
    /// A hook's schedule request was rejected: the driver's error in the
    /// driver's own byte encoding (`ScheduleError::encode`: a tag byte,
    /// then its fields; not `xenc`), opaque here so the tape does not
    /// depend on the driver.
    Schedule {
        /// The encoded error.
        error: Vec<u8>,
    },
    /// More than `limit` class 4 events at instant `t`.
    Class4Limit {
        /// The instant.
        t: SimTime,
        /// The limit from the manifest.
        limit: u64,
    },
    /// The input sequence number is exhausted.
    SeqExhausted,
    /// The gateway's hub is gone (XM4-09; `docs/design/gateway.md` 6.1).
    HubGone,
}

impl Encode for AbortCause {
    fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
        match self {
            Self::Schedule { error } => {
                put_tag(out, 0);
                error.encode(out)
            }
            Self::Class4Limit { t, limit } => {
                put_tag(out, 1);
                t.encode(out)?;
                limit.encode(out)
            }
            Self::SeqExhausted => {
                put_tag(out, 2);
                Ok(())
            }
            Self::HubGone => {
                put_tag(out, 3);
                Ok(())
            }
        }
    }
}
impl Decode for AbortCause {
    const MIN_SIZE: usize = 2;
    fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
        match d.tag()? {
            0 => Ok(Self::Schedule {
                error: Vec::decode(d)?,
            }),
            1 => Ok(Self::Class4Limit {
                t: SimTime::decode(d)?,
                limit: u64::decode(d)?,
            }),
            2 => Ok(Self::SeqExhausted),
            3 => Ok(Self::HubGone),
            tag => Err(XencError::UnknownTag {
                what: "abort cause",
                tag,
            }),
        }
    }
}

/// Why a run ended.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EndReason {
    /// The stop condition was met (or the queue drained).
    Completed,
    /// Stopped by the operator.
    Stopped,
    /// A fatal core error at `seq`.
    Fatal {
        /// The input.
        seq: Seq,
    },
    /// A terminal driver error.
    Aborted {
        /// The cause.
        cause: AbortCause,
    },
}

impl Encode for EndReason {
    fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
        match self {
            Self::Completed => put_tag(out, 0),
            Self::Stopped => put_tag(out, 1),
            Self::Fatal { seq } => {
                put_tag(out, 2);
                seq.encode(out)?;
            }
            Self::Aborted { cause } => {
                put_tag(out, 3);
                cause.encode(out)?;
            }
        }
        Ok(())
    }
}
impl Decode for EndReason {
    const MIN_SIZE: usize = 2;
    fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
        match d.tag()? {
            0 => Ok(Self::Completed),
            1 => Ok(Self::Stopped),
            2 => Ok(Self::Fatal {
                seq: Seq::decode(d)?,
            }),
            3 => Ok(Self::Aborted {
                cause: AbortCause::decode(d)?,
            }),
            tag => Err(XencError::UnknownTag {
                what: "end reason",
                tag,
            }),
        }
    }
}

/// How the controller ended a lockstep run (`docs/design/lockstep.md` 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LockstepEnd {
    /// The episode terminated (ADR 0016 section 3).
    Terminated,
    /// The episode was truncated (`max_steps` decisions).
    Truncated,
    /// The controller gave up, or dropped the run.
    Abandoned,
}
tags!(LockstepEnd, "lockstep end", { Terminated = 0, Truncated = 1, Abandoned = 2 });

/// The evaluation role of a run (`docs/design/registry.md` 2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EvalRole {
    /// A training episode.
    Training,
    /// A baseline evaluation.
    Baseline,
    /// A control evaluation (policy before training).
    Control,
    /// A trained evaluation (policy after training).
    Trained,
    /// The control on `E'`.
    NoiseFloor,
    /// A library scenario, no evaluation.
    None,
    /// A baseline run on the tuning set `U_s` (DES-BENCH 5.2; registry.md
    /// 2.3, appended by XM6-24).
    Tuning,
}
tags!(EvalRole, "evaluation role", {
    Training = 0, Baseline = 1, Control = 2, Trained = 3, NoiseFloor = 4, None = 5, Tuning = 6
});

/// The benchmark group of an in process baseline or tuning run
/// (`docs/design/registry.md` 12.2; DES-BENCH 10.1). Hashed with the
/// manifest, never in the scenario hash. Written as the trailing block
/// [`crate::identity::SCHEMA_BENCHMARK`]; a run without it keeps its bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BenchmarkGroup {
    /// `Baseline` (on `E_s`) or `Tuning` (on `U_s`).
    pub role: EvalRole,
    /// The `training_ref` of the scenario's training block.
    pub training_ref: [u8; 32],
    /// The roster id (DES-BENCH 5).
    pub baseline: String,
    /// The parameter point index, 0 to 7 (0 for `none`).
    pub point: u8,
    /// BLAKE3 of the point's declared parameters.
    pub point_hash: [u8; 32],
    /// The fixed parameters by name, `n_active` among them.
    pub fixed: SortedVec<(String, Decimal)>,
    /// The slots: `AgentId` and account, in slot order.
    pub agents: Vec<(u32, u32)>,
    /// The options mapping profile's `SpecId`, as the training block
    /// records it (XM6-17c); never empty.
    pub spec_id: String,
}

record!(BenchmarkGroup {
    role: EvalRole,
    training_ref: [u8; 32],
    baseline: String,
    point: u8,
    point_hash: [u8; 32],
    fixed: SortedVec<(String, Decimal)>,
    agents: Vec<(u32, u32)>,
    spec_id: String,
});

fn check_benchmark(g: &BenchmarkGroup) -> XResult<()> {
    if !matches!(g.role, EvalRole::Baseline | EvalRole::Tuning) {
        return invalid("a benchmark group with a role other than Baseline or Tuning");
    }
    if g.point > 7 || g.agents.is_empty() {
        return invalid("a benchmark group point above 7 or with no slot");
    }
    if g.spec_id.is_empty() {
        return invalid("a benchmark group without the options SpecId");
    }
    Ok(())
}

fn benchmark_block(g: &BenchmarkGroup) -> XResult<Block> {
    check_benchmark(g)?;
    Ok(Block {
        schema: crate::identity::SCHEMA_BENCHMARK,
        version: crate::identity::BENCHMARK_VERSION,
        bytes: to_bytes(g)?,
    })
}

fn decode_benchmark(block: &Block) -> XResult<BenchmarkGroup> {
    if block.version != crate::identity::BENCHMARK_VERSION {
        return invalid("an unknown benchmark group version");
    }
    let g: BenchmarkGroup = from_bytes(&block.bytes)?;
    check_benchmark(&g)?;
    Ok(g)
}

/// The lockstep group of a run with controlled agents (CORE 10.2;
/// `docs/design/lockstep.md` 8): the tape readable home of the controlled
/// agents. Absent in every other run.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Lockstep {
    /// The run limit `max_commands`: the most commands one agent may submit
    /// for one decision delivery. Never 0.
    pub max_commands: u64,
    /// The run's evaluation role (registry.md 2.3).
    pub role: EvalRole,
    /// The hash of the training block the run belongs to, if any.
    pub training_ref: Option<[u8; 32]>,
    /// Per controlled agent in ascending id order: its id (the `controlled`
    /// flag) and its `policy_hash`. Never empty; ids never repeat.
    pub agents: SortedVec<(u32, [u8; 32])>,
}
record!(Lockstep {
    max_commands: u64,
    role: EvalRole,
    training_ref: Option<[u8; 32]>,
    agents: SortedVec<(u32, [u8; 32])>,
});

impl Lockstep {
    /// The controlled agent ids, ascending.
    pub fn controlled(&self) -> impl Iterator<Item = u32> + '_ {
        self.agents.as_slice().iter().map(|(id, _)| *id)
    }
}

/// The lockstep results of a run with controlled agents.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LockstepOutcome {
    /// The controller's end, `None` when the run ended inside the driver
    /// without `end` being called.
    pub end: Option<LockstepEnd>,
    /// The decision count of each controlled agent, by agent id.
    pub decisions: SortedVec<(u32, u64)>,
}
record!(LockstepOutcome {
    end: Option<LockstepEnd>,
    decisions: SortedVec<(u32, u64)>,
});

/// The results block, written at the seal.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Results {
    /// The last input, if any.
    pub last_seq: Option<Seq>,
    /// Inputs written.
    pub input_count: u64,
    /// The last input's instant, if any.
    pub final_t: Option<SimTime>,
    /// BLAKE3 of `inputs.xt`.
    pub input_hash: [u8; 32],
    /// BLAKE3 of the output stream.
    pub output_hash: [u8; 32],
    /// Length of `inputs.xt`.
    pub input_bytes: u64,
    /// Length of the output stream.
    pub output_bytes: u64,
    /// Whether `outputs.xt` was written.
    pub outputs_persisted: bool,
    /// Why the run ended.
    pub end: EndReason,
    /// For a lockstep run, the controller's end and the decision counts.
    pub lockstep: Option<LockstepOutcome>,
}
// `lockstep` is not encoded here: it travels in the manifest's trailing
// lockstep extension, so a run without it keeps its exact bytes.
impl Encode for Results {
    fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
        self.last_seq.encode(out)?;
        self.input_count.encode(out)?;
        self.final_t.encode(out)?;
        self.input_hash.encode(out)?;
        self.output_hash.encode(out)?;
        self.input_bytes.encode(out)?;
        self.output_bytes.encode(out)?;
        self.outputs_persisted.encode(out)?;
        self.end.encode(out)
    }
}
impl Decode for Results {
    const MIN_SIZE: usize = <Option<Seq>>::MIN_SIZE
        + u64::MIN_SIZE
        + <Option<SimTime>>::MIN_SIZE
        + <[u8; 32]>::MIN_SIZE
        + <[u8; 32]>::MIN_SIZE
        + u64::MIN_SIZE
        + u64::MIN_SIZE
        + bool::MIN_SIZE
        + EndReason::MIN_SIZE;
    fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
        Ok(Self {
            last_seq: Decode::decode(d)?,
            input_count: Decode::decode(d)?,
            final_t: Decode::decode(d)?,
            input_hash: Decode::decode(d)?,
            output_hash: Decode::decode(d)?,
            input_bytes: Decode::decode(d)?,
            output_bytes: Decode::decode(d)?,
            outputs_persisted: Decode::decode(d)?,
            end: Decode::decode(d)?,
            lockstep: None,
        })
    }
}

/// The manifest.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Manifest {
    /// Format.
    pub format: Format,
    /// Run.
    pub run: Run,
    /// Build.
    pub build: Build,
    /// Dependencies.
    pub dependencies: Dependencies,
    /// What the core fingerprint hashes.
    pub fingerprint_input: FingerprintInput,
    /// The core fingerprint, BLAKE3 of `fingerprint_input`.
    pub core_fingerprint: [u8; 32],
    /// Initial config (instruments, microstructure, accounts, reference
    /// prices, lifecycle).
    pub initial_config: Block,
    /// Agents.
    pub agents: Block,
    /// Fundamental.
    pub fundamental: Block,
    /// The lockstep group, present when the run has controlled agents.
    pub lockstep: Option<Lockstep>,
    /// The library scenario blocks (DES-SCEN 6.2), present for a library
    /// scenario.
    pub library: Option<Library>,
    /// The refused actions of a lockstep run (ADR 0016 section 15): per
    /// controlled agent id, each decision instant `b_j` whose action the
    /// environment refused. Present only when not empty; written as the
    /// refusals block ([`crate::identity::SCHEMA_REFUSALS`]), after the
    /// library extension, so a manifest without refusals keeps its bytes.
    /// Never enters the scenario hash.
    pub refusals: Option<SortedVec<(u32, SimTime)>>,
    /// The benchmark group of a baseline or tuning run (registry.md 12.2):
    /// never with the lockstep group; the last trailing block.
    pub benchmark: Option<BenchmarkGroup>,
    /// The trigger cascade cap (XM8-15a), present only when it is not the
    /// default: the trigger block
    /// ([`crate::identity::SCHEMA_TRIGGERS`]), always last, so a manifest
    /// without it keeps its bytes. Enters the scenario hash.
    pub trigger_cap: Option<u32>,
    /// The carry block (ADR 0025), present only when the run carries
    /// positions from the previous one: schema id
    /// [`crate::identity::SCHEMA_CARRY`], after the trigger block, always
    /// last, so a manifest without it keeps its bytes. Its body is the
    /// host's. Enters the scenario hash.
    pub carry: Option<Block>,
    /// Written at the seal.
    pub results: Option<Results>,
}
/// The two blocks of a library scenario (DES-SCEN 6.2): the scenario block
/// (schema id [`crate::identity::SCHEMA_SCENARIO`]), which enters the
/// scenario hash, and the occurrence block (schema id
/// [`crate::identity::SCHEMA_OCCURRENCE`]), which does not.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Library {
    /// The scenario block.
    pub scenario: Block,
    /// The occurrence condition block.
    pub occurrence: Block,
}
record!(Library {
    scenario: Block,
    occurrence: Block
});

impl Library {
    /// Checks the schema ids: the scenario block's is
    /// [`crate::identity::SCHEMA_SCENARIO`], the occurrence block's
    /// [`crate::identity::SCHEMA_OCCURRENCE`].
    ///
    /// # Errors
    ///
    /// [`XencError::Invalid`] otherwise.
    pub fn check(&self) -> XResult<()> {
        check_library(self)
    }
}

fn check_library(library: &Library) -> XResult<()> {
    if library.scenario.schema != crate::identity::SCHEMA_SCENARIO
        || library.occurrence.schema != crate::identity::SCHEMA_OCCURRENCE
    {
        return Err(XencError::Invalid {
            what: "library blocks with the wrong schema ids",
        });
    }
    Ok(())
}

// The library extension (XM5-10) follows the lockstep extension: when it is
// present the lockstep extension is written too, empty if the run has no
// lockstep group, so a manifest without either keeps its exact bytes.
// The lockstep group and the lockstep results are a trailing extension
// (XM5-08): written only when either is present, after the results, so the
// bytes of a manifest without them are those of the format before it.
impl Encode for Manifest {
    fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
        self.format.encode(out)?;
        self.run.encode(out)?;
        self.build.encode(out)?;
        self.dependencies.encode(out)?;
        self.fingerprint_input.encode(out)?;
        self.core_fingerprint.encode(out)?;
        self.initial_config.encode(out)?;
        self.agents.encode(out)?;
        self.fundamental.encode(out)?;
        self.results.encode(out)?;
        let outcome = self.results.as_ref().and_then(|r| r.lockstep.as_ref());
        if self.lockstep.is_some() || outcome.is_some() {
            check_lockstep(self.lockstep.as_ref(), outcome)?;
            self.lockstep.encode(out)?;
            outcome.cloned().encode(out)?;
        } else if self.library.is_some()
            || self.benchmark.is_some()
            || self.trigger_cap.is_some()
            || self.carry.is_some()
        {
            self.lockstep.encode(out)?;
            outcome.cloned().encode(out)?;
        }
        if self.lockstep.is_none() && outcome.is_none() && self.refusals.is_some() {
            return Err(XencError::Invalid {
                what: "refusals without the lockstep group",
            });
        }
        if let Some(library) = &self.library {
            check_library(library)?;
            library.encode(out)?;
        }
        if let Some(refusals) = &self.refusals {
            check_refusals(self.lockstep.as_ref(), outcome, refusals)?;
            refusals_block(refusals)?.encode(out)?;
        }
        if let Some(g) = &self.benchmark {
            if self.lockstep.is_some() || outcome.is_some() {
                return invalid("a benchmark group with the lockstep group");
            }
            benchmark_block(g)?.encode(out)?;
        }
        if let Some(cap) = self.trigger_cap {
            if cap == 0 {
                return invalid("a zero trigger cascade cap");
            }
            triggers_block(cap).encode(out)?;
        }
        if let Some(carry) = &self.carry {
            if carry.schema != crate::identity::SCHEMA_CARRY {
                return invalid("a carry block with another schema id");
            }
            carry.encode(out)?;
        }
        Ok(())
    }
}

/// The trigger block (XM8-15a): schema id
/// [`crate::identity::SCHEMA_TRIGGERS`], version
/// [`crate::identity::TRIGGERS_VERSION`], the `xenc` of the cascade cap.
#[must_use]
pub fn triggers_block(cap: u32) -> Block {
    let mut bytes = Vec::new();
    // A `u32` always encodes.
    let _ = cap.encode(&mut bytes);
    Block {
        schema: crate::identity::SCHEMA_TRIGGERS,
        version: crate::identity::TRIGGERS_VERSION,
        bytes,
    }
}

fn decode_triggers(block: &Block) -> XResult<u32> {
    if block.version != crate::identity::TRIGGERS_VERSION {
        return invalid("an unknown trigger block version");
    }
    let cap: u32 = xynthex_types::xenc::from_bytes(&block.bytes)?;
    if cap == 0 {
        return invalid("a zero trigger cascade cap");
    }
    Ok(cap)
}

/// The refusals block (ADR 0016 section 15): schema id
/// [`crate::identity::SCHEMA_REFUSALS`], version
/// [`crate::identity::REFUSALS_VERSION`], the `xenc` of the sorted
/// `(agent id, b_j)` pairs.
fn refusals_block(refusals: &SortedVec<(u32, SimTime)>) -> XResult<Block> {
    Ok(Block {
        schema: crate::identity::SCHEMA_REFUSALS,
        version: crate::identity::REFUSALS_VERSION,
        bytes: to_bytes(refusals)?,
    })
}

/// The canonical refusals: not empty, each agent a controlled one, no pair
/// repeated and, with the lockstep results, no more refusals of an agent
/// than its decisions. That each `b_j` is a decision instant needs the
/// decision step of the configuration block, which the run files check
/// (`xynthex_scenarios::run_files`).
fn check_refusals(
    group: Option<&Lockstep>,
    outcome: Option<&LockstepOutcome>,
    refusals: &SortedVec<(u32, SimTime)>,
) -> XResult<()> {
    let invalid = |what| Err(XencError::Invalid { what });
    let Some(group) = group else {
        return invalid("refusals without the lockstep group");
    };
    let list = refusals.as_slice();
    if list.is_empty() {
        return invalid("an empty refusals block");
    }
    if list.windows(2).any(|w| w[0] == w[1]) {
        return invalid("a refusal repeated");
    }
    if list
        .iter()
        .any(|(id, _)| !group.controlled().any(|c| c == *id))
    {
        return invalid("a refusal of an agent that is not controlled");
    }
    if let Some(outcome) = outcome {
        for (agent, decisions) in outcome.decisions.as_slice() {
            let n = list.iter().filter(|(a, _)| a == agent).count();
            if u64::try_from(n).unwrap_or(u64::MAX) > *decisions {
                return invalid("more refusals than decisions");
            }
        }
    }
    Ok(())
}

fn decode_refusals(block: &Block) -> XResult<SortedVec<(u32, SimTime)>> {
    if block.schema != crate::identity::SCHEMA_REFUSALS
        || block.version != crate::identity::REFUSALS_VERSION
    {
        return Err(XencError::Invalid {
            what: "an unknown trailing block",
        });
    }
    from_bytes(&block.bytes)
}

/// The canonical lockstep extension (XM5-08): a group with at least one
/// controlled agent, ids that never repeat and `max_commands` above 0; the
/// lockstep results only with the group, their decision counts keyed by
/// exactly the controlled ids.
fn check_lockstep(group: Option<&Lockstep>, outcome: Option<&LockstepOutcome>) -> XResult<()> {
    let invalid = |what| Err(XencError::Invalid { what });
    let Some(group) = group else {
        return invalid("lockstep results without the lockstep group");
    };
    if group.agents.as_slice().is_empty() {
        return invalid("lockstep group with no controlled agent");
    }
    if group.max_commands == 0 {
        return invalid("lockstep max_commands 0");
    }
    if group.agents.as_slice().windows(2).any(|w| w[0].0 == w[1].0) {
        return invalid("lockstep controlled agent repeated");
    }
    if let Some(outcome) = outcome {
        let keys = outcome.decisions.as_slice().iter().map(|(id, _)| *id);
        if !keys.eq(group.controlled()) {
            return invalid("lockstep decision counts not keyed by the controlled agents");
        }
    }
    Ok(())
}

impl Decode for Manifest {
    const MIN_SIZE: usize = Format::MIN_SIZE
        + Run::MIN_SIZE
        + Build::MIN_SIZE
        + Dependencies::MIN_SIZE
        + FingerprintInput::MIN_SIZE
        + <[u8; 32]>::MIN_SIZE
        + Block::MIN_SIZE
        + Block::MIN_SIZE
        + Block::MIN_SIZE
        + <Option<Results>>::MIN_SIZE;
    fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
        let mut m = Self {
            format: Decode::decode(d)?,
            run: Decode::decode(d)?,
            build: Decode::decode(d)?,
            dependencies: Decode::decode(d)?,
            fingerprint_input: Decode::decode(d)?,
            core_fingerprint: Decode::decode(d)?,
            initial_config: Decode::decode(d)?,
            agents: Decode::decode(d)?,
            fundamental: Decode::decode(d)?,
            lockstep: None,
            library: None,
            refusals: None,
            benchmark: None,
            trigger_cap: None,
            carry: None,
            results: Decode::decode(d)?,
        };
        if d.remaining() > 0 {
            m.lockstep = Decode::decode(d)?;
            let outcome: Option<LockstepOutcome> = Decode::decode(d)?;
            // The blocks after the lockstep extension: the library
            // extension, the refusals block or a benchmark group, then the
            // trigger block, always last. Each is told apart by its schema
            // id.
            let mut blocks: Vec<Block> = Vec::new();
            while d.remaining() > 0 {
                blocks.push(Decode::decode(d)?);
            }
            m.carry = blocks.pop_if(|b| b.schema == crate::identity::SCHEMA_CARRY);
            if let Some(b) = blocks.pop_if(|b| b.schema == crate::identity::SCHEMA_TRIGGERS) {
                m.trigger_cap = Some(decode_triggers(&b)?);
            }
            let mut rest = blocks.into_iter();
            if let Some(first) = rest.next() {
                let next = if first.schema == crate::identity::SCHEMA_SCENARIO {
                    let library = Library {
                        scenario: first,
                        occurrence: rest.next().ok_or(XencError::Invalid {
                            what: "a library extension without its occurrence block",
                        })?,
                    };
                    check_library(&library)?;
                    m.library = Some(library);
                    rest.next()
                } else {
                    Some(first)
                };
                let refusals = match next {
                    Some(b) if b.schema == crate::identity::SCHEMA_BENCHMARK => {
                        m.benchmark = Some(decode_benchmark(&b)?);
                        None
                    }
                    Some(b) => Some(decode_refusals(&b)?),
                    None => None,
                };
                if rest.next().is_some() {
                    return invalid("a block after the refusals or benchmark block");
                }
                if m.benchmark.is_some() && (m.lockstep.is_some() || outcome.is_some()) {
                    return invalid("a benchmark group with the lockstep group");
                }
                if let Some(refusals) = refusals {
                    check_refusals(m.lockstep.as_ref(), outcome.as_ref(), &refusals)?;
                    m.refusals = Some(refusals);
                }
            }
            let empty = m.lockstep.is_none() && outcome.is_none();
            // An empty extension is not the canonical encoding, unless the
            // library extension follows it.
            if empty
                && m.library.is_none()
                && m.benchmark.is_none()
                && m.trigger_cap.is_none()
                && m.carry.is_none()
            {
                return Err(XencError::Invalid {
                    what: "empty lockstep extension",
                });
            }
            if !empty {
                check_lockstep(m.lockstep.as_ref(), outcome.as_ref())?;
            }
            match &mut m.results {
                Some(r) => r.lockstep = outcome,
                None if outcome.is_some() => {
                    return Err(XencError::Invalid {
                        what: "lockstep results without results",
                    });
                }
                None => {}
            }
        }
        Ok(m)
    }
}

impl Manifest {
    /// `manifest.xm`: the manifest frame and the hash frame. Returns the
    /// bytes and the manifest hash.
    ///
    /// # Errors
    ///
    /// Encoding errors.
    pub fn to_file(&self) -> Result<(Vec<u8>, [u8; 32])> {
        let mut out = Vec::new();
        let body = to_bytes(self).map_err(TapeError::xenc("manifest.xm"))?;
        put_frame(&mut out, KIND_MANIFEST, &body)?;
        let hash = *blake3::hash(&out).as_bytes();
        put_frame(&mut out, KIND_MANIFEST_HASH, &hash)?;
        Ok((out, hash))
    }

    /// Reads `manifest.xm`: checks both frames and the hash, then the
    /// format, before decoding the rest. Returns the manifest and its hash.
    ///
    /// # Errors
    ///
    /// [`TapeError::Corrupt`] for a damaged or truncated file or a wrong
    /// hash, [`TapeError::Incompatible`] for an unsupported format, and
    /// [`TapeError::Xenc`] for a manifest that does not decode.
    pub fn from_file(bytes: &[u8]) -> Result<(Self, [u8; 32])> {
        const FILE: &str = "manifest.xm";
        let corrupt = |offset, reason| TapeError::Corrupt {
            file: FILE,
            offset,
            reason,
        };
        let mut r = FrameReader::new(bytes, FILE);
        let (body, first_len) = match r.next_frame()? {
            Next::Frame(f) if f.kind == KIND_MANIFEST => (f.payload.to_vec(), f.bytes.len()),
            Next::Frame(_) => return Err(corrupt(0, "the first frame is not a manifest")),
            _ => return Err(corrupt(0, "no complete manifest frame")),
        };
        let at = r.offset();
        let stored: [u8; 32] = match r.next_frame()? {
            Next::Frame(f) if f.kind == KIND_MANIFEST_HASH => {
                from_bytes(f.payload).map_err(|_| corrupt(at, "manifest hash frame"))?
            }
            _ => return Err(corrupt(at, "no manifest hash frame")),
        };
        if r.next_frame()? != Next::End {
            return Err(corrupt(r.offset(), "bytes after the manifest hash"));
        }
        if *blake3::hash(&bytes[..first_len]).as_bytes() != stored {
            return Err(corrupt(0, "manifest hash"));
        }
        // The format first: an unsupported format must be refused as such,
        // even if the rest does not decode.
        let mut d = Decoder::new(&body);
        let format = Format::decode(&mut d).map_err(|e| match e {
            XencError::UnknownTag { tag, .. } => TapeError::Incompatible {
                field: "format.hash".to_owned(),
                recorded: format!("tag {tag}"),
                running: "blake3".to_owned(),
            },
            e => TapeError::Xenc {
                file: FILE,
                source: e,
            },
        })?;
        crate::compat::check_format(&format)?;
        let manifest: Self = from_bytes(&body).map_err(TapeError::xenc(FILE))?;
        Ok((manifest, stored))
    }

    /// A JSON view for people; not authoritative.
    #[must_use]
    pub fn to_json(&self) -> String {
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let crates = |s: &SortedVec<CrateRef>| -> Vec<Value> {
            s.as_slice()
                .iter()
                .map(|c| json!({"name": c.name, "version": c.version, "checksum": c.checksum}))
                .collect()
        };
        let block = |b: &Block| json!({"schema": b.schema, "version": b.version, "blake3": hex(blake3::hash(&b.bytes).as_bytes()), "bytes": b.bytes.len()});
        let f = &self.fingerprint_input;
        let value = json!({
            "authoritative": "manifest.xm",
            "format": {
                "tape_format": self.format.tape_format,
                "xenc": self.format.xenc,
                "hash": format!("{:?}", self.format.hash),
            },
            "run": {
                "run_id": self.run.run_id,
                "seed": self.run.seed,
                "start_ns": self.run.start.as_nanos(),
                "stop": format!("{:?}", self.run.stop),
                "clock_mode": format!("{:?}", self.run.clock_mode),
                "speed_factor": self.run.speed_factor.to_string(),
                "tier": format!("{:?}", self.run.tier),
                "external_participants": self.run.external_participants,
            },
            "build": {
                "version": self.build.version,
                "git_commit": self.build.git_commit,
                "dirty": self.build.dirty,
                "rustc": self.build.rustc,
                "target_triple": self.build.target_triple,
                "profile": self.build.profile,
                "opt_level": self.build.opt_level,
                "features": self.build.features.as_slice(),
                "cargo_lock_blake3": hex(&self.build.cargo_lock),
            },
            "dependencies": {
                "core_set": crates(&self.dependencies.core_set),
                "agents": crates(&self.dependencies.agents),
            },
            "core_fingerprint": hex(&self.core_fingerprint),
            "fingerprint_input": {
                "tape_format": f.tape_format,
                "xenc": f.xenc,
                "source_trees": f.source_trees.as_slice().iter().map(|(c, t)| json!({"crate": c, "tree": t})).collect::<Vec<_>>(),
                "core_set": crates(&f.core_set),
                "rustc": f.rustc,
                "profile": f.profile,
                "opt_level": f.opt_level,
                "features": f.features.as_slice(),
                "config_schema": f.config_schema,
            },
            "initial_config": block(&self.initial_config),
            "agents": block(&self.agents),
            "fundamental": block(&self.fundamental),
            "results": self.results.as_ref().map(|r| json!({
                "last_seq": r.last_seq.map(Seq::get),
                "input_count": r.input_count,
                "final_t_ns": r.final_t.map(SimTime::as_nanos),
                "input_hash": hex(&r.input_hash),
                "output_hash": hex(&r.output_hash),
                "input_bytes": r.input_bytes,
                "output_bytes": r.output_bytes,
                "outputs_persisted": r.outputs_persisted,
                "end": format!("{:?}", r.end),
            })),
        });
        let mut value = value;
        // The lockstep keys appear only in a lockstep run.
        if let Some(l) = &self.lockstep {
            value["lockstep"] = json!({
                "max_commands": l.max_commands,
                "role": format!("{:?}", l.role),
                "training_ref": l.training_ref.as_ref().map(|h| hex(h)),
                "agents": l.agents.as_slice().iter().map(|(id, p)| json!({"agent": id, "policy_hash": hex(p)})).collect::<Vec<_>>(),
            });
        }
        if let Some(l) = self.results.as_ref().and_then(|r| r.lockstep.as_ref()) {
            value["results"]["lockstep"] = json!({
                "end": l.end.map(|e| format!("{e:?}")),
                "decisions": l.decisions.as_slice().iter().map(|(a, n)| json!({"agent": a, "decisions": n})).collect::<Vec<_>>(),
            });
        }
        if let Some(g) = &self.benchmark {
            value["benchmark"] = json!({
                "role": format!("{:?}", g.role),
                "training_ref": hex(&g.training_ref),
                "baseline": g.baseline,
                "point": g.point,
                "point_hash": hex(&g.point_hash),
                "fixed": g.fixed.as_slice().iter().map(|(n, v)| json!({"name": n, "value": v.to_string()})).collect::<Vec<_>>(),
                "agents": g.agents.iter().map(|(a, acc)| json!({"agent": a, "account": acc})).collect::<Vec<_>>(),
            });
        }
        if let Some(r) = &self.refusals {
            value["refusals"] = r
                .as_slice()
                .iter()
                .map(|(a, t)| json!({"agent": a, "t": t.0}))
                .collect::<Vec<_>>()
                .into();
        }
        serde_json::to_string_pretty(&value).unwrap_or_default()
    }
}

/// The BLAKE3 hash of `bytes`, as recorded for `Cargo.lock` in [`Build`].
#[must_use]
pub fn hash_bytes(bytes: &[u8]) -> [u8; 32] {
    *blake3::hash(bytes).as_bytes()
}

fn invalid<T>(what: &'static str) -> XResult<T> {
    Err(XencError::Invalid { what })
}

#[cfg(test)]
mod benchmark_tests {
    use super::{BenchmarkGroup, Block, EvalRole, benchmark_block, decode_benchmark};
    use xynthex_types::xenc::SortedVec;

    fn group() -> BenchmarkGroup {
        BenchmarkGroup {
            role: EvalRole::Tuning,
            training_ref: [1; 32],
            baseline: "mm-grid".to_owned(),
            point: 3,
            point_hash: [2; 32],
            fixed: SortedVec::new(Vec::new()).expect("sorted"),
            agents: vec![(41, 41), (42, 42)],
            spec_id: "o1-a1-r0-e1-0".to_owned(),
        }
    }

    /// The group reads back at its version; an unknown version (version 1,
    /// before the SpecId, among them) and an empty SpecId are refused.
    #[test]
    fn a_benchmark_group_of_another_version_or_no_spec_id_is_refused() {
        let block = benchmark_block(&group()).expect("block");
        assert_eq!(decode_benchmark(&block).expect("reads"), group());
        for version in [1, 3] {
            let other = Block {
                version,
                ..block.clone()
            };
            assert!(decode_benchmark(&other).is_err(), "version {version}");
        }
        let mut empty = group();
        empty.spec_id.clear();
        assert!(benchmark_block(&empty).is_err(), "an empty SpecId");
    }
}
