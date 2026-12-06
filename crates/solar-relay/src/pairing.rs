use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use solar_relay_protocol::{
    Membership, PairingDiscovery, PairingRequest, PairingRequests, PairingResult, PairingStatus,
    valid_pairing_id,
};

use crate::{AppState, RelayError, Result, SignedRequest, no_store, parse, store, unix_time};

const MAX_PENDING: u32 = 32;
const MAX_RECENT: u32 = 128;
const MAX_ADMISSIONS_PER_MINUTE: u32 = 16;
const MISSING_REQUEST: &str = "Pairing request was not found or has expired.";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/pairing", get(discover))
        .route(
            "/v1/pairing/requests",
            get(list_pending).post(request_pairing),
        )
        .route("/v1/pairing/requests/{id}", get(poll))
        .route("/v1/pairing/requests/{id}/approve", post(approve))
        .route("/v1/pairing/requests/{id}/reject", post(reject))
}

async fn discover(State(state): State<AppState>) -> Result<Response> {
    let owner = state
        .store
        .transaction(|connection| store::owner(connection))
        .await?;
    Ok(no_store(
        Json(PairingDiscovery {
            public_url: state.config.public_url.clone(),
            owner,
        })
        .into_response(),
    ))
}

async fn request_pairing(
    State(state): State<AppState>,
    signed: SignedRequest,
    body: Bytes,
) -> Result<StatusCode> {
    let candidate: PairingRequest = parse(&body)?;
    let config = state.config;
    state
        .store
        .transaction(move |connection| {
            let owner = store::owner(connection)?.ok_or(RelayError::Conflict(
                "Initial pairing requires the relay administrator's private setup link.",
            ))?;
            let now = unix_time()?;
            signed.authorize_device(
                connection,
                &config.public_url,
                &body,
                &candidate.device,
                now,
            )?;
            candidate
                .verify(&owner, &config.public_url, now)
                .map_err(|_| {
                    RelayError::Invalid(
                        "Pairing request identity, signature, or expiry is invalid.",
                    )
                })?;
            prune(connection, now)?;
            add_request(connection, &candidate, now)
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_pending(State(state): State<AppState>, signed: SignedRequest) -> Result<Response> {
    let config = state.config;
    let requests = state.store.transaction(move |connection| {
        signed.authorize_owner(connection, &config.public_url, &[])?;
        prune(connection, unix_time()?)?;
        let mut query = connection.prepare(
            "SELECT request FROM pairing_requests WHERE status = 'pending' ORDER BY expires, id_hash",
        )?;
        let rows = query.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|encoded| store::decode(&encoded?)).collect::<Result<Vec<PairingRequest>>>()
    }).await?;
    Ok(no_store(Json(PairingRequests { requests }).into_response()))
}

async fn poll(
    State(state): State<AppState>,
    Path(id): Path<String>,
    signed: SignedRequest,
) -> Result<Response> {
    let config = state.config;
    let state = state
        .store
        .transaction(move |connection| {
            let now = unix_time()?;
            let stored = load(connection, &id, now)?;
            signed.authorize_device(
                connection,
                &config.public_url,
                &[],
                &stored.request.device,
                now,
            )?;
            let owner = store::owner(connection)?.ok_or(RelayError::Unauthorized)?;
            let mut result = PairingResult {
                owner,
                expires_at: stored.request.expires_at,
                status: stored.status,
                membership: stored.membership,
            };
            if result.status == PairingStatus::Approved
                && store::active_member(connection, &stored.request.device.id)?.is_none()
            {
                result.status = PairingStatus::Rejected;
                result.membership = None;
            }
            Ok(result)
        })
        .await?;
    Ok(no_store(Json(state).into_response()))
}

async fn approve(
    State(state): State<AppState>,
    Path(id): Path<String>,
    signed: SignedRequest,
    body: Bytes,
) -> Result<StatusCode> {
    let config = state.config;
    state
        .store
        .transaction(move |connection| {
            let owner = signed.authorize_owner(connection, &config.public_url, &body)?;
            let membership: Membership = parse(&body)?;
            let now = unix_time()?;
            let stored = load(connection, &id, now)?;
            if !membership.active || membership.device != stored.request.device {
                return Err(RelayError::Invalid(
                    "Membership must enable the requested device.",
                ));
            }
            membership
                .verify(&owner, &config.public_url)
                .map_err(|_| RelayError::Invalid("Membership signature or identity is invalid."))?;
            if stored.status == PairingStatus::Approved
                && stored.membership.as_ref() == Some(&membership)
            {
                return Ok(());
            }
            ensure_pending(&stored)?;
            stored
                .request
                .verify(&owner, &config.public_url, now)
                .map_err(|_| {
                    RelayError::Invalid(
                        "Pairing request identity, signature, or expiry is invalid.",
                    )
                })?;
            store::update_member(connection, &membership, config.devices)?;
            connection.execute(
            "UPDATE pairing_requests SET status = 'approved', membership = ?1 WHERE id_hash = ?2",
            params![store::encode(&membership)?, id_hash(&id)],
        )?;
            Ok(())
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn reject(
    State(state): State<AppState>,
    Path(id): Path<String>,
    signed: SignedRequest,
    body: Bytes,
) -> Result<StatusCode> {
    let config = state.config;
    state
        .store
        .transaction(move |connection| {
            signed.authorize_owner(connection, &config.public_url, &body)?;
            if !body.is_empty() {
                return Err(RelayError::Invalid(
                    "Pairing rejection requires an empty request body.",
                ));
            }
            let stored = load(connection, &id, unix_time()?)?;
            if stored.status == PairingStatus::Rejected {
                return Ok(());
            }
            ensure_pending(&stored)?;
            connection.execute(
                "UPDATE pairing_requests SET status = 'rejected' WHERE id_hash = ?1",
                [id_hash(&id)],
            )?;
            Ok(())
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

struct StoredPairing {
    request: PairingRequest,
    status: PairingStatus,
    membership: Option<Membership>,
}

fn id_hash(id: &str) -> [u8; 32] {
    Sha256::digest(id.as_bytes()).into()
}

fn prune(connection: &Connection, now: i64) -> Result<()> {
    connection.execute("DELETE FROM pairing_requests WHERE expires <= ?1", [now])?;
    Ok(())
}

fn add_request(connection: &Connection, request: &PairingRequest, now: i64) -> Result<()> {
    let encoded = store::encode(request)?;
    let existing: Option<String> = connection
        .query_row(
            "SELECT request FROM pairing_requests WHERE id_hash = ?1 OR device_id = ?2 LIMIT 1",
            params![id_hash(&request.id), request.device.id],
            |row| row.get(0),
        )
        .optional()?;
    if existing.as_deref() == Some(encoded.as_str()) {
        return Ok(());
    }
    if existing.is_some() || store::active_member(connection, &request.device.id)?.is_some() {
        return Err(RelayError::Conflict(
            "Device already has a pairing request or membership.",
        ));
    }
    let (pending, recent): (u32, u32) = connection.query_row(
        "SELECT COUNT(*) FILTER (WHERE status = 'pending'), COUNT(*) FROM pairing_requests",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if pending >= MAX_PENDING || recent >= MAX_RECENT {
        return Err(RelayError::RateLimited(
            "Too many pairing requests. Wait for an existing request to expire or be resolved.",
        ));
    }
    let minute = now.div_euclid(60);
    connection.execute("DELETE FROM pairing_admissions WHERE minute < ?1", [minute])?;
    let admitted = connection.execute(
        "INSERT INTO pairing_admissions (minute, count) VALUES (?1, 1)
         ON CONFLICT (minute) DO UPDATE SET count = count + 1 WHERE count < ?2",
        params![minute, MAX_ADMISSIONS_PER_MINUTE],
    )?;
    if admitted == 0 {
        return Err(RelayError::RateLimited(
            "Too many pairing attempts. Try again in a minute.",
        ));
    }
    connection.execute(
        "INSERT INTO pairing_requests (id_hash, device_id, expires, request) VALUES (?1, ?2, ?3, ?4)",
        params![id_hash(&request.id), request.device.id, request.expires_at, encoded],
    )?;
    Ok(())
}

fn load(connection: &Connection, id: &str, now: i64) -> Result<StoredPairing> {
    if !valid_pairing_id(id) {
        return Err(RelayError::Missing(MISSING_REQUEST));
    }
    let (encoded, state, membership): (String, String, Option<String>) = connection.query_row(
        "SELECT request, status, membership FROM pairing_requests WHERE id_hash = ?1 AND expires > ?2",
        params![id_hash(id), now],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional()?.ok_or(RelayError::Missing(MISSING_REQUEST))?;
    let status = match state.as_str() {
        "pending" => PairingStatus::Pending,
        "approved" => PairingStatus::Approved,
        "rejected" => PairingStatus::Rejected,
        _ => return Err(RelayError::Internal),
    };
    Ok(StoredPairing {
        request: store::decode(&encoded)?,
        status,
        membership: membership.as_deref().map(store::decode).transpose()?,
    })
}

fn ensure_pending(stored: &StoredPairing) -> Result<()> {
    if stored.status != PairingStatus::Pending {
        return Err(RelayError::Conflict(
            "Pairing request has already been resolved.",
        ));
    }
    Ok(())
}
