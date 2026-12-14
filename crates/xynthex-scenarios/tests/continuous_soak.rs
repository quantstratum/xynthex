//! The continuous market soak (XM9-M4 acceptance; continuous market design
//! 11 M4): the `continuous` preset, AFAP and seeded, over 30 simulated days
//! on the real calendar, every input streamed to a replay beside it; the
//! replay is compared with the live run over the day 29 window.
//!
//! It checks: a settlement and a roll every day; the live book count the
//! same at every day's sample (no strike refresh in the preset); no order
//! to a settled or unknown book; every agent account solvent; the index in
//! the 2 sigma band of the weak pull's stationary law; funding at 00, 08
//! and 16 UTC only; resident memory flat after day 2 (within 10 %); the
//! driver's wall cost per simulated day flat (a least squares slope over
//! days 2 to the last under 5 % of the mean across the span) and under 0.7
//! of the simulated time; the day 29 window's outputs equal in replay.
//!
//! Release only, ignored: `make soak-continuous` (nightly, `docs/ci.md`).
//! Environment: `SOAK_DAYS` (30), `SOAK_HOURS` or `SOAK_MINUTES` (a
//! shorter run, in place of the days, for a quick figure: the day checks
//! are then skipped),
//! `SOAK_START_HOUR` (the UTC hour the run starts at, for a short run
//! across 08:00), `SOAK_SEED` (1), `SOAK_OUT` (the report, default
//! `continuous-soak.txt`), `SOAK_LOAD` (`light`, the default, or `b4`). The
//! spool streams through memory to a replay thread: nothing on disk.

use std::fmt::Write as _;
use std::io::{BufReader, BufWriter, Read, Write};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::Instant;
use xynthex_driver::scheduler::{Afap, HubGone, HubSink, RunEnd, RunResults, Trace};
use xynthex_scenarios::rfull::{DAY, HostOptions, RFullConfig, replay_spool, run_spooled};
use xynthex_scenarios::rm2::Out;
use xynthex_types::{AccountId, Decimal, SimDuration, SimTime};

#[path = "support/continuous.rs"]
mod observe;

/// One simulated day's figures.
#[derive(Debug, Clone, Copy)]
struct Day {
    /// Wall seconds the day took.
    wall: f64,
    /// Resident memory at its end, in KiB.
    rss_kib: u64,
    /// Live books at its end.
    live: u64,
    /// Inputs dispatched in it.
    inputs: u64,
}

struct Soak {
    obs: observe::Observer,
    start: SimTime,
    span: SimDuration,
    next: SimTime,
    last_wall: Instant,
    inputs: u64,
    days: Vec<Day>,
}

/// Resident memory in KiB: `/proc/self/status` on Linux, `ps` elsewhere.
fn rss_kib() -> u64 {
    if let Ok(s) = std::fs::read_to_string("/proc/self/status") {
        return s
            .lines()
            .find_map(|l| l.strip_prefix("VmRSS:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
            .unwrap_or(0);
    }
    std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

impl Soak {
    fn close_day(&mut self) {
        let now = Instant::now();
        self.days.push(Day {
            wall: now.duration_since(self.last_wall).as_secs_f64(),
            rss_kib: rss_kib(),
            live: self.obs.live(),
            inputs: self.inputs,
        });
        self.inputs = 0;
        self.last_wall = now;
    }
}

impl HubSink<Out> for Soak {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        while t >= self.next && self.next.0 < self.start.0 + self.span.0 {
            self.close_day();
            self.next = SimTime(self.next.0 + self.span.0.min(DAY.0));
        }
        self.inputs += 1;
        self.obs.outputs(t, outputs);
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
}

/// The live run's end of the in-memory spool: chunks to the replay thread.
struct PipeWriter(SyncSender<Vec<u8>>);

impl Write for PipeWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .send(buf.to_vec())
            .map_err(|_| std::io::Error::other("the replay ended"))?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The replay's end: reads the chunks in order; EOF when the run drops
/// its writer.
struct PipeReader {
    rx: Receiver<Vec<u8>>,
    chunk: Vec<u8>,
    at: usize,
}

impl Read for PipeReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.at == self.chunk.len() {
            match self.rx.recv() {
                Ok(c) => {
                    self.chunk = c;
                    self.at = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.chunk.len() - self.at);
        buf[..n].copy_from_slice(&self.chunk[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// The least squares slope of `ys` over `0..n`, per step.
fn slope(ys: &[f64]) -> f64 {
    let n = ys.len() as f64;
    let mx = (n - 1.0) / 2.0;
    let my = ys.iter().sum::<f64>() / n;
    let (mut num, mut den) = (0.0, 0.0);
    for (i, y) in ys.iter().enumerate() {
        let dx = i as f64 - mx;
        num += dx * (y - my);
        den += dx * dx;
    }
    if den == 0.0 { 0.0 } else { num / den }
}

fn f(d: Decimal) -> f64 {
    d.to_string().parse().unwrap_or(f64::NAN)
}

#[test]
#[ignore = "the 30 day soak, release only: make soak-continuous"]
fn the_continuous_market_runs_thirty_days() {
    let minutes = env_u64("SOAK_MINUTES", 60 * env_u64("SOAK_HOURS", 0));
    let days = env_u64("SOAK_DAYS", 30);
    let seed = env_u64("SOAK_SEED", 1);
    let load = std::env::var("SOAK_LOAD").unwrap_or_else(|_| "light".to_owned());
    let mut cfg = RFullConfig::continuous(seed, Some(days));
    // The soak's load (design 11 M4, decided for XM9-M4): B4's agents cost
    // 0.35 wall s per simulated s, too much for a multi-day soak, so the
    // soak runs R-M3's lighter load (requotes at least every 5 s, 10 noise
    // traders); `SOAK_LOAD=b4` keeps B4's for the k = 1 cost figure.
    if load != "b4" {
        cfg.requote_interval = SimDuration(5_000_000_000);
        cfg.noise_traders = 10;
    }
    if minutes > 0 {
        cfg.measured = SimDuration(minutes * 60_000_000_000);
    }
    // `SOAK_START_HOUR`: the run starts at that UTC hour of its first day,
    // so a short run placed before 08:00 crosses a settlement, a roll and
    // a funding instant (the nightly).
    let start_hour = std::env::var("SOAK_START_HOUR")
        .ok()
        .map(|h| h.parse::<u64>().expect("SOAK_START_HOUR"));
    if let Some(h) = start_hour {
        assert!(h < 24, "SOAK_START_HOUR {h}");
        cfg.start = SimTime(cfg.start.0 - cfg.start.0 % DAY.0 + h * 3_600_000_000_000);
    }
    let span = cfg.measured;
    let whole_days = span.0 / DAY.0;
    let mut agents: Vec<AccountId> = (11..18).map(AccountId).collect();
    agents.extend((0..cfg.options_mms).map(|k| AccountId(21 + k)));
    agents.push(AccountId(31));
    agents.extend((0..cfg.noise_traders).map(|k| AccountId(1_001 + k)));
    // The day 29 window (the last day of a shorter run).
    let window_day = whole_days.clamp(1, 29) - 1;
    let from = SimTime(cfg.start.0 + window_day * DAY.0);
    let to = SimTime(from.0 + DAY.0.min(span.0));
    let out_path = std::env::var("SOAK_OUT").unwrap_or_else(|_| "continuous-soak.txt".to_owned());

    let mut soak = Soak {
        obs: observe::Observer::new(agents.clone()).with_window(from, to),
        start: cfg.start,
        span,
        next: SimTime(cfg.start.0 + DAY.0.min(span.0)),
        last_wall: Instant::now(),
        inputs: 0,
        days: Vec::new(),
    };
    // The replay runs beside the live run on the spool, streamed through
    // memory: no input is kept on disk.
    let (tx, rx) = sync_channel::<Vec<u8>>(4_096);
    let replay_cfg = cfg.clone();
    let replay_agents = agents.clone();
    let replayer = std::thread::spawn(move || {
        let wall0 = Instant::now();
        let mut replayed = observe::Observer::new(replay_agents).with_window(from, to);
        let mut reader = BufReader::with_capacity(
            1 << 20,
            PipeReader {
                rx,
                chunk: Vec::new(),
                at: 0,
            },
        );
        let summary = replay_spool(&replay_cfg, HostOptions::BENCH, &mut reader, |_, t, out| {
            replayed.outputs(t, out);
        })
        .expect("replay");
        (replayed, summary, wall0.elapsed().as_secs_f64())
    });
    let wall0 = Instant::now();
    soak.last_wall = wall0;
    let live = run_spooled(
        &cfg,
        &mut Afap,
        HostOptions::BENCH,
        &mut soak,
        Box::new(BufWriter::with_capacity(1 << 20, PipeWriter(tx))),
    );
    let live_wall = wall0.elapsed().as_secs_f64();
    soak.close_day();
    let results = live.results.expect("results");
    // The run's tape (and so the spool's writer) is dropped with the run's
    // host: the replay sees the end of the stream.
    let (replayed, summary, replay_wall) = replayer.join().expect("the replay thread");

    let obs = &soak.obs;
    let sim_s = span.0 as f64 / 1e9;
    let ratio = live_wall / sim_s;
    // Days 2 to the last: the first day carries the start.
    let steady: Vec<Day> = soak.days.iter().skip(1).copied().collect();
    let rss_ref = soak.days.get(1).map_or(0, |d| d.rss_kib);
    let rss_max = steady.iter().map(|d| d.rss_kib).max().unwrap_or(0);
    let rss_growth = if rss_ref > 0 {
        rss_max as f64 / rss_ref as f64 - 1.0
    } else {
        0.0
    };
    let costs: Vec<f64> = steady.iter().map(|d| d.wall).collect();
    let mean_cost = costs.iter().sum::<f64>() / costs.len().max(1) as f64;
    let drift = if costs.len() > 1 && mean_cost > 0.0 {
        slope(&costs) * (costs.len() - 1) as f64 / mean_cost
    } else {
        0.0
    };
    let lives: Vec<u64> = soak.days.iter().map(|d| d.live).collect();
    // The stationary law of the pulled log price (design 5.2): variance
    // sigma^2 dt / (1 - (1 - k)^2) per step of dt years.
    let sigma = f(cfg.fundamental.sigma);
    let k = f(cfg.continuous.expect("continuous").pull);
    let dt = cfg.step.0 as f64 / 31_536_000e9;
    let sd = (sigma * sigma * dt / (1.0 - (1.0 - k) * (1.0 - k))).sqrt();
    let s0 = f(cfg.fundamental.s0);
    let band = (s0 * (-2.0 * sd).exp(), s0 * (2.0 * sd).exp());
    let (imin, imax) = (
        obs.index_min.map_or(f64::NAN, f),
        obs.index_max.map_or(f64::NAN, f),
    );
    let counts = live.continuous.expect("continuous counts");

    let mut r = String::new();
    let host = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|c| {
            c.lines().find_map(|l| {
                l.strip_prefix("model name")
                    .map(|v| v.trim_start_matches([' ', '\t', ':']).to_owned())
            })
        })
        .unwrap_or_else(|| std::env::consts::ARCH.to_owned());
    let _ = writeln!(
        r,
        "continuous soak: load {load} (requote {} ms, {} noise traders), seed {seed}",
        cfg.requote_interval.0 / 1_000_000,
        cfg.noise_traders
    );
    let _ = writeln!(r, "{} simulated s ({whole_days} days), cpu {host}", sim_s);
    let _ = writeln!(
        r,
        "end {:?}; last seq {}; fatal {}",
        results.end,
        results.last_seq,
        obs.fatal.len()
    );
    let _ = writeln!(
        r,
        "settled expiries {} (instruments {}), rolls {}, arbitrageur rolls {}",
        obs.expiries.len(),
        obs.settled,
        obs.rolls,
        counts.arb_rolls
    );
    let _ = writeln!(
        r,
        "live books per day end {lives:?}; venue live books {}",
        live.venue.exchange().exchange().router().live_books()
    );
    let _ = writeln!(
        r,
        "orders to a settled or unknown book {}; trades on rolled books {}",
        obs.inactive_rejects, obs.traded_new
    );
    let _ = writeln!(
        r,
        "agents solvent {}; unhealthy agent views {}; top ups {} (USDC {} quanta, XYZ {} quanta), refused {}",
        obs.all_solvent(),
        obs.unhealthy_views,
        counts.top_ups,
        counts.cash,
        counts.base,
        obs.adjust_refused
    );
    let _ = writeln!(
        r,
        "index min {imin:.3} max {imax:.3} last {:?}; 2 sigma band {:.1} to {:.1} (sd {sd:.4})",
        obs.last_index, band.0, band.1
    );
    let _ = writeln!(
        r,
        "funding records {}, all at 00/08/16 UTC {}",
        obs.funding.len(),
        obs.funding_on_the_epoch_grid()
    );
    let _ = writeln!(
        r,
        "wall {live_wall:.1} s, wall per simulated s {ratio:.4}; replay {replay_wall:.1} s"
    );
    for (n, d) in soak.days.iter().enumerate() {
        let _ = writeln!(
            r,
            "day {:2} wall {:8.1} s per simulated s {:.4} rss {:7} KiB live {} inputs {}",
            n + 1,
            d.wall,
            d.wall / (span.0.min(DAY.0) as f64 / 1e9),
            d.rss_kib,
            d.live,
            d.inputs
        );
    }
    let _ = writeln!(
        r,
        "rss growth after day 2 {:.2} %; cost drift over days 2 to {} {:.2} %",
        rss_growth * 100.0,
        soak.days.len(),
        drift * 100.0
    );
    let _ = writeln!(
        r,
        "window [{}, {}): live {} replay {} inputs {}",
        from.0,
        to.0,
        obs.window_hash().unwrap_or_default(),
        replayed.window_hash().unwrap_or_default(),
        obs.window_inputs
    );
    let _ = writeln!(
        r,
        "tape output hash live {} replay {}",
        hex(&live.tape.output_hash),
        hex(&summary.output_hash)
    );
    print!("{r}");
    std::fs::write(&out_path, &r).expect("the report");

    assert!(matches!(results.end, RunEnd::Stopped { .. }), "{results:?}");
    assert!(obs.fatal.is_empty(), "{:?}", obs.fatal);
    assert_eq!(obs.inactive_rejects, 0);
    assert!(obs.all_solvent(), "{:?}", obs.views);
    assert_eq!(obs.adjust_refused, 0);
    assert!(obs.funding_on_the_epoch_grid());
    assert!(
        imin >= band.0 && imax <= band.1,
        "index {imin} to {imax} outside {band:?}"
    );
    assert_eq!(
        obs.window_hash(),
        replayed.window_hash(),
        "the window replays"
    );
    assert_eq!(
        live.tape.output_hash, summary.output_hash,
        "the spool replays"
    );
    assert_eq!(live.tape.input_hash, summary.input_hash);
    if minutes > 0
        && start_hour.is_some_and(|h| h < 8)
        && cfg.start.0 % DAY.0 + span.0 > 8 * 3_600_000_000_000
    {
        assert!(!obs.expiries.is_empty(), "no settlement");
        assert!(obs.rolls >= 1, "no roll");
        assert!(!obs.funding.is_empty(), "no funding");
    }
    if minutes == 0 {
        assert!(ratio < 0.7, "{ratio} of real time");
        assert!(
            obs.expiries.len() as u64 >= days,
            "{} expiries",
            obs.expiries.len()
        );
        assert!(obs.rolls >= days, "{} rolls", obs.rolls);
        assert_eq!(obs.funding.len() as u64, 3 * days);
        let refresh = cfg.strikes.refresh_interval.is_some();
        assert!(
            refresh || lives.windows(2).all(|w| w[0] == w[1]),
            "{lives:?}"
        );
        assert!(rss_growth < 0.10, "rss grew {rss_growth}");
        assert!(drift.abs() < 0.05, "cost drift {drift}");
    }
}

fn hex(h: &[u8; 32]) -> String {
    h.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}
