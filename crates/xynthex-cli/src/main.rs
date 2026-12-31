//! The `xynthex` command (registry.md 9; XM5-07):
//!
//! - `xynthex replay [--allow-core-drift] <run-dir>` (CORE 10.3 steps 1 to
//!   5) for a run directory of any scenario this build reads, lockstep runs
//!   included. The manifest's configuration blocks choose the replay
//!   (`xynthex_scenarios::run_files::replay_any`); the `run_id` must be
//!   the manifest's `RunId`; a free text one (a run written before
//!   XM5-06) is reported on standard error, not refused, only under
//!   `--allow-core-drift`. `--allow-core-drift` replays a run whose core
//!   fingerprint alone differs; the report says `non-conforming` and can
//!   never certify a run.
//! - `xynthex resim <run-dir | manifest.xm>` (CORE 10.3, 11 item 2): runs
//!   the scenario again from the manifest and compares both the input and
//!   the output hash. It refuses a run whose agent crates differ from this
//!   build's, a tier that does not allow this build, and a lockstep run.
//! - `xynthex serve <config.json>` (XM4-16): an R-FULL scenario in paced
//!   mode with the gateway (`xynthex_scenarios::serve`). It reads run
//!   control from standard input, one command a line: `speed <k>` and
//!   `stop`; `SIGINT` or `SIGTERM` stops the run too, and a second one
//!   aborts it unsealed. It prints the sealed run's end and output hash,
//!   and the counts of lost `diag/` lines on standard error. With
//!   `"seal": "async"` it closes the run instead (its inputs and live
//!   output hash) and prints `closed:` (`docs/design/seal-async.md`).
//! - `xynthex verify [--allow-core-drift] [--force] <run-dir>` (XM8-21):
//!   replays a closed run and seals it when its hashes are the live run's.
//!   On a mismatch it writes `mismatch.json`, keeps the files and exits 3;
//!   a run it cannot verify (another build, inputs that do not decode) gets
//!   `unverifiable.json` and exit 4. A run that ended so is skipped unless
//!   `--force`, with the same code (3 or 4). It takes the runs directory's
//!   lock first, waiting while another verifier (`serve`'s) holds it.
//!   Exit 1 is an IO error or a directory that is not a closed run.
//!   `xynthex verify --next [--allow-core-drift] <runs-dir>` is the
//!   deployment's verifier: it takes the lock (or exits 0 at once if
//!   another verifier holds it) and verifies the oldest closed run until
//!   none is left; a run that fails 5 times on an IO error is made
//!   unverifiable (`io`).
//!
//! - `xynthex registry <command>` (`docs/design/registry.md` 4; XM5-09):
//!   `init`, `repair`, `add <run-dir> [--form full|episode|tapeless]`
//!   (the entry form of 12.3, default `full`; XM6-25), `add-training <dir>`,
//!   `add-benchmark <dir>` (12.4), `verify --gate [--require-pass]` (the
//!   item 2 verdicts of 12.5; `--require-pass` fails unless every row
//!   passes),
//!   `retire <entry_id | training_id>` (XM5-09b),
//!   `verify [<entry_id>...] [--gate]`, `gate-ids` (`verify --gate`, then
//!   the gate entry ids, one a line; XM5-17) and
//!   `reproduce [<entry_id>...] [--gate] [--commit <c>]`, on the registry
//!   at `--registry <dir>` (default `registry`), with the content store at
//!   `--store <dir>`; `add --store` adds a stored entry. An unknown option
//!   is bad usage; `reproduce` exits 3 when a re-simulation diverged and
//!   nothing else failed.
//!
//! - `xynthex record scenario <name> <run-dir>` (XM5-18): runs the library
//!   scenario `<name>` (a gate name of `docs/design/registry.md` 8) with
//!   its fixed seed, writes the sealed run directory and checks its
//!   occurrence condition (DES-SCEN 7), failing when it does not hold.
//!   The scenario runs on the live process (ADR 0017; XM6-14) and the
//!   line it prints names its ADR 0006 mode.
//! - `xynthex record training <work-dir> [--registry <dir>]` (XM5-18): the
//!   gate's training run (X-M5 plan 6.1;
//!   `xynthex_rl::trainer::GATE_TRAINING`), every episode added to the
//!   registry as a repository entry and the training record added with
//!   `add-training`; prints the training id.
//! - `xynthex train block <spec.json> <out-dir>` and `xynthex train record
//!   <work-dir> [--registry <dir>] [--store <dir>]` (XM6-11): the block of a
//!   Stable-Baselines3 PPO run, validated before its first episode, and its
//!   episodes and record registered after (`train.rs`).
//!
//! - `xynthex bench row <scenario> --training <id> --registry <dir>`
//!   `--store <dir> [--work <dir>] [--jobs <n>]` and
//!   `xynthex bench submit <work> --feedback <training-id>`
//!   `--registry <dir> --store <dir>` (XM6-21a):
//!   the baselines of one benchmark row from its training record (the
//!   tuning on `U_s`, the chosen points, the baseline runs on `E_s`) and
//!   the benchmark record from the rows (`bench_row`).
//!
//! Exit codes: 0 success, 1 a refusal or a failed run, 2 bad usage, 3 a
//! re-simulation that ran and diverged from the recorded hashes.

mod bench_row;
mod train;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use xynthex_scenarios::run_files::{RunFileError, fingerprint_input, replay_any, resim};
use xynthex_tape::compat::Conformance;
use xynthex_tape::manifest::Manifest;
use xynthex_tape::run::MANIFEST;

const USAGE: &str = "usage: xynthex replay [--allow-core-drift] <run-dir> | xynthex resim <run-dir | manifest.xm> | xynthex serve <config.json> | xynthex history rebuild [--force] [--feed <id>] [--config <serve.json>] <db> <run-dir>... | xynthex verify [--allow-core-drift] [--force] <run-dir> | xynthex verify --next [--allow-core-drift] <runs-dir> | xynthex registry (init | repair | add <run-dir> [--form full|episode|tapeless] | add-training <dir> | add-benchmark <dir> | retire <id> | verify [<id>...] [--gate [--require-pass]] | gate-ids | reproduce [<id>...] [--gate] [--commit <c>]) [--registry <dir>] [--store <dir>] | xynthex record (scenario <name> <run-dir> | training <work-dir> [--registry <dir>]) | xynthex bench baseline --scenario <name> --member <id> --point <k> --role baseline|tuning --training-ref <hex> --seed <n> <run-dir> | xynthex bench row <scenario> --training <id> --registry <dir> --store <dir> [--work <dir>] [--jobs <n>] | xynthex bench submit <work> --feedback <training-id> --registry <dir> --store <dir> | xynthex train (block <spec.json> <out-dir> | record <work-dir> [--registry <dir>] [--store <dir>])";

/// The gate's training run (X-M5 plan 6.1; ADR 0016 section 7): the
/// training seed, `E`, `E'` and `n_train`. `n_eval = |E| = |E'| = 10`, the
/// minimum, and the evaluation seeds are disjoint from each other and from
/// the training seeds the seed rule derives.
pub const GATE_TRAINING: (
    u64,
    std::ops::RangeInclusive<u64>,
    std::ops::RangeInclusive<u64>,
    u64,
) = (11, 1_001..=1_010, 2_001..=2_010, 24);

fn hex(hash: &[u8; 32]) -> String {
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

fn verified_code(v: &xynthex_scenarios::seal_async::Verified) -> ExitCode {
    use xynthex_scenarios::seal_async::Verified;
    match v {
        Verified::Sealed(m) => {
            let hash = m
                .results
                .as_ref()
                .map(|r| hex(&r.output_hash))
                .unwrap_or_default();
            println!("verified: output hash {hash}");
            ExitCode::SUCCESS
        }
        Verified::AlreadySealed => {
            println!("verified: already sealed");
            ExitCode::SUCCESS
        }
        Verified::Mismatch { live, replay } => {
            eprintln!(
                "verify: output hash mismatch: live {}, replay {}",
                hex(live),
                hex(replay)
            );
            ExitCode::from(3)
        }
        Verified::Unverifiable { reason, error } => {
            eprintln!("verify: unverifiable ({reason}): {error}");
            ExitCode::from(4)
        }
        // Not sealed: the code of the state it ended in.
        Verified::Skipped(what) => {
            eprintln!("verify: skipped, the run ended {what} (--force to verify it again)");
            ExitCode::from(if *what == "mismatch" { 3 } else { 4 })
        }
    }
}

/// One run, under its runs directory's lock: while `serve`'s verifier
/// holds it, this waits (and says so); `serve` starts none meanwhile.
fn verify_run(dir: &Path, allow_core_drift: bool, force: bool) -> ExitCode {
    match xynthex_scenarios::seal_async::verify_run(
        dir,
        &fingerprint_input(),
        allow_core_drift,
        force,
        |runs| {
            eprintln!(
                "verify: waiting for the verifier of {} to finish",
                runs.display()
            );
        },
    ) {
        Ok(v) => verified_code(&v),
        Err(e) => {
            eprintln!("verify: {e:?}");
            ExitCode::FAILURE
        }
    }
}

/// `history rebuild [--force] [--feed <id>] [--config <serve.json>] <db>
/// <run-dir>...`
/// (XM9-M1b): closed runs, in order, into a new history store; a store
/// that holds rows is refused unless `--force`; `--feed` names the
/// history feed (the run's first by default).
fn history_rebuild(args: &[&str]) -> ExitCode {
    let mut force = false;
    let mut feed = None;
    let mut retention = None;
    let mut rest = args;
    loop {
        match rest {
            ["--force", tail @ ..] => {
                force = true;
                rest = tail;
            }
            // The serve configuration: its `history.retention`.
            ["--config", file, tail @ ..] => {
                let parsed = std::fs::read_to_string(file)
                    .map_err(|e| e.to_string())
                    .and_then(|t| {
                        xynthex_scenarios::serve::parse_config(&t).map_err(|e| format!("{e:?}"))
                    });
                match parsed {
                    Ok(cfg) => {
                        if let Some(h) = cfg.history {
                            retention = Some(h.settings.retention);
                        }
                    }
                    Err(e) => {
                        eprintln!("history: {file}: {e}");
                        return ExitCode::from(2);
                    }
                }
                rest = tail;
            }
            ["--feed", id, tail @ ..] => {
                let Ok(id) = id.parse::<u32>() else {
                    eprintln!("{USAGE}");
                    return ExitCode::from(2);
                };
                feed = Some(id);
                rest = tail;
            }
            _ => break,
        }
    }
    let [db, runs @ ..] = rest else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if runs.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let runs: Vec<std::path::PathBuf> = runs.iter().map(std::path::PathBuf::from).collect();
    match xynthex_scenarios::history_rebuild::rebuild_with(
        Path::new(db),
        &runs,
        feed,
        force,
        retention,
    ) {
        Ok(n) => {
            println!("history: {n} releases written to {db}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("history: {e}");
            ExitCode::FAILURE
        }
    }
}

fn verify_next(runs: &Path, allow_core_drift: bool) -> ExitCode {
    use xynthex_scenarios::seal_async::NextEnded;
    match xynthex_scenarios::seal_async::verify_next(runs, &fingerprint_input(), allow_core_drift) {
        Ok(NextEnded::Busy) => {
            println!("verify: another verifier holds {}", runs.display());
            ExitCode::SUCCESS
        }
        Ok(NextEnded::Done(done)) => {
            for (dir, v) in &done {
                println!("verify: {}", dir.display());
                let _ = verified_code(v);
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("verify: {e:?}");
            ExitCode::FAILURE
        }
    }
}

fn replay(dir: &Path, allow_core_drift: bool) -> ExitCode {
    match replay_any(dir, &fingerprint_input(), allow_core_drift) {
        Ok(r) => {
            if let Some(id) = &r.legacy_run_id {
                eprintln!("replay: run_id `{id}` predates RunId (XM5-06) and is not checked");
            }
            match r.conformance {
                Conformance::Conforming => {
                    println!("replay ok: output hash {}", hex(&r.output_hash));
                }
                Conformance::NonConforming { drift } => {
                    println!(
                        "replay ok (non-conforming, core drift: {drift:?}): output hash {}",
                        hex(&r.output_hash)
                    );
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("replay refused: {e:?}");
            ExitCode::FAILURE
        }
    }
}

fn resimulate(path: &Path) -> ExitCode {
    let file: PathBuf = if path.is_dir() {
        path.join(MANIFEST)
    } else {
        path.to_path_buf()
    };
    let manifest = match std::fs::read(&file)
        .map_err(|e| format!("cannot read the manifest: {e}"))
        .and_then(|b| {
            Manifest::from_file(&b)
                .map(|(m, _)| m)
                .map_err(|e| format!("{e:?}"))
        }) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("resim refused: {e}");
            return ExitCode::FAILURE;
        }
    };
    match resim(&manifest, &fingerprint_input()) {
        Ok(r) => {
            println!(
                "resim ok: input hash {}, output hash {}",
                hex(&r.input_hash),
                hex(&r.output_hash)
            );
            ExitCode::SUCCESS
        }
        Err(e @ (RunFileError::InputHashMismatch | RunFileError::OutputHashMismatch)) => {
            // Allowed, run, and diverged.
            eprintln!("resim failed: {e:?}");
            ExitCode::from(3)
        }
        Err(e) => {
            eprintln!("resim refused: {e:?}");
            ExitCode::FAILURE
        }
    }
}

fn serve(config: &Path) -> ExitCode {
    use xynthex_scenarios::serve::{
        Continued, Control, continue_from_carry, parse_config, restore_account_carry,
        restore_accounts, serve_with,
    };
    let mut cfg = match std::fs::read_to_string(config)
        .map_err(|_| "cannot read the configuration file".to_owned())
        .and_then(|t| parse_config(&t).map_err(|e| e.to_string()))
    {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("serve refused: {e}");
            return ExitCode::from(2);
        }
    };
    // Soft continuity: the run starts where the previous one ended. A
    // missing or corrupt carry starts the run as configured, said loudly.
    if cfg.continuity.resume {
        let (continued, warnings) = continue_from_carry(&mut cfg);
        for w in warnings {
            eprintln!("serve: WARNING: {w}");
        }
        match continued {
            Continued::Carried(c, start) => eprintln!(
                "serve: continuing at t {} (carried {}) with s0 {}",
                start.0, c.t.0, cfg.scenario.fundamental.s0
            ),
            Continued::AfterExpiry(c, start) => eprintln!(
                "serve: continuing after an expiry at t {} (carried {}) with s0 {}",
                start.0, c.t.0, cfg.scenario.fundamental.s0
            ),
            Continued::Fallback(why) => {
                eprintln!("serve: WARNING: no continuity, the run starts as configured ({why})");
            }
        }
    }
    // What an administrator left for every run (ADR 0033): the roster of
    // actors and the speed.
    let runs = cfg.continuity.accounts.as_deref().and_then(Path::parent);
    if let Some(runs) = runs.map(Path::to_owned) {
        if let Some(said) = xynthex_scenarios::roster::restore_roster(&mut cfg.scenario, &runs) {
            eprintln!("serve: {said}");
        }
        match xynthex_scenarios::roster::stored_speed(&runs) {
            Ok(Some(k)) => {
                if let Ok(speed) = xynthex_driver::scheduler::Speed::new(k) {
                    cfg.speed = speed;
                    eprintln!("serve: speed {k}, kept from an earlier run");
                }
            }
            Ok(None) => {}
            Err(why) => eprintln!(
                "serve: WARNING: the speed it was started with: {}: {why}",
                xynthex_scenarios::roster::SPEED_FILE
            ),
        }
    }
    // The accounts opened during earlier runs (ADR 0019): declared from
    // this run's start, so a client that reconnects with its token finds
    // its account, its account view and its collateral views.
    for w in restore_accounts(&mut cfg) {
        eprintln!("serve: {w}");
    }
    // Accounts continue with their run (ADR 0026): the balances and the
    // open positions of the previous run's end.
    for w in restore_account_carry(&mut cfg) {
        eprintln!("serve: {w}");
    }
    let (tx, rx) = std::sync::mpsc::channel();
    // SIGINT and SIGTERM (gateway.md 6.4): the first is the operator's
    // stop, which seals within the stop grace; a second aborts at once; a
    // third, or any signal once the run control has ended, exits the
    // process.
    match signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
    ]) {
        Ok(mut signals) => {
            let tx = tx.clone();
            std::thread::spawn(move || {
                for (n, _) in signals.forever().enumerate() {
                    let control = match n {
                        0 => Control::Stop,
                        1 => Control::Abort,
                        _ => std::process::exit(130),
                    };
                    if tx.send(control).is_err() {
                        std::process::exit(130);
                    }
                }
            });
        }
        Err(e) => eprintln!("serve: no signal handler ({e}); stop from the console"),
    }
    // The console: one command a line on standard input.
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            let words: Vec<&str> = line.split_whitespace().collect();
            let control = match words.as_slice() {
                ["stop"] => Some(Control::Stop),
                ["speed", k] => k.parse().ok().map(Control::Speed),
                _ => None,
            };
            match control {
                Some(c) if tx.send(c).is_err() => break,
                Some(_) => {}
                None => eprintln!("console: `speed <k>` or `stop`"),
            }
        }
    });
    // The ready line: every edge is bound and the driver starts; a
    // supervisor (or a test) waits for it before it signals or connects.
    let result = serve_with(
        &cfg,
        xynthex_driver::scheduler::SystemWall::new(),
        &rx,
        |_| Vec::new(),
        |bound| {
            let bound: Vec<String> = bound.iter().map(|(p, a)| format!("{p:?} {a}")).collect();
            eprintln!("serve: ready [{}]", bound.join(", "));
        },
    );
    // The run control has ended: a signal from here exits the process.
    drop(rx);
    match result {
        Ok(served) => {
            let hash = served
                .manifest
                .results
                .as_ref()
                .map(|r| hex(&r.output_hash))
                .unwrap_or_default();
            if served.closed {
                println!("closed: {:?}, output hash {hash} (verifying)", served.end);
            } else {
                println!("sealed: {:?}, output hash {hash}", served.end);
            }
            if served.driver_lost > 0 || served.gateway_lost != (0, 0) {
                eprintln!(
                    "diag/ lines lost: driver {}, gateway {} (channel {})",
                    served.driver_lost, served.gateway_lost.0, served.gateway_lost.1
                );
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("serve: {e}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["replay", dir] => replay(Path::new(dir), false),
        ["replay", "--allow-core-drift", dir] => replay(Path::new(dir), true),
        ["resim", path] => resimulate(Path::new(path)),
        ["serve", config] => serve(Path::new(config)),
        ["history", "rebuild", args @ ..] if !args.is_empty() => history_rebuild(args),
        ["verify", "--next", dir] => verify_next(Path::new(dir), false),
        ["verify", "--next", "--allow-core-drift", dir] => verify_next(Path::new(dir), true),
        ["verify", rest @ .., dir]
            if !dir.starts_with("--")
                && rest
                    .iter()
                    .all(|a| matches!(*a, "--allow-core-drift" | "--force")) =>
        {
            verify_run(
                Path::new(dir),
                rest.contains(&"--allow-core-drift"),
                rest.contains(&"--force"),
            )
        }
        ["registry", rest @ ..] => registry(rest),
        ["record", "scenario", name, dir] => record_scenario(name, Path::new(dir)),
        ["record", "training", rest @ ..] => record_training(rest),
        ["bench", "baseline", rest @ ..] => bench_baseline(rest),
        ["bench", "row", rest @ ..] => bench_row_cmd(rest),
        ["bench", "submit", rest @ ..] => bench_submit(rest),
        ["train", rest @ ..] => train::main(rest, usage),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// `xynthex registry <command>` (`docs/design/registry.md` 4).
fn registry(args: &[&str]) -> ExitCode {
    use xynthex_registry::{Added, Registry, Resim, Selection};
    let mut root = PathBuf::from("registry");
    let mut store: Option<PathBuf> = None;
    let mut gate = false;
    let mut require_pass = false;
    let mut commit: Option<String> = None;
    let mut form = xynthex_registry::record::Form::Full;
    let mut form_given = false;
    let mut words: Vec<&str> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "--registry" => match it.next() {
                Some(p) => root = PathBuf::from(p),
                None => return usage(),
            },
            "--store" => match it.next() {
                Some(p) => store = Some(PathBuf::from(p)),
                None => return usage(),
            },
            "--commit" => match it.next() {
                Some(c) => commit = Some((*c).to_owned()),
                None => return usage(),
            },
            "--form" => match it
                .next()
                .and_then(|f| xynthex_registry::record::Form::parse(f))
            {
                Some(f) => {
                    form = f;
                    form_given = true;
                }
                None => return usage(),
            },
            "--gate" => gate = true,
            "--require-pass" => require_pass = true,
            w if w.starts_with('-') => return usage(),
            w => words.push(w),
        }
    }
    let stored = store.is_some();
    let mut reg = Registry::new(root);
    if let Some(s) = store {
        reg = reg.with_store(s);
    }
    // The benchmark rows' scenario bindings (12.5 items 1 and 4; XM6-17c2):
    // the controlled and in process hashes of each library scenario on the
    // two benchmark slots, at this commit; only for the commands that read
    // them, so no other command depends on the scenarios hashing.
    if words.first() == Some(&"add-benchmark") || gate {
        let d = xynthex_rl::environment::controlled_descriptor();
        match xynthex_bench::bindings(&xynthex_bench::slots(
            &d.kind,
            &d.crate_name,
            &d.version,
            d.think,
        )) {
            Ok(b) => reg = reg.with_scenario_bindings(b),
            Err(e) => {
                eprintln!("registry: scenario bindings: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    // --form belongs to add only.
    if form_given && words.first() != Some(&"add") {
        return usage();
    }
    let ids = |w: &[&str]| w.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    match words.as_slice() {
        ["init"] => match reg.init() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("registry init refused: {e}");
                ExitCode::FAILURE
            }
        },
        ["repair"] => match reg.repair() {
            Ok(v) => {
                println!("repair ok: {} entries, {} stored", v.entries, v.stored);
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("repair failed: {e}");
                ExitCode::FAILURE
            }
        },
        ["add", dir] => match reg.add_form(Path::new(dir), stored, form) {
            Ok(Added::New { entry_id }) => {
                println!("added {entry_id}");
                ExitCode::SUCCESS
            }
            Ok(Added::Execution { entry_id }) => {
                println!("execution recorded on {entry_id}");
                ExitCode::SUCCESS
            }
            Ok(Added::Unchanged { entry_id }) => {
                println!("already recorded: {entry_id}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("registry add refused: {e}");
                ExitCode::FAILURE
            }
        },
        ["add-benchmark", dir] => match reg.add_benchmark(Path::new(dir)) {
            Ok(id) => {
                println!("benchmark record {id}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("registry add-benchmark refused: {e}");
                ExitCode::FAILURE
            }
        },
        ["add-training", dir] => match reg.add_training(Path::new(dir)) {
            Ok(id) => {
                println!("training record {id}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("registry add-training refused: {e}");
                ExitCode::FAILURE
            }
        },
        ["retire", id] => match reg.retire(id) {
            Ok(ids) => {
                for id in ids {
                    println!("retired {id}");
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("registry retire refused: {e}");
                ExitCode::FAILURE
            }
        },
        ["verify", rest @ ..] if commit.is_none() && gate => {
            match reg.verify_gate_verdicts(&ids(rest), require_pass) {
                Ok((v, report)) => {
                    println!("verify ok: {} entries, {} stored", v.entries, v.stored);
                    for (row, passed) in &report.rows {
                        println!("row {row}: {}", if *passed { "pass" } else { "negative" });
                    }
                    if !report.rows.is_empty() {
                        let failing: Vec<&str> = report
                            .rows
                            .iter()
                            .filter(|r| !r.1)
                            .map(|r| r.0.as_str())
                            .collect();
                        if failing.is_empty() {
                            println!("item 2: pass");
                        } else {
                            println!("item 2: negative result: {}", failing.join(" "));
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("verify failed: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        _ if require_pass => usage(),
        ["verify", rest @ ..] if commit.is_none() => match reg.verify(&ids(rest), gate) {
            Ok(v) => {
                println!("verify ok: {} entries, {} stored", v.entries, v.stored);
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("verify failed: {e}");
                ExitCode::FAILURE
            }
        },
        ["gate-ids"] if commit.is_none() && !gate => match reg.gate_ids() {
            Ok(ids) => {
                for id in ids {
                    println!("{id}");
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("verify failed: {e}");
                ExitCode::FAILURE
            }
        },
        ["reproduce", rest @ ..] => {
            let sel = Selection {
                ids: ids(rest),
                gate,
                commit,
            };
            match reg.reproduce(&sel) {
                Ok(r) => {
                    for e in &r.reproduced {
                        let resim = match &e.resim {
                            Resim::Reproduced => "resim ok".to_owned(),
                            Resim::NotAllowed(why) => format!("resim not allowed ({why})"),
                            Resim::Refused(why) => format!("resim refused ({why})"),
                        };
                        println!("{}: replay ok, results ok, {resim}", e.entry_id);
                    }
                    for (id, why) in &r.failed {
                        eprintln!("{id}: failed: {why}");
                    }
                    for (id, why) in &r.diverged {
                        eprintln!("{id}: resim diverged: {why}");
                    }
                    if r.empty_selection {
                        eprintln!("no entry selected");
                    }
                    for (id, c) in &r.other_commit {
                        eprintln!("{id}: recorded at {c}, not run (use --commit)");
                    }
                    if r.ok() {
                        ExitCode::SUCCESS
                    } else if r.failed.is_empty() && !r.diverged.is_empty() {
                        ExitCode::from(3)
                    } else {
                        ExitCode::FAILURE
                    }
                }
                Err(e) => {
                    eprintln!("verify failed: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => usage(),
    }
}

/// `xynthex record scenario <name> <run-dir>`.
/// `bench baseline --scenario <name> --member <id> --point <k> --role
/// baseline|tuning --training-ref <hex> --seed <n> <run-dir>` (XM6-17c;
/// DES-BENCH 10.1): runs one baseline or tuning run of a gate roster
/// member at a point on the two benchmark slots, with the controlled
/// agents' descriptor, and writes it with its benchmark group, ready for
/// `registry add --form tapeless`.
/// The decisions of a benchmark episode (DES-MARL 5).
const BENCH_MAX_STEPS: u64 = 16;

fn bench_baseline(args: &[&str]) -> ExitCode {
    use xynthex_tape::manifest::EvalRole;
    let mut flags = std::collections::BTreeMap::new();
    let mut dir = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if let Some(name) = a.strip_prefix("--") {
            let Some(v) = it.next() else {
                eprintln!("bench baseline: --{name} needs a value");
                return ExitCode::from(2);
            };
            flags.insert(name, *v);
        } else {
            dir = Some(*a);
        }
    }
    let get = |k: &str| flags.get(k).copied();
    let (Some(name), Some(id), Some(point), Some(role), Some(tref), Some(seed), Some(dir)) = (
        get("scenario"),
        get("member"),
        get("point").and_then(|p| p.parse::<u8>().ok()),
        get("role"),
        get("training-ref"),
        get("seed").and_then(|s| s.parse::<u64>().ok()),
        dir,
    ) else {
        eprintln!(
            "usage: xynthex bench baseline --scenario <name> --member <id> --point <k> --role baseline|tuning --training-ref <hex> --seed <n> <run-dir>"
        );
        return ExitCode::from(2);
    };
    let role = match role {
        "baseline" => EvalRole::Baseline,
        "tuning" => EvalRole::Tuning,
        other => {
            eprintln!("bench baseline: unknown role {other}");
            return ExitCode::from(2);
        }
    };
    let mut training_ref = [0u8; 32];
    if tref.len() != 64
        || (0..32).any(|i| {
            u8::from_str_radix(&tref[2 * i..2 * i + 2], 16)
                .map(|b| training_ref[i] = b)
                .is_err()
        })
    {
        eprintln!("bench baseline: --training-ref is 64 hex digits");
        return ExitCode::from(2);
    }
    let Some(scenario) = xynthex_bench::scenario(name, seed) else {
        eprintln!("bench baseline: unknown library scenario {name}");
        return ExitCode::from(2);
    };
    let out = (|| -> Result<(), String> {
        let mapping =
            xynthex_rl::options::options_gate_config(BENCH_MAX_STEPS).map_err(|e| e.to_string())?;
        let member = xynthex_bench::member(id, &mapping)?;
        let d = xynthex_rl::environment::controlled_descriptor();
        let slots = xynthex_bench::slots(&d.kind, &d.crate_name, &d.version, d.think);
        let max_commands = xynthex_rl::options::gate_max_commands(&mapping.profile);
        let cfg = xynthex_bench::baseline_config(
            &scenario,
            slots.clone(),
            &member,
            point,
            max_commands,
            BENCH_MAX_STEPS,
            seed,
        )?;
        let group = xynthex_bench::group(
            role,
            training_ref,
            &member,
            point,
            &slots,
            BENCH_MAX_STEPS,
            &mapping,
        )?;
        let run = xynthex_scenarios::baseline_run::run(&cfg)?;
        xynthex_scenarios::run_files::write_rfull_baseline_run(
            Path::new(dir),
            &cfg,
            &run,
            Some(group),
            fingerprint_input(),
        )
        .map_err(|e| format!("{e:?}"))?;
        Ok(())
    })();
    match out {
        Ok(()) => {
            println!("bench baseline: wrote {dir}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("bench baseline: {e}");
            ExitCode::FAILURE
        }
    }
}

fn record_scenario(name: &str, dir: &Path) -> ExitCode {
    use xynthex_driver::scheduler::Afap;
    use xynthex_scenarios::library as lib;
    use xynthex_scenarios::rfull::{RFullConfig, run_with_mode};
    let cfg = match name {
        "jump-crash" => RFullConfig::jump_crash(lib::JUMP_CRASH_SEED),
        "vol-spike" => RFullConfig::vol_spike(lib::VOL_SPIKE_SEED),
        "funding-squeeze" => RFullConfig::funding_squeeze(lib::FUNDING_SQUEEZE_SEED),
        "expiry-pinning" => RFullConfig::expiry_pinning(lib::EXPIRY_PINNING_SEED),
        "liquidity-withdrawal" => RFullConfig::liquidity_withdrawal(lib::LIQUIDITY_WITHDRAWAL_SEED),
        _ => {
            eprintln!("record: unknown library scenario {name}");
            return ExitCode::from(2);
        }
    };
    let Some(library) = cfg.library.clone() else {
        eprintln!("record: {name} is not a library scenario");
        return ExitCode::FAILURE;
    };
    let live = run_with_mode(&cfg, &mut Afap, true);
    if let Some(f) = &live.cycles.fatal {
        eprintln!("record: {name} ended fatal: {f:?}");
        return ExitCode::FAILURE;
    }
    if let Some(z) = &live.cycles.zero_sum_broken {
        eprintln!("record: {name} broke the zero sum: {z:?}");
        return ExitCode::FAILURE;
    }
    if let Err(e) =
        xynthex_scenarios::run_files::write_rfull_run(dir, &cfg, &live, fingerprint_input())
    {
        eprintln!("record: {name}: {e:?}");
        return ExitCode::FAILURE;
    }
    match lib::check(dir, cfg.start, &library.occurrence) {
        Ok(r) if r.holds => {
            // XM6-14: the ADR 0006 mode the manifest records.
            let mode = match cfg.feedback {
                xynthex_driver::fundamental::Feedback::Exogenous => "exogenous",
                xynthex_driver::fundamental::Feedback::LinearImpact(_) => "linear-impact",
            };
            println!(
                "{name}: input hash {} output hash {} occurrence {} mode {mode}",
                hex(&live.tape.input_hash),
                hex(&live.tape.output_hash),
                r.figure
            );
            ExitCode::SUCCESS
        }
        Ok(r) => {
            eprintln!("record: {name}: the occurrence condition does not hold: {r:?}");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("record: {name}: occurrence: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `xynthex record training <work-dir> [--registry <dir>]`.
fn record_training(args: &[&str]) -> ExitCode {
    use xynthex_registry::{Registry, RunningBuild};
    use xynthex_rl::trainer::{GATE_TRAINING, gate_block, register, running_target, train};
    let mut root = PathBuf::from("registry");
    let mut work: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match (*a, it.clone().next()) {
            ("--registry", Some(p)) => {
                root = PathBuf::from(p);
                it.next();
            }
            (w, _) if !w.starts_with('-') && work.is_none() => work = Some(PathBuf::from(w)),
            _ => return usage(),
        }
    }
    let Some(work) = work else { return usage() };
    let g = GATE_TRAINING;
    let block = match gate_block(
        g.training_seed,
        g.eval_seeds.collect(),
        g.noise_seeds.collect(),
        g.n_train,
        &running_target(),
    ) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("record: training block: {e}");
            return ExitCode::FAILURE;
        }
    };
    let run = match train(&block, &work.join("runs")) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("record: training: {e}");
            return ExitCode::FAILURE;
        }
    };
    let reg = Registry::new(root);
    let out = work.join("trainer");
    if let Err(e) = register(&reg, &run, &RunningBuild::current(), &out) {
        eprintln!("record: register: {e}");
        return ExitCode::FAILURE;
    }
    match reg.add_training(&out) {
        Ok(id) => {
            println!("training record {id}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("registry add-training refused: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The `--name value` options and the positional words of `args`; `None`
/// for an option without its value or one not in `known`.
fn options<'a>(
    args: &[&'a str],
    known: &[&str],
) -> Option<(std::collections::BTreeMap<&'a str, &'a str>, Vec<&'a str>)> {
    let mut flags = std::collections::BTreeMap::new();
    let mut words = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if let Some(name) = a.strip_prefix("--") {
            if !known.contains(&name) {
                return None;
            }
            // A repeated option is bad usage, not the last one silently.
            if flags.insert(name, *it.next()?).is_some() {
                return None;
            }
        } else {
            words.push(*a);
        }
    }
    Some((flags, words))
}

/// `xynthex bench row <scenario> --training <id> --registry <dir>`
/// `--store <dir> [--work <dir>] [--jobs <n>]` (XM6-21a). `--jobs`
/// defaults to the host's cores, at most 8 (a shared build host).
fn bench_row_cmd(args: &[&str]) -> ExitCode {
    let Some((flags, words)) = options(args, &["training", "registry", "store", "work", "jobs"])
    else {
        return usage();
    };
    let jobs = match flags.get("jobs").map(|j| j.parse::<usize>()) {
        None => std::thread::available_parallelism()
            .map_or(1, std::num::NonZeroUsize::get)
            .min(8),
        Some(Ok(n)) if n > 0 => n,
        Some(_) => return usage(),
    };
    let (Some(training), Some(root), Some(store), [scenario]) = (
        flags.get("training"),
        flags.get("registry"),
        flags.get("store"),
        words.as_slice(),
    ) else {
        return usage();
    };
    let work = PathBuf::from(flags.get("work").copied().unwrap_or("bench-work"));
    let reg = xynthex_registry::Registry::new(*root).with_store(*store);
    match bench_row::row(&reg, &work, scenario, training, jobs)
        .and_then(|row| bench_row::write_row(&work, row))
    {
        Ok(file) => {
            println!("bench row {scenario}: wrote {}", file.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("bench row refused: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `xynthex bench submit <work> --feedback <training-id>`
/// `--registry <dir> --store <dir>` (XM6-21a): `add-benchmark` of the rows
/// under `<work>`. The store is required: the tuning entries' scores are
/// read from it.
fn bench_submit(args: &[&str]) -> ExitCode {
    let Some((flags, words)) = options(args, &["feedback", "registry", "store"]) else {
        return usage();
    };
    let (Some(feedback), Some(root), Some(store), [work]) = (
        flags.get("feedback"),
        flags.get("registry"),
        flags.get("store"),
        words.as_slice(),
    ) else {
        return usage();
    };
    let mut reg = xynthex_registry::Registry::new(*root).with_store(*store);
    // The scenario bindings, as `registry add-benchmark` takes them.
    match xynthex_bench::bindings(&bench_row::slots()) {
        Ok(b) => reg = reg.with_scenario_bindings(b),
        Err(e) => {
            eprintln!("bench submit: scenario bindings: {e}");
            return ExitCode::FAILURE;
        }
    }
    match bench_row::submit(&reg, Path::new(work), feedback) {
        Ok(id) => {
            println!("benchmark record {id}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("bench submit refused: {e}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}
