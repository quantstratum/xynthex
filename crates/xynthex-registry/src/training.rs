//! The training record, `training.xm` (`docs/design/registry.md` 7; plan
//! section 6.1; ADR 0016 section 7), the trainer's output that
//! `add-training` reads (4.2), and the scores and criterion of plan 6.1.

use rust_decimal::RoundingStrategy;
use xynthex_kernels::rng::{Domain, StreamKey};
use xynthex_tape::frame::{FrameReader, Next, put_frame};
use xynthex_tape::manifest::EvalRole;
use xynthex_types::Decimal;
use xynthex_types::xenc::{Decode, Decoder, Encode, XencError, from_bytes, to_bytes};

use crate::record::{REGISTRY_FORMAT, blake3};

type XResult<T> = core::result::Result<T, XencError>;

/// The file of a training record in `registry/training/<training_id>/`.
pub const TRAINING: &str = "training.xm";

/// The trainer's output in the directory `add-training` reads (4.2): the
/// declared block, the policy hashes and the episodes, then a hash frame.
pub const TRAINING_INPUT: &str = "training-input.xm";

/// The frame kind of a record (the training record or the trainer's
/// output) and of the declared block in `training_ref`.
pub const KIND_RECORD: u16 = 1;

/// The frame kind of the hash frame that follows a record.
pub const KIND_HASH: u16 = 2;

/// The declared seed rule of ADR 0016 section 3: training episode `k` has
/// seed `StreamKey(EPISODE, 0, k).stream_seed(training_seed)`.
pub const SEED_RULE: &str = "xynthex-rl/1 episode-seed";

/// `xynthex_rl::environment::EPISODE`; `xynthex-registry` does not depend on
/// `xynthex-rl` (section 9), so `xynthex-cli` tests that the two agree.
pub const EPISODE_DOMAIN: Domain = Domain(0x0100);

/// The least `n_eval` (ADR 0016 section 7).
pub const MIN_N_EVAL: u64 = 10;

/// The score metric ids this registry reads from `results.xr`: the
/// account's `net` and `ledger net` of its kind 2 frame (DES-METRICS 10),
/// for the controlled agent's account.
pub const SCORES: [&str; 2] = ["account.net", "account.ledger_net"];

/// The score metric ids of a format 2 training block (XM6-17d): those of
/// [`SCORES`] and `account.trading_net`, the account's `net` less the
/// revaluation of its `t_0` endowment, `q_0 * (m_end - m_0)`, read as the net
/// of the endowment's spot lane (a summary with a fill there is refused), so
/// a slot that never trades scores exactly 0 and every fill of the slot
/// counts. The default of the R-FULL benchmark rows (DES-BENCH 3).
pub const SCORES_2: [&str; 3] = ["account.net", "account.ledger_net", "account.trading_net"];

const TRAINING_DOMAIN: &str = "xynthex-registry/1 training";
const BLOCK_DOMAIN: &str = "xynthex-registry/1 training-block";

/// The direction each score of [`SCORES`] is declared with: both are a
/// PnL, higher is better.
#[must_use]
pub fn score_direction(score: &str) -> Option<Direction> {
    SCORES_2.contains(&score).then_some(Direction::Higher)
}

/// The seed of training episode `k` under the rule [`SEED_RULE`].
#[must_use]
pub fn episode_seed(training_seed: u64, k: u32) -> u64 {
    StreamKey::new(EPISODE_DOMAIN, 0, k).stream_seed(training_seed)
}

/// The declared direction of the score.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Higher is better.
    Higher,
    /// Lower is better.
    Lower,
}

impl Encode for Direction {
    fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
        u8::from(*self == Self::Lower).encode(out)
    }
}

impl Decode for Direction {
    const MIN_SIZE: usize = 1;
    fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
        match u8::decode(d)? {
            0 => Ok(Self::Higher),
            1 => Ok(Self::Lower),
            _ => Err(XencError::Invalid { what: "direction" }),
        }
    }
}

/// The declared part of the training block (plan 6.1; ADR 0016 section 7):
/// every field but the two policy hashes, which are outputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrainingBlock {
    /// The training scenario: its seed free scenario hash (CORE 7.1),
    /// which every episode's manifest must give.
    pub scenario_hash: [u8; 32],
    /// The training seed.
    pub training_seed: u64,
    /// The rule deriving each training episode's seed, [`SEED_RULE`].
    pub seed_rule: String,
    /// The evaluation seeds `E`.
    pub eval_seeds: Vec<u64>,
    /// The second evaluation set `E'`, `|E'| = |E|`.
    pub noise_seeds: Vec<u64>,
    /// The baseline policy.
    pub baseline: String,
    /// BLAKE3 of the baseline's declared parameters (DES-REG 2.3).
    pub baseline_hash: [u8; 32],
    /// The score: a metric id of [`SCORES`].
    pub score: String,
    /// The account the score reads: the controlled agent's.
    pub account: u32,
    /// The direction of the score.
    pub direction: Direction,
    /// `m_learn`, at least 2, at most 2 decimals.
    pub m_learn: Decimal,
    /// The least number of training episodes.
    pub n_train: u64,
    /// The least accepted orders of the scored account in every episode.
    pub n_act: u64,
    /// The least fills of the scored account in every episode.
    pub n_fill: u64,
    /// The least `|E|`, at least [`MIN_N_EVAL`].
    pub n_eval: u64,
    /// The training target.
    pub target: String,
    /// The profile.
    pub profile: String,
    /// The M4-01 `SpecId`.
    pub spec_id: String,
    /// The trainer.
    pub trainer: String,
    /// Its version.
    pub trainer_version: String,
    /// Its parameters, as the trainer encodes them.
    pub trainer_params: Vec<u8>,
}

impl Encode for TrainingBlock {
    fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
        self.scenario_hash.encode(out)?;
        self.training_seed.encode(out)?;
        self.seed_rule.encode(out)?;
        self.eval_seeds.encode(out)?;
        self.noise_seeds.encode(out)?;
        self.baseline.encode(out)?;
        self.baseline_hash.encode(out)?;
        self.score.encode(out)?;
        self.account.encode(out)?;
        self.direction.encode(out)?;
        self.m_learn.encode(out)?;
        self.n_train.encode(out)?;
        self.n_act.encode(out)?;
        self.n_fill.encode(out)?;
        self.n_eval.encode(out)?;
        self.target.encode(out)?;
        self.profile.encode(out)?;
        self.spec_id.encode(out)?;
        self.trainer.encode(out)?;
        self.trainer_version.encode(out)?;
        self.trainer_params.encode(out)
    }
}

impl Decode for TrainingBlock {
    const MIN_SIZE: usize = 0;
    fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
        Ok(Self {
            scenario_hash: <[u8; 32]>::decode(d)?,
            training_seed: u64::decode(d)?,
            seed_rule: String::decode(d)?,
            eval_seeds: Vec::decode(d)?,
            noise_seeds: Vec::decode(d)?,
            baseline: String::decode(d)?,
            baseline_hash: <[u8; 32]>::decode(d)?,
            score: String::decode(d)?,
            account: u32::decode(d)?,
            direction: Direction::decode(d)?,
            m_learn: Decimal::decode(d)?,
            n_train: u64::decode(d)?,
            n_act: u64::decode(d)?,
            n_fill: u64::decode(d)?,
            n_eval: u64::decode(d)?,
            target: String::decode(d)?,
            profile: String::decode(d)?,
            spec_id: String::decode(d)?,
            trainer: String::decode(d)?,
            trainer_version: String::decode(d)?,
            trainer_params: Vec::decode(d)?,
        })
    }
}

impl TrainingBlock {
    /// `training_ref` (7): BLAKE3 of the domain as an `xenc` string followed
    /// by the block frame.
    ///
    /// # Errors
    ///
    /// Encoding errors, as text.
    pub fn training_ref(&self) -> Result<[u8; 32], String> {
        let mut out = Vec::new();
        BLOCK_DOMAIN.encode(&mut out).map_err(|e| e.to_string())?;
        let body = to_bytes(self).map_err(|e| e.to_string())?;
        put_frame(&mut out, KIND_RECORD, &body).map_err(|e| e.to_string())?;
        Ok(blake3(&out))
    }
}

/// One episode of a training run: `(role, seed, entry_id)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Episode {
    /// The role.
    pub role: EvalRole,
    /// The run seed.
    pub seed: u64,
    /// The entry id.
    pub entry_id: [u8; 32],
}

impl Episode {
    /// The sort key: the role's tag, the seed, the id.
    #[must_use]
    pub fn key(&self) -> (u8, u64, [u8; 32]) {
        (role_tag(self.role), self.seed, self.entry_id)
    }
}

/// The xenc tag of a role.
#[must_use]
pub fn role_tag(r: EvalRole) -> u8 {
    match r {
        EvalRole::Training => 0,
        EvalRole::Baseline => 1,
        EvalRole::Control => 2,
        EvalRole::Trained => 3,
        EvalRole::NoiseFloor => 4,
        EvalRole::None => 5,
        EvalRole::Tuning => 6,
    }
}

impl Encode for Episode {
    fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
        self.role.encode(out)?;
        self.seed.encode(out)?;
        self.entry_id.encode(out)
    }
}

impl Decode for Episode {
    const MIN_SIZE: usize = 0;
    fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
        Ok(Self {
            role: EvalRole::decode(d)?,
            seed: u64::decode(d)?,
            entry_id: <[u8; 32]>::decode(d)?,
        })
    }
}

/// The trainer's output (4.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrainingInput {
    /// The declared block.
    pub block: TrainingBlock,
    /// The policy hash before training.
    pub policy_before: [u8; 32],
    /// The policy hash after training.
    pub policy_after: [u8; 32],
    /// The episodes, in any order.
    pub episodes: Vec<Episode>,
}

impl Encode for TrainingInput {
    fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
        self.block.encode(out)?;
        self.policy_before.encode(out)?;
        self.policy_after.encode(out)?;
        self.episodes.encode(out)
    }
}

impl Decode for TrainingInput {
    const MIN_SIZE: usize = 0;
    fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
        Ok(Self {
            block: TrainingBlock::decode(d)?,
            policy_before: <[u8; 32]>::decode(d)?,
            policy_after: <[u8; 32]>::decode(d)?,
            episodes: Vec::decode(d)?,
        })
    }
}

impl TrainingInput {
    /// The trainer's file: the input frame, then its BLAKE3.
    ///
    /// # Errors
    ///
    /// Encoding errors, as text.
    pub fn to_file(&self) -> Result<Vec<u8>, String> {
        framed(&to_bytes(self).map_err(|e| e.to_string())?, TRAINING_INPUT)
    }

    /// Reads the trainer's file.
    ///
    /// # Errors
    ///
    /// Why it is not a valid trainer output.
    pub fn from_file(bytes: &[u8]) -> Result<Self, String> {
        let (body, _) = unframe(bytes, TRAINING_INPUT)?;
        from_bytes(&body).map_err(|e| format!("{TRAINING_INPUT}: {e}"))
    }
}

/// The scores (7): one per evaluation episode, the noise figure, the
/// learning threshold and the verdict. Exact `Decimal`, each score rounded
/// half to even to 6 decimals (plan 6.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scores {
    /// Each evaluation episode's score, in the order of the record's
    /// episodes.
    pub episodes: Vec<([u8; 32], Decimal)>,
    /// The mean score of each evaluation role: baseline, control and
    /// trained on `E`, control on `E'`; reported, never compared.
    pub means: [Decimal; 4],
    /// The noise figure `nu`, rounded down to 6 decimals; reported.
    pub nu: Decimal,
    /// `delta_learn = m_learn * nu`; reported.
    pub delta_learn: Decimal,
    /// The criterion of ADR 0016 section 7, computed in integers.
    pub passed: bool,
}

impl Encode for Scores {
    fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
        self.episodes.encode(out)?;
        for m in &self.means {
            m.encode(out)?;
        }
        self.nu.encode(out)?;
        self.delta_learn.encode(out)?;
        self.passed.encode(out)
    }
}

impl Decode for Scores {
    const MIN_SIZE: usize = 0;
    fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
        Ok(Self {
            episodes: Vec::decode(d)?,
            means: [
                Decimal::decode(d)?,
                Decimal::decode(d)?,
                Decimal::decode(d)?,
                Decimal::decode(d)?,
            ],
            nu: Decimal::decode(d)?,
            delta_learn: Decimal::decode(d)?,
            passed: bool::decode(d)?,
        })
    }
}

/// The training record (7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrainingRecord {
    /// Registry format version.
    pub format: u16,
    /// The declared block.
    pub training_block: TrainingBlock,
    /// Its hash, which every episode's lockstep group carries.
    pub training_ref: [u8; 32],
    /// The policy hash before training.
    pub policy_before: [u8; 32],
    /// The policy hash after training.
    pub policy_after: [u8; 32],
    /// The episodes, sorted by role, seed and id.
    pub episodes: Vec<Episode>,
    /// The scores.
    pub scores: Scores,
}

impl Encode for TrainingRecord {
    fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
        self.format.encode(out)?;
        self.training_block.encode(out)?;
        self.training_ref.encode(out)?;
        self.policy_before.encode(out)?;
        self.policy_after.encode(out)?;
        self.episodes.encode(out)?;
        self.scores.encode(out)
    }
}

impl Decode for TrainingRecord {
    const MIN_SIZE: usize = 0;
    fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
        Ok(Self {
            format: u16::decode(d)?,
            training_block: TrainingBlock::decode(d)?,
            training_ref: <[u8; 32]>::decode(d)?,
            policy_before: <[u8; 32]>::decode(d)?,
            policy_after: <[u8; 32]>::decode(d)?,
            episodes: Vec::decode(d)?,
            scores: Scores::decode(d)?,
        })
    }
}

impl TrainingRecord {
    /// `training.xm`: the record frame, then its BLAKE3; and the
    /// `training_id`, BLAKE3 of the domain as an `xenc` string followed by
    /// the record frame.
    ///
    /// # Errors
    ///
    /// Encoding errors, as text.
    pub fn to_file(&self) -> Result<(Vec<u8>, [u8; 32]), String> {
        let body = to_bytes(self).map_err(|e| e.to_string())?;
        let file = framed(&body, TRAINING)?;
        Ok((file, training_id(&body)?))
    }

    /// Reads `training.xm` and returns the record and its `training_id`.
    ///
    /// # Errors
    ///
    /// Why the file is not a valid training record.
    pub fn from_file(bytes: &[u8]) -> Result<(Self, [u8; 32]), String> {
        let (body, _) = unframe(bytes, TRAINING)?;
        let record: Self = from_bytes(&body).map_err(|e| format!("{TRAINING}: {e}"))?;
        if record.format != REGISTRY_FORMAT {
            return Err(format!("{TRAINING}: format {}", record.format));
        }
        Ok((record, training_id(&body)?))
    }
}

pub(crate) fn training_id(body: &[u8]) -> Result<[u8; 32], String> {
    let mut out = Vec::new();
    TRAINING_DOMAIN
        .encode(&mut out)
        .map_err(|e| e.to_string())?;
    put_frame(&mut out, KIND_RECORD, body).map_err(|e| e.to_string())?;
    Ok(blake3(&out))
}

pub(crate) fn framed(body: &[u8], file: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    put_frame(&mut out, KIND_RECORD, body).map_err(|e| format!("{file}: {e}"))?;
    let hash = blake3(&out);
    put_frame(&mut out, KIND_HASH, &hash).map_err(|e| format!("{file}: {e}"))?;
    Ok(out)
}

pub(crate) fn unframe(bytes: &[u8], file: &'static str) -> Result<(Vec<u8>, usize), String> {
    let mut r = FrameReader::new(bytes, file);
    let (body, first_len) = match r.next_frame().map_err(|e| e.to_string())? {
        Next::Frame(f) if f.kind == KIND_RECORD => (f.payload.to_vec(), f.bytes.len()),
        _ => return Err(format!("{file}: no record frame")),
    };
    let stored: [u8; 32] = match r.next_frame().map_err(|e| e.to_string())? {
        Next::Frame(f) if f.kind == KIND_HASH => {
            from_bytes(f.payload).map_err(|e| format!("{file}: hash frame: {e}"))?
        }
        _ => return Err(format!("{file}: no hash frame")),
    };
    if r.next_frame().map_err(|e| e.to_string())? != Next::End {
        return Err(format!("{file}: bytes after the hash frame"));
    }
    if blake3(&bytes[..first_len]) != stored {
        return Err(format!("{file}: record hash"));
    }
    Ok((body, first_len))
}

/// A score rounded half to even to 6 decimals (plan 6.1).
#[must_use]
pub fn round_score(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
}

/// A rounded score scaled by `10^6` to an integer (ADR 0016 section 7);
/// `None` on overflow.
pub fn micros(v: Decimal) -> Option<i128> {
    let r = round_score(v);
    let m = r.mantissa();
    let scale = r.scale();
    if scale > 6 {
        return None;
    }
    m.checked_mul(10_i128.checked_pow(6 - scale)?)
}

/// Why the scores cannot be computed or the evidence is not met.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScoreError {
    /// An overflow of the checked `i128` arithmetic, which fails the gate.
    Overflow,
    /// `m_learn` out of range: below 2 or with more than 2 decimals.
    MLearn,
    /// `|E| < 2` or an empty role.
    TooFew,
}

/// The scores of `scores` per role (baseline, control and trained on `E`,
/// control on `E'`, each in seed order) under `block`: the means, `nu`,
/// `delta_learn` and the verdict of ADR 0016 section 7.
///
/// # Errors
///
/// A [`ScoreError`].
pub fn criterion(
    block: &TrainingBlock,
    roles: &[Vec<Decimal>; 4],
) -> Result<([Decimal; 4], Decimal, Decimal, bool), ScoreError> {
    criterion_of(block.m_learn, block.direction, roles)
}

/// As [`criterion`], from `m_learn` and the direction; the baseline role
/// may be empty (a format 2 block has no baseline, 12.1), and its mean is
/// then 0.
///
/// # Errors
///
/// A [`ScoreError`].
pub fn criterion_of(
    m_learn: Decimal,
    direction: Direction,
    roles: &[Vec<Decimal>; 4],
) -> Result<([Decimal; 4], Decimal, Decimal, bool), ScoreError> {
    let ov = ScoreError::Overflow;
    let m100 = m_learn.checked_mul(Decimal::from(100)).ok_or(ov.clone())?;
    if m_learn < Decimal::from(2) || m100.fract() != Decimal::ZERO {
        return Err(ScoreError::MLearn);
    }
    let big_m = i128::try_from(m100).map_err(|_| ScoreError::MLearn)?;
    let sum = |v: &[Decimal]| -> Result<i128, ScoreError> {
        v.iter().try_fold(0_i128, |acc, s| {
            acc.checked_add(micros(*s).ok_or(ScoreError::Overflow)?)
                .ok_or(ScoreError::Overflow)
        })
    };
    let n = i128::try_from(roles[1].len()).map_err(|_| ov.clone())?;
    if n < 2 || roles[1..].iter().any(Vec::is_empty) {
        return Err(ScoreError::TooFew);
    }
    let s = sum(&roles[1])?;
    let s2 = sum(&roles[3])?;
    let t = sum(&roles[2])?;
    let q = roles[1].iter().try_fold(0_i128, |acc, x| {
        let m = micros(*x).ok_or(ScoreError::Overflow)?;
        acc.checked_add(m.checked_mul(m).ok_or(ScoreError::Overflow)?)
            .ok_or(ScoreError::Overflow)
    })?;
    let c = |x: Option<i128>| x.ok_or(ScoreError::Overflow);
    let v = c(c(n.checked_mul(q))?.checked_sub(c(s.checked_mul(s))?))?;
    let gap = c(c(s.checked_sub(s2))?.checked_abs())?;
    // `nu = 0` (`S = S'` and `V = 0`, a control with no noise): the
    // criterion does not hold, a negative result recorded, not a refusal
    // (XM6-11).
    let noise = gap != 0 || v > 0;
    let mut d = c(t.checked_sub(s))?;
    if direction == Direction::Lower {
        d = c(d.checked_neg())?;
    }
    let passed = noise
        && d > 0
        && c(d.checked_mul(100))? >= c(big_m.checked_mul(gap))?
        && c(c(c(d.checked_mul(d))?.checked_mul(10_000))?.checked_mul(n - 1))?
            >= c(c(big_m.checked_mul(big_m))?.checked_mul(v))?;
    // Reported only: the larger of the mean gap and the standard error, in
    // millionths, rounded down.
    let se2 = c(c(n.checked_mul(n))?.checked_mul(n - 1))?;
    let nu_micros = (gap / n).max((v / se2).isqrt());
    let nu = Decimal::try_from_i128_with_scale(nu_micros, 6).map_err(|_| ov.clone())?;
    let delta = round_score(m_learn.checked_mul(nu).ok_or(ov.clone())?);
    let mut means = [Decimal::ZERO; 4];
    for (k, r) in roles.iter().enumerate() {
        let total = sum(r)?;
        let len = i128::try_from(r.len()).map_err(|_| ov.clone())?;
        if len == 0 {
            continue;
        }
        means[k] = round_score(
            Decimal::try_from_i128_with_scale(total, 6).map_err(|_| ov.clone())?
                / Decimal::try_from_i128_with_scale(len, 0).map_err(|_| ov.clone())?,
        );
    }
    Ok((means, nu, delta, passed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(direction: Direction) -> TrainingBlock {
        TrainingBlock {
            scenario_hash: [0; 32],
            training_seed: 1,
            seed_rule: SEED_RULE.to_owned(),
            eval_seeds: vec![],
            noise_seeds: vec![],
            baseline: "b".to_owned(),
            baseline_hash: [0; 32],
            score: "account.net".to_owned(),
            account: 1,
            direction,
            m_learn: Decimal::from(2),
            n_train: 1,
            n_act: 0,
            n_fill: 0,
            n_eval: 10,
            target: String::new(),
            profile: String::new(),
            spec_id: String::new(),
            trainer: String::new(),
            trainer_version: String::new(),
            trainer_params: vec![],
        }
    }

    fn d(v: &[i64]) -> Vec<Decimal> {
        v.iter().map(|x| Decimal::from(*x)).collect()
    }

    #[test]
    fn the_criterion_in_integers() {
        // Control on E: 1, 2, 3 (S = 6, V = 3*14 - 36 = 6, se^2 = 6/18);
        // control on E': 2, 2, 2 (|S - S'| = 0). nu = sqrt(1/3) ~ 0.577.
        let roles = [d(&[0, 0, 0]), d(&[1, 2, 3]), d(&[3, 4, 5]), d(&[2, 2, 2])];
        let (means, nu, delta, passed) = criterion(&block(Direction::Higher), &roles).unwrap();
        assert_eq!(means[2], Decimal::from(4));
        assert_eq!(nu, Decimal::new(577_350, 6));
        assert_eq!(delta, Decimal::new(1_154_700, 6));
        // d = 6 (mean gap 2 >= 2 * 0.577).
        assert!(passed);
        let (_, _, _, lower) = criterion(&block(Direction::Lower), &roles).unwrap();
        assert!(!lower);
        // A mean gap of 1 is under 2 * 0.577.
        let roles = [d(&[0]), d(&[1, 2, 3]), d(&[2, 3, 4]), d(&[2, 2, 2])];
        assert!(!criterion(&block(Direction::Higher), &roles).unwrap().3);
        // nu = 0: a trained policy above a control with no noise does
        // not pass, and the result is a verdict, not an error (XM6-11).
        let flat = [d(&[0]), d(&[1, 1]), d(&[2, 2]), d(&[1, 1])];
        let (means, nu, delta, passed) = criterion(&block(Direction::Higher), &flat).unwrap();
        assert_eq!((nu, delta), (Decimal::ZERO, Decimal::ZERO));
        assert_eq!(means[2], Decimal::from(2));
        assert!(!passed);
        let zero = [d(&[0]), d(&[0, 0]), d(&[0, 0]), d(&[0, 0])];
        assert!(!criterion(&block(Direction::Higher), &zero).unwrap().3);
        assert!(!criterion(&block(Direction::Lower), &zero).unwrap().3);
        let mut b = block(Direction::Higher);
        b.m_learn = Decimal::new(2001, 3);
        assert_eq!(criterion(&b, &roles), Err(ScoreError::MLearn));
    }

    #[test]
    fn records_round_trip_and_a_flipped_byte_fails() {
        let input = TrainingInput {
            block: block(Direction::Higher),
            policy_before: [1; 32],
            policy_after: [2; 32],
            episodes: vec![Episode {
                role: EvalRole::Control,
                seed: 3,
                entry_id: [4; 32],
            }],
        };
        let file = input.to_file().unwrap();
        assert_eq!(TrainingInput::from_file(&file).unwrap(), input);
        for i in 0..file.len() {
            let mut b = file.clone();
            b[i] ^= 1;
            assert!(TrainingInput::from_file(&b).is_err(), "offset {i}");
        }
    }
}
