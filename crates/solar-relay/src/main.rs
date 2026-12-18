#![forbid(unsafe_code)]

mod browser_stream;
mod config;
mod delivery;
mod pairing;
mod store;
#[cfg(test)]
mod tests;

use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, FromRequest, FromRequestParts, Query, Request, State},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{
            CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY,
            X_CONTENT_TYPE_OPTIONS,
        },
        request::Parts,
    },
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use qrcode::{QrCode, render::svg};
use rusqlite::Connection;
use serde::{Deserialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use solar_relay_protocol::{
    Ack, Claim, Envelope, HEADER_DEVICE, HEADER_NONCE, HEADER_SIGNATURE, HEADER_TIME, Inbox,
    MAX_ENVELOPE_BYTES, Membership, PublicDevice, REQUEST_CLOCK_SKEW_SECS, RequestAuth, Role,
    Roster,
};
use tokio::sync::Semaphore;

use config::{Config, token_matches};
use store::Store;

const MAX_INBOX_COUNT: u32 = 64;
const MAX_CONTROL_BODY: usize = 16 * 1024;
const MAX_MESSAGE_BODY: usize = MAX_ENVELOPE_BYTES;
const SETUP_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

type Result<T> = std::result::Result<T, RelayError>;

#[derive(Clone)]
struct AppState {
    config: Arc<Config>,
    store: Store,
    claim_digest: Option<[u8; 32]>,
    upload_slots: Arc<Semaphore>,
    signals: delivery::InboxSignals,
    streams: browser_stream::Streams,
}

#[derive(Debug)]
enum RelayError {
    Invalid(&'static str),
    Unauthorized,
    Forbidden,
    Conflict(&'static str),
    Missing(&'static str),
    Full(&'static str),
    RateLimited(&'static str),
    TooLarge,
    UploadTimeout,
    Storage(rusqlite::Error),
    Serialization(serde_json::Error),
    Worker(tokio::task::JoinError),
    Internal,
}

impl From<rusqlite::Error> for RelayError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage(error)
    }
}

impl From<tokio::task::JoinError> for RelayError {
    fn from(error: tokio::task::JoinError) -> Self {
        Self::Worker(error)
    }
}

impl IntoResponse for RelayError {
    fn into_response(self) -> Response {
        let (status, error) = match self {
            Self::Invalid(message) => (StatusCode::BAD_REQUEST, message),
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "Request authentication failed."),
            Self::Forbidden => (
                StatusCode::FORBIDDEN,
                "This device is not authorized for that Relay action.",
            ),
            Self::Conflict(message) => (StatusCode::CONFLICT, message),
            Self::Missing(message) => (StatusCode::NOT_FOUND, message),
            Self::Full(message) => (StatusCode::INSUFFICIENT_STORAGE, message),
            Self::RateLimited(message) => (StatusCode::TOO_MANY_REQUESTS, message),
            Self::TooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "Message exceeds the relay limit.",
            ),
            Self::UploadTimeout => (StatusCode::REQUEST_TIMEOUT, "Message upload took too long."),
            failure => {
                match failure {
                    Self::Storage(error) => {
                        eprintln!("Relay SQLite error {:?}", error.sqlite_error_code())
                    }
                    Self::Serialization(error) => {
                        eprintln!("Relay stored data error {:?}", error.classify())
                    }
                    Self::Worker(error) => {
                        eprintln!("Relay worker failed, panic={}", error.is_panic())
                    }
                    _ => eprintln!("Relay internal error"),
                }
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Relay could not complete the request.",
                )
            }
        };
        no_store((status, Json(serde_json::json!({ "error": error }))).into_response())
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let argument = std::env::args().nth(1);
    match argument.as_deref() {
        Some("--help" | "-h") => {
            println!("solar-relay [serve | claim-link]");
            return Ok(());
        }
        Some("serve" | "claim-link") | None => (),
        _ => anyhow::bail!("Unknown Solar Relay command"),
    }
    let config = Config::load()?;
    let store = Store::open(&config.data_dir)?;
    let claimed = store
        .transaction(|connection| Ok(store::owner(connection)?.is_some()))
        .await
        .map_err(|_| anyhow::anyhow!("read relay owner state"))?;
    if argument.as_deref() == Some("claim-link") {
        anyhow::ensure!(!claimed, "Relay already has an owner.");
        println!("{}", config.claim_link(&config.claim_token()?));
        return Ok(());
    }

    let claim_digest = if claimed {
        None
    } else {
        Some(Sha256::digest(config.claim_token()?.as_bytes()).into())
    };
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    let app = router(AppState {
        config: Arc::new(config),
        store,
        claim_digest,
        upload_slots: Arc::new(Semaphore::new(2)),
        signals: Default::default(),
        streams: Default::default(),
    });
    eprintln!("Solar Relay listening on {}", listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

fn router(state: AppState) -> Router {
    let message_upload = Router::new().route(
        "/v1/messages",
        post(send_message).layer(DefaultBodyLimit::max(MAX_MESSAGE_BODY)),
    );
    Router::new()
        .route("/", get(|| async { Redirect::temporary("setup") }))
        .route("/healthz", get(health))
        .route("/setup", get(setup))
        .route(
            "/setup.js",
            get(|| async {
                static_content("text/javascript; charset=utf-8", include_str!("setup.js"))
            }),
        )
        .route(
            "/setup.css",
            get(|| async { static_content("text/css; charset=utf-8", include_str!("setup.css")) }),
        )
        .route("/v1/setup/qr", post(setup_qr))
        .route("/v1/claim", post(claim))
        .merge(pairing::routes())
        .route("/v1/members", get(list_members).post(set_member))
        .route("/v2/members", get(list_delegated_members))
        .route("/v1/inbox", get(inbox))
        .route("/v2/inbox", get(delivery::receive))
        .route("/v1/browser-stream", get(browser_stream::connect))
        .route("/v1/ack", post(acknowledge))
        .layer(DefaultBodyLimit::max(MAX_CONTROL_BODY))
        .merge(message_upload)
        .with_state(state)
}

async fn health(State(state): State<AppState>) -> Result<Response> {
    state
        .store
        .transaction(|connection| {
            connection.query_row("SELECT EXISTS(SELECT 1 FROM owner)", [], |row| {
                row.get::<_, bool>(0)
            })?;
            Ok(())
        })
        .await?;
    Ok(no_store(
        Json(serde_json::json!({"status": "ok"})).into_response(),
    ))
}

async fn setup(State(state): State<AppState>) -> Result<Response> {
    let claimed = state
        .store
        .transaction(|connection| Ok(store::owner(connection)?.is_some()))
        .await?;
    let message = if claimed {
        "Enter this Relay URL in Solar. Confirm the matching pairing code on an already paired device."
    } else {
        "Open the private pairing link from your administrator to show the QR code."
    };
    let html = include_str!("setup.html")
        .replace("{{MESSAGE}}", message)
        .replace("{{CLAIMED}}", if claimed { "true" } else { "false" });
    Ok(secure_setup(Html(html).into_response()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupToken {
    token: String,
}

async fn setup_qr(State(state): State<AppState>, body: Bytes) -> Result<Response> {
    let claim: SetupToken = parse(&body)?;
    authorize_claim_token(&claim.token, state.claim_digest.as_ref())?;
    let claimed = state
        .store
        .transaction(|connection| Ok(store::owner(connection)?.is_some()))
        .await?;
    if claimed {
        return Err(RelayError::Conflict("Relay already has an owner."));
    }
    let link = state.config.claim_link(&claim.token);
    let qr = QrCode::new(link.as_bytes()).map_err(|_| RelayError::Internal)?;
    let image = qr
        .render::<svg::Color<'_>>()
        .min_dimensions(288, 288)
        .build();
    Ok(secure_setup(
        ([(CONTENT_TYPE, "image/svg+xml")], image).into_response(),
    ))
}

async fn claim(State(state): State<AppState>, body: Bytes) -> Result<StatusCode> {
    let request: Claim = parse(&body)?;
    authorize_claim_token(&request.token, state.claim_digest.as_ref())?;
    request
        .verify(&state.config.public_url)
        .map_err(|_| RelayError::Unauthorized)?;
    if request.device.role != Role::Owner {
        return Err(RelayError::Invalid(
            "Initial pairing requires an owner device.",
        ));
    }
    state
        .store
        .transaction(move |connection| store::claim(connection, &request.device))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_members(State(state): State<AppState>, signed: SignedRequest) -> Result<Response> {
    read_members(state, signed, false).await
}

async fn list_delegated_members(
    State(state): State<AppState>,
    signed: SignedRequest,
) -> Result<Response> {
    read_members(state, signed, true).await
}

async fn read_members(
    state: AppState,
    signed: SignedRequest,
    include_delegated: bool,
) -> Result<Response> {
    let config = state.config;
    let roster: Roster = state
        .store
        .transaction(move |connection| {
            signed.authorize(connection, &config.public_url, &[])?;
            let mut roster = store::roster(connection)?;
            if !include_delegated {
                roster.members.retain(|member| member.delegation.is_none());
            }
            Ok(roster)
        })
        .await?;
    Ok(no_store(Json(roster).into_response()))
}

async fn set_member(
    State(state): State<AppState>,
    signed: SignedRequest,
    body: Bytes,
) -> Result<StatusCode> {
    let config = state.config;
    state
        .store
        .transaction(move |connection| {
            let owner = signed.authorize_owner(connection, &config.public_url, &body)?;
            let certificate: Membership = parse(&body)?;
            certificate
                .verify(&owner, &config.public_url)
                .map_err(|_| RelayError::Invalid("Membership signature or identity is invalid."))?;
            if certificate.device.id == owner.id {
                return Err(RelayError::Invalid("The owner cannot be changed."));
            }
            store::update_member(connection, &certificate, config.devices)
        })
        .await?;
    state.signals.membership_changed();
    Ok(StatusCode::NO_CONTENT)
}

async fn send_message(
    State(state): State<AppState>,
    signed: SignedRequest,
    request: Request,
) -> Result<StatusCode> {
    // Check the sender before reading a large attachment. Check membership again when
    // committing the envelope so revocation also applies to requests already underway.
    let id = signed.credentials.device.clone();
    let member = state
        .store
        .transaction(move |connection| store::active_member(connection, &id))
        .await?;
    if member.is_none() {
        return Err(RelayError::Unauthorized);
    }
    let (_permit, body) = tokio::time::timeout(Duration::from_secs(90), async {
        let permit = state
            .upload_slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| RelayError::Internal)?;
        let bytes = Bytes::from_request(request, &state)
            .await
            .map_err(|error| {
                if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    RelayError::TooLarge
                } else {
                    RelayError::Invalid("Could not read the message upload.")
                }
            })?;
        Ok::<_, RelayError>((permit, bytes))
    })
    .await
    .map_err(|_| RelayError::UploadTimeout)??;
    let config = state.config;
    let recipient = state
        .store
        .transaction(move |connection| {
            let sender = signed.authorize(connection, &config.public_url, &body)?;
            let envelope: Envelope = parse(&body)?;
            envelope
                .verify(&sender, &config.public_url)
                .map_err(|_| RelayError::Invalid("Message envelope or signature is invalid."))?;
            store::insert_message(connection, &envelope, &config)?;
            Ok(envelope.to)
        })
        .await?;
    state.signals.notify(&recipient);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InboxQuery {
    limit: Option<u32>,
}

async fn inbox(
    State(state): State<AppState>,
    signed: SignedRequest,
    Query(query): Query<InboxQuery>,
) -> Result<Response> {
    let config = state.config;
    let limit = query.limit.unwrap_or(16);
    if limit == 0 || limit > MAX_INBOX_COUNT {
        return Err(RelayError::Invalid("Inbox limit must be between 1 and 64."));
    }
    let messages: Inbox = state
        .store
        .transaction(move |connection| {
            let device = signed.authorize(connection, &config.public_url, &[])?;
            store::inbox(connection, &device.id, limit, MAX_MESSAGE_BODY as u64)
        })
        .await?;
    Ok(no_store(Json(messages).into_response()))
}

async fn acknowledge(
    State(state): State<AppState>,
    signed: SignedRequest,
    body: Bytes,
) -> Result<StatusCode> {
    let config = state.config;
    state
        .store
        .transaction(move |connection| {
            let device = signed.authorize(connection, &config.public_url, &body)?;
            let ack: Ack = parse(&body)?;
            if ack.ids.len() > MAX_INBOX_COUNT as usize
                || ack.ids.iter().any(|id| id.len() != 36 || !id.is_ascii())
            {
                return Err(RelayError::Invalid(
                    "Use up to 64 message IDs per acknowledgement.",
                ));
            }
            store::acknowledge(connection, &device.id, &ack.ids)
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

struct SignedRequest {
    credentials: RequestAuth,
    method: String,
    path_and_query: String,
}

impl<S: Send + Sync> FromRequestParts<S> for SignedRequest {
    type Rejection = RelayError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self> {
        let header = |name| {
            parts
                .headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .filter(|value| !value.is_empty() && value.len() <= 128)
                .ok_or(RelayError::Unauthorized)
        };
        Ok(Self {
            credentials: RequestAuth {
                device: header(HEADER_DEVICE)?.to_owned(),
                time: header(HEADER_TIME)?
                    .parse()
                    .map_err(|_| RelayError::Unauthorized)?,
                nonce: header(HEADER_NONCE)?.to_owned(),
                signature: header(HEADER_SIGNATURE)?.to_owned(),
            },
            method: parts.method.as_str().to_owned(),
            path_and_query: parts
                .uri
                .path_and_query()
                .ok_or(RelayError::Unauthorized)?
                .as_str()
                .to_owned(),
        })
    }
}

impl SignedRequest {
    fn authorize(
        &self,
        connection: &Connection,
        audience: &str,
        body: &[u8],
    ) -> Result<PublicDevice> {
        let device = store::active_member(connection, &self.credentials.device)?
            .ok_or(RelayError::Unauthorized)?;
        self.authorize_device(connection, audience, body, &device, unix_time()?)?;
        Ok(device)
    }

    fn authorize_owner(
        &self,
        connection: &Connection,
        audience: &str,
        body: &[u8],
    ) -> Result<PublicDevice> {
        let device = self.authorize(connection, audience, body)?;
        if device.role != Role::Owner {
            return Err(RelayError::Forbidden);
        }
        Ok(device)
    }

    fn authorize_device(
        &self,
        connection: &Connection,
        audience: &str,
        body: &[u8],
        device: &PublicDevice,
        now: i64,
    ) -> Result<()> {
        self.credentials
            .verify(
                device,
                audience,
                &self.method,
                &self.path_and_query,
                body,
                now,
            )
            .map_err(|_| RelayError::Unauthorized)?;
        store::use_nonce(
            connection,
            &device.id,
            &self.credentials.nonce,
            self.credentials
                .time
                .saturating_add(REQUEST_CLOCK_SKEW_SECS as i64),
            now,
        )
    }
}

fn unix_time() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| RelayError::Internal)?
        .as_secs() as i64)
}

fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|_| RelayError::Invalid("Invalid JSON request."))
}

fn authorize_claim_token(token: &str, digest: Option<&[u8; 32]>) -> Result<()> {
    let digest = digest.ok_or(RelayError::Conflict("Relay already has an owner."))?;
    if token.len() > 128 || !token_matches(token, digest) {
        return Err(RelayError::Unauthorized);
    }
    Ok(())
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn secure_setup(response: Response) -> Response {
    let mut response = no_store(response);
    let headers: &mut HeaderMap = response.headers_mut();
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(SETUP_POLICY),
    );
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

fn static_content(content_type: &'static str, body: &'static str) -> Response {
    secure_setup(([(CONTENT_TYPE, content_type)], body).into_response())
}

async fn shutdown() {
    #[cfg(unix)]
    if let Ok(mut terminate) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = terminate.recv() => (),
            _ = tokio::signal::ctrl_c() => (),
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}
