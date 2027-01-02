//! The `serve` composition root (`docs/design/gateway.md` 2; plan XM4-16):
//! an R-FULL scenario in paced mode with the gateway, run control (speed,
//! stop) through the operator's ingress handle, and the run files written
//! at the seal, so `xynthex replay` replays a sealed external run.
//!
//! One run of [`serve`]:
//!
//! 1. the configuration is checked with [`RFullConfig::validate_serve`]
//!    (external accounts need a declared external feed),
//!    and every listener address must be a loopback address unless
//!    [`GatewayConfig::allow_remote`] is set (vision 9, ADR 0012);
//! 2. `diag/` is written to a staging directory beside the run directory
//!    (the run writer creates the run directory itself, from the recorded
//!    inputs, after the seal) and moved into it at the end (gateway.md 10,
//!    "Placement");
//! 3. the session registry and the ingress queue, the hub on its own
//!    thread with the declared feeds, the gateway's `diag/` writer thread
//!    and the paced mode on the system wall clock are built; the driver runs
//!    on its own thread;
//! 4. this thread takes [`Control`]s (from the console, a signal, the REST
//!    operator endpoint) and pushes them through the operator handle. A stop
//!    that cannot enter the queue is retried; if the tape is not sealed
//!    within the stop grace after the first stop, the run is aborted
//!    unsealed and `diag/` records why (gateway.md 6.4);
//! 5. at the seal the run files are written, the hub and the `diag/` writer
//!    finish, and the counts of lost `diag/` lines are returned.
//!
//! The process opens no outbound connection: nothing here connects to
//! anything, and the edges only accept.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use std::collections::BTreeMap;
use xynthex_core::reference::CarriedFixings;
use xynthex_core::sessions::{
    ExternalAccount, MAX_EXTERNAL_ACCOUNTS, MAX_EXTERNAL_ENDOWMENT, MAX_INBOUND_LATENCY_NS,
    RESERVED_ACCOUNT,
};
use xynthex_core::venue::VenueOutput;
use xynthex_driver::diag::{AbortReason, DriverDiag};
use xynthex_driver::scheduler::{
    DriverStatus, HubGone, HubSink, IngressLimits, Paced, PacedAbort, PushError, RunEnd,
    RunResults, Speed, SystemWall, Trace, WallSource,
};
use xynthex_gateway::diag::{
    ClientText, DIAG_CHANNEL, DiagConfig, DiagEvent, DiagSender, GatewayLine, GatewayWriter,
    Protocol, spawn_writer, write_config,
};
use xynthex_gateway::feeds::{COLLATERAL_HELD, TRADES_KEPT};
use xynthex_gateway::hub::{
    Hub, NoticeSink, REQUEST_CAPACITY, RequestSender, VenueOutputs, inbox, spawn,
};
use xynthex_gateway::reports::REPORT_RETENTION;
use xynthex_gateway::{Credentials, Registry};
use xynthex_tape::diag::{DIAG, DiagFile, GATEWAY};
use xynthex_tape::manifest::Manifest;
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, InstrumentId, SimDuration, SimTime};

use crate::rfull::{RFullConfig, run_live};
use crate::rm2::Out;
use crate::run_files::{RunFileError, fingerprint_input, rfull_manifest, write_rfull_run_paced};

/// The gateway configuration (gateway.md 7.2): read by `serve`, never
/// recorded. Secrets are compared in constant time and never logged: its
/// `Debug` shows the accounts, never a secret or a token.
#[derive(Clone)]
pub struct GatewayConfig {
    /// Per account, its order entry secret.
    pub secrets: Vec<(AccountId, Vec<u8>)>,
    /// The ingress capacity `C`, reserve `R` and in-flight limit `F`.
    pub limits: IngressLimits,
    /// The hub's notice queue.
    pub hub_capacity: usize,
    /// The hub's request queue.
    pub request_capacity: usize,
    /// Each connection's outbound queue.
    pub outbound_capacity: usize,
    /// Records kept per account store (S7).
    pub report_retention: usize,
    /// Seconds of candle history the edge keeps per instrument and feed
    /// (XM8-24, `docs/design/candle-history.md`); 1 to one year.
    pub candle_history_s: u64,
    /// How long `serve` waits for the seal after the first stop.
    pub stop_grace: Duration,
    /// How long a session open waits for the core's answer (5.2 step 8):
    /// a FIX logon (on expiry `Logout` with `SessionLimit`, 12.3) and a WS
    /// `openSession` (13.8.4).
    pub open_wait: Duration,
    /// Connections over it are refused at accept.
    pub max_connections: usize,
    /// The listeners, by protocol.
    pub listeners: Vec<(Protocol, SocketAddr)>,
    /// Listeners may bind a non-loopback address. Off by default: a lab
    /// on loopback (plan XM4-16).
    pub allow_remote: bool,
    /// Per account, its WS and REST bearer token (7.2).
    pub tokens: Vec<(AccountId, String)>,
    /// The operator's token and the feed it reads (`operator_feed`, 7.2).
    pub operator: Option<(String, u32)>,
    /// Each FIX client `SenderCompID` and the account it is declared for
    /// (12.3): not secret.
    pub comp_ids: Vec<(String, AccountId)>,
    /// How the run is sealed: in `serve`, or closed and verified apart
    /// (`docs/design/seal-async.md`).
    pub seal: SealMode,
    /// The past runs the status shows, and the backlog cap counts.
    pub past_runs: Option<xynthex_ws::status::PastRuns>,
    /// With [`SealMode::Close`], the run holds in `starting` while this
    /// many runs are closed and not yet verified.
    pub max_pending: usize,
    /// The verifier `serve` keeps alive while closed runs wait (one at a
    /// time, by the runs directory's lock): the program and its arguments,
    /// to which `serve` appends the runs directory; for example
    /// `nice -n 19 ionice -c3 xynthex verify --next`. `None`: `serve`
    /// starts none.
    pub verifier: Option<Vec<String>>,
    /// Optional 32-byte Ed25519 verifying key enabling signed bearer tokens
    /// across REST, WS, FIX (with dynamic `SenderCompID`), SBE-OE, and SBE-MD
    /// (ADR 0019).
    pub signed_auth_public_key: Option<[u8; 32]>,
    /// Default market-data feed id granted to verified Ed25519 signed tokens.
    pub signed_auth_feed: u32,
    /// Optional allowed CORS origin for cross-origin browser REST requests
    /// when REST/WS are served on a separate TLS port (ADR 0019).
    pub cors_origin: Option<String>,
    /// The edge rate limits (issue #27; ADR "edge rate limits"): order
    /// entry on every protocol and REST, per account and per client
    /// address. Off by default; the container's entrypoint turns them on
    /// with [`RateLimits::defaults`](xynthex_gateway::RateLimits::defaults).
    pub rate_limits: xynthex_gateway::RateLimits,
    /// REST order entry (issue #24, ADR 0022): on by default in `serve`.
    pub rest_orders: xynthex_ws::RestOrders,
}

/// How `serve` seals its run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SealMode {
    /// The run is replayed and sealed before `serve` returns.
    #[default]
    Sync,
    /// The run is closed (its inputs and live hash written) and verified
    /// later by `xynthex verify` (`docs/design/seal-async.md`).
    Close,
}

impl std::fmt::Debug for GatewayConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const REDACTED: &str = "<redacted>";
        f.debug_struct("GatewayConfig")
            .field("secrets", &accounts_of(&self.secrets))
            .field("limits", &self.limits)
            .field("hub_capacity", &self.hub_capacity)
            .field("request_capacity", &self.request_capacity)
            .field("outbound_capacity", &self.outbound_capacity)
            .field("report_retention", &self.report_retention)
            .field("stop_grace", &self.stop_grace)
            .field("open_wait", &self.open_wait)
            .field("max_connections", &self.max_connections)
            .field("listeners", &self.listeners)
            .field("allow_remote", &self.allow_remote)
            .field("tokens", &accounts_of(&self.tokens))
            .field(
                "operator",
                &self.operator.as_ref().map(|(_, feed)| (REDACTED, *feed)),
            )
            .field("comp_ids", &self.comp_ids)
            .field("seal", &self.seal)
            .field("past_runs", &self.past_runs)
            .field("max_pending", &self.max_pending)
            .field("candle_history_s", &self.candle_history_s)
            .field("verifier", &self.verifier)
            .field("signed_auth", &self.signed_auth_public_key.is_some())
            .field("signed_auth_feed", &self.signed_auth_feed)
            .field("cors_origin", &self.cors_origin)
            .field("rate_limits", &self.rate_limits)
            .field("rest_orders", &self.rest_orders)
            .finish()
    }
}

/// The accounts of a list of secrets or tokens, each value redacted.
fn accounts_of<T>(values: &[(AccountId, T)]) -> Vec<(AccountId, &'static str)> {
    values.iter().map(|(a, _)| (*a, "<redacted>")).collect()
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            secrets: Vec::new(),
            limits: IngressLimits::default(),
            hub_capacity: xynthex_driver::scheduler::HUB_CAPACITY,
            request_capacity: REQUEST_CAPACITY,
            outbound_capacity: xynthex_gateway::outbound::OUTBOUND_CAPACITY,
            report_retention: REPORT_RETENTION,
            stop_grace: Duration::from_secs(30),
            open_wait: Duration::from_secs(10),
            max_connections: 256,
            listeners: Vec::new(),
            allow_remote: false,
            tokens: Vec::new(),
            operator: None,
            comp_ids: Vec::new(),
            seal: SealMode::Sync,
            past_runs: None,
            max_pending: 2,
            candle_history_s: xynthex_gateway::candles::CANDLE_HISTORY_S,
            verifier: None,
            signed_auth_public_key: None,
            signed_auth_feed: 0,
            cors_origin: None,
            rate_limits: xynthex_gateway::RateLimits::default(),
            rest_orders: xynthex_ws::RestOrders {
                enabled: true,
                ..xynthex_ws::RestOrders::default()
            },
        }
    }
}

/// What one `serve` run is. Its `Debug` redacts the gateway's secrets and
/// tokens.
#[derive(Debug, Clone)]
pub struct ServeConfig {
    /// The scenario, with its external accounts and feeds.
    pub scenario: RFullConfig,
    /// The run directory; it must not exist yet.
    pub run_dir: PathBuf,
    /// The starting speed factor `k`.
    pub speed: Speed,
    /// The gateway configuration.
    pub gateway: GatewayConfig,
    /// Soft continuity across runs: whether and from where the run
    /// continues the previous one (see [`continue_from_carry`]).
    pub continuity: Continuity,
    /// The persistent history store (XM9-M1b), off when `None`.
    pub history: Option<HistoryConfig>,
    /// The previous run's totals of the accounts carried from it (ADR
    /// 0026 addendum), set by [`restore_account_carry`]: `previousRun` of
    /// `GET /api/v1/account`. Display only, never in the manifest.
    pub previous_run: Option<crate::account_carry::PreviousRun>,
}

/// The soft continuity settings of a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Continuity {
    /// The configuration asks to continue from the carry of the previous
    /// run (`"continue": true`).
    pub resume: bool,
    /// Where the carry is read from and written to at the run's end,
    /// `<runs_dir>/carry.json`; `None` without a `runs_dir`.
    pub carry: Option<PathBuf>,
    /// The preset the scenario was built from, part of the carry's
    /// identity; empty for a scenario built in code.
    pub preset: String,
    /// The configuration declares `scenario.start`: it wins over the carry.
    pub explicit_start: bool,
    /// The configuration declares `scenario.s0`: it wins over the carry.
    pub explicit_s0: bool,
    /// Where the accounts opened during runs (ADR 0019) are kept for the
    /// next runs, `<runs_dir>/accounts.json` ([`KeptAccounts`]); `None`
    /// without a `runs_dir`.
    pub accounts: Option<PathBuf>,
}

/// The file name of the carry in the runs directory.
pub const CARRY_FILE: &str = "carry.json";

/// The file name, in the runs directory, of the accounts opened during
/// runs (ADR 0019), kept for the next runs ([`KeptAccounts`]).
pub const ACCOUNTS_FILE: &str = "accounts.json";

/// The most accounts [`KeptAccounts`] holds. More than a run declares
/// ([`MAX_EXTERNAL_ACCOUNTS`]): the others are kept, and a run opens one
/// when `xynthex-auth` asks for it (QA N155).
const MAX_KEPT_ACCOUNTS: usize = 65_536;

/// The accounts opened during runs through `admin/account/open` (guests,
/// Google sign ups; ADR 0019), kept in the runs directory so every later
/// run declares them as external accounts from its start: their order
/// sessions, account views and collateral views work at once, also for a
/// client that reconnects to the next run with the token it already holds
/// and never asks `xynthex-auth` again (QA batch 2, bug D). An account
/// keeps its opening balance plus the deposits accepted since; a retired
/// account (`admin/revoke` naming it: a guest's logout or expiry) is
/// forgotten. The file is written whole after each change (a temporary
/// file, then a rename). `serve` reads it before the run
/// ([`restore_accounts`]); nothing in the run reads it, so it never
/// reaches a record.
#[derive(Debug)]
pub struct KeptAccounts {
    path: PathBuf,
    accounts: Mutex<BTreeMap<AccountId, ExternalAccount>>,
}

impl KeptAccounts {
    /// The accounts kept at `path`; none when the file is missing or
    /// unreadable (a corrupt file is replaced at the next change).
    #[must_use]
    pub fn open(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            accounts: Mutex::new(read_kept(path)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<AccountId, ExternalAccount>> {
        self.accounts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The kept accounts, by id.
    #[must_use]
    pub fn accounts(&self) -> Vec<ExternalAccount> {
        self.lock().values().copied().collect()
    }

    /// Keeps `account` unless it is kept already. A later open of the same
    /// account, as `xynthex-auth` repeats at each token, keeps its balance
    /// (the deposits stay) and takes only its interactive sessions, so an
    /// account kept with an older number (a role change, or one kept
    /// before ADR 0022) has the asked one from the next run on. Returns
    /// `true` if newly kept. `account.max_sessions` is the interactive
    /// sessions: the run adds the REST slot ([`with_rest_slots`]).
    pub fn keep(&self, account: ExternalAccount) -> bool {
        let mut kept = self.lock();
        if let Some(a) = kept.get_mut(&account.account) {
            if a.max_sessions != account.max_sessions && account.max_sessions > 0 {
                a.max_sessions = account.max_sessions;
                write_kept(&self.path, &kept);
            }
            return false;
        }
        if kept.len() >= MAX_KEPT_ACCOUNTS {
            return false;
        }
        kept.insert(account.account, account);
        write_kept(&self.path, &kept);
        true
    }

    /// A deposit (or withdrawal) queued for a kept account: its balance
    /// for the next runs, within `0..=MAX_EXTERNAL_ENDOWMENT`.
    pub fn adjust(&self, account: AccountId, cash: i128, base: i128) {
        let mut kept = self.lock();
        let Some(a) = kept.get_mut(&account) else {
            return;
        };
        let bound = |v: i128| v.clamp(0, MAX_EXTERNAL_ENDOWMENT);
        a.cash = CashQ(bound(a.cash.0.saturating_add(cash)));
        a.base = BaseQ(bound(a.base.0.saturating_add(base)));
        write_kept(&self.path, &kept);
    }

    /// The kept cash and base of `account`, `None` when it is not kept.
    #[must_use]
    pub fn balance(&self, account: AccountId) -> Option<(CashQ, BaseQ)> {
        self.lock().get(&account).map(|a| (a.cash, a.base))
    }

    /// A retired account: no later run declares it.
    pub fn forget(&self, account: AccountId) {
        let mut kept = self.lock();
        if kept.remove(&account).is_some() {
            write_kept(&self.path, &kept);
        }
    }
}

fn read_kept(path: &Path) -> BTreeMap<AccountId, ExternalAccount> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return BTreeMap::new();
    };
    if v["version"].as_u64() != Some(1) {
        return BTreeMap::new();
    }
    let one = |a: &serde_json::Value| -> Option<ExternalAccount> {
        let num = |f: &str| a[f].as_str()?.parse::<i128>().ok();
        Some(ExternalAccount {
            account: AccountId(u32::try_from(a["account"].as_u64()?).ok()?),
            cash: CashQ(num("cash")?),
            base: BaseQ(num("base")?),
            inbound_latency_ns: a["inbound_latency_ns"].as_u64().unwrap_or(0),
            max_sessions: u32::try_from(a["max_sessions"].as_u64()?).ok()?,
            cancel_on_disconnect: a["cancel_on_disconnect"].as_bool().unwrap_or(true),
            feed: FeedId(u32::try_from(a["feed"].as_u64()?).ok()?),
        })
    };
    v["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(one)
        .take(MAX_KEPT_ACCOUNTS)
        .map(|a| (a.account, a))
        .collect()
}

fn write_kept(path: &Path, kept: &BTreeMap<AccountId, ExternalAccount>) {
    let accounts: Vec<serde_json::Value> = kept
        .values()
        .map(|a| {
            serde_json::json!({
                "account": a.account.0,
                "cash": a.cash.0.to_string(),
                "base": a.base.0.to_string(),
                "inbound_latency_ns": a.inbound_latency_ns,
                "max_sessions": a.max_sessions,
                "cancel_on_disconnect": a.cancel_on_disconnect,
                "feed": a.feed.0,
            })
        })
        .collect();
    let text = serde_json::json!({ "version": 1, "accounts": accounts }).to_string() + "\n";
    let tmp = path.with_extension("json.tmp");
    let written = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, path));
    if let Err(e) = written {
        eprintln!(
            "serve: the kept accounts were not written to {}: {e}",
            path.display()
        );
    }
}

/// The file name, in the runs directory, of the revocations later runs
/// keep ([`KeptRevocations`]).
pub const REVOCATIONS_FILE: &str = "revocations.json";

/// How long a revocation that names no expiry is kept: the longest life of
/// an API key (365 days).
const REVOCATION_FALLBACK_SECS: u64 = 365 * 24 * 60 * 60;

/// The revocations `xynthex-auth` sent (`admin/revoke`: a key's `jti`, a
/// deleted guest's account), kept in the runs directory so every later
/// run's verifier refuses them from its start (issue #26): the verifier of
/// a run lives in memory only, so without them a revoked key would log on
/// again once the run restarts. Each is kept until every token it names
/// has expired (`expires_at` of the request; 365 days without one) and
/// dropped after. Written whole after each change (a temporary file, then
/// a rename); nothing in the run reads it, so it never reaches a record.
#[derive(Debug)]
pub struct KeptRevocations {
    path: PathBuf,
    kept: Mutex<Revocations>,
}

#[derive(Debug, Default)]
struct Revocations {
    jtis: BTreeMap<String, u64>,
    accounts: BTreeMap<AccountId, u64>,
}

impl KeptRevocations {
    /// The revocations kept at `path` still in force at `now` (Unix
    /// seconds); none when the file is missing or unreadable.
    #[must_use]
    pub fn open(path: &Path, now: u64) -> Self {
        let mut kept = read_revocations(path);
        kept.jtis.retain(|_, until| *until > now);
        kept.accounts.retain(|_, until| *until > now);
        Self {
            path: path.to_owned(),
            kept: Mutex::new(kept),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Revocations> {
        self.kept
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Revokes every kept `jti` and account on `verifier`.
    pub fn apply(&self, verifier: &xynthex_gateway::auth::SignedTokenVerifier) {
        let kept = self.lock();
        for jti in kept.jtis.keys() {
            verifier.revoke_jti(jti.clone());
        }
        for account in kept.accounts.keys() {
            verifier.revoke_account(*account);
        }
    }

    /// Keeps a revocation until `until` (or 365 days after `now`); a
    /// later one of the same `jti` or account keeps the later bound.
    pub fn keep(
        &self,
        jti: Option<&str>,
        account: Option<AccountId>,
        until: Option<u64>,
        now: u64,
    ) {
        if jti.is_none() && account.is_none() {
            return;
        }
        let until = until.unwrap_or_else(|| now.saturating_add(REVOCATION_FALLBACK_SECS));
        let mut kept = self.lock();
        if let Some(jti) = jti {
            let e = kept.jtis.entry(jti.to_owned()).or_insert(until);
            *e = (*e).max(until);
        }
        if let Some(account) = account {
            let e = kept.accounts.entry(account).or_insert(until);
            *e = (*e).max(until);
        }
        kept.jtis.retain(|_, u| *u > now);
        kept.accounts.retain(|_, u| *u > now);
        write_revocations(&self.path, &kept);
    }

    /// How many `jti`s and accounts are kept (tests).
    #[must_use]
    pub fn counts(&self) -> (usize, usize) {
        let kept = self.lock();
        (kept.jtis.len(), kept.accounts.len())
    }
}

fn read_revocations(path: &Path) -> Revocations {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Revocations::default();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Revocations::default();
    };
    if v["version"].as_u64() != Some(1) {
        return Revocations::default();
    }
    let jtis = v["jtis"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| Some((e["jti"].as_str()?.to_owned(), e["until"].as_u64()?)))
        .collect();
    let accounts = v["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some((
                AccountId(u32::try_from(e["account"].as_u64()?).ok()?),
                e["until"].as_u64()?,
            ))
        })
        .collect();
    Revocations { jtis, accounts }
}

fn write_revocations(path: &Path, kept: &Revocations) {
    let jtis: Vec<serde_json::Value> = kept
        .jtis
        .iter()
        .map(|(jti, until)| serde_json::json!({ "jti": jti, "until": until }))
        .collect();
    let accounts: Vec<serde_json::Value> = kept
        .accounts
        .iter()
        .map(|(a, until)| serde_json::json!({ "account": a.0, "until": until }))
        .collect();
    let text =
        serde_json::json!({ "version": 1, "jtis": jtis, "accounts": accounts }).to_string() + "\n";
    let tmp = path.with_extension("json.tmp");
    let written = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, path));
    if let Err(e) = written {
        eprintln!(
            "serve: the revocations were not written to {}: {e}",
            path.display()
        );
    }
}

/// Declares the accounts kept by earlier runs ([`KeptAccounts`]) as
/// external accounts of this run, from its start, beside the configured
/// ones (a configured account wins). An account the run could not declare
/// (its feed is not declared, its id is an agent's or reserved) is left
/// out with a warning; the run starts either way. Returns the warnings.
///
/// Above the external account cap the accounts with something to lose go
/// first: the ones whose balance or positions in the previous run's
/// account carry are not their opening ones. Then the newest. One left out
/// has its opening balance, and opens with it when `xynthex-auth` asks
/// again (QA N155).
pub fn restore_accounts(cfg: &mut ServeConfig) -> Vec<String> {
    let mut warnings = Vec::new();
    let Some(path) = cfg.continuity.accounts.clone() else {
        return warnings;
    };
    let kept = read_kept(&path);
    if kept.is_empty() {
        return warnings;
    }
    let before = cfg.scenario.external.clone();
    let agents = crate::rfull::agent_ids(&cfg.scenario);
    let feeds: Vec<u32> = cfg.scenario.external_feeds.iter().map(|f| f.id).collect();
    let mut fit: Vec<ExternalAccount> = Vec::new();
    for (id, a) in kept {
        if before.iter().any(|e| e.account == id) {
            continue;
        }
        let why = if id == RESERVED_ACCOUNT || agents.contains(&id.0) {
            Some("an agent's or a reserved id")
        } else if !feeds.contains(&a.feed.0) {
            Some("its feed is not declared")
        } else if a.max_sessions == 0
            || !(0..=MAX_EXTERNAL_ENDOWMENT).contains(&a.cash.0)
            || !(0..=MAX_EXTERNAL_ENDOWMENT).contains(&a.base.0)
            || a.inbound_latency_ns > MAX_INBOUND_LATENCY_NS
        {
            Some("its terms")
        } else {
            None
        };
        if let Some(why) = why {
            warnings.push(format!("kept account {} not declared: {why}", id.0));
            continue;
        }
        fit.push(a);
    }
    let room = MAX_EXTERNAL_ACCOUNTS.saturating_sub(before.len());
    if fit.len() > room {
        let used = used_accounts(cfg);
        fit.sort_by_key(|a| std::cmp::Reverse((used.contains(&a.account), a.account)));
        let lost = fit[room..]
            .iter()
            .filter(|a| used.contains(&a.account))
            .count();
        warnings.push(format!(
            "{} kept account(s) not declared: the external account cap ({MAX_EXTERNAL_ACCOUNTS}); {lost} of them with a carry",
            fit.len() - room
        ));
        fit.truncate(room);
    }
    let restored = fit.len();
    cfg.scenario.external.extend(fit);
    cfg.scenario.external.sort_by_key(|e| e.account);
    if let Err(field) = cfg.scenario.validate_serve() {
        warnings.push(format!(
            "the kept accounts were not declared: the scenario refused them ({field})"
        ));
        cfg.scenario.external = before;
    } else if restored > 0 {
        warnings.push(format!(
            "{restored} kept account(s) declared from {}",
            path.display()
        ));
    }
    warnings
}

/// The accounts of the previous run's account carry with something to
/// lose: a position, or a balance that is not their kept one. Empty when
/// this run does not continue the previous one or the carry is unusable.
fn used_accounts(cfg: &ServeConfig) -> std::collections::BTreeSet<AccountId> {
    account_carry_path(&cfg.continuity)
        .filter(|_| cfg.continuity.resume)
        .and_then(|p| crate::account_carry::AccountCarry::read(&p).ok())
        .map(|c| {
            c.accounts
                .iter()
                .filter(|a| !a.positions.is_empty() || a.kept != Some((a.cash, a.base)))
                .map(|a| a.account)
                .collect()
        })
        .unwrap_or_default()
}

/// Where the account carry (ADR 0026) is read from and written to:
/// `<runs_dir>/account_carry.json`, beside the carry; `None` without a
/// `runs_dir`.
#[must_use]
pub fn account_carry_path(c: &Continuity) -> Option<PathBuf> {
    c.carry
        .as_ref()
        .map(|p| p.with_file_name(crate::account_carry::ACCOUNT_CARRY_FILE))
}

/// Accounts continue with their run (ADR 0026): a run that continues the
/// previous one (`"continue": true`) declares each external account of the
/// previous run's account carry with the balances and the open positions
/// it ended with ([`crate::account_carry::restore`]). Called after
/// [`restore_accounts`], so the accounts opened during earlier runs are
/// declared already. A missing or unreadable carry leaves the accounts as
/// configured, with a warning. Returns the warnings.
pub fn restore_account_carry(cfg: &mut ServeConfig) -> Vec<String> {
    if !cfg.continuity.resume {
        return Vec::new();
    }
    let Some(path) = account_carry_path(&cfg.continuity) else {
        return Vec::new();
    };
    if !path.exists() {
        return vec![format!(
            "no account carry at {}: the accounts start as configured",
            path.display()
        )];
    }
    let carry = match crate::account_carry::AccountCarry::read(&path) {
        Ok(c) => c,
        Err(why) => {
            return vec![format!(
                "the account carry is unusable ({why}): the accounts start as configured"
            )];
        }
    };
    let kept = cfg
        .continuity
        .accounts
        .as_deref()
        .map(read_kept)
        .unwrap_or_default();
    let warnings = crate::account_carry::restore(&mut cfg.scenario, &carry, &kept);
    cfg.previous_run = Some(carry.previous_run(&cfg.scenario));
    warnings
}

/// The account carry of a run that ended (ADR 0026): every external
/// account of its ledger (the agents' are left out), with the kept
/// accounts' file as it is now.
fn account_carry_of(
    cfg: &ServeConfig,
    scenario: &RFullConfig,
    run_id: &str,
    live: &crate::rfull::RFullRun,
) -> crate::account_carry::AccountCarry {
    let ledger = live.venue.exchange().ledger();
    let agents = crate::rfull::agent_ids(scenario);
    let accounts: Vec<AccountId> = ledger
        .participants()
        .filter(|a| !agents.contains(&a.0))
        .collect();
    let kept = cfg
        .continuity
        .accounts
        .as_deref()
        .map(read_kept)
        .unwrap_or_default();
    crate::account_carry::AccountCarry::of_ledger(
        scenario,
        run_id,
        live.venue.references().index(),
        ledger,
        &accounts,
        &kept,
    )
}

/// Whether the run keeps a REST slot per account (ADR 0022): REST order
/// entry is on and a WS or REST listener serves it.
#[must_use]
pub fn rest_slot_on(cfg: &ServeConfig) -> bool {
    cfg.gateway.rest_orders.enabled
        && cfg
            .gateway
            .listeners
            .iter()
            .any(|(p, _)| matches!(p, Protocol::Ws | Protocol::Rest))
}

/// `cfg` with every external account declared to the core with its REST
/// slot (ADR 0022). Outside the core an account's `max_sessions` is its
/// interactive sessions (WS, FIX, SBE): in the configuration, in the kept
/// accounts (`accounts.json`) and in what `admin/account/open` is asked.
/// With REST order entry on, the run declares each to the core with one
/// more, the REST session's, here and only here (and in
/// `admin/account/open` for an account opened during the run), so the
/// REST session never takes an interactive slot whatever the account's
/// history: an account kept before REST order entry existed, a Google
/// account, a static account. The registry counts the two kinds apart
/// ([`Registry::set_rest_slot`]).
#[must_use]
pub fn with_rest_slots(cfg: &ServeConfig) -> ServeConfig {
    let mut out = cfg.clone();
    if rest_slot_on(cfg) {
        for e in &mut out.scenario.external {
            e.max_sessions = e.max_sessions.saturating_add(1);
        }
    }
    out
}

/// The largest `carry.json` read, in bytes; a larger file is refused.
const CARRY_MAX_BYTES: u64 = 4096;

/// How far a carried index may stray from the preset's initial value, as a
/// ratio either way: beyond it the carry is refused as implausible.
const CARRY_MAX_RATIO: u32 = 1000;

/// What one run hands to the next (soft continuity): its final simulated
/// instant, its last published index and its last fundamental value, and
/// the identity of the scenario it ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carry {
    /// The time of the run's last applied input.
    pub t: SimTime,
    /// The last published index.
    pub index: Decimal,
    /// The last fundamental value (informative: the next run starts from
    /// the index).
    pub fundamental: Decimal,
    /// The preset of the run that wrote it.
    pub preset: String,
    /// The hash of the configuration a continuation must share
    /// ([`scenario_identity`]).
    pub identity: String,
    /// The settlement windows open at the run's end (ADR 0025 addendum):
    /// per expiry after `t` whose window opened before it, its start, the
    /// samples fixed by then (this run's and the ones it carried) and
    /// their exact sum. `None` in a carry written before they were
    /// recorded: a window open at the next start is then cut to that run.
    pub windows: Option<Vec<CarriedFixings>>,
}

impl Carry {
    /// The carry as `carry.json` holds it: integers and decimals as strings.
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut v = serde_json::json!({
            "version": 2,
            "t": self.t.0.to_string(),
            "index": self.index.to_string(),
            "fundamental": self.fundamental.to_string(),
            "preset": self.preset,
            "identity": self.identity,
        });
        // Optional, so a carry of this version reads with or without it
        // (an older build ignores it).
        if let Some(windows) = &self.windows {
            v["windows"] = windows
                .iter()
                .map(|w| {
                    serde_json::json!({
                        "expiry": w.expiry.0.to_string(),
                        "start": w.start.0.to_string(),
                        "count": w.count.to_string(),
                        "sum": w.sum.to_string(),
                    })
                })
                .collect();
        }
        v.to_string() + "\n"
    }

    /// Reads `carry.json`; `None` if a field is missing or wrong.
    #[must_use]
    pub fn from_json(text: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        if v["version"].as_u64() != Some(2) {
            return None;
        }
        let dec = |f: &str| v[f].as_str()?.parse::<Decimal>().ok();
        let int = |x: &serde_json::Value| x.as_str()?.parse::<u64>().ok();
        let window = |w: &serde_json::Value| -> Option<CarriedFixings> {
            let w = CarriedFixings {
                expiry: SimTime(int(&w["expiry"])?),
                start: SimTime(int(&w["start"])?),
                count: int(&w["count"])?,
                sum: w["sum"].as_str()?.parse::<Decimal>().ok()?,
            };
            (w.start < w.expiry && w.sum >= Decimal::ZERO).then_some(w)
        };
        let windows = match &v["windows"] {
            serde_json::Value::Null => None,
            w => Some(
                w.as_array()?
                    .iter()
                    .map(window)
                    .collect::<Option<Vec<_>>>()?,
            ),
        };
        let carry = Self {
            t: SimTime(v["t"].as_str()?.parse().ok()?),
            index: dec("index")?,
            fundamental: dec("fundamental")?,
            preset: v["preset"].as_str()?.to_owned(),
            identity: v["identity"].as_str()?.to_owned(),
            windows,
        };
        (carry.fundamental > Decimal::ZERO && carry.index > Decimal::ZERO).then_some(carry)
    }

    /// Writes the carry to `path` atomically: a temporary file beside it,
    /// synced, then renamed over it.
    ///
    /// # Errors
    ///
    /// The I/O error of the write, sync or rename.
    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        use std::io::Write as _;
        let tmp = path.with_extension("json.tmp");
        {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(self.to_json().as_bytes())?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, path)?;
        if let Some(dir) = path.parent() {
            // The rename is durable once the directory is synced.
            if let Ok(d) = std::fs::File::open(dir) {
                let _ = d.sync_all();
            }
        }
        Ok(())
    }
}

/// The identity of a scenario for soft continuity: a hash of the fields a
/// continued run must share with the run it continues (the calendar, the
/// fundamental's parameters but its initial value, the fundamental step,
/// the strike rule but its centre value, the funding and premium
/// intervals, the market profile) and the preset's name. Seed, length and
/// start may differ.
///
/// Of the market profile it takes the sizes, spreads and ladder of the
/// base makers, the option surface and the noise weights, written as the
/// profile was before it had a roster of linear makers
/// ([`crate::rfull::LinearMakers`]): the makers start every run flat, so a
/// run continues the index, the clock and the accounts of one with another
/// roster, and the first run of a build with the roster continues the
/// carry of the run before it. A test pins the identity of the `seconds`
/// preset.
#[must_use]
pub fn scenario_identity(preset: &str, s: &RFullConfig) -> String {
    /// The identity's part of a market profile, written as the derived
    /// `Debug` of the profile before the roster: its name and those field
    /// names are in the hashed text.
    struct Market(crate::rfull::MarketProfile);
    impl std::fmt::Debug for Market {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let m = &self.0;
            f.debug_struct("MarketProfile")
                .field("linear_size", &m.linear_size)
                .field("linear_half_spread", &m.linear_half_spread)
                .field("linear_ladder", &m.linear_ladder)
                .field("options_half_spread", &m.options_half_spread)
                .field("vol", &m.vol)
                .field("noise_weights", &m.noise_weights)
                .finish()
        }
    }
    let market = s.market.map(Market);
    let c = &s.calendar;
    let f = &s.fundamental;
    let k = &s.strikes;
    let text = format!(
        "preset={preset};day={};anchor={};anchor_day={};expiry={};lead={};\
         mu={};sigma={};jump_rate={};jump_mean={};jump_std={};step={};\
         strikes={},{:?},{:?},{:?};funding={};premium={};market={:?}",
        c.day.0,
        c.anchor_instant.0,
        c.anchor_day,
        c.expiry_time_of_day.0,
        c.min_listing_lead.0,
        f.mu,
        f.sigma,
        f.jump_rate,
        f.jump_mean,
        f.jump_std,
        s.step.0,
        k.count,
        k.spacing_bps,
        k.spacing_days,
        k.refresh_interval.map(|d| d.0),
        s.funding.0,
        s.premium_interval.0,
        market,
    );
    xynthex_tape::manifest::hash_bytes(text.as_bytes())[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// How a run's start was chosen from the carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Continued {
    /// The run starts at the carried instant, aligned up to the schedule
    /// grid, and value; the start.
    Carried(Carry, SimTime),
    /// The carried instant would put a listed expiry in the run: it starts
    /// [`AFTER_EXPIRY`] after that expiry instead, aligned up to the
    /// schedule grid, at the carried value; the start.
    AfterExpiry(Carry, SimTime),
    /// No usable carry: the run starts as configured; the reason.
    Fallback(String),
}

/// The gap after an expiry instant a continued run starts at, before the
/// alignment to the schedule grid.
pub const AFTER_EXPIRY: SimDuration = SimDuration(1_000_000_000);

/// `t` rounded up to a multiple of `grid`, `None` past the clock.
fn align_up(t: SimTime, grid: SimDuration) -> Option<SimTime> {
    let rem = t.0 % grid.0;
    if rem == 0 {
        Some(t)
    } else {
        t.0.checked_add(grid.0 - rem).map(SimTime)
    }
}

/// Reads the carry at `path`, bounded in size; the reason it is unusable.
fn read_carry(path: &Path) -> Result<Carry, String> {
    use std::io::Read as _;
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut text = String::new();
    f.take(CARRY_MAX_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if text.len() as u64 > CARRY_MAX_BYTES {
        return Err(format!("{}: corrupt (too large)", path.display()));
    }
    Carry::from_json(&text).ok_or_else(|| format!("{}: corrupt", path.display()))
}

/// Applies the carry of the previous run to `cfg` when it asks to continue
/// (soft continuity). The scenario starts at the carried instant, rounded
/// up to [`RFullConfig::schedule_grid`] so the index, marks, option marks
/// and premium samples keep their phase, with the carried index as its
/// fundamental's initial value and strike centre (`I_t = S_t`). A run that
/// settles inside it ([`RFullConfig::allow_roll`]: the `seconds` and
/// `short` presets, ADR 0025) keeps that start, expiry or not. For any other
/// scenario, if a listed expiry would fall in the run, it starts
/// [`AFTER_EXPIRY`] after that expiry, aligned the same way.
///
/// An explicit `scenario.start` or `scenario.s0` in the configuration wins
/// over the carried one; each override is returned in the warnings. A
/// missing, corrupt or implausible carry, one written by another scenario
/// (its identity differs), or a start the scenario refuses, leaves `cfg`
/// as configured: the caller logs the fallback.
pub fn continue_from_carry(cfg: &mut ServeConfig) -> (Continued, Vec<String>) {
    let mut warnings = Vec::new();
    let c = &cfg.continuity;
    let Some(path) = c.carry.clone().filter(|_| c.resume) else {
        return (
            Continued::Fallback("no continue requested".to_owned()),
            warnings,
        );
    };
    let carry = match read_carry(&path) {
        Ok(carry) => carry,
        Err(why) => return (Continued::Fallback(why), warnings),
    };
    let identity = scenario_identity(&c.preset, &cfg.scenario);
    if carry.preset != c.preset || carry.identity != identity {
        return (
            Continued::Fallback(format!(
                "the carry is of another scenario: preset {:?} identity {}, this run's preset {:?} identity {identity}",
                carry.preset, carry.identity, c.preset
            )),
            warnings,
        );
    }
    let s0 = cfg.scenario.fundamental.s0;
    let ratio = Decimal::from(CARRY_MAX_RATIO);
    if carry.index > s0 * ratio || carry.index * ratio < s0 {
        return (
            Continued::Fallback(format!(
                "the carried index {} is implausible (more than {CARRY_MAX_RATIO} times off {s0})",
                carry.index
            )),
            warnings,
        );
    }
    let mut scenario = cfg.scenario.clone();
    if c.explicit_s0 {
        warnings.push(format!(
            "the configured s0 {s0} wins over the carried index {}",
            carry.index
        ));
    } else {
        // The run starts from the last published index, the only
        // fundamental the agents and clients see (`I_t = S_t` at each
        // publication): its first index is the previous run's last. The
        // kernel's steps after that publication, inside one index
        // interval, are not carried; the process is Markov in its value,
        // so this is a continuation in law. The strike spacing follows it
        // (`strikes.s0`), snapped to a round step (ECON 3.7), so the chain
        // keeps its width around the index with round strikes.
        scenario.fundamental.s0 = carry.index;
        scenario.strikes.s0 = carry.index;
    }
    let mut skipped = false;
    if c.explicit_start {
        warnings.push(format!(
            "the configured start {} wins over the carried t {}",
            scenario.start.0, carry.t.0
        ));
    } else {
        let grid = scenario.schedule_grid();
        let Some(start) = align_up(carry.t, grid) else {
            return (
                Continued::Fallback("the start overflows the clock".to_owned()),
                warnings,
            );
        };
        scenario.start = start;
        if !scenario.allow_roll
            && let Some(expiry) = first_listed_expiry(&scenario).filter(|e| *e <= scenario.end())
        {
            // The rule `validate` refuses; at most one expiry is skipped,
            // the next listed one is a day later.
            let Some(after) = expiry
                .0
                .checked_add(AFTER_EXPIRY.0)
                .and_then(|t| align_up(SimTime(t), grid))
            else {
                return (
                    Continued::Fallback("the start overflows the clock".to_owned()),
                    warnings,
                );
            };
            scenario.start = after;
            skipped = true;
        }
    }
    // A declared start or value breaks the continuity the samples need:
    // the windows are cut to the run, as without a carry.
    if !c.explicit_start && !c.explicit_s0 && scenario.rolls_in_run() {
        scenario.carried_fixings = carried_windows(&scenario, &carry, &mut warnings);
    }
    if !scenario.carried_fixings.is_empty()
        && let Err(field) = scenario.validate_serve()
    {
        warnings.push(format!(
            "the carried settlement windows are refused ({field}): an open window is cut to this run"
        ));
        scenario.carried_fixings.clear();
    }
    if let Err(field) = scenario.validate_serve() {
        return (
            Continued::Fallback(format!("the carried start is refused: {field}")),
            warnings,
        );
    }
    let start = scenario.start;
    cfg.scenario = scenario;
    let continued = if skipped {
        Continued::AfterExpiry(carry, start)
    } else {
        Continued::Carried(carry, start)
    };
    (continued, warnings)
}

/// The settlement windows a run continued at `scenario.start` takes from
/// `carry` (ADR 0025 addendum): per expiry it lists whose window `(T - W,
/// T]` opened before its start, the samples fixed so far, so the window
/// keeps its full extent and settles at the TWAP of all of it.
///
/// A window the carry recorded goes on from its start with its count and
/// sum. One that opened after the previous run's last instant starts at
/// `T - W` with none. The samples after the previous run's last fixing,
/// up to and with the start, are the index the previous run ended at: a
/// run fixes from one second after its start, its index at the start is
/// that carried index (`I_{t_0} = S_0`), and no run published another in
/// between (ECON 7: a stale index is still a sample). That is the
/// start's own sample at every run change, and more after a stop or a
/// deploy, which ends a run off the schedule grid (the start is aligned
/// up to it); those are logged.
/// A carry an older build wrote records no window: every open window is
/// cut to the run's span, `(t_0, T]`, as that build did. A window the
/// carry does not account for (one inconsistent with the start) is cut
/// the same way, with a warning.
fn carried_windows(
    scenario: &RFullConfig,
    carry: &Carry,
    warnings: &mut Vec<String>,
) -> Vec<CarriedFixings> {
    let t0 = scenario.start;
    let delta = crate::rm2::constants().reference.fixing_interval.0;
    let cal = &scenario.calendar;
    let Ok(grid) = xynthex_core::calendar::grid_at(cal, t0, true) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for n in grid.option_days() {
        let Ok(expiry) = cal.expiry(n) else {
            continue;
        };
        let Some(open) = expiry.0.checked_sub(scenario.window.0) else {
            continue;
        };
        if open >= t0.0 || delta == 0 {
            // Not open at the start: the run takes the whole window.
            continue;
        }
        let cut = |why: &str| {
            format!(
                "the settlement window of expiry {} is cut to this run: {why}",
                expiry.0
            )
        };
        let recorded = carry
            .windows
            .as_ref()
            .and_then(|ws| ws.iter().find(|w| w.expiry == expiry));
        let (start, count, sum) = match (&carry.windows, recorded) {
            // A carry an older build wrote: cut, as that build did.
            (None, _) => continue,
            (Some(_), Some(w)) => (w.start.0, w.count, w.sum),
            (Some(_), None) if open >= carry.t.0 => (open, 0, Decimal::ZERO),
            (Some(_), None) => {
                warnings.push(cut("the carry does not record its fixings"));
                continue;
            }
        };
        let last = count.checked_mul(delta).and_then(|d| start.checked_add(d));
        let Some(last) = last.filter(|l| {
            start >= open
                && *l <= t0.0
                && (expiry.0 - start).is_multiple_of(delta)
                && (t0.0 - l).is_multiple_of(delta)
        }) else {
            warnings.push(cut("its carried fixings do not end at the start"));
            continue;
        };
        let gap = (t0.0 - last) / delta;
        let filled = Decimal::from(gap)
            .checked_mul(carry.index)
            .and_then(|g| g.checked_add(sum));
        let (Some(sum), Some(count)) = (filled, count.checked_add(gap)) else {
            warnings.push(cut("its sum overflows"));
            continue;
        };
        if count == 0 {
            continue;
        }
        if gap > 1 {
            warnings.push(format!(
                "the settlement window of expiry {}: {gap} sample(s) between the previous run's last fixing and the start fixed at the carried index {}",
                expiry.0, carry.index
            ));
        }
        out.push(CarriedFixings {
            expiry,
            start: SimTime(start),
            count,
            sum,
        });
    }
    out
}

/// The settlement windows open at a run's end (ADR 0025 addendum): each
/// window of an expiry after `t` that opened before `t`, with the samples
/// fixed by then. A window whose sum no `Decimal` holds exactly is left
/// out: the next run cuts it to its own span.
fn open_windows(live: &crate::rfull::RFullRun, t: SimTime) -> Vec<CarriedFixings> {
    live.venue
        .references()
        .windows()
        .filter(|w| w.start() < t && w.expiry() > t)
        .filter_map(|w| {
            Some(CarriedFixings {
                expiry: w.expiry(),
                start: w.start(),
                count: w.fixed_count(),
                sum: w.exact_sum().ok()?,
            })
        })
        .collect()
}

/// The first option expiry listed at the scenario's start, the one
/// `validate` refuses inside the run.
fn first_listed_expiry(scenario: &RFullConfig) -> Option<SimTime> {
    let cal = &scenario.calendar;
    let grid = xynthex_core::calendar::initial_grid(cal, scenario.start, true).ok()?;
    cal.expiry(*grid.option_days().first()?).ok()
}

/// The history store opened for a run (XM9-M1b): what the hub and the
/// WS edge write and read through, and its writer, which the WS edge
/// closes at its stop.
struct OpenHistory {
    feed: u32,
    sender: xynthex_history::HistorySender,
    reader: Arc<xynthex_history::Reader>,
    writer: Option<xynthex_history::WriterHandle>,
}

/// Opens the history store when it is configured and a WS or REST
/// listener serves it. A store that does not open leaves the run without
/// it, loudly: its status says `failed`, its routes 503.
fn open_history(cfg: &ServeConfig) -> Option<OpenHistory> {
    let h = cfg.history.as_ref()?;
    if !cfg
        .gateway
        .listeners
        .iter()
        .any(|(p, _)| matches!(p, Protocol::Ws | Protocol::Rest))
    {
        return None;
    }
    let reader = Arc::new(xynthex_history::Reader::new(&h.settings.path));
    let (sender, writer) = match xynthex_history::spawn(h.settings.clone()) {
        Ok((sender, writer)) => (sender, Some(writer)),
        Err(e) => {
            eprintln!("serve: the history store did not open: {e}");
            (xynthex_history::HistorySender::not_opened(&e), None)
        }
    };
    Some(OpenHistory {
        feed: h.feed,
        sender,
        reader,
        writer,
    })
}

/// Now, Unix ns (display only: the history store's run rows).
fn unix_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

/// The persistent history store's settings (XM9-M1b,
/// `docs/design/history-store.md`): the store follows the history feed's
/// release schedule; every feed reads it.
#[derive(Debug, Clone)]
pub struct HistoryConfig {
    /// The store's file and its writer's settings.
    pub settings: xynthex_history::Settings,
    /// The external feed whose releases are written.
    pub feed: u32,
}

/// The run's fee schedules and margin parameters as the WS edge publishes
/// them (XM8-14): the R-FULL constants and the scenario's margin rule, the
/// ones its ledger and admission use.
#[must_use]
pub fn run_economics(scenario: &RFullConfig) -> xynthex_ws::economics::Economics {
    let k = crate::rm2::constants();
    xynthex_ws::economics::Economics::new(
        &k.linear_fees,
        &k.option_fees,
        &k.margin,
        &scenario.margin_rule,
    )
}

/// The run's funding terms as the WS edge publishes them (QA item 10):
/// the parameters and first funding instant of the run's venue, so a
/// perpetual's `mark` carries the rate its next funding would publish
/// and when. `None` if the first instant is past the clock.
#[must_use]
pub fn run_funding(scenario: &RFullConfig) -> Option<xynthex_ws::FundingTerms> {
    Some(xynthex_ws::FundingTerms {
        params: crate::rfull::funding_params(scenario),
        first: scenario.first_funding(scenario.start)?,
        grid: scenario.funds_on_epoch_grid(),
    })
}

/// What the hub prices each position's margin with (XM8-16): the R-FULL
/// M2 rates and `c_q` under the M2 rule; `None` under the scenario rule,
/// which margins the account as one portfolio with no per-position split.
#[must_use]
pub fn hub_margin(
    rule: &xynthex_core::scenario_margin::MarginRule,
) -> Option<(
    xynthex_core::ledger::collateral::MarginParams,
    xynthex_types::CashQuantum,
)> {
    rule.pm().is_none().then(|| {
        (
            crate::rm2::constants().margin,
            xynthex_types::CashQuantum::MICRO,
        )
    })
}

/// One run control (gateway.md 6.4): only the operator sends them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// A speed change to `k`.
    Speed(Decimal),
    /// The operator's stop: the loop seals the tape (CORE 2.3).
    Stop,
    /// The process was told to end (a second signal): abort now if the
    /// tape is not sealed.
    Abort,
    /// Dynamic external account opening (ADR 0019).
    AccountOpen(xynthex_core::venue::AccountOpen),
    /// Mid-run balance adjustment / deposit (ADR 0019).
    AccountAdjust(xynthex_core::venue::AccountAdjust),
}

/// Why `serve` refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    /// The configuration is refused before anything starts.
    #[error("configuration: {0}")]
    Config(&'static str),
    /// A listener would bind a non-loopback address.
    #[error("listener {0} is not a loopback address")]
    Remote(SocketAddr),
    /// The run directory exists already.
    #[error("the run directory {0} exists")]
    RunDirExists(PathBuf),
    /// A file of the run could not be written.
    #[error("run files: {0:?}")]
    RunFiles(RunFileError),
    /// The tape was not sealed within the stop grace, or the process was
    /// told to end: the run is aborted unsealed and cannot be replayed.
    #[error("aborted unsealed: {0:?}")]
    Unsealed(AbortReason),
    /// The driver thread panicked.
    #[error("the driver thread panicked")]
    DriverPanicked,
    /// A listener could not be started.
    #[error("listener {0}: {1}")]
    Listener(&'static str, String),
}

/// Why a sealed run ended early, when it was not the console or a signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EarlyEnd {
    /// An edge ended before the seal: `serve` stopped the run.
    Edge {
        /// The edge.
        name: &'static str,
        /// Its error, or `None` when its thread ended with `Ok` or panicked.
        error: Option<String>,
    },
}

/// What a sealed `serve` run left.
#[derive(Debug)]
pub struct Served {
    /// The manifest written with the results: with [`SealMode::Close`],
    /// the live run's, written to `pending.xm` until the run is verified.
    pub manifest: Manifest,
    /// The run was closed, not sealed: `xynthex verify` seals it.
    pub closed: bool,
    /// How the run ended.
    pub end: RunEnd,
    /// `diag/driver.jsonl` lines lost (a failed write).
    pub driver_lost: u64,
    /// `diag/gateway.jsonl` lines lost by the file, and events refused by
    /// the full channel to its writer thread.
    pub gateway_lost: (u64, u64),
    /// The edge that ended the run early, if one did.
    pub early: Option<EarlyEnd>,
}

/// What the edges get from `serve` to start: the registry for sessions,
/// the hub's request queue, the credentials, and the `diag/` channel.
#[derive(Clone)]
pub struct EdgeContext {
    /// The session registry.
    pub registry: Arc<Registry>,
    /// The hub's request queue.
    pub requests: RequestSender<Out>,
    /// The credentials of the accounts.
    pub credentials: Arc<Credentials>,
    /// The gateway's `diag/` channel.
    pub diag: DiagSender,
}

/// One started edge (a listener and its connection tasks): its name, for
/// the report, how `serve` learns that it ended, and how it stops it. An
/// edge that ends before the seal (a dead listener, its runtime gone) ends
/// the run: `serve` stops it as the operator would, so the tape seals and
/// the run replays (the dead listener note).
pub struct EdgeHandle {
    /// The edge, e.g. `"fix"`.
    pub name: &'static str,
    /// The addresses it bound, by protocol: a listener configured on port
    /// 0 has its port here.
    pub addrs: Vec<(Protocol, SocketAddr)>,
    /// `None` while the edge runs; `Some(why)` once it ended on its own
    /// (`why` is `None` when it gave no reason).
    pub ended: Box<dyn FnMut() -> Option<Option<String>> + Send>,
    /// Stops the edge after the seal; its sessions have had the protocol's
    /// end message from the hub's seal notice. `false` when a thread of the
    /// edge did not end within the cleanup bound, 2 s (it is reported on stderr
    /// and left detached; it may still hold a `diag/` sender).
    pub stop: Box<dyn FnOnce() -> bool + Send>,
}

impl EdgeHandle {
    /// An edge that runs on `thread`: it ended when the thread did, with
    /// its `Err` as the reason. The thread ends on the seal notice; stopping
    /// the edge joins it within the cleanup bound, 2 s, and says whether it
    /// ended.
    #[must_use]
    pub fn of_thread(
        name: &'static str,
        thread: std::thread::JoinHandle<Result<(), String>>,
    ) -> Self {
        let thread = Arc::new(Mutex::new(Some(thread)));
        let stopped = Arc::clone(&thread);
        let take = |t: &Mutex<Option<std::thread::JoinHandle<Result<(), String>>>>| {
            t.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        };
        Self {
            name,
            addrs: Vec::new(),
            ended: Box::new(move || {
                let mut guard = thread
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if guard
                    .as_ref()
                    .is_some_and(std::thread::JoinHandle::is_finished)
                {
                    let t = guard.take()?;
                    Some(t.join().ok().and_then(Result::err))
                } else {
                    None
                }
            }),
            // The thread may hold a `diag/` sender (its `EdgeContext`), so
            // the writer's unbounded join needs it gone: joined within the
            // cleanup bound, and `false` (named on stderr) on a miss.
            stop: Box::new(move || {
                let Some(t) = take(&stopped) else {
                    return true;
                };
                let ended = join_within(t, CLEANUP_BOUND).is_some();
                if !ended {
                    eprintln!(
                        "serve: edge {name}: its thread did not end after stop; left detached"
                    );
                }
                ended
            }),
        }
    }
}

/// Checks a configuration as `serve` would, starting nothing.
///
/// # Errors
///
/// [`ServeError::Config`] or [`ServeError::Remote`].
pub fn check(cfg: &ServeConfig) -> Result<(), ServeError> {
    cfg.scenario.validate_serve().map_err(ServeError::Config)?;
    if !cfg.gateway.allow_remote
        && let Some((_, addr)) = cfg
            .gateway
            .listeners
            .iter()
            .find(|(_, a)| !a.ip().is_loopback())
    {
        return Err(ServeError::Remote(*addr));
    }
    let accounts: Vec<AccountId> = cfg.scenario.external.iter().map(|e| e.account).collect();
    if cfg
        .gateway
        .secrets
        .iter()
        .any(|(a, _)| !accounts.contains(a))
    {
        return Err(ServeError::Config("secrets.account"));
    }
    if cfg
        .gateway
        .tokens
        .iter()
        .any(|(a, _)| !accounts.contains(a))
    {
        return Err(ServeError::Config("tokens.account"));
    }
    // What the hub and the credentials would refuse, refused here, before
    // `serve` creates `diag/`: the run is never started.
    if cfg.gateway.secrets.iter().any(|(_, s)| s.is_empty()) {
        return Err(ServeError::Config("secrets.empty"));
    }
    if cfg
        .gateway
        .comp_ids
        .iter()
        .any(|(_, a)| !accounts.contains(a))
    {
        return Err(ServeError::Config("comp_ids.account"));
    }
    if cfg
        .gateway
        .listeners
        .iter()
        .any(|(p, _)| *p == Protocol::Fix)
        && cfg.gateway.comp_ids.is_empty()
    {
        return Err(ServeError::Config("comp_ids.empty"));
    }
    // The FIX edge refuses an account with CompIDs fewer than its sessions
    // (gateway.md 12.3): refused here, before `diag/`, not as a listener
    // that fails once the run has started.
    if cfg
        .gateway
        .listeners
        .iter()
        .any(|(p, _)| *p == Protocol::Fix)
        && cfg.scenario.external.iter().any(|e| {
            let listed = cfg
                .gateway
                .comp_ids
                .iter()
                .filter(|(_, a)| *a == e.account)
                .count();
            listed > 0 && listed < usize::try_from(e.max_sessions).unwrap_or(usize::MAX)
        })
    {
        return Err(ServeError::Config("comp_ids.sessions"));
    }
    let feeds: Vec<u32> = cfg.scenario.external_feeds.iter().map(|f| f.id).collect();
    if cfg
        .scenario
        .external
        .iter()
        .any(|e| !feeds.contains(&e.feed.0))
    {
        return Err(ServeError::Config("external.feed"));
    }
    if cfg
        .gateway
        .operator
        .as_ref()
        .is_some_and(|(_, feed)| !feeds.contains(feed))
    {
        return Err(ServeError::Config("operator.feed"));
    }
    // The WS server answers REST on its own address (13.8.3).
    let addr_of = |p| {
        cfg.gateway
            .listeners
            .iter()
            .find(|(q, _)| *q == p)
            .map(|(_, a)| *a)
    };
    if let (Some(ws), Some(rest)) = (addr_of(Protocol::Ws), addr_of(Protocol::Rest))
        && ws != rest
    {
        return Err(ServeError::Config("listeners.rest"));
    }
    Ok(())
}

/// The staging directory of `diag/`, beside the run directory.
fn staging_of(run_dir: &Path) -> PathBuf {
    let mut name = run_dir
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(".diag-staging");
    run_dir.with_file_name(name)
}

/// Runs one `serve` run to its end: the scheduled stop, an operator stop,
/// or an abort. `start_edges` gets the edges' context once everything is
/// built and before the driver starts; `controls` carries the operator's
/// run control.
///
/// # Errors
///
/// [`ServeError`].
pub fn serve(
    cfg: &ServeConfig,
    controls: &Receiver<Control>,
    start_edges: impl FnOnce(EdgeContext) -> Vec<EdgeHandle>,
) -> Result<Served, ServeError> {
    serve_with(cfg, SystemWall::new(), controls, start_edges, |_| {})
}

/// [`serve`] on `wall`, with `ready` called once every edge is bound and
/// the driver is taking inputs (its run has started, so a logon is opened
/// without waiting for the run's setup), with the addresses the edges
/// bound: a listener on port 0 takes a port of the system's choosing, and
/// `ready` names it. A driver that ends before it starts calls `ready`
/// anyway; the run then ends as it would have. `wall` paces the driver and
/// gives every `diag/` reading; its clones must share one reading
/// (`SystemWall` copies share their origin, `ScriptedWall` clones its
/// script), so a scripted gate run can test `serve` itself (XM4-20). The
/// stop grace and `open_wait` are real time either way: they bound the
/// process, not the simulation. A `Stop` or `Abort` sent during the
/// driver's setup is acted on once the run starts. When the driver ends
/// before it starts, `ready` is still called and a logon then gets
/// `RunEnded`, so a supervisor sees the run over at once.
///
/// # Errors
///
/// [`ServeError`].
pub fn serve_with<W: WallSource + Clone + Send + 'static>(
    cfg: &ServeConfig,
    wall: W,
    controls: &Receiver<Control>,
    start_edges: impl FnOnce(EdgeContext) -> Vec<EdgeHandle>,
    ready: impl FnOnce(&[(Protocol, SocketAddr)]),
) -> Result<Served, ServeError> {
    check(cfg)?;
    if cfg.run_dir.exists() {
        return Err(ServeError::RunDirExists(cfg.run_dir.clone()));
    }
    // Every external account with its REST slot (ADR 0022): from here on
    // its `max_sessions` is the core's, the interactive ones plus one.
    let with_slots = with_rest_slots(cfg);
    let cfg = &with_slots;
    let scenario = &cfg.scenario;
    let gw = &cfg.gateway;
    // `diag/`, staged beside the run directory.
    let staging = staging_of(&cfg.run_dir);
    let manifest = rfull_manifest(scenario, fingerprint_input())
        .map_err(|e| ServeError::RunFiles(RunFileError::Tape(e)))?;
    // `ExecutionId` (CORE 7.1): random, diagnostic only, never hashed;
    // the first line of `diag/driver.jsonl` and `diag/gateway.jsonl`.
    let execution = execution_id();
    let driver_diag = DriverDiag::create(&staging, &execution);
    // The registry, the hub and the credentials: `check` refused what
    // they would refuse, so these cannot fail here.
    let (mut ingress, registry) = Registry::with_ingress(
        gw.limits,
        scenario.start,
        driver_diag.clone(),
        scenario.external.clone(),
    );
    let registry = registry.with_limits(gw.report_retention, gw.outbound_capacity);
    // Before any edge: the FIX edge numbers its CompIDs by the interactive
    // sessions, which the REST slot leaves out.
    registry.set_rest_slot(rest_slot_on(cfg));
    // The history store (XM9-M1b) opens before the hub, which writes the
    // accounts' fills and cash rows into it (ADR 0026 addendum).
    let history = open_history(cfg);
    let account_sink = history.as_ref().map(|h| {
        xynthex_ws::fills_history::HistorySink::new(h.sender.clone(), &manifest.run.run_id)
    });
    let hub = Hub::new(Arc::clone(&registry))
        .with_feeds(
            &scenario.external_feeds,
            scenario.external.iter().map(|e| (e.account, e.feed.0)),
            TRADES_KEPT,
            COLLATERAL_HELD,
        )
        .map_err(|_| ServeError::Config("external.feed"))?
        .with_margin(hub_margin(&scenario.margin_rule))
        .with_hedged(scenario.hedged.iter().copied());
    let hub = match &account_sink {
        Some(sink) => {
            sink.started(unix_ns(), scenario.start.0);
            hub.with_account_log(Box::new(sink.clone()))
        }
        None => hub,
    };
    let credentials =
        Credentials::new(gw.secrets.clone()).map_err(|_| ServeError::Config("secrets.empty"))?;
    // One origin for every reading: the copies share it.
    // Every reading comes from `wall` and its clones, which share it.
    let diag_wall = wall.clone();
    let (diag, diag_thread) = spawn_writer(
        GatewayWriter::new(DiagFile::create(&staging, GATEWAY, &execution)),
        DIAG_CHANNEL,
        move || {
            let mut w = diag_wall.clone();
            w.now()
        },
    );
    let _ = write_config(
        &staging,
        &DiagConfig {
            ingress_capacity: gw.limits.capacity(),
            ingress_reserve: gw.limits.reserve(),
            in_flight: gw.limits.in_flight(),
            hub_capacity: gw.hub_capacity,
            outbound_capacity: gw.outbound_capacity,
            listeners: gw
                .listeners
                .iter()
                .map(|(p, a)| (*p, a.to_string()))
                .collect(),
            stop_grace_ms: u64::try_from(gw.stop_grace.as_millis()).unwrap_or(u64::MAX),
            report_retention: u64::try_from(gw.report_retention).unwrap_or(u64::MAX),
            max_connections: gw.max_connections,
            operator_feed: gw
                .operator
                .as_ref()
                .map(|(_, feed)| xynthex_types::FeedId(*feed)),
        },
        &execution,
    );
    let (sink, requests, notices) = inbox::<Out>(gw.hub_capacity, gw.request_capacity);
    let hub_thread = spawn(notices, hub);
    // From here every error goes through `Started::fail`.
    let mut started = Started {
        registry: Arc::clone(&registry),
        driver_diag: Some(driver_diag.clone()),
        now: reader(&wall),
        staging: staging.clone(),
        diag: Some(diag.clone()),
        diag_thread: Some(diag_thread),
        hub_thread: Some(hub_thread),
        sink: Some(sink),
        edges: Vec::new(),
        driver: None,
        abort: None,
    };
    let operator = ingress.handles().operator();
    let credentials = Arc::new(credentials);
    // The REST operator endpoint's run control: into this loop, like the
    // console's, so the stop grace and the retry are the same.
    let (rest_tx, rest_controls) = std::sync::mpsc::channel();
    let sealed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // The run's phase and wall times for the WS and REST edge (XM8-BE1):
    // display only, never a record.
    let run_state = Arc::new(xynthex_ws::RunState::new());
    let packages = Arc::new(xynthex_ws::status::Packages::default());
    run_state.set_packages(Arc::clone(&packages));
    let runs = cfg.continuity.accounts.as_deref().and_then(Path::parent);
    let mut roster = runs.and_then(|r| crate::roster::RosterStore::open(&cfg.scenario, r));
    let mut actors = crate::board::actors(&cfg.scenario);
    if let Some(r) = &roster {
        r.name(&mut actors, &cfg.scenario);
    }
    let venue = Arc::new(xynthex_ws::venue_state::VenueState::new(actors));
    run_state.set_venue(Arc::clone(&venue));
    // The changes of the actors while this run goes on (ADR 0033).
    let changes = Arc::new(crate::live_actors::LiveActors::default());
    if let Some(r) = &mut roster {
        r.attach(&cfg.scenario, Arc::clone(&changes), Arc::clone(&venue));
    }
    let watch = crate::rfull::Watch {
        packages,
        venue,
        live: roster.is_some().then(|| Arc::clone(&changes)),
    };
    // The revocations of earlier runs (issue #26), next to the kept
    // accounts: this run's verifier refuses them from its start.
    let revocations = cfg.continuity.accounts.as_deref().map(|accounts| {
        KeptRevocations::open(
            &accounts.with_file_name(REVOCATIONS_FILE),
            xynthex_gateway::auth::now_unix_secs(),
        )
    });
    let shared_verifier = match cfg.gateway.signed_auth_public_key {
        Some(key) => Some(
            xynthex_gateway::auth::SignedTokenVerifier::from_bytes(&key)
                .map_err(|_| ServeError::Config("signed_auth.key"))?
                .closing_expired()
                .map_err(|_| ServeError::Config("signed_auth: no key expiry thread"))?,
        ),
        None => None,
    };
    if let (Some(v), Some(r)) = (&shared_verifier, &revocations) {
        r.apply(v);
    }
    let control: Arc<dyn xynthex_ws::RunControl> = Arc::new(ServeControl {
        tx: std::sync::Mutex::new(rest_tx),
        sealed: Arc::clone(&sealed),
        state: Arc::clone(&run_state),
        kept: cfg.continuity.accounts.as_deref().map(KeptAccounts::open),
        revocations,
        roster,
        runs: runs.map(Path::to_owned),
    });
    // One limiter for every order entry edge (issue #27): an account's
    // and an address's buckets are shared across protocols.
    let rate_limiter = xynthex_gateway::RateLimiter::new(cfg.gateway.rate_limits.clone());
    let guards = (shared_verifier.clone(), rate_limiter);
    let ws = match start_ws(
        cfg,
        history,
        &manifest.run.run_id,
        Arc::clone(&run_state),
        requests.clone(),
        xynthex_ws::OrderPort {
            registry: Arc::clone(&registry),
            credentials: Arc::clone(&credentials),
        },
        control,
        guards.clone(),
    ) {
        Ok(ws) => ws,
        Err(e) => {
            // This sender too: the writer `fail` joins ends once every
            // sender is gone (1.1.0 hung here on a refused FIX edge).
            drop(diag);
            return Err(started.fail(AbortReason::Listener, e));
        }
    };
    started.edges.extend(ws);
    let fix = match start_fix(
        cfg,
        Arc::clone(&registry),
        Arc::clone(&credentials),
        requests.clone(),
        (diag.clone(), reader(&wall)),
        guards.clone(),
    ) {
        Ok(fix) => fix,
        Err(e) => {
            // This sender too: the writer `fail` joins ends once every
            // sender is gone (1.1.0 hung here on a refused FIX edge).
            drop(diag);
            return Err(started.fail(AbortReason::Listener, e));
        }
    };
    started.edges.extend(fix);
    // `k_cash` per instrument from the listings the driver commits: a
    // report on an instrument comes after its listing, so the edge reads
    // it synchronously, never from the hub.
    let specs = Specs::default();
    let sbe = match start_sbe(
        cfg,
        Arc::clone(&registry),
        Arc::clone(&credentials),
        specs.clone(),
        (diag.clone(), reader(&wall)),
        guards,
    ) {
        Ok(sbe) => sbe,
        Err(e) => {
            // This sender too: the writer `fail` joins ends once every
            // sender is gone (1.1.0 hung here on a refused FIX edge).
            drop(diag);
            return Err(started.fail(AbortReason::Listener, e));
        }
    };
    started.edges.extend(sbe);
    let sbe_md = match start_sbe_md(cfg, requests.clone(), Arc::clone(&sealed), shared_verifier) {
        Ok(md) => md,
        Err(e) => {
            // This sender too: the writer `fail` joins ends once every
            // sender is gone (1.1.0 hung here on a refused FIX edge).
            drop(diag);
            return Err(started.fail(AbortReason::Listener, e));
        }
    };
    started.edges.extend(sbe_md);
    let more = start_edges(EdgeContext {
        registry: Arc::clone(&registry),
        requests,
        credentials,
        diag: diag.clone(),
    });
    drop(diag);
    started.edges.extend(more);
    let bound: Vec<(Protocol, SocketAddr)> = started
        .edges
        .iter()
        .flat_map(|e| e.addrs.iter().copied())
        .collect();
    // The past runs, read off the request path from now on: the status
    // shows the previous run and the failed verifications while the run
    // holds too.
    let mut verifier = gw
        .past_runs
        .as_ref()
        .filter(|_| gw.seal == SealMode::Close)
        .and_then(|past| {
            gw.verifier
                .clone()
                .map(|cmd| crate::seal_async::Supervisor::new(cmd, past.clone()))
        });
    if let Some(past) = gw.past_runs.clone() {
        xynthex_ws::RunState::set_past(&run_state, past);
    }
    // The backlog cap (seal-async.md 2): with `max_pending` runs closed
    // and not yet verified, the run holds in `starting`, its status saying
    // why, until one is. A verifier is kept alive meanwhile; a stop ends
    // the hold at once, with no run directory.
    let mut held_speed = None;
    // The accounts opened meanwhile: this run read the kept ones before the
    // hold, so they are opened as it starts (QA N86).
    let mut held_opens = Vec::new();
    if let Some(past) = gw.past_runs.clone()
        && gw.seal == SealMode::Close
    {
        let mut console_gone = false;
        while past.pending() >= gw.max_pending.max(1) {
            run_state.set_waiting(true);
            if let Some(v) = verifier.as_mut() {
                v.tick();
            }
            let control = match rest_controls.try_recv() {
                Ok(c) => Some(c),
                Err(_) if console_gone => {
                    std::thread::sleep(Duration::from_millis(100));
                    None
                }
                Err(_) => match controls.recv_timeout(Duration::from_millis(100)) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Disconnected) => {
                        console_gone = true;
                        None
                    }
                    Err(RecvTimeoutError::Timeout) => None,
                },
            };
            match control {
                Some(Control::Stop | Control::Abort) => {
                    // The verifier is left running, as at a live run's
                    // end: its replay is not cut (in the container, the
                    // container's exit ends it).
                    eprintln!("serve: stopped while waiting for a verification; no run started");
                    return Err(started.fail(
                        AbortReason::Signal,
                        ServeError::Unsealed(AbortReason::Signal),
                    ));
                }
                // The console's speed change: the run starts at it.
                Some(Control::Speed(k)) => held_speed = Some(k),
                Some(Control::AccountOpen(open)) => held_opens.push(open),
                Some(Control::AccountAdjust(_)) | None => {}
            }
        }
        run_state.set_waiting(false);
        run_state.refresh_past();
    }
    // The driver, paced on the system wall clock.
    let abort = PacedAbort::new(ingress.signal());
    started.abort = Some(abort.clone());
    let (taking_tx, taking_rx) = std::sync::mpsc::channel();
    let mut mode = Paced::with_diag(wall.clone(), cfg.speed, scenario.start, driver_diag.clone())
        .with_signal(ingress.signal())
        .with_abort(abort)
        .with_started(taking_tx);
    let run_cfg = scenario.clone();
    let Some(sink) = started.sink.take() else {
        unreachable!("the sink is taken once")
    };
    let mut sink = ListingTap {
        inner: sink,
        specs,
        ended: Arc::clone(&sealed),
        state: Arc::clone(&run_state),
    };
    let driver = match std::thread::Builder::new().name("driver".into()).spawn({
        // The REST endpoint refuses run control (409) from the moment
        // the driver's run ends, not only once this loop sees it: a
        // stop after the end is never answered 202 and dropped.
        let ended = Arc::clone(&sealed);
        let state = Arc::clone(&run_state);
        move || {
            let live = run_live(&run_cfg, &mut mode, &mut ingress, &mut sink, Some(watch));
            ended.store(true, std::sync::atomic::Ordering::SeqCst);
            state.set_sealing(xynthex_ws::status::unix_now());
            live
        }
    }) {
        Ok(driver) => driver,
        Err(_) => return Err(started.fail(AbortReason::DriverPanicked, ServeError::DriverPanicked)),
    };
    started.driver = Some(driver);
    // `ready` once the driver takes inputs; an error means the mode was
    // dropped unsent (the driver ended first).
    if taking_rx.recv().is_ok() {
        run_state.set_live(xynthex_ws::status::unix_now());
    }
    ready(&bound);
    // Run control until the driver ends.
    let mut stop_since: Option<Instant> = None;
    let mut stop_pending = false;
    let mut console_gone = false;
    let mut early: Option<EarlyEnd> = None;
    if let Some(k) = held_speed {
        let _ = operator.try_speed_change(k);
    }
    for open in held_opens {
        let _ = operator.try_account_open(open);
    }
    while !started.driver_finished() {
        if let Some(v) = verifier.as_mut() {
            v.tick();
        }
        // An edge that ends before the seal stops the run.
        if early.is_none()
            && let Some((name, error)) = started
                .edges
                .iter_mut()
                .find_map(|e| (e.ended)().map(|why| (e.name, why)))
        {
            eprintln!("serve: edge {name} ended before the seal; stopping the run");
            if let Some(diag) = &started.diag {
                diag.send(DiagEvent::Line(GatewayLine::EdgeEnded {
                    wall: (started.now)(),
                    edge: name,
                    error: error.as_deref().map(|e| ClientText::new(e.as_bytes())),
                }));
            }
            early = Some(EarlyEnd::Edge { name, error });
            stop_since.get_or_insert_with(Instant::now);
            stop_pending = true;
        }
        // The console's controls, or, once its sender is gone (`serve`
        // with no console), the REST endpoint's alone: either wait blocks
        // for at most the tick, so the loop never spins.
        let control = match rest_controls.try_recv() {
            Ok(c) => Ok(c),
            Err(_) if console_gone => match rest_controls.recv_timeout(Duration::from_millis(50)) {
                Err(RecvTimeoutError::Disconnected) => {
                    // No control can come any more: wait the tick.
                    std::thread::sleep(Duration::from_millis(50));
                    Err(RecvTimeoutError::Timeout)
                }
                other => other,
            },
            Err(_) => match controls.recv_timeout(Duration::from_millis(50)) {
                Err(RecvTimeoutError::Disconnected) => {
                    console_gone = true;
                    Err(RecvTimeoutError::Timeout)
                }
                other => other,
            },
        };
        match control {
            Ok(Control::Speed(k)) => {
                let _ = operator.try_speed_change(k);
            }
            Ok(Control::Stop) => {
                stop_since.get_or_insert_with(Instant::now);
                stop_pending = true;
            }
            Ok(Control::Abort) => {
                return Err(started.fail(
                    AbortReason::Signal,
                    ServeError::Unsealed(AbortReason::Signal),
                ));
            }
            Ok(Control::AccountOpen(open)) => {
                let _ = operator.try_account_open(open);
            }
            Ok(Control::AccountAdjust(adjust)) => {
                let _ = operator.try_account_adjust(adjust);
            }
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
        }
        if stop_pending {
            // Retried only while the queue is full (gateway.md 6.4); any
            // other refusal ends the retry at once.
            // `try_stop`: `stop` would retry inside, holding this loop
            // and its grace check while the queue stays full.
            match operator.try_stop() {
                Err(PushError::Full) => {}
                Ok(_) | Err(_) => stop_pending = false,
            }
        }
        if stop_since.is_some_and(|s| s.elapsed() > gw.stop_grace) && !started.driver_finished() {
            return Err(started.fail(
                AbortReason::StopGrace,
                ServeError::Unsealed(AbortReason::StopGrace),
            ));
        }
    }
    // The REST endpoint refuses run control from here on (409); the driver
    // thread already set it when its run ended.
    sealed.store(true, std::sync::atomic::Ordering::SeqCst);
    let Some(driver) = started.driver.take() else {
        unreachable!("the driver was started")
    };
    let live = match driver.join() {
        Ok(live) => live,
        Err(_) => return Err(started.fail(AbortReason::DriverPanicked, ServeError::DriverPanicked)),
    };
    let Some(end) = live.results.as_ref().map(|r| r.end) else {
        return Err(started.fail(AbortReason::Tape, ServeError::Unsealed(AbortReason::Tape)));
    };
    let closed = gw.seal == SealMode::Close;
    let written = if closed {
        crate::seal_async::close(
            &cfg.run_dir,
            scenario,
            &live,
            fingerprint_input(),
            cfg.speed.value(),
        )
        .map(|c| c.manifest)
    } else {
        write_rfull_run_paced(
            &cfg.run_dir,
            scenario,
            &live,
            fingerprint_input(),
            cfg.speed.value(),
        )
    };
    let manifest = match written {
        Ok(manifest) => manifest,
        Err(e) => return Err(started.fail(AbortReason::RunFiles, ServeError::RunFiles(e))),
    };
    // Before the commit: a run whose actors changed is never one that looks
    // as its manifest says (ADR 0033 section 5).
    if let Err(e) = changes.mark(&cfg.run_dir, &manifest.run.run_id) {
        eprintln!("serve: the changes of the actors were not written: {e}");
        return Err(started.fail(
            AbortReason::RunFiles,
            ServeError::RunFiles(crate::run_files::RunFileError::Io(e.to_string())),
        ));
    }
    // The carry for the next run (soft continuity), taken now and written
    // only once the run is committed (below).
    let carry = cfg
        .continuity
        .carry
        .as_ref()
        .map(|path| (path, carry_of(&cfg.continuity.preset, scenario, &live)));
    // The accounts for the next run (ADR 0026), taken now and written with
    // the carry.
    let account_carry = account_carry_path(&cfg.continuity).map(|path| {
        (
            path,
            account_carry_of(cfg, scenario, &manifest.run.run_id, &live),
        )
    });
    run_state.set_ended();
    let end_t = live
        .results
        .as_ref()
        .and_then(|r| r.final_t)
        .unwrap_or_else(|| scenario.end());
    let stats = live
        .venue
        .exchange()
        .exchange()
        .admission()
        .admission_stats();
    driver_diag.admission(stats.answered, stats.fallbacks, stats.deferred);
    drop(live);
    // The hub ends at the seal notice; `diag/` when its senders are gone.
    if let Some(hub) = started.hub_thread.take() {
        let _ = hub.join();
    }
    // Every fill reached the history writer with the hub's end; the run's
    // row ends before the edges stop (the WS edge closes the writer), with
    // each account's last report store position (QA 50).
    if let Some(sink) = &account_sink {
        sink.ended(
            unix_ns(),
            end_t.0,
            registry.as_ref(),
            scenario.external.iter().map(|e| e.account),
        );
    }
    // The edges' sessions had the protocol's end message from the hub's
    // seal notice; now they stop, before the `diag/` writer is joined:
    // an edge's stop writes its counters and drops its sender.
    let edges_ended = stop_edges(&mut started.edges);
    let channel_lost = started.diag.as_ref().map_or(0, DiagSender::lost);
    started.diag = None;
    let gateway_file = started
        .diag_thread
        .take()
        .and_then(|t| join_writer(t, edges_ended))
        .map_or(0, |f| f.lost());
    let driver_lost = driver_diag.lost().unwrap_or(0);
    drop(driver_diag);
    started.driver_diag = None;
    if let Err(e) = std::fs::rename(&staging, cfg.run_dir.join(DIAG)) {
        eprintln!(
            "serve: diag/ left at {} (the move into the run directory failed: {e})",
            staging.display()
        );
    }
    // A closed run commits last, after `diag/` is in: a run killed before
    // has no `pending.json` and is an aborted run, one killed after is
    // whole.
    if closed {
        if let Err(e) = crate::seal_async::commit(&cfg.run_dir, &manifest) {
            return Err(ServeError::RunFiles(e));
        }
        run_state.refresh_past();
    }
    // Written after the commit point (`pending.json`, or the sealed run's
    // files): a run killed or failed before it leaves the previous carry.
    if let Some((path, carry)) = carry {
        write_carry(path, carry);
    }
    if let Some((path, carry)) = account_carry {
        match carry.write(&path) {
            Ok(()) => eprintln!(
                "serve: account carry written to {}: {} account(s), {} position(s)",
                path.display(),
                carry.accounts.len(),
                carry
                    .accounts
                    .iter()
                    .map(|a| a.positions.len())
                    .sum::<usize>()
            ),
            Err(e) => eprintln!("serve: no account carry written to {}: {e}", path.display()),
        }
    }
    Ok(Served {
        manifest,
        closed,
        end,
        driver_lost,
        gateway_lost: (gateway_file, channel_lost),
        early,
    })
}

/// The carry of a run that ended (what `serve` writes to `carry.json`
/// once the run is committed): `None` if it applied no fundamental step.
#[must_use]
pub fn carry_of(
    preset: &str,
    scenario: &RFullConfig,
    live: &crate::rfull::RFullRun,
) -> Option<Carry> {
    let t = live.results.as_ref().and_then(|r| r.final_t)?;
    let fundamental = live.venue.fundamental()?;
    Some(Carry {
        t,
        index: live.venue.references().index(),
        fundamental,
        preset: preset.to_owned(),
        identity: scenario_identity(preset, scenario),
        windows: Some(open_windows(live, t)),
    })
}

/// Writes the run's carry; a failure is logged, never fatal: the next run
/// then starts as configured, loudly.
fn write_carry(path: &Path, carry: Option<Carry>) {
    let Some(carry) = carry else {
        eprintln!("serve: no carry written: the run applied no fundamental step");
        return;
    };
    match carry.write(path) {
        Ok(()) => eprintln!(
            "serve: carry written to {}: t {} index {} fundamental {}",
            path.display(),
            carry.t.0,
            carry.index,
            carry.fundamental
        ),
        Err(e) => eprintln!("serve: no carry written to {}: {e}", path.display()),
    }
}

/// How long a stop waits for an edge's thread.
const CLEANUP_BOUND: Duration = Duration::from_secs(2);

/// Stops every edge; `true` when each one's threads ended.
fn stop_edges(edges: &mut Vec<EdgeHandle>) -> bool {
    std::mem::take(edges)
        .into_iter()
        // Every edge is stopped, so no short circuit.
        .map(|edge| (edge.stop)())
        .filter(|ended| !ended)
        .count()
        == 0
}

/// Joins the `diag/` writer once the driver has joined and the edges are
/// stopped: every sender is gone, so the writer ends, and it is joined
/// with no bound (no lost lines on a loaded host). Only an edge whose
/// thread did not end may still hold a sender: then the join is bounded
/// by [`CLEANUP_BOUND`] and the writer, if still running, is left.
fn join_writer(writer: std::thread::JoinHandle<DiagFile>, edges_ended: bool) -> Option<DiagFile> {
    if edges_ended {
        writer.join().ok()
    } else {
        join_within(writer, CLEANUP_BOUND)
    }
}

/// Waits for `thread` until `bound`, and joins it if it ended; a thread
/// still running is left detached (the process is about to end).
fn join_within<T>(thread: std::thread::JoinHandle<T>, bound: Duration) -> Option<T> {
    let until = Instant::now() + bound;
    while !thread.is_finished() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    if thread.is_finished() {
        thread.join().ok()
    } else {
        None
    }
}

/// One reading of `serve`'s wall, from a clone of it.
type Reader = Box<dyn FnMut() -> u64 + Send>;

fn reader<W: WallSource + Clone + Send + 'static>(wall: &W) -> Reader {
    let mut w = wall.clone();
    Box::new(move || w.now())
}

/// What `serve` started, for the one cleanup path of an unsealed end.
struct Started {
    registry: Arc<Registry>,
    driver_diag: Option<DriverDiag>,
    /// Readings of `serve`'s wall, for the abort line.
    now: Reader,
    staging: PathBuf,
    diag: Option<DiagSender>,
    diag_thread: Option<std::thread::JoinHandle<DiagFile>>,
    hub_thread: Option<std::thread::JoinHandle<Hub>>,
    sink: Option<NoticeSink<Out>>,
    edges: Vec<EdgeHandle>,
    driver: Option<std::thread::JoinHandle<crate::rfull::RFullRun>>,
    /// The driver's abort, once the driver is built.
    abort: Option<PacedAbort>,
}

impl Started {
    fn driver_finished(&self) -> bool {
        self.driver
            .as_ref()
            .is_none_or(std::thread::JoinHandle::is_finished)
    }

    /// The unsealed end (gateway.md 6.4): the abort line with its reason
    /// in `diag/driver.jsonl`; the driver aborted (it obeys the abort at
    /// its next wait, at once if it sleeps, and ends unsealed) and joined;
    /// the hub ends when the driver's notice sink drops with it; the
    /// registry ended as when the driver is gone, so pending logons answer
    /// `RunEnded` and a close drain returns at once;
    /// the edges stopped, the senders dropped, and the `diag/` writer
    /// joined ([`join_writer`]).
    /// `diag/` stays in its staging directory: there is no run directory.
    fn fail(mut self, reason: AbortReason, error: ServeError) -> ServeError {
        // The abort line takes the writer only if it is free: a running
        // driver may hold it, so it is written again once the driver has
        // joined, with the first reading, when the first try missed.
        let at = (self.now)();
        let written = self
            .driver_diag
            .as_ref()
            .is_some_and(|d| d.abort(at, reason));
        if let Some(abort) = &self.abort {
            abort.abort();
        }
        if let Some(driver) = self.driver.take() {
            let _ = driver.join();
        }
        if !written
            && let Some(d) = &self.driver_diag
            && !d.abort(at, reason)
        {
            eprintln!("serve: the abort line could not be written to diag/driver.jsonl");
        }
        self.registry.driver_gone();
        let edges_ended = stop_edges(&mut self.edges);
        // The sink not yet given to a driver: dropped, the hub ends.
        self.sink = None;
        self.diag = None;
        if let Some(hub) = self.hub_thread.take() {
            let _ = hub.join();
        }
        if let Some(writer) = self.diag_thread.take() {
            let _ = join_writer(writer, edges_ended);
        }
        eprintln!(
            "serve: aborted unsealed ({reason:?}); diag/ left at {}",
            self.staging.display()
        );
        error
    }
}

/// `gateway.rest_orders`: `true`, `false` or its object; `None` when it is
/// not one of them.
fn rest_orders_of(v: &serde_json::Value) -> Option<xynthex_ws::RestOrders> {
    use serde_json::Value;
    use xynthex_gateway::rate_limit::RateLimitPolicy;
    let mut out = GatewayConfig::default().rest_orders;
    match v {
        Value::Bool(on) => {
            out.enabled = *on;
            return Some(out);
        }
        Value::Object(_) => {}
        _ => return None,
    }
    if let Some(on) = v.get("enabled") {
        out.enabled = on.as_bool()?;
    }
    if let Some(ms) = v.get("wait_ms") {
        out.wait = Duration::from_millis(ms.as_u64().filter(|ms| *ms > 0)?);
    }
    if let Some(cod) = v.get("cod") {
        out.cod = match cod.as_str()? {
            "on" => Some(true),
            "off" => Some(false),
            "accountDefault" => None,
            _ => return None,
        };
    }
    if let Some(rl) = v.get("rate_limit") {
        let max_commands = usize::try_from(rl.get("max_commands")?.as_u64()?).ok()?;
        let window_ms = rl.get("window_ms")?.as_u64()?;
        let exempt_cancels = match rl.get("exempt_cancels") {
            None => true,
            Some(b) => b.as_bool()?,
        };
        if max_commands == 0 || window_ms == 0 {
            return None;
        }
        out.rate_limit = RateLimitPolicy::SlidingWindow {
            max_commands,
            window_ns: window_ms.checked_mul(1_000_000)?,
            exempt_cancels,
        };
    }
    Some(out)
}

/// A configuration file refused: the field that breaks it. Never the
/// value, which may be a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("configuration file: {0}")]
pub struct BadConfigFile(pub &'static str);

/// Reads a `serve` configuration file (JSON):
///
/// ```json
/// { "run_dir": "runs/r1", "speed": "1",
///   "scenario": { "preset": "seconds", "seed": 7, "length": 60 },
///   "external": [ { "account": 100, "cash": "10000000000000", "base": "0",
///                   "inbound_latency_ns": 0, "max_sessions": 1,
///                   "cancel_on_disconnect": true, "feed": 1 } ],
///   "external_feeds": [ { "id": 1, "set": "listed",
///                         "latency": { "fixed_ns": 1000000 } } ],
///   "gateway": { "secrets": { "100": "secret" },
///                "listeners": { "fix": "127.0.0.1:9878" },
///                "tokens": { "100": "ws-token" },
///                "comp_ids": { "CLIENT1": 100 },
///                "operator": { "token": "op-token", "feed": 1 },
///                "stop_grace_ms": 30000, "open_wait_ms": 10000,
///                "max_connections": 256,
///                "allow_remote": false,
///                "rate_limits": {
///                  "order_entry": { "per_key": { "rate": 50, "burst": 250 },
///                                   "per_ip": { "rate": 100, "burst": 500 } },
///                  "rest": { "per_key": { "rate": 20, "burst": 100 },
///                            "per_ip": { "rate": 50, "burst": 250 } },
///                  "trusted_proxies": [ "private" ] },
///                "rest_orders": { "enabled": true, "wait_ms": 5000,
///                                 "cod": "on",
///                                 "rate_limit": { "max_commands": 20,
///                                                 "window_ms": 1000,
///                                                 "exempt_cancels": true } } } }
/// ```
///
/// `rate_limits` (issue #27) is off when absent; a missing bucket, or one
/// with a `rate` or `burst` of 0, is no limit. `trusted_proxies` lists
/// address blocks (`10.0.0.0/8`, `::1`) whose `X-Forwarded-For` the REST
/// and WS edge reads; `"private"` stands for every private and local block.
///
/// `rest_orders` (issue #24, ADR 0022) is on by default; `false` or
/// `{ "enabled": false }` turns it off. `cod` is `on` (the default),
/// `off` or `accountDefault`; with no `rate_limit` the routes have none.
///
/// `preset` is one of `seconds` and `short` (with `length`, seconds or
/// minutes), `rm3_days` (with `length` in days), `rm3`, `b4` and
/// `continuous` (XM9-M4; an optional `length` in days, none for a run
/// with no end in practice).
/// `seconds` and `short` run with
/// [`MarketProfile::ACTIVE`](crate::rfull::MarketProfile::ACTIVE) (ADR 0035): a
/// live market a trader can read, several makers on every linear book
/// with different depth, sizes and limits, and an option
/// surface at the fundamental's volatility. A feed's
/// `set` is `"listed"`, `{ "fixed": [ids] }` or `{ "options_of": ns }`; its
/// `latency` `{ "fixed_ns": n }` or `{ "floor_ns": n, "mean_ns": n }`. Every
/// gateway field but `secrets` has the default of [`GatewayConfig`].
///
/// Soft continuity (see [`continue_from_carry`]): the scenario may declare
/// `"start"` (an instant in ns, as a string or a number) and `"s0"` (the
/// fundamental's initial value, a decimal string); both are recorded in
/// the manifest. With `"runs_dir"`, `serve` writes `carry.json` there at
/// each committed run's end, and `"continue": true` (which needs
/// `"runs_dir"`) starts the run from it; a declared `start` or `s0` wins
/// over the carried one.
///
/// # Errors
///
/// [`BadConfigFile`] naming the first field that is missing or wrong.
pub fn parse_config(text: &str) -> Result<ServeConfig, BadConfigFile> {
    use serde_json::Value;
    use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
    use xynthex_driver::feed::{Conflation, LatencyModel};
    let bad = BadConfigFile;
    let root: Value = serde_json::from_str(text).map_err(|_| bad("json"))?;
    let u64_of = |v: &Value, f: &'static str| v.as_u64().ok_or(bad(f));
    let str_of = |v: &Value, f: &'static str| v.as_str().map(str::to_owned).ok_or(bad(f));
    let i128_of = |v: &Value, f: &'static str| -> Result<i128, BadConfigFile> {
        match v {
            Value::String(s) => s.parse().map_err(|_| bad(f)),
            Value::Number(n) => n.as_i64().map(i128::from).ok_or(bad(f)),
            _ => Err(bad(f)),
        }
    };
    let sc = &root["scenario"];
    let seed = u64_of(&sc["seed"], "scenario.seed")?;
    let length = || u64_of(&sc["length"], "scenario.length");
    let preset = sc["preset"]
        .as_str()
        .ok_or(bad("scenario.preset"))?
        .to_owned();
    let mut scenario = match preset.as_str() {
        // QA item 58: each run continues the simulated clock of the one
        // before (soft continuity), so funding follows the epoch grid of
        // `H` (ECON 15.3) rather than the start, or no run would ever
        // reach it; an instant on a run's end is paid one second into the
        // next run (`RFullConfig::first_funding`). ADR 0025: the run holds
        // the expiries in its span and settles them, lists the next ones
        // and its agents follow the grid (`RFullConfig::rolls_in_run`).
        // ADR 0035: the makers and the takers of the hosted market, with the
        // options desk of ADR 0034.
        // feat/liquidation-impact: liquidation and the insurance fund on
        // (ADR 0014), and taker flow moves the index (ADR 0017, a transient
        // linear impact). ADR 0029: value agents trade on that impact.
        "seconds" => RFullConfig::hosted_market(seed, length()?),
        "short" => RFullConfig::hosted_market(
            seed,
            length()?.checked_mul(60).ok_or(bad("scenario.length"))?,
        ),
        "rm3_days" => RFullConfig::rm3_days(seed, length()?),
        // XM9-M4: `length` in days is optional; without it the run has no
        // end in practice.
        // feat/liquidation-impact: liquidation on; the fundamental stays
        // exogenous (its weak pull, not a transient impact, keeps it near
        // `S_0` over months).
        "continuous" => RFullConfig::continuous(
            seed,
            if sc["length"].is_null() {
                None
            } else {
                Some(length()?)
            },
        )
        .with_live_liquidation(),
        "rm3" => RFullConfig::rm3(seed),
        "b4" => RFullConfig::b4(seed),
        _ => return Err(bad("scenario.preset")),
    };
    // A declared start and initial fundamental value; both are recorded in
    // the manifest, so they enter the scenario hash and the run id.
    if !sc["start"].is_null() {
        let start = u64::try_from(i128_of(&sc["start"], "scenario.start")?)
            .map_err(|_| bad("scenario.start"))?;
        scenario.start = SimTime(start);
    }
    if !sc["s0"].is_null() {
        let s0: Decimal = sc["s0"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .filter(|s: &Decimal| *s > Decimal::ZERO)
            .ok_or(bad("scenario.s0"))?;
        scenario.fundamental.s0 = s0;
    }
    // QA N25, N32: a live run is admitted under `xynthex-m2/4` unless it
    // names `xynthex-m2/3` or `/2`. `xynthex-m2/1` nets a resting order's
    // limit against the mark as if the fill were already a gain at the
    // mark, so a far bid or offer rests with no initial margin; it is kept
    // only to replay the runs recorded under it, from their manifests, and
    // is refused here.
    scenario.margin_rule = match sc["margin_rule"].as_str() {
        None if sc["margin_rule"].is_null() => xynthex_core::scenario_margin::MarginRule::M2V4,
        Some("m2_v4" | "xynthex-m2/4") => xynthex_core::scenario_margin::MarginRule::M2V4,
        Some("m2_v3" | "xynthex-m2/3") => xynthex_core::scenario_margin::MarginRule::M2V3,
        Some("m2_v2" | "xynthex-m2/2") => xynthex_core::scenario_margin::MarginRule::M2V2,
        _ => return Err(bad("scenario.margin_rule")),
    };
    if let Some(bots) = sc.get("bots").and_then(Value::as_object) {
        if let Some(v) = bots.get("makers") {
            let makers = u32::try_from(u64_of(v, "scenario.bots.makers")?)
                .ok()
                .filter(|n| *n >= 1)
                .ok_or(bad("scenario.bots.makers"))?;
            scenario.options_mms = makers;
        }
        if let Some(v) = bots.get("takers") {
            let takers = u32::try_from(u64_of(v, "scenario.bots.takers")?)
                .ok()
                .filter(|n| *n >= 1)
                .ok_or(bad("scenario.bots.takers"))?;
            scenario.noise_traders = takers;
            // A count of the operator's: B4's identical noise traders, in
            // place of a preset's taker population. Its market maker on the
            // options goes too: it runs only beside that population.
            scenario.takers = None;
            scenario.desks = Vec::new();
            // The transient impact is recorded beside the desks' terms of
            // the population (version 18): without it the fundamental stays
            // exogenous.
            scenario.feedback = xynthex_driver::fundamental::Feedback::Exogenous;
            scenario.impact_half_life = None;
            scenario.impact_level_cap = None;
        }
    }
    let empty = Vec::new();
    for e in root["external"].as_array().unwrap_or(&empty) {
        scenario.external.push(ExternalAccount {
            account: AccountId(
                u32::try_from(u64_of(&e["account"], "external.account")?)
                    .map_err(|_| bad("external.account"))?,
            ),
            cash: CashQ(i128_of(&e["cash"], "external.cash")?),
            base: BaseQ(i128_of(&e["base"], "external.base")?),
            inbound_latency_ns: e["inbound_latency_ns"].as_u64().unwrap_or(0),
            max_sessions: u32::try_from(e["max_sessions"].as_u64().unwrap_or(1))
                .map_err(|_| bad("external.max_sessions"))?,
            cancel_on_disconnect: e["cancel_on_disconnect"].as_bool().unwrap_or(true),
            feed: FeedId(
                u32::try_from(u64_of(&e["feed"], "external.feed")?)
                    .map_err(|_| bad("external.feed"))?,
            ),
        });
    }
    scenario.external.sort_by_key(|e| e.account);
    for f in root["external_feeds"].as_array().unwrap_or(&empty) {
        let id = u32::try_from(u64_of(&f["id"], "external_feeds.id")?)
            .map_err(|_| bad("external_feeds.id"))?;
        let set = match &f["set"] {
            Value::String(s) if s == "listed" => FeedSet::Listed,
            Value::Object(o) if o.contains_key("fixed") => FeedSet::Fixed(
                o["fixed"]
                    .as_array()
                    .ok_or(bad("external_feeds.set"))?
                    .iter()
                    .map(|i| {
                        i.as_u64()
                            .and_then(|i| u32::try_from(i).ok())
                            .map(InstrumentId)
                            .ok_or(bad("external_feeds.set"))
                    })
                    .collect::<Result<_, _>>()?,
            ),
            Value::Object(o) if o.contains_key("options_of") => {
                FeedSet::OptionsOf(SimTime(u64_of(&o["options_of"], "external_feeds.set")?))
            }
            _ => return Err(bad("external_feeds.set")),
        };
        let l = &f["latency"];
        let latency = if let Some(n) = l["fixed_ns"].as_u64() {
            LatencyModel::Fixed(SimDuration(n))
        } else {
            LatencyModel::Exponential {
                floor: SimDuration(u64_of(&l["floor_ns"], "external_feeds.latency")?),
                mean: SimDuration(u64_of(&l["mean_ns"], "external_feeds.latency")?),
            }
        };
        scenario.external_feeds.push(ExternalFeedSpec {
            id,
            set,
            latency,
            conflation: Conflation::EveryDelta,
        });
    }
    let speed = Speed::new(
        str_of(&root["speed"], "speed")?
            .parse()
            .map_err(|_| bad("speed"))?,
    )
    .map_err(|_| bad("speed"))?;
    let g = &root["gateway"];
    let mut gateway = GatewayConfig::default();
    if let Some(secrets) = g["secrets"].as_object() {
        for (account, secret) in secrets {
            gateway.secrets.push((
                AccountId(account.parse().map_err(|_| bad("gateway.secrets"))?),
                secret
                    .as_str()
                    .ok_or(bad("gateway.secrets"))?
                    .as_bytes()
                    .to_vec(),
            ));
        }
    }
    if let Some(listeners) = g["listeners"].as_object() {
        for (protocol, addr) in listeners {
            let protocol = match protocol.as_str() {
                "fix" => Protocol::Fix,
                "sbe" => Protocol::Sbe,
                "sbe_md" => Protocol::SbeMd,
                "ws" => Protocol::Ws,
                "rest" => Protocol::Rest,
                _ => return Err(bad("gateway.listeners")),
            };
            let addr: SocketAddr = addr
                .as_str()
                .and_then(|a| a.parse().ok())
                .ok_or(bad("gateway.listeners"))?;
            gateway.listeners.push((protocol, addr));
        }
    }
    let usize_or = |f: &str, default: usize| {
        g[f].as_u64()
            .map_or(Ok(default), |v| usize::try_from(v).map_err(|_| ()))
    };
    if let Some(i) = g.get("ingress") {
        gateway.limits = IngressLimits::new(
            usize::try_from(u64_of(&i["capacity"], "gateway.ingress")?)
                .map_err(|_| bad("gateway.ingress"))?,
            usize::try_from(u64_of(&i["reserve"], "gateway.ingress")?)
                .map_err(|_| bad("gateway.ingress"))?,
            usize::try_from(u64_of(&i["in_flight"], "gateway.ingress")?)
                .map_err(|_| bad("gateway.ingress"))?,
        )
        .map_err(|_| bad("gateway.ingress"))?;
    }
    gateway.hub_capacity =
        usize_or("hub_capacity", gateway.hub_capacity).map_err(|()| bad("gateway.hub_capacity"))?;
    gateway.request_capacity = usize_or("request_capacity", gateway.request_capacity)
        .map_err(|()| bad("gateway.request_capacity"))?;
    gateway.outbound_capacity = usize_or("outbound_capacity", gateway.outbound_capacity)
        .map_err(|()| bad("gateway.outbound_capacity"))?;
    gateway.report_retention = usize_or("report_retention", gateway.report_retention)
        .map_err(|()| bad("gateway.report_retention"))?;
    gateway.max_connections = usize_or("max_connections", gateway.max_connections)
        .map_err(|()| bad("gateway.max_connections"))?;
    if !g["candle_history_s"].is_null() {
        gateway.candle_history_s = g["candle_history_s"]
            .as_u64()
            .filter(|n| (1..=xynthex_gateway::candles::CANDLE_HISTORY_MAX_S).contains(n))
            .ok_or(bad("gateway.candle_history_s"))?;
    }
    if let Some(ms) = g["stop_grace_ms"].as_u64() {
        gateway.stop_grace = Duration::from_millis(ms);
    }
    if let Some(ms) = g["open_wait_ms"].as_u64() {
        gateway.open_wait = Duration::from_millis(ms);
    }
    gateway.allow_remote = g["allow_remote"].as_bool().unwrap_or(false);
    if let Some(tokens) = g["tokens"].as_object() {
        for (account, token) in tokens {
            gateway.tokens.push((
                AccountId(account.parse().map_err(|_| bad("gateway.tokens"))?),
                token.as_str().ok_or(bad("gateway.tokens"))?.to_owned(),
            ));
        }
    }
    if let Some(comp_ids) = g["comp_ids"].as_object() {
        for (comp_id, account) in comp_ids {
            gateway.comp_ids.push((
                comp_id.clone(),
                AccountId(
                    u32::try_from(u64_of(account, "gateway.comp_ids")?)
                        .map_err(|_| bad("gateway.comp_ids"))?,
                ),
            ));
        }
    }
    if let Some(op) = g.get("operator") {
        gateway.operator = Some((
            op["token"]
                .as_str()
                .ok_or(bad("gateway.operator"))?
                .to_owned(),
            u32::try_from(u64_of(&op["feed"], "gateway.operator")?)
                .map_err(|_| bad("gateway.operator"))?,
        ));
    }
    if let Some(sa) = g.get("signed_auth").and_then(Value::as_object) {
        let raw_hex = if let Some(hex) = sa.get("public_key_hex").and_then(Value::as_str) {
            hex.trim().to_owned()
        } else if let Some(path) = sa.get("public_key_file").and_then(Value::as_str) {
            std::fs::read_to_string(path)
                .map_err(|_| bad("gateway.signed_auth.public_key_file"))?
                .trim()
                .to_owned()
        } else {
            return Err(bad("gateway.signed_auth"));
        };
        let key = decode_hex_32(&raw_hex).ok_or(bad("gateway.signed_auth.public_key_hex"))?;
        xynthex_gateway::auth::SignedTokenVerifier::from_bytes(&key)
            .map_err(|_| bad("gateway.signed_auth.public_key_hex"))?;
        gateway.signed_auth_public_key = Some(key);
        if let Some(feed_v) = sa.get("default_feed") {
            gateway.signed_auth_feed = u32::try_from(u64_of(feed_v, "gateway.signed_auth")?)
                .map_err(|_| bad("gateway.signed_auth.default_feed"))?;
        }
    }
    if let Some(r) = g.get("rest_orders") {
        gateway.rest_orders = rest_orders_of(r).ok_or(bad("gateway.rest_orders"))?;
    }
    if let Some(origin) = g.get("cors_origin").and_then(Value::as_str) {
        let trimmed = origin.trim();
        if !trimmed.is_empty() {
            gateway.cors_origin = Some(trimmed.to_owned());
        }
    }
    if let Some(rl) = g.get("rate_limits") {
        gateway.rate_limits = parse_rate_limits(rl)?;
    }
    if gateway.hub_capacity == 0
        || gateway.request_capacity == 0
        || gateway.outbound_capacity == 0
        || gateway.report_retention == 0
    {
        return Err(bad("gateway.capacity"));
    }
    match &root["seal"] {
        serde_json::Value::Null => {}
        v if v == "sync" => {}
        v if v == "async" => gateway.seal = SealMode::Close,
        _ => return Err(bad("seal")),
    }
    if let Some(runs) = root["runs_dir"].as_str() {
        gateway.past_runs = Some(xynthex_ws::status::PastRuns {
            runs_dir: PathBuf::from(runs),
            previous: root["previous_run"].as_str().map(PathBuf::from),
        });
    } else if gateway.seal == SealMode::Close {
        // Without it there is no backlog cap and no past run to show.
        return Err(bad("runs_dir"));
    }
    if !root["verifier"].is_null() {
        let cmd: Option<Vec<String>> = root["verifier"].as_array().and_then(|a| {
            a.iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        });
        match cmd {
            Some(cmd) if !cmd.is_empty() => gateway.verifier = Some(cmd),
            _ => return Err(bad("verifier")),
        }
    }
    if !root["max_pending"].is_null() {
        gateway.max_pending = root["max_pending"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n >= 1)
            .ok_or(bad("max_pending"))?;
    }
    let resume = match &root["continue"] {
        Value::Null => false,
        Value::Bool(b) => *b,
        _ => return Err(bad("continue")),
    };
    let carry = root["runs_dir"]
        .as_str()
        .map(|r| PathBuf::from(r).join(CARRY_FILE));
    // The carry lives in the runs directory: no continuity without one.
    if resume && carry.is_none() {
        return Err(bad("continue"));
    }
    let history = history_config(&root["history"], root["runs_dir"].as_str(), &scenario)?;
    Ok(ServeConfig {
        scenario,
        run_dir: PathBuf::from(str_of(&root["run_dir"], "run_dir")?),
        speed,
        gateway,
        continuity: Continuity {
            resume,
            carry,
            preset,
            explicit_start: !sc["start"].is_null(),
            explicit_s0: !sc["s0"].is_null(),
            accounts: root["runs_dir"]
                .as_str()
                .map(|r| PathBuf::from(r).join(ACCOUNTS_FILE)),
        },
        history,
        previous_run: None,
    })
}

/// The `history` block: absent or `false` is off; `true` or an object is
/// on, its file `path` by default `<runs_dir>/history.db`.
fn history_config(
    v: &serde_json::Value,
    runs_dir: Option<&str>,
    scenario: &RFullConfig,
) -> Result<Option<HistoryConfig>, BadConfigFile> {
    use serde_json::Value;
    let bad = BadConfigFile;
    match v {
        Value::Null | Value::Bool(false) => return Ok(None),
        Value::Bool(true) | Value::Object(_) => {}
        _ => return Err(bad("history")),
    }
    let path = match v["path"].as_str() {
        Some(p) => PathBuf::from(p),
        None if v["path"].is_null() => {
            PathBuf::from(runs_dir.ok_or(bad("history.path"))?).join("history.db")
        }
        None => return Err(bad("history.path")),
    };
    let mut settings = xynthex_history::Settings::at(path);
    let feeds: Vec<u32> = scenario.external_feeds.iter().map(|f| f.id).collect();
    let feed = match &v["feed"] {
        Value::Null => *feeds.first().ok_or(bad("history.feed"))?,
        f => f
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| feeds.contains(n))
            .ok_or(bad("history.feed"))?,
    };
    if !v["queue"].is_null() {
        settings.queue = v["queue"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| (1..=1 << 24).contains(n))
            .ok_or(bad("history.queue"))?;
    }
    if !v["restart_warn"].is_null() {
        settings.restart_warn = v["restart_warn"]
            .as_u64()
            .filter(|n| *n >= 1)
            .ok_or(bad("history.restart_warn"))?;
    }
    let r = &v["retention"];
    if !r.is_null() && !r.is_object() {
        return Err(bad("history.retention"));
    }
    // Days; `null` keeps for ever.
    let days = |key: &str, f: &'static str, into: &mut Option<u64>| -> Result<(), BadConfigFile> {
        match r.get(key) {
            None => Ok(()),
            Some(Value::Null) => {
                *into = None;
                Ok(())
            }
            Some(d) => {
                *into = Some(
                    d.as_u64()
                        .filter(|n| (1..=36_500).contains(n))
                        .ok_or(bad(f))?
                        * 86_400,
                );
                Ok(())
            }
        }
    };
    let ret = &mut settings.retention;
    days(
        "linear_1s_days",
        "history.retention.linear_1s_days",
        &mut ret.linear_1s,
    )?;
    days(
        "option_1s_days",
        "history.retention.option_1s_days",
        &mut ret.option_1s,
    )?;
    days(
        "linear_1m_days",
        "history.retention.linear_1m_days",
        &mut ret.linear_1m,
    )?;
    days(
        "option_1m_after_expiry_days",
        "history.retention.option_1m_after_expiry_days",
        &mut ret.option_1m_after_expiry,
    )?;
    // Rows per account, fills and cash rows each; `null` keeps all.
    match r.get("account_rows") {
        None => {}
        Some(Value::Null) => ret.account_rows = None,
        Some(n) => {
            ret.account_rows = Some(
                n.as_u64()
                    .filter(|n| (1_000..=100_000_000).contains(n))
                    .ok_or(bad("history.retention.account_rows"))?,
            );
        }
    }
    Ok(Some(HistoryConfig { settings, feed }))
}

/// The XYZ base quantum, the spot lot of the scenarios (ECON 2.1): what the
/// WS edge announces as `xyzQuantum`.
const XYZ_QUANTUM: &str = "0.001";

/// The cash quantum's decimals, of `CashQuantum::MICRO` (ECON 2.1).
const CASH_DECIMALS: u32 = xynthex_types::CashQuantum::MICRO.dp();

/// Starts the WS and REST server when a WS or REST listener is configured
/// (13.8): its tokens, the declared feeds, and the hub's request queue.
/// The REST operator endpoint's run control (13.8.3; XM4-16): a speed
/// change or a stop goes into `serve`'s control loop, which pushes it
/// through the operator handle with the console's retry and stop grace.
struct ServeControl {
    tx: std::sync::Mutex<std::sync::mpsc::Sender<Control>>,
    sealed: Arc<std::sync::atomic::AtomicBool>,
    state: Arc<xynthex_ws::RunState>,
    /// The accounts opened during runs, kept for the next runs.
    kept: Option<KeptAccounts>,
    /// The revocations, kept for the next runs (issue #26).
    revocations: Option<KeptRevocations>,
    /// The roster of the next runs (ADR 0033).
    roster: Option<crate::roster::RosterStore>,
    /// Where the speed is kept for the next runs.
    runs: Option<PathBuf>,
}

impl ServeControl {
    fn send(&self, c: Control) -> Result<(), xynthex_ws::RunControlRefused> {
        if self.sealed.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(xynthex_ws::RunControlRefused::RunEnded);
        }
        // Holding for a verification: there is no run to control yet. An
        // account's open is taken: the hold keeps it for the run's start.
        if self.state.waiting() && !matches!(c, Control::AccountOpen(_)) {
            return Err(xynthex_ws::RunControlRefused::WaitingForVerification);
        }
        self.tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .send(c)
            .map_err(|_| xynthex_ws::RunControlRefused::RunEnded)
    }
}

impl xynthex_ws::RunControl for ServeControl {
    fn speed(&self, k: Speed) -> Result<(), xynthex_ws::RunControlRefused> {
        self.send(Control::Speed(k.value()))?;
        if let Some(runs) = &self.runs {
            crate::roster::keep_speed(runs, k.value());
        }
        Ok(())
    }
    fn roster(&self) -> Option<serde_json::Value> {
        self.roster.as_ref().map(crate::roster::RosterStore::show)
    }
    fn roster_problem(&self) -> Option<serde_json::Value> {
        self.roster.as_ref()?.problem()
    }
    fn off_actors(&self) -> Vec<u32> {
        let roster = self.roster.as_ref();
        roster.map_or_else(Vec::new, crate::roster::RosterStore::off)
    }
    fn set_roster(
        &self,
        revision: u64,
        actors: Option<serde_json::Value>,
        now: Vec<String>,
    ) -> Result<serde_json::Value, xynthex_ws::RosterRefused> {
        self.roster
            .as_ref()
            .ok_or(xynthex_ws::RosterRefused::Unsupported)?
            .keep_and_take(revision, actors, &now)
    }
    fn close_actor(
        &self,
        revision: u64,
        actor: &str,
    ) -> Result<serde_json::Value, xynthex_ws::RosterRefused> {
        self.roster
            .as_ref()
            .ok_or(xynthex_ws::RosterRefused::Unsupported)?
            .close(revision, actor)
    }
    fn stop(&self) -> Result<(), xynthex_ws::RunControlRefused> {
        self.send(Control::Stop)
    }
    fn open_account(
        &self,
        mut open: xynthex_core::venue::AccountOpen,
    ) -> Result<(), xynthex_ws::RunControlRefused> {
        // A kept account the run did not declare (the cap) opens with what
        // it has, its deposits included. The run refuses the open of one it
        // declared.
        if let Some((cash, base)) = self.kept.as_ref().and_then(|k| k.balance(open.account)) {
            (open.cash, open.base) = (cash.0, base.0);
        }
        self.send(Control::AccountOpen(open))
    }
    fn adjust_account(
        &self,
        adjust: xynthex_core::venue::AccountAdjust,
    ) -> Result<(), xynthex_ws::RunControlRefused> {
        self.send(Control::AccountAdjust(adjust))?;
        if let Some(kept) = &self.kept {
            kept.adjust(adjust.account, adjust.cash, adjust.base);
        }
        Ok(())
    }
    fn keep_account(&self, account: &ExternalAccount) {
        if let Some(kept) = &self.kept {
            let _ = kept.keep(*account);
        }
    }
    fn forget_account(&self, account: AccountId) {
        if let Some(kept) = &self.kept {
            kept.forget(account);
        }
    }
    fn keep_revocation(&self, jti: Option<&str>, account: Option<AccountId>, until: Option<u64>) {
        if let Some(r) = &self.revocations {
            r.keep(jti, account, until, xynthex_gateway::auth::now_unix_secs());
        }
    }
}

/// The WS and REST edge with order entry and account views (`orders`:
/// the registry and the per-account secrets, XM4-15) and the operator's
/// run control (`control`, 13.8.3).
#[expect(
    clippy::too_many_arguments,
    reason = "the edge's parts, each built by serve_with"
)]
fn start_ws(
    cfg: &ServeConfig,
    history: Option<OpenHistory>,
    run_id: &str,
    run_state: Arc<xynthex_ws::RunState>,
    requests: RequestSender<Out>,
    orders: xynthex_ws::OrderPort,
    control: Arc<dyn xynthex_ws::RunControl>,
    (signed_verifier, rate_limiter): (
        Option<xynthex_gateway::auth::SignedTokenVerifier>,
        xynthex_gateway::RateLimiter,
    ),
) -> Result<Option<EdgeHandle>, ServeError> {
    use xynthex_ws::{Role, RunInfo, Tokens, WsConfig, WsServer};
    let gw = &cfg.gateway;
    let Some((_, listen)) = gw
        .listeners
        .iter()
        .find(|(p, _)| matches!(p, Protocol::Ws | Protocol::Rest))
    else {
        return Ok(None);
    };
    let feed_of = |account: AccountId| {
        cfg.scenario
            .external
            .iter()
            .find(|e| e.account == account)
            .map_or(0, |e| e.feed.0)
    };
    let mut tokens: Vec<(String, Role)> = gw
        .tokens
        .iter()
        .map(|(account, token)| {
            (
                token.clone(),
                Role::Account {
                    account: *account,
                    feed: feed_of(*account),
                },
            )
        })
        .collect();
    if let Some((token, feed)) = &gw.operator {
        tokens.push((token.clone(), Role::Operator { feed: *feed }));
    }
    let mut tokens = Tokens::new(tokens).map_err(|_| ServeError::Config("tokens.empty"))?;
    if let Some(verifier) = signed_verifier {
        tokens = tokens.with_signed_verifier(verifier, gw.signed_auth_feed);
    }
    let (history, writer) = history.map_or((None, None), |h| {
        (
            Some(xynthex_ws::config::HistoryConfig {
                feed: h.feed,
                sender: h.sender.clone(),
                reader: h.reader,
            }),
            h.writer.map(|w| (w, h.sender)),
        )
    });
    // The previous run's totals of the carried accounts (ADR 0026
    // addendum), for `previousRun` of `GET /api/v1/account`.
    let previous_run = Arc::new(
        cfg.previous_run
            .as_ref()
            .map(|p| {
                p.totals
                    .iter()
                    .map(|(a, t)| {
                        (
                            *a,
                            xynthex_ws::wire_orders::PreviousRun {
                                run_id: p.run_id.clone(),
                                realised: xynthex_ws::wire_orders::Signed(t.realised),
                                fees: xynthex_ws::wire_orders::Signed(t.fees),
                                funding: xynthex_ws::wire_orders::Signed(t.funding),
                            },
                        )
                    })
                    .collect()
            })
            .unwrap_or_default(),
    );
    let end_t = cfg.scenario.end().0;
    let server = WsServer::start_with_control(
        WsConfig {
            listen: *listen,
            max_connections: gw.max_connections,
            outbound_capacity: gw.outbound_capacity,
            feeds: cfg.scenario.external_feeds.iter().map(|f| f.id).collect(),
            tokens,
            // The same bound on an open's answer as the FIX edge's.
            open_wait: gw.open_wait,
            candle_history_s: gw.candle_history_s,
            history,
            previous_run,
            cors_origin: gw.cors_origin.clone(),
            rate_limiter,
            rest_orders: gw.rest_orders,
            ..WsConfig::default()
        },
        RunInfo {
            run_id: run_id.to_owned(),
            cash_decimals: CASH_DECIMALS,
            xyz_quantum: xynthex_ws::wire::Published::new(XYZ_QUANTUM)
                .map_err(|_| ServeError::Config("xyz_quantum"))?,
            clock: Some(xynthex_ws::RunClock {
                start_t: cfg.scenario.start,
                end_t: cfg.scenario.end(),
                k: xynthex_ws::wire::Published::from(cfg.speed.value()),
                state: run_state,
            }),
            economics: Some(run_economics(&cfg.scenario)),
            funding: run_funding(&cfg.scenario),
        },
        Arc::new(requests),
        Some(orders),
        Some(control),
    )
    .map_err(|e| ServeError::Listener("ws", e.to_string()))?;
    let bound = server.addr();
    eprintln!("serve: ws and rest on {bound}");
    let server = Arc::new(std::sync::Mutex::new(Some(server)));
    let watched = Arc::clone(&server);
    let addrs = gw
        .listeners
        .iter()
        .filter(|(p, _)| matches!(p, Protocol::Ws | Protocol::Rest))
        .map(|(p, _)| (*p, bound))
        .collect();
    Ok(Some(EdgeHandle {
        name: "ws",
        addrs,
        ended: Box::new(move || {
            let guard = watched
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let s = guard.as_ref()?;
            s.is_finished().then(|| s.ended())
        }),
        stop: Box::new(move || {
            let stop_server = || {
                if let Some(s) = server
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                {
                    s.stop();
                }
            };
            // The history feed's view applies the run's last release
            // before the edge stops (bounded); a run cut before it leaves a
            // `shutdown` gap. Then the writer drains and closes, bounded
            // too: a hung disk does not hang the end of the run.
            let mut ended = true;
            if let Some((w, sender)) = writer {
                let until = Instant::now() + CLEANUP_BOUND;
                while !sender
                    .status()
                    .sealed
                    .load(std::sync::atomic::Ordering::Relaxed)
                    && Instant::now() < until
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                if !sender
                    .status()
                    .sealed
                    .load(std::sync::atomic::Ordering::Relaxed)
                {
                    eprintln!("serve: the history feed's view did not reach the seal");
                    w.cut_at(end_t);
                }
                stop_server();
                ended = w.close_within(CLEANUP_BOUND);
            } else {
                stop_server();
            }
            ended
        }),
    }))
}

/// The SBE order entry edge on its listener (gateway.md 5.6, 13.6), if one
/// is configured: FIXP on the IronFix `FixpAcceptor`, bound by
/// [`FixpEdge::start`] on its own runtime and thread, so a bind error
/// refuses the run and a port 0 listener reports its port. An establish
/// names a declared external account and its secret. The edge ends when
/// its thread does, which ends the run.
fn start_sbe(
    cfg: &ServeConfig,
    registry: Arc<Registry>,
    credentials: Arc<Credentials>,
    specs: Specs,
    (diag, mut now): (DiagSender, Reader),
    (signed_verifier, rate_limiter): (
        Option<xynthex_gateway::auth::SignedTokenVerifier>,
        xynthex_gateway::RateLimiter,
    ),
) -> Result<Option<EdgeHandle>, ServeError> {
    use xynthex_sbe::fixp::{FixpEdge, FixpEdgeConfig, OrderRunInfo};
    let gw = &cfg.gateway;
    let Some((_, listen)) = gw.listeners.iter().find(|(p, _)| *p == Protocol::Sbe) else {
        return Ok(None);
    };
    let edge = FixpEdge::start_with_verifier(
        FixpEdgeConfig {
            listen: *listen,
            max_connections: gw.max_connections,
            // The establish completes on the open's answer: the same
            // bound as the other edges' open wait, at least the default.
            auth_timeout: gw.open_wait.max(FixpEdgeConfig::default().auth_timeout),
            rate_limiter,
            ..FixpEdgeConfig::default()
        },
        OrderRunInfo {
            cash_decimals: CASH_DECIMALS,
            xyz_quantum: XYZ_QUANTUM
                .parse()
                .map_err(|_| ServeError::Config("xyz_quantum"))?,
        },
        registry,
        credentials,
        signed_verifier,
        specs.scale(),
    )
    .map_err(|e| ServeError::Listener("sbe", e.to_string()))?;
    let bound = edge.addr();
    eprintln!("serve: sbe on {bound}");
    let edge = Arc::new(std::sync::Mutex::new(Some(edge)));
    let watched = Arc::clone(&edge);
    Ok(Some(EdgeHandle {
        name: "sbe",
        addrs: vec![(Protocol::Sbe, bound)],
        ended: Box::new(move || {
            let guard = watched
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let e = guard.as_ref()?;
            e.is_finished()
                .then(|| Some("the sbe edge thread ended".to_owned()))
        }),
        stop: Box::new(move || {
            if let Some(e) = edge
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                let (unscaled_reports, accept_errors) = (e.unscaled_reports(), e.accept_errors());
                e.stop();
                if unscaled_reports > 0 || accept_errors > 0 {
                    eprintln!(
                        "serve: sbe: {accept_errors} transient accept errors, \
                         {unscaled_reports} reports refused for an unknown k_cash"
                    );
                }
                diag.send(DiagEvent::Line(GatewayLine::EdgeCounts {
                    wall: now(),
                    edge: "sbe",
                    accept_errors,
                    adl_without_side: 0,
                    unscaled_reports,
                }));
            }
            true
        }),
    }))
}

/// The SBE market data edge on its listener (gateway.md 13.4, 13.5), if
/// one is configured: the accounts' tokens on their declared feeds and the
/// operator's on its feed, as for WS; bound by [`SbeServer::start`] on its
/// own runtime and thread, so a bind error refuses the run and a port 0
/// listener reports its port. The edge ends when its thread does, which
/// ends the run.
///
/// [`SbeServer::start`]: xynthex_sbe::server::SbeServer::start
fn start_sbe_md(
    cfg: &ServeConfig,
    requests: RequestSender<Out>,
    run_ended: Arc<std::sync::atomic::AtomicBool>,
    signed_verifier: Option<xynthex_gateway::auth::SignedTokenVerifier>,
) -> Result<Option<EdgeHandle>, ServeError> {
    use xynthex_sbe::server::{SbeConfig, SbeServer};
    use xynthex_sbe::session::{Role, RunInfo, Tokens};
    let gw = &cfg.gateway;
    let Some((_, listen)) = gw.listeners.iter().find(|(p, _)| *p == Protocol::SbeMd) else {
        return Ok(None);
    };
    let feed_of = |account: AccountId| {
        cfg.scenario
            .external
            .iter()
            .find(|e| e.account == account)
            .map_or(0, |e| e.feed.0)
    };
    let mut tokens: Vec<(Vec<u8>, Role)> = gw
        .tokens
        .iter()
        .map(|(account, token)| {
            (
                token.as_bytes().to_vec(),
                Role::Account {
                    account: *account,
                    feed: feed_of(*account),
                },
            )
        })
        .collect();
    if let Some((token, feed)) = &gw.operator {
        tokens.push((token.as_bytes().to_vec(), Role::Operator { feed: *feed }));
    }
    let mut tokens = Tokens::new(tokens).map_err(|_| ServeError::Config("tokens.empty"))?;
    if let Some(verifier) = signed_verifier {
        tokens = tokens.with_signed_verifier(verifier, gw.signed_auth_feed);
    }
    let server = SbeServer::start(
        SbeConfig {
            listen: *listen,
            max_connections: gw.max_connections,
            outbound_capacity: gw.outbound_capacity,
            tokens,
            run_ended: Some(run_ended),
            ..SbeConfig::default()
        },
        RunInfo {
            cash_decimals: CASH_DECIMALS,
            xyz_quantum: XYZ_QUANTUM
                .parse()
                .map_err(|_| ServeError::Config("xyz_quantum"))?,
        },
        Arc::new(requests),
    )
    .map_err(|e| ServeError::Listener("sbe_md", e.to_string()))?;
    let bound = server.addr();
    eprintln!("serve: sbe_md on {bound}");
    let server = Arc::new(std::sync::Mutex::new(Some(server)));
    let watched = Arc::clone(&server);
    Ok(Some(EdgeHandle {
        name: "sbe_md",
        addrs: vec![(Protocol::SbeMd, bound)],
        ended: Box::new(move || {
            let guard = watched
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let s = guard.as_ref()?;
            s.is_finished()
                .then(|| Some("the sbe_md edge thread ended".to_owned()))
        }),
        // As FIX's: the stop waits at most `CLEANUP_BOUND` for the edge's
        // thread and says so on a miss.
        stop: Box::new(move || {
            let Some(s) = server
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            else {
                return true;
            };
            let t = std::thread::spawn(move || s.stop());
            let ended = join_within(t, CLEANUP_BOUND).is_some();
            if !ended {
                eprintln!("serve: edge sbe_md: its thread did not end after stop; left detached");
            }
            ended
        }),
    }))
}

/// `k_cash` per instrument, from the listings the driver commits (an
/// instrument's spec never changes): written by [`ListingTap`] on the
/// driver's thread before the listing reaches the hub, read by the SBE
/// edge synchronously.
#[derive(Clone, Default)]
struct Specs(Arc<std::sync::RwLock<BTreeMap<InstrumentId, u128>>>);

impl Specs {
    /// The SBE edge's scale: `None` for an instrument not listed yet, and
    /// then the report is refused, never sent with a made-up `cumCash`.
    fn scale(&self) -> xynthex_sbe::fixp::Scale {
        let specs = self.clone();
        Arc::new(move |i| {
            specs
                .0
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&i)
                .copied()
        })
    }
}

/// The driver's hub sink with the listings tapped into [`Specs`] first.
struct ListingTap {
    inner: NoticeSink<Out>,
    specs: Specs,
    /// The run is over (XM8-BE1): set at the seal notice, before the hub
    /// reads it and exits, so a gone hub is always read as the run's end.
    ended: Arc<std::sync::atomic::AtomicBool>,
    state: Arc<xynthex_ws::RunState>,
}

impl HubSink<Out> for ListingTap {
    fn dispatched(&mut self, trace: Trace, seq: u64) -> Result<(), HubGone> {
        self.inner.dispatched(trace, seq)
    }
    fn committed(&mut self, seq: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        for o in outputs {
            if let VenueOutput::Listed(spec, ..) = o.venue_output() {
                self.specs
                    .0
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(spec.spec().id, spec.k_cash());
            }
        }
        self.inner.committed(seq, t, outputs)
    }
    fn released(&mut self, feed: u32, seq: u64, t: SimTime) -> Result<(), HubGone> {
        self.inner.released(feed, seq, t)
    }
    fn status(&mut self, status: &DriverStatus) -> Result<(), HubGone> {
        self.inner.status(status)
    }
    fn sealed(&mut self, results: &RunResults) -> Result<(), HubGone> {
        // The tape is sealed: the run is over from here, and the edges
        // must say so before the hub, on this notice, exits.
        self.ended.store(true, std::sync::atomic::Ordering::SeqCst);
        self.state.set_sealing(xynthex_ws::status::unix_now());
        self.inner.sealed(results)
    }
}

/// The FIX order entry edge on its listener (gateway.md 12.3), if one is
/// configured: bound here, so a bind error refuses the run and a port 0
/// listener reports its port; served by [`FixEdge::run`] on its own tokio
/// runtime and thread. The edge ends when its listener does (an accept
/// error the edge does not treat as transient), which ends the run;
/// `FixEdge::accept_errors` counts the transient ones, reported at stop.
fn start_fix(
    cfg: &ServeConfig,
    registry: Arc<Registry>,
    credentials: Arc<Credentials>,
    requests: RequestSender<Out>,
    (diag, mut now): (DiagSender, Reader),
    (signed_verifier, rate_limiter): (
        Option<xynthex_gateway::auth::SignedTokenVerifier>,
        xynthex_gateway::RateLimiter,
    ),
) -> Result<Option<EdgeHandle>, ServeError> {
    use xynthex_fix::{DEFAULT_MAX_HEARTBEAT_SECS, FixConfig, FixEdge};
    let gw = &cfg.gateway;
    let Some((_, listen)) = gw.listeners.iter().find(|(p, _)| *p == Protocol::Fix) else {
        return Ok(None);
    };
    let failed =
        |what: &str, e: &dyn std::fmt::Display| ServeError::Listener("fix", format!("{what}: {e}"));
    let config = FixConfig {
        target_comp_id: "XYNTHEX".to_owned(),
        comp_ids: gw.comp_ids.iter().cloned().collect(),
        open_wait: gw.open_wait,
        max_heartbeat_secs: DEFAULT_MAX_HEARTBEAT_SECS,
        max_connections: gw.max_connections,
        cash_decimals: CASH_DECIMALS,
        xyz_quantum: XYZ_QUANTUM.to_owned(),
    };
    let edge = Arc::new(
        FixEdge::new_with_verifier(
            registry,
            credentials,
            signed_verifier,
            config,
            Arc::new(requests),
        )
        .map_err(|e| failed("edge", &e))?
        .with_rate_limiter(rate_limiter),
    );
    let listener = std::net::TcpListener::bind(listen).map_err(|e| failed("io", &e))?;
    let bound = listener.local_addr().map_err(|e| failed("io", &e))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| failed("io", &e))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("fix")
        .enable_all()
        .build()
        .map_err(|e| failed("runtime", &e))?;
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let counted = Arc::clone(&edge);
    let thread = std::thread::Builder::new()
        .name("fix-edge".into())
        .spawn(move || -> Result<(), String> {
            let ended = runtime.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener)
                    .map_err(|e| format!("listener: {e}"))?;
                tokio::select! {
                    run = edge.run(listener) => run.map_err(|e| format!("listener: {e}")),
                    _ = stop_rx => Ok(()),
                }
            });
            runtime.shutdown_timeout(Duration::from_secs(2));
            ended
        })
        .map_err(|e| failed("thread", &e))?;
    eprintln!("serve: fix on {bound}");
    let thread = Arc::new(std::sync::Mutex::new(Some(thread)));
    let watched = Arc::clone(&thread);
    let mut stop_tx = Some(stop_tx);
    Ok(Some(EdgeHandle {
        name: "fix",
        addrs: vec![(Protocol::Fix, bound)],
        ended: Box::new(move || {
            let mut guard = watched
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !guard.as_ref()?.is_finished() {
                return None;
            }
            let t = guard.take()?;
            Some(match t.join() {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(e),
                Err(_) => Some("the fix edge thread panicked".to_owned()),
            })
        }),
        stop: Box::new(move || {
            if let Some(tx) = stop_tx.take() {
                let _ = tx.send(());
            }
            let t = thread
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            let ended = t.is_none_or(|t| join_within(t, CLEANUP_BOUND).is_some());
            if !ended {
                eprintln!("serve: edge fix: its thread did not end after stop; left detached");
            }
            let (accept_errors, adl_without_side) =
                (counted.accept_errors(), counted.adl_without_side());
            if accept_errors > 0 || adl_without_side > 0 {
                eprintln!(
                    "serve: fix: {accept_errors} transient accept errors, \
                     {adl_without_side} ADL closes without a side"
                );
            }
            diag.send(DiagEvent::Line(GatewayLine::EdgeCounts {
                wall: now(),
                edge: "fix",
                accept_errors,
                adl_without_side,
                unscaled_reports: 0,
            }));
            ended
        }),
    }))
}

/// A new `ExecutionId` (CORE 7.1): a random UUID in text form, from OS
/// entropy. It tells two executions of one run apart in the registry
/// (`docs/design/registry.md` 2.4) and enters no hash.
#[must_use]
pub fn execution_id() -> String {
    uuid::Uuid::new_v4().hyphenated().to_string()
}

/// The edge rate limits of a `serve` configuration (`gateway.rate_limits`,
/// see [`parse_config`]).
fn parse_rate_limits(v: &serde_json::Value) -> Result<xynthex_gateway::RateLimits, BadConfigFile> {
    use xynthex_gateway::edge_limits::{Bucket, ClassLimits, IpNet, RateLimits, private_blocks};
    let bad = BadConfigFile;
    if !v.is_object() {
        return Err(bad("gateway.rate_limits"));
    }
    let bucket =
        |b: &serde_json::Value, f: &'static str| -> Result<Option<Bucket>, BadConfigFile> {
            if b.is_null() {
                return Ok(None);
            }
            let n = |k: &str| {
                b[k].as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or(bad(f))
            };
            Ok(Bucket::new(n("rate")?, n("burst")?))
        };
    let class = |c: &serde_json::Value, key: &'static str, ip: &'static str| {
        Ok::<_, BadConfigFile>(ClassLimits {
            per_key: bucket(&c["per_key"], key)?,
            per_ip: bucket(&c["per_ip"], ip)?,
        })
    };
    let mut trusted_proxies = Vec::new();
    match &v["trusted_proxies"] {
        serde_json::Value::Null => {}
        serde_json::Value::Array(nets) => {
            for n in nets {
                match n.as_str().map(str::trim) {
                    Some("private") => trusted_proxies.extend(private_blocks()),
                    Some(s) => trusted_proxies.push(
                        s.parse::<IpNet>()
                            .map_err(|_| bad("gateway.rate_limits.trusted_proxies"))?,
                    ),
                    None => return Err(bad("gateway.rate_limits.trusted_proxies")),
                }
            }
        }
        _ => return Err(bad("gateway.rate_limits.trusted_proxies")),
    }
    Ok(RateLimits {
        order_entry: class(
            &v["order_entry"],
            "gateway.rate_limits.order_entry.per_key",
            "gateway.rate_limits.order_entry.per_ip",
        )?,
        rest: class(
            &v["rest"],
            "gateway.rate_limits.rest.per_key",
            "gateway.rate_limits.rest.per_ip",
        )?,
        trusted_proxies,
    })
}

fn decode_hex_32(s: &str) -> Option<[u8; 32]> {
    let bytes = s.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0_u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(*bytes.get(i * 2)?)?;
        let lo = hex_nibble(*bytes.get(i * 2 + 1)?)?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_ws::{RunControl, RunControlRefused};

    /// QA item 10: the WS edge announces the funding instants the
    /// scheduler arms: `H` after the start of a run that is not
    /// continuous (the `seconds` preset of the live site, whose 20 minutes
    /// never reach it), on the 00, 08 and 16 UTC grid for a continuous run,
    /// with the run's venue parameters.
    #[test]
    fn the_edge_funding_terms_are_the_venues() {
        const H: u64 = 8 * 3_600 * 1_000_000_000;
        let s = RFullConfig::seconds(7, 1_200);
        let terms = run_funding(&s).expect("terms");
        assert_eq!(terms.first.0, s.start.0 + H);
        assert!(terms.first > s.end(), "no funding event in a live run");
        assert_eq!(terms.params, crate::rfull::funding_params(&s));
        // A carried start at 10:16 UTC: the next grid instant is 16:00.
        let mut c = RFullConfig::continuous(7, Some(1));
        c.start = SimTime(c.start.0 / 86_400_000_000_000 * 86_400_000_000_000 + 36_960_000_000_000);
        let terms = run_funding(&c).expect("terms");
        assert_eq!(terms.first.0 % H, 0, "on the grid");
        assert_eq!(terms.first.0 - c.start.0, 20_640_000_000_000, "16:00");
    }

    /// The identity of the `serve` presets is the one of the build before
    /// the roster of linear makers (1.2.12, whose values are pinned here):
    /// the first run after a deploy continues the carry (index, clock,
    /// start) of the run before it, and a run with another roster does
    /// too. Another surface, spread or size is another scenario.
    #[test]
    fn the_roster_of_makers_is_not_in_the_continuity_identity() {
        use crate::rfull::MarketProfile;
        let scenario = |preset: &str| {
            let text = format!(
                r#"{{ "scenario": {{ "preset": "{preset}", "seed": 7, "length": 20 }},
                    "run_dir": "/tmp/x", "speed": "1", "gateway": {{}} }}"#
            );
            parse_config(&text).expect("valid config").scenario
        };
        let seconds = scenario("seconds");
        assert_eq!(seconds.market, Some(MarketProfile::ACTIVE));
        assert_eq!(
            scenario_identity("seconds", &seconds),
            "eeb065984ff359c077447c81f3f0fc61"
        );
        assert_eq!(
            scenario_identity("short", &scenario("short")),
            "4c4c8e949cb1b9781bf94aaf85d3d019"
        );
        let with = |m: MarketProfile| RFullConfig {
            market: Some(m),
            ..seconds.clone()
        };
        assert_eq!(
            scenario_identity("seconds", &with(MarketProfile::LIQUID)),
            scenario_identity("seconds", &seconds)
        );
        let wider = MarketProfile {
            linear_half_spread: Decimal::new(2, 4),
            ..MarketProfile::LAYERED
        };
        assert_ne!(
            scenario_identity("seconds", &with(wider)),
            scenario_identity("seconds", &seconds)
        );
        // feat/liquidation-impact: liquidation, the insurance fund and the
        // order flow impact are not in the identity, so the first run of
        // the build that turns them on continues the carry of the run
        // before it (the pinned hashes above did not move).
        let before = RFullConfig {
            liquidation: None,
            fund: None,
            feedback: xynthex_driver::fundamental::Feedback::Exogenous,
            impact_half_life: None,
            impact_level_cap: None,
            ..seconds.clone()
        };
        assert_eq!(
            scenario_identity("seconds", &before),
            scenario_identity("seconds", &seconds)
        );
    }

    /// feat/liquidation-impact: the live presets run with liquidation and
    /// the insurance fund on (ADR 0014), and `seconds` and `short` with
    /// the transient order flow impact (ADR 0017); `continuous` keeps an
    /// exogenous index. A count of takers (B4's noise traders) keeps
    /// liquidation and drops the impact, which is recorded beside the
    /// population's desks.
    #[test]
    fn the_live_presets_liquidate_and_feel_the_order_flow() {
        use crate::rfull::{
            LIVE_FUND, LIVE_IMPACT, LIVE_IMPACT_HALF_LIFE, LIVE_IMPACT_LEVEL_CAP, LIVE_LIQUIDATION,
        };
        use xynthex_driver::fundamental::{Feedback, FeedbackKinds, LinearImpactParams};
        let scenario = |preset: &str, bots: &str| {
            let text = format!(
                r#"{{ "scenario": {{ "preset": "{preset}", "seed": 7, "length": 20{bots} }},
                    "run_dir": "/tmp/x", "speed": "1", "gateway": {{}} }}"#
            );
            parse_config(&text).expect("valid config").scenario
        };
        for preset in ["seconds", "short", "continuous"] {
            let s = scenario(preset, "");
            assert_eq!(s.liquidation, Some(LIVE_LIQUIDATION), "{preset}");
            assert_eq!(s.fund, Some(LIVE_FUND), "{preset}");
            let live = preset != "continuous";
            assert_eq!(
                s.feedback,
                if live {
                    // What the depth of the factory roster allows (ADR 0017
                    // sections 2.2 and 2.3).
                    Feedback::LinearImpact(LinearImpactParams {
                        lambda: Decimal::new(736, 9),
                        instruments: LIVE_IMPACT
                            .instruments
                            .with(FeedbackKinds::MAKERS)
                            .with(FeedbackKinds::OPTIONS),
                        ..LIVE_IMPACT
                    })
                } else {
                    Feedback::Exogenous
                },
                "{preset}"
            );
            assert_eq!(
                s.impact_half_life,
                live.then_some(LIVE_IMPACT_HALF_LIFE),
                "{preset}"
            );
            assert_eq!(
                s.impact_level_cap,
                live.then_some(LIVE_IMPACT_LEVEL_CAP),
                "{preset}"
            );
            s.validate_serve().expect(preset);
        }
        let bots = scenario("seconds", r#", "bots": { "takers": 3 }"#);
        assert_eq!(bots.liquidation, Some(LIVE_LIQUIDATION));
        assert_eq!(bots.feedback, Feedback::Exogenous);
        assert_eq!(bots.impact_half_life, None);
        assert_eq!(bots.impact_level_cap, None);
        assert!(bots.desks.is_empty());
        bots.validate_serve().expect("bots");
        // The replay presets keep their recorded risk.
        for preset in ["b4", "rm3"] {
            let s = scenario(preset, "");
            assert_eq!((s.liquidation, s.fund), (None, None), "{preset}");
            assert_eq!(s.feedback, Feedback::Exogenous, "{preset}");
        }
    }

    /// QA item 58: each run of the `seconds` preset continues the
    /// simulated clock of the one before (soft continuity), but its funding
    /// was armed `H` after its own start, so no run ever funded and the
    /// countdown restarted at every run. The preset funds on the epoch grid
    /// of `H` (ECON 15.3) and records it (fundamental block version 26
    /// around 24 and 22, which funds on the grid as those from 14 on):
    /// over consecutive 20 minute runs continued from their carries, the
    /// next funding instant stays put and the countdown goes down from run
    /// to run. From 09:00 every 21st run ends on a grid instant, which it
    /// cannot pay (its stop comes first at its end), and the next run
    /// starts there and pays it at its first mark, one second in.
    #[test]
    fn the_seconds_preset_funds_on_the_grid_across_continued_runs() {
        const H: u64 = 8 * 3_600 * 1_000_000_000;
        let runs =
            std::env::temp_dir().join(format!("xynthex-funding-grid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&runs);
        std::fs::create_dir_all(&runs).expect("runs dir");
        let text = format!(
            r#"{{
                "scenario": {{ "preset": "seconds", "seed": 7, "length": 1200 }},
                "run_dir": "{}",
                "runs_dir": "{}",
                "continue": true,
                "speed": "1",
                "gateway": {{}}
            }}"#,
            runs.join("run").display(),
            runs.display()
        );
        let fresh = parse_config(&text).expect("valid config");
        assert!(
            fresh.scenario.funding_on_grid,
            "the preset funds on the grid"
        );
        assert_eq!(
            crate::run_files::rfull_manifest(
                &fresh.scenario,
                crate::run_files::fingerprint_input()
            )
            .expect("manifest")
            .fundamental
            .version,
            crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_FAIR,
            "recorded, so a replay rebuilds the grid, the makers, the takers, their activity, the desks' terms, the transient impact, the slippage cap of options and the bound on a shortfall"
        );
        // The first run, at the preset's 09:00 UTC: the next grid instant
        // is 16:00, not 17:00.
        let first = run_funding(&fresh.scenario).expect("terms").first;
        assert_eq!(first.0 % H, 0, "on the grid");
        assert_eq!(first.0 - fresh.scenario.start.0, 7 * 3_600 * 1_000_000_000);
        let identity = scenario_identity("seconds", &fresh.scenario);
        let mut end = fresh.scenario.end();
        let mut left = first.0 - fresh.scenario.start.0;
        let mut funded = None;
        for run in 1..=30 {
            Carry {
                t: end,
                index: Decimal::ONE_THOUSAND,
                fundamental: Decimal::ONE_THOUSAND,
                preset: "seconds".to_owned(),
                identity: identity.clone(),
                windows: None,
            }
            .write(&runs.join(CARRY_FILE))
            .expect("carry");
            let mut cfg = parse_config(&text).expect("valid config");
            let (continued, warnings) = continue_from_carry(&mut cfg);
            assert!(warnings.is_empty(), "{warnings:?}");
            assert!(matches!(continued, Continued::Carried(..)), "{continued:?}");
            let s = &cfg.scenario;
            let terms = run_funding(s).expect("terms");
            // A run's end is exclusive: its stop comes first there.
            if terms.first < s.end() {
                funded = Some((run, s.start, terms.first));
                break;
            }
            // The same instant as the run before, closer: the countdown
            // goes on rather than starting over at 8 h.
            assert_eq!(terms.first, first, "run {run}");
            let now = terms.first.0 - s.start.0;
            assert!(now < left, "run {run}: {now} after {left}");
            left = now;
            end = s.end();
        }
        let (run, start, at) = funded.expect("a run pays the funding instant");
        // Run 20 ends on 16:00; run 21 starts there and pays at 16:00:01.
        assert_eq!(run, 21);
        assert_eq!(start, first, "the run that starts on 16:00");
        assert_eq!(at.0, first.0 + 1_000_000_000, "one second in");
        let _ = std::fs::remove_dir_all(&runs);
    }

    /// Once the run has ended (the driver thread sets
    /// `sealed` as its run returns), a REST stop or speed change is refused
    /// (409), never accepted (202) and then dropped; before, it is queued
    /// into the control loop.
    #[test]
    fn a_control_after_the_run_ended_is_refused() {
        let (tx, rx) = std::sync::mpsc::channel();
        let sealed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let state = Arc::new(xynthex_ws::RunState::new());
        let control = ServeControl {
            tx: std::sync::Mutex::new(tx),
            sealed: Arc::clone(&sealed),
            state: Arc::clone(&state),
            kept: None,
            revocations: None,
            roster: None,
            runs: None,
        };
        // Held for a verification: refused, with nothing queued.
        state.set_waiting(true);
        assert_eq!(
            control.stop(),
            Err(RunControlRefused::WaitingForVerification)
        );
        assert!(rx.try_recv().is_err());
        // An account's open is taken: the hold keeps it for the start (QA N86).
        let open = xynthex_core::venue::AccountOpen {
            account: AccountId(100_000),
            max_sessions: 1,
            cash: 1,
            base: 0,
        };
        assert_eq!(control.open_account(open), Ok(()));
        assert_eq!(rx.try_recv(), Ok(Control::AccountOpen(open)));
        state.set_waiting(false);
        assert_eq!(control.stop(), Ok(()));
        assert_eq!(rx.try_recv(), Ok(Control::Stop));
        sealed.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(control.stop(), Err(RunControlRefused::RunEnded));
        assert_eq!(
            control.speed(Speed::new(Decimal::from(2)).unwrap()),
            Err(RunControlRefused::RunEnded)
        );
        assert!(rx.try_recv().is_err(), "nothing queued after the end");
    }

    /// QA N25, N32: a live run is admitted under `xynthex-m2/4` by default,
    /// may name `xynthex-m2/3` or `xynthex-m2/2`, and may not name `xynthex-m2/1`, whose
    /// resting orders far from the mark reserve no initial margin.
    #[test]
    fn parse_config_defaults_to_the_sound_margin_rule() {
        use xynthex_core::scenario_margin::MarginRule;
        let with = |rule: &str| {
            parse_config(&format!(
                r#"{{ "scenario": {{ "preset": "seconds", "seed": 7, "length": 60{rule} }},
                     "run_dir": "target/tmp/serve-n25", "speed": "1" }}"#
            ))
        };
        for preset in ["seconds", "short", "continuous", "b4", "rm3", "rm3_days"] {
            let text = format!(
                r#"{{ "scenario": {{ "preset": "{preset}", "seed": 7, "length": 1 }},
                     "run_dir": "target/tmp/serve-n25", "speed": "1" }}"#
            );
            let cfg = parse_config(&text).expect("valid config");
            assert_eq!(cfg.scenario.margin_rule, MarginRule::M2V4, "{preset}");
        }
        assert_eq!(
            with("").expect("valid").scenario.margin_rule,
            MarginRule::M2V4
        );
        for name in ["m2_v4", "xynthex-m2/4"] {
            let rule = format!(r#", "margin_rule": "{name}""#);
            assert_eq!(
                with(&rule).expect("valid").scenario.margin_rule,
                MarginRule::M2V4
            );
        }
        for name in ["m2_v3", "xynthex-m2/3"] {
            let rule = format!(r#", "margin_rule": "{name}""#);
            assert_eq!(
                with(&rule).expect("valid").scenario.margin_rule,
                MarginRule::M2V3
            );
        }
        for name in ["m2_v2", "xynthex-m2/2"] {
            let rule = format!(r#", "margin_rule": "{name}""#);
            assert_eq!(
                with(&rule).expect("valid").scenario.margin_rule,
                MarginRule::M2V2
            );
        }
        for name in [r#""m2""#, r#""xynthex-m2/1""#, r#""pm""#, "1"] {
            let rule = format!(r#", "margin_rule": {name}"#);
            assert!(with(&rule).is_err(), "{name}");
        }
    }

    #[test]
    fn parse_config_supports_margin_rule_bots_and_signed_auth() {
        let signer = xynthex_gateway::auth::SignedTokenSigner::from_bytes(&[11_u8; 32]);
        let pk_hex: String = signer
            .verifier()
            .to_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let text = format!(
            r#"{{
                "scenario": {{
                    "preset": "continuous",
                    "seed": 7,
                    "margin_rule": "m2_v2",
                    "bots": {{ "makers": 6, "takers": 75 }}
                }},
                "run_dir": "target/tmp/serve-public-cfg",
                "speed": "1",
                "gateway": {{
                    "signed_auth": {{
                        "public_key_hex": "{pk_hex}",
                        "default_feed": 0
                    }}
                }}
            }}"#
        );
        let cfg = parse_config(&text).expect("valid config");
        assert!(cfg.scenario.margin_rule.is_m2_v2());
        assert_eq!(cfg.scenario.options_mms, 6);
        assert_eq!(cfg.scenario.noise_traders, 75);
        assert_eq!(
            cfg.gateway.signed_auth_public_key,
            Some(signer.verifier().to_bytes())
        );
        assert_eq!(cfg.gateway.signed_auth_feed, 0);
    }

    /// Issue #27: `gateway.rate_limits` is off when absent; its buckets and
    /// trusted proxies parse (`"private"` is every private block); a 0 is
    /// no limit; a bad value names the field.
    #[test]
    fn parse_config_reads_the_rate_limits() {
        use xynthex_gateway::edge_limits::{Bucket, RateLimits, private_blocks};
        let with = |gateway: &str| {
            parse_config(&format!(
                r#"{{ "scenario": {{ "preset": "continuous", "seed": 7 }},
                      "run_dir": "target/tmp/serve-limits-cfg", "speed": "1",
                      "gateway": {gateway} }}"#
            ))
        };
        let off = with("{}").expect("valid");
        assert!(off.gateway.rate_limits.is_disabled());
        let on = with(
            r#"{ "rate_limits": {
                 "order_entry": { "per_key": { "rate": 50, "burst": 250 },
                                  "per_ip": { "rate": 100, "burst": 500 } },
                 "rest": { "per_key": { "rate": 20, "burst": 100 },
                           "per_ip": { "rate": 0, "burst": 250 } },
                 "trusted_proxies": [ "private", "203.0.113.0/24" ] } }"#,
        )
        .expect("valid");
        let rl = &on.gateway.rate_limits;
        let defaults = RateLimits::defaults();
        assert_eq!(rl.order_entry, defaults.order_entry);
        assert_eq!(rl.rest.per_key, Bucket::new(20, 100));
        assert_eq!(rl.rest.per_ip, None, "a rate of 0 is no limit");
        let mut nets = private_blocks();
        nets.push("203.0.113.0/24".parse().expect("net"));
        assert_eq!(rl.trusted_proxies, nets);
        assert!(format!("{:?}", on.gateway).contains("rate_limits"));
        for (bad, field) in [
            (r#"{ "rate_limits": 1 }"#, "gateway.rate_limits"),
            (
                r#"{ "rate_limits": { "rest": { "per_ip": { "rate": 1 } } } }"#,
                "gateway.rate_limits.rest.per_ip",
            ),
            (
                r#"{ "rate_limits": { "trusted_proxies": [ "10.0.0.0/33" ] } }"#,
                "gateway.rate_limits.trusted_proxies",
            ),
        ] {
            assert_eq!(with(bad).map(|_| ()), Err(BadConfigFile(field)), "{bad}");
        }
    }

    /// ADR 0026 addendum: `history.retention.account_rows` caps the
    /// accounts' rows, 100,000 by default; `null` keeps all; a value out
    /// of range names the field.
    #[test]
    fn parse_config_reads_the_account_rows() {
        let with = |retention: &str| {
            parse_config(&format!(
                r#"{{ "scenario": {{ "preset": "continuous", "seed": 7 }},
                      "run_dir": "target/tmp/serve-history-cfg", "speed": "1",
                      "runs_dir": "target/tmp/serve-history-runs",
                      "external_feeds": [ {{ "id": 1, "set": "listed",
                                             "latency": {{ "fixed_ns": 1000000 }} }} ],
                      "history": {{ "retention": {retention} }} }}"#
            ))
        };
        let rows = |r: &str| {
            with(r)
                .expect("valid")
                .history
                .expect("history")
                .settings
                .retention
                .account_rows
        };
        assert_eq!(rows("{}"), Some(xynthex_history::ACCOUNT_ROWS));
        assert_eq!(rows(r#"{ "account_rows": 5000 }"#), Some(5_000));
        assert_eq!(rows(r#"{ "account_rows": null }"#), None);
        for bad in [r#"{ "account_rows": 10 }"#, r#"{ "account_rows": "x" }"#] {
            assert_eq!(
                with(bad).map(|_| ()),
                Err(BadConfigFile("history.retention.account_rows")),
                "{bad}"
            );
        }
        // A fresh config has no previous run: only a continued run's
        // account carry sets it.
        assert!(with("{}").expect("valid").previous_run.is_none());
    }

    /// Issue #24: `gateway.rest_orders` is on by default, `false` turns it
    /// off, and its object sets the wait, the REST session's cancel on
    /// disconnect and the routes' rate limit; a wrong value is refused.
    #[test]
    fn parse_config_reads_rest_orders() {
        use xynthex_gateway::rate_limit::RateLimitPolicy;
        let with = |rest: &str| {
            parse_config(&format!(
                r#"{{ "scenario": {{ "preset": "continuous", "seed": 7 }},
                     "run_dir": "target/tmp/serve-rest-cfg", "speed": "1",
                     "gateway": {{ {rest} }} }}"#
            ))
        };
        let default = with("").expect("valid").gateway.rest_orders;
        assert!(default.enabled);
        assert_eq!(default.cod, Some(true));
        assert_eq!(default.rate_limit, RateLimitPolicy::Disabled);
        assert!(
            !with(r#""rest_orders": false"#)
                .expect("valid")
                .gateway
                .rest_orders
                .enabled
        );
        let set = with(
            r#""rest_orders": { "wait_ms": 250, "cod": "accountDefault",
                "rate_limit": { "max_commands": 3, "window_ms": 1000, "exempt_cancels": false } }"#,
        )
        .expect("valid")
        .gateway
        .rest_orders;
        assert!(set.enabled);
        assert_eq!(set.wait, Duration::from_millis(250));
        assert_eq!(set.cod, None);
        assert_eq!(
            set.rate_limit,
            RateLimitPolicy::SlidingWindow {
                max_commands: 3,
                window_ns: 1_000_000_000,
                exempt_cancels: false,
            }
        );
        for wrong in [
            r#""rest_orders": 1"#,
            r#""rest_orders": { "cod": "maybe" }"#,
            r#""rest_orders": { "wait_ms": 0 }"#,
            r#""rest_orders": { "rate_limit": { "max_commands": 0, "window_ms": 1 } }"#,
        ] {
            assert_eq!(
                with(wrong).map(|_| ()),
                Err(BadConfigFile("gateway.rest_orders")),
                "{wrong}"
            );
        }
    }

    /// QA 90 (ADR 0022): with REST order entry on and a WS or REST
    /// listener, the run declares every external account to the core with
    /// its interactive sessions plus the REST slot, once: the configured
    /// ones and the kept ones alike, whatever release kept them. Off, or
    /// without a listener for it, nothing changes. A repeated open of a
    /// kept account (`xynthex-auth` at each token) takes its interactive
    /// sessions and keeps its balance.
    #[test]
    fn every_external_account_gets_its_rest_slot_once() {
        let runs = std::env::temp_dir().join(format!("xynthex-rest-slot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&runs);
        std::fs::create_dir_all(&runs).expect("runs dir");
        let config = |gateway: &str| {
            let text = format!(
                r#"{{
                    "scenario": {{ "preset": "continuous", "seed": 7 }},
                    "run_dir": "{}",
                    "runs_dir": "{}",
                    "speed": "1",
                    "external": [ {{ "account": 100, "cash": "1", "base": "0", "inbound_latency_ns": 0,
                                     "max_sessions": 1, "cancel_on_disconnect": true, "feed": 1 }} ],
                    "external_feeds": [ {{ "id": 1, "set": "listed", "latency": {{ "fixed_ns": 1000000 }} }} ],
                    "gateway": {{ "secrets": {{ "100": "s3cr3t" }} {gateway} }}
                }}"#,
                runs.join("run").display(),
                runs.display()
            );
            parse_config(&text).expect("valid config")
        };
        // An account kept before ADR 0022: one session.
        let old = ExternalAccount {
            account: AccountId(5_000),
            cash: CashQ(7),
            base: BaseQ(0),
            inbound_latency_ns: 0,
            max_sessions: 1,
            cancel_on_disconnect: true,
            feed: FeedId(1),
        };
        let kept = KeptAccounts::open(&runs.join(ACCOUNTS_FILE));
        assert!(kept.keep(old));
        let ws = r#", "listeners": { "ws": "127.0.0.1:0" }"#;
        let sessions = |cfg: &ServeConfig| -> Vec<(u32, u32)> {
            cfg.scenario
                .external
                .iter()
                .map(|e| (e.account.0, e.max_sessions))
                .collect()
        };
        let mut on = config(ws);
        let _ = restore_accounts(&mut on);
        assert!(rest_slot_on(&on));
        assert_eq!(sessions(&on), [(100, 1), (5_000, 1)]);
        let raised = with_rest_slots(&on);
        assert_eq!(sessions(&raised), [(100, 2), (5_000, 2)]);
        check(&on).expect("the configuration as written");
        // Off, or no listener serves REST: no slot.
        let mut off = config(&format!(r#"{ws}, "rest_orders": false"#));
        let _ = restore_accounts(&mut off);
        assert!(!rest_slot_on(&off));
        assert_eq!(sessions(&with_rest_slots(&off)), [(100, 1), (5_000, 1)]);
        let mut none = config("");
        let _ = restore_accounts(&mut none);
        assert!(!rest_slot_on(&none));
        assert_eq!(sessions(&with_rest_slots(&none)), [(100, 1), (5_000, 1)]);
        // The account opened again with two interactive sessions (a market
        // maker): kept with two from now on, its balance as it was.
        assert!(!kept.keep(ExternalAccount {
            max_sessions: 2,
            cash: CashQ(1),
            ..old
        }));
        let mut next = config(ws);
        let _ = restore_accounts(&mut next);
        let account = next.scenario.external.iter().find(|e| e.account.0 == 5_000);
        assert_eq!(
            account.map(|e| (e.max_sessions, e.cash)),
            Some((2, CashQ(7)))
        );
        assert_eq!(sessions(&with_rest_slots(&next)), [(100, 2), (5_000, 3)]);
        let _ = std::fs::remove_dir_all(&runs);
    }

    /// QA N155: with more kept accounts than a run declares, the ones left
    /// out were the newest, whatever they held, and lost it. The ones with
    /// a position or a changed balance go first, then the newest; one left
    /// out opens with its kept balance.
    #[test]
    fn above_the_account_cap_the_accounts_with_something_to_lose_go_first() {
        use crate::account_carry::{ACCOUNT_CARRY_FILE, AccountCarry, HeldAccount};
        let runs = std::env::temp_dir().join(format!("xynthex-account-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&runs);
        std::fs::create_dir_all(&runs).expect("runs dir");
        let text = format!(
            r#"{{
                "scenario": {{ "preset": "continuous", "seed": 7 }},
                "run_dir": "{}",
                "runs_dir": "{}",
                "speed": "1",
                "continue": true,
                "external_feeds": [ {{ "id": 1, "set": "listed", "latency": {{ "fixed_ns": 1000000 }} }} ],
                "gateway": {{}}
            }}"#,
            runs.join("run").display(),
            runs.display()
        );
        let mut cfg = parse_config(&text).expect("valid config");
        let guest = |id: u32| ExternalAccount {
            account: AccountId(id),
            cash: CashQ(10),
            base: BaseQ(0),
            inbound_latency_ns: 0,
            max_sessions: 1,
            cancel_on_disconnect: true,
            feed: FeedId(1),
        };
        let over = 3u32;
        let first = 100_000u32;
        let last = first + u32::try_from(MAX_EXTERNAL_ACCOUNTS).unwrap() + over - 1;
        let path = runs.join(ACCOUNTS_FILE);
        let all: BTreeMap<_, _> = (first..=last).map(|i| (AccountId(i), guest(i))).collect();
        write_kept(&path, &all);
        // The oldest traded; every other one is as it was opened.
        let held = |id: u32, cash: i128| HeldAccount {
            account: AccountId(id),
            cash,
            base: 0,
            kept: Some((10, 0)),
            positions: Vec::new(),
            totals: None,
            hedge: false,
            legs: Vec::new(),
        };
        AccountCarry {
            run_id: "r".to_owned(),
            index: Decimal::from(1_000),
            accounts: std::iter::once(held(first, 9))
                .chain((first + 1..=last).map(|i| held(i, 10)))
                .collect(),
        }
        .write(&runs.join(ACCOUNT_CARRY_FILE))
        .expect("carry");
        let warnings = restore_accounts(&mut cfg);
        let ids: Vec<u32> = cfg.scenario.external.iter().map(|e| e.account.0).collect();
        assert_eq!(ids.len(), MAX_EXTERNAL_ACCOUNTS, "{warnings:?}");
        assert_eq!((ids[0], ids[1]), (first, first + over + 1));
        assert_eq!(ids.last(), Some(&last));
        assert!(
            warnings[0].contains("3 kept account(s) not declared"),
            "{warnings:?}"
        );
        assert!(
            warnings[0].ends_with("; 0 of them with a carry"),
            "{warnings:?}"
        );
        let _ = restore_account_carry(&mut cfg);
        assert_eq!(cfg.scenario.external[0].cash, CashQ(9));
        check(&cfg).expect("the run starts with them");
        // One left out, with a deposit since: `xynthex-auth` asks with the
        // opening balance, the run opens it with the kept one.
        let (tx, rx) = std::sync::mpsc::channel();
        let control = ServeControl {
            tx: std::sync::Mutex::new(tx),
            sealed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            state: Arc::new(xynthex_ws::RunState::new()),
            kept: Some(KeptAccounts::open(&path)),
            revocations: None,
            roster: None,
            runs: None,
        };
        let kept = control.kept.as_ref().expect("kept");
        assert_eq!(kept.accounts().len(), all.len(), "all stay kept");
        kept.adjust(AccountId(first + 1), 5, 0);
        control
            .open_account(xynthex_core::venue::AccountOpen {
                account: AccountId(first + 1),
                max_sessions: 1,
                cash: 10,
                base: 0,
            })
            .expect("queued");
        assert!(
            matches!(rx.try_recv(), Ok(Control::AccountOpen(o)) if o.cash == 15),
            "opened with its deposit"
        );
        let _ = std::fs::remove_dir_all(&runs);
    }

    /// QA batch 2, bug D: a guest opened during a run (`admin/account/open`)
    /// that deposits, then reconnects to the next run with the token it
    /// holds (no new open), was refused its account view `NotExternal`:
    /// the next run's registry had no store for it. The account is kept
    /// in the runs directory with its deposits, and the next run declares
    /// it from its start: a store (the account snapshot) and collateral
    /// views. A repeated open keeps the deposits; a retired account is
    /// forgotten.
    #[test]
    fn an_account_opened_during_a_run_is_declared_by_the_next_runs() {
        use xynthex_core::venue::AccountAdjust;
        use xynthex_driver::scheduler::IngressLimits;
        let runs =
            std::env::temp_dir().join(format!("xynthex-kept-accounts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&runs);
        std::fs::create_dir_all(&runs).expect("runs dir");
        let config = |runs: &Path| {
            let text = format!(
                r#"{{
                    "scenario": {{ "preset": "continuous", "seed": 7 }},
                    "run_dir": "{}",
                    "runs_dir": "{}",
                    "speed": "1",
                    "external_feeds": [ {{ "id": 1, "set": "listed", "latency": {{ "fixed_ns": 1000000 }} }} ],
                    "gateway": {{}}
                }}"#,
                runs.join("run").display(),
                runs.display()
            );
            parse_config(&text).expect("valid config")
        };
        let guest = |cash: i128| ExternalAccount {
            account: AccountId(5_000),
            cash: CashQ(cash),
            base: BaseQ(0),
            inbound_latency_ns: 0,
            max_sessions: 1,
            cancel_on_disconnect: true,
            feed: FeedId(1),
        };
        // The first run: the guest is opened, deposits, is opened again
        // (`xynthex-auth` at each token) with its preferred balance.
        let first = config(&runs);
        assert_eq!(first.continuity.accounts, Some(runs.join(ACCOUNTS_FILE)));
        let (tx, _rx) = std::sync::mpsc::channel();
        let control = ServeControl {
            tx: std::sync::Mutex::new(tx),
            sealed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            state: Arc::new(xynthex_ws::RunState::new()),
            kept: first.continuity.accounts.as_deref().map(KeptAccounts::open),
            revocations: None,
            roster: None,
            runs: None,
        };
        control.keep_account(&guest(10));
        assert_eq!(
            control.adjust_account(AccountAdjust {
                account: AccountId(5_000),
                cash: 5,
                base: 0,
            }),
            Ok(())
        );
        control.keep_account(&guest(10));
        // The next run declares it, with its deposit.
        let mut next = config(&runs);
        assert!(!next.scenario.external.iter().any(|e| e.account.0 == 5_000));
        let warnings = restore_accounts(&mut next);
        assert_eq!(next.scenario.external, vec![guest(15)], "{warnings:?}");
        check(&next).expect("the run starts with it");
        // As `serve_with` builds them: a store for the account view and a
        // feed for the collateral views.
        let (_ingress, registry) = Registry::with_ingress(
            IngressLimits::default(),
            next.scenario.start,
            (),
            next.scenario.external.clone(),
        );
        let proof = Credentials::new([(AccountId(5_000), b"guest".to_vec())])
            .expect("credentials")
            .authenticate(AccountId(5_000), b"guest")
            .expect("proof")
            .view_proof();
        assert!(registry.store(&proof).is_some(), "not NotExternal");
        let hub = Hub::new(Arc::clone(&registry))
            .with_feeds(
                &next.scenario.external_feeds,
                next.scenario.external.iter().map(|e| (e.account, e.feed.0)),
                TRADES_KEPT,
                COLLATERAL_HELD,
            )
            .expect("feeds");
        assert!(hub.held().has_feed(AccountId(5_000)), "collateral views");
        // Retired: no later run declares it.
        control.forget_account(AccountId(5_000));
        let mut later = config(&runs);
        let _ = restore_accounts(&mut later);
        assert!(later.scenario.external.is_empty());
        // A kept account on a feed the run does not declare is left out.
        let kept = KeptAccounts::open(&runs.join(ACCOUNTS_FILE));
        assert!(kept.keep(ExternalAccount {
            feed: FeedId(9),
            ..guest(1)
        }));
        let mut other = config(&runs);
        let warnings = restore_accounts(&mut other);
        assert!(other.scenario.external.is_empty());
        assert!(warnings.iter().any(|w| w.contains("feed")), "{warnings:?}");
        let _ = std::fs::remove_dir_all(&runs);
    }

    /// Issue #26: a revocation `admin/revoke` queued is kept in the runs
    /// directory and applied to the verifier of every later run until the
    /// tokens it names have expired, so a revoked key cannot log on again
    /// once the run restarts.
    #[test]
    fn revocations_are_kept_for_the_next_runs_until_they_expire() {
        use xynthex_gateway::auth::{
            AccountRole, SignedTokenClaims, SignedTokenSigner, TokenKind, default_scopes,
        };
        let dir = std::env::temp_dir().join(format!(
            "xynthex-revocations-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(REVOCATIONS_FILE);
        let (tx, _rx) = std::sync::mpsc::channel();
        let control = ServeControl {
            tx: std::sync::Mutex::new(tx),
            sealed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            state: Arc::new(xynthex_ws::RunState::new()),
            kept: None,
            revocations: Some(KeptRevocations::open(&path, 1_000)),
            roster: None,
            runs: None,
        };
        let now = xynthex_gateway::auth::now_unix_secs();
        control.keep_revocation(Some("key-1"), None, Some(now + 3_600));
        control.keep_revocation(None, Some(AccountId(100_001)), Some(now + 60));
        // Expired already: never kept.
        control.keep_revocation(Some("old"), None, Some(1));

        // The next run's verifier refuses the key and the guest's tokens.
        let signer = SignedTokenSigner::from_bytes(&[3_u8; 32]);
        let token = |jti: &str, account: u32| {
            signer
                .sign(&SignedTokenClaims {
                    sub: "u".into(),
                    account_id: account,
                    role: AccountRole::Retail,
                    kind: TokenKind::ApiKey,
                    exp: now + 7_200,
                    jti: jti.into(),
                    scopes: default_scopes(),
                })
                .expect("sign")
        };
        let next = KeptRevocations::open(&path, now);
        assert_eq!(next.counts(), (1, 1));
        let verifier = signer.verifier();
        next.apply(&verifier);
        assert!(
            verifier
                .verify_token(&token("key-1", 100_000), now)
                .is_err()
        );
        assert!(
            verifier
                .verify_token(&token("guest", 100_001), now)
                .is_err()
        );
        assert!(verifier.verify_token(&token("key-2", 100_000), now).is_ok());
        // Once every token it names has expired, a revocation is dropped.
        assert_eq!(KeptRevocations::open(&path, now + 61).counts(), (1, 0));
        assert_eq!(KeptRevocations::open(&path, now + 3_601).counts(), (0, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
