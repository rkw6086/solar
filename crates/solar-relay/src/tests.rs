use std::path::Path;

use axum::body::{Body, to_bytes};
use serde::{Serialize, de::DeserializeOwned};
use solar_relay_protocol::{
    Identity, PAIRING_REQUEST_TTL_SECS, PairingDiscovery, PairingRequests, PairingResult,
    PairingStatus, Payload, Role,
};
use tower::ServiceExt;

use super::*;

const AUDIENCE: &str = "https://solar.example.test";
const TOKEN: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

async fn test_relay(path: &Path) -> Router {
    test_relay_with_signals(path, Default::default()).await
}

async fn test_relay_with_signals(path: &Path, signals: delivery::InboxSignals) -> Router {
    let store = Store::open(path).unwrap();
    let claimed = store
        .transaction(|connection| Ok(store::owner(connection)?.is_some()))
        .await
        .unwrap();
    router(AppState {
        config: Arc::new(Config {
            listen: "127.0.0.1:0".parse().unwrap(),
            public_url: AUDIENCE.into(),
            data_dir: path.into(),
            inbox_messages: 8,
            inbox_bytes: (MAX_MESSAGE_BODY as u64) * 2,
            devices: 8,
        }),
        store,
        claim_digest: (!claimed).then(|| Sha256::digest(TOKEN.as_bytes()).into()),
        upload_slots: Arc::new(Semaphore::new(2)),
        signals,
        streams: Default::default(),
    })
}

#[tokio::test]
async fn waiting_inbox_delivers_on_commit_and_rechecks_membership_on_wake() {
    use solar_relay_protocol::InboxBatch;
    let directory = tempfile::tempdir().unwrap();
    let signals = delivery::InboxSignals::default();
    let relay = test_relay_with_signals(directory.path(), signals.clone()).await;
    let owner = Identity::generate(Role::Owner);
    let client = Identity::generate(Role::Client);
    let claim = json(&owner.claim(TOKEN.into(), AUDIENCE).unwrap());
    assert_eq!(
        call(&relay, "POST", "/v1/claim", claim, None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let path = "/v2/inbox?limit=16&waitMs=5000";
    assert_eq!(
        signed_call(&relay, &client, "GET", path, vec![])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let grant = |active, revision| {
        json(
            &owner
                .membership(client.public().clone(), active, revision, AUDIENCE)
                .unwrap(),
        )
    };
    assert_eq!(
        signed_call(&relay, &owner, "POST", "/v1/members", grant(true, 1))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let empty: InboxBatch = read(
        signed_call(
            &relay,
            &client,
            "GET",
            "/v2/inbox?limit=16&waitMs=5",
            vec![],
        )
        .await,
    )
    .await;
    assert!(empty.messages.is_empty() && empty.roster.is_none());
    assert_eq!(signals.waiting(&client.public().id), 0);
    assert_eq!(
        signed_call(
            &relay,
            &client,
            "GET",
            "/v2/inbox?limit=16&waitMs=5001",
            vec![]
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let listen = || {
        let auth = sign(&client, "GET", path, &[]);
        let router = relay.clone();
        tokio::spawn(async move { call(&router, "GET", path, vec![], Some(&auth)).await })
    };
    let waiters = |count| {
        let signals = &signals;
        let recipient = &client.public().id;
        tokio::time::timeout(Duration::from_secs(2), async move {
            while signals.waiting(recipient) != count {
                tokio::task::yield_now().await;
            }
        })
    };
    let pending = listen();
    waiters(1).await.unwrap();
    let envelope = owner
        .seal(client.public(), AUDIENCE, &Payload::Ping)
        .unwrap();
    let post = signed_call(&relay, &owner, "POST", "/v1/messages", json(&envelope));
    let (sent, response) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(post, pending)
    })
    .await
    .unwrap();
    assert_eq!(sent.status(), StatusCode::NO_CONTENT);
    let response = response.unwrap();
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    let mail: InboxBatch = read(response).await;
    assert_eq!(mail.messages, vec![envelope.clone()]);
    let roster = mail.roster.unwrap();
    roster.verify(owner.public(), AUDIENCE).unwrap();
    assert_eq!(
        roster.active_device(&client.public().id),
        Some(client.public())
    );
    // The same signed GET cannot be replayed. A fresh GET still sees the
    // queued envelope, even after cancellation, until the recipient ACKs it.
    let auth = sign(&client, "GET", path, &[]);
    let again: InboxBatch = read(call(&relay, "GET", path, vec![], Some(&auth)).await).await;
    assert_eq!(again.messages, mail.messages);
    assert_eq!(
        call(&relay, "GET", path, vec![], Some(&auth))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let ack = json(&Ack {
        ids: vec![envelope.id],
    });
    assert_eq!(
        signed_call(&relay, &client, "POST", "/v1/ack", ack)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );

    let cancelled = listen();
    waiters(1).await.unwrap();
    let pending = listen();
    waiters(2).await.unwrap();
    assert_eq!(
        signed_call(&relay, &client, "GET", path, vec![])
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    cancelled.abort();
    assert!(cancelled.await.is_err());
    // Cancellation during the blocking transaction releases its subscription
    // as soon as the transaction returns.
    waiters(1).await.unwrap();
    let revoke = signed_call(&relay, &owner, "POST", "/v1/members", grant(false, 2));
    let (revoked, response) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(revoke, pending)
    })
    .await
    .unwrap();
    assert_eq!(revoked.status(), StatusCode::NO_CONTENT);
    assert_eq!(response.unwrap().status(), StatusCode::UNAUTHORIZED);
}

fn json(value: &impl Serialize) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

async fn read<T: DeserializeOwned>(response: Response) -> T {
    let bytes = to_bytes(response.into_body(), MAX_MESSAGE_BODY + 4096)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn call(
    relay: &Router,
    method: &str,
    path: &str,
    body: Vec<u8>,
    auth: Option<&RequestAuth>,
) -> Response {
    let mut request = axum::http::Request::builder().method(method).uri(path);
    if let Some(auth) = auth {
        request = request
            .header(HEADER_DEVICE, &auth.device)
            .header(HEADER_TIME, auth.time)
            .header(HEADER_NONCE, &auth.nonce)
            .header(HEADER_SIGNATURE, &auth.signature);
    }
    relay
        .clone()
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap()
}

fn sign(identity: &Identity, method: &str, path: &str, body: &[u8]) -> RequestAuth {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    identity.authorize(AUDIENCE, method, path, body, time)
}

async fn signed_call(
    relay: &Router,
    identity: &Identity,
    method: &str,
    path: &str,
    body: Vec<u8>,
) -> Response {
    let auth = sign(identity, method, path, &body);
    call(relay, method, path, body, Some(&auth)).await
}

#[tokio::test]
async fn setup_qr_is_private_and_owner_is_permanent() {
    let directory = tempfile::tempdir().unwrap();
    let relay = test_relay(directory.path()).await;
    let page = call(&relay, "GET", "/setup", vec![], None).await;
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(page.headers()[CACHE_CONTROL], "no-store");
    let html = to_bytes(page.into_body(), MAX_CONTROL_BODY).await.unwrap();
    assert!(!String::from_utf8_lossy(&html).contains(TOKEN));

    let wrong_qr = json(&serde_json::json!({"token": "bad"}));
    assert_eq!(
        call(&relay, "POST", "/v1/setup/qr", wrong_qr, None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let valid_qr = json(&serde_json::json!({"token": TOKEN}));
    let qr = call(&relay, "POST", "/v1/setup/qr", valid_qr.clone(), None).await;
    assert_eq!(qr.status(), StatusCode::OK);
    assert_eq!(qr.headers()[CONTENT_TYPE], "image/svg+xml");
    assert_eq!(qr.headers()[CACHE_CONTROL], "no-store");

    let owner = Identity::generate(Role::Owner);
    let outsider = Identity::generate(Role::Owner);
    let owner_claim = json(&owner.claim(TOKEN.to_owned(), AUDIENCE).unwrap());
    let outsider_claim = json(&outsider.claim(TOKEN.to_owned(), AUDIENCE).unwrap());
    let wrong_claim = json(&owner.claim("B".repeat(TOKEN.len()), AUDIENCE).unwrap());
    assert_eq!(
        call(&relay, "POST", "/v1/claim", wrong_claim, None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&relay, "POST", "/v1/claim", owner_claim, None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(&relay, "POST", "/v1/claim", outsider_claim.clone(), None)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(&relay, "POST", "/v1/setup/qr", valid_qr, None)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(&relay, "GET", "/v1/members", vec![], None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    drop(relay);
    let relay = test_relay(directory.path()).await;
    assert_eq!(
        call(&relay, "POST", "/v1/claim", outsider_claim, None)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let roster: Roster =
        read(signed_call(&relay, &owner, "GET", "/v1/members", vec![]).await).await;
    assert_eq!(&roster.owner, owner.public());
}

#[tokio::test]
async fn mailbox_survives_restart_and_acknowledgement_blocks_redelivery() {
    let directory = tempfile::tempdir().unwrap();
    let relay = test_relay(directory.path()).await;
    let owner = Identity::generate(Role::Owner);
    let orbit = Identity::generate(Role::Orbit);
    let owner_claim = json(&owner.claim(TOKEN.to_owned(), AUDIENCE).unwrap());
    assert_eq!(
        call(&relay, "POST", "/v1/claim", owner_claim, None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let active = json(
        &owner
            .membership(orbit.public().clone(), true, 1, AUDIENCE)
            .unwrap(),
    );
    assert_eq!(
        signed_call(&relay, &owner, "POST", "/v1/members", active.clone())
            .await
            .status(),
        StatusCode::NO_CONTENT
    );

    let revoke = json(
        &owner
            .membership(orbit.public().clone(), false, 2, AUDIENCE)
            .unwrap(),
    );
    assert_eq!(
        signed_call(&relay, &orbit, "POST", "/v1/members", revoke.clone())
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let envelope = owner
        .seal(orbit.public(), AUDIENCE, &Payload::Ping)
        .unwrap();
    let send = json(&envelope);
    let auth = sign(&owner, "POST", "/v1/messages", &send);
    assert_eq!(
        call(&relay, "POST", "/v1/messages", send.clone(), Some(&auth))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let ack = json(&Ack {
        ids: vec![envelope.id.clone()],
    });
    assert_eq!(
        signed_call(&relay, &owner, "POST", "/v1/ack", ack.clone())
            .await
            .status(),
        StatusCode::NO_CONTENT
    );

    drop(relay);
    let relay = test_relay(directory.path()).await;
    assert_eq!(
        call(&relay, "POST", "/v1/messages", send.clone(), Some(&auth))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let path = "/v1/inbox?limit=2";
    let list_auth = sign(&orbit, "GET", path, &[]);
    assert_eq!(
        call(&relay, "GET", "/v1/inbox?limit=3", vec![], Some(&list_auth))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let inbox: Inbox = read(call(&relay, "GET", path, vec![], Some(&list_auth)).await).await;
    assert_eq!(&inbox.messages, &[envelope]);
    assert_eq!(
        orbit
            .open(&inbox.messages[0], owner.public(), AUDIENCE)
            .unwrap(),
        Payload::Ping
    );

    assert_eq!(
        signed_call(&relay, &orbit, "POST", "/v1/ack", ack)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        signed_call(&relay, &owner, "POST", "/v1/messages", send)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let inbox: Inbox = read(signed_call(&relay, &orbit, "GET", path, vec![]).await).await;
    assert!(inbox.messages.is_empty());

    assert_eq!(
        signed_call(&relay, &owner, "POST", "/v1/members", revoke)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        signed_call(&relay, &owner, "POST", "/v1/members", active)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        signed_call(&relay, &orbit, "GET", path, vec![])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn message_uploads_can_exceed_the_control_request_limit() {
    let directory = tempfile::tempdir().unwrap();
    let relay = test_relay(directory.path()).await;
    let owner = Identity::generate(Role::Owner);
    let owner_claim = json(&owner.claim(TOKEN.to_owned(), AUDIENCE).unwrap());
    assert_eq!(
        call(&relay, "POST", "/v1/claim", owner_claim, None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let file = Payload::File {
        request_id: None,
        name: "sample.bin".to_owned(),
        data: "A".repeat(3 * 1024 * 1024),
    };
    let envelope = owner.seal(owner.public(), AUDIENCE, &file).unwrap();
    let body = json(&envelope);
    assert!(body.len() > 2 * 1024 * 1024 && body.len() < MAX_MESSAGE_BODY);
    assert_eq!(
        signed_call(&relay, &owner, "POST", "/v1/messages", body)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn plain_url_pairing_requires_an_owner_and_owner_approval() {
    const REQUESTS: &str = "/v1/pairing/requests";
    let directory = tempfile::tempdir().unwrap();
    let relay = test_relay(directory.path()).await;
    let owner = Identity::generate(Role::Owner);
    let applicant = Identity::generate(Role::Client);
    let outsider = Identity::generate(Role::Client);
    let new_request = applicant
        .pairing_request(&owner.public().id, AUDIENCE, unix_time().unwrap())
        .unwrap();
    let request_body = json(&new_request);

    let discovery: PairingDiscovery =
        read(call(&relay, "GET", "/v1/pairing", vec![], None).await).await;
    assert_eq!(discovery.public_url, AUDIENCE);
    assert!(discovery.owner.is_none());
    assert_eq!(
        signed_call(&relay, &applicant, "POST", REQUESTS, request_body.clone())
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let owner_claim = json(&owner.claim(TOKEN.to_owned(), AUDIENCE).unwrap());
    assert_eq!(
        call(&relay, "POST", "/v1/claim", owner_claim, None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let discovery: PairingDiscovery =
        read(call(&relay, "GET", "/v1/pairing", vec![], None).await).await;
    assert_eq!(discovery.owner.as_ref(), Some(owner.public()));

    let expired = applicant
        .pairing_request(
            &owner.public().id,
            AUDIENCE,
            unix_time().unwrap() - PAIRING_REQUEST_TTL_SECS,
        )
        .unwrap();
    assert_eq!(
        signed_call(&relay, &applicant, "POST", REQUESTS, json(&expired))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        signed_call(&relay, &outsider, "POST", REQUESTS, request_body.clone())
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        signed_call(&relay, &applicant, "POST", REQUESTS, request_body.clone())
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        signed_call(&relay, &applicant, "POST", REQUESTS, request_body)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let duplicate = applicant
        .pairing_request(&owner.public().id, AUDIENCE, unix_time().unwrap())
        .unwrap();
    assert_eq!(
        signed_call(&relay, &applicant, "POST", REQUESTS, json(&duplicate))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        signed_call(&relay, &applicant, "GET", "/v1/members", vec![])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let poll = format!("{REQUESTS}/{}", new_request.id);
    let approve = format!("{poll}/approve");
    assert_eq!(
        signed_call(&relay, &outsider, "GET", &poll, vec![])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let pending: PairingResult =
        read(signed_call(&relay, &applicant, "GET", &poll, vec![]).await).await;
    assert_eq!(pending.status, PairingStatus::Pending);
    assert!(
        pending
            .verify(&new_request, owner.public(), AUDIENCE, unix_time().unwrap())
            .unwrap()
            .is_none()
    );

    drop(relay);
    let relay = test_relay(directory.path()).await;
    let requests: PairingRequests =
        read(signed_call(&relay, &owner, "GET", REQUESTS, vec![]).await).await;
    assert_eq!(requests.requests, vec![new_request.clone()]);
    let wrong_cert = owner
        .membership(outsider.public().clone(), true, 1, AUDIENCE)
        .unwrap();
    assert_eq!(
        signed_call(&relay, &owner, "POST", &approve, json(&wrong_cert))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let cert = owner
        .membership(applicant.public().clone(), true, 1, AUDIENCE)
        .unwrap();
    assert_eq!(
        signed_call(&relay, &owner, "POST", &approve, json(&cert))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        signed_call(&relay, &applicant, "GET", REQUESTS, vec![])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let approved: PairingResult =
        read(signed_call(&relay, &applicant, "GET", &poll, vec![]).await).await;
    assert_eq!(approved.status, PairingStatus::Approved);
    assert_eq!(
        approved
            .verify(&new_request, owner.public(), AUDIENCE, unix_time().unwrap())
            .unwrap(),
        Some(&cert)
    );
    let roster: Roster =
        read(signed_call(&relay, &applicant, "GET", "/v1/members", vec![]).await).await;
    assert_eq!(roster.members, vec![cert]);
}

#[tokio::test]
async fn approved_user_devices_can_pair_others_but_cannot_override_revocation() {
    const LEGACY: &str = "/v1/pairing/requests";
    const REQUESTS: &str = "/v2/pairing/requests";
    const MEMBERS: &str = "/v1/members";
    let directory = tempfile::tempdir().unwrap();
    let relay = test_relay(directory.path()).await;
    let owner = Identity::generate(Role::Owner);
    let approver = Identity::generate(Role::Client);
    let applicant = Identity::generate(Role::Client);
    let unrelated = Identity::generate(Role::Client);
    let orbit = Identity::generate(Role::Orbit);
    let claim = owner.claim(TOKEN.to_owned(), AUDIENCE).unwrap();
    assert_eq!(
        call(&relay, "POST", "/v1/claim", json(&claim), None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let grant = owner
        .membership(approver.public().clone(), true, 1, AUDIENCE)
        .unwrap();
    for certificate in [
        grant.clone(),
        owner
            .membership(orbit.public().clone(), true, 1, AUDIENCE)
            .unwrap(),
    ] {
        assert_eq!(
            signed_call(&relay, &owner, "POST", MEMBERS, json(&certificate))
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
    }
    assert_eq!(
        signed_call(&relay, &orbit, "GET", REQUESTS, vec![])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        signed_call(&relay, &unrelated, "GET", REQUESTS, vec![])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let now = unix_time().unwrap();
    let pairing = applicant
        .pairing_request(&owner.public().id, AUDIENCE, now)
        .unwrap();
    let certificate = approver
        .delegated_membership(owner.public(), &grant, &pairing, AUDIENCE, now)
        .unwrap();
    let poll = format!("{REQUESTS}/{}", pairing.id);
    let approve = format!("{poll}/approve");
    assert_eq!(
        signed_call(&relay, &applicant, "POST", LEGACY, json(&pairing))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let pending: PairingRequests =
        read(signed_call(&relay, &approver, "GET", REQUESTS, vec![]).await).await;
    assert!(pending.requests.is_empty());
    let legacy_pending: PairingRequests =
        read(signed_call(&relay, &owner, "GET", LEGACY, vec![]).await).await;
    assert_eq!(legacy_pending.requests, vec![pairing.clone()]);
    let refusal = signed_call(&relay, &approver, "POST", &approve, json(&certificate)).await;
    assert_eq!(refusal.status(), StatusCode::FORBIDDEN);

    // Retrying the same saved request with v2 upgrades the applicant’s capabilities.
    assert_eq!(
        signed_call(&relay, &applicant, "POST", REQUESTS, json(&pairing))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let pending: PairingRequests =
        read(signed_call(&relay, &approver, "GET", REQUESTS, vec![]).await).await;
    assert_eq!(pending.requests, vec![pairing.clone()]);
    assert_eq!(
        signed_call(&relay, &approver, "POST", MEMBERS, json(&certificate))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        signed_call(&relay, &owner, "POST", MEMBERS, json(&certificate))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let legacy_approve = format!("{LEGACY}/{}/approve", pairing.id);
    assert_eq!(
        signed_call(
            &relay,
            &approver,
            "POST",
            &legacy_approve,
            json(&certificate)
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        signed_call(&relay, &approver, "POST", &approve, json(&certificate))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let approved: PairingResult =
        read(signed_call(&relay, &applicant, "GET", &poll, vec![]).await).await;
    assert_eq!(
        approved
            .verify(&pairing, owner.public(), AUDIENCE, now)
            .unwrap(),
        Some(&certificate)
    );
    let legacy_roster: Roster =
        read(signed_call(&relay, &owner, "GET", MEMBERS, vec![]).await).await;
    assert!(
        legacy_roster
            .active_device(&applicant.public().id)
            .is_none()
    );
    let roster: Roster =
        read(signed_call(&relay, &applicant, "GET", "/v2/members", vec![]).await).await;
    roster.verify(owner.public(), AUDIENCE).unwrap();
    assert_eq!(
        roster.active_device(&applicant.public().id),
        Some(applicant.public())
    );

    let next = unrelated
        .pairing_request(&owner.public().id, AUDIENCE, now)
        .unwrap();
    let next_certificate = applicant
        .delegated_membership(owner.public(), &certificate, &next, AUDIENCE, now)
        .unwrap();
    assert_eq!(
        signed_call(&relay, &unrelated, "POST", REQUESTS, json(&next))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let revocation = owner
        .membership(approver.public().clone(), false, 2, AUDIENCE)
        .unwrap();
    assert_eq!(
        signed_call(&relay, &owner, "POST", MEMBERS, json(&revocation))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let next_approve = format!("{REQUESTS}/{}/approve", next.id);
    assert_eq!(
        signed_call(
            &relay,
            &applicant,
            "POST",
            &next_approve,
            json(&next_certificate)
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    let rejected: PairingResult =
        read(signed_call(&relay, &applicant, "GET", &poll, vec![]).await).await;
    assert_eq!(rejected.status, PairingStatus::Rejected);

    let direct_revocation = owner
        .membership(applicant.public().clone(), false, 2, AUDIENCE)
        .unwrap();
    assert_eq!(
        signed_call(&relay, &owner, "POST", MEMBERS, json(&direct_revocation))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let legacy_roster: Roster =
        read(signed_call(&relay, &owner, "GET", MEMBERS, vec![]).await).await;
    legacy_roster.verify(owner.public(), AUDIENCE).unwrap();
    assert!(legacy_roster.members.contains(&direct_revocation));
    assert!(
        legacy_roster
            .active_device(&applicant.public().id)
            .is_none()
    );
}

#[tokio::test]
async fn pairing_schema_upgrade_preserves_existing_requests() {
    let directory = tempfile::tempdir().unwrap();
    {
        let legacy = rusqlite::Connection::open(directory.path().join("relay.sqlite3")).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE pairing_requests (
                id_hash BLOB PRIMARY KEY,
                device_id TEXT NOT NULL UNIQUE,
                expires INTEGER NOT NULL,
                request TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                membership TEXT
             ) STRICT;
             INSERT INTO pairing_requests (id_hash, device_id, expires, request)
             VALUES (x'01', 'existing-device', 1400000000, '{}');",
            )
            .unwrap();
    }
    for _ in 0..2 {
        let store = Store::open(directory.path()).unwrap();
        let persisted = store
            .transaction(|connection| {
                Ok(connection.query_row(
                    "SELECT device_id, status, protocol FROM pairing_requests",
                    [],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, u8>(2)?,
                        ))
                    },
                )?)
            })
            .await
            .unwrap();
        assert_eq!(persisted, ("existing-device".into(), "pending".into(), 1));
    }
}

#[tokio::test]
async fn browser_stream_pairs_only_the_signed_peers_and_closes_on_revocation() {
    use solar_relay_client::{MAX_BROWSER_FRAME, Relay, RelayStatus};
    use tokio::time::timeout;

    let directory = tempfile::tempdir().unwrap();
    let relay = test_relay(directory.path()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, relay).await.unwrap() });
    let device = |role| {
        Relay::new(
            Identity::generate(role),
            AUDIENCE.into(),
            Some(&local),
            true,
        )
        .unwrap()
    };
    let owner = device(Role::Owner);
    let client = device(Role::Client);
    let other = device(Role::Client);
    let orbit = device(Role::Orbit);
    let a = &owner.identity.public().id;
    let b = &client.identity.public().id;
    let session = || uuid::Uuid::new_v4().to_string();
    let id = session();

    owner.claim(TOKEN.into()).await.unwrap();
    let unauthorized = client.connect_browser_stream(a, &id).await.err().unwrap();
    assert_eq!(
        unauthorized.downcast_ref::<RelayStatus>().unwrap().0,
        StatusCode::UNAUTHORIZED
    );
    for member in [&client, &other, &orbit] {
        let grant = owner
            .identity
            .membership(member.identity.public().clone(), true, 1, AUDIENCE)
            .unwrap();
        owner.post("/v1/members", &grant).await.unwrap();
    }
    assert!(owner.connect_browser_stream(a, &id).await.is_err());
    assert!(
        client
            .connect_browser_stream(a, "not-a-session")
            .await
            .is_err()
    );
    assert!(
        owner
            .connect_browser_stream(&orbit.identity.public().id, &id)
            .await
            .is_err()
    );
    assert!(orbit.connect_browser_stream(a, &id).await.is_err());

    // An unrelated paired client cannot claim the second endpoint. A
    // single encrypted frame may arrive before the expected device joins.
    let mut left = owner.connect_browser_stream(b, &id).await.unwrap();
    let first = json(
        &owner
            .identity
            .seal(client.identity.public(), AUDIENCE, &Payload::Ping)
            .unwrap(),
    );
    left.send(first.clone()).await.unwrap();
    assert!(other.connect_browser_stream(a, &id).await.is_err());
    assert!(
        client
            .connect_browser_stream(&other.identity.public().id, &id)
            .await
            .is_err()
    );
    let (mut tx, mut rx) = client.connect_browser_stream(a, &id).await.unwrap().split();
    assert!(client.connect_browser_stream(a, &id).await.is_err());
    assert_eq!(
        timeout(Duration::from_secs(3), rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        first
    );
    assert!(tx.send(vec![0; MAX_BROWSER_FRAME + 1]).await.is_err());
    let bytes = vec![0xa5; MAX_BROWSER_FRAME];
    tx.send(bytes.clone()).await.unwrap();
    assert_eq!(
        timeout(Duration::from_secs(3), left.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        bytes
    );
    tx.close().await.unwrap();
    assert!(!matches!(
        timeout(Duration::from_secs(3), left.recv()).await.unwrap(),
        Ok(Some(_))
    ));
    assert!(owner.connect_browser_stream(b, &id).await.is_err());

    let id = session();
    let mut left = owner.connect_browser_stream(b, &id).await.unwrap();
    let mut right = client.connect_browser_stream(a, &id).await.unwrap();
    let mut pending = owner.connect_browser_stream(b, &session()).await.unwrap();
    let revoke = owner
        .identity
        .membership(client.identity.public().clone(), false, 2, AUDIENCE)
        .unwrap();
    owner.post("/v1/members", &revoke).await.unwrap();
    for endpoint in [&mut left, &mut right, &mut pending] {
        assert!(!matches!(
            timeout(Duration::from_secs(3), endpoint.recv())
                .await
                .unwrap(),
            Ok(Some(_))
        ));
    }
    assert!(owner.connect_browser_stream(b, &session()).await.is_err());
    assert!(owner.inbox().await.unwrap().is_empty());
    server.abort();
}

#[tokio::test]
async fn mcp_agent_can_pair_but_cannot_approve_devices_or_open_browser_streams() {
    let directory = tempfile::tempdir().unwrap();
    let relay = test_relay(directory.path()).await;
    let owner = Identity::generate(Role::Owner);
    let agent = Identity::generate(Role::Agent);
    assert_eq!(
        call(
            &relay,
            "POST",
            "/v1/claim",
            json(&owner.claim(TOKEN.to_owned(), AUDIENCE).unwrap()),
            None
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    let request = agent
        .pairing_request(&owner.public().id, AUDIENCE, unix_time().unwrap())
        .unwrap();
    assert_eq!(
        signed_call(
            &relay,
            &agent,
            "POST",
            "/v2/pairing/requests",
            json(&request)
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    let membership = owner
        .membership(agent.public().clone(), true, 1, AUDIENCE)
        .unwrap();
    assert_eq!(
        signed_call(
            &relay,
            &owner,
            "POST",
            &format!("/v2/pairing/requests/{}/approve", request.id),
            json(&membership)
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        signed_call(&relay, &agent, "GET", "/v2/pairing/requests", vec![])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let applicant = Identity::generate(Role::Client);
    let pairing = applicant
        .pairing_request(&owner.public().id, AUDIENCE, unix_time().unwrap())
        .unwrap();
    assert_eq!(
        signed_call(
            &relay,
            &applicant,
            "POST",
            "/v2/pairing/requests",
            json(&pairing)
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        signed_call(
            &relay,
            &agent,
            "POST",
            &format!("/v2/pairing/requests/{}/approve", pairing.id),
            json(
                &owner
                    .membership(applicant.public().clone(), true, 1, AUDIENCE)
                    .unwrap()
            )
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
}
