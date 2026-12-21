//! A single, user-started Android browser VPN. The activity can be suspended
//! while Chrome is visible, so Rust owns the session and native service lease.
use serde::Serialize;
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    host_id: String,
    sprite_id: String,
    sprite_name: String,
    browser: String,
    browser_name: String,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    active: bool,
    connecting: bool,
    #[serde(flatten)]
    target: Option<Target>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

struct Session {
    id: Uuid,
    target: Target,
    cancel: CancellationToken,
    confirmed: bool,
    error: Option<String>,
}

#[derive(Default)]
pub(crate) struct Vpn(Mutex<Option<Session>>);

impl Vpn {
    fn begin(&self, target: Target) -> Result<(Uuid, CancellationToken), String> {
        let mut session = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if session.as_ref().is_some_and(|s| s.error.is_none()) {
            return Err("Turn off the current browser VPN before starting another.".into());
        }
        let id = Uuid::new_v4();
        let cancel = CancellationToken::new();
        *session = Some(Session {
            id,
            target,
            cancel: cancel.clone(),
            confirmed: false,
            error: None,
        });
        Ok((id, cancel))
    }

    fn status(&self) -> Status {
        let session = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = session.as_ref() else {
            return Status::default();
        };
        Status {
            active: s.error.is_none() && s.confirmed,
            connecting: s.error.is_none() && !s.confirmed,
            target: Some(s.target.clone()),
            error: s.error.clone(),
        }
    }

    fn confirm(&self, id: Uuid) {
        if let Some(s) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
            && s.id == id
            && !s.cancel.is_cancelled()
        {
            s.confirmed = true;
        }
    }

    fn finish(&self, id: Uuid, error: Option<String>) {
        let mut session = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = session.as_mut()
            && s.id == id
        {
            s.cancel.cancel();
            if error.is_some() {
                s.error = error;
            } else {
                *session = None;
            }
        }
    }

    fn stop(&self, host: &str, sprite: &str) -> Option<Uuid> {
        let mut session = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let s = session.as_ref()?;
        if s.target.host_id != host || s.target.sprite_id != sprite {
            return None;
        }
        let id = s.id;
        s.cancel.cancel();
        *session = None;
        Some(id)
    }
}

#[cfg(target_os = "android")]
pub(crate) use native::*;

#[cfg(target_os = "android")]
mod native {
    use super::*;
    use crate::{
        android_notifications::call, relay_remote::RelayRemote, tunnel::open_android_proxy,
    };
    use serde::Deserialize;
    use serde_json::{Value, json};
    use std::time::Duration;
    use tauri::{AppHandle, Manager, State, WebviewWindow};
    use tokio::{
        sync::oneshot,
        time::{sleep, timeout},
    };

    const DISCONNECTED: &str =
        "Browser VPN disconnected. Check the Sprite’s tunnel access and the Relay, then reconnect.";
    const NOT_CONFIRMED: &str = "The browser didn’t connect through Solar. Try Chrome with Android’s proxy settings enabled.";
    const TIMEOUT: Duration = Duration::from_secs(5);

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Browser {
        id: String,
        name: String,
        is_default: bool,
    }

    #[derive(Deserialize, Serialize)]
    pub(crate) struct Inventory {
        supported: bool,
        browsers: Vec<Browser>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct NativeStatus {
        active: bool,
        session_id: Option<Uuid>,
    }

    fn require_main(window: &WebviewWindow) -> Result<(), String> {
        if window.label() != "main" {
            return Err("Open Solar to manage the browser VPN.".into());
        }
        Ok(())
    }

    async fn inventory(app: &AppHandle) -> Result<Inventory, String> {
        timeout(TIMEOUT, call(app, "vpnBrowsers", json!({})))
            .await
            .map_err(|_| "Android didn’t return a list of browsers.")?
    }

    #[tauri::command]
    pub(crate) async fn android_vpn_browsers(
        app: AppHandle,
        window: WebviewWindow,
    ) -> Result<Inventory, String> {
        require_main(&window)?;
        inventory(&app).await
    }

    #[tauri::command]
    pub(crate) fn android_vpn_status(
        window: WebviewWindow,
        vpn: State<'_, Vpn>,
    ) -> Result<Status, String> {
        require_main(&window)?;
        Ok(vpn.status())
    }

    // Android's active VPN can identify socket owners. A loopback address alone
    // does not distinguish the chosen browser from another app on this phone.
    pub(crate) async fn client_allowed(app: &AppHandle, id: Uuid, source_port: u16) -> bool {
        #[derive(Deserialize)]
        struct Check {
            allowed: bool,
        }
        matches!(
            timeout(
                TIMEOUT,
                call::<Check>(
                    app,
                    "vpnClient",
                    json!({"sessionId": id, "sourcePort": source_port})
                )
            )
            .await,
            Ok(Ok(Check { allowed: true }))
        )
    }

    async fn stop_native(app: &AppHandle, id: Uuid) -> Result<(), String> {
        // The socket is already cancelled. If the Android bridge is unavailable,
        // the service's heartbeat lease also expires without Rust intervention.
        match timeout(TIMEOUT, call::<Value>(app, "vpnStop", json!({"sessionId": id}))).await {
            Ok(Ok(_)) => Ok(()),
            _ => Err("Solar stopped forwarding traffic. If Android still shows the VPN, tap Disconnect in its notification.".into()),
        }
    }

    #[tauri::command]
    pub(crate) async fn android_vpn_stop(
        app: AppHandle,
        window: WebviewWindow,
        vpn: State<'_, Vpn>,
        host_id: String,
        sprite_id: String,
    ) -> Result<Status, String> {
        require_main(&window)?;
        if let Some(id) = vpn.stop(&host_id, &sprite_id) {
            stop_native(&app, id).await?;
        }
        Ok(vpn.status())
    }

    async fn watch(
        app: &AppHandle,
        id: Uuid,
        mut ready: oneshot::Receiver<()>,
        cancel: CancellationToken,
    ) -> Result<(), &'static str> {
        let deadline = sleep(Duration::from_secs(35));
        tokio::pin!(deadline);
        let mut confirmed = false;
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(DISCONNECTED),
                _ = &mut deadline, if !confirmed => return Err(NOT_CONFIRMED),
                response = &mut ready, if !confirmed => {
                    response.map_err(|_| DISCONNECTED)?;
                    confirmed = true;
                    app.state::<Vpn>().confirm(id);
                }
                _ = sleep(Duration::from_secs(2)) => {
                    let status = timeout(TIMEOUT, call::<NativeStatus>(app, "vpnStatus", json!({"sessionId":id})))
                        .await.map_err(|_| DISCONNECTED)?.map_err(|_| DISCONNECTED)?;
                    if !status.active || status.session_id != Some(id) {
                        return Ok(());
                    }
                }
            }
        }
    }

    async fn connect(
        app: &AppHandle,
        remote: &RelayRemote,
        target: &Target,
        id: Uuid,
        cancel: CancellationToken,
    ) -> Result<oneshot::Receiver<()>, String> {
        let prepare = call::<Value>(app, "vpnPrepare", json!({"browser":target.browser}));
        timeout(Duration::from_secs(120), prepare)
            .await
            .map_err(|_| "Android VPN permission timed out. Try connecting again.")??;

        let (port, ready) = timeout(
            Duration::from_secs(40),
            open_android_proxy(
                remote,
                &target.host_id,
                &target.sprite_id,
                cancel,
                app.clone(),
                id,
            ),
        )
        .await
        .map_err(
            |_| "The Sprite didn’t respond. Check the host and its browser tunnel settings.",
        )??;
        timeout(Duration::from_secs(15), call::<Value>(app, "vpnStart", json!({
            "browser":target.browser,"sessionId":id,"port":port,"spriteName":target.sprite_name
        }))).await.map_err(|_| "Android didn’t start the browser VPN. Try connecting again.")??;
        Ok(ready)
    }

    #[tauri::command]
    pub(crate) async fn android_vpn_start(
        app: AppHandle,
        window: WebviewWindow,
        remote: State<'_, RelayRemote>,
        vpn: State<'_, Vpn>,
        host_id: String,
        sprite_id: String,
        browser: String,
    ) -> Result<Status, String> {
        require_main(&window)?;
        let sprite_name = remote
            .vpn_sprite_name(&host_id, &sprite_id)
            .ok_or("Choose an online Sprite hosted on a desktop.")?;
        let available = inventory(&app).await?;
        if !available.supported {
            return Err("Browser VPN requires Android 10 or later.".into());
        }
        let selected = available
            .browsers
            .into_iter()
            .find(|item| item.id == browser)
            .ok_or("Select an installed browser.")?;
        let target = Target {
            host_id,
            sprite_id,
            sprite_name,
            browser,
            browser_name: selected.name,
        };
        let (id, cancel) = vpn.begin(target.clone())?;
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(DISCONNECTED.to_owned()),
            result = connect(&app, &remote, &target, id, cancel.clone()) => result,
        };
        let ready = match result {
            Ok(ready) => ready,
            Err(error) => {
                vpn.finish(id, None);
                let _ = stop_native(&app, id).await;
                return Err(error);
            }
        };
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            let error = watch(&handle, id, ready, cancel).await.err();
            handle.state::<Vpn>().finish(id, error.map(str::to_owned));
            let _ = stop_native(&handle, id).await;
        });
        Ok(vpn.status())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn target(host: &str) -> Target {
        Target {
            host_id: host.into(),
            sprite_id: "nova".into(),
            sprite_name: "Nova".into(),
            browser: "com.android.chrome".into(),
            browser_name: "Chrome".into(),
        }
    }

    #[test]
    fn one_browser_until_stopped_and_late_events_cannot_stop_a_replacement() {
        let vpn = Vpn::default();
        let (id, cancel) = vpn.begin(target("first")).unwrap();
        assert!(vpn.status().connecting && !vpn.status().active);
        assert!(vpn.begin(target("second")).is_err());
        assert!(vpn.stop("second", "nova").is_none());
        assert!(!cancel.is_cancelled());
        vpn.confirm(id);
        let active = serde_json::to_value(vpn.status()).unwrap();
        assert_eq!(active["browserName"], "Chrome");
        assert_eq!(active["hostId"], "first");
        assert_eq!(active["spriteId"], "nova");
        assert!(active["active"] == true && active["connecting"] == false);
        assert_eq!(vpn.stop("first", "nova"), Some(id));
        assert!(cancel.is_cancelled());
        let (new, current) = vpn.begin(target("second")).unwrap();
        vpn.finish(id, Some("old".into()));
        vpn.confirm(id);
        assert!(!current.is_cancelled() && vpn.status().connecting);
        vpn.finish(new, None);
        assert!(vpn.status().target.is_none() && current.is_cancelled());
    }

    #[test]
    fn failures_cancel_forwarding_and_can_be_retried() {
        let vpn = Vpn::default();
        let (id, cancel) = vpn.begin(target("first")).unwrap();
        vpn.finish(id, Some("Could not reach the host".into()));
        vpn.confirm(id);
        assert!(cancel.is_cancelled());
        let failed = vpn.status();
        assert!(!failed.active && !failed.connecting && failed.error.is_some());
        assert!(vpn.begin(target("first")).is_ok());
    }
}
