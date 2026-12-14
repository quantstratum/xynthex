//! The gateway's `diag/` vocabulary (`docs/design/gateway.md` 10):
//! `gateway.jsonl` and `config.json`.
//!
//! It lives in the gateway crate (moved from `xynthex_driver::diag::gateway`
//! in XM4-09e), outside the crates whose source trees the core fingerprint
//! covers (CORE 10.2), so a change to the gateway's diag format never
//! changes the fingerprint.
//!
//! What a client controls cannot grow `diag/` or the writer without bound,
//! and cannot write free text:
//!
//! - Every reason and result is an enum: [`Protocol`], [`S1`] (the one S1
//!   type of gateway.md 12.1, [`crate::s1`]), [`EdgeReject`], [`LogonResult`],
//!   [`ConnectionEnd`].
//! - Client text (CompIDs, `SendingTime`, the remote address) is a
//!   [`ClientText`]: at most [`CLIENT_TEXT_MAX`] bytes of printable ASCII,
//!   other bytes replaced by `?`, and a cut marked by a trailing `...`.
//! - Lines a client can cause before it is authenticated (`edge_reject`, a
//!   refused `logon`, an unauthenticated `connection`, `connection_refused`)
//!   share one cap of lines per wall second across connections; what goes
//!   over is counted and written as one `suppressed` line. Edge rejects are
//!   also counted per connection and reason (at most one line per wall
//!   second each, with one sample trace), and a connection's counts are
//!   written and dropped when it closes ([`GatewayWriter::connection_closed`]);
//!   the number of counted pairs is bounded too.
//!
//! The writer is synchronous. The one gateway writer thread that owns it
//! and the channel to it are XM4-09's, with two rules (section 10): the
//! channel is bounded and written with a try send that counts lost lines,
//! and no line is sent while the registry lock is held.

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use xynthex_core::sessions::CloseReason;
use xynthex_tape::diag::{CONFIG, DiagFile, Wall};
use xynthex_types::FeedId;

pub use crate::s1::S1;

/// Wall nanoseconds in one second.
const SECOND: Wall = 1_000_000_000;

/// The most bytes of client text kept in a line.
pub const CLIENT_TEXT_MAX: usize = 64;

/// The default cap of client-caused lines per wall second, across
/// connections.
pub const DEFAULT_LINES_PER_SECOND: u64 = 100;

/// The most (connection, reason) pairs counted at once; rejects beyond are
/// counted as suppressed.
pub const MAX_REJECT_PAIRS: usize = 4_096;

/// Text a client sent, made safe for `diag/`: printable ASCII only (other
/// bytes become `?`), at most [`CLIENT_TEXT_MAX`] bytes, a cut marked by a
/// trailing `...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientText(String);

impl ClientText {
    /// The safe form of `bytes`.
    #[must_use]
    pub fn new(bytes: &[u8]) -> Self {
        let cut = bytes.len() > CLIENT_TEXT_MAX;
        let keep = if cut {
            CLIENT_TEXT_MAX - 3
        } else {
            bytes.len()
        };
        let mut text: String = bytes[..keep]
            .iter()
            .map(|&b| {
                if (0x20..=0x7e).contains(&b) {
                    char::from(b)
                } else {
                    '?'
                }
            })
            .collect();
        if cut {
            text.push_str("...");
        }
        Self(text)
    }

    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for ClientText {
    fn from(s: &str) -> Self {
        Self::new(s.as_bytes())
    }
}

/// The protocol of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// FIX 4.4.
    Fix,
    /// SBE over FIXP: order entry.
    Sbe,
    /// SBE market data (gateway.md 13.4, 13.5).
    SbeMd,
    /// WebSocket.
    Ws,
    /// REST.
    Rest,
}

impl Protocol {
    const fn name(self) -> &'static str {
        match self {
            Self::Fix => "fix",
            Self::Sbe => "sbe",
            Self::SbeMd => "sbe_md",
            Self::Ws => "ws",
            Self::Rest => "rest",
        }
    }
}

/// Why an edge rejected a message before ingress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EdgeReject {
    /// Not a valid message of the protocol: the engine's session-level
    /// reject, which has no S1 name.
    Malformed,
    /// An edge reject with its S1 name, as the client got it.
    S1(S1),
}

impl EdgeReject {
    const fn name(self) -> &'static str {
        match self {
            Self::Malformed => "Malformed",
            Self::S1(s) => s.name(),
        }
    }
}

/// The result of a logon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogonResult {
    /// The session opened.
    Accepted,
    /// Refused, with the S1 name the client read.
    Refused(S1),
}

/// How a connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionEnd {
    /// It had an open session, closed for this reason.
    Session(CloseReason),
    /// It never had an open session.
    NoSession,
}

impl ConnectionEnd {
    const fn name(self) -> &'static str {
        match self {
            Self::Session(CloseReason::Logout) => "Logout",
            Self::Session(CloseReason::Disconnect) => "Disconnect",
            Self::Session(CloseReason::HeartbeatTimeout) => "HeartbeatTimeout",
            Self::Session(CloseReason::SlowConsumer) => "SlowConsumer",
            Self::Session(CloseReason::Operator) => "Operator",
            Self::NoSession => "NoSession",
        }
    }
}

/// Who a logon names. There is no variant for a password or a token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogonId {
    /// FIX or FIXP CompIDs (allowed in `diag/`), as the client sent them.
    CompIds {
        /// `SenderCompID`.
        sender: ClientText,
        /// `TargetCompID`.
        target: ClientText,
    },
    /// A WS or REST token logon: the token itself is never written.
    Token,
}

/// The most SBE header times kept in a transport line.
const MAX_SBE_TIMES: usize = 4;

/// A line of `gateway.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayLine {
    /// A connection opened or closed.
    Connection {
        /// The connection id the gateway gave it.
        connection: u64,
        /// The protocol.
        protocol: Protocol,
        /// The remote address.
        remote: ClientText,
        /// The wall reading at open.
        opened: Wall,
        /// The wall reading at close, and how it ended, once closed.
        closed: Option<(Wall, ConnectionEnd)>,
        /// Whether it had authenticated: an unauthenticated connection's
        /// lines fall under the per-second cap.
        authenticated: bool,
    },
    /// A logon attempt.
    Logon {
        /// The wall reading.
        wall: Wall,
        /// The connection.
        connection: u64,
        /// The account, if one was named.
        account: Option<u32>,
        /// What identified it.
        id: LogonId,
        /// The result; a refused logon falls under the per-second cap.
        result: LogonResult,
    },
    /// Transport times of one item.
    Transport {
        /// The item's trace.
        trace: u64,
        /// FIX `MsgSeqNum`, if FIX.
        msg_seq_num: Option<u64>,
        /// FIX `SendingTime` as sent, if FIX.
        sending_time: Option<ClientText>,
        /// The socket receive wall reading.
        received: Wall,
        /// SBE header times, if SBE (at most four kept).
        sbe_times: Option<Vec<u64>>,
    },
    /// A slow consumer dropped.
    SlowConsumer {
        /// The wall reading.
        wall: Wall,
        /// The connection.
        connection: u64,
        /// Its outbound queue depth.
        depth: usize,
        /// Messages dropped.
        dropped: u64,
    },
    /// Reports not delivered to an account.
    Undelivered {
        /// The wall reading.
        wall: Wall,
        /// The account.
        account: u32,
        /// How many.
        count: u64,
    },
    /// Reports dropped from an account's retention.
    RetentionDrop {
        /// The wall reading.
        wall: Wall,
        /// The account.
        account: u32,
        /// How many.
        count: u64,
    },
    /// An edge (a listener and its tasks) ended before the seal, which
    /// stops the run (XM4-16): its name and its error, bounded; the error
    /// is the edge's own (an accept or bind failure), never client input
    /// or a credential.
    EdgeEnded {
        /// The wall reading.
        wall: Wall,
        /// The edge, e.g. `fix`.
        edge: &'static str,
        /// Its error, if it gave one.
        error: Option<ClientText>,
    },
    /// An edge's counters when `serve` stops it (XM4-16): transient
    /// accept errors, and for FIX the ADL closes rendered without a side
    /// (`FixEdge::adl_without_side`).
    EdgeCounts {
        /// The wall reading.
        wall: Wall,
        /// The edge.
        edge: &'static str,
        /// Transient accept errors.
        accept_errors: u64,
        /// ADL closes without a side, for FIX; 0 elsewhere.
        adl_without_side: u64,
        /// Reports refused for an unknown `k_cash`, for SBE order entry; 0
        /// elsewhere.
        unscaled_reports: u64,
    },
}

impl GatewayLine {
    /// The wall reading the line is filed under, and whether a client can
    /// cause it before it is authenticated (then it is capped).
    const fn wall_and_capped(&self) -> (Wall, bool) {
        match self {
            Self::Connection {
                opened,
                closed,
                authenticated,
                ..
            } => (
                match closed {
                    Some((w, _)) => *w,
                    None => *opened,
                },
                !*authenticated,
            ),
            Self::Logon { wall, result, .. } => (*wall, matches!(result, LogonResult::Refused(_))),
            Self::Transport { received, .. } => (*received, false),
            Self::SlowConsumer { wall, .. }
            | Self::Undelivered { wall, .. }
            | Self::RetentionDrop { wall, .. }
            | Self::EdgeEnded { wall, .. }
            | Self::EdgeCounts { wall, .. } => (*wall, false),
        }
    }

    fn json(&self) -> Value {
        match self {
            Self::Connection {
                connection,
                protocol,
                remote,
                opened,
                closed,
                authenticated,
            } => json!({"kind": "connection", "connection": connection,
                "protocol": protocol.name(), "remote": remote.as_str(), "opened": opened,
                "closed": closed.map(|(w, _)| w), "end": closed.map(|(_, e)| e.name()),
                "authenticated": authenticated}),
            Self::Logon {
                wall,
                connection,
                account,
                id,
                result,
            } => {
                let mut v = json!({"kind": "logon", "wall": wall, "connection": connection,
                "account": account, "result": match result {
                    LogonResult::Accepted => "Accepted",
                    LogonResult::Refused(s) => s.name(),
                }});
                match id {
                    LogonId::CompIds { sender, target } => {
                        v["sender_comp_id"] = json!(sender.as_str());
                        v["target_comp_id"] = json!(target.as_str());
                    }
                    LogonId::Token => v["by"] = json!("token"),
                }
                v
            }
            Self::Transport {
                trace,
                msg_seq_num,
                sending_time,
                received,
                sbe_times,
            } => json!({"kind": "transport", "trace": trace, "msg_seq_num": msg_seq_num,
                "sending_time": sending_time.as_ref().map(ClientText::as_str),
                "received": received,
                "sbe_times": sbe_times.as_ref().map(|t| &t[..t.len().min(MAX_SBE_TIMES)])}),
            Self::SlowConsumer {
                wall,
                connection,
                depth,
                dropped,
            } => json!({"kind": "slow_consumer", "wall": wall, "connection": connection,
                "depth": depth, "dropped": dropped}),
            Self::Undelivered {
                wall,
                account,
                count,
            } => json!({"kind": "undelivered", "wall": wall, "account": account, "count": count}),
            Self::RetentionDrop {
                wall,
                account,
                count,
            } => {
                json!({"kind": "retention_drop", "wall": wall, "account": account, "count": count})
            }
            Self::EdgeEnded { wall, edge, error } => json!({"kind": "edge_ended", "wall": wall,
                "edge": edge, "error": error.as_ref().map(ClientText::as_str)}),
            Self::EdgeCounts {
                wall,
                edge,
                accept_errors,
                adl_without_side,
                unscaled_reports,
            } => json!({"kind": "edge_counts", "wall": wall, "edge": edge,
                "accept_errors": accept_errors, "adl_without_side": adl_without_side,
                "unscaled_reports": unscaled_reports}),
        }
    }
}

#[derive(Debug, Default)]
struct RejectCount {
    count: u64,
    sample: Option<u64>,
    last_line: Option<Wall>,
    last_wall: Wall,
    /// The connection is an authenticated session: its lines are not
    /// under the shared unauthenticated cap (they are bounded already, one
    /// per reason per wall second).
    authenticated: bool,
}

/// The shared cap on client-caused lines.
#[derive(Debug)]
struct Cap {
    per_second: u64,
    second: Option<Wall>,
    used: u64,
    suppressed: u64,
}

/// The writer of `gateway.jsonl`.
#[derive(Debug)]
pub struct GatewayWriter {
    file: DiagFile,
    rejects: BTreeMap<(u64, EdgeReject), RejectCount>,
    refused: RejectCount,
    cap: Cap,
}

impl GatewayWriter {
    /// A writer over `file` with the default cap.
    #[must_use]
    pub const fn new(file: DiagFile) -> Self {
        Self::with_cap(file, DEFAULT_LINES_PER_SECOND)
    }

    /// A writer whose client-caused lines are capped at `per_second` per
    /// wall second, across connections.
    #[must_use]
    pub const fn with_cap(file: DiagFile, per_second: u64) -> Self {
        Self {
            file,
            rejects: BTreeMap::new(),
            refused: RejectCount {
                count: 0,
                sample: None,
                last_line: None,
                last_wall: 0,
                authenticated: false,
            },
            cap: Cap {
                per_second,
                second: None,
                used: 0,
                suppressed: 0,
            },
        }
    }

    /// Writes a line that is capped if `capped`: within this second's
    /// allowance it is written, else counted as suppressed. A new second
    /// first writes the previous one's suppressed count and flushes.
    fn emit(&mut self, wall: Wall, capped: bool, value: &Value) {
        let second = wall / SECOND;
        if self.cap.second != Some(second) {
            self.roll(wall);
            self.cap.second = Some(second);
        }
        if capped {
            if self.cap.used >= self.cap.per_second {
                self.cap.suppressed = self.cap.suppressed.saturating_add(1);
                return;
            }
            self.cap.used += 1;
        }
        self.file.line(value);
    }

    /// Ends the current second: its suppressed count, then a flush.
    fn roll(&mut self, wall: Wall) {
        if self.cap.suppressed > 0 {
            self.file
                .line(&json!({"kind": "suppressed", "wall": wall, "count": self.cap.suppressed}));
        }
        self.cap.used = 0;
        self.cap.suppressed = 0;
        self.file.flush();
    }

    /// The writer thread's idle call: when `wall` is in
    /// a later wall second than the last line, ends that second (its
    /// suppressed count, then a flush). Without it the file is flushed only
    /// when a line of a later second arrives, or at [`Self::finish`].
    pub fn tick(&mut self, wall: Wall) {
        let second = wall / SECOND;
        if self.cap.second.is_some_and(|s| s != second) {
            self.roll(wall);
            self.cap.second = Some(second);
        }
    }

    /// The events the channel to the writer thread refused: one `lost`
    /// line, outside the cap, so the file itself says how many events never
    /// reached it.
    pub fn channel_lost(&mut self, wall: Wall, count: u64) {
        self.emit(
            wall,
            false,
            &json!({"kind": "lost", "wall": wall, "count": count}),
        );
    }

    /// Writes one line.
    pub fn line(&mut self, line: &GatewayLine) {
        let (wall, capped) = line.wall_and_capped();
        self.emit(wall, capped, &line.json());
    }

    /// Counts one edge reject (per connection and reason, at most one line
    /// per wall second each, with a sample trace). The lines of a
    /// connection that is not `authenticated` share the cap of
    /// unauthenticated lines; an authenticated session's are not under it,
    /// so a flood of malformed messages from other
    /// connections cannot suppress a session's `IngressFull` line.
    pub fn reject(
        &mut self,
        wall: Wall,
        connection: u64,
        reason: EdgeReject,
        trace: Option<u64>,
        authenticated: bool,
    ) {
        let key = (connection, reason);
        if !self.rejects.contains_key(&key) && self.rejects.len() >= MAX_REJECT_PAIRS {
            self.cap.suppressed = self.cap.suppressed.saturating_add(1);
            return;
        }
        let c = self.rejects.entry(key).or_default();
        c.authenticated = authenticated;
        if bump(c, wall, trace) {
            let line = reject_line(connection, reason, c, wall);
            *c = RejectCount {
                last_line: Some(wall),
                authenticated,
                ..RejectCount::default()
            };
            self.emit(wall, !authenticated, &line);
        }
    }

    /// Counts one connection refused over `max_connections` (at most one
    /// line per wall second, under the cap).
    pub fn refused(&mut self, wall: Wall) {
        if bump(&mut self.refused, wall, None) {
            let line = json!({"kind": "connection_refused", "wall": wall,
                "count": self.refused.count});
            self.refused = RejectCount {
                last_line: Some(wall),
                ..RejectCount::default()
            };
            self.emit(wall, true, &line);
        }
    }

    /// A connection closed: writes its pending reject counts and forgets
    /// it.
    pub fn connection_closed(&mut self, wall: Wall, connection: u64) {
        let keys: Vec<(u64, EdgeReject)> = self
            .rejects
            .range((connection, EdgeReject::Malformed)..)
            .take_while(|((c, _), _)| *c == connection)
            .map(|(k, _)| *k)
            .collect();
        for key in keys {
            if let Some(c) = self.rejects.remove(&key)
                && c.count > 0
            {
                let line = reject_line(key.0, key.1, &c, c.last_wall);
                self.emit(wall, !c.authenticated, &line);
            }
        }
    }

    /// The counted (connection, reason) pairs, for tests.
    #[must_use]
    pub fn reject_pairs(&self) -> usize {
        self.rejects.len()
    }

    /// Writes every pending count and the suppressed count, flushes, and
    /// returns the file, for its lost count.
    #[must_use]
    pub fn finish(mut self, wall: Wall) -> DiagFile {
        let pending: Vec<((u64, EdgeReject), RejectCount)> =
            std::mem::take(&mut self.rejects).into_iter().collect();
        for ((connection, reason), c) in pending {
            if c.count > 0 {
                let line = reject_line(connection, reason, &c, c.last_wall);
                self.emit(wall, !c.authenticated, &line);
            }
        }
        if self.refused.count > 0 {
            let line = json!({"kind": "connection_refused", "wall": self.refused.last_wall,
                "count": self.refused.count});
            self.emit(wall, true, &line);
        }
        self.roll(wall);
        std::mem::replace(&mut self.file, DiagFile::none())
    }
}

/// Counts one event; true when its line is due (the first, then at most
/// once per wall second).
fn bump(c: &mut RejectCount, wall: Wall, trace: Option<u64>) -> bool {
    c.count = c.count.saturating_add(1);
    c.last_wall = wall;
    if c.sample.is_none() {
        c.sample = trace;
    }
    c.last_line
        .is_none_or(|last| wall.saturating_sub(last) >= SECOND)
}

fn reject_line(connection: u64, reason: EdgeReject, c: &RejectCount, wall: Wall) -> Value {
    json!({"kind": "edge_reject", "wall": wall, "connection": connection,
        "reason": reason.name(), "count": c.count, "sample_trace": c.sample})
}

/// One event for the gateway writer thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagEvent {
    /// A line ([`GatewayWriter::line`]).
    Line(GatewayLine),
    /// An edge reject ([`GatewayWriter::reject`]).
    Reject {
        /// The wall reading.
        wall: Wall,
        /// The connection.
        connection: u64,
        /// The reason.
        reason: EdgeReject,
        /// A sample trace.
        trace: Option<u64>,
        /// Whether the connection is an authenticated session.
        authenticated: bool,
    },
    /// A connection refused over `max_connections`.
    Refused(Wall),
    /// A connection closed.
    Closed {
        /// The wall reading.
        wall: Wall,
        /// The connection.
        connection: u64,
    },
}

/// The default capacity of the channel to the writer thread.
pub const DIAG_CHANNEL: usize = 4_096;

/// The edges' end of the channel to the one gateway writer thread
/// (gateway.md 10). Bounded, written with a try send: a full channel never
/// blocks an edge or the hub, and each event it refuses is counted as
/// lost. An edge never sends while it holds the registry lock: the
/// registry writes no diag line, and an edge reports after the registry
/// call returns.
#[derive(Debug, Clone)]
pub struct DiagSender {
    tx: std::sync::mpsc::SyncSender<DiagEvent>,
    lost: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl DiagSender {
    /// Sends `event` if the channel has room, else counts it lost.
    pub fn send(&self, event: DiagEvent) {
        if self.tx.try_send(event).is_err() {
            self.lost.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Events refused by a full channel (or a writer thread that ended).
    #[must_use]
    pub fn lost(&self) -> u64 {
        self.lost.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Starts the one gateway writer thread over `writer`, with a channel of
/// `capacity` events. While idle it calls [`GatewayWriter::tick`] about
/// once a wall second, reading `wall`; when every sender is gone it writes
/// the channel's lost count as a final `lost` line (when not zero),
/// finishes the file and returns it.
///
/// # Panics
///
/// If `capacity` is zero, or the thread cannot be started.
pub fn spawn_writer(
    mut writer: GatewayWriter,
    capacity: usize,
    wall: impl Fn() -> Wall + Send + 'static,
) -> (DiagSender, std::thread::JoinHandle<DiagFile>) {
    use std::sync::mpsc::RecvTimeoutError;
    assert!(capacity > 0, "a diag channel holds at least one event");
    let (tx, rx) = std::sync::mpsc::sync_channel(capacity);
    let lost: std::sync::Arc<std::sync::atomic::AtomicU64> = std::sync::Arc::default();
    let lost_at_end = std::sync::Arc::clone(&lost);
    let handle = std::thread::Builder::new()
        .name("gateway-diag".into())
        .spawn(move || {
            loop {
                match rx.recv_timeout(std::time::Duration::from_secs(1)) {
                    Ok(DiagEvent::Line(line)) => writer.line(&line),
                    Ok(DiagEvent::Reject {
                        wall,
                        connection,
                        reason,
                        trace,
                        authenticated,
                    }) => writer.reject(wall, connection, reason, trace, authenticated),
                    Ok(DiagEvent::Refused(w)) => writer.refused(w),
                    Ok(DiagEvent::Closed { wall, connection }) => {
                        writer.connection_closed(wall, connection);
                    }
                    Err(RecvTimeoutError::Timeout) => writer.tick(wall()),
                    Err(RecvTimeoutError::Disconnected) => {
                        // Every sender is gone: the lost count is final.
                        let n = lost_at_end.load(std::sync::atomic::Ordering::Relaxed);
                        if n > 0 {
                            writer.channel_lost(wall(), n);
                        }
                        return writer.finish(wall());
                    }
                }
            }
        })
        .expect("the gateway diag thread starts");
    (DiagSender { tx, lost }, handle)
}

/// `config.json`: `serve`'s configuration at start (gateway.md 10). It has
/// no field for a credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagConfig {
    /// Ingress capacity `C`.
    pub ingress_capacity: usize,
    /// Ingress reserve `R`.
    pub ingress_reserve: usize,
    /// In-flight limit `F`.
    pub in_flight: usize,
    /// Hub queue capacity.
    pub hub_capacity: usize,
    /// Outbound queue capacity per connection.
    pub outbound_capacity: usize,
    /// Listener addresses, by protocol.
    pub listeners: Vec<(Protocol, String)>,
    /// Stop grace, wall milliseconds.
    pub stop_grace_ms: u64,
    /// `report_retention`.
    pub report_retention: u64,
    /// `max_connections`.
    pub max_connections: usize,
    /// `operator_feed`: the declared external feed the operator reads, if
    /// any (gateway.md 7.2).
    pub operator_feed: Option<FeedId>,
}

/// Writes `config.json` in `diag_dir`. Returns false if it could not be
/// written; the run goes on either way.
#[must_use]
pub fn write_config(diag_dir: &Path, config: &DiagConfig, execution_id: &str) -> bool {
    let listeners: Map<String, Value> = config
        .listeners
        .iter()
        .map(|(p, a)| (p.name().to_owned(), Value::String(a.clone())))
        .collect();
    let value = json!({
        "execution_id": execution_id,
        "ingress_capacity": config.ingress_capacity,
        "ingress_reserve": config.ingress_reserve,
        "in_flight": config.in_flight,
        "hub_capacity": config.hub_capacity,
        "outbound_capacity": config.outbound_capacity,
        "listeners": listeners,
        "stop_grace_ms": config.stop_grace_ms,
        "report_retention": config.report_retention,
        "max_connections": config.max_connections,
        "operator_feed": config.operator_feed.map(|f| f.0),
    });
    fs::create_dir_all(diag_dir)
        .and_then(|()| fs::write(diag_dir.join(CONFIG), value.to_string() + "\n"))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);
    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn lines(s: &Shared) -> Vec<Value> {
        String::from_utf8(s.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn edge_rejects_are_counts_with_one_sample_per_second() {
        let out = Shared::default();
        let mut diag = GatewayWriter::new(DiagFile::from_writer(out.clone(), "e"));
        for i in 0..2_500u64 {
            diag.reject(
                i * 1_000_000,
                7,
                EdgeReject::S1(S1::IngressFull),
                Some(100 + i),
                false,
            );
        }
        for i in 0..10u64 {
            diag.reject(i, 7, EdgeReject::Malformed, None, false);
        }
        let file = diag.finish(3 * SECOND);
        assert_eq!(file.lost(), 0);
        let full: Vec<Value> = lines(&out)
            .into_iter()
            .filter(|l| l["reason"] == "IngressFull")
            .collect();
        let counts: Vec<u64> = full.iter().map(|l| l["count"].as_u64().unwrap()).collect();
        assert_eq!(counts, [1, 1_000, 1_000, 499]);
        let samples: Vec<u64> = full
            .iter()
            .map(|l| l["sample_trace"].as_u64().unwrap())
            .collect();
        assert_eq!(samples, [100, 101, 1_101, 2_101]);
        let malformed: Vec<u64> = lines(&out)
            .into_iter()
            .filter(|l| l["reason"] == "Malformed")
            .map(|l| l["count"].as_u64().unwrap())
            .collect();
        assert_eq!(malformed, [1, 9]);
    }

    /// The review's probe (F1): 100 000 connections, each sending one
    /// malformed message and closing, within one wall second; then a
    /// refused logon with a 64 KiB SenderCompID. The lines, the bytes and
    /// the writer's memory stay bounded, and no client text passes through
    /// unbounded or as a free result.
    #[test]
    fn an_unauthenticated_flood_is_bounded() {
        let out = Shared::default();
        let mut diag = GatewayWriter::new(DiagFile::from_writer(out.clone(), "e"));
        for c in 0..100_000u64 {
            let wall = c * 9_000;
            diag.line(&GatewayLine::Connection {
                connection: c,
                protocol: Protocol::Fix,
                remote: ClientText::from("10.0.0.1:5000"),
                opened: wall,
                closed: None,
                authenticated: false,
            });
            diag.reject(wall, c, EdgeReject::Malformed, None, false);
            diag.connection_closed(wall, c);
        }
        assert_eq!(diag.reject_pairs(), 0);
        let huge = vec![b'A'; 64 * 1024];
        diag.line(&GatewayLine::Logon {
            wall: SECOND - 1,
            connection: 1,
            account: Some(3),
            id: LogonId::CompIds {
                sender: ClientText::new(&huge),
                target: ClientText::from("XYNTHEX\u{1}p4ss"),
            },
            result: LogonResult::Refused(S1::NotAuthorized),
        });
        let _ = diag.finish(SECOND);
        let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        let all = lines(&out);
        // One second: at most the cap, plus the execution line and one
        // suppressed line carrying the rest.
        assert!(
            all.len() <= 2 + usize::try_from(DEFAULT_LINES_PER_SECOND).unwrap(),
            "{}",
            all.len()
        );
        let suppressed: u64 = all
            .iter()
            .filter(|l| l["kind"] == "suppressed")
            .map(|l| l["count"].as_u64().unwrap())
            .sum();
        assert_eq!(suppressed + DEFAULT_LINES_PER_SECOND, 200_001);
        assert!(text.len() < 64 * 1024);
        assert!(all.iter().all(|l| l.to_string().len() < 512));
    }

    #[test]
    fn client_text_is_bounded_printable_and_marked() {
        assert_eq!(ClientText::from("CLIENT1").as_str(), "CLIENT1");
        assert_eq!(ClientText::new(b"A\x01B\xffC").as_str(), "A?B?C");
        let long = ClientText::new(&[b'x'; 100]);
        assert_eq!(long.as_str().len(), CLIENT_TEXT_MAX);
        assert!(long.as_str().ends_with("..."));
    }

    #[test]
    fn logon_lines_carry_comp_ids_and_no_secret() {
        let out = Shared::default();
        let mut diag = GatewayWriter::new(DiagFile::from_writer(out.clone(), "e"));
        diag.line(&GatewayLine::Logon {
            wall: 5,
            connection: 1,
            account: Some(3),
            id: LogonId::CompIds {
                sender: ClientText::from("CLIENT1"),
                target: ClientText::from("XYNTHEX"),
            },
            result: LogonResult::Accepted,
        });
        diag.line(&GatewayLine::Logon {
            wall: 6,
            connection: 2,
            account: Some(4),
            id: LogonId::Token,
            result: LogonResult::Refused(S1::NotAuthorized),
        });
        let _ = diag.finish(7);
        let l = lines(&out);
        assert_eq!(l[1]["sender_comp_id"], "CLIENT1");
        assert_eq!(l[1]["result"], "Accepted");
        assert_eq!(l[2]["by"], "token");
        assert_eq!(l[2]["result"], "NotAuthorized");
    }

    /// 1,000 unauthenticated malformed messages in one
    /// second do not suppress an authenticated session's line.
    #[test]
    fn an_authenticated_session_is_not_under_the_shared_cap() {
        let out = Shared::default();
        let mut diag = GatewayWriter::with_cap(DiagFile::from_writer(out.clone(), "e"), 10);
        for c in 0..1_000u64 {
            diag.reject(5, 100 + c, EdgeReject::Malformed, None, false);
        }
        diag.reject(6, 1, EdgeReject::S1(S1::IngressFull), Some(9), true);
        let _ = diag.finish(7);
        let all = lines(&out);
        let full: Vec<&Value> = all
            .iter()
            .filter(|l| l["reason"] == "IngressFull")
            .collect();
        assert_eq!(full.len(), 1);
        assert_eq!(full[0]["sample_trace"], 9);
        assert!(all.iter().any(|l| l["kind"] == "suppressed"));
    }

    /// An idle tick in a later second ends the previous
    /// one (its suppressed count) and flushes; a tick in the same second
    /// writes nothing.
    #[test]
    fn a_tick_ends_the_second_when_idle() {
        let out = Shared::default();
        let mut diag = GatewayWriter::with_cap(DiagFile::from_writer(out.clone(), "e"), 1);
        diag.refused(0);
        for c in 0..5u64 {
            diag.reject(1, c, EdgeReject::Malformed, None, false);
        }
        let before = lines(&out).len();
        diag.tick(2);
        assert_eq!(lines(&out).len(), before, "same second: nothing");
        diag.tick(SECOND + 2);
        let after = lines(&out);
        assert!(after.len() > before);
        assert_eq!(after.last().unwrap()["kind"], "suppressed");
        let _ = diag.finish(SECOND + 3);
    }

    /// The writer thread: a full channel never blocks the sender, every
    /// refused event is counted, and what was accepted is written; the
    /// thread finishes the file when the senders are gone.
    #[test]
    fn the_writer_thread_counts_what_a_full_channel_refuses() {
        struct Slow(Shared);
        impl Write for Slow {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                std::thread::sleep(std::time::Duration::from_millis(2));
                self.0.write(buf)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let out = Shared::default();
        let writer = GatewayWriter::new(DiagFile::from_writer(Slow(out.clone()), "e"));
        let (tx, handle) = spawn_writer(writer, 4, || 0);
        let n = 2_000u64;
        let start = std::time::Instant::now();
        for c in 0..n {
            tx.send(DiagEvent::Reject {
                wall: 0,
                connection: c,
                reason: EdgeReject::S1(S1::IngressFull),
                trace: None,
                authenticated: true,
            });
        }
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "never blocks"
        );
        let lost = tx.lost();
        assert!(lost > 0, "a slow writer overflows a channel of 4");
        drop(tx);
        let file = handle.join().unwrap();
        assert_eq!(file.lost(), 0);
        let all = lines(&out);
        let written = all.iter().filter(|l| l["kind"] == "edge_reject").count() as u64;
        assert_eq!(written + lost, n);
        // The file itself carries the lost count.
        let in_file: Vec<u64> = all
            .iter()
            .filter(|l| l["kind"] == "lost")
            .map(|l| l["count"].as_u64().unwrap())
            .collect();
        assert_eq!(in_file, [lost]);
        assert_eq!(written + in_file[0], n);
    }
}
