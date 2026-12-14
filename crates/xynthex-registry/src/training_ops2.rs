//! The checks of a training record with a format 2 block
//! (`docs/design/registry.md` 7 and 12.1, XM6-25): the seed rules of ADR
//! 0016 16.3, several slot accounts read from `summary.xr`, the training
//! episode accounting of 12.5 item 2, and the scores.

use std::collections::{BTreeMap, BTreeSet};
use xynthex_metrics::results::read_summary;
use xynthex_tape::manifest::{EvalRole, LockstepEnd, Manifest};
use xynthex_tape::run::MANIFEST;
use xynthex_types::Decimal;

use crate::record::{EntryRecord, Form, hex};
use crate::training::{Episode, ScoreError, Scores, criterion_of, micros};
use crate::training_ops::TrainingError;
use crate::training2::{TrainingRecord2, is_eval2};
use crate::{ENTRY, Registry, SUMMARY, read, role_of};

/// What the check of one format 2 episode found.
pub(crate) struct Seen2 {
    /// The summed score, when the entry was read.
    pub score: Option<Decimal>,
    /// Whether it ended `Abandoned`, when the entry was read.
    pub abandoned: Option<bool>,
}

/// The score of an entry's summary under a format 2 block: the metric of
/// each slot account, each rounded half to even to 6 decimals and scaled by
/// `10^6`, summed in checked `i128` (12.1; DES-BENCH 6). An account with no
/// frame (no activity) scores 0. With `evidence`, `n_act` and `n_fill` must
/// hold on each slot account. The metric is `account.net`,
/// `account.ledger_net` or `account.trading_net` (XM6-17d): the account's
/// net less the net of its endowment's lanes (`endowment`, the spot
/// instruments of the run's listing: its base is the only endowment a lane
/// holds), which is the endowment's revaluation `q_0 * (m_end - m_0)` as long
/// as the account made no fill there; an account with a fill on an endowment
/// lane is refused, so the score is never the lane rule's approximation.
///
/// # Errors
///
/// Why the summary cannot be scored, or the evidence that fails.
pub fn summary_score(
    bytes: &[u8],
    accounts: &[u32],
    score: &str,
    evidence: Option<(u64, u64)>,
    endowment: &[u32],
) -> Result<Decimal, String> {
    let sums = read_summary(bytes).map_err(|e| e.to_string())?;
    // The endowment's revaluation, per account (account.trading_net): the
    // net of its endowment lanes, none of which it may have filled on.
    let mut held: std::collections::BTreeMap<u32, Decimal> = std::collections::BTreeMap::new();
    if score == "account.trading_net" {
        if endowment.is_empty() {
            return Err("account.trading_net: the run lists no endowment lane".to_owned());
        }
        let (frames, _) =
            xynthex_metrics::results::read_summary_frames(bytes).map_err(|e| e.to_string())?;
        for a in &frames {
            let mut v = Decimal::ZERO;
            for l in a
                .lanes
                .iter()
                .filter(|l| endowment.contains(&l.instrument.0))
            {
                if l.fills > 0 {
                    return Err(format!(
                        "account {}: fills on its endowment lane {}: account.trading_net is undefined",
                        a.account.0, l.instrument.0
                    ));
                }
                v += l.attribution.net;
            }
            held.insert(a.account.0, v);
        }
    }
    let mut total: i128 = 0;
    for acc in accounts {
        let a = sums.iter().find(|s| s.account.0 == *acc);
        let (v, orders, fills) = a.map_or((Decimal::ZERO, 0, 0), |a| {
            let v = match score {
                "account.ledger_net" => a.ledger_net,
                "account.trading_net" => {
                    a.net_pnl - held.get(acc).copied().unwrap_or(Decimal::ZERO)
                }
                _ => a.net_pnl,
            };
            (v, a.orders, a.fills)
        });
        if let Some((n_act, n_fill)) = evidence
            && (orders < n_act || fills < n_fill)
        {
            return Err(format!(
                "account {acc}: {orders} orders and {fills} fills, under n_act {n_act} or n_fill {n_fill}"
            ));
        }
        total = micros(v)
            .and_then(|m| total.checked_add(m))
            .ok_or_else(|| "overflow".to_owned())?;
    }
    Decimal::try_from_i128_with_scale(total, 6).map_err(|_| "overflow".to_owned())
}

impl Registry {
    /// Checks one episode of a format 2 record (2.3, 7, 12.1, 12.3) and
    /// reads its summed score. A stored entry without the store is
    /// unchecked unless `need_all`.
    fn check_episode2(
        &self,
        rec: &TrainingRecord2,
        ep: &Episode,
        need_all: bool,
    ) -> Result<Seen2, TrainingError> {
        let id = hex(&ep.entry_id);
        let b = &rec.training_block;
        let mismatch = |why: &str| TrainingError::Mismatch(format!("{id}: {why}"));
        if !(ep.role == EvalRole::Training || is_eval2(ep.role)) {
            return Err(mismatch(&format!(
                "role {:?} in a record with a format 2 block",
                ep.role
            )));
        }
        let Some((dir, in_repo)) = self.locate(&id) else {
            if need_all || is_eval2(ep.role) || self.store.is_some() {
                return Err(TrainingError::MissingEntry(id));
            }
            return Ok(Seen2 {
                score: None,
                abandoned: None,
            });
        };
        if is_eval2(ep.role) && !in_repo {
            return Err(TrainingError::Evaluation(format!(
                "{id} is not a repository entry"
            )));
        }
        let record = EntryRecord::from_file(&read(&dir.join(ENTRY)).map_err(|e| mismatch(&e))?)
            .map_err(|e| mismatch(&e))?;
        if record.form != Form::Episode {
            return Err(mismatch(&format!(
                "form {}, a format 2 training block lists episode entries",
                record.form.name()
            )));
        }
        let (manifest, _) =
            Manifest::from_file(&read(&dir.join(MANIFEST)).map_err(|e| mismatch(&e))?)
                .map_err(|e| mismatch(&e.to_string()))?;
        let scenario = xynthex_tape::identity::scenario_hash(&manifest)
            .map_err(|e| mismatch(&e.to_string()))?;
        if scenario != b.scenario_hash {
            return Err(mismatch("the scenario hash is not the block's"));
        }
        let (role, training_ref, policy) = role_of(&manifest);
        let want = match ep.role {
            EvalRole::Control | EvalRole::NoiseFloor => Some(rec.policy_before),
            EvalRole::Trained => Some(rec.policy_after),
            _ => None,
        };
        let policy_ok =
            policy.len() == b.agents.len() && want.is_none_or(|w| policy.iter().all(|p| *p == w));
        if role != ep.role
            || training_ref != Some(rec.training_ref)
            || !policy_ok
            || manifest.run.seed != ep.seed
        {
            return Err(mismatch(
                "role, training_ref, policy_hash or seed differs from the record",
            ));
        }
        let controlled: Option<BTreeSet<(u32, u32)>> =
            xynthex_scenarios::run_files::controlled_accounts(&manifest)
                .map(|c| c.iter().map(|(id, a)| (*id, a.0)).collect());
        let declared: BTreeSet<(u32, u32)> = b.agents.iter().copied().collect();
        if controlled.as_ref() != Some(&declared) {
            return Err(mismatch("the slot agents and accounts are not the block's"));
        }
        let abandoned = manifest
            .results
            .as_ref()
            .and_then(|r| r.lockstep.as_ref())
            .is_some_and(|l| l.end == Some(LockstepEnd::Abandoned));
        if abandoned && is_eval2(ep.role) {
            return Err(TrainingError::Evaluation(format!("{id} ended Abandoned")));
        }
        let summary = read(&dir.join(SUMMARY)).map_err(TrainingError::Evidence)?;
        // An Abandoned training episode is exempt from n_act and n_fill.
        let evidence = (!abandoned).then_some((b.n_act, b.n_fill));
        let score = summary_score(
            &summary,
            &b.accounts(),
            &b.score,
            evidence,
            &endowment_lanes(&manifest),
        )
        .map_err(|e| TrainingError::Evidence(format!("{id}: {e}")))?;
        Ok(Seen2 {
            score: Some(score),
            abandoned: Some(abandoned),
        })
    }

    /// The checks of section 7 and 12.1 on a record with a format 2 block,
    /// and its scores recomputed from the summaries of its evaluation
    /// episodes.
    pub(crate) fn examine2(
        &self,
        rec: &TrainingRecord2,
        need_all: bool,
    ) -> Result<Scores, TrainingError> {
        let b = &rec.training_block;
        b.validate().map_err(|e| {
            if e.starts_with("seeds") {
                TrainingError::Seeds(e)
            } else {
                TrainingError::BadRecord(e)
            }
        })?;
        if rec.training_ref != b.training_ref().map_err(TrainingError::BadRecord)? {
            return Err(TrainingError::BadRecord(
                "training_ref does not recompute".to_owned(),
            ));
        }
        if rec.policy_before == rec.policy_after {
            return Err(TrainingError::SamePolicy);
        }
        if !rec.episodes.windows(2).all(|w| w[0].key() < w[1].key()) {
            return Err(TrainingError::BadRecord(
                "episodes not sorted or duplicated".to_owned(),
            ));
        }
        let e: BTreeSet<u64> = b.eval_seeds.iter().copied().collect();
        let e2: BTreeSet<u64> = b.noise_seeds.iter().copied().collect();
        if (e.len() as u64) < b.n_eval {
            return Err(TrainingError::Counts(format!(
                "|E| = {} under n_eval {}",
                e.len(),
                b.n_eval
            )));
        }
        if e2.len() != e.len() {
            return Err(TrainingError::Seeds("|E'| != |E|".to_owned()));
        }
        // The training seeds: each the seed of its (instance, episode_index).
        let rule: BTreeMap<u64, (u32, u32)> = b
            .training_seeds()
            .into_iter()
            .map(|(s, i, k)| (s, (i, k)))
            .collect();
        let training: Vec<&Episode> = rec
            .episodes
            .iter()
            .filter(|ep| ep.role == EvalRole::Training)
            .collect();
        let mut per_instance: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for ep in &training {
            let Some((i, k)) = rule.get(&ep.seed) else {
                return Err(TrainingError::Seeds(format!(
                    "training seed {} is not the seed of any (instance, episode_index)",
                    ep.seed
                )));
            };
            if !per_instance.entry(*i).or_default().insert(*k) {
                return Err(TrainingError::Seeds(format!(
                    "training seed {} twice",
                    ep.seed
                )));
            }
        }
        let budget = u64::from(b.instances) * u64::from(b.episodes_per_instance);
        if (training.len() as u64).saturating_add(rec.aborted_unsealed) > budget {
            return Err(TrainingError::Counts(
                "training episodes and aborted_unsealed above instances * episodes_per_instance"
                    .to_owned(),
            ));
        }
        // Per instance, the indexes present form a prefix from 0 whose gaps,
        // summed over the run, are at most aborted_unsealed.
        let mut gaps = 0u64;
        let mut reached = false;
        for i in 0..b.instances {
            let ks = per_instance.get(&i).cloned().unwrap_or_default();
            let top = ks.last().map_or(0, |k| k + 1);
            gaps += u64::from(top) - ks.len() as u64;
            reached |= top == b.episodes_per_instance;
        }
        if gaps > rec.aborted_unsealed {
            return Err(TrainingError::Counts(format!(
                "{gaps} missing training episodes, aborted_unsealed {}",
                rec.aborted_unsealed
            )));
        }
        if !reached {
            return Err(TrainingError::Counts(
                "no instance reached episodes_per_instance".to_owned(),
            ));
        }
        for (role, set) in [
            (EvalRole::Control, &e),
            (EvalRole::Trained, &e),
            (EvalRole::NoiseFloor, &e2),
        ] {
            let seeds: Vec<u64> = rec
                .episodes
                .iter()
                .filter(|ep| ep.role == role)
                .map(|ep| ep.seed)
                .collect();
            if seeds.len() != set.len() || seeds.iter().copied().collect::<BTreeSet<_>>() != *set {
                return Err(TrainingError::Counts(format!(
                    "role {role:?} has not one episode per seed of its set"
                )));
            }
        }
        // Each episode, then the scores.
        let mut roles: [Vec<Decimal>; 4] = Default::default();
        let mut per_episode = Vec::new();
        let mut sealed = 0u64;
        let mut all_read = true;
        for ep in &rec.episodes {
            let seen = self.check_episode2(rec, ep, need_all)?;
            match seen.abandoned {
                Some(false) if ep.role == EvalRole::Training => sealed += 1,
                None => all_read = false,
                _ => {}
            }
            let k = match ep.role {
                EvalRole::Control => 1,
                EvalRole::Trained => 2,
                EvalRole::NoiseFloor => 3,
                _ => continue,
            };
            let score = seen
                .score
                .ok_or_else(|| TrainingError::MissingEntry(hex(&ep.entry_id)))?;
            roles[k].push(score);
            per_episode.push((ep.entry_id, score));
        }
        // Not Abandoned at least n_train: counted where every training
        // entry was read (the store given, or add-training).
        if all_read && sealed < b.n_train {
            return Err(TrainingError::Counts(format!(
                "{sealed} training episodes not Abandoned, under n_train {}",
                b.n_train
            )));
        }
        let (means, nu, delta_learn, passed) = criterion_of(b.m_learn, b.direction, &roles)
            .map_err(|e| match e {
                ScoreError::MLearn => TrainingError::Evidence(
                    "m_learn under 2 or with more than 2 decimals".to_owned(),
                ),
                ScoreError::TooFew => {
                    TrainingError::Counts("too few evaluation episodes".to_owned())
                }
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
}

/// The lanes an account's endowment is held on (XM6-17d): the spot
/// instruments of the run's listing at `t_0` (its base; its cash is on no
/// lane). Empty for a manifest whose configuration does not read.
#[must_use]
pub fn endowment_lanes(m: &Manifest) -> Vec<u32> {
    use xynthex_types::InstrumentKind;
    let spot = |specs: Vec<xynthex_types::ValidatedSpec>| -> Vec<u32> {
        specs
            .iter()
            .filter(|s| s.spec().kind == InstrumentKind::Spot)
            .map(|s| s.spec().id.0)
            .collect()
    };
    if xynthex_scenarios::run_files::is_rfull(m) {
        xynthex_scenarios::run_files::rfull_config_of(m).map_or_else(
            |_| Vec::new(),
            |c| {
                spot(
                    xynthex_scenarios::rfull::initial_listing(&c)
                        .into_iter()
                        .map(|(s, _)| s)
                        .collect(),
                )
            },
        )
    } else {
        vec![xynthex_scenarios::rm2::SPOT_ID.0]
    }
}
