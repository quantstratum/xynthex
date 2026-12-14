//! The benchmark record (`docs/design/registry.md` 12.4), what
//! `verify --gate` recomputes from it (12.5), the gate store (12.6) and the
//! `benchmark` line of `gate.txt` (12.7): XM6-25.
//!
//! `add-benchmark` and `verify --gate` share one computation: the record is
//! built from the ids of `benchmark-input.xm` and the summaries of the
//! entries, and `verify --gate` rebuilds it from the ids the record holds
//! and fails on any difference, so a recorded score, choice, figure, store
//! pair or table hash that does not recompute fails. The checks that
//! name what is missing or wrong (rows, members, points, seeds, entries,
//! shared items) run first, each a typed failure.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use xynthex_tape::manifest::{EvalRole, Manifest, Tier};
use xynthex_tape::run::MANIFEST;
use xynthex_types::Decimal;
use xynthex_types::xenc::{Decode, Decoder, Encode, XencError, from_bytes, to_bytes};

use crate::record::{EntryRecord, Form, blake3, hex};
use crate::training::{Episode, framed, micros, role_tag, unframe};
use crate::training_ops2::summary_score;
use crate::training2::{AnyTraining, MODE_LINEAR_IMPACT, Member, TrainingRecord2, is_eval2};
use crate::{
    ENTRY, Registry, STAGING, SUMMARY, VerifyError, check_entry, fail, io, is_lower_hex_id, names,
    read, sync_dir, write_synced,
};

type XResult<T> = core::result::Result<T, XencError>;

/// The directory of benchmark records under `registry/`.
pub const BENCHMARK_DIR: &str = "benchmark";

/// The file of a benchmark record.
pub const BENCHMARK: &str = "benchmark.xm";

/// The input `add-benchmark` reads.
pub const BENCHMARK_INPUT: &str = "benchmark-input.xm";

/// The format of the benchmark record.
pub const BENCHMARK_FORMAT: u16 = 1;

/// Per row name, its controlled hash and its in process hash (12.5).
pub type Bindings = BTreeMap<String, ([u8; 32], [u8; 32])>;

/// The slots of every benchmark row (DES-BENCH 3, `A = 2`).
pub const SLOTS: usize = 2;

/// `n_active` of every roster member (DES-BENCH 4.2).
pub const N_ACTIVE: u32 = 4;

/// The least `|E_s|` of a benchmark row (DES-BENCH 7).
pub const MIN_E_S: usize = 20;

/// The rows of a benchmark: one per library scenario of DES-SCEN 7, five,
/// sorted by name (the gate names).
pub const ROWS: usize = 5;

const BENCHMARK_DOMAIN: &str = "xynthex-registry/1 benchmark";
const STORE_DOMAIN: &str = "xynthex-registry/1 gate-store";

macro_rules! xrecord {
    ($t:ident { $($f:ident: $ft:ty),* $(,)? }) => {
        impl Encode for $t {
            fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
                $( self.$f.encode(out)?; )*
                Ok(())
            }
        }
        impl Decode for $t {
            const MIN_SIZE: usize = 0;
            fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
                Ok(Self { $( $f: <$ft>::decode(d)?, )* })
            }
        }
    };
}

/// A run by seed: `(seed, entry_id)`.
pub type Run = (u64, [u8; 32]);

/// A member's runs by point.
pub type PointRuns = Vec<Vec<Run>>;

/// One row of the table: name, figures, each member's chosen point.
type TableRow = (String, Figures, Vec<(String, u8)>);

/// A scored run: `(seed, entry_id, score)`.
pub type Scored = (u64, [u8; 32], Decimal);

/// One row's input: the ids only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowInput {
    /// The DES-SCEN name.
    pub scenario: String,
    /// The row's training record.
    pub training_id: [u8; 32],
    /// Per tuned member, per point, the `(seed, entry_id)` on `U_s`.
    pub tuning: Vec<(String, PointRuns)>,
    /// Per member, the `(seed, entry_id)` on `E_s` at its chosen point.
    pub baselines: Vec<(String, Vec<Run>)>,
    /// The row's pilot records.
    pub pilots: Vec<[u8; 32]>,
}
xrecord!(RowInput {
    scenario: String,
    training_id: [u8; 32],
    tuning: Vec<(String, PointRuns)>,
    baselines: Vec<(String, Vec<Run>)>,
    pilots: Vec<[u8; 32]>,
});

/// `benchmark-input.xm`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BenchmarkInput {
    /// The rows, any order.
    pub rows: Vec<RowInput>,
    /// The gate item 1 feedback run.
    pub feedback: [u8; 32],
}
xrecord!(BenchmarkInput {
    rows: Vec<RowInput>,
    feedback: [u8; 32],
});

impl BenchmarkInput {
    /// The file: the input frame, then its BLAKE3.
    ///
    /// # Errors
    ///
    /// Encoding errors, as text.
    pub fn to_file(&self) -> Result<Vec<u8>, String> {
        framed(&to_bytes(self).map_err(|e| e.to_string())?, BENCHMARK_INPUT)
    }

    /// Reads the file.
    ///
    /// # Errors
    ///
    /// Why it is not a valid input.
    pub fn from_file(bytes: &[u8]) -> Result<Self, String> {
        let (body, _) = unframe(bytes, BENCHMARK_INPUT)?;
        from_bytes(&body).map_err(|e| format!("{BENCHMARK_INPUT}: {e}"))
    }
}

/// The figures of a row (DES-BENCH 6), in millionths, checked `i128`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Figures {
    /// The control's sum on `E_s`.
    pub s: i128,
    /// The control's sum on `E'_s`.
    pub s2: i128,
    /// The control's sum of squares on `E_s`.
    pub q: i128,
    /// The trained policy's sum on `E_s`.
    pub t: i128,
    /// `n * Q - S * S`.
    pub v: i128,
    /// Per member, its sum `B` on `E_s`.
    pub b: Vec<(String, i128)>,
    /// `b*_s`.
    pub best: String,
    /// `T - B` of `b*_s`.
    pub d: i128,
    /// The sum of the paired differences.
    pub sd: i128,
    /// The sum of their squares.
    pub qd: i128,
    /// The noise floor condition.
    pub noise_floor: bool,
    /// The paired condition.
    pub paired: bool,
    /// `T > 0`.
    pub positive: bool,
    /// The row record's learning criterion.
    pub learned: bool,
    /// The row verdict.
    pub passed: bool,
}
xrecord!(Figures {
    s: i128,
    s2: i128,
    q: i128,
    t: i128,
    v: i128,
    b: Vec<(String, i128)>,
    best: String,
    d: i128,
    sd: i128,
    qd: i128,
    noise_floor: bool,
    paired: bool,
    positive: bool,
    learned: bool,
    passed: bool,
});

/// One row (12.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The DES-SCEN name.
    pub scenario: String,
    /// The scenario hash of its controlled runs.
    pub controlled_hash: [u8; 32],
    /// The scenario hash of its in process runs.
    pub in_process_hash: [u8; 32],
    /// The row's training record.
    pub training_id: [u8; 32],
    /// Per tuned member: per point its `U_s` runs, then the chosen point.
    pub tuning: Vec<(String, Vec<Vec<Scored>>, u8)>,
    /// Per member, its `E_s` runs at the chosen point.
    pub baselines: Vec<(String, Vec<Scored>)>,
    /// The figures.
    pub figures: Figures,
}
xrecord!(Row {
    scenario: String,
    controlled_hash: [u8; 32],
    in_process_hash: [u8; 32],
    training_id: [u8; 32],
    tuning: Vec<(String, Vec<Vec<Scored>>, u8)>,
    baselines: Vec<(String, Vec<Scored>)>,
    figures: Figures,
});

/// The benchmark record (12.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BenchmarkRecord {
    /// [`BENCHMARK_FORMAT`].
    pub format: u16,
    /// Five rows, sorted by name.
    pub rows: Vec<Row>,
    /// The feedback run's training record.
    pub feedback: [u8; 32],
    /// Per row, its pilot records, sorted.
    pub pilots: Vec<Vec<[u8; 32]>>,
    /// The gate store: `(entry_id, BLAKE3 of entry.xm)`, sorted.
    pub store: Vec<([u8; 32], [u8; 32])>,
    /// [`store_root`] of `store`.
    pub store_root: [u8; 32],
    /// BLAKE3 of the table.
    pub table_hash: [u8; 32],
}
xrecord!(BenchmarkRecord {
    format: u16,
    rows: Vec<Row>,
    feedback: [u8; 32],
    pilots: Vec<Vec<[u8; 32]>>,
    store: Vec<([u8; 32], [u8; 32])>,
    store_root: [u8; 32],
    table_hash: [u8; 32],
});

/// The root hash of a gate store list (12.6).
///
/// # Errors
///
/// Encoding errors, as text.
pub fn store_root(store: &[([u8; 32], [u8; 32])]) -> Result<[u8; 32], String> {
    let mut out = Vec::new();
    STORE_DOMAIN.encode(&mut out).map_err(|e| e.to_string())?;
    let body = to_bytes(&store.to_vec()).map_err(|e| e.to_string())?;
    xynthex_tape::frame::put_frame(&mut out, crate::training::KIND_RECORD, &body)
        .map_err(|e| e.to_string())?;
    Ok(blake3(&out))
}

/// The table of DES-BENCH 9 as `xenc`: per row its name, its figures and
/// each member's chosen point.
fn table_hash(rows: &[Row]) -> Result<[u8; 32], String> {
    let table: Vec<TableRow> = rows
        .iter()
        .map(|r| {
            (
                r.scenario.clone(),
                r.figures.clone(),
                r.tuning.iter().map(|t| (t.0.clone(), t.2)).collect(),
            )
        })
        .collect();
    Ok(blake3(&to_bytes(&table).map_err(|e| e.to_string())?))
}

impl BenchmarkRecord {
    /// `benchmark.xm` and the `benchmark_id`.
    ///
    /// # Errors
    ///
    /// Encoding errors, as text.
    pub fn to_file(&self) -> Result<(Vec<u8>, [u8; 32]), String> {
        let body = to_bytes(self).map_err(|e| e.to_string())?;
        Ok((framed(&body, BENCHMARK)?, benchmark_id(&body)?))
    }

    /// Reads `benchmark.xm`, with its id.
    ///
    /// # Errors
    ///
    /// Why the file is not a benchmark record.
    pub fn from_file(bytes: &[u8]) -> Result<(Self, [u8; 32]), String> {
        let (body, _) = unframe(bytes, BENCHMARK)?;
        let r: Self = from_bytes(&body).map_err(|e| format!("{BENCHMARK}: {e}"))?;
        if r.format != BENCHMARK_FORMAT {
            return Err(format!("{BENCHMARK}: format {}", r.format));
        }
        Ok((r, benchmark_id(&body)?))
    }

    /// The input it was built from.
    #[must_use]
    pub fn input(&self) -> BenchmarkInput {
        BenchmarkInput {
            rows: self
                .rows
                .iter()
                .zip(&self.pilots)
                .map(|(r, p)| RowInput {
                    scenario: r.scenario.clone(),
                    training_id: r.training_id,
                    tuning: r
                        .tuning
                        .iter()
                        .map(|(m, pts, _)| {
                            (
                                m.clone(),
                                pts.iter()
                                    .map(|v| v.iter().map(|(s, e, _)| (*s, *e)).collect())
                                    .collect(),
                            )
                        })
                        .collect(),
                    baselines: r
                        .baselines
                        .iter()
                        .map(|(m, v)| (m.clone(), v.iter().map(|(s, e, _)| (*s, *e)).collect()))
                        .collect(),
                    pilots: p.clone(),
                })
                .collect(),
            feedback: self.feedback,
        }
    }

    /// Every entry the record lists: baselines, tuning entries, and the
    /// gate store.
    #[must_use]
    pub fn entry_ids(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for r in &self.rows {
            for (_, pts, _) in &r.tuning {
                out.extend(pts.iter().flatten().map(|(_, e, _)| hex(e)));
            }
            for (_, v) in &r.baselines {
                out.extend(v.iter().map(|(_, e, _)| hex(e)));
            }
        }
        out.extend(self.store.iter().map(|(e, _)| hex(e)));
        out
    }

    /// Every training record the record lists: rows, feedback, pilots.
    #[must_use]
    pub fn training_ids(&self) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = self.rows.iter().map(|r| hex(&r.training_id)).collect();
        out.insert(hex(&self.feedback));
        out.extend(self.pilots.iter().flatten().map(|p| hex(p)));
        out
    }
}

fn benchmark_id(body: &[u8]) -> Result<[u8; 32], String> {
    let mut out = Vec::new();
    BENCHMARK_DOMAIN
        .encode(&mut out)
        .map_err(|e| e.to_string())?;
    xynthex_tape::frame::put_frame(&mut out, crate::training::KIND_RECORD, body)
        .map_err(|e| e.to_string())?;
    Ok(blake3(&out))
}

/// Why a benchmark record does not hold (12.5), naming the row, member,
/// point or seed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BenchError {
    /// Item 1: the shape of the record.
    #[error("shape: {0}")]
    Shape(String),
    /// Item 2: something missing, repeated or outside its set.
    #[error("vacuity: {0}")]
    Vacuity(String),
    /// Item 3: an entry that is not its row's baseline or tuning run.
    #[error("entry: {0}")]
    Entry(String),
    /// Item 4: an item the baseline does not share with the policy.
    #[error("shared item: {0}")]
    Shared(String),
    /// Item 7: a training record that fails, or a false feedback criterion.
    #[error("training: {0}")]
    Training(String),
    /// Items 5, 6, 8 and 12.6: a recorded value that does not recompute.
    #[error("recompute: {0}")]
    Recompute(String),
    /// The gate store under `--store`.
    #[error("store: {0}")]
    Store(String),
    /// An arithmetic overflow, which fails the gate.
    #[error("overflow in {0}")]
    Overflow(String),
    /// The registry, or a file.
    #[error("registry: {0}")]
    Registry(String),
}

/// The verdict `verify --gate` prints for item 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateReport {
    /// Per row, its name and verdict; empty without a benchmark line.
    pub rows: Vec<(String, bool)>,
}

impl GateReport {
    /// Whether every item 2 row passes (and there is a benchmark).
    #[must_use]
    pub fn item2_passes(&self) -> bool {
        !self.rows.is_empty() && self.rows.iter().all(|r| r.1)
    }
}

fn ov(what: &str) -> BenchError {
    BenchError::Overflow(what.to_owned())
}

fn add(a: i128, b: i128, w: &str) -> Result<i128, BenchError> {
    a.checked_add(b).ok_or_else(|| ov(w))
}

fn mul(a: i128, b: i128, w: &str) -> Result<i128, BenchError> {
    a.checked_mul(b).ok_or_else(|| ov(w))
}

fn sub(a: i128, b: i128, w: &str) -> Result<i128, BenchError> {
    a.checked_sub(b).ok_or_else(|| ov(w))
}

fn m6(v: Decimal, w: &str) -> Result<i128, BenchError> {
    micros(v).ok_or_else(|| ov(w))
}

/// The figures of DES-BENCH 6 for one row: `control` and `trained` on
/// `E_s` and `noise` on `E'_s` by seed, each member's baseline scores by
/// seed in roster order.
///
/// # Errors
///
/// [`BenchError::Overflow`].
pub fn figures(
    m_bench: Decimal,
    control: &BTreeMap<u64, Decimal>,
    noise: &BTreeMap<u64, Decimal>,
    trained: &BTreeMap<u64, Decimal>,
    members: &[(String, BTreeMap<u64, Decimal>)],
    learned: bool,
) -> Result<Figures, BenchError> {
    let n = i128::try_from(control.len()).map_err(|_| ov("n"))?;
    let big_m = m6(m_bench, "m_bench")? / 10_000; // 100 * m_bench
    let sum = |m: &BTreeMap<u64, Decimal>, w: &str| -> Result<i128, BenchError> {
        m.values().try_fold(0, |a, v| add(a, m6(*v, w)?, w))
    };
    let s = sum(control, "S")?;
    let s2 = sum(noise, "S'")?;
    let t = sum(trained, "T")?;
    let q = control.values().try_fold(0, |a, v| {
        let x = m6(*v, "Q")?;
        add(a, mul(x, x, "Q")?, "Q")
    })?;
    let v = sub(mul(n, q, "V")?, mul(s, s, "V")?, "V")?;
    let mut b = Vec::new();
    let mut best: Option<(String, i128)> = None;
    for (id, scores) in members {
        let bi = sum(scores, "B")?;
        if best.as_ref().is_none_or(|(_, x)| bi > *x) {
            best = Some((id.clone(), bi));
        }
        b.push((id.clone(), bi));
    }
    let (best, big_b) = best.ok_or_else(|| BenchError::Vacuity("no roster member".to_owned()))?;
    let best_scores = &members
        .iter()
        .find(|m| m.0 == best)
        .ok_or_else(|| BenchError::Vacuity("no best member".to_owned()))?
        .1;
    let d = sub(t, big_b, "d")?;
    let gap = sub(s, s2, "S - S'")?
        .checked_abs()
        .ok_or_else(|| ov("S - S'"))?;
    let noise_floor = (gap != 0 || v > 0)
        && d > 0
        && mul(100, d, "d")? >= mul(big_m, gap, "M |S - S'|")?
        && mul(mul(mul(d, d, "d^2")?, 10_000, "d^2")?, n - 1, "d^2")?
            >= mul(mul(big_m, big_m, "M^2")?, v, "M^2 V")?;
    let (mut sd, mut qd) = (0_i128, 0_i128);
    for (seed, tv) in trained {
        let bv = best_scores
            .get(seed)
            .ok_or_else(|| BenchError::Vacuity(format!("{best}: no baseline on seed {seed}")))?;
        let di = sub(m6(*tv, "T_i")?, m6(*bv, "B_i")?, "D_i")?;
        sd = add(sd, di, "SD")?;
        qd = add(qd, mul(di, di, "QD")?, "QD")?;
    }
    let paired = sd > 0
        && mul(mul(mul(sd, sd, "SD^2")?, 10_000, "SD^2")?, n - 1, "SD^2")?
            >= mul(
                mul(big_m, big_m, "M^2")?,
                sub(mul(n, qd, "n QD")?, mul(sd, sd, "SD^2")?, "n QD - SD^2")?,
                "M^2 (n QD - SD^2)",
            )?;
    let positive = t > 0;
    Ok(Figures {
        s,
        s2,
        q,
        t,
        v,
        b,
        best,
        d,
        sd,
        qd,
        noise_floor,
        paired,
        positive,
        learned,
        passed: noise_floor && paired && positive && learned,
    })
}

/// The chosen point of a tuned member: the largest sum over `U_s`, ties to
/// the first point (DES-BENCH 5.2).
///
/// # Errors
///
/// [`BenchError::Overflow`].
pub fn choose(points: &[Vec<Scored>]) -> Result<u8, BenchError> {
    let mut best: Option<(usize, i128)> = None;
    for (k, runs) in points.iter().enumerate() {
        let s = runs
            .iter()
            .try_fold(0, |a, r| add(a, m6(r.2, "tuning")?, "tuning"))?;
        if best.is_none_or(|(_, b)| s > b) {
            best = Some((k, s));
        }
    }
    u8::try_from(best.map_or(0, |b| b.0)).map_err(|_| ov("point"))
}

impl Registry {
    /// The directory of a benchmark record.
    #[must_use]
    pub fn benchmark_dir(&self, id: &str) -> PathBuf {
        self.root.join(BENCHMARK_DIR).join(id)
    }

    /// The benchmark ids under `benchmark/`.
    pub(crate) fn benchmark_ids(&self) -> Result<Vec<String>, VerifyError> {
        let dir = self.root.join(BENCHMARK_DIR);
        if fs::symlink_metadata(&dir).is_err() {
            return Ok(Vec::new());
        }
        let ids = names(&dir).map_err(|e| fail(BENCHMARK_DIR, e))?;
        for id in &ids {
            if !is_lower_hex_id(id) {
                return Err(fail(format!("{BENCHMARK_DIR}/{id}"), "not a benchmark id"));
            }
        }
        Ok(ids)
    }

    /// Reads a benchmark record and checks its file set, hash and name.
    pub(crate) fn read_benchmark(&self, id: &str) -> Result<BenchmarkRecord, VerifyError> {
        let p = format!("{BENCHMARK_DIR}/{id}");
        let dir = self.benchmark_dir(id);
        let present = names(&dir).map_err(|e| fail(&p, e))?;
        if present != [BENCHMARK] {
            return Err(fail(&p, format!("files {present:?}, not [{BENCHMARK}]")));
        }
        let (r, bid) = BenchmarkRecord::from_file(
            &read(&dir.join(BENCHMARK)).map_err(|e| fail(format!("{p}/{BENCHMARK}"), e))?,
        )
        .map_err(|e| fail(format!("{p}/{BENCHMARK}"), e))?;
        if hex(&bid) != id {
            return Err(fail(&p, "the directory is not named by its benchmark id"));
        }
        Ok(r)
    }

    fn training_v2(&self, id: &[u8; 32], what: &str) -> Result<TrainingRecord2, BenchError> {
        let tid = hex(id);
        let rec = self
            .check_training(&self.training_dir(&tid), &tid, true)
            .map_err(|e| BenchError::Training(format!("{what} {tid}: {e}")))?;
        match rec {
            AnyTraining::V2(r) => Ok(*r),
            AnyTraining::V1(_) => Err(BenchError::Shape(format!(
                "{what} {tid} has a format 1 block"
            ))),
        }
    }

    /// The summary score of a listed baseline or tuning entry, after the
    /// checks of 12.5 item 3 and 4; `None` for a stored entry without the
    /// store.
    fn baseline_entry(
        &self,
        row: &RowCtx<'_>,
        member: &Member,
        point: u8,
        role: EvalRole,
        seed: u64,
        entry: &[u8; 32],
    ) -> Result<Option<Decimal>, BenchError> {
        let id = hex(entry);
        let name = format!(
            "{} {} point {point} seed {seed} entry {id}",
            row.name, member.id
        );
        let Some((dir, in_repo)) = self.locate(&id) else {
            if role == EvalRole::Tuning && self.store.is_none() {
                return Ok(None);
            }
            return Err(BenchError::Vacuity(format!("{name}: exists nowhere")));
        };
        if role == EvalRole::Baseline && !in_repo {
            return Err(BenchError::Entry(format!("{name}: not a repository entry")));
        }
        let record = EntryRecord::from_file(
            &read(&dir.join(ENTRY)).map_err(|e| BenchError::Registry(format!("{name}: {e}")))?,
        )
        .map_err(|e| BenchError::Registry(format!("{name}: {e}")))?;
        if record.form != Form::Tapeless || record.tier != Tier::CrossPlatform {
            return Err(BenchError::Entry(format!(
                "{name}: form {} tier {:?}, not tapeless CrossPlatform",
                record.form.name(),
                record.tier
            )));
        }
        let (m, _) = Manifest::from_file(
            &read(&dir.join(MANIFEST)).map_err(|e| BenchError::Registry(format!("{name}: {e}")))?,
        )
        .map_err(|e| BenchError::Registry(format!("{name}: {e}")))?;
        let g = m
            .benchmark
            .as_ref()
            .ok_or_else(|| BenchError::Entry(format!("{name}: no benchmark group")))?;
        let want_hash = member
            .points
            .get(usize::from(point))
            .map_or([0; 32], |p| p.1);
        if g.role != role
            || g.training_ref != row.record.training_ref
            || g.baseline != member.id
            || g.point != point
            || (member.id != "none" && g.point_hash != want_hash)
            || m.run.seed != seed
        {
            return Err(BenchError::Entry(format!(
                "{name}: the benchmark group is not the row's (role, training_ref, member, point, hash or seed)"
            )));
        }
        // 12.5 item 4: the shared items, read from the two manifests.
        let b = &row.record.training_block;
        // Without the baseline record, so one hash binds every member and
        // point of the row (XM6-17c2).
        let hash = xynthex_scenarios::run_files::baseline_scenario_hash(&m)
            .map_err(|e| BenchError::Registry(format!("{name}: {e:?}")))?;
        if hash != row.in_process_hash {
            return Err(BenchError::Shared(format!(
                "{name}: the in process scenario hash"
            )));
        }
        check_shared(g, &b.profile, &b.agents)
            .map_err(|e| BenchError::Shared(format!("{name}: {e}")))?;
        let max_commands = row.controlled.lockstep.as_ref().map(|l| l.max_commands);
        check_block(&m, member, point, &b.profile, max_commands)
            .map_err(|e| BenchError::Shared(format!("{name}: {e}")))?;
        // The endowment, the initial positions, the instruments and the
        // ADR 0006 mode (exogenous) are the scenario's: the in process hash
        // above is DES-SCEN's for the name, the controlled runs' hash is the
        // block's (12.5 item 1), and a block with `bench` has feedback off
        // (12.1). The two families encode their configuration blocks
        // differently, so the blocks are not compared byte for byte.
        let c = row.controlled;
        let rl = |m: &Manifest| {
            m.dependencies
                .agents
                .as_slice()
                .iter()
                .find(|c| c.name == "xynthex-rl")
                .map(|c| c.version.clone())
        };
        if rl(&m) != rl(c) {
            return Err(BenchError::Shared(format!(
                "{name}: the xynthex-rl version"
            )));
        }
        let summary =
            read(&dir.join(SUMMARY)).map_err(|e| BenchError::Registry(format!("{name}: {e}")))?;
        summary_score(
            &summary,
            &b.accounts(),
            &b.score,
            None,
            &crate::training_ops2::endowment_lanes(&m),
        )
        .map(Some)
        .map_err(|e| BenchError::Registry(format!("{name}: {e}")))
    }

    /// Builds a benchmark record from its input (12.4), with every check
    /// of 12.5 that names what fails; the gate store pairs are read from
    /// the store when it is given, else taken from `recorded`.
    fn build_benchmark(
        &self,
        input: &BenchmarkInput,
        recorded: Option<&BenchmarkRecord>,
    ) -> Result<BenchmarkRecord, BenchError> {
        // 1. Shape.
        let mut rows_in: Vec<&RowInput> = input.rows.iter().collect();
        rows_in.sort_by(|a, b| a.scenario.cmp(&b.scenario));
        let names: Vec<&str> = rows_in.iter().map(|r| r.scenario.as_str()).collect();
        let want = self.gate_names();
        if names != want.iter().map(String::as_str).collect::<Vec<_>>() {
            return Err(BenchError::Shape(format!(
                "rows {names:?}, not one per library scenario {want:?}"
            )));
        }
        let feedback = self.training_v2(&input.feedback, "feedback")?;
        let fb = &feedback.training_block;
        if !fb.fundamental.feedback
            || fb.fundamental.mode != MODE_LINEAR_IMPACT
            || fb.agents.len() < 2
            || fb.bench.is_some()
        {
            return Err(BenchError::Shape(
                "feedback: not a run with feedback on, mode linear-impact, A >= 2 and no bench"
                    .to_owned(),
            ));
        }
        // Gate item 1, read from the episodes (XM6-23):
        // every episode of the feedback run at hand (the training episodes
        // in the store when it is given, and the evaluation episodes, which
        // are repository entries) records linear-impact in its manifest;
        // at least one must be read, so the check is never vacuous. Only the
        // mode is compared, not `lambda`, the kinds or `c`.
        let mut read_any = false;
        for e in &feedback.episodes {
            let id = hex(&e.entry_id);
            let Some((dir, _)) = self.locate(&id) else {
                continue;
            };
            let what = |m: String| BenchError::Shape(format!("feedback: episode {id}: {m}"));
            let (m, _) =
                Manifest::from_file(&read(&dir.join(MANIFEST)).map_err(|e| what(e.to_string()))?)
                    .map_err(|e| what(e.to_string()))?;
            let mode = xynthex_scenarios::run_files::feedback_of(&m)
                .map_err(|e| what(format!("{e:?}")))?;
            if !matches!(
                mode,
                xynthex_scenarios::run_files::Feedback::LinearImpact(_)
            ) {
                return Err(what(
                    "its manifest records mode exogenous, not linear-impact".to_owned(),
                ));
            }
            read_any = true;
        }
        if !read_any {
            return Err(BenchError::Shape(
                "feedback: no episode manifest at hand to read the mode from".to_owned(),
            ));
        }
        // 7. The feedback criterion is gate item 1.
        if !feedback.scores.passed {
            return Err(BenchError::Training(
                "feedback: the learning criterion is false (gate item 1)".to_owned(),
            ));
        }
        let mut rows = Vec::new();
        let mut pilots = Vec::new();
        let mut store_ids: BTreeSet<[u8; 32]> = BTreeSet::new();
        store_ids.extend(
            feedback
                .episodes
                .iter()
                .filter(|e| e.role == EvalRole::Training)
                .map(|e| e.entry_id),
        );
        let mut roster: Option<Vec<Member>> = None;
        for ri in rows_in {
            let name = &ri.scenario;
            let rec = self.training_v2(&ri.training_id, &format!("row {name}"))?;
            let b = &rec.training_block;
            let bench = b
                .bench
                .as_ref()
                .ok_or_else(|| BenchError::Shape(format!("row {name}: the block has no bench")))?;
            if bench.m_bench != Decimal::from(2) {
                return Err(BenchError::Shape(format!("row {name}: m_bench is not 2")));
            }
            match &roster {
                None => roster = Some(bench.roster.clone()),
                Some(r) if *r != bench.roster => {
                    return Err(BenchError::Shape(format!(
                        "row {name}: another roster than the first row's"
                    )));
                }
                Some(_) => {}
            }
            // Item 1 and 4: the row's two hashes, bound by name; fail closed
            // when the binding is not available at this commit.
            let (controlled_hash, in_process) = self.binding(name)?;
            if b.scenario_hash != controlled_hash {
                return Err(BenchError::Shape(format!(
                    "row {name}: the block's scenario hash is not the scenario's controlled hash"
                )));
            }
            if b.agents.len() != self.bench_slots {
                return Err(BenchError::Shape(format!(
                    "row {name}: A = {}, not {}",
                    b.agents.len(),
                    self.bench_slots
                )));
            }
            let release = bench
                .roster
                .first()
                .map(|m| m.release.clone())
                .unwrap_or_default();
            if let Some(m) = bench
                .roster
                .iter()
                .find(|m| m.n_active != N_ACTIVE || m.release.is_empty() || m.release != release)
            {
                return Err(BenchError::Shape(format!(
                    "row {name}: member {} has n_active {} or release `{}` (all {N_ACTIVE} and one release)",
                    m.id, m.n_active, m.release
                )));
            }
            // 2. Vacuity: |E_s|.
            if b.eval_seeds.len() < self.min_e_s {
                return Err(BenchError::Vacuity(format!(
                    "row {name}: |E_s| = {} under {}",
                    b.eval_seeds.len(),
                    self.min_e_s
                )));
            }
            // The controlled evaluation manifest for the shared items, and
            // the evaluation scores by seed.
            let by_id: BTreeMap<[u8; 32], Decimal> = rec.scores.episodes.iter().copied().collect();
            let mut by_role: BTreeMap<u8, BTreeMap<u64, Decimal>> = BTreeMap::new();
            let mut first_eval: Option<&Episode> = None;
            for ep in &rec.episodes {
                if is_eval2(ep.role) {
                    first_eval.get_or_insert(ep);
                    let s = *by_id.get(&ep.entry_id).ok_or_else(|| {
                        BenchError::Vacuity(format!("row {name}: an evaluation without a score"))
                    })?;
                    by_role
                        .entry(role_tag(ep.role))
                        .or_default()
                        .insert(ep.seed, s);
                } else {
                    store_ids.insert(ep.entry_id);
                }
            }
            let eval = first_eval
                .ok_or_else(|| BenchError::Vacuity(format!("row {name}: no evaluation")))?;
            let (controlled, _) = Manifest::from_file(
                &read(&self.entry_dir(&hex(&eval.entry_id)).join(MANIFEST))
                    .map_err(|e| BenchError::Registry(format!("row {name}: {e}")))?,
            )
            .map_err(|e| BenchError::Registry(format!("row {name}: {e}")))?;
            let ctx = RowCtx {
                name,
                record: &rec,
                in_process_hash: in_process,
                controlled: &controlled,
            };
            let e_s: BTreeSet<u64> = b.eval_seeds.iter().copied().collect();
            let u_s: BTreeSet<u64> = bench.tuning_seeds.iter().copied().collect();
            // 2, 3, 5: the tuning runs.
            let tuned: Vec<&Member> = bench.roster.iter().filter(|m| m.id != "none").collect();
            let got: Vec<&str> = ri.tuning.iter().map(|t| t.0.as_str()).collect();
            let want: Vec<&str> = tuned.iter().map(|m| m.id.as_str()).collect();
            if got != want {
                return Err(BenchError::Vacuity(format!(
                    "row {name}: tuned members {got:?}, the roster's {want:?}"
                )));
            }
            let mut tuning = Vec::new();
            let mut chosen: BTreeMap<String, u8> = BTreeMap::new();
            for (member, (mid, pts)) in tuned.iter().zip(&ri.tuning) {
                if pts.len() != member.points.len() {
                    return Err(BenchError::Vacuity(format!(
                        "row {name} {mid}: {} points, the roster's {}",
                        pts.len(),
                        member.points.len()
                    )));
                }
                let rec_pts = recorded.and_then(|r| {
                    r.rows
                        .iter()
                        .find(|x| x.scenario == *name)
                        .and_then(|x| x.tuning.iter().find(|t| t.0 == *mid))
                });
                let mut scored_pts = Vec::new();
                for (k, runs) in pts.iter().enumerate() {
                    let point = u8::try_from(k).map_err(|_| ov("point"))?;
                    check_seeds(
                        runs.iter().map(|r| r.0),
                        &u_s,
                        &format!("row {name} {mid} point {k} U_s"),
                    )?;
                    let mut scored = Vec::new();
                    for (j, (seed, e)) in runs.iter().enumerate() {
                        store_ids.insert(*e);
                        let s =
                            self.baseline_entry(&ctx, member, point, EvalRole::Tuning, *seed, e)?;
                        // Without the store, the recorded score stands; the
                        // choice is recomputed from it (DES-BENCH 5.2).
                        let s = match s {
                            Some(s) => s,
                            None => rec_pts
                                .and_then(|t| t.1.get(k))
                                .and_then(|v| v.get(j))
                                .map(|r| r.2)
                                .ok_or_else(|| {
                                    BenchError::Store(format!(
                                        "row {name} {mid} point {k} seed {seed}: no recorded score"
                                    ))
                                })?,
                        };
                        scored.push((*seed, *e, s));
                    }
                    scored_pts.push(scored);
                }
                let c = choose(&scored_pts)?;
                chosen.insert(mid.clone(), c);
                tuning.push((mid.clone(), scored_pts, c));
            }
            // 2, 3, 4: the baselines at the chosen points.
            let got: Vec<&str> = ri.baselines.iter().map(|t| t.0.as_str()).collect();
            let want: Vec<&str> = bench.roster.iter().map(|m| m.id.as_str()).collect();
            if got != want {
                return Err(BenchError::Vacuity(format!(
                    "row {name}: baseline members {got:?}, the roster's {want:?}"
                )));
            }
            let mut baselines = Vec::new();
            let mut members = Vec::new();
            for (member, (mid, runs)) in bench.roster.iter().zip(&ri.baselines) {
                check_seeds(
                    runs.iter().map(|r| r.0),
                    &e_s,
                    &format!("row {name} {mid} E_s"),
                )?;
                let point = chosen.get(mid).copied().unwrap_or(0);
                let mut scored = Vec::new();
                let mut by_seed = BTreeMap::new();
                for (seed, e) in runs {
                    let s = self
                        .baseline_entry(&ctx, member, point, EvalRole::Baseline, *seed, e)?
                        .ok_or_else(|| {
                            BenchError::Vacuity(format!("row {name} {mid}: a baseline in no place"))
                        })?;
                    scored.push((*seed, *e, s));
                    by_seed.insert(*seed, s);
                }
                baselines.push((mid.clone(), scored));
                members.push((mid.clone(), by_seed));
            }
            // Pilots: section 7 holds, and their seeds are in P_s.
            let p_s: BTreeSet<u64> = bench.pilot_seeds.iter().copied().collect();
            let mut row_pilots = ri.pilots.clone();
            row_pilots.sort_unstable();
            for p in &row_pilots {
                let pid = hex(p);
                let pr = self
                    .check_training(&self.training_dir(&pid), &pid, true)
                    .map_err(|e| BenchError::Training(format!("row {name} pilot {pid}: {e}")))?;
                for ep in pr.episodes() {
                    if !p_s.contains(&ep.seed) {
                        return Err(BenchError::Vacuity(format!(
                            "row {name} pilot {pid}: seed {} outside P_s",
                            ep.seed
                        )));
                    }
                    store_ids.insert(ep.entry_id);
                }
            }
            let empty = BTreeMap::new();
            let f = figures(
                bench.m_bench,
                by_role.get(&role_tag(EvalRole::Control)).unwrap_or(&empty),
                by_role
                    .get(&role_tag(EvalRole::NoiseFloor))
                    .unwrap_or(&empty),
                by_role.get(&role_tag(EvalRole::Trained)).unwrap_or(&empty),
                &members,
                rec.scores.passed,
            )?;
            rows.push(Row {
                scenario: name.clone(),
                controlled_hash: b.scenario_hash,
                in_process_hash: in_process,
                training_id: ri.training_id,
                tuning,
                baselines,
                figures: f,
            });
            pilots.push(row_pilots);
        }
        // 12.6: the gate store pairs.
        let mut store = Vec::new();
        for e in &store_ids {
            let id = hex(e);
            let in_store = self
                .stored_dir(&id)
                .filter(|d| fs::symlink_metadata(d).is_ok());
            let hash = match (&self.store, in_store) {
                (Some(_), Some(d)) => {
                    check_entry(&d, &id, None).map_err(|x| BenchError::Store(x.to_string()))?;
                    blake3(&read(&d.join(ENTRY)).map_err(BenchError::Store)?)
                }
                (Some(_), None) if fs::symlink_metadata(self.entry_dir(&id)).is_ok() => {
                    blake3(&read(&self.entry_dir(&id).join(ENTRY)).map_err(BenchError::Store)?)
                }
                (Some(_), None) => {
                    return Err(BenchError::Store(format!("{id} is missing from the store")));
                }
                (None, _) if fs::symlink_metadata(self.entry_dir(&id)).is_ok() => {
                    blake3(&read(&self.entry_dir(&id).join(ENTRY)).map_err(BenchError::Store)?)
                }
                (None, _) => recorded
                    .and_then(|r| r.store.iter().find(|(x, _)| x == e))
                    .map(|p| p.1)
                    .ok_or_else(|| BenchError::Store(format!("{id}: not in the store list")))?,
            };
            store.push((*e, hash));
        }
        let root = store_root(&store).map_err(BenchError::Registry)?;
        let table = table_hash(&rows).map_err(BenchError::Registry)?;
        Ok(BenchmarkRecord {
            format: BENCHMARK_FORMAT,
            rows,
            feedback: input.feedback,
            pilots,
            store,
            store_root: root,
            table_hash: table,
        })
    }

    /// The checks of 12.5 and 12.6 on the benchmark record `id`; returns
    /// the record and the per row verdicts.
    ///
    /// # Errors
    ///
    /// The first check that fails.
    pub fn check_benchmark(&self, id: &str) -> Result<(BenchmarkRecord, GateReport), BenchError> {
        let rec = self
            .read_benchmark(id)
            .map_err(|e| BenchError::Registry(e.to_string()))?;
        if rec.pilots.len() != rec.rows.len() {
            return Err(BenchError::Shape("one pilot list per row".to_owned()));
        }
        if !rec.store.windows(2).all(|w| w[0].0 < w[1].0) {
            return Err(BenchError::Recompute(
                "the store list is not sorted".to_owned(),
            ));
        }
        let rebuilt = self.build_benchmark(&rec.input(), Some(&rec))?;
        if store_root(&rec.store).map_err(BenchError::Registry)? != rec.store_root {
            return Err(BenchError::Recompute("store_root".to_owned()));
        }
        if rebuilt.store.iter().map(|p| p.0).collect::<Vec<_>>()
            != rec.store.iter().map(|p| p.0).collect::<Vec<_>>()
        {
            return Err(BenchError::Recompute(
                "the store ids are not the gate store kinds the records list".to_owned(),
            ));
        }
        if rebuilt.store != rec.store {
            return Err(BenchError::Store(
                "a stored entry's entry.xm does not hash to the recorded value".to_owned(),
            ));
        }
        for (r, b) in rec.rows.iter().zip(&rebuilt.rows) {
            if r.tuning != b.tuning {
                return Err(BenchError::Recompute(format!(
                    "row {}: a tuning score or chosen point",
                    r.scenario
                )));
            }
            if r.baselines != b.baselines {
                return Err(BenchError::Recompute(format!(
                    "row {}: a baseline score",
                    r.scenario
                )));
            }
            if r.figures != b.figures {
                return Err(BenchError::Recompute(format!(
                    "row {}: the figures",
                    r.scenario
                )));
            }
        }
        if rec != rebuilt {
            return Err(BenchError::Recompute("the record (table_hash)".to_owned()));
        }
        let report = GateReport {
            rows: rec
                .rows
                .iter()
                .map(|r| (r.scenario.clone(), r.figures.passed))
                .collect(),
        };
        Ok((rec, report))
    }

    /// `add-benchmark <dir>` (12.4): builds the record from
    /// `<dir>/benchmark-input.xm`, runs the checks of 12.5, writes it
    /// through `.staging/benchmark/` and renames it into place.
    ///
    /// # Errors
    ///
    /// A [`BenchError`]; nothing is written.
    pub fn add_benchmark(&self, dir: &Path) -> Result<String, BenchError> {
        let _lock = self.write_lock().map_err(BenchError::Registry)?;
        self.verify_structure()
            .map_err(|e| BenchError::Registry(e.to_string()))?;
        let input = BenchmarkInput::from_file(
            &read(&dir.join(BENCHMARK_INPUT)).map_err(BenchError::Registry)?,
        )
        .map_err(BenchError::Registry)?;
        self.check_one_bench_per_scenario()?;
        let rec = self.build_benchmark(&input, None)?;
        let (file, bid) = rec.to_file().map_err(BenchError::Registry)?;
        let id = hex(&bid);
        let target = self.benchmark_dir(&id);
        if fs::symlink_metadata(&target).is_ok() {
            return if read(&target.join(BENCHMARK)).ok().as_ref() == Some(&file) {
                Ok(id)
            } else {
                Err(BenchError::Registry(format!(
                    "{id} exists with other bytes"
                )))
            };
        }
        let staging_root = self.root.join(STAGING);
        let staged = staging_root.join(BENCHMARK_DIR).join(&id);
        let _ = fs::remove_dir_all(&staging_root);
        let cleanup = || {
            let _ = fs::remove_dir_all(&staging_root);
        };
        let write = || -> Result<(), String> {
            fs::create_dir_all(&staged).map_err(|e| io(&e))?;
            write_synced(&staged.join(BENCHMARK), &file)?;
            sync_dir(&staged)
        };
        if let Err(e) = write() {
            cleanup();
            return Err(BenchError::Registry(e));
        }
        let parent = self.root.join(BENCHMARK_DIR);
        let moved = fs::create_dir_all(&parent)
            .and_then(|()| fs::rename(&staged, &target))
            .map_err(|e| io(&e))
            .and_then(|()| sync_dir(&parent));
        cleanup();
        moved.map_err(BenchError::Registry)?;
        if let Err(e) = self.check_benchmark(&id) {
            let _ = fs::remove_dir_all(&target);
            return Err(e);
        }
        Ok(id)
    }

    /// The checks `add-benchmark` runs on one baseline or tuning entry
    /// (12.5 items 3 and 4), against an injected training record of its row:
    /// for the tests of a real harness entry (XM6-17c2). Returns its score.
    ///
    /// # Errors
    ///
    /// As `add-benchmark` for the entry.
    #[doc(hidden)]
    #[allow(clippy::too_many_arguments)]
    pub fn check_baseline_entry(
        &self,
        name: &str,
        record: &TrainingRecord2,
        in_process_hash: [u8; 32],
        controlled: &Manifest,
        member: &Member,
        point: u8,
        role: EvalRole,
        seed: u64,
        entry: &[u8; 32],
    ) -> Result<Option<Decimal>, BenchError> {
        let row = RowCtx {
            name,
            record,
            in_process_hash,
            controlled,
        };
        self.baseline_entry(&row, member, point, role, seed, entry)
    }

    /// The two hashes bound to a row name (12.5 items 1 and 4).
    fn binding(&self, name: &str) -> Result<([u8; 32], [u8; 32]), BenchError> {
        self.scenario_bindings
            .as_ref()
            .and_then(|b| b.get(name).copied())
            .ok_or_else(|| {
                BenchError::Shape(format!(
                    "row {name}: scenario binding not available (XM6-22, XM6-17)"
                ))
            })
    }

    /// 12.5: two training records with a `bench` of one scenario name
    /// fail. A record is a row of the name whose controlled hash its block
    /// declares.
    pub(crate) fn check_one_bench_per_scenario(&self) -> Result<(), BenchError> {
        let names: BTreeMap<[u8; 32], String> = self
            .scenario_bindings
            .iter()
            .flatten()
            .map(|(n, (c, _))| (*c, n.clone()))
            .collect();
        let mut seen: BTreeMap<String, String> = BTreeMap::new();
        for t in self
            .training_ids()
            .map_err(|e| BenchError::Registry(e.to_string()))?
        {
            let (rec, _) = AnyTraining::from_file(
                &read(&self.training_dir(&t).join(crate::training::TRAINING))
                    .map_err(BenchError::Registry)?,
            )
            .map_err(BenchError::Registry)?;
            let Some(r) = rec.v2().filter(|r| r.training_block.bench.is_some()) else {
                continue;
            };
            let Some(name) = names.get(&r.training_block.scenario_hash) else {
                continue;
            };
            if let Some(other) = seen.insert(name.clone(), t.clone()) {
                return Err(BenchError::Shape(format!(
                    "training records {other} and {t} are both benchmark rows of `{name}`"
                )));
            }
        }
        Ok(())
    }
}

/// The context of one row while its entries are checked.
struct RowCtx<'a> {
    name: &'a str,
    record: &'a TrainingRecord2,
    in_process_hash: [u8; 32],
    controlled: &'a Manifest,
}

/// Every seed of `set` exactly once, none outside it.
fn check_seeds(
    seeds: impl Iterator<Item = u64>,
    set: &BTreeSet<u64>,
    what: &str,
) -> Result<(), BenchError> {
    let mut seen = BTreeSet::new();
    for s in seeds {
        if !set.contains(&s) {
            return Err(BenchError::Vacuity(format!(
                "{what}: seed {s} outside its set"
            )));
        }
        if !seen.insert(s) {
            return Err(BenchError::Vacuity(format!("{what}: seed {s} twice")));
        }
    }
    if let Some(m) = set.iter().find(|s| !seen.contains(s)) {
        return Err(BenchError::Vacuity(format!("{what}: seed {m} missing")));
    }
    if set.is_empty() {
        return Err(BenchError::Vacuity(format!("{what}: an empty set")));
    }
    Ok(())
}

/// The baseline block of an R-FULL baseline or tuning entry (XM6-17c2): present,
/// its roster the member's, its parameters the member's point with the
/// fixed parameters and `n_active`, its `max_steps` the profile's and its
/// `max_commands` the controlled runs' lockstep group's.
///
/// # Errors
///
/// The first item that differs, named.
pub fn check_block(
    m: &Manifest,
    member: &Member,
    point: u8,
    profile: &crate::training2::Profile,
    controlled_max_commands: Option<u64>,
) -> Result<(), String> {
    // The benchmark baselines run on R-FULL; the R-M2 in process runs of
    // the registry's own tests (XM6-25) carry no baseline block.
    if !xynthex_scenarios::run_files::is_rfull(m) {
        return Ok(());
    }
    let cfg = xynthex_scenarios::run_files::rfull_config_of(m)
        .map_err(|e| format!("the configuration: {e:?}"))?;
    let b = cfg.baselines.ok_or("no baseline block")?;
    if b.roster != member.id {
        return Err(format!(
            "the baseline block runs {}, not {}",
            b.roster, member.id
        ));
    }
    let mut want: Vec<(String, Decimal)> = if member.id == "none" {
        Vec::new()
    } else {
        member
            .points
            .get(usize::from(point))
            .ok_or_else(|| format!("no point {point}"))?
            .0
            .clone()
    };
    want.extend(member.fixed.iter().cloned());
    want.push(("n_active".to_owned(), Decimal::from(member.n_active)));
    want.sort();
    let norm = |v: &[(String, Decimal)]| -> Vec<(String, Decimal)> {
        v.iter().map(|(n, d)| (n.clone(), d.normalize())).collect()
    };
    if norm(&b.params) != norm(&want) {
        return Err(format!(
            "the baseline block's parameters are not point {point}'s"
        ));
    }
    if b.max_steps != u64::from(profile.max_steps) {
        return Err("the baseline block's max_steps".to_owned());
    }
    if Some(b.max_commands) != controlled_max_commands {
        return Err("the baseline block's max_commands".to_owned());
    }
    // A benchmark baseline starts from the slot's endowment alone: initial
    // orders are for tests of the hedge (XM6-17d), never a gate entry.
    if !b.initial.is_empty() {
        return Err("the baseline block's initial orders".to_owned());
    }
    Ok(())
}

/// The shared items of DES-BENCH 4.1 a baseline or tuning entry's group
/// carries, against the training block (12.5 item 4): the slot agents and
/// accounts, `step_ns` and `max_steps` among its fixed parameters, and the
/// options mapping profile's `SpecId` (XM6-17c).
///
/// # Errors
///
/// The first item that differs, named.
pub fn check_shared(
    g: &xynthex_tape::manifest::BenchmarkGroup,
    profile: &crate::training2::Profile,
    agents: &[(u32, u32)],
) -> Result<(), String> {
    if g.agents != agents {
        return Err("the slot agents and accounts".to_owned());
    }
    let fixed = |k: &str| {
        g.fixed
            .as_slice()
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| *v)
    };
    if fixed("step_ns") != Some(Decimal::from(profile.step_ns))
        || fixed("max_steps") != Some(Decimal::from(profile.max_steps))
    {
        return Err("step_ns or max_steps".to_owned());
    }
    if g.spec_id.is_empty() || g.spec_id != profile.spec_id {
        return Err("the options mapping SpecId".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(v: &[(u64, i64)]) -> BTreeMap<u64, Decimal> {
        v.iter().map(|(s, x)| (*s, Decimal::from(*x))).collect()
    }

    #[test]
    fn the_figures_and_the_choice() {
        let seeds: Vec<u64> = (0..20).collect();
        let control = d(&seeds
            .iter()
            .map(|s| (*s, 1 + (i64::try_from(*s).unwrap() % 2)))
            .collect::<Vec<_>>());
        let noise = control.clone();
        let trained = d(&seeds
            .iter()
            .map(|s| (*s, 10 + (i64::try_from(*s).unwrap() % 3)))
            .collect::<Vec<_>>());
        let none = d(&seeds.iter().map(|s| (*s, 0)).collect::<Vec<_>>());
        let grid = d(&seeds.iter().map(|s| (*s, 2)).collect::<Vec<_>>());
        let members = vec![("none".to_owned(), none), ("mm-grid".to_owned(), grid)];
        let f = figures(Decimal::from(2), &control, &noise, &trained, &members, true).unwrap();
        assert_eq!(f.best, "mm-grid");
        assert!(f.noise_floor && f.paired && f.positive && f.passed);
        // A trained policy that loses to the best baseline.
        let weak = d(&seeds.iter().map(|s| (*s, 1)).collect::<Vec<_>>());
        let f = figures(Decimal::from(2), &control, &noise, &weak, &members, true).unwrap();
        assert!(!f.passed && f.d < 0);
        // nu = 0: a flat control and noise floor, d > 0: no noise floor
        // condition (ADR 0016 section 7).
        let flat = d(&seeds.iter().map(|s| (*s, 0)).collect::<Vec<_>>());
        let f = figures(Decimal::from(2), &flat, &flat, &trained, &members, true).unwrap();
        assert!(f.d > 0 && !f.noise_floor && !f.passed);
        // Ties go to the first point.
        let p = |v: i64| vec![(0, [0; 32], Decimal::from(v))];
        assert_eq!(choose(&[p(1), p(3), p(3)]).unwrap(), 1);
    }
}
