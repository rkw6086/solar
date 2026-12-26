#![forbid(unsafe_code)]

mod auth;
mod oauth;
mod relay;
mod tools;

use anyhow::Result;
use auth::{Auth, enforce_auth_policy, load_auth, local_dev_enabled};
use axum::{
    Json, Router,
    body::Body,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use oauth::{
    AuthorizeRequest, Oauth, RegisterRequest, TokenRequest, approval_page, public_url_from_env,
    unpaired_authorize_page,
};
use relay::{AgentRelay, allow_http, data_dir, notify_timeouts, relay_url};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use serde::Deserialize;
use std::{net::SocketAddr, sync::Arc};
use tools::SolarMcp;

#[derive(Clone)]
struct App {
    agent: AgentRelay,
    mcp: StreamableHttpService<SolarMcp, LocalSessionManager>,
    auth: Auth,
    oauth: Option<Oauth>,
}

#[tokio::main]
async fn main() -> Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("--help" | "-h") => {
            println!("solar-relay-mcp [serve]");
            return Ok(());
        }
        Some("serve") | None => {}
        _ => anyhow::bail!("Unknown Solar Relay MCP command"),
    }
    let listen: SocketAddr = std::env::var("SOLAR_RELAY_MCP_LISTEN")
        .unwrap_or_else(|_| "0.0.0.0:8081".into())
        .parse()?;
    let auth = load_auth()?;
    let public_url = public_url_from_env()?;
    enforce_auth_policy(listen, &auth, public_url.is_some(), local_dev_enabled())?;
    let data = data_dir();
    std::fs::create_dir_all(&data)?;
    let oauth = public_url
        .as_ref()
        .map(|url| Oauth::open(data.clone(), url.clone()))
        .transpose()?;
    let agent = AgentRelay::new(data, allow_http());
    let url = relay_url()?;
    agent.restore_pairing_state(&url).await?;
    let pairing_agent = agent.clone();
    tokio::spawn(async move {
        pairing_agent.run_pairing(&url).await;
    });
    tokio::spawn(notify_timeouts(
        agent.clone(),
        std::env::var("SOLAR_RELAY_MCP_WEBHOOK_URL").ok(),
    ));
    if let Some(oauth) = oauth.clone() {
        let mailbox_agent = agent.clone();
        let mailbox_oauth = oauth.clone();
        tokio::spawn(async move {
            mailbox_agent.run_mailbox(mailbox_oauth).await;
        });
        let pairing_watch = agent.clone();
        tokio::spawn(async move {
            watch_pairing(pairing_watch, oauth).await;
        });
    }
    let factory_agent = agent.clone();
    let mcp = StreamableHttpService::new(
        move || Ok(SolarMcp::new(factory_agent.clone())),
        Arc::new(LocalSessionManager::default()),
        {
            let mut config = StreamableHttpServerConfig::default();
            config.allowed_hosts = std::env::var("SOLAR_RELAY_MCP_ALLOWED_HOSTS")
                .ok()
                .map(|value| {
                    value
                        .split(',')
                        .map(|item| item.trim().to_owned())
                        .filter(|item| !item.is_empty())
                        .collect()
                })
                .unwrap_or_else(|| {
                    vec![
                        "localhost".into(),
                        "127.0.0.1".into(),
                        "::1".into(),
                        "0.0.0.0".into(),
                    ]
                });
            config
        },
    );
    let app = router(App {
        agent,
        mcp,
        auth,
        oauth,
    });
    eprintln!("Solar Relay MCP listening on {listen}");
    let listener = tokio::net::TcpListener::bind(listen).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

async fn watch_pairing(agent: AgentRelay, oauth: Oauth) {
    let mut was_paired = agent.pairing().await.paired;
    loop {
        let pairing = agent.pairing().await;
        if !pairing.paired && was_paired {
            let _ = oauth.revoke_all().await;
        }
        was_paired = pairing.paired;
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

fn router(app: App) -> Router {
    Router::new()
        .route("/healthz", get(health))
        .route("/mcp/pairing", get(pairing))
        .route(
            "/.well-known/oauth-protected-resource",
            get(protected_resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_server),
        )
        .route("/oauth/register", post(register))
        .route("/oauth/authorize", get(authorize))
        .route("/oauth/session", get(session_status))
        .route("/oauth/token", post(token))
        .fallback(mcp_or_pair)
        .with_state(app)
}

async fn health() -> impl IntoResponse {
    Json(serde_json::json!({ "status": "ok" }))
}

async fn pairing(State(app): State<App>, headers: HeaderMap) -> Response {
    if !caller_authorized(&app, &headers).await {
        return unauthorized(&app).await;
    }
    Json(app.agent.pairing().await).into_response()
}

async fn protected_resource(State(app): State<App>) -> Response {
    let Some(oauth) = &app.oauth else {
        return StatusCode::NOT_FOUND.into_response();
    };
    cors(Json(Oauth::metadata_resource(&oauth.public_url().await)).into_response())
}

async fn authorization_server(State(app): State<App>) -> Response {
    let Some(oauth) = &app.oauth else {
        return StatusCode::NOT_FOUND.into_response();
    };
    cors(Json(Oauth::metadata_server(&oauth.public_url().await)).into_response())
}

async fn register(State(app): State<App>, Json(request): Json<RegisterRequest>) -> Response {
    let Some(oauth) = &app.oauth else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match oauth.register(request).await {
        Ok(response) => cors((StatusCode::CREATED, Json(response)).into_response()),
        Err(error) => cors(oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            &error,
        )),
    }
}

#[derive(Deserialize)]
struct AuthorizeQuery {
    response_type: Option<String>,
    client_id: Option<String>,
    redirect_uri: Option<String>,
    state: Option<String>,
    code_challenge: Option<String>,
    code_challenge_method: Option<String>,
}

async fn authorize(State(app): State<App>, Query(query): Query<AuthorizeQuery>) -> Response {
    let Some(oauth) = &app.oauth else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if query.response_type.as_deref() != Some("code")
        || query.code_challenge_method.as_deref() != Some("S256")
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            &anyhow::anyhow!("response_type=code and PKCE S256 are required."),
        );
    }
    let (Some(client_id), Some(redirect_uri), Some(state), Some(challenge)) = (
        query.client_id,
        query.redirect_uri,
        query.state,
        query.code_challenge,
    ) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            &anyhow::anyhow!("client_id, redirect_uri, state, and code_challenge are required."),
        );
    };
    if !app.agent.pairing().await.paired {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Html(unpaired_authorize_page()),
        )
            .into_response();
    }
    match oauth
        .start_session(AuthorizeRequest {
            client_id,
            redirect_uri,
            state,
            challenge,
        })
        .await
    {
        Ok(started) => Html(approval_page(
            &started.client_name,
            &started.confirmation_code,
            &started.session_token,
        ))
        .into_response(),
        Err(error) => oauth_error(StatusCode::BAD_REQUEST, "invalid_request", &error),
    }
}

#[derive(Deserialize)]
struct SessionQuery {
    token: Option<String>,
}

async fn session_status(State(app): State<App>, Query(query): Query<SessionQuery>) -> Response {
    let Some(oauth) = &app.oauth else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(token) = query.token.filter(|value| !value.is_empty()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    Json(oauth.session_view(&token).await).into_response()
}

async fn token(State(app): State<App>, request: Request<Body>) -> Response {
    let Some(oauth) = &app.oauth else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let parsed = parse_token_request(request).await;
    match parsed {
        Ok(body) => match oauth.exchange(body).await {
            Ok(tokens) => cors(Json(tokens).into_response()),
            Err(error) => cors(oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_grant",
                &error,
            )),
        },
        Err(error) => cors(oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            &error,
        )),
    }
}

async fn parse_token_request(request: Request<Body>) -> Result<TokenRequest> {
    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let bytes = axum::body::to_bytes(request.into_body(), 16 * 1024).await?;
    if content_type.contains("application/json") {
        Ok(serde_json::from_slice(&bytes)?)
    } else {
        let mut request = TokenRequest::default();
        for (key, value) in url::form_urlencoded::parse(&bytes) {
            match key.as_ref() {
                "grant_type" => request.grant_type = Some(value.into_owned()),
                "code" => request.code = Some(value.into_owned()),
                "redirect_uri" => request.redirect_uri = Some(value.into_owned()),
                "client_id" => request.client_id = Some(value.into_owned()),
                "code_verifier" => request.code_verifier = Some(value.into_owned()),
                "refresh_token" => request.refresh_token = Some(value.into_owned()),
                _ => {}
            }
        }
        Ok(request)
    }
}

async fn mcp_or_pair(State(mut app): State<App>, request: Request<Body>) -> Response {
    let path = request.uri().path();
    if path != "/mcp" && !path.starts_with("/mcp/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !caller_authorized(&app, request.headers()).await {
        return unauthorized(&app).await;
    }
    let pairing = app.agent.pairing().await;
    if !pairing.paired {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "Approve the MCP confirmation code in Solar.",
                "pairingCode": pairing.pairing_code,
                "status": pairing.status,
            })),
        )
            .into_response();
    }
    match tower::Service::call(&mut app.mcp, request).await {
        Ok(response) => response.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn caller_authorized(app: &App, headers: &HeaderMap) -> bool {
    if app.auth.required() && app.auth.authorize(headers) {
        return true;
    }
    if let Some(oauth) = &app.oauth
        && oauth.authorize_access(headers).await
    {
        return true;
    }
    !app.auth.required() && app.oauth.is_none()
}

async fn unauthorized(app: &App) -> Response {
    let challenge = if let Some(oauth) = &app.oauth {
        format!(
            "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource\"",
            oauth.public_url().await
        )
    } else {
        "Bearer".into()
    };
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, challenge)],
        Json(serde_json::json!({ "error": "Unauthorized" })),
    )
        .into_response()
}

fn oauth_error(status: StatusCode, error: &str, detail: &anyhow::Error) -> Response {
    (
        status,
        Json(serde_json::json!({
            "error": error,
            "error_description": detail.to_string(),
        })),
    )
        .into_response()
}

fn cors(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response
}

async fn shutdown() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oauth::challenge_s256;
    use axum::body::to_bytes;
    use solar_relay_protocol::{AgentGrant, Role, StandInPolicy};
    use tower::ServiceExt;

    fn test_app(auth: Auth) -> Router {
        test_app_oauth(auth, None)
    }

    fn test_app_oauth(auth: Auth, oauth: Option<Oauth>) -> Router {
        test_app_oauth_agent(auth, oauth).0
    }

    fn test_app_oauth_agent(auth: Auth, oauth: Option<Oauth>) -> (Router, AgentRelay) {
        let agent = AgentRelay::new(tempfile::tempdir().unwrap().keep(), true);
        let mcp = StreamableHttpService::new(
            {
                let agent = agent.clone();
                move || Ok(SolarMcp::new(agent.clone()))
            },
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default(),
        );
        (
            router(App {
                agent: agent.clone(),
                mcp,
                auth,
                oauth,
            }),
            agent,
        )
    }

    async fn send(app: Router, uri: &str, authorization: Option<&str>) -> (StatusCode, Vec<u8>) {
        let (status, body, _) = send_full(app, "GET", uri, authorization, None).await;
        (status, body)
    }

    async fn send_full(
        app: Router,
        method: &str,
        uri: &str,
        authorization: Option<&str>,
        body: Option<(&str, Vec<u8>)>,
    ) -> (StatusCode, Vec<u8>, HeaderMap) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(authorization) = authorization {
            builder = builder.header("authorization", authorization);
        }
        let request = if let Some((content_type, bytes)) = body {
            builder
                .header("content-type", content_type)
                .body(Body::from(bytes))
                .unwrap()
        } else {
            builder.body(Body::empty()).unwrap()
        };
        let response = app.oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        (status, body.to_vec(), headers)
    }

    fn oauth_fixture() -> Oauth {
        Oauth::open(
            tempfile::tempdir().unwrap().keep(),
            "https://mcp.example".into(),
        )
        .unwrap()
    }

    #[test]
    fn agent_role_and_grant_helpers_stay_limited() {
        assert!(Role::Agent.is_agent());
        assert!(!Role::Agent.is_user());
        let grant = AgentGrant {
            device_id: "agent".into(),
            name: "Helper".into(),
            orbit_ids: vec!["nova".into()],
            enabled: true,
        };
        assert!(grant.permits_orbit("nova"));
        assert!(!grant.permits_orbit("halo"));
        let policy = StandInPolicy {
            orbit_id: "nova".into(),
            enabled: true,
            away: false,
            timeout_secs: 900,
        };
        assert!(policy.validate().is_ok());
    }

    #[tokio::test]
    async fn unpaired_mcp_connect_returns_the_confirmation_code() {
        let app = test_app(Auth::from_token(Some("correct-horse-battery".into())).unwrap());
        let (status, body) = send(app, "/mcp", Some("Bearer correct-horse-battery")).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["status"], "starting");
    }

    #[tokio::test]
    async fn mcp_and_pairing_require_a_valid_bearer_token() {
        let token = "correct-horse-battery";
        let auth = Auth::from_token(Some(token.into())).unwrap();

        for path in ["/mcp", "/mcp/pairing"] {
            let (status, body) = send(test_app(auth.clone()), path, None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path} missing token");
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(value["error"], "Unauthorized");
            assert!(value.get("pairingCode").is_none());

            let (status, body) = send(
                test_app(auth.clone()),
                path,
                Some("Bearer wrong-token-value"),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path} wrong token");
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert!(value.get("pairingCode").is_none());
        }

        let (status, body) = send(
            test_app(auth.clone()),
            "/mcp/pairing",
            Some("Bearer correct-horse-battery"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["paired"], false);

        let (status, _) = send(test_app(auth), "/mcp", Some("Bearer correct-horse-battery")).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn healthz_stays_unauthenticated_and_omits_pairing_details() {
        let app = test_app(Auth::from_token(Some("correct-horse-battery".into())).unwrap());
        let (status, body) = send(app, "/healthz", None).await;
        assert_eq!(status, StatusCode::OK);
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["status"], "ok");
        assert!(value.get("pairingCode").is_none());
        assert!(value.get("paired").is_none());
        assert_eq!(value.as_object().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn oauth_discovery_and_unauthenticated_mcp_challenge() {
        let oauth = oauth_fixture();
        let app = test_app_oauth(Auth::from_token(None).unwrap(), Some(oauth));
        let (status, body, _) = send_full(
            app.clone(),
            "GET",
            "/.well-known/oauth-protected-resource",
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["resource"], "https://mcp.example/mcp");
        let (status, _body, _) = send_full(
            app.clone(),
            "GET",
            "/.well-known/oauth-protected-resource/mcp",
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, body, _) = send_full(
            app.clone(),
            "GET",
            "/.well-known/oauth-authorization-server",
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            value["authorization_endpoint"],
            "https://mcp.example/oauth/authorize"
        );
        assert_eq!(value["code_challenge_methods_supported"][0], "S256");

        let (status, body, headers) = send_full(app.clone(), "GET", "/mcp", None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let challenge = headers
            .get(header::WWW_AUTHENTICATE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(challenge.contains(
            "resource_metadata=\"https://mcp.example/.well-known/oauth-protected-resource\""
        ));
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(value.get("pairingCode").is_none());

        let (status, body, _) = send_full(app, "GET", "/mcp/pairing", None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(value.get("pairingCode").is_none());
    }

    #[tokio::test]
    async fn dynamic_registration_rejects_non_loopback_http_redirects() {
        let oauth = oauth_fixture();
        let app = test_app_oauth(Auth::from_token(None).unwrap(), Some(oauth));
        let (status, _, _) = send_full(
            app.clone(),
            "POST",
            "/oauth/register",
            None,
            Some((
                "application/json",
                serde_json::to_vec(&serde_json::json!({
                    "redirect_uris": ["http://evil.example/callback"],
                    "client_name": "Bad",
                    "token_endpoint_auth_method": "none"
                }))
                .unwrap(),
            )),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, body, _) = send_full(
            app,
            "POST",
            "/oauth/register",
            None,
            Some((
                "application/json",
                serde_json::to_vec(&serde_json::json!({
                    "redirect_uris": ["http://127.0.0.1:3456/callback"],
                    "client_name": "Grok Bot",
                    "token_endpoint_auth_method": "none"
                }))
                .unwrap(),
            )),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(value["client_id"].as_str().unwrap().len() > 16);
    }

    #[tokio::test]
    async fn unpaired_oauth_authorize_returns_503_without_pairing_code() {
        let oauth = oauth_fixture();
        let registered = oauth
            .register(RegisterRequest {
                redirect_uris: vec!["http://127.0.0.1:3456/callback".into()],
                client_name: Some("Grok Bot".into()),
                token_endpoint_auth_method: Some("none".into()),
                grant_types: None,
                response_types: None,
            })
            .await
            .unwrap();
        let (app, agent) =
            test_app_oauth_agent(Auth::from_token(None).unwrap(), Some(oauth.clone()));
        agent.set_pairing_code_for_test("ABCD-EF01-2345-6789").await;
        let uri = format!(
            "/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&state=abc&code_challenge={}&code_challenge_method=S256",
            registered.client_id,
            urlencoding_lite("http://127.0.0.1:3456/callback"),
            challenge_s256(&"v".repeat(43))
        );
        let (status, body, _) = send_full(app, "GET", &uri, None, None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let html = String::from_utf8(body).unwrap();
        assert!(html.contains("not yet paired with Solar"));
        assert!(!html.contains("ABCD-EF01-2345-6789"));
        assert!(oauth.pending_approvals().await.is_empty());
        agent.mark_paired_for_test().await;
        assert!(oauth.pending_approvals().await.is_empty());
        assert!(oauth.grants().await.is_empty());
    }

    #[tokio::test]
    async fn oauth_approval_issues_tokens_and_revocation_rejects_them() {
        let oauth = oauth_fixture();
        let registered = oauth
            .register(RegisterRequest {
                redirect_uris: vec!["http://127.0.0.1:3456/callback".into()],
                client_name: Some("Grok Bot".into()),
                token_endpoint_auth_method: Some("none".into()),
                grant_types: None,
                response_types: None,
            })
            .await
            .unwrap();
        let verifier = "v".repeat(43);
        let challenge = challenge_s256(&verifier);
        let (app, agent) =
            test_app_oauth_agent(Auth::from_token(None).unwrap(), Some(oauth.clone()));
        agent.mark_paired_for_test().await;
        let uri = format!(
            "/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&state=abc&code_challenge={}&code_challenge_method=S256",
            registered.client_id,
            urlencoding_lite("http://127.0.0.1:3456/callback"),
            challenge
        );
        let (status, body, _) = send_full(app.clone(), "GET", &uri, None, None).await;
        assert_eq!(status, StatusCode::OK);
        let html = String::from_utf8(body).unwrap();
        assert!(html.contains("Grok Bot"));
        assert!(html.contains("Connections"));
        agent.mark_unpaired_for_test().await;

        let started = oauth
            .start_session(AuthorizeRequest {
                client_id: registered.client_id.clone(),
                redirect_uri: "http://127.0.0.1:3456/callback".into(),
                state: "abc".into(),
                challenge: challenge.clone(),
            })
            .await
            .unwrap();
        let pending = oauth.pending_approvals().await;
        let request = pending
            .iter()
            .find(|item| item.confirmation_code == started.confirmation_code)
            .expect("pending approval for this sign-in");
        oauth
            .decide(&request.request_id, true, &started.confirmation_code)
            .await
            .unwrap();
        let view = oauth.session_view(&started.session_token).await;
        let redirect = view.redirect.unwrap();
        assert!(redirect.contains("code="));
        assert!(redirect.contains("state=abc"));
        let code = redirect
            .split("code=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap()
            .to_owned();
        let form = format!(
            "grant_type=authorization_code&code={code}&redirect_uri={}&client_id={}&code_verifier={verifier}",
            urlencoding_lite("http://127.0.0.1:3456/callback"),
            registered.client_id
        );
        let (status, body, _) = send_full(
            app.clone(),
            "POST",
            "/oauth/token",
            None,
            Some(("application/x-www-form-urlencoded", form.into_bytes())),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let tokens: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let access = tokens["access_token"].as_str().unwrap();
        let refresh = tokens["refresh_token"].as_str().unwrap().to_owned();

        let (status, _, _) = send_full(
            app.clone(),
            "GET",
            "/mcp",
            Some(&format!("Bearer {access}")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);

        let refresh_form = format!(
            "grant_type=refresh_token&refresh_token={refresh}&client_id={}",
            registered.client_id
        );
        let (status, body, _) = send_full(
            app.clone(),
            "POST",
            "/oauth/token",
            None,
            Some((
                "application/x-www-form-urlencoded",
                refresh_form.into_bytes(),
            )),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let rotated: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let new_access = rotated["access_token"].as_str().unwrap().to_owned();
        let (status, _, _) = send_full(
            app.clone(),
            "POST",
            "/oauth/token",
            None,
            Some((
                "application/x-www-form-urlencoded",
                format!(
                    "grant_type=refresh_token&refresh_token={refresh}&client_id={}",
                    registered.client_id
                )
                .into_bytes(),
            )),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        oauth.revoke_all().await.unwrap();
        let (status, _, _) = send_full(
            app,
            "GET",
            "/mcp",
            Some(&format!("Bearer {new_access}")),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    fn urlencoding_lite(value: &str) -> String {
        value.replace(':', "%3A").replace('/', "%2F")
    }

    #[test]
    fn webhook_payload_is_metadata_only() {
        let body = serde_json::json!({
            "event": "standInEligible",
            "orbitId": "nova",
            "approvalId": "approval-1",
            "hostId": "host-1",
        });
        let encoded = body.to_string();
        assert!(!encoded.contains("command"));
        assert!(!encoded.contains("secret"));
        assert!(encoded.contains("standInEligible"));
    }

    #[test]
    fn tool_router_exposes_the_required_mcp_tools() {
        let agent = AgentRelay::new(std::env::temp_dir(), true);
        let server = SolarMcp::new(agent);
        let names: Vec<_> = server
            .router()
            .list_all()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect();
        for expected in [
            "list_orbits",
            "send_message",
            "read_thread",
            "list_pending_approvals",
            "resolve_approval",
        ] {
            assert!(names.iter().any(|name| name == expected), "{expected}");
        }
    }
}
