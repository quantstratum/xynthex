//! `xynthex-bench`: the reference benchmark harness of DES-BENCH (X-M6
//! slice XM6-17c). It writes no tape: it builds what the runs and the
//! registry need, and `xynthex-cli` writes the runs.
//!
//! - [`member`]: a roster member of DES-BENCH 5 with its 8 points (5.1) and
//!   their hashes, from the options grids of the profile, as the training
//!   block declares it (`xynthex_registry::training2::Member`).
//! - [`baseline_params`], [`baseline_config`] and [`group`]: the baseline
//!   block, the R-FULL configuration and the benchmark group of one
//!   member, point, role and seed (DES-BENCH 10.1).
//!
//! The roster is the exact `Decimal` members only: `mm-as` is not in the
//! gate (the lead's decision for X-M6).

use rust_decimal::Decimal;
use xynthex_agents::options::OptionsMappingConfig;
use xynthex_registry::training2::{Member, POINTS, Params, point_hash};
use xynthex_scenarios::rfull::{RFullBaselines, RFullConfig, RFullControlled};
use xynthex_tape::manifest::{BenchmarkGroup, EvalRole};
use xynthex_types::xenc::SortedVec;

/// The market-maker-rs release the baselines come from.
pub const RELEASE: &str = "0.10.0";

/// The roster of the gate, in roster order: `none` and the exact members.
pub const GATE_ROSTER: [&str; 4] = ["none", "mm-grid", "mm-depth", "mm-adaptive"];

fn named(list: &[(&str, Decimal)]) -> Params {
    let mut v: Params = list.iter().map(|(n, d)| ((*n).to_owned(), *d)).collect();
    v.sort();
    v
}

/// The second smallest and second largest values of a grid.
fn second(grid: &[u64]) -> Result<(Decimal, Decimal), String> {
    if grid.len() < 4 {
        return Err("a grid of fewer than 4 values: its 2nd and 2nd last coincide".to_owned());
    }
    Ok((Decimal::from(grid[1]), Decimal::from(grid[grid.len() - 2])))
}

/// The roster member `id` (DES-BENCH 5 and 5.1): its 8 points, the first
/// tuned parameter varying slowest and the low level first, each with its
/// hash; its fixed parameters; `n_active` (4, DES-BENCH 4.2). Levels in
/// ticks and lots come from the profile's grids.
///
/// # Errors
///
/// An id outside [`GATE_ROSTER`], a grid too short for 5.1's levels.
pub fn member(id: &str, mapping: &OptionsMappingConfig) -> Result<Member, String> {
    let p = &mapping.profile;
    let offsets: Vec<u64> = p.bid_offsets_ticks.iter().map(|o| u64::from(*o)).collect();
    let (o2, o2l) = second(&offsets)?;
    let (_, s2l) = second(&p.sizes_lots)?;
    let s2 = Decimal::from(p.sizes_lots[1]);
    let smallest = Decimal::from(*p.sizes_lots.first().ok_or("an empty size grid")?);
    let widest = Decimal::from(*offsets.last().ok_or("an empty offset grid")?);
    let d = Decimal::from;
    let half = Decimal::new(5, 1);
    // (name, low, high) of the three tuned parameters, and the fixed ones.
    let (tuned, fixed): ([(&str, Decimal, Decimal); 3], Params) = match id {
        "none" => {
            return Ok(Member {
                id: id.to_owned(),
                release: RELEASE.to_owned(),
                points: Vec::new(),
                fixed: Vec::new(),
                n_active: 4,
            });
        }
        "mm-grid" => (
            [
                ("grid_spacing", o2, o2l),
                ("base_size", smallest, s2),
                ("max_position", d(4) * smallest, d(16) * smallest),
            ],
            named(&[("h_trig", d(1))]),
        ),
        "mm-depth" => (
            [
                // The low level binds on one lot books (DES-BENCH 5.1).
                ("target_depth", smallest, s2l * d(4)),
                ("max_exposure", d(4) * smallest, d(16) * smallest),
                ("h_trig", d(1), d(4)),
            ],
            Vec::new(),
        ),
        "mm-adaptive" => (
            [
                ("base_spread", o2, o2l),
                ("orderbook_sensitivity", half, d(1)),
                ("tradeflow_sensitivity", half, d(1)),
            ],
            named(&[("h_trig", d(1)), ("max_adjustment", widest)]),
        ),
        other => return Err(format!("`{other}` is not in the gate roster")),
    };
    let mut points = Vec::with_capacity(POINTS);
    for k in 0..POINTS {
        let level = |bit: usize, (_, lo, hi): (&str, Decimal, Decimal)| {
            if k >> bit & 1 == 0 { lo } else { hi }
        };
        let params = named(&[
            (tuned[0].0, level(2, tuned[0])),
            (tuned[1].0, level(1, tuned[1])),
            (tuned[2].0, level(0, tuned[2])),
        ]);
        let h = point_hash(&params).map_err(|e| e.to_string())?;
        points.push((params, h));
    }
    Ok(Member {
        id: id.to_owned(),
        release: RELEASE.to_owned(),
        points,
        fixed,
        n_active: 4,
    })
}

/// The parameters a baseline run of `member` at `point` records: the
/// point's tuned levels, the fixed ones and `n_active`, by name.
///
/// # Errors
///
/// A point outside the member's (any point for `none` but 0).
pub fn baseline_params(member: &Member, point: u8) -> Result<Params, String> {
    let mut out: Params = if member.id == "none" {
        if point != 0 {
            return Err("none has the one point 0".to_owned());
        }
        Vec::new()
    } else {
        member
            .points
            .get(usize::from(point))
            .ok_or_else(|| format!("{}: no point {point}", member.id))?
            .0
            .clone()
    };
    out.extend(member.fixed.iter().cloned());
    out.push(("n_active".to_owned(), Decimal::from(member.n_active)));
    out.sort();
    Ok(out)
}

/// The R-FULL configuration of a baseline run: `scenario` with seed `seed`,
/// `slots` (the controlled agents' slots, their step, latency and `think`)
/// and the baseline block of `member` at `point`, acting at `max_steps`
/// decisions as the policy (DES-BENCH 10.1).
///
/// # Errors
///
/// As [`baseline_params`], and a configuration that does not validate.
pub fn baseline_config(
    scenario: &RFullConfig,
    slots: RFullControlled,
    member: &Member,
    point: u8,
    max_commands: u64,
    max_steps: u64,
    seed: u64,
) -> Result<RFullConfig, String> {
    let cfg = RFullConfig {
        seed,
        controlled: Some(slots),
        baselines: Some(RFullBaselines {
            roster: member.id.clone(),
            params: baseline_params(member, point)?,
            max_commands,
            max_steps,
            initial: Vec::new(),
        }),
        ..scenario.clone()
    };
    cfg.validate()?;
    Ok(cfg)
}

/// The benchmark group of a baseline (`EvalRole::Baseline`, on `E_s`) or
/// tuning (`EvalRole::Tuning`, on `U_s`) run of `member` at `point` for the
/// training block `training_ref` (DES-BENCH 10.1): the point's hash (zero
/// for `none`), the fixed parameters with `n_active`, `step_ns` and
/// `max_steps` (12.5 item 4), the slots, and the options mapping profile's
/// `SpecId`.
///
/// # Errors
///
/// A role other than `Baseline` or `Tuning`, a point outside the member's.
pub fn group(
    role: EvalRole,
    training_ref: [u8; 32],
    member: &Member,
    point: u8,
    slots: &RFullControlled,
    max_steps: u64,
    mapping: &OptionsMappingConfig,
) -> Result<BenchmarkGroup, String> {
    if !matches!(role, EvalRole::Baseline | EvalRole::Tuning) {
        return Err("a benchmark group is Baseline or Tuning".to_owned());
    }
    let point_hash = if member.id == "none" {
        [0; 32]
    } else {
        member
            .points
            .get(usize::from(point))
            .ok_or_else(|| format!("{}: no point {point}", member.id))?
            .1
    };
    let mut fixed = member.fixed.clone();
    fixed.push(("n_active".to_owned(), Decimal::from(member.n_active)));
    fixed.push(("step_ns".to_owned(), Decimal::from(slots.step.0)));
    fixed.push(("max_steps".to_owned(), Decimal::from(max_steps)));
    fixed.sort();
    Ok(BenchmarkGroup {
        role,
        training_ref,
        baseline: member.id.clone(),
        point,
        point_hash,
        fixed: SortedVec::new(fixed).map_err(|e| format!("{e:?}"))?,
        agents: slots.agents().iter().map(|(a, c)| (a.0, c.0)).collect(),
        spec_id: xynthex_agents::options::spec_id_text(&mapping.profile)?,
    })
}

/// The library scenario `name` of DES-SCEN 7 with seed `seed`.
#[must_use]
pub fn scenario(name: &str, seed: u64) -> Option<RFullConfig> {
    Some(match name {
        "jump-crash" => RFullConfig::jump_crash(seed),
        "vol-spike" => RFullConfig::vol_spike(seed),
        "funding-squeeze" => RFullConfig::funding_squeeze(seed),
        "expiry-pinning" => RFullConfig::expiry_pinning(seed),
        "liquidity-withdrawal" => RFullConfig::liquidity_withdrawal(seed),
        _ => return None,
    })
}

/// The two slots of a benchmark run (DES-BENCH 3, 4.1): `A = 2` agents
/// from `CONTROLLED_FIRST` with the controlled agents' descriptor
/// (`kind`, `crate_name`, `version`, `think`) and `step_ns = 1 s`
/// (DES-MARL 5).
#[must_use]
pub fn slots(
    kind: &str,
    crate_name: &str,
    version: &str,
    think: xynthex_types::SimDuration,
) -> RFullControlled {
    RFullControlled {
        count: 2,
        kind: kind.to_owned(),
        crate_name: crate_name.to_owned(),
        version: version.to_owned(),
        think,
        step: xynthex_types::SimDuration(1_000_000_000),
        decision_offset: xynthex_scenarios::rfull::LIBRARY_DECISION_OFFSET,
    }
}

fn hex(b: &[u8; 32]) -> String {
    use std::fmt::Write as _;
    b.iter().fold(String::with_capacity(64), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

/// A score in millionths as a decimal with 6 places.
fn units(m: i128) -> String {
    Decimal::try_from_i128_with_scale(m, 6).map_or_else(|_| format!("{m}e-6"), |d| d.to_string())
}

/// The result table of DES-BENCH 9 as text, from the benchmark record
/// `record_id` alone. Every aggregate names the record and the entries it
/// sums; a number no entry carries is not printed. Beside each entry, the
/// DES-METRICS figures of its summary per slot account, from `figures`
/// (the registry's `summary.xr` of the entry, through [`entry_figures`]). The `xenc` form that
/// `verify --gate` compares is the record's `table_hash`.
#[must_use]
pub fn render(
    record: &xynthex_registry::bench::BenchmarkRecord,
    record_id: &str,
    figures: &dyn Fn(&[u8; 32]) -> Option<Vec<AccountFigures>>,
) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(out, "benchmark record {record_id}");
    for row in &record.rows {
        let f = &row.figures;
        let _ = writeln!(
            out,
            "\n{}  controlled {}  in process {}  training {}",
            row.scenario,
            hex(&row.controlled_hash),
            hex(&row.in_process_hash),
            hex(&row.training_id)
        );
        for (member, runs) in &row.baselines {
            let point = row
                .tuning
                .iter()
                .find(|(m, _, _)| m == member)
                .map_or_else(|| "-".to_owned(), |(_, _, p)| p.to_string());
            let sum: Decimal = runs.iter().map(|(_, _, s)| *s).sum();
            let n = Decimal::from(runs.len().max(1));
            let _ = writeln!(
                out,
                "  baseline {member}  point {point}  sum {sum}  mean {}  entries {}",
                (sum / n).round_dp(6),
                runs.iter()
                    .map(|(seed, id, _)| format!("{seed}:{}", hex(id)))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            for (seed, id, _) in runs {
                for f in figures(id).unwrap_or_default() {
                    let _ = writeln!(out, "    {seed}:{} {f}", hex(id));
                }
            }
        }
        let _ = writeln!(
            out,
            "  control  E_s {}  E'_s {}\n  trained  E_s {}\n  margin   best {}  d {}  SD {}  T>0 {}  noise floor {}  paired {}  learned {}  verdict {}",
            units(f.s),
            units(f.s2),
            units(f.t),
            f.best,
            units(f.d),
            units(f.sd),
            f.positive,
            f.noise_floor,
            f.paired,
            f.learned,
            if f.passed { "pass" } else { "fail" }
        );
    }
    let _ = writeln!(out, "\ntable {}", hex(&record.table_hash));
    out
}

/// The DES-METRICS figures of one slot account of an entry's summary
/// (DES-BENCH 9): the PnL decomposition of all its lanes, the adverse
/// selection at the first horizon (signed markout over all fills), the fill
/// ratio by count, and the largest parity deviation of the run's chains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountFigures {
    /// The account.
    pub account: u32,
    /// `account.net`.
    pub net: Decimal,
    /// Spread capture.
    pub spread_capture: Decimal,
    /// Inventory.
    pub inventory: Decimal,
    /// Quote and base fees.
    pub fees: Decimal,
    /// Funding.
    pub funding: Decimal,
    /// The signed markout at the first horizon, all fills, if measured.
    pub markout: Option<Decimal>,
    /// The fill ratio by count, if any order was offered.
    pub fill_ratio: Option<Decimal>,
    /// The largest `|d_K|` over the parity chains, if any.
    pub parity: Option<Decimal>,
}

impl std::fmt::Display for AccountFigures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let o = |v: Option<Decimal>| v.map_or_else(|| "-".to_owned(), |d| d.to_string());
        write!(
            f,
            "account {}: net {} spread {} inventory {} fees {} funding {} markout {} fill ratio {} parity {}",
            self.account,
            self.net,
            self.spread_capture,
            self.inventory,
            self.fees,
            self.funding,
            o(self.markout),
            o(self.fill_ratio),
            o(self.parity)
        )
    }
}

/// The figures of each account of an entry's `summary.xr`.
///
/// # Errors
///
/// A summary that does not read.
pub fn entry_figures(summary: &[u8]) -> Result<Vec<AccountFigures>, String> {
    let (accounts, parity) =
        xynthex_metrics::results::read_summary_frames(summary).map_err(|e| e.to_string())?;
    let parity = parity
        .iter()
        .flat_map(|p| p.strikes.iter().map(|s| s.max_deviation))
        .max();
    Ok(accounts
        .iter()
        .map(|a| {
            let all = &a.totals[2];
            let at = &all.attribution;
            AccountFigures {
                account: a.account.0,
                net: a.net,
                spread_capture: at.spread_capture,
                inventory: at.inventory,
                fees: at.quote_fees + at.base_fees,
                funding: at.funding,
                markout: a.quality.first().and_then(|q| q.sides[0].signed_markout),
                fill_ratio: all.orders.ratio_by_count,
                parity,
            }
        })
        .collect())
}

/// The library scenarios of the benchmark (DES-SCEN 7), the rows' names.
pub const SCENARIOS: [&str; 5] = [
    "expiry-pinning",
    "funding-squeeze",
    "jump-crash",
    "liquidity-withdrawal",
    "vol-spike",
];

/// The scenario bindings of the benchmark rows (DES-REG 12.5 items 1 and
/// 4): per name, the seed free lockstep scenario hash of its controlled
/// runs on `slots`, and the in process hash of its baseline runs on the
/// same slots.
///
/// # Errors
///
/// A configuration that does not hash.
pub fn bindings(slots: &RFullControlled) -> Result<xynthex_registry::bench::Bindings, String> {
    use xynthex_scenarios::run_files::{
        baseline_scenario_hash_of, fingerprint_input, lockstep_rfull_scenario_hash,
    };
    let mut out = xynthex_registry::bench::Bindings::new();
    for name in SCENARIOS {
        let s = scenario(name, 0).ok_or("a library scenario")?;
        let lockstep = RFullConfig {
            controlled: Some(slots.clone()),
            ..s.clone()
        };
        let controlled = lockstep_rfull_scenario_hash(&lockstep, fingerprint_input())
            .map_err(|e| format!("{e:?}"))?;
        let in_process =
            baseline_scenario_hash_of(&s, slots.clone()).map_err(|e| format!("{e:?}"))?;
        out.insert(name.to_owned(), (controlled, in_process));
    }
    Ok(out)
}

/// The score of the R-FULL benchmark rows (DES-BENCH 3 as amended by
/// XM6-17d): `account.trading_net`, the slot's `account.net` less the
/// revaluation of its `t_0` endowment at the scenario's marks (the net of
/// the spot lane, on which no slot may fill), so every fill counts.
pub const SCORE: &str = "account.trading_net";
