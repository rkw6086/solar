//! One authenticated mailbox shared by desktop hosts and mobile chat companions.
#[path = "relay_companion.rs"]
mod companion;
#[path = "relay_mailbox.rs"]
mod mailbox;
#[path = "relay_secret_client.rs"]
pub(crate) mod secrets;
#[path = "relay_sync.rs"]
pub(crate) mod synchronization;
#[cfg(all(test, feature = "desktop"))]
#[path = "relay_mailbox_tests.rs"]
mod tests;
#[cfg(any(target_os = "android", test))]
#[path = "android_widgets.rs"]
pub(crate) mod widgets;
#[cfg(all(test, feature = "desktop"))]
pub(crate) use tests::verify_pairing_mailboxes;

#[cfg(feature = "desktop")]
use crate::relay_host::RelayHost;
use crate::{
    AttachmentUpload,
    chat_upload::MAX_ATTACHMENTS,
    model::{Approval, Conversation, Message, ProjectDiff, Task},
    relay_connections::{RelayConnections, relay_name},
    remote_attention::RemoteAttention,
    validation::{validate_id, validate_text},
};
use base64::{
    Engine as _,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use companion::LocalHost;
use mailbox::Session;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::{Digest, Sha256};
use solar_relay_client::{
    RelayStatus,
    journal::{CHUNK_MAX, FILE_MAX, TOTAL_MAX},
};
use solar_relay_protocol::{
    ContainerSettings, ContainerSettingsUpdate, DISCOVERY_TTL_SECS, Payload, PublicDevice,
    ResourceKind, Role, TaskAction,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use synchronization::{SyncPhase, Synchronization};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tokio::sync::RwLock;

const REQUEST_WAIT: Duration = Duration::from_secs(32);
const POLL_INTERVAL: Duration = Duration::from_millis(1600);
pub(crate) const PRERENAME_UNKNOWN_WARNING: &str = "Solar could not confirm that every device on this Relay has been updated. An older host would lose access if you approve this membership. Continue only if every desktop on this Relay is already updated.";

#[derive(Clone, Default)]
pub(crate) struct RelayRemote(Arc<RemoteInner>);

#[derive(Default)]
struct RemoteInner {
    started: AtomicBool,
    sessions: RwLock<BTreeMap<String, Arc<RunningRelay>>>,
    #[cfg(target_os = "android")]
    widgets: widgets::Feed,
}

impl RelayRemote {
    #[cfg(feature = "desktop")]
    pub(crate) fn start(
        &self,
        app: AppHandle,
        connections: RelayConnections,
        host: Arc<RelayHost>,
    ) {
        self.start_runtime(app, connections, LocalHost::Desktop(host));
    }

    #[cfg(all(feature = "relay-mobile", not(feature = "desktop")))]
    pub(crate) fn start_companion(&self, app: AppHandle, connections: RelayConnections) {
        self.start_runtime(app, connections, LocalHost::Companion);
    }

    fn start_runtime(&self, app: AppHandle, connections: RelayConnections, host: LocalHost) {
        if self.0.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let remote = self.clone();
        tauri::async_runtime::spawn(async move {
            let mut previous_failure = None;
            #[cfg(target_os = "android")]
            let mut widgets_started = false;
            loop {
                let active = remote.0.sessions.read().await.keys().cloned().collect();
                let mut failure = None;
                match connections.connected_relays(&active).await {
                    Ok(new_connections) => {
                        for connection in new_connections {
                            let relay_id = connection.trust.audience.clone();
                            match Session::open(connection) {
                                Ok((session, journal)) => {
                                    let relay_host = host
                                        .for_connection(&relay_id, session.connection.is_legacy());
                                    let running = Arc::new(RunningRelay {
                                        session,
                                        synchronization: Synchronization::new(relay_id.clone()),
                                        #[cfg(target_os = "android")]
                                        vpn: Default::default(),
                                    });
                                    remote
                                        .0
                                        .sessions
                                        .write()
                                        .await
                                        .insert(relay_id.clone(), running.clone());
                                    #[cfg(target_os = "android")]
                                    widgets::refresh(&app);
                                    let remote = remote.clone();
                                    let app = app.clone();
                                    tauri::async_runtime::spawn(async move {
                                        run_session(&app, &relay_id, &running, relay_host, journal)
                                            .await;
                                        remote.0.sessions.write().await.remove(&relay_id);
                                        #[cfg(target_os = "android")]
                                        widgets::refresh(&app);
                                    });
                                }
                                Err(_) => failure = Some("open_mailbox"),
                            }
                        }
                        // Don't publish an empty directory before opening the saved Relays.
                        #[cfg(target_os = "android")]
                        if !widgets_started
                            && (failure.is_none() || !remote.0.sessions.read().await.is_empty())
                        {
                            widgets_started = true;
                            widgets::start(app.clone(), remote.clone());
                        }
                    }
                    Err(_) => failure = Some("load_connection"),
                }
                if failure != previous_failure {
                    if let Some(phase) = failure {
                        report_mailbox(false, phase);
                    }
                    previous_failure = failure;
                }
                tokio::time::sleep(POLL_INTERVAL).await;
            }
        });
    }

    async fn selected_session(&self, relay_id: Option<&str>) -> Option<Arc<RunningRelay>> {
        let sessions = self.0.sessions.read().await;
        match relay_id {
            Some(id) => sessions.get(id).cloned(),
            None => sessions.values().next().cloned(),
        }
    }

    /// Pre-rename desktops cannot deserialize Role::Agent or Role::Orbit
    /// membership records, including revoked ones that remain in the roster.
    pub(crate) async fn refuse_prerename_membership(
        &self,
        relay_id: &str,
        role: Role,
        continue_unknown: bool,
    ) -> Result<(), String> {
        if !matches!(role, Role::Agent | Role::Orbit) {
            return Ok(());
        }
        let running = self.wait_for_session(relay_id).await?;
        match running.session.assess_prerename_hosts().await? {
            mailbox::PrerenameGuard::Clear => Ok(()),
            mailbox::PrerenameGuard::Block => Err(
                "Update the pre-rename Solar host on this Relay before approving an MCP agent or container Orbit. Older hosts cannot read those membership records."
                    .into(),
            ),
            mailbox::PrerenameGuard::Warn if continue_unknown => Ok(()),
            mailbox::PrerenameGuard::Warn => Err(PRERENAME_UNKNOWN_WARNING.into()),
        }
    }

    async fn wait_for_session(&self, relay_id: &str) -> Result<Arc<RunningRelay>, String> {
        for _ in 0..25 {
            if let Some(running) = self.0.sessions.read().await.get(relay_id).cloned() {
                return Ok(running);
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        Err(
            "Solar could not open this Relay session to check for a pre-rename host. Reopen Solar and try again."
                .into(),
        )
    }

    #[cfg(any(feature = "desktop", target_os = "android"))]
    pub(crate) fn try_orbits(&self) -> Option<Vec<RemoteOrbit>> {
        let sessions = self.0.sessions.try_read().ok()?;
        Some(orbit_directory(&sessions))
    }

    async fn target(
        &self,
        host_id: &str,
        orbit_id: &str,
    ) -> Result<(Arc<Session>, PublicDevice), String> {
        validate_id(host_id)?;
        validate_id(orbit_id)?;
        let sessions: Vec<_> = self.0.sessions.read().await.values().cloned().collect();
        for running in sessions {
            let session = &running.session;
            if let Some(peer) = session.peer_for_route(host_id) {
                let peer = session.target(&peer, orbit_id).await?;
                return Ok((session.clone(), peer));
            }
        }
        Err("This Orbit’s Relay or host is unavailable.".into())
    }

    #[cfg(target_os = "android")]
    pub(crate) fn vpn_orbit_name(&self, host: &str, orbit: &str) -> Option<String> {
        self.try_orbits()?
            .into_iter()
            .find(|s| {
                s.host_id == host
                    && s.orbit_id == orbit
                    && s.online
                    && s.kind != Some("team")
                    && !s.container
            })
            .map(|s| s.name)
    }

    // Bind the network session to the local pairing as well as the host grant.
    // Changing the local Relay account must not keep a previous tunnel alive.
    #[cfg(target_os = "android")]
    pub(crate) async fn register_android_tunnel(
        &self,
        peer: &crate::tunnel::Peer,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<(), String> {
        let connections = self.0.sessions.read().await;
        let running = connections
            .get(&peer.relay)
            .ok_or(crate::tunnel::UNAVAILABLE)?;
        let session = &running.session;
        let mut active = running.vpn.lock().map_err(|_| crate::tunnel::UNAVAILABLE)?;
        if session.connection.relay.identity.public().id != peer.device
            || !session.connection.is_current()
            || !session
                .authorized_hosts()
                .is_some_and(|hosts| hosts.contains(&peer.host))
            || session.is_team(&peer.host, &peer.orbit)
            || active
                .as_ref()
                .is_some_and(|(_, current)| !current.is_cancelled())
        {
            return Err(crate::tunnel::UNAVAILABLE.into());
        }
        *active = Some((peer.host.clone(), cancel));
        Ok(())
    }

    #[cfg(any(feature = "desktop", target_os = "android"))]
    pub(crate) async fn connect_tunnel(
        &self,
        host_id: &str,
        orbit_id: &str,
        id: uuid::Uuid,
    ) -> Result<
        (
            crate::tunnel::Peer,
            solar_relay_client::BrowserStream,
            Box<solar_relay_protocol::TunnelKeys>,
        ),
        String,
    > {
        let (session, peer) = self.target(host_id, orbit_id).await?;
        if peer.role == Role::Orbit || session.is_team(&peer.id, orbit_id) {
            return Err("Choose a shared desktop Orbit to use its network.".into());
        }
        let relay = &session.connection.relay;
        let route = crate::tunnel::Peer {
            relay: relay.audience.clone(),
            host: peer.id.clone(),
            device: relay.identity.public().id.clone(),
            orbit: orbit_id.into(),
        };
        let request = Payload::OpenTunnel {
            expires_at: chrono::Utc::now().timestamp() + 30,
            session_id: id.to_string(),
        };
        let reply = orbit_call(&session, &peer, orbit_id, request)
            .await
            .map_err(|error| match error.as_str() {
                crate::tunnel::MISSING_ROUTE => crate::tunnel::MISSING_ROUTE,
                _ => crate::tunnel::UNAVAILABLE,
            })?;
        let Payload::TunnelReady { keys, .. } = reply else {
            return Err(crate::tunnel::UNAVAILABLE.into());
        };
        let stream = relay
            .connect_browser_stream(&peer.id, &id.to_string())
            .await
            .map_err(crate::tunnel::stream_error)?;
        Ok((route, stream, keys))
    }

    pub(crate) async fn request(
        &self,
        host_id: &str,
        orbit_id: &str,
        payload: Payload,
    ) -> Result<Payload, String> {
        let (session, peer) = self.target(host_id, orbit_id).await?;
        orbit_call(&session, &peer, orbit_id, payload).await
    }

    pub(crate) async fn call_peer(
        &self,
        relay_id: Option<&str>,
        device_id: &str,
        payload: Payload,
    ) -> Result<Payload, String> {
        validate_id(device_id)?;
        let running = self
            .selected_session(relay_id)
            .await
            .ok_or("Pair this device with the Relay before managing MCP agents.")?;
        let peer = running.session.paired_peer(device_id).await?;
        if !peer.role.is_agent() {
            return Err("That device is not an MCP agent.".into());
        }
        running.session.call(&peer, payload, REQUEST_WAIT).await
    }
}

struct RunningRelay {
    session: Arc<Session>,
    synchronization: Synchronization,
    #[cfg(target_os = "android")]
    vpn: std::sync::Mutex<Option<(String, tokio_util::sync::CancellationToken)>>,
}

#[cfg(target_os = "android")]
impl RunningRelay {
    fn retain_vpn_peer(&self, hosts: &[String]) {
        let mut active = self.vpn.lock().unwrap_or_else(|e| e.into_inner());
        if active
            .as_ref()
            .is_some_and(|(host, token)| token.is_cancelled() || !hosts.contains(host))
            && let Some((_, token)) = active.take()
        {
            token.cancel();
        }
    }
}

fn qualified_host(relay_id: &str, host_id: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(relay_id.as_bytes());
    hash.update([0]);
    hash.update(host_id.as_bytes());
    format!("{:x}", hash.finalize())
}

async fn run_session(
    app: &AppHandle,
    relay_id: &str,
    running: &RunningRelay,
    host: LocalHost,
    mut journal: solar_relay_client::journal::Journal,
) {
    let session = &running.session;
    let sync = &running.synchronization;
    let notify: mailbox::Notify = {
        let app = app.clone();
        let relay_id = relay_id.to_owned();
        Arc::new(move |host_id, orbit_id| {
            let key = if host_id.is_empty() {
                String::new()
            } else {
                qualified_host(&relay_id, host_id)
            };
            announce(&app, &key, orbit_id);
        })
    };
    let notify_attention: mailbox::AttentionNotify = {
        let app = app.clone();
        let relay_id = relay_id.to_owned();
        Arc::new(move |host_id, notices, approvals| {
            app.state::<RemoteAttention>().receive(
                &app,
                &relay_id,
                &qualified_host(&relay_id, host_id),
                notices,
                approvals,
            );
        })
    };
    session.set_attention_notify(notify_attention);
    sync.background(
        app,
        SyncPhase::Connecting,
        "Connecting to Relay and checking paired devices…",
    );
    let mut delay = POLL_INTERVAL;
    let mut previous = None;
    while session.connection.is_current() {
        let result = session.sync(&notify, &host, &mut journal).await;
        let ok = result.is_ok();
        if previous != Some(ok) {
            if ok && previous.is_some() {
                sync.background(
                    app,
                    SyncPhase::Connecting,
                    "Relay reconnected. Checking for remote Orbits…",
                );
            } else if !ok {
                sync.background(
                    app,
                    SyncPhase::Unavailable,
                    "Solar can’t reach this Relay. It will retry automatically.",
                );
            }
            report_mailbox(
                ok,
                if previous.is_none() {
                    "initial_sync"
                } else {
                    "sync"
                },
            );
            previous = Some(ok);
        }
        if let Err(error) = result {
            session.set_reachable(&notify, false);
            if error.downcast_ref::<RelayStatus>().is_some_and(|status| {
                matches!(
                    status.0,
                    reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
                )
            }) {
                #[cfg(feature = "desktop")]
                if let LocalHost::Desktop(host) = &host {
                    host.retain_control_peers(&[]);
                }
                session.clear_cached_peers(&notify).await;
                #[cfg(target_os = "android")]
                running.retain_vpn_peer(&[]);
                app.state::<RemoteAttention>()
                    .retain_hosts(app, relay_id, &[]);
            }
            delay = (delay * 2).min(Duration::from_secs(20));
        } else {
            if let Some(hosts) = session.authorized_hosts() {
                #[cfg(target_os = "android")]
                running.retain_vpn_peer(&hosts);
                #[cfg(feature = "desktop")]
                if let LocalHost::Desktop(host) = &host {
                    host.retain_control_peers(&hosts);
                }
                let keys: Vec<_> = hosts
                    .iter()
                    .map(|host| qualified_host(relay_id, host))
                    .collect();
                app.state::<RemoteAttention>()
                    .retain_hosts(app, relay_id, &keys);
            }
            sync.initial_discovery(app, session.initial_discovery_progress());
            delay = POLL_INTERVAL;
        }
        session.wait_for_work(delay).await;
    }
    #[cfg(feature = "desktop")]
    if let LocalHost::Desktop(host) = &host {
        host.retain_control_peers(&[]);
    }
    #[cfg(target_os = "android")]
    running.retain_vpn_peer(&[]);
    session.retire(&notify);
    app.state::<RemoteAttention>()
        .retain_hosts(app, relay_id, &[]);
    sync.background(app, SyncPhase::Unpaired, "Pair this device to sync Orbits.");
    notify("", None);
}

fn report_mailbox(ready: bool, phase: &'static str) {
    let (level, event, message) = if ready {
        (
            "info",
            "relay_mailbox_ready",
            "Solar Relay mailbox is reachable",
        )
    } else {
        (
            "warn",
            "relay_mailbox_unavailable",
            "Solar Relay mailbox is unavailable",
        )
    };
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    crate::remote_logging::event(level, event, message, serde_json::json!({ "phase": phase }));
    #[cfg(any(target_os = "android", target_os = "ios"))]
    let _ = (level, event, message, phase);
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteOrbit {
    pub(crate) host_id: String,
    pub(crate) orbit_id: String,
    pub(crate) name: String,
    pub(crate) relay_id: String,
    relay_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    objective: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    orbit_ids: Vec<String>,
    role: String,
    color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_seed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    container: bool,
    configurable: bool,
    online: bool,
}

impl RemoteOrbit {
    #[cfg(feature = "desktop")]
    pub(crate) fn is_team(&self) -> bool {
        self.kind == Some("team")
    }

    pub(crate) fn set_relay(&mut self, relay_id: &str) {
        self.relay_id = relay_id.to_owned();
        self.relay_name = relay_name(relay_id);
    }

    pub(crate) fn from_attention(
        host_id: &str,
        orbit: solar_relay_protocol::HostedOrbit,
    ) -> Option<Self> {
        mailbox::display_orbit(host_id, None, orbit)
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RemoteUpdate<'a> {
    host_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    orbit_id: Option<&'a str>,
}

fn announce(app: &AppHandle, host_id: &str, orbit_id: Option<&str>) {
    #[cfg(target_os = "android")]
    if orbit_id.is_none() {
        widgets::refresh(app);
    }
    let _ = app.emit_to(
        "main",
        "solar://relay-remote-updated",
        RemoteUpdate { host_id, orbit_id },
    );
}

fn require_main(window: &WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Open Solar’s main window to use remote Orbits.".into());
    }
    Ok(())
}

fn route(
    session: &Session,
    peer: &PublicDevice,
    orbit_id: &str,
    payload: Payload,
) -> Result<Payload, String> {
    if peer.role == Role::Orbit {
        Ok(payload)
    } else if session.is_team(&peer.id, orbit_id) {
        Payload::for_team(orbit_id.to_owned(), payload).map_err(|error| error.to_string())
    } else {
        Payload::for_orbit(orbit_id.to_owned(), payload).map_err(|error| error.to_string())
    }
}

async fn orbit_call(
    session: &Session,
    peer: &PublicDevice,
    orbit_id: &str,
    request: Payload,
) -> Result<Payload, String> {
    session.target(&peer.id, orbit_id).await?;
    let reply = session
        .call(peer, route(session, peer, orbit_id, request)?, REQUEST_WAIT)
        .await?;
    if let Payload::ChatResult {
        error: Some(error), ..
    } = &reply
    {
        return Err(error.chars().take(1_024).collect());
    }
    Ok(reply)
}

fn state_details<T: DeserializeOwned>(payload: Payload, expected_kind: &str) -> Result<T, String> {
    match payload {
        Payload::State { details, .. } if details["kind"] == expected_kind => {
            serde_json::from_value(details)
                .map_err(|_| "The remote Orbit returned invalid state.".to_owned())
        }
        _ => Err("The remote Orbit returned an unexpected response.".into()),
    }
}

#[tauri::command]
pub(crate) async fn relay_remote_orbits(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
) -> Result<Vec<RemoteOrbit>, String> {
    require_main(&window)?;
    let sessions = remote.0.sessions.read().await;
    Ok(orbit_directory(&sessions))
}

fn orbit_directory(sessions: &BTreeMap<String, Arc<RunningRelay>>) -> Vec<RemoteOrbit> {
    let mut orbits = Vec::new();
    for running in sessions.values() {
        let relay_id = &running.session.connection.trust.audience;
        orbits.extend(running.session.orbits().into_iter().map(|mut orbit| {
            orbit.host_id = qualified_host(relay_id, &orbit.host_id);
            orbit.set_relay(relay_id);
            orbit
        }));
    }
    orbits
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsReply {
    orbit_id: String,
    settings: ContainerSettings,
}

async fn worker_settings(
    remote: &RelayRemote,
    host_id: &str,
    orbit_id: &str,
    update: Option<ContainerSettingsUpdate>,
) -> Result<ContainerSettings, String> {
    let (session, peer) = remote.target(host_id, orbit_id).await?;
    // Check the verified device, even if the UI or a desktop inventory is spoofed.
    if peer.role != Role::Orbit || peer.id != orbit_id {
        return Err("Only a container Orbit can be configured through Relay.".into());
    }
    if !session
        .orbits()
        .iter()
        .any(|s| s.host_id == peer.id && s.orbit_id == orbit_id && s.configurable)
    {
        return Err("Update this container Orbit to manage its settings through Relay.".into());
    }
    if let Some(draft) = &update {
        draft.validate()?;
    }
    let request = Payload::ContainerSettings {
        orbit_id: orbit_id.into(),
        expires_at: chrono::Utc::now().timestamp() + DISCOVERY_TTL_SECS,
        update: update.map(Box::new),
    };
    let reply = orbit_call(&session, &peer, orbit_id, request).await?;
    let reply: SettingsReply = state_details(reply, "containerSettings")?;
    if reply.orbit_id != orbit_id {
        return Err("The container replied for a different Orbit.".into());
    }
    Ok(reply.settings)
}

#[tauri::command]
pub(crate) async fn relay_remote_orbit_settings(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    orbit_id: String,
) -> Result<ContainerSettings, String> {
    require_main(&window)?;
    worker_settings(&remote, &host_id, &orbit_id, None).await
}

#[tauri::command]
pub(crate) async fn relay_remote_save_orbit_settings(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    orbit_id: String,
    settings: ContainerSettingsUpdate,
) -> Result<ContainerSettings, String> {
    require_main(&window)?;
    worker_settings(&remote, &host_id, &orbit_id, Some(settings)).await
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteThreads {
    conversations: Vec<Conversation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_conversations: Option<Vec<Conversation>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
}

#[tauri::command]
pub(crate) async fn relay_remote_threads(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    orbit_id: String,
    before: Option<String>,
    limit: Option<u16>,
    routine_id: Option<String>,
) -> Result<RemoteThreads, String> {
    require_main(&window)?;
    check_id(before.as_deref())?;
    check_id(routine_id.as_deref())?;
    let payload = match routine_id {
        Some(routine_id) => Payload::RoutineThreads {
            routine_id,
            before,
            limit,
        },
        None => Payload::Threads { before, limit },
    };
    let reply = remote.request(&host_id, &orbit_id, payload).await?;
    state_details(reply, "threads")
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteResources {
    #[serde(skip_serializing_if = "Option::is_none")]
    can_manage_secrets: Option<bool>,
    items: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
}

#[tauri::command]
pub(crate) async fn relay_remote_resources(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    orbit_id: String,
    kind: ResourceKind,
    before: Option<String>,
) -> Result<RemoteResources, String> {
    require_main(&window)?;
    check_id(before.as_deref())?;
    let reply = remote
        .request(
            &host_id,
            &orbit_id,
            Payload::OrbitResources { kind, before },
        )
        .await?;
    state_details(reply, "orbitResources")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteProjectDiff {
    project_id: String,
    diff: ProjectDiff,
}

#[tauri::command]
pub(crate) async fn relay_remote_project_diff(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    orbit_id: String,
    project_id: String,
) -> Result<ProjectDiff, String> {
    require_main(&window)?;
    validate_id(&project_id)?;
    let reply = remote
        .request(
            &host_id,
            &orbit_id,
            Payload::ProjectDiff {
                project_id: project_id.clone(),
            },
        )
        .await?;
    let response: RemoteProjectDiff = state_details(reply, "projectDiff")?;
    if response.project_id != project_id
        || response
            .diff
            .checkouts
            .iter()
            .any(|checkout| checkout.orbit_id.as_deref() != Some(&orbit_id))
    {
        return Err("The response belongs to a different project or Orbit.".into());
    }
    Ok(response.diff)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteHistory {
    conversation_id: String,
    messages: Vec<Message>,
    tasks: Vec<Task>,
    approvals: Vec<Approval>,
    #[serde(default)]
    checklist_items: Vec<Value>,
    #[serde(default)]
    checklist_truncated: bool,
    #[serde(default)]
    terminal_enabled: bool,
    #[serde(default)]
    tunnel_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_before: Option<String>,
    #[serde(default = "default_provider_connected")]
    provider_connected: bool,
}

fn default_provider_connected() -> bool {
    true
}

#[tauri::command]
pub(crate) async fn relay_remote_history(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    orbit_id: String,
    conversation_id: Option<String>,
    before: Option<String>,
    limit: Option<u16>,
) -> Result<RemoteHistory, String> {
    require_main(&window)?;
    check_id(conversation_id.as_deref())?;
    check_id(before.as_deref())?;
    let (session, peer) = remote.target(&host_id, &orbit_id).await?;
    let (reply, page_size) = tokio::time::timeout(REQUEST_WAIT, async {
        let mut page_size = limit.unwrap_or(24).clamp(1, 100);
        loop {
            let payload = Payload::Status {
                conversation_id: conversation_id.clone(),
                before: before.clone(),
                limit: Some(page_size),
            };
            match orbit_call(&session, &peer, &orbit_id, payload).await {
                Ok(reply) => break Ok((reply, page_size)),
                Err(error)
                    if matches!(
                        error.as_str(),
                        "The reply is too large. Request a smaller history page."
                            | "The response is too large to relay. Request a smaller history page."
                    ) =>
                {
                    if page_size == 1 {
                        break Err("A remote history message is too large to display.".into());
                    }
                    page_size /= 2;
                }
                Err(error) => break Err(error),
            }
        }
    })
    .await
    .map_err(|_| "The remote Orbit did not return its history in time.")??;
    let mut history: RemoteHistory = state_details(reply, "status")?;
    if conversation_id
        .as_ref()
        .is_some_and(|id| id != &history.conversation_id)
    {
        return Err("The remote Orbit returned the wrong conversation.".into());
    }
    history.next_before =
        (history.messages.len() == usize::from(page_size)).then(|| history.messages[0].id.clone());
    #[cfg(target_os = "android")]
    if before.is_none() {
        remote
            .0
            .widgets
            .observe_tasks(&host_id, &orbit_id, &history);
    }
    Ok(history)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteChat {
    conversation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    submission: Option<Value>,
}

#[tauri::command]
pub(crate) async fn relay_remote_send(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    orbit_id: String,
    conversation_id: Option<String>,
    text: String,
    files: Option<Vec<AttachmentUpload>>,
    recipient_orbit_id: Option<String>,
) -> Result<RemoteChat, String> {
    require_main(&window)?;
    check_id(conversation_id.as_deref())?;
    check_id(recipient_orbit_id.as_deref())?;
    let files = prepare_uploads(files.unwrap_or_default())?;
    if files.is_empty() || !text.trim().is_empty() {
        validate_text(&text, "Message", 64_000)?;
    } else if text.len() > 64_000 {
        return Err("Message must contain at most 64000 bytes.".into());
    }
    let (session, peer) = remote.target(&host_id, &orbit_id).await?;
    if recipient_orbit_id.is_some() && !session.is_team(&peer.id, &orbit_id) {
        return Err("Choose a recipient in a Team chat.".into());
    }
    let mut attachment_transfers = Vec::with_capacity(files.len());
    for (name, bytes) in files {
        let transfer_id = uuid::Uuid::new_v4().to_string();
        let total = bytes.len().div_ceil(CHUNK_MAX) as u16;
        for (index, chunk) in bytes.chunks(CHUNK_MAX).enumerate() {
            session.target(&peer.id, &orbit_id).await?;
            let part = Payload::FilePart {
                transfer_id: transfer_id.clone(),
                index: index as u16,
                total,
                name: name.clone(),
                data: BASE64_URL_SAFE_NO_PAD.encode(chunk),
            };
            session
                .send(&peer, route(&session, &peer, &orbit_id, part)?)
                .await?;
        }
        attachment_transfers.push(transfer_id);
    }
    let reply = orbit_call(
        &session,
        &peer,
        &orbit_id,
        Payload::Chat {
            text,
            conversation_id: conversation_id.clone(),
            recipient_orbit_id,
            attachments: Vec::new(),
            attachment_transfers,
        },
    )
    .await?;
    let result: RemoteChat = match reply {
        Payload::ChatResult {
            conversation_id: Some(conversation_id),
            error: None,
            ..
        } => RemoteChat {
            conversation_id,
            submission: None,
        },
        reply => state_details(reply, "chatAccepted")?,
    };
    if conversation_id
        .as_ref()
        .is_some_and(|id| id != &result.conversation_id)
    {
        return Err("The remote Orbit accepted the message on a different conversation.".into());
    }
    Ok(result)
}

#[tauri::command]
pub(crate) async fn relay_remote_action(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    orbit_id: String,
    task_id: String,
    action: TaskAction,
) -> Result<(), String> {
    require_main(&window)?;
    validate_id(&task_id)?;
    let expected = match action {
        TaskAction::Stop => "stopRequested",
        TaskAction::Resume => "taskResumed",
    };
    let reply = remote
        .request(&host_id, &orbit_id, Payload::Action { task_id, action })
        .await?;
    state_details::<Value>(reply, expected)?;
    Ok(())
}

/// This route is for an explicit user action in a direct desktop Orbit chat.
/// It never submits keystrokes to chat, the agent tool dispatcher or model.
#[tauri::command]
pub(crate) async fn relay_remote_terminal(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    orbit_id: String,
    action: solar_relay_protocol::TerminalAction,
) -> Result<Value, String> {
    #[cfg(feature = "desktop")]
    let permit =
        crate::desktop_viewer::Permit::terminal(&window, Some(&host_id), &orbit_id, &action)?;
    #[cfg(not(feature = "desktop"))]
    require_main(&window)?;
    let (session, peer) = remote.target(&host_id, &orbit_id).await?;
    if peer.role == Role::Orbit || session.is_team(&peer.id, &orbit_id) {
        return Err("Open a shared desktop Orbit to use its terminal.".into());
    }
    let request = Payload::Terminal {
        expires_at: chrono::Utc::now().timestamp() + 25,
        action,
    };
    let reply = orbit_call(&session, &peer, &orbit_id, request).await?;
    let details = state_details(reply, "terminal")?;
    #[cfg(feature = "desktop")]
    permit.terminal_reply(&details)?;
    Ok(details)
}

#[tauri::command]
pub(crate) async fn relay_remote_approval(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    orbit_id: String,
    approval_id: String,
    allow: bool,
    reviewed_command: Option<bool>,
) -> Result<(), String> {
    require_main(&window)?;
    validate_id(&approval_id)?;
    let reply = remote
        .request(
            &host_id,
            &orbit_id,
            Payload::Approval {
                approval_id,
                allow,
                reviewed_command: reviewed_command.unwrap_or_default(),
                reason: None,
            },
        )
        .await?;
    state_details::<Value>(reply, "approvalResolved")?;
    Ok(())
}

#[cfg(feature = "desktop")]
impl RelayRemote {
    pub(crate) async fn close_terminal(&self, host: &str, orbit: &str, id: String) {
        let request = Payload::Terminal {
            expires_at: chrono::Utc::now().timestamp() + 25,
            action: solar_relay_protocol::TerminalAction::Close { session_id: id },
        };
        let _ = self.request(host, orbit, request).await;
    }
}

#[cfg(any(all(feature = "relay-mobile", not(feature = "desktop")), test))]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteAttachmentData {
    name: String,
    data_base64: String,
    mime_type: &'static str,
}

/// Mobile viewers receive only the explicitly requested, authenticated file.
/// A second user gesture in the viewer opens the platform share/save action.
#[cfg(all(feature = "relay-mobile", not(feature = "desktop")))]
#[tauri::command]
pub(crate) async fn relay_remote_attachment_data(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    orbit_id: String,
    conversation_id: String,
    attachment_id: String,
) -> Result<RemoteAttachmentData, String> {
    require_main(&window)?;
    validate_id(&conversation_id)?;
    validate_id(&attachment_id)?;
    let reply = remote
        .request(
            &host_id,
            &orbit_id,
            Payload::AttachmentRequest {
                conversation_id,
                attachment_id,
            },
        )
        .await?;
    attachment_data(reply)
}

#[cfg(any(all(feature = "relay-mobile", not(feature = "desktop")), test))]
fn attachment_data(reply: Payload) -> Result<RemoteAttachmentData, String> {
    let Payload::File { name, data, .. } = reply else {
        return Err("The remote Orbit did not return a file.".into());
    };
    if !valid_filename(&name) {
        return Err("The remote Orbit returned an invalid file name.".into());
    }
    let bytes = decode_file(&data, &BASE64_URL_SAFE_NO_PAD)?;
    // Treat executable documents as downloads, never as web content. Image
    // previews use a verified header instead of a remotely supplied MIME type.
    let mime_type = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        "application/octet-stream"
    };
    Ok(RemoteAttachmentData {
        name,
        data_base64: BASE64_STANDARD.encode(bytes),
        mime_type,
    })
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn relay_remote_attachment(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    orbit_id: String,
    conversation_id: String,
    attachment_id: String,
) -> Result<(), String> {
    use std::io::Write;
    use tauri_plugin_dialog::DialogExt;

    require_main(&window)?;
    validate_id(&conversation_id)?;
    validate_id(&attachment_id)?;
    let reply = remote
        .request(
            &host_id,
            &orbit_id,
            Payload::AttachmentRequest {
                conversation_id,
                attachment_id,
            },
        )
        .await?;
    let Payload::File { name, data, .. } = reply else {
        return Err("The remote Orbit did not return a file.".into());
    };
    if !valid_filename(&name) {
        return Err("The remote Orbit returned an invalid file name.".into());
    }
    let bytes = decode_file(&data, &BASE64_URL_SAFE_NO_PAD)?;
    let (selected, selection) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Save attachment")
        .set_file_name(name)
        .save_file(move |path| {
            let _ = selected.send(path);
        });
    let Some(path) = selection
        .await
        .map_err(|_| "The save dialog closed unexpectedly.")?
    else {
        return Ok(());
    };
    let path = path
        .into_path()
        .map_err(|_| "Choose a local file to save the attachment.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut file = std::fs::File::create_new(&path).map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => {
                "That file already exists. Choose a new name to save the attachment."
            }
            _ => "Solar could not create the selected file.",
        })?;
        if file.write_all(&bytes).is_err() {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err("Solar could not write the attachment.");
        }
        Ok(())
    })
    .await
    .map_err(|_| "Saving the attachment was interrupted.")??;
    Ok(())
}

fn check_id(value: Option<&str>) -> Result<(), String> {
    if let Some(id) = value {
        validate_id(id)?;
    }
    Ok(())
}

fn valid_filename(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 255
        && !name.chars().any(char::is_control)
        && !name.contains(['/', '\\'])
        && !matches!(name, "." | "..")
}

fn decode_file(data: &str, encoding: &impl base64::Engine) -> Result<Vec<u8>, String> {
    if data.len() > FILE_MAX.div_ceil(3) * 4 {
        return Err("A Relay attachment exceeds 10 MiB.".into());
    }
    let bytes = encoding
        .decode(data)
        .map_err(|_| "Relay attachment encoding is invalid.")?;
    if bytes.is_empty() || bytes.len() > FILE_MAX {
        return Err("A Relay attachment must contain between one byte and 10 MiB.".into());
    }
    Ok(bytes)
}

fn prepare_uploads(files: Vec<AttachmentUpload>) -> Result<Vec<(String, Vec<u8>)>, String> {
    if files.len() > MAX_ATTACHMENTS {
        return Err("Attach at most eight files per message.".into());
    }
    let mut budget = TOTAL_MAX;
    let mut uploads = Vec::with_capacity(files.len());
    for file in files {
        if !valid_filename(&file.name) {
            return Err("An attachment name is invalid.".into());
        }
        let bytes = decode_file(&file.data_base64, &BASE64_STANDARD)?;
        budget = budget
            .checked_sub(bytes.len())
            .ok_or("Attachments total more than 20 MiB.")?;
        uploads.push((file.name, bytes));
    }
    Ok(uploads)
}

#[cfg(test)]
mod companion_contract_tests {
    use super::*;

    fn file(name: &str, bytes: &[u8]) -> Payload {
        Payload::File {
            request_id: Some("request".into()),
            name: name.into(),
            data: BASE64_URL_SAFE_NO_PAD.encode(bytes),
        }
    }

    #[tokio::test]
    async fn missing_relay_session_does_not_claim_a_prerename_host_exists() {
        let remote = RelayRemote::default();
        let error = remote
            .refuse_prerename_membership("https://relay.example", Role::Agent, false)
            .await
            .unwrap_err();
        assert!(error.contains("could not open this Relay session"));
        assert!(!error.contains("Update the pre-rename Solar host"));
    }

    #[test]
    fn prerename_history_and_chat_replies_deserialize_after_sprite_decode() {
        let history = solar_relay_protocol::Payload::State {
            request_id: Some("status".into()),
            name: "Nova".into(),
            version: "1.0.9".into(),
            details: serde_json::json!({
                "kind": "status",
                "spriteId": "nova",
                "conversationId": "dm",
                "messages": [{
                    "id": "m1",
                    "conversationId": "dm",
                    "spriteId": "nova",
                    "role": "assistant",
                    "content": "Hello from the old host",
                    "createdAt": "2026-12-01T00:00:00Z"
                }],
                "tasks": [{
                    "id": "t1",
                    "conversationId": "dm",
                    "spriteId": "nova",
                    "status": "completed",
                    "summary": "Work",
                    "error": null,
                    "createdAt": "2026-12-01T00:00:00Z"
                }],
                "approvals": [],
                "checklistItems": [],
                "providerConnected": true
            }),
        };
        let client = solar_relay_protocol::Identity::generate(solar_relay_protocol::Role::Client);
        let host = solar_relay_protocol::Identity::generate(solar_relay_protocol::Role::Owner);
        let envelope = host
            .seal_sprite(client.public(), "https://relay.example", &history)
            .unwrap();
        let (decoded, legacy) = client
            .open_dialect(&envelope, host.public(), "https://relay.example")
            .unwrap();
        assert!(legacy);
        let parsed: RemoteHistory = state_details(decoded, "status").unwrap();
        assert_eq!(parsed.conversation_id, "dm");
        assert_eq!(parsed.messages[0].content, "Hello from the old host");
        assert_eq!(parsed.tasks[0].orbit_id, "nova");

        let accepted = solar_relay_protocol::Payload::State {
            request_id: Some("chat".into()),
            name: "Nova".into(),
            version: "1.0.9".into(),
            details: serde_json::json!({
                "kind": "chatAccepted",
                "spriteId": "nova",
                "conversationId": "dm",
                "submission": { "taskId": "t2", "delivery": "started" }
            }),
        };
        let envelope = host
            .seal_sprite(client.public(), "https://relay.example", &accepted)
            .unwrap();
        let (decoded, _) = client
            .open_dialect(&envelope, host.public(), "https://relay.example")
            .unwrap();
        let parsed: RemoteChat = state_details(decoded, "chatAccepted").unwrap();
        assert_eq!(parsed.conversation_id, "dm");
    }

    #[test]
    fn upgraded_host_history_with_sprite_aliases_loads_for_remote_clients() {
        let history = solar_relay_protocol::Payload::State {
            request_id: Some("status".into()),
            name: "Nova".into(),
            version: "2.0.0".into(),
            details: serde_json::json!({
                "kind": "status",
                "orbitId": "nova",
                "spriteId": "nova",
                "conversationId": "dm",
                "messages": [{
                    "id": "m1",
                    "conversationId": "dm",
                    "spriteId": "nova",
                    "role": "assistant",
                    "content": "Hello after the host update",
                    "createdAt": "2026-12-01T00:00:00Z"
                }],
                "tasks": [{
                    "id": "t1",
                    "conversationId": "dm",
                    "spriteId": "nova",
                    "status": "completed",
                    "summary": "Work",
                    "error": null,
                    "createdAt": "2026-12-01T00:00:00Z"
                }],
                "approvals": [{
                    "id": "a1",
                    "taskId": "t1",
                    "spriteId": "nova",
                    "tool": "shell",
                    "arguments": {"command": "ls"}
                }],
                "checklistItems": [],
                "providerConnected": true
            }),
        };
        let client = solar_relay_protocol::Identity::generate(solar_relay_protocol::Role::Client);
        let host = solar_relay_protocol::Identity::generate(solar_relay_protocol::Role::Owner);
        let envelope = host
            .seal(client.public(), "https://relay.example", &history)
            .unwrap();
        let (decoded, legacy) = client
            .open_dialect(&envelope, host.public(), "https://relay.example")
            .unwrap();
        assert!(!legacy);
        let parsed: RemoteHistory = state_details(decoded, "status").unwrap();
        assert_eq!(parsed.conversation_id, "dm");
        assert_eq!(parsed.messages[0].content, "Hello after the host update");
        assert_eq!(parsed.messages[0].orbit_id.as_deref(), Some("nova"));
        assert_eq!(parsed.tasks[0].orbit_id, "nova");
        assert_eq!(parsed.approvals[0].orbit_id, "nova");
    }

    #[test]
    fn companion_attachment_converts_only_the_requested_file_to_standard_base64() {
        let png = b"\x89PNG\r\n\x1a\nfixture";
        let result = attachment_data(file("photo.png", png)).unwrap();
        assert_eq!(result.name, "photo.png");
        assert_eq!(result.mime_type, "image/png");
        assert_eq!(BASE64_STANDARD.decode(&result.data_base64).unwrap(), png);
        let html = attachment_data(file("page.html", b"<script>unsafe()</script>")).unwrap();
        assert_eq!(html.mime_type, "application/octet-stream");
    }

    #[test]
    fn companion_attachment_rejects_paths_empty_files_and_unexpected_responses() {
        assert!(attachment_data(file("../escape", b"text")).is_err());
        assert!(attachment_data(file("empty.txt", b"")).is_err());
        assert!(attachment_data(Payload::Ping).is_err());
        assert!(
            decode_file(
                &"a".repeat(FILE_MAX.div_ceil(3) * 4 + 1),
                &BASE64_URL_SAFE_NO_PAD
            )
            .is_err()
        );
    }

    #[test]
    fn companion_uploads_preserve_bytes_and_reject_unsafe_names_and_total_limit() {
        let upload = |name: &str, bytes: &[u8]| AttachmentUpload {
            name: name.into(),
            data_base64: BASE64_STANDARD.encode(bytes),
        };
        let result = prepare_uploads(vec![upload("note.txt", b"hello")]).unwrap();
        assert_eq!(result, vec![("note.txt".into(), b"hello".to_vec())]);
        assert!(prepare_uploads(vec![upload("folder/note.txt", b"hello")]).is_err());
        assert!(prepare_uploads((0..9).map(|_| upload("note.txt", b"x")).collect()).is_err());
        let bytes = vec![0; FILE_MAX];
        assert!(
            prepare_uploads(vec![
                upload("a", &bytes),
                upload("b", &bytes),
                upload("c", b"x")
            ])
            .is_err()
        );
    }
}
