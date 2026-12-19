//! The market profile of the `serve` presets (XM8-26): the option marks
//! of [`MarketProfile::LIQUID`] are free of static arbitrage on every chain
//! the preset lists, in a run and over the forwards a run can reach, and a
//! run with the profile (fundamental block version 12, or 14 with the
//! funding on the epoch grid of the `serve` presets) replays and
//! re-simulates to its hashes.

use std::collections::BTreeMap;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::{Afap, HubGone, HubSink, RunResults, Trace};
use xynthex_kernels::b76::undiscounted;
use xynthex_scenarios::rfull::{
    MarketProfile, RFullConfig, initial_listing, run_with_hub, run_with_mode,
};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::run_files::{fingerprint_input, replay_any, resim, write_rfull_run};
use xynthex_types::{InstrumentKind, OptionRight, SimTime};

#[path = "support/mod.rs"]
mod support;

const NS_PER_YEAR: f64 = 31_536_000_000_000_000.0;

fn f(d: xynthex_types::Decimal) -> f64 {
    d.to_string().parse().unwrap()
}

/// The checks of one chain side, strikes ascending: a call's price does
/// not rise with the strike, a put's does not fall, and every discrete
/// butterfly (with the strikes' own spacing) is not negative. `tol` is
/// the price rounding.
fn static_arbitrage(call: bool, chain: &[(f64, f64)], tol: f64) -> Vec<String> {
    let mut bad = Vec::new();
    for w in chain.windows(2) {
        let ((k0, p0), (k1, p1)) = (w[0], w[1]);
        if (call && p1 > p0 + tol) || (!call && p1 < p0 - tol) {
            bad.push(format!("monotone {k0} {p0} -> {k1} {p1}"));
        }
    }
    for w in chain.windows(3) {
        let ((k0, p0), (k1, p1), (k2, p2)) = (w[0], w[1], w[2]);
        // The price at k1 is at most the chord between k0 and k2.
        let chord = p0 + (p2 - p0) * (k1 - k0) / (k2 - k0);
        if p1 > chord + tol {
            bad.push(format!("butterfly at {k1}: {p1} > {chord}"));
        }
    }
    bad
}

/// The factor of the `fundamental` surface (ECON 6.6), unclamped.
fn factor(m: &MarketProfile, k: f64) -> f64 {
    1.0 + f(m.vol.a) * k + f(m.vol.c) * k * k
}

/// Over the strikes and expiries `seconds` lists and forwards from 0.6 to
/// 1.6 times the start, a whole run's reach: the factor stays strictly
/// inside `[f_min, f_max]` (the clamp never kinks a listed chain), every
/// chain is monotone and convex, and the total variance at fixed forward
/// moneyness increases with the expiry (no calendar arbitrage).
#[test]
fn the_liquid_surface_is_free_of_static_arbitrage_on_every_listed_chain() {
    let m = MarketProfile::LIQUID;
    let cfg = RFullConfig::seconds(7, 1).with_market(m);
    let mut chains: BTreeMap<SimTime, Vec<f64>> = BTreeMap::new();
    for (spec, _) in initial_listing(&cfg) {
        let s = spec.spec();
        if let (InstrumentKind::Option { strike, right }, Some(d)) = (s.kind, s.dated)
            && right == OptionRight::Call
        {
            chains.entry(d.expiry).or_default().push(strike as f64);
        }
    }
    assert!(chains.len() >= 8, "{} expiries", chains.len());
    let (sb, beta, tau_ref) = (
        f(m.vol.sigma_base),
        f(m.vol.beta),
        m.vol.tau_ref.0 as f64 / NS_PER_YEAR,
    );
    let (f_min, f_max) = (f(m.vol.f_min), f(m.vol.f_max));
    let mut bad = Vec::new();
    for fw in [600.0, 700.0, 850.0, 1000.0, 1200.0, 1400.0, 1600.0] {
        let mut previous: Option<Vec<f64>> = None;
        for (expiry, strikes) in &chains {
            let mut strikes = strikes.clone();
            strikes.sort_by(f64::total_cmp);
            let tau = (expiry.0 - cfg.start.0) as f64 / NS_PER_YEAR;
            let atm = sb * (tau / tau_ref).powf(beta);
            for &k in &strikes {
                let x = factor(&m, (k / fw).ln());
                assert!(
                    x > f_min && x < f_max,
                    "F {fw} K {k}: factor {x} at the clamp"
                );
            }
            for call in [true, false] {
                let chain: Vec<(f64, f64)> = strikes
                    .iter()
                    .map(|&k| {
                        let s = atm * factor(&m, (k / fw).ln());
                        let (c, p) = undiscounted(fw, k, s, tau);
                        (k, if call { c } else { p })
                    })
                    .collect();
                for b in static_arbitrage(call, &chain, 1e-9) {
                    bad.push(format!("F {fw} tau {tau:.4} call {call}: {b}"));
                }
            }
            let w: Vec<f64> = [-1.0, -0.5, -0.2, 0.0, 0.2, 0.5]
                .iter()
                .map(|&k| (atm * factor(&m, k)).powi(2) * tau)
                .collect();
            if let Some(p) = &previous {
                for (a, b) in p.iter().zip(&w) {
                    if b < a {
                        bad.push(format!("calendar at F {fw} tau {tau:.4}: {b} < {a}"));
                    }
                }
            }
            previous = Some(w);
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The latest published option marks by expiry and right.
#[derive(Default)]
struct Marks {
    options: BTreeMap<xynthex_types::InstrumentId, (SimTime, bool, f64)>,
    marks: BTreeMap<xynthex_types::InstrumentId, f64>,
    bad: Vec<String>,
    checked: u32,
}

impl Marks {
    fn check(&mut self, t: SimTime) {
        let mut chains: BTreeMap<(SimTime, bool), Vec<(f64, f64)>> = BTreeMap::new();
        for (id, (expiry, call, strike)) in &self.options {
            if let Some(m) = self.marks.get(id) {
                chains
                    .entry((*expiry, *call))
                    .or_default()
                    .push((*strike, *m));
            }
        }
        for ((expiry, call), mut chain) in chains {
            chain.sort_by(|a, b| a.0.total_cmp(&b.0));
            // Published marks are rounded to the option's decimals.
            for b in static_arbitrage(call, &chain, 1e-6) {
                self.bad
                    .push(format!("t {} expiry {} call {call}: {b}", t.0, expiry.0));
            }
            self.checked += 1;
        }
    }
}

impl HubSink<Out> for Marks {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        let mut marked = false;
        for Out(o) in outputs {
            match o {
                VenueOutput::Listed(spec, _, _) => {
                    let s = spec.spec();
                    if let (InstrumentKind::Option { strike, right }, Some(d)) = (s.kind, s.dated) {
                        self.options
                            .insert(s.id, (d.expiry, right == OptionRight::Call, strike as f64));
                    }
                }
                VenueOutput::Mark(m) if self.options.contains_key(&m.instrument) => {
                    self.marks.insert(m.instrument, f(m.value));
                    marked = true;
                }
                _ => {}
            }
        }
        if marked {
            self.check(t);
        }
        Ok(())
    }
}

/// The marks a run of the preset publishes, every chain at every mark
/// step: monotone in the strike and convex.
#[test]
fn a_liquid_run_publishes_option_marks_free_of_static_arbitrage() {
    let mut cfg = RFullConfig::seconds(7, 3).with_market(MarketProfile::LIQUID);
    cfg.noise_traders = 2;
    cfg.extra_feeds = 0;
    cfg.latency_agents = 0;
    let mut hub = Marks::default();
    let _ = run_with_hub(
        &cfg,
        &mut Afap,
        false,
        xynthex_scenarios::rfull::HostOptions::CHECKED,
        &mut hub,
    );
    assert!(hub.checked >= 16, "{} chains checked", hub.checked);
    assert!(hub.bad.is_empty(), "{}", hub.bad.join("\n"));
}

/// A run with the profile writes version 12, replays, and re-simulates to
/// its input and output hashes.
#[test]
fn a_profiled_run_replays_and_resimulates() {
    let mut cfg = RFullConfig::seconds(11, 3).with_market(MarketProfile::LIQUID);
    cfg.options_mms = 1;
    cfg.noise_traders = 2;
    cfg.arbitrageur = false;
    cfg.strikes.count = 2;
    let live = run_with_mode(&cfg, &mut Afap, true);
    let dir = support::RunDir::new("market-profile-resim");
    let m = write_rfull_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    assert_eq!(
        m.fundamental.version,
        xynthex_scenarios::run_files::RFULL_CONFIG_SCHEMA_MARKET
    );
    assert!(replay_any(&dir, &fingerprint_input(), false).is_ok());
    let r = resim(&m, &fingerprint_input()).unwrap();
    let results = m.results.unwrap();
    assert_eq!(r.input_hash, results.input_hash);
    assert_eq!(r.output_hash, results.output_hash);
}

/// The funding instants a run publishes.
#[derive(Default)]
struct Fundings {
    at: Vec<SimTime>,
}

impl HubSink<Out> for Fundings {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        for Out(o) in outputs {
            if let VenueOutput::Funding(_) = o {
                self.at.push(t);
            }
        }
        Ok(())
    }
}

/// QA item 58: the `serve` presets fund on the epoch grid of `H` (ECON
/// 15.3) rather than `H` after their start, so a run that its carried
/// start puts across 16:00 UTC funds there, where one counted from its
/// start would not. The run writes fundamental block version 14, replays
/// and re-simulates to its hashes: its record rebuilds the grid.
#[test]
fn a_run_on_the_funding_grid_funds_inside_it_and_replays() {
    const NS: u64 = 1_000_000_000;
    const H: u64 = 8 * 3_600 * NS;
    let mut cfg = RFullConfig::seconds(11, 3)
        .with_market(MarketProfile::LIQUID)
        .with_funding_on_grid();
    cfg.options_mms = 1;
    cfg.noise_traders = 2;
    cfg.arbitrageur = false;
    cfg.strikes.count = 2;
    // A carried start 2 s before 16:00 UTC, the next grid instant after the
    // preset's 09:00.
    cfg.start = SimTime((cfg.start.0 / H + 1) * H - 2 * NS);
    cfg.validate().unwrap();
    let at = cfg.first_funding(cfg.start).expect("an instant");
    assert_eq!(at.0 % H, 0, "on the grid");
    assert!(at < cfg.end(), "inside the run");
    let counted = RFullConfig {
        funding_on_grid: false,
        takers: None,
        ..cfg.clone()
    };
    assert!(counted.first_funding(cfg.start).expect("an instant") > cfg.end());
    let mut hub = Fundings::default();
    let live = run_with_hub(
        &cfg,
        &mut Afap,
        true,
        xynthex_scenarios::rfull::HostOptions::CHECKED,
        &mut hub,
    );
    assert_eq!(hub.at, vec![at], "one funding, at 16:00");
    // The carry a continued run starts from is past the instant paid, so
    // the next run (aligned up to the minute, 16:01) never pays it again.
    let final_t = live.results.as_ref().and_then(|r| r.final_t).unwrap();
    assert!(final_t > at, "{final_t:?}");
    let dir = support::RunDir::new("market-profile-funding-grid");
    let m = write_rfull_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    assert_eq!(
        m.fundamental.version,
        xynthex_scenarios::run_files::RFULL_CONFIG_SCHEMA_MARKET_GRID
    );
    assert!(replay_any(&dir, &fingerprint_input(), false).is_ok());
    let r = resim(&m, &fingerprint_input()).unwrap();
    let results = m.results.unwrap();
    assert_eq!(r.input_hash, results.input_hash);
    assert_eq!(r.output_hash, results.output_hash);
}
