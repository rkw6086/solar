use axum::{
    Extension, Json, Router,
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
    PublicDevice, Role, valid_pairing_id,
};

use crate::{AppState, RelayError, Result, SignedRequest, no_store, parse, store, unix_time};

const MAX_PENDING: u32 = 32;
const MAX_RECENT: u32 = 128;
const MAX_ADMISSIONS_PER_MINUTE: u32 = 16;
const MISSING_REQUEST: &str = "Pairing request was not found or has expired.";

pub fn routes() -> Router<AppState> {
    versioned_routes("/v1/pairing", Protocol::Legacy)
        .merge(versioned_routes("/v2/pairing", Protocol::Delegation))
}

#[derive(Clone, Copy)]
enum Protocol {
    Legacy = 1,
    Delegation = 2,
}

fn versioned_routes(prefix: &str, protocol: Protocol) -> Router<AppState> {
    Router::new()
        .route(prefix, get(discover))
        .route(
            &format!("{prefix}/requests"),
            get(list_pending).post(request_pairing),
        )
        .route(&format!("{prefix}/requests/{{id}}"), get(poll))
        .route(&format!("{prefix}/requests/{{id}}/approve"), post(approve))
        .route(&format!("{prefix}/requests/{{id}}/reject"), post(reject))
        .layer(Extension(protocol))
}

impl Protocol {
    fn authorize_approver(
        self,
        signed: &SignedRequest,
        connection: &Connection,
        audience: &str,
        body: &[u8],
    ) -> Result<PublicDevice> {
        match self {
            Self::Legacy => signed.authorize_owner(connection, audience, body),
            Self::Delegation => {
                let device = signed.authorize(connection, audience, body)?;
                if device.role == Role::Sprite {
                    return Err(RelayError::Forbidden);
                }
                Ok(device)
            }
        }
    }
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
    Extension(protocol): Extension<Protocol>,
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
            add_request(connection, &candidate, now, protocol)
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_pending(
    State(state): State<AppState>,
    Extension(protocol): Extension<Protocol>,
    signed: SignedRequest,
) -> Result<Response> {
    let config = state.config;
    let requests = state.store.transaction(move |connection| {
        let approver = protocol.authorize_approver(&signed, connection, &config.public_url, &[])?;
        prune(connection, unix_time()?)?;
        let mut query = connection.prepare(
            "SELECT request FROM pairing_requests WHERE status = 'pending' AND (?1 OR protocol = 2) ORDER BY expires, id_hash",
        )?;
        let rows = query.query_map([approver.role == Role::Owner], |row| row.get::<_, String>(0))?;
        rows.map(|encoded| store::decode(&encoded?)).collect::<Result<Vec<PairingRequest>>>()
    }).await?;
    Ok(no_store(Json(PairingRequests { requests }).into_response()))
}

async fn poll(
    State(state): State<AppState>,
    Extension(protocol): Extension<Protocol>,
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
            if matches!(protocol, Protocol::Delegation)
                && stored.protocol == Protocol::Legacy as u8
                && stored.status == PairingStatus::Pending
            {
                connection.execute(
                    "UPDATE pairing_requests SET protocol = ?1 WHERE id_hash = ?2",
                    params![Protocol::Delegation as u8, id_hash(&id)],
                )?;
            }
            let owner = store::owner(connection)?.ok_or(RelayError::Unauthorized)?;
            let mut result = PairingResult {
                owner,
                expires_at: stored.request.expires_at,
                status: stored.status,
                membership: None,
                issuer_chain: Vec::new(),
            };
            if result.status == PairingStatus::Approved {
                let id = &stored.request.device.id;
                if store::active_member(connection, id)?.is_none() {
                    result.status = PairingStatus::Rejected;
                } else if let Some(member) = store::member_certificate(connection, id)? {
                    if member.delegation.is_some() {
                        if matches!(protocol, Protocol::Legacy) {
                            return Err(RelayError::Conflict(
                                "Use an updated Solar client to finish this pairing.",
                            ));
                        }
                        let roster = store::roster(connection)?;
                        result.issuer_chain = roster
                            .active_issuer_chain(&member)
                            .ok_or(RelayError::Forbidden)?;
                    }
                    result.membership = Some(member);
                } else {
                    return Err(RelayError::Internal);
                }
            }
            Ok(result)
        })
        .await?;
    Ok(no_store(Json(state).into_response()))
}

async fn approve(
    State(state): State<AppState>,
    Extension(protocol): Extension<Protocol>,
    Path(id): Path<String>,
    signed: SignedRequest,
    body: Bytes,
) -> Result<StatusCode> {
    let config = state.config;
    state
        .store
        .transaction(move |connection| {
            let approver =
                protocol.authorize_approver(&signed, connection, &config.public_url, &body)?;
            let owner = store::owner(connection)?.ok_or(RelayError::Unauthorized)?;
            let membership: Membership = parse(&body)?;
            let now = unix_time()?;
            let stored = load(connection, &id, now)?;
            if !membership.active || membership.device != stored.request.device {
                return Err(RelayError::Invalid(
                    "Membership must enable the requested device.",
                ));
            }
            if approver.role == Role::Owner {
                membership.verify(&owner, &config.public_url).map_err(|_| {
                    RelayError::Invalid("Membership signature or identity is invalid.")
                })?;
            } else {
                ensure_delegation_supported(&stored)?;
                let delegation = membership
                    .delegation
                    .as_ref()
                    .ok_or(RelayError::Forbidden)?;
                let issuer = store::member_certificate(connection, &approver.id)?
                    .ok_or(RelayError::Forbidden)?;
                if delegation.pairing_id != id || delegation.issuer_revision != issuer.revision {
                    return Err(RelayError::Forbidden);
                }
                membership
                    .verify_delegated(&owner, &approver, &config.public_url)
                    .map_err(|_| {
                        RelayError::Invalid("Membership signature or identity is invalid.")
                    })?;
            }
            if stored.status == PairingStatus::Approved
                && stored.membership.as_ref() == Some(&membership)
            {
                return Ok(());
            }
            ensure_pending(&stored)?;
            if approver.role != Role::Owner
                && store::member_certificate(connection, &membership.device.id)?.is_some()
            {
                return Err(RelayError::Forbidden);
            }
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
    state.signals.membership_changed();
    Ok(StatusCode::NO_CONTENT)
}

async fn reject(
    State(state): State<AppState>,
    Extension(protocol): Extension<Protocol>,
    Path(id): Path<String>,
    signed: SignedRequest,
    body: Bytes,
) -> Result<StatusCode> {
    let config = state.config;
    state
        .store
        .transaction(move |connection| {
            let approver =
                protocol.authorize_approver(&signed, connection, &config.public_url, &body)?;
            if !body.is_empty() {
                return Err(RelayError::Invalid(
                    "Pairing rejection requires an empty request body.",
                ));
            }
            let stored = load(connection, &id, unix_time()?)?;
            if approver.role != Role::Owner {
                ensure_delegation_supported(&stored)?;
            }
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
    protocol: u8,
}

fn id_hash(id: &str) -> [u8; 32] {
    Sha256::digest(id.as_bytes()).into()
}

fn prune(connection: &Connection, now: i64) -> Result<()> {
    connection.execute("DELETE FROM pairing_requests WHERE expires <= ?1", [now])?;
    Ok(())
}

fn add_request(
    connection: &Connection,
    request: &PairingRequest,
    now: i64,
    protocol: Protocol,
) -> Result<()> {
    let encoded = store::encode(request)?;
    let existing: Option<String> = connection
        .query_row(
            "SELECT request FROM pairing_requests WHERE id_hash = ?1 OR device_id = ?2 LIMIT 1",
            params![id_hash(&request.id), request.device.id],
            |row| row.get(0),
        )
        .optional()?;
    if existing.as_deref() == Some(encoded.as_str()) {
        connection.execute(
            "UPDATE pairing_requests SET protocol = MAX(protocol, ?1) WHERE id_hash = ?2 AND status = 'pending'",
            params![protocol as u8, id_hash(&request.id)],
        )?;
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
        "INSERT INTO pairing_requests (id_hash, device_id, expires, request, protocol) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id_hash(&request.id), request.device.id, request.expires_at, encoded, protocol as u8],
    )?;
    Ok(())
}

fn load(connection: &Connection, id: &str, now: i64) -> Result<StoredPairing> {
    if !valid_pairing_id(id) {
        return Err(RelayError::Missing(MISSING_REQUEST));
    }
    let (encoded, state, membership, protocol): (String, String, Option<String>, u8) = connection.query_row(
        "SELECT request, status, membership, protocol FROM pairing_requests WHERE id_hash = ?1 AND expires > ?2",
        params![id_hash(id), now],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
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
        protocol,
    })
}

fn ensure_delegation_supported(stored: &StoredPairing) -> Result<()> {
    if stored.protocol != Protocol::Delegation as u8 {
        return Err(RelayError::Forbidden);
    }
    Ok(())
}

fn ensure_pending(stored: &StoredPairing) -> Result<()> {
    if stored.status != PairingStatus::Pending {
        return Err(RelayError::Conflict(
            "Pairing request has already been resolved.",
        ));
    }
    Ok(())
}
