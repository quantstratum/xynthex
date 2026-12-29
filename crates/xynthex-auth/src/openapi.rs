//! The OpenAPI 3.1 document of the public account endpoints of
//! `xynthex-auth` (issue #4), generated from the handlers' `#[utoipa::path]`
//! attributes with utoipa. The admin routes (`/auth/admin/config`) and the
//! internal one (`/internal/admin-config`) are left out on purpose.
//!
//! Served at `GET /auth/openapi.json`; the committed copy is
//! `openapi/xynthex-auth.json` at the workspace root (`tests/openapi.rs`
//! checks that it is what [`document_json`] generates).

use std::borrow::Cow;

use utoipa::openapi::schema::{ObjectBuilder, Schema, Type};
use utoipa::openapi::security::{ApiKey, ApiKeyValue, HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::openapi::{InfoBuilder, LicenseBuilder, RefOr, ServerBuilder};
use utoipa::{Modify, OpenApi, PartialSchema, ToSchema};

/// The public origin the document names as its server.
pub const PUBLIC_ORIGIN: &str = "https://xynthex.quantstratum.com";

/// The security scheme of the paths that need a signed in browser session.
pub const SESSION: &str = "session";

/// The security scheme of the account paths a client calls with an API key
/// that has the `account` scope (issue #25).
pub const API_KEY: &str = "apiKey";

const DESCRIPTION: &str = "The account endpoints of the Xynthex web app: sign in with \
Google or as a temporary guest, read the signed in account, mint the short lived token \
of the web app, manage personal API keys and deposit test funds.\n\n\
**Session.** Signing in sets the `HttpOnly` cookie `xynthex_session`; the endpoints \
marked with the `session` scheme read it. They are meant for the web app. A trading \
client uses an API key (`POST /auth/api-keys`) as the bearer token of the REST, \
WebSocket, FIX and SBE APIs.\n\n\
**API keys on the account routes.** A key has scopes: `trade` (the trading APIs) and \
`account` (these account routes). Sent as `Authorization: Bearer <key>`, a key with \
`account` reads the account, lists, creates and revokes its user's keys, deposits and \
changes the role and the cancel on disconnect default (the `apiKey` scheme); a key \
without it gets 403. A key never mints a key with a scope it lacks or a later expiry \
than its own, and revokes the key it calls with only with `allow_self=true`. A key \
minted before scopes existed is `trade` only. Every change is in the audit log, \
with the key that made it.\n\n\
**Errors.** An error answer is `{\"error\": \"...\"}` with a human readable message \
(not the `reason` names of the trading APIs). A request body that is not the \
documented JSON (an unknown field, a missing one, a wrong type, not JSON) is refused \
before any check with 400 `{\"error\": \"invalid body: ...\"}` naming the problem, \
and with 415 in the same shape without `Content-Type: application/json` and 413 over 2 MB; a query \
parameter that is not valid with 400 `{\"error\": \"invalid query: ...\"}`. A field \
whose name in the answer is camelCase is also accepted under that name.";

/// The document's paths, as the handlers declare them.
#[derive(OpenApi)]
#[openapi(
    paths(
        crate::server::health,
        crate::server::public_config,
        crate::server::google_login,
        crate::server::google_callback,
        crate::server::create_guest,
        crate::server::logout,
        crate::server::me,
        crate::server::update_account,
        crate::server::gateway_token,
        crate::server::list_api_keys,
        crate::server::create_api_key,
        crate::server::revoke_api_key,
        crate::server::deposit,
        crate::server::openapi_json,
    ),
    components(schemas(shapes::AuthError)),
    tags(
        (name = "Sign in", description = "Google OIDC, guest accounts and sign out."),
        (name = "Account", description = "The signed in account."),
        (name = "API keys", description = "Personal Ed25519 API keys for the trading APIs."),
        (name = "Meta", description = "Health and this document."),
    ),
    modifiers(&Header),
)]
struct AuthApi;

/// Info, server and the session scheme.
struct Header;

impl Modify for Header {
    fn modify(&self, doc: &mut utoipa::openapi::OpenApi) {
        doc.info = InfoBuilder::new()
            .title("Xynthex account API")
            .version(env!("CARGO_PKG_VERSION"))
            .description(Some(DESCRIPTION))
            .license(Some(
                LicenseBuilder::new()
                    .name("MIT")
                    .identifier(Some("MIT"))
                    .build(),
            ))
            .build();
        doc.servers = Some(vec![
            ServerBuilder::new()
                .url(PUBLIC_ORIGIN)
                .description(Some("The public venue"))
                .build(),
        ]);
        let components = doc.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            SESSION,
            SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::with_description(
                crate::server::SESSION_COOKIE,
                "The opaque web session the sign in sets (HttpOnly, SameSite=Lax).",
            ))),
        );
        components.add_security_scheme(
            API_KEY,
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .description(Some(
                        "An API key (`POST /auth/api-keys`) with the `account` scope, as \
                         `Authorization: Bearer <key>`. The scheme's role is the scope it needs.",
                    ))
                    .build(),
            ),
        );
    }
}

/// The document.
#[must_use]
pub fn document() -> utoipa::openapi::OpenApi {
    AuthApi::openapi()
}

/// The document as pretty JSON with a final newline: the bytes of
/// `openapi/xynthex-auth.json` and of `GET /auth/openapi.json`.
///
/// # Errors
///
/// When serde cannot write the document (it holds only strings, numbers
/// and maps, so it does not happen).
pub fn document_json() -> Result<String, serde_json::Error> {
    document().to_pretty_json().map(|mut s| {
        s.push('\n');
        s
    })
}

/// An account role, as tokens and accounts carry it (`AccountRole` of
/// `xynthex-gateway`, `snake_case`).
pub(crate) struct Role;

impl PartialSchema for Role {
    fn schema() -> RefOr<Schema> {
        ObjectBuilder::new()
            .schema_type(Type::String)
            .enum_values(Some(["retail", "market_maker", "admin"]))
            .description(Some(
                "The trading role: `retail`, `market_maker`, or `admin` (an operator; never \
                 the role of an API key).",
            ))
            .into()
    }
}

impl ToSchema for Role {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("AccountRole")
    }
}

/// A key scope, as tokens and keys carry it (`KeyScope` of
/// `xynthex-gateway`, `snake_case`).
pub(crate) struct Scope;

impl PartialSchema for Scope {
    fn schema() -> RefOr<Schema> {
        ObjectBuilder::new()
            .schema_type(Type::String)
            .enum_values(Some(["trade", "account"]))
            .description(Some(
                "What a key may do: `trade` (the REST, WebSocket, FIX and SBE APIs) or \
                 `account` (the account routes with the key as bearer).",
            ))
            .into()
    }
}

impl ToSchema for Scope {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("KeyScope")
    }
}

/// The answers, field by field: documentation types, never built (the
/// handlers write `serde_json::json!` objects of these shapes; the tests
/// check real answers against them).
#[allow(dead_code)] // documentation shapes: described by utoipa, never constructed
pub(crate) mod shapes {
    use utoipa::ToSchema;

    use super::Role;
    use crate::db::{ApiKeyRecord, UserKind};
    use crate::server::PublicEndpoints;

    /// An error answer.
    #[derive(ToSchema)]
    pub(crate) struct AuthError {
        /// A human readable message.
        #[schema(example = "not signed in")]
        error: String,
    }

    /// `GET /auth/health`.
    #[derive(ToSchema)]
    pub(crate) struct Health {
        /// Always `ok`.
        #[schema(example = "ok")]
        status: String,
    }

    /// `GET /auth/config`: what the web app offers and where the trading APIs are.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct PublicConfig {
        /// Google sign in is configured.
        google_enabled: bool,
        /// Temporary guest accounts are enabled.
        guest_enabled: bool,
        /// The REST and WebSocket origin, or empty for this origin.
        api_origin: String,
        /// The FIX 4.4 TLS endpoint, `host:port`.
        fix_endpoint: String,
        /// The SBE order entry TLS endpoint, `host:port`.
        sbe_oe_endpoint: String,
        /// The SBE market data TLS endpoint, `host:port`.
        sbe_md_endpoint: String,
    }

    /// The signed in account.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct UserView {
        /// The user's internal id.
        id: String,
        /// The trading account id, never reused.
        account_id: u32,
        /// The FIX `SenderCompID` of the account, `ACC` and the account id.
        #[schema(example = "ACC100000")]
        sender_comp_id: String,
        /// Google or guest.
        kind: UserKind,
        /// The verified email of a Google user.
        #[schema(required = true)]
        email: Option<String>,
        /// The display name.
        #[schema(required = true)]
        display_name: Option<String>,
        /// The trading role.
        role: Role,
        /// Cancel the account's orders when its session disconnects.
        cancel_on_disconnect: bool,
        /// The user may change the bot configuration.
        is_admin: bool,
        /// A guest's expiry, Unix seconds; `null` for a Google user.
        #[schema(required = true)]
        expires_at: Option<u64>,
    }

    /// `POST /auth/gateway-token`: a short lived token for the web app.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct GatewayToken {
        /// The Ed25519 signed bearer token (15 minutes).
        token: String,
        /// The trading account id.
        account_id: u32,
        /// The FIX `SenderCompID` of the account.
        sender_comp_id: String,
        /// The token's expiry, Unix seconds.
        expires_at: u64,
    }

    /// `GET /auth/api-keys`.
    #[derive(ToSchema)]
    pub(crate) struct ApiKeyList {
        /// The user's keys, revoked and expired ones included; never a token.
        keys: Vec<ApiKeyRecord>,
    }

    /// `POST /auth/api-keys`: the new key and its token, shown once.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct CreatedApiKey {
        /// The stored key.
        key: ApiKeyRecord,
        /// The API key itself: the bearer token of the REST, WebSocket, FIX and SBE
        /// APIs. Shown only in this answer.
        token: String,
        /// The FIX `SenderCompID` of the account.
        sender_comp_id: String,
        /// Where the trading APIs are.
        endpoints: PublicEndpoints,
        /// The key ends before the lifetime asked (`ttl_days`, or the
        /// default 90 days): above 365 days, past the expiry of the API key
        /// that minted it, or past a guest account's end. `key.expires_at`
        /// is the expiry it has.
        capped: bool,
    }

    /// `DELETE /auth/api-keys/{id}`.
    #[derive(ToSchema)]
    pub(crate) struct Revoked {
        /// Always `true`.
        revoked: bool,
    }

    /// `POST /auth/logout`.
    #[derive(ToSchema)]
    pub(crate) struct LoggedOut {
        /// Always `true`.
        ok: bool,
    }

    /// `POST /auth/deposit`.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct DepositAccepted {
        /// Always `true`: the venue took the adjustment.
        accepted: bool,
        /// The trading account id.
        account_id: u32,
        /// Cash deposited, quanta.
        cash: i64,
        /// Base deposited, quanta.
        base: i64,
    }
}
