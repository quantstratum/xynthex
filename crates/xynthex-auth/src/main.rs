//! `xynthex-auth` HTTP service binary.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::time::MissedTickBehavior;
use uuid::Uuid;
use xynthex_auth::admin::{AdminPanel, PasswordCost, bootstrap, recover};
use xynthex_auth::db::AuthDb;
use xynthex_auth::server::{
    AppState, AuthServerConfig, GoogleOAuthConfig, PublicEndpoints, guest_limit, router,
};
use xynthex_gateway::auth::{SignedTokenSigner, now_unix_secs};
use xynthex_gateway::edge_limits::{IpNet, private_blocks};
use xynthex_gateway::rate_limit::RateLimitPolicy;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => {}
        [cmd] if cmd == "admin-recover" => return admin_recover(),
        _ => {
            eprintln!("usage: xynthex-auth [admin-recover]");
            return ExitCode::from(2);
        }
    }
    let listen: SocketAddr = env_or("XYNTHEX_AUTH_LISTEN", "0.0.0.0:8081")
        .parse()
        .expect("XYNTHEX_AUTH_LISTEN must be a valid socket address");
    let db = AuthDb::open(&db_path()).expect("open auth sqlite database");

    let signer = load_or_generate_signer();
    if let Ok(pub_path) = std::env::var("XYNTHEX_AUTH_PUBLIC_KEY_FILE")
        && !pub_path.trim().is_empty()
    {
        let pub_hex = encode_hex(&signer.verifier().to_bytes());
        let p = Path::new(pub_path.trim());
        if let Some(parent) = p.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(p, format!("{pub_hex}\n")).expect("write public key file");
    }

    let public_url = env_or("XYNTHEX_PUBLIC_URL", "http://localhost:8080");
    let google = match (
        read_secret_or_env("XYNTHEX_GOOGLE_CLIENT_ID", "XYNTHEX_GOOGLE_CLIENT_ID_FILE"),
        read_secret_or_env(
            "XYNTHEX_GOOGLE_CLIENT_SECRET",
            "XYNTHEX_GOOGLE_CLIENT_SECRET_FILE",
        ),
    ) {
        (Some(client_id), Some(client_secret)) => Some(GoogleOAuthConfig {
            client_id,
            client_secret,
            redirect_uri: format!("{}/auth/google/callback", public_url.trim_end_matches('/')),
        }),
        _ => None,
    };

    let proxies = trusted_proxies(&env_or("XYNTHEX_TRUSTED_PROXIES", "private"));
    let cfg = AuthServerConfig {
        public_url,
        serve_url: std::env::var("XYNTHEX_SERVE_URL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        operator_token: read_secret_or_env("XYNTHEX_OPERATOR_TOKEN", "XYNTHEX_OPERATOR_TOKEN_FILE"),
        google,
        guest_enabled: env_or("XYNTHEX_GUEST_ENABLED", "1") != "0",
        endpoints: PublicEndpoints {
            api_origin: std::env::var("XYNTHEX_API_ORIGIN").unwrap_or_default(),
            fix_endpoint: std::env::var("XYNTHEX_FIX_ENDPOINT").unwrap_or_default(),
            sbe_oe_endpoint: std::env::var("XYNTHEX_SBE_OE_ENDPOINT").unwrap_or_default(),
            sbe_md_endpoint: std::env::var("XYNTHEX_SBE_MD_ENDPOINT").unwrap_or_default(),
        },
        rate_limit: RateLimitPolicy::Disabled,
        guest_limit: guest_limit(
            env_or("XYNTHEX_GUEST_BURST_PER_IP", "30")
                .parse()
                .expect("XYNTHEX_GUEST_BURST_PER_IP must be a number"),
            proxies.clone(),
        ),
    };

    let panel = admin_panel(&db, proxies);
    let mut state = AppState::new(db, signer, cfg).expect("build auth state");
    if let Some(panel) = panel {
        state = state.with_admin(panel);
    }
    let reaper_state = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let _ = reaper_state.reap_once().await;
            let _ = reaper_state.db.admin_reap_sessions(now_unix_secs());
        }
    });

    let listener = TcpListener::bind(listen).await.expect("bind auth listener");
    eprintln!("xynthex-auth listening on {listen}");
    let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("serve xynthex-auth");
    ExitCode::SUCCESS
}

fn db_path() -> PathBuf {
    PathBuf::from(env_or("XYNTHEX_AUTH_DB", "/data/auth/auth.db"))
}

/// The secret with the first administrator, if the deployment names one.
fn admin_secret() -> Option<PathBuf> {
    let path = env_or("XYNTHEX_ADMIN_BOOTSTRAP_FILE", "");
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// The admin panel, on when the deployment names its secret and there is an
/// administrator, that secret's or an earlier one.
fn admin_panel(db: &AuthDb, proxies: Vec<IpNet>) -> Option<AdminPanel> {
    let cost = PasswordCost::default();
    if let Err(why) = bootstrap(db, &admin_secret()?, cost) {
        eprintln!("xynthex-auth: the admin panel is off: {why}");
        return None;
    }
    AdminPanel::new(cost, proxies)
}

/// `xynthex-auth admin-recover`, run in the service's container while it
/// serves: the secret's administrator gets the secret's password again.
fn admin_recover() -> ExitCode {
    let Some(path) = admin_secret() else {
        eprintln!("admin-recover: XYNTHEX_ADMIN_BOOTSTRAP_FILE is not set");
        return ExitCode::FAILURE;
    };
    let done = AuthDb::open(&db_path())
        .map_err(|e| e.to_string())
        .and_then(|db| recover(&db, &path, PasswordCost::default()));
    match done {
        Ok(username) => {
            println!("{username} can sign in with the secret's password and must change it");
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("admin-recover: {why}");
            ExitCode::FAILURE
        }
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

/// The proxies whose `X-Forwarded-For` is read: address blocks, comma
/// separated, or `private` for the private and local ones.
fn trusted_proxies(list: &str) -> Vec<IpNet> {
    list.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .flat_map(|s| match s {
            "private" => private_blocks(),
            net => vec![
                net.parse()
                    .expect("XYNTHEX_TRUSTED_PROXIES: an address block"),
            ],
        })
        .collect()
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_owned())
}

fn read_secret_or_env(env_key: &str, file_env_key: &str) -> Option<String> {
    if let Ok(path) = std::env::var(file_env_key)
        && !path.trim().is_empty()
        && let Ok(content) = std::fs::read_to_string(path.trim())
    {
        let trimmed = content.trim().to_owned();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    std::env::var(env_key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn load_or_generate_signer() -> SignedTokenSigner {
    if let Some(hex) = read_secret_or_env(
        "XYNTHEX_AUTH_PRIVATE_KEY_HEX",
        "XYNTHEX_AUTH_PRIVATE_KEY_FILE",
    ) && let Some(bytes) = decode_hex_32(&hex)
    {
        return SignedTokenSigner::from_bytes(&bytes);
    }
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    let mut seed = [0_u8; 32];
    seed[..16].copy_from_slice(a.as_bytes());
    seed[16..].copy_from_slice(b.as_bytes());
    if let Ok(path) = std::env::var("XYNTHEX_AUTH_PRIVATE_KEY_FILE")
        && !path.trim().is_empty()
    {
        let p = Path::new(path.trim());
        if let Some(parent) = p.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(p, format!("{}\n", encode_hex(&seed)));
    }
    SignedTokenSigner::from_bytes(&seed)
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    let b = hex.trim().as_bytes();
    if b.len() != 64 {
        return None;
    }
    let mut out = [0_u8; 32];
    let (pairs, _) = b.as_chunks::<2>();
    for (i, pair) in pairs.iter().enumerate() {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

const fn hex_nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}
