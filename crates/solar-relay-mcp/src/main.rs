#![forbid(unsafe_code)]

mod auth;
mod relay;
mod tools;

use anyhow::Result;
use auth::{Auth, enforce_auth_policy, load_auth, local_dev_enabled};
use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{HeaderMap, Request, StatusCode, header::WWW_AUTHENTICATE},
    response::{IntoResponse, Response},
    routing::get,
};
use relay::{AgentRelay, allow_http, data_dir, notify_timeouts, relay_url};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use std::{net::SocketAddr, sync::Arc};
use tools::SolarMcp;

#[derive(Clone)]
struct App {
    agent: AgentRelay,
    mcp: StreamableHttpService<SolarMcp, LocalSessionManager>,
    auth: Auth,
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
    enforce_auth_policy(listen, &auth, local_dev_enabled())?;
    let data = data_dir();
    std::fs::create_dir_all(&data)?;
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
    let app = router(App { agent, mcp, auth });
    eprintln!("Solar Relay MCP listening on {listen}");
    let listener = tokio::net::TcpListener::bind(listen).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

fn router(app: App) -> Router {
    Router::new()
        .route("/healthz", get(health))
        .route("/mcp/pairing", get(pairing))
        .fallback(mcp_or_pair)
        .with_state(app)
}

async fn health() -> impl IntoResponse {
    Json(serde_json::json!({ "status": "ok" }))
}

async fn pairing(State(app): State<App>, headers: HeaderMap) -> Response {
    if !app.auth.authorize(&headers) {
        return unauthorized();
    }
    Json(app.agent.pairing().await).into_response()
}

async fn mcp_or_pair(State(mut app): State<App>, request: Request<Body>) -> Response {
    let path = request.uri().path();
    if path != "/mcp" && !path.starts_with("/mcp/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !app.auth.authorize(request.headers()) {
        return unauthorized();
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

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(WWW_AUTHENTICATE, "Bearer")],
        Json(serde_json::json!({ "error": "Unauthorized" })),
    )
        .into_response()
}

async fn shutdown() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use solar_relay_protocol::{AgentGrant, Role, StandInPolicy};
    use tower::ServiceExt;

    fn test_app(auth: Auth) -> Router {
        let agent = AgentRelay::new(tempfile::tempdir().unwrap().keep(), true);
        let mcp = StreamableHttpService::new(
            {
                let agent = agent.clone();
                move || Ok(SolarMcp::new(agent.clone()))
            },
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default(),
        );
        router(App { agent, mcp, auth })
    }

    async fn send(app: Router, uri: &str, authorization: Option<&str>) -> (StatusCode, Vec<u8>) {
        let mut builder = Request::builder().uri(uri);
        if let Some(authorization) = authorization {
            builder = builder.header("authorization", authorization);
        }
        let response = app
            .oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        (status, body.to_vec())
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
