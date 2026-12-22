use super::*;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::time::{Duration, timeout};

const CHALLENGE: &str = r#"{
    "device_code":"private-device", "user_code":"CODE-1234",
    "verification_uri":"https://accounts.x.ai/oauth2/device",
    "verification_uri_complete":"https://accounts.x.ai/oauth2/device?user_code=CODE-1234",
    "expires_in":1800, "interval":5
}"#;

fn profile() -> ProviderProfile {
    ProviderProfile {
        id: "subscription".into(),
        name: "SuperGrok".into(),
        kind: ProviderKind::SuperGrok,
        // Every subscription request must ignore any previous connection URL.
        base_url: "http://127.0.0.1:1/untrusted".into(),
        models: vec![],
        experimental: false,
    }
}

async fn fixture() -> (tempfile::TempDir, ProviderService, TcpListener) {
    let root = tempfile::tempdir().unwrap();
    let mut service = ProviderService::new(root.path()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    service.supergrok_test_base = Some(format!("http://{}", listener.local_addr().unwrap()));
    (root, service, listener)
}

async fn reply(
    listener: &TcpListener,
    route: &str,
    status: u16,
    body: &str,
) -> HashMap<String, String> {
    let (socket, _) = timeout(Duration::from_secs(3), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut reader = BufReader::new(socket);
    let mut headers = String::new();
    while reader.read_line(&mut headers).await.unwrap() != 0 && !headers.ends_with("\r\n\r\n") {}
    assert!(headers.starts_with(&format!("{route} HTTP/")));
    let headers = headers.to_ascii_lowercase();
    assert!(headers.contains("user-agent: solar/"));
    if route.starts_with("GET") {
        assert!(headers.contains("authorization: bearer current\r\n"));
    } else {
        assert!(headers.contains("content-type: application/x-www-form-urlencoded"));
    }
    let size = headers
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .unwrap_or("0")
        .parse()
        .unwrap();
    let mut content = vec![0; size];
    reader.read_exact(&mut content).await.unwrap();
    let result = url::form_urlencoded::parse(&content).into_owned().collect();
    let response = format!(
        "HTTP/1.1 {status} Result\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    reader
        .into_inner()
        .write_all(response.as_bytes())
        .await
        .unwrap();
    result
}

// Advance only the backoff timer. Local TCP exchange runs on the real clock.
async fn skip_delay(seconds: u64) {
    tokio::time::sleep(Duration::from_millis(20)).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

async fn start(service: &ProviderService, listener: &TcpListener) {
    let profile = profile();
    let (start, params) = tokio::join!(
        service.begin_login(&profile),
        reply(listener, "POST /oauth2/device/code", 200, CHALLENGE)
    );
    assert_eq!(params["client_id"], CLIENT);
    assert_eq!(params["referrer"], "solar");
    assert_eq!(params["scope"], SCOPE);
    let value = serde_json::to_value(start.unwrap()).unwrap();
    assert_eq!(value["userCode"], "CODE-1234");
    assert_eq!(
        value["verificationUrl"],
        "https://accounts.x.ai/oauth2/device"
    );
    assert_eq!(
        value["url"],
        "https://accounts.x.ai/oauth2/device?user_code=CODE-1234"
    );
    assert!(!value.to_string().contains("private-device"));
    assert!(service.login_status(&profile).unwrap().pending);
    assert!(
        service
            .complete_login(&profile, "invalid callback")
            .await
            .is_err()
    );
}

async fn finished(service: &ProviderService) -> LoginStatus {
    timeout(Duration::from_secs(3), async {
        loop {
            let status = service.login_status(&profile()).unwrap();
            if !status.pending {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn device_login_waits_for_consent_and_persists_rotated_credentials() {
    let (root, service, listener) = fixture().await;
    let p = profile();
    assert_eq!(serde_json::to_value(&p).unwrap()["kind"], "supergrok");
    assert!(p.catalog_context_window("grok-4.6").is_some());
    assert!(service.set_api_key(&p, "api-key").is_err());
    start(&service, &listener).await;
    for error in ["authorization_pending", "slow_down"] {
        skip_delay(8).await;
        let params = reply(
            &listener,
            "POST /oauth2/token",
            400,
            &json!({"error":error}).to_string(),
        )
        .await;
        assert_eq!(params["grant_type"], GRANT);
        assert_eq!(params["device_code"], "private-device");
        assert_eq!(params["client_id"], CLIENT);
        assert!(!service.status(&p).unwrap());
    }
    skip_delay(8).await;
    assert!(
        timeout(Duration::from_millis(40), listener.accept())
            .await
            .is_err()
    );
    skip_delay(5).await;
    reply(
        &listener,
        "POST /oauth2/token",
        200,
        r#"{"access_token":"old","refresh_token":"initial","expires_in":60}"#,
    )
    .await;
    assert!(finished(&service).await.connected);
    // Two Sprites share one refresh. Rotating a refresh token twice would revoke the session.
    let (a, b, params) = tokio::join!(
        service.credential(&p),
        service.credential(&p),
        reply(
            &listener,
            "POST /oauth2/token",
            200,
            r#"{"access_token":"current","refresh_token":"rotated","expires_in":3600}"#
        )
    );
    assert_eq!(params["refresh_token"], "initial");
    assert_eq!(params["grant_type"], "refresh_token");
    assert_eq!(params["client_id"], CLIENT);
    assert_eq!(a.unwrap().access_token, "current");
    assert_eq!(b.unwrap().access_token, "current");
    let mut reopened = ProviderService::new(root.path()).unwrap();
    reopened
        .supergrok_test_base
        .clone_from(&service.supergrok_test_base);
    assert_eq!(
        reopened
            .credential(&p)
            .await
            .unwrap()
            .refresh_token
            .as_deref(),
        Some("rotated")
    );
    let (catalog, _) = tokio::join!(reopened.discover_models(&p), async {
        reply(&listener, "GET /v1/language-models", 403, "{}").await;
        reply(
            &listener,
            "GET /v1/models",
            200,
            r#"{"data":[{"id":"grok-imagine-image"},{"id":"grok-4.6"},{"id":"grok-4.6"}]}"#,
        )
        .await;
    });
    assert_eq!(catalog.unwrap(), ["grok-4.6"]);
    reopened.logout(&p).unwrap();
    assert!(!reopened.status(&p).unwrap());
    let revoke = reply(&listener, "POST /oauth2/revoke", 200, "{}").await;
    assert_eq!(revoke["token"], "rotated");
    assert!(
        !ProviderService::new(root.path())
            .unwrap()
            .status(&p)
            .unwrap()
    );
}

#[tokio::test]
async fn denied_expired_and_cancelled_codes_never_connect() {
    let (_root, service, listener) = fixture().await;
    for (error, expected) in [
        ("authorization_denied", "denied"),
        ("expired_token", "expired"),
        ("bad_grant", "HTTP 400"),
    ] {
        start(&service, &listener).await;
        skip_delay(8).await;
        let body = json!({"error":error,"error_description":"private-device"}).to_string();
        reply(&listener, "POST /oauth2/token", 400, &body).await;
        let status = finished(&service).await;
        assert!(!status.connected);
        let message = status.message.unwrap();
        assert!(message.contains(expected));
        assert!(!message.contains("private-device"));
    }
    start(&service, &listener).await;
    service.logout(&profile()).unwrap();
    skip_delay(8).await;
    assert!(!service.login_status(&profile()).unwrap().pending);
    assert!(
        timeout(Duration::from_millis(40), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn local_timeout_ends_polling_with_an_actionable_error() {
    let (_root, service, listener) = fixture().await;
    let p = profile();
    let short = CHALLENGE.replace("1800", "2");
    let (result, _) = tokio::join!(
        service.begin_login(&p),
        reply(&listener, "POST /oauth2/device/code", 200, &short)
    );
    assert_eq!(result.unwrap().expires_in_seconds, 2);
    skip_delay(3).await;
    let status = finished(&service).await;
    assert!(!status.connected);
    assert_eq!(status.message.as_deref(), Some(EXPIRED));
}

#[test]
fn links_tokens_and_catalog_are_checked_before_use() {
    for url in [
        "http://accounts.x.ai",
        "https://accounts.x.ai.example",
        "https://bad@auth.x.ai",
        "file:///tmp/device",
        "https://accounts.x.ai:4444/",
    ] {
        let mut device: Device = serde_json::from_str(CHALLENGE).unwrap();
        device.verification_uri_complete = Some(url.into());
        assert!(device.login_start().is_err());
        device.verification_uri = url.into();
        device.verification_uri_complete = None;
        assert!(device.login_start().is_err());
    }
    let first = subscription_record(
        json!({"access_token":"opaque","refresh_token":"keep"}),
        None,
    )
    .unwrap();
    let rotated = subscription_record(
        json!({"access_token":"next","expires_in":900}),
        Some(&first),
    )
    .unwrap();
    assert_eq!(rotated.refresh_token.as_deref(), Some("keep"));
    assert!(subscription_record(json!({"access_token":"opaque"}), None).is_err());
    let list = json!({"models":[{"id":"grok-4.6","output_modalities":["text"]},{"id":"grok-other","output_modalities":["audio"]},{"id":"unrelated"}]});
    assert_eq!(model_ids(&list), ["grok-4.6"]);
}

#[tokio::test]
#[ignore = "requests a real xAI device challenge, without approval or inference"]
async fn live_xai_device_challenge() {
    let root = tempfile::tempdir().unwrap();
    let service = ProviderService::new(root.path()).unwrap();
    let p = profile();
    let start = service.begin_login(&p).await.unwrap();
    assert!(start.user_code.is_some());
    assert!(start.verification_url.is_some());
    assert!(service.login_status(&p).unwrap().pending);
    service.logout(&p).unwrap();
    assert!(!service.status(&p).unwrap());
}
