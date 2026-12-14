//! `add-training` (4.2), the checks of a training record (7), `retire`
//! (4.5) and the gate list (8): XM5-09b.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use xynthex_metrics::results::read_accounts;
use xynthex_tape::manifest::{EvalRole, LockstepEnd, Manifest, Tier};
use xynthex_tape::run::MANIFEST;
use xynthex_types::Decimal;

use crate::bench::GateReport;
use crate::record::{EntryRecord, hex};
use crate::training::{
    Episode, MIN_N_EVAL, SCORES, SEED_RULE, ScoreError, Scores, TRAINING, TRAINING_INPUT,
    TrainingInput, TrainingRecord, criterion, episode_seed, round_score, score_direction,
};
use crate::training2::{
    AnyTraining, TRAINING_FORMAT_2, TRAINING_INPUT_2, TrainingInput2, TrainingRecord2,
};
use crate::{
    ENTRY, GATE_FILE, RESULTS, RETIRED_FILE, Registry, STAGING, TRAINING_DIR, VerifyError, fail,
    io, is_lower_hex_id, names, read, retired_hash_line, role_of, sync_dir, write_atomic,
    write_synced,
};

/// The five library scenarios of vision 6 (DES-SCEN 7), by gate name.
const LIBRARY: [&str; 5] = [
    "expiry-pinning",
    "funding-squeeze",
    "jump-crash",
    "liquidity-withdrawal",
    "vol-spike",
];

/// Why `add-training` refused a trainer's output (4.2). Nothing is written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TrainingError {
    /// An input that does not decode, a missing field, a bad hash frame.
    #[error("bad record: {0}")]
    BadRecord(String),
    /// An episode whose entry is neither in the repository nor in the
    /// content store.
    #[error("episode entry {0} is in neither the repository nor the store")]
    MissingEntry(String),
    /// An episode whose role, `training_ref`, `policy_hash` or seed does
    /// not match the record (2.3).
    #[error("episode {0}")]
    Mismatch(String),
    /// Seed sets that are not the declared ones, or that overlap.
    #[error("seeds: {0}")]
    Seeds(String),
    /// Counts under `n_train` or `n_eval`, or an evaluation role without
    /// one episode per seed of its set.
    #[error("counts: {0}")]
    Counts(String),
    /// `policy_before` equals `policy_after`.
    #[error("policy_before equals policy_after")]
    SamePolicy,
    /// An evaluation episode that is not a repository entry or that ended
    /// `Abandoned`.
    #[error("evaluation episode {0}")]
    Evaluation(String),
    /// An evidence condition of plan 6.1 the results files do not meet.
    #[error("evidence: {0}")]
    Evidence(String),
    /// A training record already present with different bytes.
    #[error("training record {0} exists with different bytes")]
    Exists(String),
    /// The registry fails its checks, or the staged record fails `verify`.
    #[error("registry: {0}")]
    Registry(String),
    /// A file system error.
    #[error("io: {0}")]
    Io(String),
}

/// Why `retire` refused (4.5). Nothing is written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RetireError {
    /// Not a 64 digit id.
    #[error("`{0}` is not a 64 digit id")]
    BadId(String),
    /// Already retired.
    #[error("{0} is already retired")]
    Retired(String),
    /// No entry or training record has this id.
    #[error("{0} is no entry and no training record")]
    Unknown(String),
    /// A gate entry, or the gate's training record.
    #[error("{0} is in the gate list")]
    Gate(String),
    /// An entry a training record lists.
    #[error("{0} is listed by training record {1}")]
    Listed(String, String),
    /// A training record whose block has `bench` (12.4).
    #[error("{0} is a benchmark row's training record")]
    Bench(String),
    /// An entry or training record a benchmark record lists (12.4).
    #[error("{0} is listed by benchmark record {1}")]
    ListedByBenchmark(String, String),
    /// A stored entry without the content store.
    #[error("{0} is a stored entry: give the store")]
    NeedsStore(String),
    /// The registry fails its checks.
    #[error("registry: {0}")]
    Registry(String),
    /// A file system error.
    #[error("io: {0}")]
    Io(String),
}

/// What an episode check found.
struct Seen {
    /// The account summary's score, orders and fills, when the entry is
    /// present.
    figures: Option<(Decimal, u64, u64)>,
}

fn is_eval(r: EvalRole) -> bool {
    matches!(
        r,
        EvalRole::Baseline | EvalRole::Control | EvalRole::Trained | EvalRole::NoiseFloor
    )
}

impl Registry {
    /// The directory of a training record.
    #[must_use]
    pub fn training_dir(&self, id: &str) -> PathBuf {
        self.root.join(TRAINING_DIR).join(id)
    }

    /// With other scenario hashes for the gate names than DES-SCEN's
    /// library: for tests of the gate checks only.
    #[doc(hidden)]
    #[must_use]
    pub fn with_gate_scenarios(mut self, names: BTreeMap<String, [u8; 32]>) -> Self {
        self.gate_scenarios = Some(names);
        self
    }

    /// The scenario hash DES-SCEN defines for a gate name at this commit.
    pub(crate) fn gate_scenario_hash(&self, name: &str) -> Result<Option<[u8; 32]>, VerifyError> {
        use xynthex_scenarios::library as lib;
        use xynthex_scenarios::rfull::RFullConfig;
        if let Some(map) = &self.gate_scenarios {
            return Ok(map.get(name).copied());
        }
        let cfg = match name {
            "jump-crash" => RFullConfig::jump_crash(lib::JUMP_CRASH_SEED),
            "vol-spike" => RFullConfig::vol_spike(lib::VOL_SPIKE_SEED),
            "funding-squeeze" => RFullConfig::funding_squeeze(lib::FUNDING_SQUEEZE_SEED),
            "expiry-pinning" => RFullConfig::expiry_pinning(lib::EXPIRY_PINNING_SEED),
            "liquidity-withdrawal" => {
                RFullConfig::liquidity_withdrawal(lib::LIQUIDITY_WITHDRAWAL_SEED)
            }
            _ => return Ok(None),
        };
        let m = xynthex_scenarios::run_files::rfull_manifest(
            &cfg,
            xynthex_scenarios::run_files::fingerprint_input(),
        )
        .map_err(|e| fail(GATE_FILE, format!("{name}: {e}")))?;
        xynthex_tape::identity::scenario_hash(&m)
            .map(Some)
            .map_err(|e| fail(GATE_FILE, format!("{name}: {e}")))
    }

    /// The gate scenario names: the library's, or the test's.
    pub(crate) fn gate_names(&self) -> Vec<String> {
        match &self.gate_scenarios {
            Some(map) => map.keys().cloned().collect(),
            None => LIBRARY.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    /// Parses `retired.txt` (4.5): sorted, unique lines `<id> <git_commit>`,
    /// then the BLAKE3 of the bytes before it.
    pub(crate) fn retired_lines(&self) -> Result<Vec<(String, String)>, VerifyError> {
        let bytes = read(&self.root.join(RETIRED_FILE)).map_err(|e| fail(RETIRED_FILE, e))?;
        let text = std::str::from_utf8(&bytes).map_err(|_| fail(RETIRED_FILE, "not UTF-8"))?;
        if !text.ends_with('\n') {
            return Err(fail(RETIRED_FILE, "unterminated"));
        }
        let body_len = text[..text.len() - 1].rfind('\n').map_or(0, |i| i + 1);
        let (body, last) = text.split_at(body_len);
        if last != retired_hash_line(body.as_bytes()) {
            return Err(fail(RETIRED_FILE, "the hash line does not recompute"));
        }
        let mut out: Vec<(String, String)> = Vec::new();
        for line in body.lines() {
            let ok = match line.split(' ').collect::<Vec<_>>().as_slice() {
                [id, commit] => {
                    is_lower_hex_id(id)
                        && !commit.is_empty()
                        && commit.bytes().all(|b| b.is_ascii_graphic())
                }
                _ => false,
            };
            if !ok {
                return Err(fail(RETIRED_FILE, format!("bad line `{line}`")));
            }
            let (id, commit) = line.split_once(' ').unwrap_or_default();
            if out.last().is_some_and(|(l, _)| l.as_str() >= id) {
                return Err(fail(RETIRED_FILE, "not sorted or duplicated"));
            }
            out.push((id.to_owned(), commit.to_owned()));
        }
        Ok(out)
    }

    /// The training ids under `training/`, each a 64 digit directory.
    pub(crate) fn training_ids(&self) -> Result<Vec<String>, VerifyError> {
        let dir = self.root.join(TRAINING_DIR);
        if fs::symlink_metadata(&dir).is_err() {
            return Ok(Vec::new());
        }
        let ids = names(&dir).map_err(|e| fail(TRAINING_DIR, e))?;
        for id in &ids {
            if !is_lower_hex_id(id) {
                return Err(fail(format!("{TRAINING_DIR}/{id}"), "not a training id"));
            }
        }
        Ok(ids)
    }

    /// The directory of an entry and whether it is a repository entry; the
    /// store's only with a store.
    pub(crate) fn locate(&self, id: &str) -> Option<(PathBuf, bool)> {
        let repo = self.entry_dir(id);
        if fs::symlink_metadata(&repo).is_ok() {
            return Some((repo, true));
        }
        self.stored_dir(id)
            .filter(|d| fs::symlink_metadata(d).is_ok())
            .map(|d| (d, false))
    }

    /// Checks one episode against the record (2.3, 7) and reads its
    /// figures from `results.xr`. A stored entry without the store is
    /// unchecked unless `need_all`.
    fn check_episode(
        &self,
        rec: &TrainingRecord,
        ep: &Episode,
        need_all: bool,
    ) -> Result<Seen, TrainingError> {
        let id = hex(&ep.entry_id);
        if ep.role == EvalRole::None {
            return Err(TrainingError::Mismatch(format!("{id}: role None")));
        }
        let Some((dir, in_repo)) = self.locate(&id) else {
            if need_all || is_eval(ep.role) || self.store.is_some() {
                return Err(TrainingError::MissingEntry(id));
            }
            return Ok(Seen { figures: None });
        };
        if is_eval(ep.role) && !in_repo {
            return Err(TrainingError::Evaluation(format!(
                "{id} is not a repository entry"
            )));
        }
        // 12.3: a format 1 block lists full entries only.
        let form = EntryRecord::from_file(
            &read(&dir.join(ENTRY)).map_err(|e| TrainingError::Mismatch(format!("{id}: {e}")))?,
        )
        .map_err(|e| TrainingError::Mismatch(format!("{id}: {e}")))?
        .form;
        if form != crate::record::Form::Full {
            return Err(TrainingError::Mismatch(format!(
                "{id}: form {}, a format 1 training block lists full entries",
                form.name()
            )));
        }
        let manifest_bytes =
            read(&dir.join(MANIFEST)).map_err(|e| TrainingError::Mismatch(format!("{id}: {e}")))?;
        let (manifest, _) = Manifest::from_file(&manifest_bytes)
            .map_err(|e| TrainingError::Mismatch(format!("{id}: {e}")))?;
        let (role, training_ref, policy) = role_of(&manifest);
        let b = &rec.training_block;
        let scenario = xynthex_tape::identity::scenario_hash(&manifest)
            .map_err(|e| TrainingError::Mismatch(format!("{id}: {e}")))?;
        if scenario != b.scenario_hash {
            return Err(TrainingError::Mismatch(format!(
                "{id}: the scenario hash is not the block's"
            )));
        }
        let want = match ep.role {
            EvalRole::Control | EvalRole::NoiseFloor => Some(rec.policy_before),
            EvalRole::Trained => Some(rec.policy_after),
            EvalRole::Baseline => Some(b.baseline_hash),
            _ => None,
        };
        let policy_ok = policy.len() == 1 && want.is_none_or(|w| policy[0] == w);
        if role != ep.role
            || training_ref != Some(rec.training_ref)
            || !policy_ok
            || manifest.run.seed != ep.seed
        {
            return Err(TrainingError::Mismatch(format!(
                "{id}: role, training_ref, policy_hash or seed differs from the record"
            )));
        }
        let abandoned = manifest
            .results
            .as_ref()
            .and_then(|r| r.lockstep.as_ref())
            .is_some_and(|l| l.end == Some(LockstepEnd::Abandoned));
        if abandoned && is_eval(ep.role) {
            return Err(TrainingError::Evaluation(format!("{id} ended Abandoned")));
        }
        // The score and the evidence read the controlled agent's account.
        let controlled = xynthex_scenarios::run_files::controlled_accounts(&manifest);
        if controlled
            .as_deref()
            .map(|c| c.iter().map(|(_, a)| a.0).collect::<Vec<_>>())
            != Some(vec![b.account])
        {
            return Err(TrainingError::Mismatch(format!(
                "{id}: account {} is not the controlled agent's",
                b.account
            )));
        }
        let results = read(&dir.join(RESULTS)).map_err(TrainingError::Evidence)?;
        let accounts =
            read_accounts(&results).map_err(|e| TrainingError::Evidence(format!("{id}: {e}")))?;
        // results.xr lists only the accounts with lanes or flows: the
        // controlled agent (checked above) without any activity is absent
        // and scores 0 with 0 orders and 0 fills (XM6-11, nu = 0).
        let (score, orders, fills) = match accounts.iter().find(|a| a.account.0 == b.account) {
            Some(a) if b.score == "account.ledger_net" => (a.ledger_net, a.orders, a.fills),
            Some(a) => (a.net_pnl, a.orders, a.fills),
            None => (Decimal::ZERO, 0, 0),
        };
        if orders < b.n_act || fills < b.n_fill {
            return Err(TrainingError::Evidence(format!(
                "{id}: {orders} orders and {fills} fills, under n_act {} or n_fill {}",
                b.n_act, b.n_fill
            )));
        }
        Ok(Seen {
            figures: Some((round_score(score), orders, fills)),
        })
    }

    /// The checks of section 7 on a record, and its scores recomputed from
    /// the results files of its evaluation episodes.
    fn examine(&self, rec: &TrainingRecord, need_all: bool) -> Result<Scores, TrainingError> {
        let b = &rec.training_block;
        if b.seed_rule != SEED_RULE {
            return Err(TrainingError::BadRecord(format!(
                "seed rule `{}`",
                b.seed_rule
            )));
        }
        if !SCORES.contains(&b.score.as_str()) {
            return Err(TrainingError::BadRecord(format!("score `{}`", b.score)));
        }
        if score_direction(&b.score) != Some(b.direction) {
            return Err(TrainingError::BadRecord(format!(
                "direction {:?} for score `{}`",
                b.direction, b.score
            )));
        }
        if b.n_eval < MIN_N_EVAL {
            return Err(TrainingError::Evidence(format!(
                "n_eval {} under {MIN_N_EVAL}",
                b.n_eval
            )));
        }
        let whole = b
            .m_learn
            .checked_mul(Decimal::from(100))
            .is_some_and(|m| m.fract() == Decimal::ZERO);
        if b.m_learn < Decimal::from(2) || !whole {
            return Err(TrainingError::Evidence(
                "m_learn under 2 or with more than 2 decimals".to_owned(),
            ));
        }
        if rec.training_ref != b.training_ref().map_err(TrainingError::BadRecord)? {
            return Err(TrainingError::BadRecord(
                "training_ref does not recompute".to_owned(),
            ));
        }
        if rec.policy_before == rec.policy_after {
            return Err(TrainingError::SamePolicy);
        }
        let sorted = rec.episodes.windows(2).all(|w| w[0].key() < w[1].key());
        if !sorted {
            return Err(TrainingError::BadRecord(
                "episodes not sorted or duplicated".to_owned(),
            ));
        }
        // The declared sets.
        let e: BTreeSet<u64> = b.eval_seeds.iter().copied().collect();
        let e2: BTreeSet<u64> = b.noise_seeds.iter().copied().collect();
        if e.len() != b.eval_seeds.len() || e2.len() != b.noise_seeds.len() {
            return Err(TrainingError::Seeds(
                "a repeated seed in E or E'".to_owned(),
            ));
        }
        if (e.len() as u64) < b.n_eval {
            return Err(TrainingError::Counts(format!(
                "|E| = {} under n_eval {}",
                e.len(),
                b.n_eval
            )));
        }
        if e2.len() != e.len() || !e.is_disjoint(&e2) {
            return Err(TrainingError::Seeds(
                "E' is not disjoint from E or |E'| != |E|".to_owned(),
            ));
        }
        let of = |r: EvalRole| -> Vec<&Episode> {
            rec.episodes.iter().filter(|ep| ep.role == r).collect()
        };
        let training = of(EvalRole::Training);
        if (training.len() as u64) < b.n_train {
            return Err(TrainingError::Counts(format!(
                "{} training episodes under n_train {}",
                training.len(),
                b.n_train
            )));
        }
        let declared: BTreeSet<u64> = (0..training.len())
            .map(|k| u32::try_from(k).map(|k| episode_seed(b.training_seed, k)))
            .collect::<Result<_, _>>()
            .map_err(|_| TrainingError::Counts("too many training episodes".to_owned()))?;
        let got: BTreeSet<u64> = training.iter().map(|ep| ep.seed).collect();
        if got != declared || got.len() != training.len() {
            return Err(TrainingError::Seeds(
                "the training seeds are not the declared rule's".to_owned(),
            ));
        }
        if !got.is_disjoint(&e) || !got.is_disjoint(&e2) {
            return Err(TrainingError::Seeds(
                "the training seeds overlap E or E'".to_owned(),
            ));
        }
        for (role, set) in [
            (EvalRole::Baseline, &e),
            (EvalRole::Control, &e),
            (EvalRole::Trained, &e),
            (EvalRole::NoiseFloor, &e2),
        ] {
            let seeds: Vec<u64> = of(role).iter().map(|ep| ep.seed).collect();
            if seeds.len() != set.len() || seeds.iter().copied().collect::<BTreeSet<_>>() != *set {
                return Err(TrainingError::Counts(format!(
                    "role {role:?} has not one episode per seed of its set"
                )));
            }
        }
        // Each episode, then the scores.
        let mut roles: [Vec<Decimal>; 4] = Default::default();
        let mut per_episode = Vec::new();
        for ep in &rec.episodes {
            let seen = self.check_episode(rec, ep, need_all)?;
            let k = match ep.role {
                EvalRole::Baseline => 0,
                EvalRole::Control => 1,
                EvalRole::Trained => 2,
                EvalRole::NoiseFloor => 3,
                _ => continue,
            };
            let (score, _, _) = seen
                .figures
                .ok_or_else(|| TrainingError::MissingEntry(hex(&ep.entry_id)))?;
            roles[k].push(score);
            per_episode.push((ep.entry_id, score));
        }
        let (means, nu, delta_learn, passed) = criterion(b, &roles).map_err(|e| match e {
            ScoreError::MLearn => {
                TrainingError::Evidence("m_learn under 2 or with more than 2 decimals".to_owned())
            }
            ScoreError::TooFew => TrainingError::Counts("too few evaluation episodes".to_owned()),
            ScoreError::Overflow => TrainingError::Evidence("overflow".to_owned()),
        })?;
        Ok(Scores {
            episodes: per_episode,
            means,
            nu,
            delta_learn,
            passed,
        })
    }

    /// The training record `id`, after the checks of 4.3 and 7 (its
    /// scores are not recomputed): what `xynthex bench row` reads the
    /// block of a benchmark row from (XM6-21a).
    ///
    /// # Errors
    ///
    /// A missing or invalid record, or an episode that fails its checks.
    pub fn training_record(&self, id: &str) -> Result<AnyTraining, VerifyError> {
        self.check_training(&self.training_dir(id), id, false)
    }

    /// The checks of a training record at `dir` named `id` (4.3, 7); with
    /// `scores`, its scores recomputed and compared (4.4; `--gate`).
    pub(crate) fn check_training(
        &self,
        dir: &Path,
        id: &str,
        scores: bool,
    ) -> Result<AnyTraining, VerifyError> {
        let p = format!("{TRAINING_DIR}/{id}");
        let present = names(dir).map_err(|e| fail(&p, e))?;
        if present != [TRAINING] {
            return Err(fail(&p, format!("files {present:?}, not [{TRAINING}]")));
        }
        let (rec, tid) = AnyTraining::from_file(
            &read(&dir.join(TRAINING)).map_err(|e| fail(format!("{p}/{TRAINING}"), e))?,
        )
        .map_err(|e| fail(format!("{p}/{TRAINING}"), e))?;
        if hex(&tid) != id {
            return Err(fail(&p, "the directory is not named by its training id"));
        }
        let retired: BTreeSet<String> = self.retired_lines()?.into_iter().map(|l| l.0).collect();
        if rec
            .episodes()
            .iter()
            .any(|ep| retired.contains(&hex(&ep.entry_id)))
        {
            return Err(fail(&p, "lists a retired entry"));
        }
        let recomputed = match &rec {
            AnyTraining::V1(r) => self.examine(r, false),
            AnyTraining::V2(r) => self.examine2(r, false),
        }
        .map_err(|e| fail(&p, e.to_string()))?;
        if scores && recomputed != *rec.scores() {
            return Err(fail(&p, "the scores do not recompute"));
        }
        Ok(rec)
    }

    /// The gate entries: the scenario entries and the evaluation episodes
    /// of the gate's training record, read without the checks.
    pub(crate) fn gate_entry_ids(&self) -> Result<Vec<String>, VerifyError> {
        let mut ids = Vec::new();
        for w in self.gate_lines()? {
            if w[0] == "scenario" {
                ids.push(w[2].clone());
            } else if w[0] == "benchmark" {
                // 12.7: every baseline entry, and with the store the gate
                // store entries.
                let rec = self
                    .read_benchmark(&w[1])
                    .map_err(|e| fail(GATE_FILE, e.to_string()))?;
                for r in &rec.rows {
                    for (_, v) in &r.baselines {
                        ids.extend(v.iter().map(|(_, e, _)| hex(e)));
                    }
                }
                if self.store.is_some() {
                    ids.extend(rec.store.iter().map(|(e, _)| hex(e)));
                }
            } else {
                let dir = self.training_dir(&w[1]);
                let (rec, _) = AnyTraining::from_file(
                    &read(&dir.join(TRAINING)).map_err(|e| fail(GATE_FILE, e))?,
                )
                .map_err(|e| fail(GATE_FILE, e))?;
                // Every episode of the gate's record, the training episodes
                // included (XM5-18; section 8); a format 2 record's training
                // episodes are gate store kinds, selected with the store or
                // when they are repository entries (12.6, 12.7).
                for ep in rec.episodes() {
                    let e = hex(&ep.entry_id);
                    let stored_kind = rec.v2().is_some() && ep.role == EvalRole::Training;
                    if !stored_kind
                        || self.store.is_some()
                        || fs::symlink_metadata(self.entry_dir(&e)).is_ok()
                    {
                        ids.push(e);
                    }
                }
            }
        }
        ids.sort();
        ids.dedup();
        Ok(ids)
    }

    /// The gate checks of section 8; returns the gate entries.
    pub(crate) fn verify_gate(&self) -> Result<Vec<String>, VerifyError> {
        self.verify_gate_report().map(|r| r.0)
    }

    /// The gate checks of section 8 and 12.5 to 12.7; returns the gate
    /// entries and the item 2 verdicts.
    pub(crate) fn verify_gate_report(&self) -> Result<(Vec<String>, GateReport), VerifyError> {
        let lines = self.gate_lines()?;
        if lines.is_empty() {
            return Err(fail(GATE_FILE, "the gate list is empty"));
        }
        let retired: BTreeSet<String> = self.retired_lines()?.into_iter().map(|l| l.0).collect();
        // 12.7: at most one benchmark line; its record recomputes (12.5).
        let benches: Vec<&String> = lines
            .iter()
            .filter(|w| w[0] == "benchmark")
            .map(|w| &w[1])
            .collect();
        if benches.len() > 1 {
            return Err(fail(GATE_FILE, "two benchmark lines"));
        }
        let mut report = GateReport { rows: Vec::new() };
        let mut named: Option<BTreeSet<String>> = None;
        if let Some(bid) = benches.first() {
            if retired.contains(*bid) {
                return Err(fail(GATE_FILE, format!("{bid} is retired")));
            }
            let rec = self.read_benchmark(bid)?;
            let mut six: BTreeSet<String> = rec.rows.iter().map(|r| hex(&r.training_id)).collect();
            six.insert(hex(&rec.feedback));
            named = Some(six);
        }
        let mut seen = BTreeSet::new();
        let mut trainings = 0;
        let mut lined: BTreeSet<String> = BTreeSet::new();
        for words in &lines {
            if words[0] == "benchmark" {
                continue;
            }
            if words[0] == "training" {
                trainings += 1;
                let id = &words[1];
                lined.insert(id.clone());
                let dir = self.training_dir(id);
                if fs::symlink_metadata(&dir).is_err() {
                    return Err(fail(GATE_FILE, format!("training record {id} is missing")));
                }
                let rec = self.check_training(&dir, id, true)?;
                if rec.v2().is_some() {
                    // 12.7: only the records the benchmark names; their
                    // checks are the benchmark's (12.5 item 7).
                    if !named.as_ref().is_some_and(|n| n.contains(id)) {
                        return Err(fail(
                            GATE_FILE,
                            format!(
                                "training line {id}: a format 2 record the benchmark does not name"
                            ),
                        ));
                    }
                    continue;
                }
                // Every episode of the gate's record is a repository entry
                // (section 8; XM5-18), so registry:reproduce replays all.
                for ep in rec.episodes() {
                    let e = hex(&ep.entry_id);
                    if retired.contains(&e) || fs::symlink_metadata(self.entry_dir(&e)).is_err() {
                        return Err(fail(
                            GATE_FILE,
                            format!(
                                "episode {e} of the gate's training record is not a repository entry"
                            ),
                        ));
                    }
                }
                // ADR 0016 section 7: the gate needs the criterion to hold.
                if !rec.scores().passed {
                    return Err(fail(
                        GATE_FILE,
                        format!("training record {id}: the criterion does not hold"),
                    ));
                }
                continue;
            }
            let (name, id) = (&words[1], &words[2]);
            if !seen.insert(name.clone()) {
                return Err(fail(GATE_FILE, format!("scenario `{name}` twice")));
            }
            let Some(expected) = self.gate_scenario_hash(name)? else {
                return Err(fail(GATE_FILE, format!("`{name}` is no library scenario")));
            };
            if retired.contains(id) {
                return Err(fail(GATE_FILE, format!("{id} is retired")));
            }
            let dir = self.entry_dir(id);
            if fs::symlink_metadata(&dir).is_err() {
                return Err(fail(GATE_FILE, format!("{id} is not a repository entry")));
            }
            let record = EntryRecord::from_file(&read(&dir.join(ENTRY)).map_err(|e| fail(id, e))?)
                .map_err(|e| fail(id, e))?;
            if record.tier == Tier::External {
                return Err(fail(GATE_FILE, format!("{id} has tier External")));
            }
            let (m, _) = Manifest::from_file(&read(&dir.join(MANIFEST)).map_err(|e| fail(id, e))?)
                .map_err(|e| fail(id, e.to_string()))?;
            let hash =
                xynthex_tape::identity::scenario_hash(&m).map_err(|e| fail(id, e.to_string()))?;
            if hash != expected {
                return Err(fail(
                    GATE_FILE,
                    format!("{id} is not the scenario `{name}`"),
                ));
            }
        }
        for name in self.gate_names() {
            if !seen.contains(&name) {
                return Err(fail(GATE_FILE, format!("no line for scenario `{name}`")));
            }
        }
        match (&named, trainings) {
            (None, 0) => return Err(fail(GATE_FILE, "the training line is missing")),
            (None, 1) => {}
            (None, _) => return Err(fail(GATE_FILE, "more than one training line")),
            (Some(n), _) => {
                if let Some(missing) = n.iter().find(|t| !lined.contains(*t)) {
                    return Err(fail(
                        GATE_FILE,
                        format!("no training line for {missing}, which the benchmark names"),
                    ));
                }
            }
        }
        // 12.5, after the lines of 12.7.
        if let Some(bid) = benches.first() {
            self.check_one_bench_per_scenario()
                .map_err(|e| fail(GATE_FILE, e.to_string()))?;
            let (_, r) = self
                .check_benchmark(bid)
                .map_err(|e| fail(format!("benchmark/{bid}"), e.to_string()))?;
            report = r;
        }
        Ok((self.gate_entry_ids()?, report))
    }

    // ------------------------------------------------------- add-training

    /// `add-training <dir>` (4.2): reads `<dir>/training-input.xm`, checks
    /// it, computes the scores, and writes `training/<training_id>/`.
    /// Returns the training id.
    ///
    /// # Errors
    ///
    /// A [`TrainingError`]; nothing is written.
    pub fn add_training(&self, dir: &Path) -> Result<String, TrainingError> {
        let _lock = self.write_lock().map_err(TrainingError::Registry)?;
        self.verify_structure()
            .map_err(|e| TrainingError::Registry(e.to_string()))?;
        if fs::symlink_metadata(dir.join(TRAINING_INPUT_2)).is_ok() {
            return self.add_training2(dir);
        }
        let bytes = read(&dir.join(TRAINING_INPUT)).map_err(TrainingError::BadRecord)?;
        let input = TrainingInput::from_file(&bytes).map_err(TrainingError::BadRecord)?;
        let training_ref = input
            .block
            .training_ref()
            .map_err(TrainingError::BadRecord)?;
        let mut episodes = input.episodes.clone();
        episodes.sort_by_key(Episode::key);
        let mut rec = TrainingRecord {
            format: crate::REGISTRY_FORMAT,
            training_block: input.block,
            training_ref,
            policy_before: input.policy_before,
            policy_after: input.policy_after,
            episodes,
            scores: Scores {
                episodes: Vec::new(),
                means: [Decimal::ZERO; 4],
                nu: Decimal::ZERO,
                delta_learn: Decimal::ZERO,
                passed: false,
            },
        };
        rec.scores = self.examine(&rec, true)?;
        let (file, tid) = rec.to_file().map_err(TrainingError::BadRecord)?;
        self.place_training(file, tid)
    }

    /// `add-training` of a trainer's output with a format 2 block (12.1).
    fn add_training2(&self, dir: &Path) -> Result<String, TrainingError> {
        let bytes = read(&dir.join(TRAINING_INPUT_2)).map_err(TrainingError::BadRecord)?;
        let input = TrainingInput2::from_file(&bytes).map_err(TrainingError::BadRecord)?;
        let training_ref = input
            .block
            .training_ref()
            .map_err(TrainingError::BadRecord)?;
        let mut episodes = input.episodes.clone();
        episodes.sort_by_key(Episode::key);
        let mut rec = TrainingRecord2 {
            format: TRAINING_FORMAT_2,
            training_block: input.block,
            training_ref,
            policy_before: input.policy_before,
            policy_after: input.policy_after,
            episodes,
            scores: Scores {
                episodes: Vec::new(),
                means: [Decimal::ZERO; 4],
                nu: Decimal::ZERO,
                delta_learn: Decimal::ZERO,
                passed: false,
            },
            aborted_unsealed: input.aborted_unsealed,
        };
        rec.scores = self.examine2(&rec, true)?;
        let (file, tid) = rec.to_file().map_err(TrainingError::BadRecord)?;
        self.place_training(file, tid)
    }

    /// Writes a training record through `.staging/`, verifies it, and
    /// renames it into place; an equal record already present is a no op.
    fn place_training(&self, file: Vec<u8>, tid: [u8; 32]) -> Result<String, TrainingError> {
        let id = hex(&tid);
        let target = self.training_dir(&id);
        if fs::symlink_metadata(&target).is_ok() {
            return if read(&target.join(TRAINING)).ok().as_ref() == Some(&file) {
                Ok(id)
            } else {
                Err(TrainingError::Exists(id))
            };
        }
        let staging_root = self.root.join(STAGING);
        let staged = staging_root.join(TRAINING_DIR).join(&id);
        let _ = fs::remove_dir_all(&staging_root);
        let cleanup = || {
            let _ = fs::remove_dir_all(&staging_root);
        };
        let write = || -> Result<(), String> {
            fs::create_dir_all(&staged).map_err(|e| io(&e))?;
            write_synced(&staged.join(TRAINING), &file)?;
            sync_dir(&staged)
        };
        if let Err(e) = write() {
            cleanup();
            return Err(TrainingError::Io(e));
        }
        if let Err(e) = self.check_training(&staged, &id, true) {
            cleanup();
            return Err(TrainingError::Registry(format!("the staged record: {e}")));
        }
        let parent = self.root.join(TRAINING_DIR);
        let moved = fs::create_dir_all(&parent)
            .and_then(|()| fs::rename(&staged, &target))
            .map_err(|e| io(&e))
            .and_then(|()| sync_dir(&parent));
        cleanup();
        moved.map_err(TrainingError::Io)?;
        Ok(id)
    }

    // -------------------------------------------------------------- retire

    /// `retire <entry_id> | <training_id>` (4.5). Returns the retired ids.
    ///
    /// The tombstones are written first, then the directories removed and
    /// the indexes rewritten. A retire cut in between leaves retired ids
    /// with directories, which `verify` refuses; a retry of the same id, or
    /// `repair`, completes it.
    ///
    /// # Errors
    ///
    /// A [`RetireError`]; nothing is written.
    pub fn retire(&self, id: &str) -> Result<Vec<String>, RetireError> {
        if !is_lower_hex_id(id) {
            return Err(RetireError::BadId(id.to_owned()));
        }
        let reg = |e: VerifyError| RetireError::Registry(e.to_string());
        let _lock = self.write_lock().map_err(RetireError::Registry)?;
        let mut retired: BTreeMap<String, String> =
            self.retired_lines().map_err(reg)?.into_iter().collect();
        if retired.contains_key(id) {
            // A half done retire of this id is completed; a done one refused.
            return if self.finish_retired().map_err(reg)? {
                self.verify_structure().map_err(reg)?;
                Ok(vec![id.to_owned()])
            } else {
                Err(RetireError::Retired(id.to_owned()))
            };
        }
        self.verify_structure().map_err(reg)?;
        let gate = self.gate_lines().map_err(reg)?;
        let gate_ids = self.gate_entry_ids().map_err(reg)?;
        if gate
            .iter()
            .any(|w| w.last().map(String::as_str) == Some(id))
            || gate_ids.iter().any(|g| g == id)
        {
            return Err(RetireError::Gate(id.to_owned()));
        }
        // 12.4: what a benchmark record lists is never retired; the record
        // itself, outside gate.txt, is retired alone.
        for b in self.benchmark_ids().map_err(reg)? {
            let rec = self.read_benchmark(&b).map_err(reg)?;
            if b == id {
                let commit = rec
                    .rows
                    .first()
                    .and_then(|r| r.baselines.first())
                    .and_then(|(_, v)| v.first())
                    .and_then(|(_, e, _)| {
                        let d = self.entry_dir(&hex(e));
                        EntryRecord::from_file(&read(&d.join(ENTRY)).ok()?).ok()
                    })
                    .map_or_else(|| "unknown".to_owned(), |r| r.git_commit);
                retired.insert(id.to_owned(), commit);
                let body: String = retired.iter().map(|(i, c)| format!("{i} {c}\n")).collect();
                let text = format!("{body}{}", retired_hash_line(body.as_bytes()));
                write_atomic(&self.root.join(RETIRED_FILE), text.as_bytes())
                    .map_err(RetireError::Io)?;
                self.finish_retired().map_err(reg)?;
                return Ok(vec![id.to_owned()]);
            }
            if rec.entry_ids().contains(id) || rec.training_ids().contains(id) {
                return Err(RetireError::ListedByBenchmark(id.to_owned(), b));
            }
        }
        let commit_of = |dir: &Path| -> Result<String, RetireError> {
            let r = EntryRecord::from_file(&read(&dir.join(ENTRY)).map_err(RetireError::Io)?)
                .map_err(RetireError::Registry)?;
            Ok(r.git_commit)
        };
        // Which training record lists each entry.
        let mut listed_by: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for t in self.training_ids().map_err(reg)? {
            let (rec, _) = AnyTraining::from_file(
                &read(&self.training_dir(&t).join(TRAINING)).map_err(RetireError::Io)?,
            )
            .map_err(RetireError::Registry)?;
            for ep in rec.episodes() {
                listed_by
                    .entry(hex(&ep.entry_id))
                    .or_default()
                    .push(t.clone());
            }
        }
        // (id, commit)
        let mut gone: Vec<(String, String)> = Vec::new();
        let tdir = self.training_dir(id);
        if fs::symlink_metadata(&tdir).is_ok() {
            let (rec, _) =
                AnyTraining::from_file(&read(&tdir.join(TRAINING)).map_err(RetireError::Io)?)
                    .map_err(RetireError::Registry)?;
            // 12.4: a benchmark row's attempt is never removed.
            if rec.bench().is_some() {
                return Err(RetireError::Bench(id.to_owned()));
            }
            for ep in rec.episodes() {
                let eid = hex(&ep.entry_id);
                if gate_ids.contains(&eid) {
                    return Err(RetireError::Gate(eid));
                }
                // An entry another record lists stays: refuse.
                if let Some(other) = listed_by
                    .get(&eid)
                    .and_then(|ts| ts.iter().find(|t| t.as_str() != id))
                {
                    return Err(RetireError::Listed(eid, other.clone()));
                }
                let Some((dir, _)) = self.locate(&eid) else {
                    return Err(if self.store.is_none() {
                        RetireError::NeedsStore(eid)
                    } else {
                        RetireError::Unknown(eid)
                    });
                };
                gone.push((eid, commit_of(&dir)?));
            }
            // The episodes are sorted by (role, seed, id): the first is the
            // lowest key.
            let commit = gone
                .first()
                .map_or_else(|| "unknown".to_owned(), |g| g.1.clone());
            gone.push((id.to_owned(), commit));
        } else {
            let Some((dir, _)) = self.locate(id) else {
                return Err(if self.store.is_none() {
                    RetireError::Unknown(format!("{id} (or a stored entry: give the store)"))
                } else {
                    RetireError::Unknown(id.to_owned())
                });
            };
            if let Some(t) = listed_by.get(id).and_then(|ts| ts.first()) {
                return Err(RetireError::Listed(id.to_owned(), t.clone()));
            }
            gone.push((id.to_owned(), commit_of(&dir)?));
        }
        for (g, commit) in &gone {
            if retired.insert(g.clone(), commit.clone()).is_some() {
                return Err(RetireError::Retired(g.clone()));
            }
        }
        let body: String = retired.iter().map(|(i, c)| format!("{i} {c}\n")).collect();
        let text = format!("{body}{}", retired_hash_line(body.as_bytes()));
        write_atomic(&self.root.join(RETIRED_FILE), text.as_bytes()).map_err(RetireError::Io)?;
        self.finish_retired().map_err(reg)?;
        Ok(gone.into_iter().map(|g| g.0).collect())
    }

    /// Removes every directory of a retired id (repository entry, stored
    /// entry with the store, training record), then rewrites the indexes
    /// and prunes the blobs: the second half of `retire`, which `repair`
    /// and a retry run after a cut. Returns whether anything was removed.
    pub(crate) fn finish_retired(&self) -> Result<bool, VerifyError> {
        let mut removed = false;
        for (id, _) in self.retired_lines()? {
            let mut dirs = vec![
                self.entry_dir(&id),
                self.training_dir(&id),
                self.benchmark_dir(&id),
            ];
            dirs.extend(self.stored_dir(&id));
            for d in dirs {
                if fs::symlink_metadata(&d).is_ok() {
                    fs::remove_dir_all(&d).map_err(|e| fail(&id, io(&e)))?;
                    removed = true;
                }
            }
        }
        if removed {
            self.write_index(&self.root)
                .map_err(|e| fail("index.txt", e))?;
            if let Some(store) = &self.store
                && fs::symlink_metadata(store).is_ok()
            {
                self.write_index(store)
                    .map_err(|e| fail("store/index.txt", e))?;
                crate::prune_blobs(store)?;
            }
        }
        Ok(removed)
    }
}
