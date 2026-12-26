//! Owner controls for MCP agents and per-Orbit stand-in policy.
use crate::relay_connections::RelayConnections;
use crate::relay_remote::RelayRemote;
use serde::Serialize;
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

fn standin_policy(reply: Payload) -> Result<StandInPolicy, String> {
    match reply {
        Payload::State { details, .. } if details["kind"] == "standIn" => {
            serde_json::from_value(details["policy"].clone()).map_err(|error| error.to_string())
        }
        _ => Err("The host did not return stand-in settings.".into()),
    }
}
