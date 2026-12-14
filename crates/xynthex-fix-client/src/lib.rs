//! The external FIX test client of the X-M4 gate (`docs/plan/x-m4.md`
//! section 6 item 2, D12 (a)): the IronFix `Initiator` running a scripted
//! session against the Xynthex FIX edge (`docs/design/gateway.md` 12).
//!
//! The same script runs over TCP (the `xynthex-fix-client` binary of
//! `xynthex-scenarios`, in its own process) and over any stream (the socketless scripted run). Each
//! step waits for the edge's answer to the previous one, so the order of
//! the session's inputs is fixed by the script, never by wall time.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use ironfix_core::MsgType;
use ironfix_core::message::RawMessage;
use ironfix_core::types::CompId;
use ironfix_engine::{
    Application, Connection, Initiator, OutboundMessage, RejectReason, SessionId,
};
use ironfix_session::config::SessionConfig;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

/// One application message received: its fields in wire order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Msg(pub Vec<(u32, String)>);

impl Msg {
    /// The first value of `tag`.
    #[must_use]
    pub fn get(&self, tag: u32) -> Option<&str> {
        self.0
            .iter()
            .find(|(t, _)| *t == tag)
            .map(|(_, v)| v.as_str())
    }

    /// `MsgType (35)`.
    #[must_use]
    pub fn msg_type(&self) -> &str {
        self.get(35).unwrap_or_default()
    }

    /// The message as one JSON object (tag to value; repeated tags keep
    /// every value in an array), for the binary's report.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        for (t, v) in &self.0 {
            let key = t.to_string();
            match map.get_mut(&key) {
                None => {
                    map.insert(key, serde_json::Value::String(v.clone()));
                }
                Some(serde_json::Value::Array(a)) => a.push(serde_json::Value::String(v.clone())),
                Some(old) => {
                    let first = old.take();
                    *old =
                        serde_json::Value::Array(vec![first, serde_json::Value::String(v.clone())]);
                }
            }
        }
        serde_json::Value::Object(map)
    }
}

/// Who the client is (gateway.md 12.3).
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `SenderCompID`, declared for the account.
    pub comp_id: String,
    /// `TargetCompID`: `XYNTHEX`.
    pub target: String,
    /// The account (`Username (553)`).
    pub account: u32,
    /// Its secret (`Password (554)`).
    pub password: String,
}

struct App {
    tx: mpsc::UnboundedSender<Msg>,
    account: String,
    password: String,
}

fn fields(m: &RawMessage<'_>) -> Msg {
    let mut out = vec![(35, m.msg_type().as_str().to_owned())];
    out.extend(
        m.fields()
            .filter(|f| f.tag != 35)
            .map(|f| (f.tag, String::from_utf8_lossy(f.value).into_owned())),
    );
    Msg(out)
}

#[async_trait]
impl Application for App {
    async fn on_create(&self, _: &SessionId) {}
    async fn on_logon(&self, _: &SessionId) {}
    async fn on_logout(&self, _: &SessionId) {}
    async fn to_admin(&self, message: &mut OutboundMessage, _: &SessionId) {
        if message.msg_type().as_str() == "A" {
            message.push_str(553, &self.account);
            message.push_str(554, &self.password);
        }
    }
    async fn from_admin(&self, _: &RawMessage<'_>, _: &SessionId) -> Result<(), RejectReason> {
        Ok(())
    }
    async fn to_app(&self, _: &mut OutboundMessage, _: &SessionId) {}
    async fn from_app(&self, message: &RawMessage<'_>, _: &SessionId) -> Result<(), RejectReason> {
        let _ = self.tx.send(fields(message));
        Ok(())
    }
}

/// A logged-on client session.
pub struct Client {
    connection: Connection,
    rx: mpsc::UnboundedReceiver<Msg>,
    /// Every application message received, in order.
    pub received: Vec<Msg>,
}

/// Why the client stopped.
#[derive(Debug)]
pub enum ClientError {
    /// The logon or the session failed.
    Engine(String),
    /// The session closed before the answer the script waited for.
    Closed(&'static str),
    /// The edge answered something the script did not expect.
    Unexpected(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Engine(e) => write!(f, "engine: {e}"),
            Self::Closed(at) => write!(f, "closed while waiting for {at}"),
            Self::Unexpected(m) => write!(f, "unexpected: {m}"),
        }
    }
}

impl std::error::Error for ClientError {}

fn initiator(
    cfg: &ClientConfig,
    tx: mpsc::UnboundedSender<Msg>,
) -> Result<Initiator<App>, ClientError> {
    let ours = CompId::new(&cfg.comp_id).map_err(|e| ClientError::Engine(e.to_string()))?;
    let theirs = CompId::new(&cfg.target).map_err(|e| ClientError::Engine(e.to_string()))?;
    let mut session = SessionConfig::new(ours, theirs, "FIX.4.4");
    // 12.3: a reset Logon numbered 1.
    session.reset_on_logon = true;
    let app = App {
        tx,
        account: cfg.account.to_string(),
        password: cfg.password.clone(),
    };
    Ok(Initiator::new(session, Arc::new(app)))
}

impl Client {
    /// Logs on over `stream`.
    ///
    /// # Errors
    ///
    /// The Logon failed.
    pub async fn establish<S>(cfg: &ClientConfig, stream: S) -> Result<Self, ClientError>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, rx) = mpsc::unbounded_channel();
        let connection = initiator(cfg, tx)?
            .establish(stream)
            .await
            .map_err(|e| ClientError::Engine(e.to_string()))?;
        Ok(Self {
            connection,
            rx,
            received: Vec::new(),
        })
    }

    /// Logs on over TCP to `addr`.
    ///
    /// # Errors
    ///
    /// The connection or the Logon failed.
    pub async fn connect(
        cfg: &ClientConfig,
        addr: std::net::SocketAddr,
    ) -> Result<Self, ClientError> {
        let (tx, rx) = mpsc::unbounded_channel();
        let connection = initiator(cfg, tx)?
            .connect(addr)
            .await
            .map_err(|e| ClientError::Engine(e.to_string()))?;
        Ok(Self {
            connection,
            rx,
            received: Vec::new(),
        })
    }

    /// Sends one application message.
    ///
    /// # Errors
    ///
    /// The session is closed.
    pub async fn send(&self, msg_type: &str, body: &[(u32, String)]) -> Result<(), ClientError> {
        let ty: MsgType = msg_type
            .parse()
            .map_err(|_| ClientError::Unexpected(format!("message type {msg_type}")))?;
        let mut m = self.connection.acquire(ty);
        for (t, v) in body {
            m.push_str(*t, v);
        }
        self.connection
            .send(m)
            .await
            .map_err(|e| ClientError::Engine(e.to_string()))
    }

    /// Reads application messages until one satisfies `done`, recording
    /// all of them; returns that one.
    ///
    /// # Errors
    ///
    /// The session closed first.
    pub async fn until(
        &mut self,
        what: &'static str,
        done: impl Fn(&Msg) -> bool,
    ) -> Result<Msg, ClientError> {
        loop {
            let m = self.rx.recv().await.ok_or(ClientError::Closed(what))?;
            self.received.push(m.clone());
            if done(&m) {
                return Ok(m);
            }
        }
    }

    /// Logs out and waits for the session to end.
    pub async fn logout(self) -> Vec<Msg> {
        let _ = self.connection.logout().await;
        self.connection.wait_closed().await;
        let mut received = self.received;
        let mut rx = self.rx;
        while let Ok(m) = rx.try_recv() {
            received.push(m);
        }
        received
    }
}

/// One instrument of the snapshot `y`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instrument {
    /// `SecurityID (48)`.
    pub id: String,
    /// `SecurityType (167)`.
    pub security_type: String,
    /// `SecuritySubType (762)`.
    pub sub_type: String,
    /// `MaxTradeVol (20016)`.
    pub max_qty: u64,
    /// `SecurityTradingStatus (326)`.
    pub status: String,
}

/// The instruments of a `y`, in order.
#[must_use]
pub fn instruments(y: &Msg) -> Vec<Instrument> {
    let mut out: Vec<BTreeMap<u32, String>> = Vec::new();
    for (t, v) in &y.0 {
        if *t == 55 {
            out.push(BTreeMap::new());
        }
        if let Some(e) = out.last_mut() {
            e.entry(*t).or_insert_with(|| v.clone());
        }
    }
    out.into_iter()
        .map(|e| Instrument {
            id: e.get(&48).cloned().unwrap_or_default(),
            security_type: e.get(&167).cloned().unwrap_or_default(),
            sub_type: e.get(&762).cloned().unwrap_or_default(),
            max_qty: e.get(&20016).and_then(|v| v.parse().ok()).unwrap_or(0),
            status: e.get(&326).cloned().unwrap_or_default(),
        })
        .collect()
}

/// The answer that ends an order request with `ClOrdID` `cl`: for an IOC,
/// its terminal report (filled, cancelled or rejected); for a resting
/// order its acknowledgement; for a replace its `Replaced`; a `9` or a
/// `j` in every case.
fn ends(cl: &str, resting: bool, m: &Msg) -> bool {
    let mine = m.get(11) == Some(cl);
    match m.msg_type() {
        "8" => {
            mine && (matches!(m.get(39), Some("2" | "4" | "8"))
                || m.get(150) == Some("5")
                || (resting && m.get(150) == Some("0")))
        }
        "9" => mine,
        "j" => true,
        _ => false,
    }
}

/// When the script may send its next order: before each message that the
/// edge turns into a core command, the script awaits `before(step)`, with
/// `step` counting those messages from 0. A scripted run releases the step
/// at a fixed simulated time, so every command is admitted at a known
/// instant (section 6 item 3); the TCP client does not wait.
#[async_trait]
pub trait Pace: Send + Sync {
    /// Waits until step `step` may be sent.
    async fn before(&self, step: usize);
}

/// No pacing: each step is sent as soon as the previous one is answered.
pub struct NoPace;

#[async_trait]
impl Pace for NoPace {
    async fn before(&self, _step: usize) {}
}

/// The number of paced steps of the gate script for `rounds`: three market
/// orders a round, then the resting order, its replace, its cancel, the
/// rejected order, and the Logout (whose close is a command too).
#[must_use]
pub const fn gate_steps(rounds: usize) -> usize {
    rounds * 3 + 5
}

/// The gate script (section 6 item 2): the instrument list, then rounds of
/// market orders on the perpetual and on an option leaf (fills against the
/// in-process makers), a resting order replaced and cancelled, and one
/// order the core rejects at admission (above the instrument's largest
/// order). Returns every application message received.
///
/// # Errors
///
/// The session failed or answered out of script.
pub async fn gate_script(
    mut c: Client,
    rounds: usize,
    pace: &dyn Pace,
) -> Result<Vec<Msg>, ClientError> {
    let mut step = 0usize;
    // The list with its updates (12.5): the released view may still be
    // empty when the session opens, so the script waits until it has seen
    // an active perpetual and an active option.
    c.send(
        "x",
        &[(320, "all".into()), (559, "4".into()), (263, "1".into())],
    )
    .await?;
    let mut list: Vec<Instrument> = Vec::new();
    let (perp, option) = loop {
        let y = c.until("y", |m| m.msg_type() == "y").await?;
        for i in instruments(&y) {
            list.retain(|old| old.id != i.id);
            list.push(i);
        }
        // The smallest `SecurityID` among the active ones, not the list's
        // order.
        let active = |i: &&Instrument| i.status == "17";
        let by_id = |i: &&Instrument| (i.id.parse::<u64>().unwrap_or(u64::MAX), i.id.clone());
        let perp = list
            .iter()
            .filter(active)
            .filter(|i| i.sub_type == "PERP")
            .min_by_key(by_id)
            .cloned();
        let option = list
            .iter()
            .filter(active)
            .filter(|i| i.security_type == "OPT")
            .min_by_key(by_id)
            .cloned();
        if let (Some(p), Some(o)) = (perp, option) {
            break (p, o);
        }
    };
    let mut n = 0u64;
    let mut next = || {
        n += 1;
        n.to_string()
    };
    let order = |cl: &str, id: &str, side: &str, qty: u64, price: Option<&str>| {
        let mut f = vec![
            (11, cl.to_owned()),
            (48, id.to_owned()),
            (22, "8".to_owned()),
            (54, side.to_owned()),
            (38, qty.to_string()),
        ];
        match price {
            None => {
                f.push((40, "1".into()));
                f.push((59, "3".into()));
            }
            Some(p) => {
                f.push((40, "2".into()));
                f.push((44, p.into()));
            }
        }
        f.push((60, "20270104-09:00:00".into()));
        f
    };
    for _ in 0..rounds {
        for (id, side) in [(&perp.id, "1"), (&option.id, "1"), (&perp.id, "2")] {
            let cl = next();
            pace.before(step).await;
            step += 1;
            c.send("D", &order(&cl, id, side, 1, None)).await?;
            c.until("an order's end", |m| ends(&cl, false, m)).await?;
        }
    }
    // A resting order far from the market, replaced, then cancelled.
    let rest = next();
    pace.before(step).await;
    step += 1;
    c.send("D", &order(&rest, &perp.id, "1", 1, Some("1")))
        .await?;
    c.until("the resting order", |m| ends(&rest, true, m))
        .await?;
    let replace = next();
    let mut g = order(&replace, &perp.id, "1", 2, Some("1"));
    g.push((41, rest.clone()));
    pace.before(step).await;
    step += 1;
    c.send("G", &g).await?;
    c.until("the replace", |m| ends(&replace, true, m)).await?;
    let cancel = next();
    pace.before(step).await;
    step += 1;
    c.send(
        "F",
        &[
            // FIX 4.4 chaining (S5): the order is named by the replace's
            // `ClOrdID`.
            (11, cancel.clone()),
            (41, replace.clone()),
            (48, perp.id.clone()),
            (22, "8".into()),
            (54, "1".into()),
            (60, "20270104-09:00:00".into()),
        ],
    )
    .await?;
    c.until("the cancel", |m| ends(&cancel, false, m)).await?;
    // An admission rejection: above the largest order.
    let big = next();
    pace.before(step).await;
    step += 1;
    c.send("D", &order(&big, &perp.id, "1", perp.max_qty + 1, None))
        .await?;
    c.until("the rejection", |m| ends(&big, false, m)).await?;
    // The Logout ends the session: its close is the last command.
    pace.before(step).await;
    Ok(c.logout().await)
}

/// The fills among `received`: `(ExecID, LastQty)` of each `8` with
/// `ExecType F`.
#[must_use]
pub fn fills(received: &[Msg]) -> Vec<(String, String)> {
    received
        .iter()
        .filter(|m| m.msg_type() == "8" && m.get(150) == Some("F"))
        .map(|m| {
            (
                m.get(17).unwrap_or_default().to_owned(),
                m.get(32).unwrap_or_default().to_owned(),
            )
        })
        .collect()
}
