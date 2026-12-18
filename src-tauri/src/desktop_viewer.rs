//! Native browser and terminal viewers. Only the launcher creates a viewer.
//! Its opaque label resolves to a fixed target in memory, never in a URL.
use crate::{
    engine::Engine,
    relay_remote::RelayRemote,
    validation::{validate_id, validate_text},
};
use serde::{Deserialize, Serialize};
use solar_relay_protocol::{BrowserAction, TerminalAction, TerminalDirectory};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};
use tauri::{
    AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, ipc::Invoke,
};
use uuid::Uuid;

const DENIED: &str = "Reopen this viewer from the Sprite’s chat.";

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Kind {
    Browser,
    Terminal,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ViewerOptions {
    kind: Kind,
    name: String,
    sprite_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    directory: Option<TerminalDirectory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    approval_id: Option<String>,
}

impl ViewerOptions {
    fn validate(&self) -> Result<(), String> {
        validate_id(&self.sprite_id)?;
        for id in [&self.host_id, &self.approval_id].into_iter().flatten() {
            validate_id(id)?;
        }
        validate_text(&self.name, "Sprite name", 256)?;
        if self.name.chars().any(char::is_control)
            || self
                .host_name
                .as_ref()
                .is_some_and(|n| n.len() > 512 || self.host_id.is_none())
            || (self.kind == Kind::Browser && self.directory.is_some())
            || (self.kind == Kind::Terminal && self.approval_id.is_some())
        {
            return Err(DENIED.into());
        }
        Ok(())
    }

    fn matches(&self, kind: Kind, host: Option<&str>, sprite: &str) -> bool {
        (self.kind, self.host_id.as_deref(), self.sprite_id.as_str()) == (kind, host, sprite)
    }
}

#[derive(Default)]
pub(crate) struct Viewers(Mutex<HashMap<String, Arc<Viewer>>>);

enum Session {
    New,
    Opening,
    Active(String),
    Released,
}

impl Session {
    fn authorize(&mut self, requested: Option<&str>) -> Result<(), String> {
        match (&*self, requested) {
            (Self::New, None) => *self = Self::Opening,
            (Self::Active(id), Some(value)) if id == value => {}
            _ => return Err(DENIED.into()),
        }
        Ok(())
    }
}

struct Viewer {
    options: ViewerOptions,
    session: Mutex<Session>,
    engine: Weak<Engine>,
    remote: RelayRemote,
}

// The last in-flight command retains the viewer. If the native window disappears
// during startup or before the JS close handler runs, release even a late reply.
impl Drop for Viewer {
    fn drop(&mut self) {
        let Session::Active(id) = self.session.get_mut().unwrap_or_else(|e| e.into_inner()) else {
            return;
        };
        let id = std::mem::take(id);
        let sprite = self.options.sprite_id.clone();
        let host = self.options.host_id.take();
        let kind = self.options.kind;
        let remote = self.remote.clone();
        let engine = self.engine.upgrade();
        if let Some(engine) = &engine
            && kind == Kind::Browser
        {
            engine.browser_popups.close(&id);
        }
        tauri::async_runtime::spawn(async move {
            if let Some(host) = host {
                remote.close_viewer(&host, &sprite, kind, id).await;
            } else if let Some(engine) = engine {
                match kind {
                    Kind::Browser => engine.tools.browser_release(&sprite, &id).await,
                    Kind::Terminal => {
                        let _ = engine
                            .terminal_action(
                                &sprite,
                                crate::relay_terminal::Access::Local,
                                TerminalAction::Close { session_id: id },
                            )
                            .await;
                    }
                }
            }
        });
    }
}

pub(crate) fn destroyed(app: &AppHandle<impl tauri::Runtime>, label: &str) {
    if label.starts_with("viewer-") {
        app.state::<Viewers>()
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(label);
    }
}

fn allowed(command: &str) -> bool {
    matches!(
        command,
        "viewer_options"
            | "viewer_done"
            | "browser_take_over"
            | "browser_frame"
            | "browser_input"
            | "browser_release"
            | "browser_clipboard_read"
            | "browser_clipboard_write"
            | "local_terminal"
            | "relay_remote_browser"
            | "relay_remote_terminal"
    )
}

// Plugin commands are governed by the separate Tauri capability. Restrict the
// application's own commands too, including commands added in future.
pub(crate) fn scoped(handler: impl Fn(Invoke) -> bool) -> impl Fn(Invoke) -> bool {
    move |invoke| {
        if invoke.message.webview_ref().label().starts_with("viewer-")
            && !allowed(invoke.message.command())
        {
            return false;
        }
        handler(invoke)
    }
}

#[tauri::command]
pub(crate) async fn open_viewer<R: tauri::Runtime>(
    window: WebviewWindow<R>,
    engine: State<'_, Arc<Engine>>,
    remote: State<'_, RelayRemote>,
    viewers: State<'_, Viewers>,
    options: ViewerOptions,
) -> Result<(), String> {
    crate::relay_terminal::require_desktop(&window, &engine)?;
    options.validate()?;
    let app = window.app_handle();
    let label = format!("viewer-{}", Uuid::new_v4());
    let (kind, width, height) = match options.kind {
        Kind::Browser => ("Browser", 1152., 800.),
        Kind::Terminal => ("Terminal", 960., 620.),
    };
    let title = format!("{} — {kind} · Solar", options.name);
    {
        let mut entries = viewers.0.lock().map_err(|_| DENIED)?;
        if let Some((existing, viewer)) = entries.iter().find(|(_, v)| {
            v.options
                .matches(options.kind, options.host_id.as_deref(), &options.sprite_id)
        }) {
            let existing = existing.clone();
            let different_handoff =
                options.approval_id.is_some() && options.approval_id != viewer.options.approval_id;
            drop(entries);
            let popup = app.get_webview_window(&existing).ok_or(DENIED)?;
            popup
                .unminimize()
                .and_then(|_| popup.show())
                .and_then(|_| popup.set_focus())
                .map_err(|_| DENIED)?;
            if different_handoff {
                return Err("Close the open browser before starting another handoff.".into());
            }
            return Ok(());
        }
        entries.insert(
            label.clone(),
            Arc::new(Viewer {
                options,
                session: Mutex::new(Session::New),
                engine: Arc::downgrade(&engine),
                remote: remote.inner().clone(),
            }),
        );
    }

    // Reserve the scope before loading JS. Never hold its mutex while asking
    // the main thread to create, focus, or destroy a native window.
    WebviewWindowBuilder::new(app, &label, WebviewUrl::App("index.html#viewer".into()))
        .title(title)
        .incognito(true)
        .disable_drag_drop_handler()
        .resizable(true)
        .inner_size(width, height)
        .min_inner_size(360., 320.)
        .center()
        .build()
        .map(|_| ())
        .map_err(|_| {
            destroyed(app, &label);
            "Could not open the viewer.".into()
        })
}

fn lookup(window: &WebviewWindow<impl tauri::Runtime>) -> Result<Arc<Viewer>, String> {
    window
        .state::<Viewers>()
        .0
        .lock()
        .map_err(|_| DENIED)?
        .get(window.label())
        .cloned()
        .ok_or_else(|| DENIED.into())
}

#[tauri::command]
pub(crate) fn viewer_options<R: tauri::Runtime>(
    window: WebviewWindow<R>,
) -> Result<ViewerOptions, String> {
    Ok(lookup(&window)?.options.clone())
}

#[tauri::command]
pub(crate) async fn viewer_done<R: tauri::Runtime>(window: WebviewWindow<R>) -> Result<(), String> {
    let viewer = lookup(&window)?;
    let options = &viewer.options;
    let approval = options.approval_id.as_deref().ok_or(DENIED)?;
    if options.kind != Kind::Browser
        || !matches!(
            *viewer.session.lock().map_err(|_| DENIED)?,
            Session::Released
        )
    {
        return Err(DENIED.into());
    }
    if let Some(host) = &options.host_id {
        // The host also verifies its completed handoff receipt and device.
        return viewer
            .remote
            .answer_approval(host, &options.sprite_id, approval.to_owned(), true)
            .await;
    }
    let engine = viewer.engine.upgrade().ok_or(DENIED)?;
    if !engine
        .approvals
        .lock()
        .map_err(|_| DENIED)?
        .get(approval)
        .is_some_and(|(item, _)| {
            item.sprite_id == options.sprite_id && item.tool == "browser_handoff"
        })
    {
        return Err(DENIED.into());
    }
    engine.resolve_approval(approval, true)
}

pub(crate) struct Permit(Option<Arc<Viewer>>);

impl Permit {
    pub(crate) fn main() -> Self {
        Self(None)
    }

    fn acquire(
        window: &WebviewWindow<impl tauri::Runtime>,
        kind: Kind,
        host: Option<&str>,
        sprite: &str,
        session: Option<&str>,
    ) -> Result<Self, String> {
        if window.label() == "main" {
            return Ok(Self::main());
        }
        let viewer = lookup(window)?;
        if !viewer.options.matches(kind, host, sprite) {
            return Err(DENIED.into());
        }
        viewer
            .session
            .lock()
            .map_err(|_| DENIED)?
            .authorize(session)?;
        Ok(Self(Some(viewer)))
    }

    pub(crate) fn browser(
        window: &WebviewWindow<impl tauri::Runtime>,
        host: Option<&str>,
        sprite: &str,
        lease: Option<&str>,
    ) -> Result<Self, String> {
        Self::acquire(window, Kind::Browser, host, sprite, lease)
    }

    pub(crate) fn remote_browser(
        window: &WebviewWindow<impl tauri::Runtime>,
        host: &str,
        sprite: &str,
        action: &BrowserAction,
    ) -> Result<Self, String> {
        let lease = match action {
            BrowserAction::Open { .. } => None,
            BrowserAction::Frame { lease, .. }
            | BrowserAction::Input { lease, .. }
            | BrowserAction::Release { lease } => Some(lease.as_str()),
        };
        let permit = Self::browser(window, Some(host), sprite, lease)?;
        if let (Some(viewer), BrowserAction::Open { approval_id }) = (&permit.0, action)
            && viewer.options.approval_id != *approval_id
        {
            return Err(DENIED.into());
        }
        Ok(permit)
    }

    pub(crate) fn terminal(
        window: &WebviewWindow<impl tauri::Runtime>,
        host: Option<&str>,
        sprite: &str,
        action: &TerminalAction,
    ) -> Result<Self, String> {
        let session = match action {
            TerminalAction::Open { .. } => None,
            TerminalAction::Close { session_id } | TerminalAction::Exchange { session_id, .. } => {
                Some(session_id.as_str())
            }
        };
        let permit = Self::acquire(window, Kind::Terminal, host, sprite, session)?;
        if let (Some(viewer), TerminalAction::Open { directory, .. }) = (&permit.0, action)
            && viewer
                .options
                .directory
                .unwrap_or(TerminalDirectory::Workspace)
                != *directory
        {
            return Err(DENIED.into());
        }
        Ok(permit)
    }

    pub(crate) fn opened(&self, id: &str) {
        if let Some(viewer) = &self.0 {
            *viewer.session.lock().unwrap_or_else(|e| e.into_inner()) =
                Session::Active(id.to_owned());
        }
    }

    pub(crate) fn released(&self) {
        if let Some(viewer) = &self.0 {
            *viewer.session.lock().unwrap_or_else(|e| e.into_inner()) = Session::Released;
        }
    }

    pub(crate) fn terminal_reply(&self, reply: &serde_json::Value) -> Result<(), String> {
        if let Some(viewer) = &self.0 {
            let mut state = viewer.session.lock().map_err(|_| DENIED)?;
            if reply["exited"] == true {
                *state = Session::Released;
            } else if matches!(*state, Session::Opening) {
                *state = Session::Active(reply["sessionId"].as_str().ok_or(DENIED)?.into());
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn clipboard(
    window: &WebviewWindow<impl tauri::Runtime>,
    lease: &str,
) -> Result<(), String> {
    if window.label() == "main" {
        return Ok(());
    }
    let viewer = lookup(window)?;
    if viewer.options.kind == Kind::Browser
        && matches!(&*viewer.session.lock().map_err(|_| DENIED)?, Session::Active(id) if id == lease)
    {
        return Ok(());
    }
    Err(DENIED.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn native_viewer_reuses_target_and_resumes_only_its_released_handoff() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path().to_owned()).unwrap();
        let app = tauri::test::mock_app();
        app.manage(Viewers::default());
        app.manage(RelayRemote::default());
        app.manage(engine.clone());
        let main = WebviewWindowBuilder::new(&app, "main", WebviewUrl::default())
            .build()
            .unwrap();
        let options: ViewerOptions = serde_json::from_value(json!({
            "kind":"browser","name":"Halo","spriteId":"halo","approvalId":"handoff"
        }))
        .unwrap();
        let open = |window| {
            open_viewer(
                window,
                app.state(),
                app.state(),
                app.state(),
                options.clone(),
            )
        };
        open(main.clone()).await.unwrap();
        open(main.clone()).await.unwrap();
        assert_eq!(app.webview_windows().len(), 2);
        let popup = app
            .webview_windows()
            .into_values()
            .find(|w| w.label().starts_with("viewer-"))
            .unwrap();
        assert!(open(popup.clone()).await.is_err());
        assert!(viewer_options(main).is_err());
        assert_eq!(viewer_options(popup.clone()).unwrap().sprite_id, "halo");
        assert!(Permit::browser(&popup, Some("remote"), "halo", None).is_err());
        assert!(Permit::browser(&popup, None, "aurora", None).is_err());
        let permit = Permit::browser(&popup, None, "halo", None).unwrap();
        permit.opened("lease");
        assert!(Permit::browser(&popup, None, "halo", Some("other")).is_err());
        let (send, received) = tokio::sync::oneshot::channel();
        let approval = crate::model::Approval {
            id: "handoff".into(),
            task_id: "task".into(),
            sprite_id: "halo".into(),
            tool: "browser_handoff".into(),
            arguments: json!({}),
        };
        engine
            .approvals
            .lock()
            .unwrap()
            .insert(approval.id.clone(), (approval, send));
        assert!(viewer_done(popup.clone()).await.is_err());
        permit.released();
        viewer_done(popup.clone()).await.unwrap();
        assert!(received.await.unwrap());
        assert!(viewer_done(popup.clone()).await.is_err());
        destroyed(app.handle(), popup.label());
        assert!(viewer_options(popup).is_err());
    }

    #[test]
    fn viewer_options_bind_one_route_and_omit_absent_host() {
        let local = json!({"kind":"terminal","name":"Halo","spriteId":"halo","directory":"home"});
        let mut options: ViewerOptions = serde_json::from_value(local.clone()).unwrap();
        options.validate().unwrap();
        assert_eq!(serde_json::to_value(&options).unwrap(), local);
        assert!(options.matches(Kind::Terminal, None, "halo"));
        assert!(!options.matches(Kind::Browser, None, "halo"));
        assert!(!options.matches(Kind::Terminal, Some("desktop"), "halo"));
        assert!(!options.matches(Kind::Terminal, None, "aurora"));

        options.approval_id = Some("handoff".into());
        assert!(options.validate().is_err());
        options.kind = Kind::Browser;
        assert!(options.validate().is_err());
        options.directory = None;
        options.host_id = Some("desktop".into());
        options.validate().unwrap();
        assert!(options.matches(Kind::Browser, Some("desktop"), "halo"));
        assert!(!options.matches(Kind::Browser, None, "halo"));
        assert!(!options.matches(Kind::Browser, Some("second"), "halo"));
        options.sprite_id = "../halo".into();
        assert!(options.validate().is_err());
    }

    #[test]
    fn only_one_open_and_its_own_session_are_accepted() {
        let mut state = Session::New;
        assert!(state.authorize(Some("stale")).is_err());
        state.authorize(None).unwrap();
        assert!(state.authorize(None).is_err());
        state = Session::Active("own".into());
        assert!(state.authorize(None).is_err());
        assert!(state.authorize(Some("other")).is_err());
        state.authorize(Some("own")).unwrap();
        state = Session::Released;
        assert!(state.authorize(Some("own")).is_err());
        assert!(state.authorize(None).is_err());
    }

    #[test]
    fn viewer_has_no_launcher_or_generic_approval_commands() {
        for command in [
            "viewer_done",
            "viewer_options",
            "browser_input",
            "local_terminal",
            "relay_remote_terminal",
            "relay_remote_browser",
        ] {
            assert!(allowed(command));
        }
        for command in [
            "open_viewer",
            "resolve_approval",
            "relay_remote_approval",
            "reset_solar",
            "relay_set_browser_access",
            "relay_set_terminal_access",
            "get_snapshot",
        ] {
            assert!(!allowed(command));
        }
    }
}
