//! `xynthex-e2e-serve <run-dir> <steps>`: the R-M4 gate variant served
//! for the frontend end to end test (XM4-20, X-M4 gate item 7), on a
//! scripted wall the test steps through stdin, so no result depends on wall
//! time.
//!
//! The protocol is one JSON object per line on standard output, and one
//! command per line on standard input:
//!
//! 1. `{"ws":"<addr>","operatorToken":..,"accountToken":..,"account":..}`
//!    once the WS edge is bound on 127.0.0.1:0.
//! 2. `{"parked":true}`: the driver waits at the run's start; the test
//!    subscribes, then sends `go`.
//! 3. `{"step":i}` for each of the `<steps>` scripted instants (one every
//!    10 simulated seconds from the run's 30th second): the driver waits
//!    there until the test's next command is pushed (one push per step).
//! 4. `{"sealed":{"inputHash":..,"outputHash":..}}` at the run's end; the
//!    test then sends `release <releaseT>` (the `releaseT` of the last
//!    `releaseEnd` it applied) and gets
//!    `{"expected":{"releaseSeq":..,"books":[[id,[[side,price,qty]..]]..]}}`,
//!    the core's books after the last input that release covers, from the
//!    run's tape (`xynthex_scenarios::observe`).
//!
//! Every wait is bounded (300 s, failure only); a failure prints
//! `{"error":..}` and exits 1.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use xynthex_driver::scheduler::{
    PushSignal, ScriptedWall, Speed, WallNanos, WallScript, WallSource, Woke,
};
use xynthex_gateway::diag::Protocol;
use xynthex_scenarios::observe::{books_after, release_seq_at};
use xynthex_scenarios::rfull::RFullConfig;
use xynthex_scenarios::rm4::{EXTERNAL, FEED, GATE};
use xynthex_scenarios::serve::{GatewayConfig, ServeConfig, serve_with};
use xynthex_types::{Decimal, SimTime};

const OPERATOR_TOKEN: &str = "e2e-operator";
const ACCOUNT_TOKEN: &str = "e2e-account";
/// A failure-only bound on every wait.
const BOUND: Duration = Duration::from_secs(300);

fn say(v: &serde_json::Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn fail(what: &str) -> ! {
    say(&json!({ "error": what }));
    std::process::exit(1);
}

/// The test's commands, one per line.
struct Commands(Mutex<Receiver<String>>);

impl Commands {
    fn next(&self) -> String {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recv_timeout(BOUND)
            .unwrap_or_else(|_| fail("no command from the test"))
    }
}

/// The scripted wall: it parks in its first sleep until `go`, then stops
/// at each step's instant until a push arrives; otherwise a sleep moves it
/// to its deadline at once, as `ScriptedWall` does.
#[derive(Clone)]
struct StepWall {
    wall: ScriptedWall,
    script: WallScript,
    steps: Arc<Vec<WallNanos>>,
    next: Arc<AtomicUsize>,
    started: Arc<AtomicBool>,
    commands: Arc<Commands>,
}

impl StepWall {
    fn await_push(signal: &PushSignal, step: usize) {
        for _ in 0..3_000_000 {
            if signal.is_raised() {
                return;
            }
            std::thread::sleep(Duration::from_micros(100));
        }
        fail(&format!("no push at step {step}"));
    }
}

impl WallSource for StepWall {
    fn now(&mut self) -> WallNanos {
        self.wall.now()
    }

    fn sleep_until(&mut self, deadline: WallNanos, signal: Option<&PushSignal>) -> Woke {
        if !self.started.swap(true, Ordering::SeqCst) {
            say(&json!({ "parked": true }));
            if self.commands.next() != "go" {
                fail("expected go");
            }
        }
        let Some(signal) = signal else {
            return self.wall.sleep_until(deadline, None);
        };
        if signal.is_raised() {
            return Woke::Push;
        }
        let i = self.next.load(Ordering::SeqCst);
        if let Some(&at) = self.steps.get(i)
            && at <= deadline
        {
            self.script.set(at);
            self.next.store(i + 1, Ordering::SeqCst);
            say(&json!({ "step": i }));
            Self::await_push(signal, i);
            return Woke::Push;
        }
        self.wall.sleep_until(deadline, Some(signal))
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, steps] = args.as_slice() else {
        eprintln!("usage: xynthex-e2e-serve <run-dir> <steps>");
        return ExitCode::from(2);
    };
    let dir = PathBuf::from(dir);
    let Ok(steps) = steps.parse::<u64>() else {
        eprintln!("bad step count");
        return ExitCode::from(2);
    };
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line.trim().to_owned()).is_err() {
                break;
            }
        }
    });
    let commands = Arc::new(Commands(Mutex::new(rx)));
    let scenario = RFullConfig::rm4_reduced(7, GATE.reduced_minutes);
    let ns = 1_000_000_000_u64;
    let w0: WallNanos = 5_000;
    let (wall, script) = ScriptedWall::new(w0);
    let wall = StepWall {
        wall,
        script,
        steps: Arc::new(
            (0..steps)
                .map(|i| w0 + (30 + 10 * i) * ns / GATE.k_scripted)
                .collect(),
        ),
        next: Arc::new(AtomicUsize::new(0)),
        started: Arc::new(AtomicBool::new(false)),
        commands: Arc::clone(&commands),
    };
    let Ok(speed) = Speed::new(Decimal::from(GATE.k_scripted)) else {
        fail("speed");
    };
    let cfg = ServeConfig {
        continuity: xynthex_scenarios::serve::Continuity::default(),
        history: None,
        previous_run: None,
        scenario: scenario.clone(),
        run_dir: dir.clone(),
        speed,
        gateway: GatewayConfig {
            listeners: vec![(
                Protocol::Ws,
                "127.0.0.1:0".parse().unwrap_or_else(|_| fail("address")),
            )],
            // The account's WS token is also its secret: order entry and
            // the account view need the proof (gateway.md 13.8.4).
            tokens: vec![(EXTERNAL, ACCOUNT_TOKEN.to_owned())],
            secrets: vec![(EXTERNAL, ACCOUNT_TOKEN.as_bytes().to_vec())],
            operator: Some((OPERATOR_TOKEN.to_owned(), FEED)),
            // Room for the whole run: the test's reader is never dropped.
            outbound_capacity: 1 << 22,
            ..GatewayConfig::default()
        },
    };
    let (_controls, controls) = channel();
    let served = serve_with(
        &cfg,
        wall,
        &controls,
        |_| Vec::new(),
        |bound| {
            let Some((_, addr)) = bound.iter().find(|(p, _)| *p == Protocol::Ws) else {
                fail("no WS listener");
            };
            say(&json!({
                "ws": addr.to_string(),
                "operatorToken": OPERATOR_TOKEN,
                "accountToken": ACCOUNT_TOKEN,
                "account": EXTERNAL.0,
            }));
        },
    )
    .unwrap_or_else(|e| fail(&format!("serve: {e:?}")));
    let Some(results) = served.manifest.results.as_ref() else {
        fail("not sealed");
    };
    let hex = |h: &[u8; 32]| h.iter().map(|b| format!("{b:02x}")).collect::<String>();
    say(&json!({ "sealed": {
        "inputHash": hex(&results.input_hash),
        "outputHash": hex(&results.output_hash),
    }}));
    let command = commands.next();
    let Some(at) = command
        .strip_prefix("release ")
        .and_then(|t| t.parse::<u64>().ok())
    else {
        fail("expected release <releaseT>");
    };
    let seq = match release_seq_at(&dir, &scenario, FEED, SimTime(at)) {
        Ok(Some(seq)) => seq,
        Ok(None) => fail("no release of the feed at that instant"),
        Err(e) => fail(&format!("tape: {e:?}")),
    };
    let books = books_after(&dir, &scenario, seq).unwrap_or_else(|e| fail(&format!("tape: {e:?}")));
    let books: Vec<serde_json::Value> = books
        .into_iter()
        .map(|(id, book)| {
            let levels: Vec<serde_json::Value> = book
                .into_iter()
                .map(|((side, price), qty)| json!([side, price.to_string(), qty.to_string()]))
                .collect();
            json!([id, levels])
        })
        .collect();
    say(&json!({ "expected": { "releaseSeq": seq.to_string(), "books": books } }));
    ExitCode::SUCCESS
}
