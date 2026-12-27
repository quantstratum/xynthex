//! The external SBE order entry test client of the X-M4 gate (item 9,
//! `docs/plan/x-m4.md` section 6; D3 (b)): IronFix's own FIXP initiator
//! over IronSBE, with the XM4-03 order entry templates of `xynthex-sbe`
//! (`docs/design/gateway.md` 13.6). A test tool, never part of a run.
//!
//! [`Client`] negotiates and establishes on a declared external account,
//! sends `NewOrder` and `CancelOrder`, keeps every server message it
//! receives, and terminates. [`gate_script`] is item 9's session: market
//! orders on the perpetual and on an option leaf (fills against the
//! in-process makers), a resting order and its cancel, one order above
//! the largest size (a taped admission rejection), then `Terminate`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ironfix_engine::fixp::{FixpApplication, FixpConnection, FixpInbound, FixpInitiator};
use ironfix_fixp::{Credentials, FixpConfig, FlowType, SessionId};
use ironsbe_core::decoder::SbeDecoder;
use ironsbe_core::header::MessageHeader;
use tokio::sync::mpsc;
use xynthex_sbe::codec;

/// `NewOrder` side codes (13.6.3).
pub const BUY: u8 = 0;
/// Sell.
pub const SELL: u8 = 1;

/// Cancel on disconnect off (13.6.1).
pub const COD_OFF: u8 = 2;

/// The longest the client waits for an answer: a failure-only bound, so a
/// lost answer fails the script instead of hanging it.
pub const ANSWER_BOUND: Duration = Duration::from_secs(300);

/// Who the client is (13.6.1).
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// The declared external account.
    pub account: u32,
    /// The cancel on disconnect it requests in `Credentials`: 0 the
    /// account's default, 1 on, 2 off. The gate client asks for off
    /// ([`COD_OFF`]) and cancels its resting order itself before the
    /// Terminate.
    pub cod: u8,
    /// The account's secret.
    pub secret: Vec<u8>,
    /// The FIXP session id (fresh for every Negotiate).
    pub session: [u8; 16],
}

/// One server message: its template id and its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Msg(pub Vec<u8>);

impl Msg {
    /// Its template id.
    #[must_use]
    pub fn template(&self) -> u16 {
        if self.0.len() < MessageHeader::ENCODED_LENGTH {
            return 0;
        }
        MessageHeader::wrap(&self.0, 0).template_id
    }

    /// The `ClOrdId` an order report or an edge reject names, if any.
    #[must_use]
    pub fn cl_ord_id(&self) -> Option<u64> {
        let b = &self.0;
        match self.template() {
            codec::OrderAcceptedDecoder::TEMPLATE_ID => codec::OrderAcceptedDecoder::decode(b)
                .ok()
                .map(|d| d.cl_ord_id()),
            codec::OrderRejectedDecoder::TEMPLATE_ID => codec::OrderRejectedDecoder::decode(b)
                .ok()
                .map(|d| d.cl_ord_id()),
            codec::FillDecoder::TEMPLATE_ID => {
                codec::FillDecoder::decode(b).ok().map(|d| d.cl_ord_id())
            }
            codec::OrderDoneDecoder::TEMPLATE_ID => codec::OrderDoneDecoder::decode(b)
                .ok()
                .map(|d| d.cl_ord_id()),
            codec::EdgeRejectDecoder::TEMPLATE_ID => codec::EdgeRejectDecoder::decode(b)
                .ok()
                .map(|d| d.cl_ord_id()),
            _ => None,
        }
    }

    /// A live fill's session, its `ExecID` as `seq.index` (its input and
    /// its output index, the key of the output tape) and its instrument.
    #[must_use]
    pub fn fill(&self) -> Option<(u32, String, u32)> {
        if self.template() != codec::FillDecoder::TEMPLATE_ID {
            return None;
        }
        let d = codec::FillDecoder::decode(&self.0).ok()?;
        (d.replayed() == 0).then(|| {
            (
                d.session(),
                format!("{}.{}", d.seq(), d.index()),
                d.instrument(),
            )
        })
    }

    /// `SessionInfo`'s session id and cancel on disconnect, if it is one.
    #[must_use]
    pub fn session_info(&self) -> Option<(u32, u8)> {
        if self.template() != codec::SessionInfoDecoder::TEMPLATE_ID {
            return None;
        }
        codec::SessionInfoDecoder::decode(&self.0)
            .ok()
            .map(|d| (d.session(), d.cod()))
    }

    /// Whether it ends the order `cl`: a terminal `OrderDone`, a filled
    /// `Fill` with nothing left, an `OrderRejected` or an `EdgeReject`.
    #[must_use]
    pub fn ends(&self, cl: u64) -> bool {
        if self.cl_ord_id() != Some(cl) {
            return false;
        }
        match self.template() {
            codec::OrderDoneDecoder::TEMPLATE_ID
            | codec::OrderRejectedDecoder::TEMPLATE_ID
            | codec::EdgeRejectDecoder::TEMPLATE_ID => true,
            codec::FillDecoder::TEMPLATE_ID => {
                codec::FillDecoder::decode(&self.0).is_ok_and(|d| d.leaves() == 0)
            }
            _ => false,
        }
    }
}

struct App(mpsc::UnboundedSender<Msg>);

#[async_trait]
impl FixpApplication for App {
    async fn on_message(&self, _: SessionId, m: FixpInbound) {
        let _ = self.0.send(Msg(m.payload.to_vec()));
    }
}

/// Why the client stopped.
#[derive(Debug)]
pub enum ClientError {
    /// Negotiate, Establish or the transport failed.
    Engine(String),
    /// No answer within the bound, or the session closed first.
    NoAnswer(&'static str),
    /// A message could not be encoded.
    Encode(&'static str),
    /// The market data did not list what the script needs within the
    /// bound: what was missing.
    NotListed(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Engine(e) => write!(f, "engine: {e}"),
            Self::NoAnswer(what) => write!(f, "no answer: {what}"),
            Self::Encode(what) => write!(f, "encode: {what}"),
            Self::NotListed(what) => write!(f, "not listed: {what}"),
        }
    }
}

impl std::error::Error for ClientError {}

/// An established session.
pub struct Client {
    connection: FixpConnection,
    rx: mpsc::UnboundedReceiver<Msg>,
    /// Every server message received, in order.
    pub received: Vec<Msg>,
    next_cl: u64,
}

fn credentials(cfg: &ClientConfig) -> Result<Credentials, ClientError> {
    let mut b = vec![0u8; 64 + cfg.secret.len()];
    let mut e = codec::CredentialsEncoder::wrap(&mut b, 0)
        .map_err(|_| ClientError::Encode("credentials"))?;
    e.set_account(cfg.account).set_cod(cfg.cod);
    e.try_set_secret(&cfg.secret)
        .map_err(|_| ClientError::Encode("secret"))?;
    let n = e.finish().map_err(|_| ClientError::Encode("credentials"))?;
    b.truncate(n);
    Credentials::try_new(b).map_err(|_| ClientError::Encode("credentials"))
}

impl Client {
    /// Negotiates and establishes over TCP to `addr`; the server's first
    /// message is `SessionInfo`.
    ///
    /// # Errors
    ///
    /// The connection, Negotiate or Establish failed (a wrong secret, an
    /// undeclared account, the session limit).
    pub async fn connect(
        cfg: &ClientConfig,
        addr: std::net::SocketAddr,
    ) -> Result<Self, ClientError> {
        let (tx, rx) = mpsc::unbounded_channel();
        let connection = FixpInitiator::new(
            App(tx),
            FixpConfig::default(),
            SessionId::from_bytes(cfg.session),
            FlowType::Idempotent,
        )
        .with_credentials(credentials(cfg)?)
        // Negotiate and Establish wait for the core's open, behind a paced
        // driver's lag: the same failure-only bound as an answer.
        .with_connect_timeout(ANSWER_BOUND)
        .connect(addr)
        .await
        .map_err(|e| ClientError::Engine(e.to_string()))?;
        let mut client = Self {
            connection,
            rx,
            received: Vec::new(),
            next_cl: 1,
        };
        client
            .until("SessionInfo", |m| {
                m.template() == codec::SessionInfoDecoder::TEMPLATE_ID
            })
            .await?;
        Ok(client)
    }

    /// Reads server messages until one satisfies `done`, keeping all of
    /// them; returns that one.
    ///
    /// # Errors
    ///
    /// [`ClientError::NoAnswer`] when the session closed or the bound
    /// passed first.
    pub async fn until(
        &mut self,
        what: &'static str,
        done: impl Fn(&Msg) -> bool,
    ) -> Result<Msg, ClientError> {
        if let Some(m) = self.received.iter().find(|m| done(m)) {
            return Ok(m.clone());
        }
        loop {
            let m = tokio::time::timeout(ANSWER_BOUND, self.rx.recv())
                .await
                .ok()
                .flatten()
                .ok_or(ClientError::NoAnswer(what))?;
            self.received.push(m.clone());
            if done(&m) {
                return Ok(m);
            }
        }
    }

    /// Sends a `NewOrder` (a market order when `price` is `None`, IOC; a
    /// GTC limit otherwise); returns its `ClOrdId`.
    ///
    /// # Errors
    ///
    /// The session is closed.
    pub async fn new_order(
        &mut self,
        instrument: u32,
        side: u8,
        qty: u64,
        price: Option<u64>,
    ) -> Result<u64, ClientError> {
        let cl = self.next_cl;
        self.next_cl += 1;
        let mut b = vec![0u8; 128];
        let mut e =
            codec::NewOrderEncoder::wrap(&mut b, 0).map_err(|_| ClientError::Encode("NewOrder"))?;
        e.set_cl_ord_id(cl)
            .set_instrument(instrument)
            .set_side(side)
            .set_qty(qty)
            .set_ord_type(u8::from(price.is_none()))
            .set_tif(u8::from(price.is_none()));
        e.set_price().set_lo(price.unwrap_or(0)).set_hi(0);
        let n = e.finish();
        b.truncate(n);
        self.send(b).await?;
        Ok(cl)
    }

    /// Sends a `CancelOrder` by `OrderId`; returns its `ClOrdId`.
    ///
    /// # Errors
    ///
    /// The session is closed.
    pub async fn cancel(&mut self, order_id: u64) -> Result<u64, ClientError> {
        let cl = self.next_cl;
        self.next_cl += 1;
        let mut b = vec![0u8; 64];
        let mut e = codec::CancelOrderEncoder::wrap(&mut b, 0)
            .map_err(|_| ClientError::Encode("CancelOrder"))?;
        e.set_by(0).set_order_id(order_id).set_cl_ord_id(cl);
        let n = e.finish();
        b.truncate(n);
        self.send(b).await?;
        Ok(cl)
    }

    /// Sends one encoded message; returns its FIXP sequence number, the
    /// `reqRef` of its answers.
    ///
    /// # Errors
    ///
    /// The session is closed.
    pub async fn send(&self, payload: Vec<u8>) -> Result<Option<u64>, ClientError> {
        self.connection
            .send(payload)
            .await
            .map(|seq| seq.map(|s| s.value()))
            .map_err(|e| ClientError::Engine(e.to_string()))
    }

    /// Terminates the session and waits for the transport to close;
    /// returns every message received.
    pub async fn terminate(self) -> Vec<Msg> {
        let _ = self.connection.terminate("done").await;
        self.connection.wait_closed().await;
        self.received
    }
}

/// The instruments of the gate script and how to trade them.
#[derive(Debug, Clone, Copy)]
pub struct Instruments {
    /// The perpetual.
    pub perp: u32,
    /// An option leaf.
    pub option: u32,
    /// The perpetual's largest order (`maxQty`): one lot more is a taped
    /// admission rejection.
    pub perp_max_qty: u64,
    /// A price in ticks far from the market, for the resting order.
    pub resting_ticks: u64,
}

/// The market data `Subscribe` scope of the definitions (13.5).
const SCOPE_DEFINITIONS: u8 = 3;
/// `InstrumentDefinition` kinds and the active status (13.6.2).
const KIND_PERPETUAL: u8 = 2;
const KIND_OPTION: u8 = 3;
const STATUS_ACTIVE: u8 = 0;

/// One `InstrumentDefinition`, as far as the script needs it.
struct Def {
    kind: u8,
    status: u8,
    expiry: u64,
    max_qty: u64,
    /// The tick as `(lo, scale)`: `lo * 10^-scale`.
    tick: (u64, u8),
}

/// Whether `defs` hold an active instrument of `kind`.
fn has_active(defs: &std::collections::BTreeMap<u32, Def>, kind: u8) -> bool {
    defs.values()
        .any(|d| d.kind == kind && d.status == STATUS_ACTIVE)
}

/// The script's instruments from the run's SBE market data (13.5), as an
/// external client learns them: an `MdLogon` with the account's token, a
/// `Subscribe` to the definitions, every `InstrumentDefinition` and
/// `InstrumentStatus` up to `DefinitionsEnd` and then, live, up to each
/// `ReleaseEnd`. At those boundaries only (never inside a release, so the
/// choice does not depend on how a release's frames arrive) it stops once
/// the listing holds an active perpetual and an active option: the
/// perpetual (the active one with the lowest id), the active option leaf
/// that expires last, the perpetual's `maxQty`, and a resting price of 1
/// quote unit in the perpetual's ticks. One bound for the whole read
/// ([`ANSWER_BOUND`]; heartbeats do not extend it).
///
/// # Errors
///
/// The connection or the logon failed, or the bound passed first:
/// [`ClientError::NotListed`] names what was still missing.
pub async fn instruments_from_market_data(
    addr: std::net::SocketAddr,
    token: &[u8],
) -> Result<Instruments, ClientError> {
    instruments_within(addr, token, ANSWER_BOUND).await
}

/// [`instruments_from_market_data`] with the bound `bound` on the whole
/// read, from the call.
///
/// # Errors
///
/// As [`instruments_from_market_data`].
pub async fn instruments_within(
    addr: std::net::SocketAddr,
    token: &[u8],
    bound: Duration,
) -> Result<Instruments, ClientError> {
    use ironsbe_transport::tcp::{SbeFrameCodec, TcpConnection};
    let deadline = tokio::time::Instant::now() + bound;
    let stream = tokio::time::timeout_at(deadline, tokio::net::TcpStream::connect(addr))
        .await
        .map_err(|_| ClientError::NoAnswer("the market data connection"))?
        .map_err(|e| ClientError::Engine(e.to_string()))?;
    let peer = stream
        .peer_addr()
        .map_err(|e| ClientError::Engine(e.to_string()))?;
    let mut c = TcpConnection::from_framed(
        tokio_util::codec::Framed::new(stream, SbeFrameCodec::new(1 << 20)),
        peer,
    );
    let mut b = vec![0u8; 64 + token.len()];
    let mut e =
        codec::MdLogonEncoder::wrap(&mut b, 0).map_err(|_| ClientError::Encode("MdLogon"))?;
    e.set_token(token);
    let n = e.finish().map_err(|_| ClientError::Encode("MdLogon"))?;
    b.truncate(n);
    c.send(&b)
        .await
        .map_err(|e| ClientError::Engine(e.to_string()))?;
    let mut b = vec![0u8; 64];
    let mut e =
        codec::SubscribeEncoder::wrap(&mut b, 0).map_err(|_| ClientError::Encode("Subscribe"))?;
    e.set_request_id(1).set_scope(SCOPE_DEFINITIONS);
    let _ = e
        .instruments_count(0)
        .map_err(|_| ClientError::Encode("Subscribe"))?;
    let n = e.finish().map_err(|_| ClientError::Encode("Subscribe"))?;
    b.truncate(n);
    c.send(&b)
        .await
        .map_err(|e| ClientError::Engine(e.to_string()))?;
    read_definitions(&mut Tcp(c), deadline).await
}

/// Where [`read_definitions`] takes its frames from: the market data
/// connection, or (in tests) an in-memory channel.
pub trait FrameSource {
    /// The next whole frame; `Ok(None)` when the peer closed.
    fn next_frame(
        &mut self,
    ) -> impl std::future::Future<Output = Result<Option<Vec<u8>>, String>> + Send;
}

struct Tcp(ironsbe_transport::tcp::TcpConnection);

impl FrameSource for Tcp {
    async fn next_frame(&mut self) -> Result<Option<Vec<u8>>, String> {
        self.0
            .recv()
            .await
            .map(|f| f.map(|f| f.to_vec()))
            .map_err(|e| e.to_string())
    }
}

impl FrameSource for tokio::sync::mpsc::Receiver<Vec<u8>> {
    async fn next_frame(&mut self) -> Result<Option<Vec<u8>>, String> {
        Ok(self.recv().await)
    }
}

/// The definitions read after `Subscribe`, from `frames`, until `deadline`
/// for the whole read: the choice is made at `DefinitionsEnd` and at each
/// `ReleaseEnd` after it (see [`instruments_from_market_data`]).
///
/// # Errors
///
/// As [`instruments_from_market_data`].
pub async fn read_definitions(
    frames: &mut impl FrameSource,
    deadline: tokio::time::Instant,
) -> Result<Instruments, ClientError> {
    let mut defs: std::collections::BTreeMap<u32, Def> = std::collections::BTreeMap::new();
    let mut ended = false;
    loop {
        let Ok(frame) = tokio::time::timeout_at(deadline, frames.next_frame()).await else {
            return Err(ClientError::NotListed(missing(ended, &defs)));
        };
        let frame = frame.map_err(ClientError::Engine)?.ok_or_else(|| {
            ClientError::NotListed(format!("closed with {}", missing(ended, &defs)))
        })?;
        let m = Msg(frame);
        let boundary = match m.template() {
            codec::MdLogonRejectDecoder::TEMPLATE_ID => {
                return Err(ClientError::Engine("MdLogonReject".into()));
            }
            codec::InstrumentDefinitionDecoder::TEMPLATE_ID => {
                let d = codec::InstrumentDefinitionDecoder::decode(&m.0)
                    .map_err(|_| ClientError::Encode("InstrumentDefinition"))?;
                let tick = d.tick();
                defs.insert(
                    d.instrument(),
                    Def {
                        kind: d.kind(),
                        status: d.status(),
                        expiry: d.expiry(),
                        max_qty: d.max_qty(),
                        tick: (tick.lo(), tick.scale()),
                    },
                );
                false
            }
            codec::InstrumentStatusDecoder::TEMPLATE_ID => {
                let d = codec::InstrumentStatusDecoder::decode(&m.0)
                    .map_err(|_| ClientError::Encode("InstrumentStatus"))?;
                if let Some(def) = defs.get_mut(&d.instrument()) {
                    def.status = d.status();
                }
                false
            }
            codec::DefinitionsEndDecoder::TEMPLATE_ID => {
                ended = true;
                true
            }
            // A release's last frame: the listing is whole again.
            codec::ReleaseEndDecoder::TEMPLATE_ID => ended,
            _ => false,
        };
        // The snapshot up to `DefinitionsEnd` is the released view at the
        // subscription, which may hold no active instrument yet (a run that
        // has not released its first listing); later releases come live.
        if boundary && let Some(chosen) = choose(&defs)? {
            return Ok(chosen);
        }
    }
}

/// The script's instruments from a whole listing, if it has an active
/// perpetual and an active option.
fn choose(defs: &std::collections::BTreeMap<u32, Def>) -> Result<Option<Instruments>, ClientError> {
    let active = |kind: u8| {
        defs.iter()
            .filter(move |(_, d)| d.kind == kind && d.status == STATUS_ACTIVE)
    };
    let (Some((perp, p)), Some((option, _))) = (
        active(KIND_PERPETUAL).next(),
        active(KIND_OPTION).max_by_key(|(id, d)| (d.expiry, std::cmp::Reverse(**id))),
    ) else {
        return Ok(None);
    };
    let (lo, scale) = p.tick;
    let resting_ticks = 10u64
        .checked_pow(u32::from(scale))
        .and_then(|one| one.checked_div(lo))
        .filter(|t| *t > 0)
        .ok_or(ClientError::Encode("the perpetual's tick"))?;
    Ok(Some(Instruments {
        perp: *perp,
        option: *option,
        perp_max_qty: p.max_qty,
        resting_ticks,
    }))
}

/// What the listing still lacked when the read ended.
fn missing(ended: bool, defs: &std::collections::BTreeMap<u32, Def>) -> String {
    if !ended {
        return "no DefinitionsEnd".to_owned();
    }
    match (
        has_active(defs, KIND_PERPETUAL),
        has_active(defs, KIND_OPTION),
    ) {
        (false, false) => "no active perpetual and no active option".to_owned(),
        (false, true) => "no active perpetual".to_owned(),
        (true, false) => "no active option".to_owned(),
        (true, true) => "no release boundary after the listing".to_owned(),
    }
}

/// When each paced step may be sent (a lockstepped scripted run releases
/// them at fixed simulated instants; a live run does not wait).
#[async_trait]
pub trait Pace: Send + Sync {
    /// Waits until step `step` may be sent.
    async fn before(&self, step: usize);
}

/// No pacing.
pub struct NoPace;

#[async_trait]
impl Pace for NoPace {
    async fn before(&self, _step: usize) {}
}

/// The paced steps of [`gate_script`] for `rounds`: three market orders a
/// round, the resting order, its cancel, the rejected order, and the
/// `Terminate` (whose close is a command too).
#[must_use]
pub const fn gate_steps(rounds: usize) -> usize {
    rounds * 3 + 4
}

/// Item 9's session on an established client; returns every message.
///
/// # Errors
///
/// An answer did not come within the bound.
pub async fn gate_script(
    mut c: Client,
    i: Instruments,
    rounds: usize,
    pace: &dyn Pace,
) -> Result<Vec<Msg>, ClientError> {
    let mut step = 0usize;
    for _ in 0..rounds {
        for (instrument, side) in [(i.perp, BUY), (i.option, BUY), (i.perp, SELL)] {
            pace.before(step).await;
            step += 1;
            let cl = c.new_order(instrument, side, 1, None).await?;
            c.until("an order's end", |m| m.ends(cl)).await?;
        }
    }
    // A resting order far from the market, then its cancel by OrderId.
    pace.before(step).await;
    step += 1;
    let rest = c.new_order(i.perp, BUY, 1, Some(i.resting_ticks)).await?;
    let acked = c
        .until("the resting order", |m| {
            m.cl_ord_id() == Some(rest)
                && (m.template() == codec::OrderAcceptedDecoder::TEMPLATE_ID || m.ends(rest))
        })
        .await?;
    let order_id = match acked.template() {
        codec::OrderAcceptedDecoder::TEMPLATE_ID => codec::OrderAcceptedDecoder::decode(&acked.0)
            .map(|d| d.order_id())
            .ok(),
        _ => None,
    };
    if let Some(order_id) = order_id {
        pace.before(step).await;
        let _ = c.cancel(order_id).await?;
        c.until("the cancel", |m| m.ends(rest)).await?;
    }
    step += 1;
    // An admission rejection: above the largest order.
    pace.before(step).await;
    step += 1;
    let big = c.new_order(i.perp, BUY, i.perp_max_qty + 1, None).await?;
    c.until("the rejection", |m| m.ends(big)).await?;
    // The Terminate ends the session: its close is the last command.
    pace.before(step).await;
    Ok(c.terminate().await)
}

/// The live fills among `received`: session, `ExecID` (`seq.index`) and
/// instrument.
#[must_use]
pub fn fills(received: &[Msg]) -> Vec<(u32, String, u32)> {
    received.iter().filter_map(Msg::fill).collect()
}

/// Whether `received` holds a taped admission rejection (`OrderRejected`).
#[must_use]
pub fn admission_rejected(received: &[Msg]) -> bool {
    received
        .iter()
        .any(|m| m.template() == codec::OrderRejectedDecoder::TEMPLATE_ID)
}

/// Shared for the binary: an `Arc` of a pace.
pub type SharedPace = Arc<dyn Pace>;
