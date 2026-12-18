//! The trusted desktop popup owns user input. The local broker and a remote
//! viewer have separate leases. Neither one is available to a Sprite tool.
use crate::{desktop_viewer::Permit, engine::Engine};
use solar_relay_protocol::BrowserAction;
use solar_tools::{BrowserFrame, BrowserInput, BrowserTakeover};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{State, WebviewWindow};
use uuid::Uuid;

type AppState<'a> = State<'a, Arc<Engine>>;

pub(crate) fn visible(window: &WebviewWindow) -> Result<(), String> {
    if !window.is_visible().unwrap_or(false) || window.is_minimized().unwrap_or(true) {
        return Err("Open Solar before controlling the browser.".into());
    }
    Ok(())
}

/// Only popups opened by this desktop count as clipboard recipients.
/// A paired device driving a browser on this host cannot access its clipboard.
#[derive(Default)]
pub(crate) struct Popups(Mutex<HashMap<Uuid, Instant>>);

impl Popups {
    fn live(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Instant>> {
        let mut leases = self.0.lock().unwrap_or_else(|e| e.into_inner());
        leases.retain(|_, seen| seen.elapsed() < Duration::from_secs(90));
        leases
    }
    pub(crate) fn active(&self, lease: Option<&str>) -> bool {
        let leases = self.live();
        match lease {
            Some(id) => Uuid::parse_str(id).is_ok_and(|id| leases.contains_key(&id)),
            None => !leases.is_empty(),
        }
    }
    fn opened(&self, lease: &str) -> Result<(), String> {
        let id = Uuid::parse_str(lease).map_err(|_| "Invalid browser session.")?;
        self.live().insert(id, Instant::now());
        Ok(())
    }
    fn renew(&self, lease: &str) {
        if let Ok(id) = Uuid::parse_str(lease)
            && let Some(seen) = self.live().get_mut(&id)
        {
            *seen = Instant::now();
        }
    }
    pub(crate) fn close(&self, lease: &str) {
        if let Ok(id) = Uuid::parse_str(lease) {
            self.live().remove(&id);
        }
    }
}

/// Reserve privacy while opening a remote preview. No gate is held during a
/// network request and dropping a failed or cancelled request frees the slot.
pub(crate) struct RemotePopup<'a> {
    popups: &'a Popups,
    opening: Option<Uuid>,
    session: Option<String>,
    closing: bool,
}

impl Drop for RemotePopup<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.opening {
            self.popups.live().remove(&id);
        }
        if self.closing
            && let Some(lease) = &self.session
        {
            self.popups.close(lease);
        }
    }
}

impl<'a> RemotePopup<'a> {
    pub(crate) async fn begin(
        window: &WebviewWindow,
        engine: &'a Engine,
        action: &BrowserAction,
    ) -> Result<Self, String> {
        let popups = &engine.browser_popups;
        let mut guard = Self {
            popups,
            opening: None,
            session: None,
            closing: false,
        };
        match action {
            BrowserAction::Open { .. } => {
                visible(window)?;
                let _computer = engine.computer_action_gate.lock().await;
                let _sharing = engine.screen_share_gate.lock().await;
                engine.ensure_running()?;
                if engine.screen_share_matches(None, None)? {
                    return Err("Stop screen sharing before opening a Sprite’s browser.".into());
                }
                let id = Uuid::new_v4();
                guard.opening = Some(id);
                popups.live().insert(id, Instant::now());
            }
            BrowserAction::Release { lease } => {
                guard.closing = true;
                guard.session = Some(lease.clone());
            }
            BrowserAction::Input { lease, .. } | BrowserAction::Frame { lease, .. } => {
                if !popups.active(Some(lease)) {
                    return Err("Reopen the browser to continue.".into());
                }
                guard.session = Some(lease.clone());
            }
        }
        Ok(guard)
    }

    pub(crate) fn complete(self, reply: &serde_json::Value, permit: &Permit) -> Result<(), String> {
        if self.opening.is_some() {
            let lease = reply["lease"].as_str().ok_or("Missing browser session.")?;
            self.popups.opened(lease)?;
            permit.opened(lease);
        } else if self.closing {
            permit.released();
        } else if let Some(lease) = &self.session {
            self.popups.renew(lease);
        }
        Ok(())
    }
}

#[tauri::command]
pub(crate) async fn browser_take_over(
    window: WebviewWindow,
    engine: AppState<'_>,
    sprite_id: String,
) -> Result<BrowserTakeover, String> {
    let permit = Permit::browser(&window, None, &sprite_id, None)?;
    visible(&window)?;
    let takeover = engine.take_over_browser(&sprite_id).await?;
    permit.opened(takeover.lease());
    engine.browser_popups.opened(takeover.lease())?;
    Ok(takeover)
}

#[tauri::command]
pub(crate) async fn browser_frame(
    window: WebviewWindow,
    engine: AppState<'_>,
    sprite_id: String,
    lease: String,
    previous: Option<String>,
) -> Result<Option<BrowserFrame>, String> {
    let _permit = Permit::browser(&window, None, &sprite_id, Some(&lease))?;
    visible(&window)?;
    let _operation = engine.reset_operations.read().await;
    engine.ensure_running()?;
    let frame = engine.tools.browser_frame(&sprite_id, &lease).await?;
    engine.browser_popups.renew(&lease);
    Ok(frame.changed_since(previous.as_deref()))
}

#[tauri::command]
pub(crate) async fn browser_input(
    window: WebviewWindow,
    engine: AppState<'_>,
    sprite_id: String,
    lease: String,
    document_id: String,
    event: BrowserInput,
) -> Result<serde_json::Value, String> {
    let _permit = Permit::browser(&window, None, &sprite_id, Some(&lease))?;
    visible(&window)?;
    let _operation = engine.reset_operations.read().await;
    engine.ensure_running()?;
    let result = engine
        .tools
        .browser_input(&sprite_id, &lease, &document_id, event)
        .await?;
    engine.browser_popups.renew(&lease);
    Ok(result)
}

#[tauri::command]
pub(crate) async fn browser_release(
    window: WebviewWindow,
    engine: AppState<'_>,
    sprite_id: String,
    lease: String,
) -> Result<(), String> {
    let permit = Permit::browser(&window, None, &sprite_id, Some(&lease))?;
    engine.tools.browser_release(&sprite_id, &lease).await;
    engine.browser_popups.close(&lease);
    permit.released();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_opened_viewer_lease_can_access_the_local_clipboard() {
        let popups = Popups::default();
        let lease = Uuid::new_v4().to_string();
        let other = Uuid::new_v4().to_string();
        assert!(!popups.active(Some(&lease)));
        popups.renew(&lease);
        assert!(!popups.active(None));
        popups.opened(&lease).unwrap();
        assert!(popups.active(None));
        assert!(popups.active(Some(&lease)));
        assert!(!popups.active(Some(&other)));
        popups.close(&lease);
        popups.renew(&lease);
        assert!(!popups.active(None));
    }

    #[test]
    fn cancelling_remote_open_preserves_other_views_and_releases_screen_guard() {
        let popups = Popups::default();
        let pending = Uuid::new_v4();
        popups.live().insert(pending, Instant::now());
        let opening = RemotePopup {
            popups: &popups,
            opening: Some(pending),
            session: None,
            closing: false,
        };
        assert!(popups.active(None));
        assert!(
            opening
                .complete(&serde_json::Value::Null, &Permit::main())
                .is_err()
        );
        assert!(!popups.active(None));
    }
}
