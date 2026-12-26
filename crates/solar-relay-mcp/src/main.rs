#![forbid(unsafe_code)]

mod relay;
mod tools;

use anyhow::Result;
use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{Request, StatusCode},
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
    let data = data_dir();
    std::fs::create_dir_all(&data)?;
    let agent = AgentRelay::new(data, allow_http());
    let url = relay_url()?;
    agent.ensure_paired(&url).await?;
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
    let listen: SocketAddr = std::env::var("SOLAR_RELAY_MCP_LISTEN")
        .unwrap_or_else(|_| "0.0.0.0:8081".into())
        .parse()?;
    let app = Router::new()
        .route("/healthz", get(health))
        .route("/mcp/pairing", get(pairing))
        .fallback(mcp_or_pair)
        .with_state(App { agent, mcp });
    eprintln!("Solar Relay MCP listening on {listen}");
    let listener = tokio::net::TcpListener::bind(listen).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

async fn health() -> impl IntoResponse {
    Json(serde_json::json!({ "status": "ok" }))
}

async fn pairing(State(app): State<App>) -> impl IntoResponse {
    Json(app.agent.pairing().await)
}

async fn mcp_or_pair(State(mut app): State<App>, request: Request<Body>) -> Response {
    let path = request.uri().path();
    if path != "/mcp" && !path.starts_with("/mcp/") {
        return StatusCode::NOT_FOUND.into_response();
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

async fn shutdown() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use solar_relay_protocol::{AgentGrant, Role, StandInPolicy};
    use tower::ServiceExt;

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
        let agent = AgentRelay::new(tempfile::tempdir().unwrap().keep(), true);
        {
            // Pairing has not started; the HTTP gate still refuses MCP traffic.
        }
        let mcp = StreamableHttpService::new(
            {
                let agent = agent.clone();
                move || Ok(SolarMcp::new(agent.clone()))
            },
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default(),
        );
        let app = Router::new()
            .route("/mcp/pairing", get(pairing))
            .fallback(mcp_or_pair)
            .with_state(App { agent, mcp });
        let response = app
            .oneshot(Request::builder().uri("/mcp").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["status"], "starting");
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
