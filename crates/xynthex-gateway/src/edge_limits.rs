//! Edge rate limits (issue #27, ADR "edge rate limits"): per key and per
//! client address token buckets on order entry, shared by every protocol
//! (WS, FIX, SBE and the REST order routes), and on REST requests.
//!
//! - **Order entry** counts every order entry message an authenticated
//!   session sends (new, cancel, replace, trigger place and cancel), valid or
//!   not, before it is decoded further: a cancel takes the shared ingress
//!   like any command. The key is the session's account, so one account's
//!   sessions on several protocols share one bucket.
//! - **REST** counts every request; the key is the bearer's account. The
//!   operator is never limited; a request without a valid token is counted
//!   per address only (it is refused `NotAuthorized` anyway).
//! - **The client address** is the peer, or with trusted proxies the
//!   rightmost `X-Forwarded-For` hop that is not a proxy (see
//!   [`RateLimiter::client_ip`]). An address that cannot be known (a peer
//!   on a private network that is not a configured proxy: a container
//!   network, a TCP proxy) is not limited per address; its key still is.
//! - **Disabled** ([`RateLimiter::default`]) costs one branch per message:
//!   no lock, no map.
//!
//! The algorithm is GCRA (a token bucket kept as one theoretical arrival
//! time per key), in integer nanoseconds of a monotonic clock. Edge state
//! only: nothing here reaches ingress, a record or a hash, so a refusal is
//! an edge reject (untaped), never the core's `RateLimited` admission
//! reject.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use xynthex_types::AccountId;

/// One token bucket: one request per interval sustained (`rate` per
/// second, [`Bucket::new`]) and `burst` at once. Both are at least 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bucket {
    interval_ns: u64,
    burst: u32,
}

impl Bucket {
    /// A bucket of `rate` per second and `burst` at once; `None` when
    /// either is 0 (no limit).
    #[must_use]
    pub const fn new(rate: u32, burst: u32) -> Option<Self> {
        if rate == 0 || burst == 0 {
            None
        } else {
            let i = 1_000_000_000 / rate as u64;
            Some(Self {
                interval_ns: if i == 0 { 1 } else { i },
                burst,
            })
        }
    }

    /// A bucket of one request per `interval` and `burst` at once, for
    /// rates under one per second (tests use it so no token comes back
    /// while they run); `None` when either is 0.
    #[must_use]
    pub fn every(interval: Duration, burst: u32) -> Option<Self> {
        let interval_ns = u64::try_from(interval.as_nanos()).unwrap_or(u64::MAX);
        (interval_ns > 0 && burst > 0).then_some(Self { interval_ns, burst })
    }

    /// Requests per second, sustained (rounded down: 0 for a bucket of
    /// less than one per second).
    #[must_use]
    pub fn rate(self) -> u32 {
        u32::try_from(1_000_000_000 / self.interval_ns).unwrap_or(u32::MAX)
    }

    /// Requests at once, from a full bucket.
    #[must_use]
    pub const fn burst(self) -> u32 {
        self.burst
    }

    /// Nanoseconds between two requests at the sustained rate.
    const fn interval_ns(self) -> u64 {
        self.interval_ns
    }

    /// How far ahead of now the theoretical arrival time may be.
    const fn tolerance_ns(self) -> u64 {
        self.interval_ns().saturating_mul(self.burst as u64 - 1)
    }

    /// GCRA: the new arrival time if a request at `now` is admitted, else
    /// how long until it would be.
    fn check(self, tat: u64, now: u64) -> Result<u64, u64> {
        let start = tat.max(now);
        let ahead = start - now;
        let tolerance = self.tolerance_ns();
        if ahead > tolerance {
            Err(ahead - tolerance)
        } else {
            Ok(start.saturating_add(self.interval_ns()))
        }
    }
}

/// The limits of one class of requests; `None` is no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClassLimits {
    /// Per key: the account of the session or of the bearer token.
    pub per_key: Option<Bucket>,
    /// Per client address (an IPv6 client by its /64).
    pub per_ip: Option<Bucket>,
}

impl ClassLimits {
    const fn is_off(&self) -> bool {
        self.per_key.is_none() && self.per_ip.is_none()
    }
}

/// The gateway's rate limits. [`Default`] limits nothing; the deployment
/// turns on [`RateLimits::defaults`] (`Docker/serve-entrypoint.sh`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RateLimits {
    /// Order entry messages, over every protocol.
    pub order_entry: ClassLimits,
    /// REST requests (the WS upgrade included).
    pub rest: ClassLimits,
    /// Proxies whose `X-Forwarded-For` is read (HTTP only).
    pub trusted_proxies: Vec<IpNet>,
}

impl RateLimits {
    /// Order entry per account: 50 a second, 250 at once (the web's
    /// Cancel all keeps to 200 at once and 25 a second).
    pub const ORDER_PER_KEY: Bucket = Bucket {
        interval_ns: 1_000_000_000 / 50,
        burst: 250,
    };
    /// Order entry per client address: 100 a second, 500 at once.
    pub const ORDER_PER_IP: Bucket = Bucket {
        interval_ns: 1_000_000_000 / 100,
        burst: 500,
    };
    /// REST per account: 20 a second, 100 at once.
    pub const REST_PER_KEY: Bucket = Bucket {
        interval_ns: 1_000_000_000 / 20,
        burst: 100,
    };
    /// REST per client address: 50 a second, 250 at once.
    pub const REST_PER_IP: Bucket = Bucket {
        interval_ns: 1_000_000_000 / 50,
        burst: 250,
    };

    /// The documented defaults of a public deployment, with no trusted
    /// proxy.
    #[must_use]
    pub const fn defaults() -> Self {
        Self {
            order_entry: ClassLimits {
                per_key: Some(Self::ORDER_PER_KEY),
                per_ip: Some(Self::ORDER_PER_IP),
            },
            rest: ClassLimits {
                per_key: Some(Self::REST_PER_KEY),
                per_ip: Some(Self::REST_PER_IP),
            },
            trusted_proxies: Vec::new(),
        }
    }

    /// True when nothing is limited.
    #[must_use]
    pub const fn is_disabled(&self) -> bool {
        self.order_entry.is_off() && self.rest.is_off()
    }
}

/// An address block, `10.0.0.0/8` or `fd00::/8` (a bare address is its
/// own block).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpNet {
    addr: IpAddr,
    prefix: u8,
}

/// A block did not parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not an address block: {0}")]
pub struct BadIpNet(pub String);

impl std::str::FromStr for IpNet {
    type Err = BadIpNet;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || BadIpNet(s.to_owned());
        let (addr, prefix) = match s.trim().split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s.trim(), None),
        };
        let addr = canonical(addr.parse::<IpAddr>().map_err(|_| bad())?);
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) => p.parse::<u8>().ok().filter(|p| *p <= max).ok_or_else(bad)?,
            None => max,
        };
        Ok(Self { addr, prefix })
    }
}

impl std::fmt::Display for IpNet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.addr, self.prefix)
    }
}

impl IpNet {
    /// True when `ip` is in the block.
    #[must_use]
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, canonical(ip)) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => prefix_eq(
                u128::from(net.to_bits()),
                u128::from(ip.to_bits()),
                32,
                self.prefix,
            ),
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                prefix_eq(net.to_bits(), ip.to_bits(), 128, self.prefix)
            }
            _ => false,
        }
    }
}

/// True when the first `prefix` of `width` bits are equal.
const fn prefix_eq(a: u128, b: u128, width: u8, prefix: u8) -> bool {
    if prefix == 0 {
        return true;
    }
    let shift = (width - prefix) as u32;
    (a >> shift) == (b >> shift)
}

/// An IPv4-mapped IPv6 address as its IPv4 address.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

/// A routable address: not loopback, private, shared (100.64/10),
/// link-local, unique local or unspecified. A direct peer with such an
/// address is a proxy or a local client, not limited per address unless a
/// trusted proxy names the client.
fn routable(ip: IpAddr) -> bool {
    match canonical(ip) {
        IpAddr::V4(v4) => {
            let shared = v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64;
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || shared)
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || (seg & 0xfe00) == 0xfc00
                || (seg & 0xffc0) == 0xfe80)
        }
    }
}

/// The class of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// An order entry message.
    OrderEntry,
    /// A REST request.
    Rest,
}

/// Which limit refused a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitedBy {
    /// The key's (the account's) bucket.
    Key,
    /// The client address's bucket.
    Ip,
}

/// A refused request: which limit, and how long until one more request
/// would be admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limited {
    /// The limit that refused.
    pub by: LimitedBy,
    /// The wait until one more request is admitted.
    pub retry_after: Duration,
}

impl Limited {
    /// The wait in whole seconds, rounded up, at least 1 (HTTP
    /// `Retry-After`).
    #[must_use]
    pub fn retry_after_secs(&self) -> u64 {
        let ns = self.retry_after.as_nanos();
        u64::try_from(ns.div_ceil(1_000_000_000))
            .unwrap_or(u64::MAX)
            .max(1)
    }

    /// The wait in whole milliseconds, rounded up, at least 1.
    #[must_use]
    pub fn retry_after_ms(&self) -> u64 {
        let ns = self.retry_after.as_nanos();
        u64::try_from(ns.div_ceil(1_000_000))
            .unwrap_or(u64::MAX)
            .max(1)
    }

    /// The reject's text: which limit and the wait, for a WS
    /// `edgeReject` or a REST body (the reason itself is `RateLimited`).
    #[must_use]
    pub fn text(&self, class: Class) -> String {
        let what = match class {
            Class::OrderEntry => "order entry",
            Class::Rest => "REST",
        };
        let by = match self.by {
            LimitedBy::Key => "account",
            LimitedBy::Ip => "address",
        };
        format!(
            "gateway {what} limit per {by}; retry after {} ms",
            self.retry_after_ms()
        )
    }
}

/// A client address as a bucket key: an IPv4 address, or an IPv6 /64.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum IpKey {
    V4(u32),
    V6(u64),
}

impl IpKey {
    fn of(ip: IpAddr) -> Self {
        match canonical(ip) {
            IpAddr::V4(v4) => Self::V4(v4.to_bits()),
            IpAddr::V6(v6) => Self::V6(u64::try_from(v6.to_bits() >> 64).unwrap_or(u64::MAX)),
        }
    }
}

/// The keys tracked per table, at most: past it (after dropping the full
/// buckets) a new key is admitted untracked, so memory stays bounded.
pub const MAX_TRACKED: usize = 100_000;

/// The table size at which full buckets are first dropped.
const SWEEP_FLOOR: usize = 1_024;

/// One table of buckets: theoretical arrival times by key.
struct Table<K> {
    tats: HashMap<K, u64>,
    sweep_at: usize,
}

impl<K: std::hash::Hash + Eq + Copy> Table<K> {
    fn new() -> Self {
        Self {
            tats: HashMap::new(),
            sweep_at: SWEEP_FLOOR,
        }
    }

    /// Checks `key` at `now` without recording it: `Ok(Some(tat))` to
    /// record, `Ok(None)` admitted untracked.
    fn peek(&mut self, key: K, bucket: Bucket, now: u64) -> Result<Option<u64>, u64> {
        let tat = match self.tats.get(&key) {
            Some(t) => *t,
            None => {
                if self.tats.len() >= self.sweep_at {
                    // A bucket whose arrival time has passed is full: the
                    // same as no entry.
                    self.tats.retain(|_, t| *t > now);
                    self.sweep_at = (self.tats.len().saturating_mul(2)).max(SWEEP_FLOOR);
                }
                if self.tats.len() >= MAX_TRACKED {
                    return Ok(None);
                }
                0
            }
        };
        bucket.check(tat, now).map(Some)
    }

    fn record(&mut self, key: K, tat: Option<u64>) {
        if let Some(tat) = tat {
            self.tats.insert(key, tat);
        }
    }
}

/// The buckets of one class.
struct Tables {
    keys: Table<AccountId>,
    ips: Table<IpKey>,
}

struct Inner {
    limits: RateLimits,
    epoch: Instant,
    order: Mutex<Tables>,
    rest: Mutex<Tables>,
}

/// The gateway's rate limiter: one per run, shared (cheap to clone) by every
/// edge, so an account's sessions on several protocols share its buckets.
/// [`Default`] is disabled.
#[derive(Clone, Default)]
pub struct RateLimiter {
    inner: Option<Arc<Inner>>,
}

impl std::fmt::Debug for RateLimiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.inner {
            Some(i) => f.debug_tuple("RateLimiter").field(&i.limits).finish(),
            None => f.write_str("RateLimiter(disabled)"),
        }
    }
}

/// Two limiters are equal when their limits are (their buckets are state,
/// not configuration).
impl PartialEq for RateLimiter {
    fn eq(&self, other: &Self) -> bool {
        self.limits() == other.limits()
    }
}

impl Eq for RateLimiter {}

impl RateLimiter {
    /// A limiter enforcing `limits`; disabled when they limit nothing.
    #[must_use]
    pub fn new(limits: RateLimits) -> Self {
        if limits.is_disabled() {
            return Self::default();
        }
        let tables = || {
            Mutex::new(Tables {
                keys: Table::new(),
                ips: Table::new(),
            })
        };
        Self {
            inner: Some(Arc::new(Inner {
                limits,
                epoch: Instant::now(),
                order: tables(),
                rest: tables(),
            })),
        }
    }

    /// True when something is limited.
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.inner.is_some()
    }

    /// The limits enforced (nothing when disabled).
    #[must_use]
    pub fn limits(&self) -> RateLimits {
        self.inner
            .as_ref()
            .map_or_else(RateLimits::default, |i| i.limits.clone())
    }

    fn now_ns(inner: &Inner) -> u64 {
        u64::try_from(inner.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    /// Admits one order entry message of `account` from `ip` (the client
    /// address, [`Self::client_ip`]; `None` when unknown), now.
    ///
    /// # Errors
    ///
    /// [`Limited`] when a bucket is empty; nothing is recorded then.
    pub fn order_entry(&self, account: AccountId, ip: Option<IpAddr>) -> Result<(), Limited> {
        let Some(inner) = &self.inner else {
            return Ok(());
        };
        self.admit_at(Class::OrderEntry, Some(account), ip, Self::now_ns(inner))
    }

    /// Admits one REST request of `account` (`None`: no valid token) from
    /// `ip`, now. The operator is not passed here: it is never limited.
    ///
    /// # Errors
    ///
    /// [`Limited`] when a bucket is empty; nothing is recorded then.
    pub fn rest(&self, account: Option<AccountId>, ip: Option<IpAddr>) -> Result<(), Limited> {
        let Some(inner) = &self.inner else {
            return Ok(());
        };
        self.admit_at(Class::Rest, account, ip, Self::now_ns(inner))
    }

    /// As [`Self::order_entry`] and [`Self::rest`] at `now_ns` on the
    /// limiter's own clock (nanoseconds since it was built), for tests. A
    /// request is recorded in both buckets only if both admit it.
    ///
    /// # Errors
    ///
    /// [`Limited`] when a bucket is empty: the longer wait of the two.
    pub fn admit_at(
        &self,
        class: Class,
        account: Option<AccountId>,
        ip: Option<IpAddr>,
        now_ns: u64,
    ) -> Result<(), Limited> {
        let Some(inner) = &self.inner else {
            return Ok(());
        };
        let (limits, tables) = match class {
            Class::OrderEntry => (inner.limits.order_entry, &inner.order),
            Class::Rest => (inner.limits.rest, &inner.rest),
        };
        let mut t = tables.lock().unwrap_or_else(PoisonError::into_inner);
        let key = match (limits.per_key, account) {
            (Some(b), Some(a)) => Some((a, t.keys.peek(a, b, now_ns))),
            _ => None,
        };
        let addr = match (limits.per_ip, ip) {
            (Some(b), Some(ip)) => {
                let k = IpKey::of(ip);
                Some((k, t.ips.peek(k, b, now_ns)))
            }
            _ => None,
        };
        let worst = match (
            key.as_ref().and_then(|(_, r)| r.err()),
            addr.as_ref().and_then(|(_, r)| r.err()),
        ) {
            (None, None) => None,
            (Some(k), Some(i)) if i > k => Some((LimitedBy::Ip, i)),
            (Some(k), _) => Some((LimitedBy::Key, k)),
            (None, Some(i)) => Some((LimitedBy::Ip, i)),
        };
        if let Some((by, wait)) = worst {
            return Err(Limited {
                by,
                retry_after: Duration::from_nanos(wait),
            });
        }
        if let Some((a, Ok(tat))) = key {
            t.keys.record(a, tat);
        }
        if let Some((k, Ok(tat))) = addr {
            t.ips.record(k, tat);
        }
        Ok(())
    }

    /// The client address of a connection from `peer`, with the values of
    /// its `X-Forwarded-For` headers joined by commas (HTTP only), or
    /// `None` when it cannot be known:
    ///
    /// - a peer that is not a trusted proxy is the client if it is routable;
    ///   a private or local one (a container network, a TCP proxy, a local
    ///   client) is unknown, and its header is never read;
    /// - from a trusted proxy, the rightmost hop of the header that is not a
    ///   trusted proxy; unknown with no header, a hop that does not parse,
    ///   or only proxies.
    ///
    /// Trust only proxies that append the address they saw: a hop left of
    /// that one is the client's own claim.
    #[must_use]
    pub fn client_ip(&self, peer: IpAddr, forwarded_for: Option<&str>) -> Option<IpAddr> {
        let inner = self.inner.as_ref()?;
        let trusted = |ip: IpAddr| inner.limits.trusted_proxies.iter().any(|n| n.contains(ip));
        let peer = canonical(peer);
        if !trusted(peer) {
            return routable(peer).then_some(peer);
        }
        for hop in forwarded_for?.rsplit(',') {
            let ip = canonical(parse_hop(hop.trim())?);
            if !trusted(ip) {
                return Some(ip);
            }
        }
        None
    }
}

/// One `X-Forwarded-For` hop: an address, or an address with a port.
fn parse_hop(hop: &str) -> Option<IpAddr> {
    hop.parse::<IpAddr>()
        .ok()
        .or_else(|| hop.parse::<SocketAddr>().ok().map(|s| s.ip()))
}

/// The private and local blocks (loopback, RFC 1918, shared, link-local,
/// unique local), for a deployment whose proxies are all on such networks
/// and all append `X-Forwarded-For` (`XYNTHEX_TRUSTED_PROXIES=private`).
#[must_use]
pub fn private_blocks() -> Vec<IpNet> {
    let v4 = |a: [u8; 4], prefix| IpNet {
        addr: IpAddr::V4(Ipv4Addr::from(a)),
        prefix,
    };
    let v6 = |a: Ipv6Addr, prefix| IpNet {
        addr: IpAddr::V6(a),
        prefix,
    };
    vec![
        v4([127, 0, 0, 0], 8),
        v4([10, 0, 0, 0], 8),
        v4([172, 16, 0, 0], 12),
        v4([192, 168, 0, 0], 16),
        v4([100, 64, 0, 0], 10),
        v4([169, 254, 0, 0], 16),
        v6(Ipv6Addr::LOCALHOST, 128),
        v6(Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7),
        v6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 10),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;
    const S: u64 = 1_000_000_000;

    fn ip(s: &str) -> IpAddr {
        s.parse().expect("ip")
    }

    fn limiter(order: ClassLimits, rest: ClassLimits, trusted: &[&str]) -> RateLimiter {
        RateLimiter::new(RateLimits {
            order_entry: order,
            rest,
            trusted_proxies: trusted.iter().map(|s| s.parse().expect("net")).collect(),
        })
    }

    fn key_only(rate: u32, burst: u32) -> ClassLimits {
        ClassLimits {
            per_key: Bucket::new(rate, burst),
            per_ip: None,
        }
    }

    #[test]
    fn disabled_admits_everything_and_knows_no_address() {
        let l = RateLimiter::default();
        assert!(!l.is_enabled());
        assert!(RateLimiter::new(RateLimits::default()) == l);
        for _ in 0..10_000 {
            assert_eq!(l.order_entry(AccountId(1), Some(ip("203.0.113.1"))), Ok(()));
            assert_eq!(l.rest(None, Some(ip("203.0.113.1"))), Ok(()));
        }
        assert_eq!(l.client_ip(ip("203.0.113.1"), None), None);
        assert_eq!(Bucket::new(0, 5), None);
        assert_eq!(Bucket::new(5, 0), None);
    }

    #[test]
    fn a_burst_is_admitted_then_the_sustained_rate() {
        let l = limiter(key_only(10, 3), ClassLimits::default(), &[]);
        let a = Some(AccountId(7));
        let t0 = 5 * S;
        for _ in 0..3 {
            assert_eq!(l.admit_at(Class::OrderEntry, a, None, t0), Ok(()));
        }
        let refused = l.admit_at(Class::OrderEntry, a, None, t0).unwrap_err();
        assert_eq!(refused.by, LimitedBy::Key);
        // One token every 100 ms at 10 a second.
        assert_eq!(refused.retry_after, Duration::from_millis(100));
        assert_eq!(refused.retry_after_secs(), 1);
        assert_eq!(refused.retry_after_ms(), 100);
        assert!(
            l.admit_at(Class::OrderEntry, a, None, t0 + 99 * MS)
                .is_err()
        );
        assert_eq!(
            l.admit_at(Class::OrderEntry, a, None, t0 + 100 * MS),
            Ok(())
        );
        assert!(
            l.admit_at(Class::OrderEntry, a, None, t0 + 100 * MS)
                .is_err()
        );
        // Another account has its own bucket; REST is not limited here.
        assert_eq!(
            l.admit_at(Class::OrderEntry, Some(AccountId(8)), None, t0),
            Ok(())
        );
        assert_eq!(l.admit_at(Class::Rest, a, None, t0), Ok(()));
        // Idle for the whole burst: full again.
        for _ in 0..3 {
            assert_eq!(l.admit_at(Class::OrderEntry, a, None, t0 + 2 * S), Ok(()));
        }
        assert!(l.admit_at(Class::OrderEntry, a, None, t0 + 2 * S).is_err());
    }

    #[test]
    fn the_address_limit_spans_keys_and_a_refusal_records_nothing() {
        let order = ClassLimits {
            per_key: Bucket::new(1, 2),
            per_ip: Bucket::new(1, 3),
        };
        let l = limiter(order, ClassLimits::default(), &[]);
        let from = Some(ip("198.51.100.4"));
        let t = S;
        assert_eq!(
            l.admit_at(Class::OrderEntry, Some(AccountId(1)), from, t),
            Ok(())
        );
        assert_eq!(
            l.admit_at(Class::OrderEntry, Some(AccountId(1)), from, t),
            Ok(())
        );
        // The key is empty: refused by the key, and the address keeps its
        // third token.
        let r = l
            .admit_at(Class::OrderEntry, Some(AccountId(1)), from, t)
            .unwrap_err();
        assert_eq!(r.by, LimitedBy::Key);
        assert_eq!(
            l.admit_at(Class::OrderEntry, Some(AccountId(2)), from, t),
            Ok(())
        );
        let r = l
            .admit_at(Class::OrderEntry, Some(AccountId(3)), from, t)
            .unwrap_err();
        assert_eq!(r.by, LimitedBy::Ip);
        // Account 3 was refused by the address: its own bucket is still
        // full elsewhere.
        assert_eq!(
            l.admit_at(
                Class::OrderEntry,
                Some(AccountId(3)),
                Some(ip("198.51.100.5")),
                t
            ),
            Ok(())
        );
        // An unknown address is limited by its key only.
        assert_eq!(
            l.admit_at(Class::OrderEntry, Some(AccountId(3)), None, t),
            Ok(())
        );
    }

    #[test]
    fn an_ipv6_client_is_limited_by_its_64() {
        let rest = ClassLimits {
            per_key: None,
            per_ip: Bucket::new(1, 1),
        };
        let l = limiter(ClassLimits::default(), rest, &[]);
        assert_eq!(
            l.admit_at(Class::Rest, None, Some(ip("2001:db8:1:2::1")), S),
            Ok(())
        );
        assert!(
            l.admit_at(Class::Rest, None, Some(ip("2001:db8:1:2::ffff")), S)
                .is_err()
        );
        assert_eq!(
            l.admit_at(Class::Rest, None, Some(ip("2001:db8:1:3::1")), S),
            Ok(())
        );
        // An IPv4-mapped address is its IPv4 address.
        assert_eq!(
            l.admit_at(Class::Rest, None, Some(ip("192.0.2.1")), S),
            Ok(())
        );
        assert!(
            l.admit_at(Class::Rest, None, Some(ip("::ffff:192.0.2.1")), S)
                .is_err()
        );
    }

    #[test]
    fn the_client_address_needs_a_routable_peer_or_a_trusted_proxy() {
        let on = key_only(1, 1);
        let direct = limiter(on, ClassLimits::default(), &[]);
        // A routable peer is the client; its header is never read.
        assert_eq!(
            direct.client_ip(ip("203.0.113.9"), Some("198.51.100.1")),
            Some(ip("203.0.113.9"))
        );
        // A private or local peer that is not a trusted proxy: unknown.
        for p in [
            "127.0.0.1",
            "10.0.0.3",
            "172.18.0.5",
            "192.168.1.2",
            "100.64.0.1",
            "::1",
            "fd00::1",
            "fe80::1",
        ] {
            assert_eq!(direct.client_ip(ip(p), Some("198.51.100.1")), None, "{p}");
        }
        let proxied = limiter(on, ClassLimits::default(), &["10.0.0.0/8", "172.16.0.0/12"]);
        // The rightmost hop that is not a proxy: the left one is the
        // client's own claim.
        assert_eq!(
            proxied.client_ip(ip("172.18.0.5"), Some("192.0.2.66, 198.51.100.7, 10.0.0.4")),
            Some(ip("198.51.100.7"))
        );
        assert_eq!(
            proxied.client_ip(ip("172.18.0.5"), Some("[2001:db8::5]:443")),
            Some(ip("2001:db8::5"))
        );
        // No header, only proxies, or a hop that does not parse: unknown.
        assert_eq!(proxied.client_ip(ip("10.1.2.3"), None), None);
        assert_eq!(proxied.client_ip(ip("10.1.2.3"), Some("10.0.0.9")), None);
        assert_eq!(proxied.client_ip(ip("10.1.2.3"), Some("unknown")), None);
        // A trusted proxy may name a private client (a LAN deployment).
        assert_eq!(
            proxied.client_ip(ip("10.1.2.3"), Some("192.168.7.7")),
            Some(ip("192.168.7.7"))
        );
        // A routable untrusted peer stays the client even with a header.
        assert_eq!(
            proxied.client_ip(ip("203.0.113.9"), Some("198.51.100.1")),
            Some(ip("203.0.113.9"))
        );
    }

    #[test]
    fn blocks_parse_and_contain() {
        let n: IpNet = "10.0.0.0/8".parse().unwrap();
        assert!(n.contains(ip("10.255.0.1")));
        assert!(!n.contains(ip("11.0.0.1")));
        assert!(n.contains(ip("::ffff:10.0.0.1")));
        assert!(!n.contains(ip("fd00::1")));
        let one: IpNet = "192.0.2.1".parse().unwrap();
        assert_eq!(one.to_string(), "192.0.2.1/32");
        assert!(one.contains(ip("192.0.2.1")) && !one.contains(ip("192.0.2.2")));
        let any: IpNet = "::/0".parse().unwrap();
        assert!(any.contains(ip("2001:db8::1")));
        for bad in ["10.0.0.0/33", "fd00::/129", "nope", "10.0.0.0/x", ""] {
            assert!(bad.parse::<IpNet>().is_err(), "{bad}");
        }
        assert!(
            private_blocks()
                .iter()
                .any(|b| b.contains(ip("172.20.1.1")))
        );
        assert!(
            !private_blocks()
                .iter()
                .any(|b| b.contains(ip("203.0.113.1")))
        );
    }

    #[test]
    fn full_buckets_are_dropped_and_tracking_is_bounded() {
        let rest = ClassLimits {
            per_key: Bucket::new(1_000, 1),
            per_ip: None,
        };
        let l = limiter(ClassLimits::default(), rest, &[]);
        let tracked = || {
            l.inner
                .as_ref()
                .unwrap()
                .rest
                .lock()
                .unwrap()
                .keys
                .tats
                .len()
        };
        let floor = u32::try_from(SWEEP_FLOOR).unwrap();
        for a in 0..floor {
            assert_eq!(l.admit_at(Class::Rest, Some(AccountId(a)), None, S), Ok(()));
        }
        assert_eq!(tracked(), SWEEP_FLOOR);
        // Two milliseconds later every bucket is full again: the sweep at
        // the next new key drops them all.
        assert_eq!(
            l.admit_at(Class::Rest, Some(AccountId(floor)), None, S + 2 * MS),
            Ok(())
        );
        assert_eq!(tracked(), 1);
        // Past MAX_TRACKED live buckets a new key is admitted untracked.
        let t = 10 * S;
        for a in 0..u32::try_from(MAX_TRACKED).unwrap() {
            assert_eq!(l.admit_at(Class::Rest, Some(AccountId(a)), None, t), Ok(()));
        }
        assert_eq!(tracked(), MAX_TRACKED);
        let late = Some(AccountId(u32::MAX));
        assert_eq!(l.admit_at(Class::Rest, late, None, t), Ok(()));
        assert_eq!(l.admit_at(Class::Rest, late, None, t), Ok(()));
        assert_eq!(tracked(), MAX_TRACKED);
    }

    #[test]
    fn the_defaults_are_the_documented_ones() {
        let d = RateLimits::defaults();
        assert_eq!(d.order_entry.per_key, Bucket::new(50, 250));
        assert_eq!(d.order_entry.per_ip, Bucket::new(100, 500));
        assert_eq!(d.rest.per_key, Bucket::new(20, 100));
        assert_eq!(d.rest.per_ip, Bucket::new(50, 250));
        assert!(d.trusted_proxies.is_empty());
        let text = Limited {
            by: LimitedBy::Ip,
            retry_after: Duration::from_micros(1_500),
        }
        .text(Class::OrderEntry);
        assert_eq!(
            text,
            "gateway order entry limit per address; retry after 2 ms"
        );
    }
}
