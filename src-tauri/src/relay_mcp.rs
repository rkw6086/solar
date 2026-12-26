//! Owner controls for MCP agents and per-Orbit stand-in policy.
use crate::relay_connections::RelayConnections;
use crate::relay_remote::RelayRemote;
use serde::{Deserialize, Serialize};
use solar_relay_client::next_revision;
use solar_relay_protocol::{
    AgentGrant, Payload, Role, StandInDecision, StandInPolicy, StandInUpdate,
};
use tauri::{State, WebviewWindow};

#[cfg(feature = "desktop")]
use crate::engine::Engine;
#[cfg(feature = "desktop")]
use tauri::Manager;

fn require_main(window: &WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Open Solar’s main window to manage MCP agents.".into());
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpAgentView {
    device_id: String,
    name: String,
    orbit_ids: Vec<String>,
    enabled: bool,
    paired: bool,
}

#[cfg(feature = "desktop")]
fn desktop_engine(window: &WebviewWindow) -> std::sync::Arc<Engine> {
    window.state::<std::sync::Arc<Engine>>().inner().clone()
}

#[cfg(feature = "desktop")]
fn local_orbit(engine: &Engine, orbit_id: &str) -> bool {
    engine.orbit(orbit_id).is_ok()
}

#[tauri::command]
pub(crate) async fn standin_status(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    orbit_id: String,
    host_id: Option<String>,
) -> Result<StandInPolicy, String> {
    require_main(&window)?;
    #[cfg(feature = "desktop")]
    {
        let engine = desktop_engine(&window);
        if host_id.as_deref().is_none_or(|id| id.is_empty()) && local_orbit(&engine, &orbit_id) {
            return crate::standin::policy(&engine, &orbit_id);
        }
    }
    let host_id = host_id.ok_or("Choose the Orbit’s host.")?;
    let reply = remote
        .request(
            &host_id,
            &orbit_id,
            Payload::StandIn {
                orbit_id: orbit_id.clone(),
                expires_at: chrono::Utc::now().timestamp() + 60,
                update: None,
            },
        )
        .await?;
    standin_policy(reply)
}

#[tauri::command]
pub(crate) async fn standin_update(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    orbit_id: String,
    host_id: Option<String>,
    update: StandInUpdate,
) -> Result<StandInPolicy, String> {
    require_main(&window)?;
    #[cfg(feature = "desktop")]
    {
        let engine = desktop_engine(&window);
        if host_id.as_deref().is_none_or(|id| id.is_empty()) && local_orbit(&engine, &orbit_id) {
            return crate::standin::apply_update(&engine, &orbit_id, &update);
        }
    }
    let host_id = host_id.ok_or("Choose the Orbit’s host.")?;
    let reply = remote
        .request(
            &host_id,
            &orbit_id,
            Payload::StandIn {
                orbit_id: orbit_id.clone(),
                expires_at: chrono::Utc::now().timestamp() + 60,
                update: Some(update),
            },
        )
        .await?;
    standin_policy(reply)
}

#[tauri::command]
pub(crate) async fn standin_history(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    orbit_id: Option<String>,
    host_id: Option<String>,
) -> Result<Vec<StandInDecision>, String> {
    require_main(&window)?;
    #[cfg(feature = "desktop")]
    {
        let engine = desktop_engine(&window);
        if host_id.as_deref().is_none_or(|id| id.is_empty()) {
            return crate::standin::history(&engine, orbit_id.as_deref());
        }
    }
    let host_id = host_id.ok_or("Choose the Orbit’s host.")?;
    let orbit = orbit_id.clone().unwrap_or_default();
    let reply = remote
        .request(
            &host_id,
            &orbit,
            Payload::StandInHistory {
                orbit_id: orbit_id.clone(),
            },
        )
        .await?;
    match reply {
        Payload::State { details, .. } if details["kind"] == "standInHistory" => {
            serde_json::from_value(details["items"].clone()).map_err(|error| error.to_string())
        }
        _ => Err("The host did not return stand-in history.".into()),
    }
}

#[tauri::command]
pub(crate) async fn mcp_agents(
    window: WebviewWindow,
    connections: State<'_, RelayConnections>,
    relay_id: Option<String>,
) -> Result<Vec<McpAgentView>, String> {
    require_main(&window)?;
    let mut storage = connections.open().await?;
    storage.select(relay_id.as_deref())?;
    let (path, trust, relay) = crate::relay_connections::paired_connection_for_mcp(&storage)?;
    let roster = relay
        .roster(&path, &trust)
        .await
        .map_err(|error| error.to_string())?;
    #[cfg(feature = "desktop")]
    let grants = crate::standin::grants(&desktop_engine(&window))?;
    #[cfg(not(feature = "desktop"))]
    let grants: Vec<AgentGrant> = Vec::new();
    let mut agents = Vec::new();
    for member in roster.active_members() {
        if member.device.role != Role::Agent {
            continue;
        }
        let grant = grants
            .iter()
            .find(|grant| grant.device_id == member.device.id);
        agents.push(McpAgentView {
            device_id: member.device.id.clone(),
            name: grant
                .map(|grant| grant.name.clone())
                .unwrap_or_else(|| "MCP agent".into()),
            orbit_ids: grant
                .map(|grant| grant.orbit_ids.clone())
                .unwrap_or_default(),
            enabled: grant.map(|grant| grant.enabled).unwrap_or(true),
            paired: true,
        });
    }
    Ok(agents)
}

#[tauri::command]
pub(crate) async fn mcp_save_agent(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    grant: AgentGrant,
    hosts: Option<Vec<(String, String)>>,
) -> Result<AgentGrant, String> {
    require_main(&window)?;
    grant.validate().map_err(str::to_owned)?;
    #[cfg(feature = "desktop")]
    crate::standin::save_grant(&desktop_engine(&window), &grant)?;
    if let Some(hosts) = hosts {
        for (host_id, orbit_id) in hosts {
            if grant.orbit_ids.iter().any(|id| id == &orbit_id) {
                let _ = remote
                    .request(
                        &host_id,
                        &orbit_id,
                        Payload::AgentGrant {
                            device_id: grant.device_id.clone(),
                            expires_at: chrono::Utc::now().timestamp() + 60,
                            update: Some(grant.clone()),
                        },
                    )
                    .await;
            }
        }
    }
    Ok(grant)
}

#[tauri::command]
pub(crate) async fn mcp_revoke_agent(
    window: WebviewWindow,
    connections: State<'_, RelayConnections>,
    device_id: String,
    relay_id: Option<String>,
) -> Result<(), String> {
    require_main(&window)?;
    let mut storage = connections.open().await?;
    storage.select(relay_id.as_deref())?;
    let (path, trust, relay) = crate::relay_connections::paired_connection_for_mcp(&storage)?;
    if relay.identity.public().role != Role::Owner {
        return Err("Only the Relay owner can revoke an MCP agent.".into());
    }
    let roster = relay
        .roster(&path, &trust)
        .await
        .map_err(|error| error.to_string())?;
    let device = roster
        .active_device(&device_id)
        .filter(|device| device.role == Role::Agent)
        .cloned()
        .ok_or("That MCP agent is not paired.")?;
    let revision = next_revision(&roster, &device).map_err(|error| error.to_string())?;
    let membership = relay
        .identity
        .membership(device, false, revision, &trust.audience)
        .map_err(|_| "Solar could not sign the MCP agent revocation.".to_owned())?;
    relay
        .post("/v1/members", &membership)
        .await
        .map_err(|error| error.to_string())?;
    #[cfg(feature = "desktop")]
    {
        let engine = desktop_engine(&window);
        if let Some(mut grant) = crate::standin::grant(&engine, &device_id)? {
            grant.enabled = false;
            crate::standin::save_grant(&engine, &grant)?;
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpOauthRequestView {
    request_id: String,
    client_id: String,
    client_name: String,
    confirmation_code: String,
    expires_at: i64,
    device_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpOauthClientView {
    client_id: String,
    client_name: String,
    created_at: i64,
    device_id: String,
}

fn oauth_expiry() -> i64 {
    chrono::Utc::now().timestamp() + 60
}

async fn paired_agents(
    connections: &RelayConnections,
    relay_id: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut storage = connections.open().await?;
    storage.select(relay_id)?;
    let (path, trust, relay) = crate::relay_connections::paired_connection_for_mcp(&storage)?;
    let roster = relay
        .roster(&path, &trust)
        .await
        .map_err(|error| error.to_string())?;
    Ok(roster
        .active_members()
        .filter(|member| member.device.role == Role::Agent)
        .map(|member| member.device.id.clone())
        .collect())
}

fn state_details(reply: Payload, kind: &str) -> Result<serde_json::Value, String> {
    match reply {
        Payload::State { details, .. } if details["kind"] == kind => Ok(details),
        Payload::State { details, .. } if details["kind"] == "mcpOauthDecision" => {
            if details["ok"] == true {
                Ok(details)
            } else {
                Err(details["error"]
                    .as_str()
                    .unwrap_or("Solar could not complete the MCP OAuth approval.")
                    .to_owned())
            }
        }
        _ => Err("The MCP agent returned an unexpected response.".into()),
    }
}

#[tauri::command]
pub(crate) async fn mcp_oauth_requests(
    window: WebviewWindow,
    connections: State<'_, RelayConnections>,
    remote: State<'_, RelayRemote>,
    relay_id: Option<String>,
) -> Result<Vec<McpOauthRequestView>, String> {
    require_main(&window)?;
    let mut requests = Vec::new();
    for device_id in paired_agents(&connections, relay_id.as_deref()).await? {
        let Ok(reply) = remote
            .call_peer(
                relay_id.as_deref(),
                &device_id,
                Payload::McpOauthApprovals {
                    expires_at: oauth_expiry(),
                },
            )
            .await
        else {
            continue;
        };
        let Ok(details) = state_details(reply, "mcpOauthApprovals") else {
            continue;
        };
        if let Some(items) = details["requests"].as_array() {
            for item in items {
                let mut view: McpOauthRequestView =
                    serde_json::from_value(item.clone()).map_err(|error| error.to_string())?;
                view.device_id = device_id.clone();
                requests.push(view);
            }
        }
    }
    Ok(requests)
}

#[tauri::command]
pub(crate) async fn mcp_oauth_decide(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    relay_id: Option<String>,
    device_id: String,
    request_id: String,
    allow: bool,
    code: String,
) -> Result<(), String> {
    require_main(&window)?;
    let reply = remote
        .call_peer(
            relay_id.as_deref(),
            &device_id,
            Payload::McpOauthDecision {
                request_id,
                allow,
                code,
                expires_at: oauth_expiry(),
            },
        )
        .await?;
    state_details(reply, "mcpOauthDecision")?;
    Ok(())
}

#[tauri::command]
pub(crate) async fn mcp_oauth_clients(
    window: WebviewWindow,
    connections: State<'_, RelayConnections>,
    remote: State<'_, RelayRemote>,
    relay_id: Option<String>,
) -> Result<Vec<McpOauthClientView>, String> {
    require_main(&window)?;
    let mut clients = Vec::new();
    for device_id in paired_agents(&connections, relay_id.as_deref()).await? {
        let Ok(reply) = remote
            .call_peer(
                relay_id.as_deref(),
                &device_id,
                Payload::McpOauthClients {
                    expires_at: oauth_expiry(),
                },
            )
            .await
        else {
            continue;
        };
        let Ok(details) = state_details(reply, "mcpOauthClients") else {
            continue;
        };
        if let Some(items) = details["clients"].as_array() {
            for item in items {
                let mut view: McpOauthClientView =
                    serde_json::from_value(item.clone()).map_err(|error| error.to_string())?;
                view.device_id = device_id.clone();
                clients.push(view);
            }
        }
    }
    Ok(clients)
}

#[tauri::command]
pub(crate) async fn mcp_oauth_revoke_client(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    relay_id: Option<String>,
    device_id: String,
    client_id: String,
) -> Result<(), String> {
    require_main(&window)?;
    let reply = remote
        .call_peer(
            relay_id.as_deref(),
            &device_id,
            Payload::McpOauthRevoke {
                client_id,
                expires_at: oauth_expiry(),
            },
        )
        .await?;
    state_details(reply, "mcpOauthRevoke")?;
    Ok(())
}

fn standin_policy(reply: Payload) -> Result<StandInPolicy, String> {
    match reply {
        Payload::State { details, .. } if details["kind"] == "standIn" => {
            serde_json::from_value(details["policy"].clone()).map_err(|error| error.to_string())
        }
        _ => Err("The host did not return stand-in settings.".into()),
    }
}
