//! User-controlled browser networking. Never exposed as a Sprite tool.
//! Grants and revocation are independent of terminal access.
#[cfg(feature = "desktop")]
mod policy;
mod proxy;
mod stream;

use crate::relay_remote::RelayRemote;
#[cfg(feature = "desktop")]
use crate::{
    engine::Engine,
    relay_sharing::read_locked,
    relay_terminal::require_desktop,
    tunnel_browser::{Browser, browsers},
};
#[cfg(feature = "desktop")]
pub(crate) use policy::Policy;
#[cfg(feature = "desktop")]
use serde::Serialize;
#[cfg(feature = "desktop")]
use sha2::{Digest, Sha256};
#[cfg(feature = "desktop")]
use solar_relay_client::Relay;
#[cfg(feature = "desktop")]
use solar_relay_protocol::TunnelKeys;
#[cfg(feature = "desktop")]
use std::{collections::HashMap, sync::Mutex};
use std::{sync::Arc, time::Duration};
use stream::Link;
#[cfg(feature = "desktop")]
use tauri::{State, WebviewWindow};
use tokio::{net::TcpListener, sync::oneshot, time::timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Peer {
    pub relay: String,
    pub host: String,
    pub device: String,
    pub sprite: String,
}

pub(crate) const UNAVAILABLE: &str = "Couldn’t connect to this Sprite’s network. Check access on the host and update both apps and the Relay. The Relay must support WebSockets.";
pub(crate) const MISSING_ROUTE: &str = "The Relay couldn’t find its browser connection endpoint (404). Update Solar Relay and check WebSocket forwarding for /v1/browser-stream.";

pub(crate) fn stream_error(error: anyhow::Error) -> &'static str {
    match error.downcast_ref::<solar_relay_client::RelayStatus>() {
        Some(status) if status.0.as_u16() == 404 => MISSING_ROUTE,
        _ => UNAVAILABLE,
    }
}

// The browser must prove it received the VPN proxy setting by fetching our
// reserved start page. Until that happens no destination traffic can pass.
#[cfg(target_os = "android")]
pub(crate) async fn open_android_proxy(
    remote: &RelayRemote,
    host: &str,
    sprite: &str,
    cancel: CancellationToken,
    app: tauri::AppHandle,
    session_id: Uuid,
) -> Result<(u16, oneshot::Receiver<()>), String> {
    let cleanup = cancel.clone().drop_guard();
    let connect = async {
        let (peer, socket, keys) = remote.connect_tunnel(host, sprite, session_id).await?;
        remote
            .register_android_tunnel(&peer, cancel.clone())
            .await?;
        let mut link = Link::new(socket, session_id, &keys, false);
        drop(keys);
        link.handshake().await.map_err(|_| UNAVAILABLE)?;
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| UNAVAILABLE)?;
        let port = listener.local_addr().map_err(|_| UNAVAILABLE)?.port();
        Ok::<_, String>((link, Arc::new(listener), port))
    };
    let (link, listener, port) = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(UNAVAILABLE.into()),
        open = timeout(Duration::from_secs(60), connect) => open.map_err(|_| UNAVAILABLE)??,
    };
    let (ready, started) = oneshot::channel();
    tokio::spawn(async move {
        // Closing either endpoint also closes the listener, in-flight browser
        // connections and the VPN service watched by the Android bridge.
        let _cleanup = cleanup;
        let (net, local) = tokio::io::duplex(256 * 1024);
        let owner = move |source_port| {
            let app = app.clone();
            async move { crate::android_vpn::client_allowed(&app, session_id, source_port).await }
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => (),
            _ = link.pump(net) => (),
            _ = proxy::checked_client(local, listener, ready, cancel.clone(), owner) => (),
        }
    });
    Ok((port, started))
}

#[cfg(feature = "desktop")]
const STOPPED: &str = "The browser connection ended. Check the host and Relay, then reconnect.";
#[cfg(feature = "desktop")]
const START_FAILED: &str = "The browser didn’t confirm its proxy settings. Close the work profile and try another supported browser.";

#[cfg(feature = "desktop")]
#[derive(Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TunnelStatus {
    active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sprite_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    browser: Option<String>,
    personal: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[cfg(feature = "desktop")]
struct Client {
    id: Uuid,
    peer: Option<Peer>,
    cancel: CancellationToken,
    status: TunnelStatus,
}
#[cfg(feature = "desktop")]
#[derive(Default)]
struct Sessions {
    client: Option<Client>,
    hosting: HashMap<Uuid, (Peer, CancellationToken)>,
    opened: HashMap<Uuid, i64>,
}

#[cfg(feature = "desktop")]
#[derive(Default)]
pub(crate) struct Tunnels(Mutex<Sessions>);

#[cfg(feature = "desktop")]
impl Tunnels {
    fn state(&self) -> std::sync::MutexGuard<'_, Sessions> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub(crate) fn client_active(&self) -> bool {
        self.state()
            .client
            .as_ref()
            .is_some_and(|c| c.status.active)
    }
    pub(crate) fn clear(&self) {
        let mut sessions = self.state();
        for (_, (_, token)) in sessions.hosting.drain() {
            token.cancel();
        }
        if let Some(c) = sessions.client.take() {
            c.cancel.cancel();
        }
    }
    pub(crate) fn revoke_sprite(&self, sprite: &str) {
        for (peer, cancel) in self.state().hosting.values() {
            if peer.sprite == sprite {
                cancel.cancel();
            }
        }
    }

    pub(crate) fn revoke(&self, relay: &str, sprite: &str) {
        let sessions = self.state();
        for (peer, token) in sessions.hosting.values() {
            if peer.relay == relay && peer.sprite == sprite {
                token.cancel();
            }
        }
    }
    pub(crate) fn retain_peers(&self, relay: &str, ids: &[String]) {
        let sessions = self.state();
        for (peer, token) in sessions.hosting.values() {
            if peer.relay == relay && !ids.contains(&peer.device) {
                token.cancel();
            }
        }
        if let Some(c) = &sessions.client
            && c.peer
                .as_ref()
                .is_some_and(|p| p.relay == relay && !ids.contains(&p.host))
        {
            c.cancel.cancel();
        }
    }
    fn status(&self) -> TunnelStatus {
        self.state()
            .client
            .as_ref()
            .map(|c| c.status.clone())
            .unwrap_or_default()
    }
    fn stop(&self) {
        if let Some(c) = self.state().client.take() {
            c.cancel.cancel();
        }
    }
}

#[cfg(feature = "desktop")]
impl Engine {
    // No network I/O under the sharing lock. Register the session first
    // so a concurrent unshare, permission edit or reset cancels the opening.
    pub(crate) fn reserve_tunnel(
        &self,
        peer: &Peer,
        legacy: bool,
        session: Uuid,
        expires: i64,
    ) -> Result<(Policy, CancellationToken), String> {
        let _sharing = self.conversation_creation.lock().map_err(|_| UNAVAILABLE)?;
        self.ensure_running()?;
        let now = chrono::Utc::now().timestamp();
        if self.headless || expires <= now || expires > now + 45 || session.get_version_num() != 4 {
            return Err(UNAVAILABLE.into());
        }
        // A Sprite disable writes the database before taking this lock to
        // revoke active streams. Do not register against a stale enabled bit.
        let mut sessions = self.tunnels.state();
        let policy = read_locked(self, &peer.relay, legacy)?
            .tunnel(&peer.sprite, &peer.host)
            .ok_or(UNAVAILABLE)?
            .clone()
            .validated()?;
        sessions.opened.retain(|_, end| *end > now);
        if sessions.opened.contains_key(&session)
            || sessions.opened.len() >= 256
            || sessions.hosting.len() >= 4
        {
            return Err(UNAVAILABLE.into());
        }
        let cancel = CancellationToken::new();
        sessions.opened.insert(session, expires);
        sessions
            .hosting
            .insert(session, (peer.clone(), cancel.clone()));
        Ok((policy, cancel))
    }

    pub(crate) async fn open_host_tunnel(
        self: &Arc<Self>,
        relay: &Relay,
        peer: Peer,
        legacy: bool,
        session_id: String,
        expires: i64,
    ) -> Result<TunnelKeys, String> {
        let session = Uuid::parse_str(&session_id).map_err(|_| UNAVAILABLE)?;
        let keys = stream::fresh_keys().map_err(|_| UNAVAILABLE)?;
        let (policy, cancel) = self.reserve_tunnel(&peer, legacy, session, expires)?;
        let engine = Arc::downgrade(self);
        let cleanup = HostLease {
            session,
            engine,
            cancel: cancel.clone(),
        };
        let socket = tokio::select! {
            biased;
            _=cancel.cancelled()=>return Err(UNAVAILABLE.into()),
            ready=timeout(Duration::from_secs(8),relay.connect_browser_stream(&peer.device,&session_id))=>
                ready.map_err(|_|UNAVAILABLE)?.map_err(stream_error)?,
        };
        let mut link = Link::new(socket, session, &keys, true);
        tokio::spawn(async move {
            let _lease = cleanup;
            let serve = async {
                link.handshake().await?;
                let (net, local) = tokio::io::duplex(256 * 1024);
                tokio::select! {result=link.pump(net)=>result,result=proxy::host(local,policy,cancel.clone())=>result}
            };
            tokio::select! {biased; _=cancel.cancelled()=>(), _=serve=>()}
        });
        Ok(keys)
    }
}

#[cfg(feature = "desktop")]
struct HostLease {
    engine: std::sync::Weak<Engine>,
    session: Uuid,
    cancel: CancellationToken,
}
#[cfg(feature = "desktop")]
impl Drop for HostLease {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(engine) = self.engine.upgrade() {
            engine.tunnels.state().hosting.remove(&self.session);
        }
    }
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn tunnel_browsers(
    window: WebviewWindow,
    engine: State<'_, Arc<Engine>>,
) -> Result<Vec<Browser>, String> {
    require_desktop(&window, &engine)?;
    tokio::task::spawn_blocking(browsers)
        .await
        .map_err(|_| "Could not list installed browsers.".into())
}

#[cfg(feature = "desktop")]
const CHOICES: &str = "tunnel_profile_choices";

#[cfg(feature = "desktop")]
fn profile_scope(host: &str, sprite: &str) -> Result<String, String> {
    // The desktop host ID already includes the Relay. Never use a remote
    // identifier or a profile name as a directory component.
    crate::validation::validate_id(host)?;
    crate::validation::validate_id(sprite)?;
    Ok(format!("{:x}", Sha256::digest(format!("{host}\0{sprite}"))))
}

#[cfg(feature = "desktop")]
fn choice_key(scope: &str, browser: &str) -> String {
    format!("{:x}", Sha256::digest(format!("{scope}\0{browser}")))
}

#[cfg(feature = "desktop")]
fn supported_browser(browser_id: &str) -> Result<Browser, String> {
    browsers().into_iter().find(|b|if browser_id=="default" {b.is_default} else {b.id==browser_id})
        .ok_or_else(|| "Choose an installed Zen, Firefox or Chromium-based browser. This default browser can’t isolate its network settings.".into())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn tunnel_profiles(
    window: WebviewWindow,
    engine: State<'_, Arc<Engine>>,
    host_id: String,
    sprite_id: String,
    browser_id: String,
) -> Result<serde_json::Value, String> {
    require_desktop(&window, &engine)?;
    let scope = profile_scope(&host_id, &sprite_id)?;
    let desktop = engine.inner().clone();
    tokio::task::spawn_blocking(move || {
        let mut browser = supported_browser(&browser_id)?;
        let profiles = browser.load_profiles(&desktop.data_dir, &scope)?;
        let choice = desktop
            .store
            .get::<String>(CHOICES, &choice_key(&scope, &browser.id))?
            .unwrap_or_else(|| "default".into());
        Ok(serde_json::json!({"profiles":profiles,"selectedId":choice}))
    })
    .await
    .map_err(|_| "Could not list browser profiles.")?
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) fn tunnel_status(
    window: WebviewWindow,
    engine: State<'_, Arc<Engine>>,
) -> Result<TunnelStatus, String> {
    require_desktop(&window, &engine)?;
    Ok(engine.tunnels.status())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) fn tunnel_stop(
    window: WebviewWindow,
    engine: State<'_, Arc<Engine>>,
) -> Result<TunnelStatus, String> {
    require_desktop(&window, &engine)?;
    engine.tunnels.stop();
    Ok(TunnelStatus::default())
}

// A personal browser may keep tabs open after Stop. Keep its old proxy port
// reserved and close new requests until the browser exits. Never send a kill
// signal to a personal browser or redirect its traffic to a new session.
#[cfg(feature = "desktop")]
async fn watch_browser(
    mut child: tokio::process::Child,
    personal_listener: Option<Arc<TcpListener>>,
    cancel: CancellationToken,
) {
    tokio::select! {
        _=child.wait()=>return,
        _=cancel.cancelled()=>(),
    }
    let Some(listener) = personal_listener else {
        let _ = child.kill().await;
        return;
    };
    loop {
        tokio::select! {
            biased;
            _=child.wait()=>break,
            pair=listener.accept()=>if pair.is_err() { break; },
        }
    }
}

#[cfg(feature = "desktop")]
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn tunnel_open(
    window: WebviewWindow,
    engine: State<'_, Arc<Engine>>,
    remote: State<'_, RelayRemote>,
    host_id: String,
    sprite_id: String,
    browser_id: String,
    profile_id: String,
    new_name: Option<String>,
    personal_confirmed: Option<bool>,
) -> Result<TunnelStatus, String> {
    require_desktop(&window, &engine)?;
    let profile = profile_scope(&host_id, &sprite_id)?;
    let selected = profile.clone();
    let data = engine.data_dir.clone();
    let browser = tokio::task::spawn_blocking(move || {
        let mut browser = supported_browser(&browser_id)?;
        browser.load_profiles(&data, &selected)?;
        browser.select_profile(&profile_id, new_name.as_deref())?;
        Ok::<_, String>(browser)
    })
    .await
    .map_err(|_| "Could not load this browser profile.")??;
    let personal = browser.is_existing_profile();
    if personal && personal_confirmed != Some(true) {
        return Err("Confirm the existing browser profile before connecting.".into());
    }
    let key = choice_key(&profile, &browser.id);
    let selected_id = browser.selected_profile_id();
    let id = Uuid::new_v4();
    let cancel = CancellationToken::new();
    {
        let _computer = engine.computer_action_gate.lock().await;
        let _share = engine.screen_share_gate.lock().await;
        engine.ensure_running()?;
        if engine.screen_share_matches(None, None)? {
            return Err("Stop screen sharing before opening the network browser.".into());
        }
        let mut sessions = engine.tunnels.state();
        if sessions.client.as_ref().is_some_and(|c| c.status.active) {
            return Err("Stop your current network browser before opening another one.".into());
        }
        sessions.client = Some(Client {
            id,
            peer: None,
            cancel: cancel.clone(),
            status: TunnelStatus {
                active: true,
                host_id: Some(host_id.clone()),
                sprite_id: Some(sprite_id.clone()),
                browser: Some(browser.name.clone()),
                personal,
                error: None,
            },
        });
    }
    let (ready, started) = oneshot::channel();
    let desktop = engine.inner().clone();
    let remote = remote.inner().clone();
    let worker = tokio::spawn(async move {
        let open = async {
            let (peer, socket, keys) = remote.connect_tunnel(&host_id, &sprite_id, id).await?;
            {
                let mut sessions = desktop.tunnels.state();
                let current = sessions
                    .client
                    .as_mut()
                    .filter(|c| c.id == id)
                    .ok_or(STOPPED)?;
                current.peer = Some(peer);
            }
            let mut link = Link::new(socket, id, &keys, false);
            drop(keys);
            link.handshake().await.map_err(|_| UNAVAILABLE)?;
            let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                .await
                .map_err(|_| START_FAILED)?;
            let port = listener.local_addr().map_err(|_| START_FAILED)?.port();
            let listener = Arc::new(listener);
            let child = browser.launch(&desktop.data_dir, &profile, port)?;
            let watcher = tokio::spawn(watch_browser(
                child,
                personal.then(|| listener.clone()),
                cancel.clone(),
            ));
            let (net, local) = tokio::io::duplex(256 * 1024);
            tokio::select! {
                _=watcher=>Ok::<_,String>(()),
                _=link.pump(net)=>Err(STOPPED.into()),
                _=proxy::client(local,listener,ready,cancel.clone())=>Err(STOPPED.into()),
            }
        };
        let result = tokio::select! {biased; _=cancel.cancelled()=>Err(STOPPED.to_string()), result=open=>result};
        cancel.cancel();
        let mut sessions = desktop.tunnels.state();
        if let Some(c) = sessions.client.as_mut().filter(|c| c.id == id) {
            c.status.active = false;
            c.status.error = result.err();
        }
    });
    match timeout(Duration::from_secs(90), started).await {
        Ok(Ok(())) => {
            let status = engine
                .tunnels
                .state()
                .client
                .as_ref()
                .filter(|c| c.id == id && c.status.active)
                .map(|c| c.status.clone())
                .ok_or(STOPPED)?;
            // Failure to remember a preference needn't interrupt a live session.
            let _ = engine.store.put(CHOICES, &key, &selected_id);
            Ok(status)
        }
        failure => {
            // If the startup sender closed, let the worker publish the specific
            // launch failure before we take the status. Never await a live tunnel.
            if failure.is_ok() {
                let _ = worker.await;
            }
            let mut sessions = engine.tunnels.state();
            let mut error = None;
            if sessions.client.as_ref().is_some_and(|c| c.id == id)
                && let Some(c) = sessions.client.take()
            {
                c.cancel.cancel();
                error = c.status.error;
            }
            let mut message = error.unwrap_or_else(|| START_FAILED.to_string());
            if personal {
                message.push_str(" If the browser opened, quit and reopen it to browse normally.");
            }
            Err(message)
        }
    }
}

#[cfg(all(test, feature = "desktop"))]
pub(crate) async fn verify_paired_proxy(
    stream: solar_relay_client::BrowserStream,
    id: Uuid,
    keys: &TunnelKeys,
    revoke: impl FnOnce() -> bool,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut link = Link::new(stream, id, keys, false);
    link.handshake().await.unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let (net, local) = tokio::io::duplex(256 * 1024);
    let (ready, started) = oneshot::channel();
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let mut pump = tokio::spawn(async move {
        tokio::select! {result=link.pump(net)=>result, result=proxy::client(local,Arc::new(listener),ready,token)=>result}
    });
    let get = async |request: &str| {
        let mut browser = tokio::net::TcpStream::connect(address).await.unwrap();
        browser.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        browser.read_to_string(&mut response).await.unwrap();
        response
    };
    assert!(
        get("GET http://start.solar.invalid/ HTTP/1.1\r\nHost: start.solar.invalid\r\n\r\n")
            .await
            .contains("Your browser is connected")
    );
    started.await.unwrap();
    let (normal, tls) = tokio::join!(
        get(
            "GET http://elsewhere.invalid/private HTTP/1.1\r\nHost: elsewhere.invalid\r\nConnection: close\r\n\r\n"
        ),
        get(
            "CONNECT elsewhere.invalid:443 HTTP/1.1\r\nHost: elsewhere.invalid:443\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(
        normal.starts_with("HTTP/1.1 403"),
        "proxy did not enforce HTTP scope"
    );
    assert!(
        tls.starts_with("HTTP/1.1 403"),
        "proxy did not enforce HTTPS scope"
    );
    assert!(!pump.is_finished());
    assert!(!revoke());
    let _ = timeout(Duration::from_secs(4), &mut pump)
        .await
        .expect("revoke left connection active");
    cancel.cancel();
}

#[cfg(all(test, feature = "desktop"))]
mod tests {
    use super::*;

    #[test]
    fn missing_stream_route_is_distinct_from_peer_and_transport_errors() {
        use reqwest::StatusCode;
        use solar_relay_client::RelayStatus;
        assert_eq!(
            stream_error(RelayStatus(StatusCode::NOT_FOUND).into()),
            MISSING_ROUTE
        );
        assert_eq!(
            stream_error(RelayStatus(StatusCode::FORBIDDEN).into()),
            UNAVAILABLE
        );
        assert_eq!(
            stream_error(anyhow::anyhow!("404 from another service")),
            UNAVAILABLE
        );
    }

    #[test]
    fn browser_choices_are_scoped_to_a_host_sprite_and_browser() {
        let key =
            |host, sprite, browser| choice_key(&profile_scope(host, sprite).unwrap(), browser);
        let choice = key("desk-1", "abc", "zen");
        assert_eq!(choice, key("desk-1", "abc", "zen"));
        assert_ne!(choice, key("desk-1", "abc", "chrome"));
        assert_ne!(choice, key("desk-2", "abc", "zen"));
        assert_ne!(choice, key("desk-1", "def", "zen"));
        assert!(profile_scope("../other", "abc").is_err());
    }

    // Launch the actual local browser without a personal profile or outbound
    // destination. Only the loopback proxy can serve the .invalid start page.
    #[tokio::test]
    #[ignore = "requires a graphical desktop with Google Chrome installed"]
    async fn chrome_connects_to_the_proxy_with_a_disposable_work_profile() {
        let mut browser = tokio::task::spawn_blocking(browsers)
            .await
            .unwrap()
            .into_iter()
            .find(|b| b.id == "chrome")
            .expect("Chrome was not discovered");
        let data = tempfile::tempdir().unwrap();
        let scope = profile_scope("fixture", "nova").unwrap();
        browser.select_profile("new", Some("Disposable")).unwrap();
        assert!(!browser.is_existing_profile());
        let listener = Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap());
        let port = listener.local_addr().unwrap().port();
        let (net, local) = tokio::io::duplex(256 * 1024);
        let (ready, started) = oneshot::channel();
        let cancel = CancellationToken::new();
        let mut child = browser.launch(data.path(), &scope, port).unwrap();
        let connected = tokio::select! {
            _ = child.wait() => false,
            _ = proxy::host(net, Policy::default(), cancel.clone()) => false,
            _ = proxy::client(local, listener, ready, cancel.clone()) => false,
            result = timeout(Duration::from_secs(40), started) => matches!(result, Ok(Ok(()))),
        };
        cancel.cancel();
        let _ = child.kill().await;
        assert!(
            connected,
            "Chrome did not load the startup page through the proxy"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_a_personal_session_holds_the_port_until_the_browser_exits() {
        use tokio::io::AsyncReadExt;
        let mut child = tokio::process::Command::new("/bin/cat")
            .stdin(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let cancel = CancellationToken::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let watcher = tokio::spawn(watch_browser(
            child,
            Some(Arc::new(listener)),
            cancel.clone(),
        ));
        cancel.cancel();
        let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
        let read = timeout(Duration::from_secs(3), socket.read(&mut [0; 1]))
            .await
            .unwrap();
        assert!(matches!(read, Ok(0) | Err(_)));
        assert!(!watcher.is_finished());
        assert!(TcpListener::bind(addr).await.is_err());
        drop(socket);
        drop(input);
        timeout(Duration::from_secs(3), watcher)
            .await
            .unwrap()
            .unwrap();
        assert!(TcpListener::bind(addr).await.is_ok());
    }
}
