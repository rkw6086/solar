use std::path::Path;

use axum::body::{Body, to_bytes};
use serde::{Serialize, de::DeserializeOwned};
use solar_relay_protocol::{Identity, Payload};
use tower::ServiceExt;

use super::*;

const AUDIENCE: &str = "https://solar.example.test";
const TOKEN: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

async fn test_relay(path: &Path) -> Router {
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
    })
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
    let sprite = Identity::generate(Role::Sprite);
    let owner_claim = json(&owner.claim(TOKEN.to_owned(), AUDIENCE).unwrap());
    assert_eq!(
        call(&relay, "POST", "/v1/claim", owner_claim, None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let active = json(
        &owner
            .membership(sprite.public().clone(), true, 1, AUDIENCE)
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
            .membership(sprite.public().clone(), false, 2, AUDIENCE)
            .unwrap(),
    );
    assert_eq!(
        signed_call(&relay, &sprite, "POST", "/v1/members", revoke.clone())
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let envelope = owner
        .seal(sprite.public(), AUDIENCE, &Payload::Ping)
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
    let list_auth = sign(&sprite, "GET", path, &[]);
    assert_eq!(
        call(&relay, "GET", "/v1/inbox?limit=3", vec![], Some(&list_auth))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let inbox: Inbox = read(call(&relay, "GET", path, vec![], Some(&list_auth)).await).await;
    assert_eq!(&inbox.messages, &[envelope]);
    assert_eq!(
        sprite
            .open(&inbox.messages[0], owner.public(), AUDIENCE)
            .unwrap(),
        Payload::Ping
    );

    assert_eq!(
        signed_call(&relay, &sprite, "POST", "/v1/ack", ack)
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
    let inbox: Inbox = read(signed_call(&relay, &sprite, "GET", path, vec![]).await).await;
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
        signed_call(&relay, &sprite, "GET", path, vec![])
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
