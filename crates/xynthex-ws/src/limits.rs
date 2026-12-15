//! Rate limits on the WS and REST edge (issue #27; ADR "edge rate
//! limits"; [`xynthex_gateway::edge_limits`]).
//!
//! - [`rest_limit`] is a layer over the whole router: every request (the
//!   WS upgrade included) takes a token from the REST buckets of its
//!   bearer's account and of its client address; the operator is never
//!   limited. It also stores the request's [`ClientIp`] in its
//!   extensions, for the handlers.
//! - [`order_entry_limit`] is a per route layer for REST order entry
//!   routes: an account's request also takes a token from the order entry
//!   buckets every protocol shares. Wrap a route with
//!   `post(handler).route_layer(axum::middleware::from_fn_with_state(gate,
//!   limits::order_entry_limit))`, where `gate` is [`LimitGate::of`] the
//!   server's [`WsConfig`]. A handler that would rather check inside (after
//!   decoding the body, say) calls [`order_admission`] with the
//!   [`ClientIp`] extension instead, and answers its `Err` with
//!   [`rate_limited`]; not both.
//! - Over a limit: HTTP 429, body `{"reason": "RateLimited"}` and
//!   `Retry-After` in whole seconds ([`rate_limited`]).

use std::net::{IpAddr, SocketAddr};

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use xynthex_gateway::edge_limits::{Limited, RateLimiter};
use xynthex_types::AccountId;

use crate::config::{Role, Tokens, WsConfig};

/// The TCP peer of a connection: the accept loop adds it to every request
/// of the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer(pub SocketAddr);

/// The client address of a request ([`RateLimiter::client_ip`]): the peer,
/// or the hop a trusted proxy named; `None` when it cannot be known.
/// [`rest_limit`] stores it in every request's extensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClientIp(pub Option<IpAddr>);

/// What the limit layers need: the limiter and the tokens (to know the
/// bearer's account). Cheap to clone.
#[derive(Debug, Clone)]
pub struct LimitGate {
    limiter: RateLimiter,
    tokens: Tokens,
}

impl LimitGate {
    /// The gate of a server's configuration.
    #[must_use]
    pub fn of(cfg: &WsConfig) -> Self {
        Self {
            limiter: cfg.rate_limiter.clone(),
            tokens: cfg.tokens.clone(),
        }
    }

    /// The bearer's role, if its token is valid.
    fn role(&self, headers: &HeaderMap) -> Option<Role> {
        headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .and_then(|t| self.tokens.role(t))
    }

    /// The client address of `req`, from its [`Peer`] and its
    /// `X-Forwarded-For` headers.
    fn client_ip(&self, req: &Request) -> Option<IpAddr> {
        let peer = req.extensions().get::<Peer>()?.0.ip();
        let hops: Vec<&str> = req
            .headers()
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        let joined = (!hops.is_empty()).then(|| hops.join(","));
        self.limiter.client_ip(peer, joined.as_deref())
    }
}

/// The answer over a limit: 429 `RateLimited`, with `Retry-After` in
/// whole seconds (at least 1).
#[must_use]
pub fn rate_limited(l: &Limited) -> Response {
    let mut r = (
        StatusCode::TOO_MANY_REQUESTS,
        axum::Json(json!({ "reason": "RateLimited" })),
    )
        .into_response();
    r.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(l.retry_after_secs()));
    r
}

/// The REST limits, a layer over the whole router (see the module).
pub async fn rest_limit(State(gate): State<LimitGate>, mut req: Request, next: Next) -> Response {
    if !gate.limiter.is_enabled() {
        req.extensions_mut().insert(ClientIp(None));
        return next.run(req).await;
    }
    let client = gate.client_ip(&req);
    req.extensions_mut().insert(ClientIp(client));
    let account = match gate.role(req.headers()) {
        Some(Role::Operator { .. }) => return next.run(req).await,
        Some(Role::Account { account, .. }) => Some(account),
        None => None,
    };
    if let Err(l) = gate.limiter.rest(account, client) {
        return rate_limited(&l);
    }
    next.run(req).await
}

/// The order entry limits, a per route layer for REST order entry routes
/// (see the module): an account's request takes an order entry token; the
/// operator and a request without a valid token pass (the handler refuses
/// the latter).
pub async fn order_entry_limit(
    State(gate): State<LimitGate>,
    req: Request,
    next: Next,
) -> Response {
    if gate.limiter.is_enabled()
        && let Some(Role::Account { account, .. }) = gate.role(req.headers())
    {
        let client = req
            .extensions()
            .get::<ClientIp>()
            .copied()
            .unwrap_or_default();
        if let Err(l) = order_admission(&gate.limiter, account, client) {
            return rate_limited(&l);
        }
    }
    next.run(req).await
}

/// One order entry admission for `account` from `client`, for a handler
/// that checks inside rather than with [`order_entry_limit`]; answer an
/// `Err` with [`rate_limited`].
///
/// # Errors
///
/// The limit that refused it, when a bucket is empty.
pub fn order_admission(
    limiter: &RateLimiter,
    account: AccountId,
    client: ClientIp,
) -> Result<(), Limited> {
    limiter.order_entry(account, client.0)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::Router;
    use axum::middleware::from_fn_with_state;
    use axum::routing::post;
    use xynthex_gateway::{Bucket, ClassLimits, RateLimits};

    use super::*;

    /// One request to the server at `addr`: its status and `Retry-After`.
    async fn call(addr: SocketAddr, token: &str) -> (u16, Option<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(addr).await.expect("connect");
        let req = format!(
            "POST /orders HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        s.write_all(req.as_bytes()).await.expect("write");
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.expect("read");
        let text = String::from_utf8_lossy(&buf);
        let code = text[9..12].parse().expect("status");
        let retry = text.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("retry-after")
                .then(|| v.trim().to_owned())
        });
        (code, retry)
    }

    /// The per route layer for #24's REST order routes: an account's
    /// requests share the order entry bucket the other protocols use; the
    /// operator and a request without a valid token pass to the handler.
    #[tokio::test]
    async fn the_order_entry_layer_takes_the_shared_order_buckets() {
        let limiter = RateLimiter::new(RateLimits {
            order_entry: ClassLimits {
                per_key: Bucket::every(Duration::from_secs(3_600), 2),
                per_ip: None,
            },
            ..RateLimits::default()
        });
        let cfg = WsConfig {
            tokens: Tokens::new([
                ("op".to_owned(), Role::Operator { feed: 1 }),
                (
                    "acct".to_owned(),
                    Role::Account {
                        account: AccountId(9),
                        feed: 1,
                    },
                ),
            ])
            .expect("tokens"),
            rate_limiter: limiter.clone(),
            ..WsConfig::default()
        };
        let router = Router::new().route(
            "/orders",
            post(|| async { "ok" })
                .route_layer(from_fn_with_state(LimitGate::of(&cfg), order_entry_limit)),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(axum::serve(listener, router).into_future());
        // A WS or FIX order of the account takes one of the two.
        assert!(limiter.order_entry(AccountId(9), None).is_ok());
        assert_eq!(call(addr, "acct").await, (200, None));
        let (code, retry) = call(addr, "acct").await;
        assert_eq!(code, 429);
        assert!(retry.is_some_and(|s| s.parse::<u64>().is_ok_and(|s| s >= 1)));
        assert_eq!(call(addr, "op").await.0, 200);
        assert_eq!(call(addr, "nobody").await.0, 200);
        server.abort();
    }
}
