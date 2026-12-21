//! A desktop user can drive an existing Chrome tab without sending screenshots
//! or input through the tool transcript. No arbitrary CDP calls cross the IPC.
use super::{
    BrowserManager, BrowserReservation, BrowserSession, IN_USE, NO_PAGE, browser_failure_kind,
    failure,
};
#[cfg(test)]
use super::{HEIGHT, WIDTH};
use crate::ToolBroker;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::atomic::Ordering, time::Duration};
use tokio::time::{Instant, timeout};

const INACTIVE: Duration = Duration::from_secs(90);
const EXPIRED: &str = "Browser control ended. Reopen the browser to continue.";
const OFFLINE: &str = "The browser stopped responding. Reopen the page to continue.";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFrame {
    jpeg: String,
    frame_id: String,
    page_id: String,
    stream_enabled: bool,
    paused: bool,
    resizable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    foreground: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    browser_version: Option<String>,
    document_id: String,
    origin: String,
    url: String,
    engine: &'static str,
    ephemeral: bool,
    clipboard_enabled: bool,
    field_input_enabled: bool,
    touch_enabled: bool,
    context_menu_enabled: bool,
    #[serde(flatten)]
    controls: super::navigation::Controls,
    width: u32,
    height: u32,
}

impl BrowserFrame {
    /// This fingerprint is only a cache hint inside a verified lease. Include
    /// all the controls so history or tab changes can never be hidden by a
    /// matching screenshot.
    fn identify(mut self) -> Self {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut digest = DefaultHasher::new();
        self.jpeg.hash(&mut digest);
        self.document_id.hash(&mut digest);
        self.origin.hash(&mut digest);
        self.url.hash(&mut digest);
        self.foreground.hash(&mut digest);
        self.field_input_enabled.hash(&mut digest);
        self.touch_enabled.hash(&mut digest);
        (self.width, self.height).hash(&mut digest);
        serde_json::to_vec(&self.controls)
            .unwrap_or_default()
            .hash(&mut digest);
        self.frame_id = format!("{:016x}", digest.finish());
        self
    }

    pub fn changed_since(self, previous: Option<&str>) -> Option<Self> {
        (previous != Some(&self.frame_id)).then_some(self)
    }
}

#[derive(Serialize)]
pub struct BrowserTakeover {
    lease: String,
    frame: BrowserFrame,
}

impl BrowserTakeover {
    pub fn lease(&self) -> &str {
        &self.lease
    }

    pub fn into_parts(self) -> (String, BrowserFrame) {
        (self.lease, self.frame)
    }
}

fn preview_error(error: String) -> String {
    if browser_failure_kind(&error).is_some() {
        error
    } else {
        OFFLINE.into()
    }
}

// Computed CSS can contain arbitrary URLs. Never turn a page-provided value
// into a style in Solar or an outbound URL for a paired device to fetch.
fn safe_cursor(value: &Value) -> &str {
    match value.as_str().unwrap_or_default() {
        cursor @ ("pointer" | "text" | "vertical-text" | "not-allowed" | "context-menu"
        | "help" | "progress" | "wait" | "cell" | "crosshair" | "alias" | "copy"
        | "move" | "grab" | "grabbing" | "col-resize" | "row-resize" | "e-resize"
        | "w-resize" | "n-resize" | "s-resize" | "ne-resize" | "se-resize"
        | "nw-resize" | "sw-resize" | "ew-resize" | "ns-resize" | "nesw-resize"
        | "nwse-resize" | "zoom-in" | "zoom-out") => cursor,
        _ => "default",
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum BrowserInput {
    Resize {
        width: u32,
        height: u32,
    },
    SetForeground {
        enabled: bool,
    },
    Navigate {
        url: String,
    },
    NewTab,
    NewProfile {
        name: String,
    },
    SelectProfile {
        id: String,
    },
    CloseProfile {
        id: String,
    },
    SelectTab {
        id: String,
    },
    CloseTab {
        id: String,
    },
    Reload,
    Back,
    Forward,
    Click {
        x: u32,
        y: u32,
    },
    Tap {
        x: u32,
        y: u32,
    },
    Hover {
        x: u32,
        y: u32,
    },
    Select {
        x: u32,
        y: u32,
        end_x: u32,
        end_y: u32,
    },
    Copy,
    ContextMenu {
        x: u32,
        y: u32,
    },
    CopyLink {
        x: u32,
        y: u32,
    },
    OpenLink {
        x: u32,
        y: u32,
    },
    CopyAt {
        x: u32,
        y: u32,
    },
    Paste {
        items: Vec<super::clipboard::ClipboardItem>,
    },
    Scroll {
        x: u32,
        y: u32,
        delta_x: f64,
        delta_y: f64,
    },
    FocusedField,
    FillField {
        field_id: String,
        origin: String,
        text: String,
    },
    Text {
        text: String,
    },
    Key {
        key: String,
        modifiers: u8,
    },
}

pub(super) struct Lease {
    sprite: String,
    token: String,
    last_active: Instant,
    field: Option<super::field::Focus>,
}

impl Lease {
    fn matches(&self, sprite: &str, token: &str) -> bool {
        self.sprite == sprite && self.token == token && self.last_active.elapsed() < INACTIVE
    }
}

impl BrowserManager {
    pub(super) async fn in_use(&self, sprite: Option<&str>) -> bool {
        self.manual.lock().await.as_ref().is_some_and(|lease| {
            sprite.is_none_or(|id| id == lease.sprite) && lease.last_active.elapsed() < INACTIVE
        })
    }

    async fn renew(&self, sprite: &str, token: &str) -> Result<(), String> {
        let mut current = self.manual.lock().await;
        let lease = current
            .as_mut()
            .filter(|l| l.matches(sprite, token))
            .ok_or(EXPIRED)?;
        lease.last_active = Instant::now();
        Ok(())
    }

    // A new discovery or a fill consumes any prior token. Read-only
    // frame polling leaves it alone, and a new lease always starts empty.
    async fn replace_field(
        &self,
        sprite: &str,
        token: &str,
        focus: Option<super::field::Focus>,
    ) -> Result<Option<super::field::Focus>, String> {
        let mut current = self.manual.lock().await;
        let lease = current
            .as_mut()
            .filter(|l| l.matches(sprite, token))
            .ok_or(EXPIRED)?;
        Ok(std::mem::replace(&mut lease.field, focus))
    }

    // Maintain slot -> manual lock order. An old timer must never hide a
    // replacement window or interrupt another device's lease.
    async fn finish(&self, sprite: &str, token: &str, expired_only: bool) -> Option<Duration> {
        let slot = self.sessions.lock().await.get(sprite).cloned();
        let mut slot = match slot {
            Some(s) => Some(s.lock_owned().await),
            None => None,
        };
        let mut current = self.manual.lock().await;
        let lease = current
            .as_ref()
            .filter(|l| l.sprite == sprite && l.token == token)?;
        if expired_only && lease.last_active.elapsed() < INACTIVE {
            return Some(INACTIVE.saturating_sub(lease.last_active.elapsed()));
        }
        if let Some(slot) = &mut slot {
            slot.end_presentation().await;
        }
        current.take();
        None
    }

    pub(super) fn check_session(&self, session: &BrowserSession) -> Result<(), String> {
        if self.generation.load(Ordering::SeqCst) != session.generation {
            Err(EXPIRED.into())
        } else {
            Ok(())
        }
    }
}

impl ToolBroker {
    pub async fn reserve_browser(&self, sprite_id: &str) -> Result<BrowserReservation, String> {
        self.browser.reserve(sprite_id).await
    }

    pub async fn browser_in_use(&self) -> bool {
        self.browser.in_use(None).await
    }

    /// A person can start from an empty tab even before the Sprite uses a
    /// browser tool. Existing handoffs must keep their current session.
    pub async fn open_browser_for_user(
        &self,
        context: &crate::ToolContext,
    ) -> Result<BrowserTakeover, String> {
        let sprite = &context.sprite_id;
        if !context.allow_host_execution || context.cancellation.is_cancelled() {
            return Err(NO_PAGE.into());
        }
        if self.browser.existing(sprite).await.is_err() {
            drop(self.browser.prepare(context, true).await?);
        }
        self.browser_take_over_scoped(sprite, super::protected_webkit(context))
            .await
    }

    pub async fn browser_take_over(&self, sprite: &str) -> Result<BrowserTakeover, String> {
        self.browser_take_over_scoped(sprite, false).await
    }

    pub async fn browser_take_over_scoped(
        &self,
        sprite: &str,
        protected: bool,
    ) -> Result<BrowserTakeover, String> {
        let expired = self
            .browser
            .manual
            .lock()
            .await
            .as_ref()
            .filter(|l| l.last_active.elapsed() >= INACTIVE)
            .map(|l| (l.sprite.clone(), l.token.clone()));
        if let Some((id, token)) = expired {
            self.browser.finish(&id, &token, true).await;
        }
        let mut slot = self.browser.existing(sprite).await?;
        let session = slot.session.as_mut().ok_or(NO_PAGE)?;
        if session.pending.is_some() {
            return Err(failure("mixed_pending"));
        }
        if cfg!(target_os = "macos") && protected && !session.session_id.is_empty() {
            return Err(
                "File access changed. Ask the Sprite to reopen this page in its protected browser."
                    .into(),
            );
        }
        let mut current = self.browser.manual.lock().await;
        if current
            .as_ref()
            .is_some_and(|l| l.last_active.elapsed() < INACTIVE)
        {
            return Err(IN_USE.into());
        }
        let frame = session.frame().await?;
        self.browser.check_session(session)?;
        let lease = uuid::Uuid::new_v4().to_string();
        *current = Some(Lease {
            sprite: sprite.to_owned(),
            token: lease.clone(),
            last_active: Instant::now(),
            field: None,
        });
        let manager = std::sync::Arc::downgrade(&self.browser);
        let id = sprite.to_owned();
        let token = lease.clone();
        tokio::spawn(async move {
            let mut delay = INACTIVE;
            loop {
                tokio::time::sleep(delay).await;
                let Some(manager) = manager.upgrade() else {
                    break;
                };
                let Some(remaining) = manager.finish(&id, &token, true).await else {
                    break;
                };
                delay = remaining;
            }
        });
        Ok(BrowserTakeover { lease, frame })
    }

    pub async fn browser_frame(&self, sprite: &str, lease: &str) -> Result<BrowserFrame, String> {
        let mut slot = self.browser.existing(sprite).await?;
        self.browser.renew(sprite, lease).await?;
        let session = slot.session.as_mut().ok_or(NO_PAGE)?;
        let frame = session.frame().await?;
        self.browser.check_session(session)?;
        Ok(frame)
    }

    pub async fn browser_input(
        &self,
        sprite: &str,
        lease: &str,
        document_id: &str,
        event: BrowserInput,
    ) -> Result<Value, String> {
        let mut slot = self.browser.existing(sprite).await?;
        self.browser.renew(sprite, lease).await?;
        let control = matches!(
            &event,
            BrowserInput::Navigate { .. }
                | BrowserInput::SetForeground { .. }
                | BrowserInput::Resize { .. }
                | BrowserInput::Back
                | BrowserInput::Forward
                | BrowserInput::Reload
                | BrowserInput::SelectTab { .. }
                | BrowserInput::CloseTab { .. }
                | BrowserInput::NewTab
                | BrowserInput::NewProfile { .. }
                | BrowserInput::SelectProfile { .. }
                | BrowserInput::CloseProfile { .. }
        );
        use BrowserInput::*;
        let timeout_phase = match &event {
            Navigate { .. } | OpenLink { .. } | Back | Forward | Reload => "navigation_timeout",
            _ => "renderer_timeout",
        };
        let budget = match &event {
            Copy | CopyAt { .. } | CopyLink { .. } | Paste { .. } => 25,
            OpenLink { .. } => 29,
            _ if control => 29,
            _ => 5,
        };
        timeout(Duration::from_secs(budget), async {
            let session = slot.session.as_mut().ok_or(NO_PAGE)?;
            session.sync_chrome_tabs().await.map_err(preview_error)?;
            let (current, origin, address) = session.document().await?;
            if session.view_id(&current, &address) != document_id {
                return Err(failure("document_changed"));
            }
            let document_id = current.as_str();
            self.browser.check_session(session)?;
            self.browser.renew(sprite, lease).await?;
            if let SetForeground { enabled } = event {
                slot.set_foreground(enabled).await?;
                self.browser
                    .check_session(slot.session.as_ref().ok_or(NO_PAGE)?)?;
                return Ok(Value::Null);
            }
            if session.headed && !session.foreground {
                return Err(failure("window_minimized"));
            }
            if let Resize { width, height } = event {
                session.resize(width, height).await?;
                return Ok(Value::Null);
            }
            if control {
                session.control(event).await?;
                return Ok(Value::Null);
            }
            let blank = origin == "null";
            match &event {
                Tap { .. } if session.session_id.is_empty() => return Err(failure("invalid_request")),
                Hover { x, y } | Select { x, y, .. } | CopyAt { x, y } | Click { x, y } | Tap { x, y }
                | ContextMenu { x, y } | OpenLink { x, y } | CopyLink { x, y }
                    if *x >= session.width || *y >= session.height =>
                {
                    return Err(failure("invalid_request"));
                }
                Select { end_x, end_y, .. }
                    if *end_x >= session.width || *end_y >= session.height =>
                {
                    return Err(failure("invalid_request"));
                }
                _ => {}
            }
            match event {
                FocusedField => {
                    self.browser.replace_field(sprite, lease, None).await?;
                    let Some((focus, reply)) = session.focused_field(document_id, &origin).await? else {
                        return Ok(Value::Null);
                    };
                    self.browser.check_session(session)?;
                    self.browser.replace_field(sprite, lease, Some(focus)).await?;
                    return Ok(reply);
                }
                FillField { field_id, origin: expected, text } => {
                    let focus = self.browser.replace_field(sprite, lease, None).await?
                        .ok_or_else(|| failure("field_changed"))?;
                    if expected != origin || field_id != focus.id {
                        return Err(failure("field_changed"));
                    }
                    return session.fill_field(document_id, &origin, focus, text).await;
                }
                Hover { x, y } => {
                    if blank {
                        return Ok(json!({"cursor":"default"}));
                    }
                    if !session.session_id.is_empty() {
                        session
                            .call(
                                "Input.dispatchMouseEvent",
                                json!({"type":"mouseMoved","x":x,"y":y}),
                            )
                            .await
                            .map_err(preview_error)?;
                    }
                    let expression = format!("{}({x},{y})", include_str!("cursor.js"));
                    let result = session
                        .evaluate_for_document(document_id, &expression)
                        .await?;
                    return Ok(json!({"cursor":safe_cursor(&result)}));
                }
                ContextMenu { x, y } => {
                    let menu = if blank { Value::Null } else {
                        session.menu_at(document_id, x, y, false).await?
                    };
                    if menu["frame"] == true { return Err(failure("embedded_frame")); }
                    // The site never supplies a menu, a URL or HTML to the UI.
                    return Ok(json!({
                        "handled":menu["handled"] == true, "link":menu["link"] == true,
                        "media":menu["media"] == true, "selection":menu["selection"] == true,
                        "editable":menu["editable"] == true,
                    }));
                }
                CopyLink { x, y } | OpenLink { x, y } => {
                    let result = session.menu_at(document_id, x, y, true).await?;
                    let url = result.as_str()
                        .filter(|s| s.len() <= 8192 && !s.chars().any(char::is_control))
                        .and_then(|s| crate::http_url(s).ok())
                        .ok_or_else(|| failure("element_missing"))?;
                    if matches!(event, CopyLink { .. }) {
                        use base64::{Engine, engine::general_purpose::STANDARD};
                        return Ok(json!({"items":[{"name":"","mime":"text/plain","data":STANDARD.encode(url.as_str())}]}));
                    }
                    self.browser.check_session(session)?;
                    self.browser.renew(sprite, lease).await?;
                    session.control(NewTab).await?;
                    session.control(Navigate { url: url.into() }).await?;
                    return Ok(Value::Null);
                }
                Copy => return session.clipboard(document_id, None).await,
                CopyAt { x, y } => return session.clipboard_at(document_id, x, y).await,
                Paste { items } => return session.clipboard(document_id, Some(items)).await,
                Select { x, y, end_x, end_y } => {
                    return session
                        .selection(
                            document_id,
                            json!({"mode":"range","x":x,"y":y,"endX":end_x,"endY":end_y}),
                        )
                        .await;
                }
                Key {
                    ref key,
                    modifiers: 2 | 4,
                } if matches!(key.as_str(), "a" | "A") => {
                    if blank {
                        return Ok(Value::Null);
                    }
                    return session.selection(document_id, json!({"mode":"all"})).await;
                }
                Click { x, y } | Tap { x, y } if !blank => {
                    session
                        .selection(document_id, json!({"mode":"target","x":x,"y":y}))
                        .await?;
                }
                _ => {}
            }
            for (method, mut params) in event.commands(session.width, session.height)? {
                // A button press or keyDown can replace the document before
                // its release. Do not finish that gesture on the new page.
                if session.document().await?.0 != document_id {
                    return Err(failure("document_changed"));
                }
                self.browser.check_session(session)?;
                self.browser.renew(sprite, lease).await?;
                if cfg!(target_os = "macos") && session.session_id.is_empty() {
                    // Check again in WebKit before delivering each input event.
                    params["documentId"] = json!(document_id);
                }
                session.call(method, params).await.map_err(preview_error)?;
            }
            Ok(Value::Null)
        })
        .await
        .map_err(|_| {
            failure(slot.session.as_ref().map_or(timeout_phase, |session| {
                session.chrome_tabs.timeout_phase(&session.session_id, timeout_phase)
            }))
        })?
    }

    pub async fn browser_release(&self, sprite: &str, lease: &str) {
        self.browser.finish(sprite, lease, false).await;
    }
}

impl BrowserSession {
    async fn menu_at(
        &mut self,
        document_id: &str,
        x: u32,
        y: u32,
        resolve: bool,
    ) -> Result<Value, String> {
        let expression = format!(
            "{}({})",
            include_str!("context_menu.js").trim(),
            json!({ "x":x, "y":y, "resolve":resolve })
        );
        self.evaluate_for_document(document_id, &expression).await
    }

    // These scripts run outside the site's JS world. Keep the world stable
    // within this document so Copy can find the last manual click target.
    pub(super) async fn evaluate_for_document(
        &mut self,
        document_id: &str,
        expression: &str,
    ) -> Result<Value, String> {
        let mut params = json!({"returnByValue":true,"awaitPromise":true});
        if self.session_id.is_empty() {
            // The helper checks both its committed page and the isolated
            // world's token immediately before executing the expression.
            params["documentId"] = json!(document_id);
            params["expression"] = json!(expression);
        } else {
            let tree = self
                .call("Page.getFrameTree", json!({}))
                .await
                .map_err(preview_error)?;
            let frame = &tree["frameTree"]["frame"];
            if frame["loaderId"] != document_id {
                return Err(failure("document_changed"));
            }
            let world = self
                .call(
                    "Page.createIsolatedWorld",
                    json!({
                        "frameId":frame["id"],"worldName":"SolarPreview"
                    }),
                )
                .await
                .map_err(preview_error)?;
            let context = world["executionContextId"]
                .as_i64()
                .ok_or_else(|| failure("script_failed"))?;
            // A process swap can recycle a numeric execution context ID.
            // Stamp it first, revalidate the loader, then guard the script
            // inside that same JS global before exposing any clipboard data.
            let token = json!(document_id);
            self.call(
                "Runtime.evaluate",
                json!({"contextId": context, "expression": format!("globalThis.solarDocument={token}")}),
            )
            .await
            .map_err(preview_error)?;
            if self.document().await?.0 != document_id {
                return Err(failure("document_changed"));
            }
            params["contextId"] = json!(context);
            params["expression"] = Value::String(format!(
                "globalThis.solarDocument==={token} ? (\n{expression}\n) : ({{solarDocumentChanged:true}})"
            ));
        }
        let mut response = self
            .call("Runtime.evaluate", params)
            .await
            .map_err(preview_error)?;
        if self.document().await?.0 != document_id
            || response["result"]["value"]["solarDocumentChanged"] == true
        {
            return Err(failure("document_changed"));
        }
        if response.get("exceptionDetails").is_some() {
            return Err(failure("script_failed"));
        }
        Ok(response["result"]["value"].take())
    }

    async fn selection(&mut self, document_id: &str, args: Value) -> Result<Value, String> {
        let expression = format!("{}({args})", include_str!("selection.js"));
        let result = self.evaluate_for_document(document_id, &expression).await?;
        if result == true {
            Ok(Value::Null)
        } else if result == "embedded_frame" {
            Err(failure("embedded_frame"))
        } else {
            Err(failure("interaction_unavailable"))
        }
    }

    // Read the top-level URL from Chrome itself. A site can neither supply its
    // own origin label nor inject credentials or query strings into that label.
    pub(super) async fn document(&mut self) -> Result<(String, String, String), String> {
        let tree = self
            .call("Page.getFrameTree", json!({}))
            .await
            .map_err(preview_error)?;
        let frame = &tree["frameTree"]["frame"];
        if !self.session_id.is_empty()
            && let Some(id) = frame["id"].as_str()
        {
            self.chrome_tabs.note_main_frame(&self.session_id, id);
        }
        let raw = frame["url"]
            .as_str()
            .filter(|raw| !raw.is_empty())
            .ok_or_else(|| failure("no_document"))?;
        let (origin, address) = if raw == "about:blank" {
            ("null".into(), raw.to_owned())
        } else {
            let mut url = crate::http_url(raw).map_err(|_| failure("blocked_url"))?;
            url.set_query(None);
            url.set_fragment(None);
            let origin = url.origin().ascii_serialization();
            let address = if url.as_str().len() <= 8192 {
                url.to_string()
            } else {
                origin.clone()
            };
            (origin, address)
        };
        let id = frame["loaderId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| failure("no_document"))?;
        Ok((id.to_owned(), origin, address))
    }

    fn view_id(&self, loader: &str, address: &str) -> String {
        // Keep the page identity stable for a typed draft. Bind pointer
        // input to its viewport even if a later resize restores the old size.
        use std::hash::{DefaultHasher, Hash, Hasher};
        // History API route changes can keep the very same JS document.
        let mut hash = DefaultHasher::new();
        address.hash(&mut hash);
        format!("{loader}-{}-{:016x}", self.viewport_revision, hash.finish())
    }

    async fn frame(&mut self) -> Result<BrowserFrame, String> {
        let mut phase = "renderer_timeout";
        timeout(Duration::from_secs(6), async {
            if self.session_id.is_empty() && self.version.is_none() {
                let info = self
                    .call("Solar.browserInfo", json!({}))
                    .await
                    .map_err(preview_error)?;
                self.version = super::presentation::version(&info["version"]);
            }
            // Only retry read-only frames. A redirect can replace the JS world
            // mid-snapshot. A script-closed popup can also detach its target.
            for delay in [25, 50, 100, 160, 250] {
                match self.capture_frame(&mut phase).await {
                    Err(error)
                        if matches!(
                            browser_failure_kind(&error),
                            Some(
                                "document_changed"
                                    | "no_document"
                                    | "snapshot_failed"
                                    | "snapshot_timeout"
                                    | "tab_unavailable"
                                    | "script_failed"
                                    | "browser_failed"
                            )
                        ) =>
                    {
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                    }
                    result => return result,
                }
            }
            self.capture_frame(&mut phase).await
        })
        .await
        .map_err(|_| {
            // Chrome may stop answering Page.getFrameTree until an in-flight
            // navigation commits. Report the pending step when we know it.
            failure(self.chrome_tabs.timeout_phase(&self.session_id, phase))
        })?
    }

    async fn capture_frame(&mut self, phase: &mut &'static str) -> Result<BrowserFrame, String> {
        *phase = "renderer_timeout";
        self.sync_chrome_tabs().await.map_err(preview_error)?;
        // Don't label a screenshot with another site's origin during a redirect.
        let before = self.document().await?;
        self.chrome_tabs.check_navigation()?;
        let controls = self.controls().await?;
        // A minimized native Chrome surface may never answer a
        // capture request. Reconnect without disclosing stale pixels
        // or surfacing the host window before the viewer confirms.
        if self.headed && self.foreground && self.chrome_minimized().await.map_err(preview_error)? {
            self.foreground = false;
            self.viewport_revision += 1;
        }
        let paused = self.headed && !self.foreground;
        let jpeg = if paused {
            String::new()
        } else {
            // Chrome can drop the compositor callback when a popup closes
            // or a redirect replaces a surface. Reserve time in the frame
            // budget to discover the current tab and request fresh pixels.
            let chrome = !self.session_id.is_empty();
            *phase = "snapshot_timeout";
            let capture = self.call(
                "Page.captureScreenshot",
                json!({"format":"jpeg","quality":77,"captureBeyondViewport":false}),
            );
            let mut result = if chrome {
                timeout(Duration::from_secs(2), capture)
                    .await
                    .map_err(|_| failure("snapshot_timeout"))?
            } else {
                capture.await
            }
            .map_err(preview_error)?;
            *phase = "renderer_timeout";
            let Value::String(jpeg) = result["data"].take() else {
                return Err(failure("snapshot_failed"));
            };
            if jpeg.is_empty() || jpeg.len() > 4_194_304 {
                return Err(failure("snapshot_failed"));
            }
            jpeg
        };
        if before != self.document().await? {
            return Err(failure("document_changed"));
        }
        Ok(BrowserFrame {
            jpeg,
            paused,
            document_id: self.view_id(&before.0, &before.2),
            field_input_enabled: !paused && self.field_input_enabled(&before.0, &before.1),
            touch_enabled: !paused && !self.session_id.is_empty(),
            page_id: before.0,
            origin: before.1,
            url: before.2,
            engine: if self.session_id.is_empty() {
                "webkit"
            } else {
                "chrome"
            },
            ephemeral: cfg!(target_os = "linux") || self.session_id.is_empty(),
            clipboard_enabled: !paused,
            context_menu_enabled: !paused,
            controls,
            width: self.width,
            height: self.height,
            browser_version: self.version.clone(),
            foreground: self.can_present.then_some(self.foreground),
            resizable: !paused,
            stream_enabled: true,
            frame_id: String::new(),
        }
        .identify())
    }
}

impl BrowserInput {
    fn commands(self, width: u32, height: u32) -> Result<Vec<(&'static str, Value)>, String> {
        let mouse = "Input.dispatchMouseEvent";
        let touch = "Input.dispatchTouchEvent";
        let key_event = "Input.dispatchKeyEvent";
        let commands = match self {
            // Chrome generates the compatibility click itself unless the site
            // cancels it. Never follow this with mouse events or a retry.
            Self::Tap { x, y } if x < width && y < height => vec![
                (
                    touch,
                    json!({"type":"touchStart","touchPoints":[{"x":x,"y":y}]}),
                ),
                (touch, json!({"type":"touchEnd","touchPoints":[]})),
            ],
            Self::Click { x, y } if x < width && y < height => ["mousePressed", "mouseReleased"]
                .into_iter()
                .map(|kind| {
                    (
                        mouse,
                        json!({"type":kind, "x":x, "y":y, "button":"left", "clickCount":1}),
                    )
                })
                .collect(),
            Self::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            } if x < width && y < height && delta_x.is_finite() && delta_y.is_finite() => vec![(
                mouse,
                json!({"type":"mouseWheel", "x":x,"y":y,"deltaX":delta_x.clamp(-4000.,4000.),"deltaY":delta_y.clamp(-4000.,4000.)}),
            )],
            Self::Text { text } if !text.is_empty() && text.len() <= 32_768 => {
                vec![("Input.insertText", json!({"text":text}))]
            }
            Self::Key { key, modifiers } if modifiers <= 15 => {
                let code = match key.as_str() {
                    "Backspace" => 8,
                    "Tab" => 9,
                    "Enter" => 13,
                    "Escape" => 27,
                    "PageUp" => 33,
                    "PageDown" => 34,
                    "End" => 35,
                    "Home" => 36,
                    "ArrowLeft" => 37,
                    "ArrowUp" => 38,
                    "ArrowRight" => 39,
                    "ArrowDown" => 40,
                    "Delete" => 46,
                    _ => return Err("Unsupported browser key.".into()),
                };
                let mut down = json!({"type":"rawKeyDown","key":key,"windowsVirtualKeyCode":code,"modifiers":modifiers});
                let mut up = down.clone();
                up["type"] = json!("keyUp");
                if code == 13 {
                    down["type"] = json!("keyDown");
                    down["text"] = json!("\r");
                }
                vec![(key_event, down), (key_event, up)]
            }
            _ => return Err("Unsupported browser input.".into()),
        };
        Ok(commands)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LocalAccess, ToolContext};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[test]
    fn cursors_are_keywords_never_images_or_untrusted_styles() {
        for bad in [
            json!("url(https://example.invalid/tracker), pointer"),
            json!("none"),
            json!("auto"),
            json!("pointer; color: red"),
            json!({"cursor":"text"}),
            Value::Null,
        ] {
            assert_eq!(safe_cursor(&bad), "default");
        }
        for allowed in ["pointer", "text", "not-allowed", "zoom-in", "ew-resize"] {
            assert_eq!(safe_cursor(&json!(allowed)), allowed);
        }
    }

    #[test]
    fn browser_input_is_a_small_typed_protocol() {
        for input in [
            json!({"kind":"click","x":1280,"y":17}),
            json!({"kind":"tap","x":0,"y":800}),
            json!({"kind":"tap","x":0,"y":0,"type":"touchMove"}),
            json!({"kind":"scroll","x":0,"y":800,"deltaX":0,"deltaY":1}),
            json!({"kind":"text","text":""}),
            json!({"kind":"text","text":"x".repeat(32_769)}),
            json!({"kind":"key","key":"F12","modifiers":0}),
            json!({"kind":"key","key":"a","modifiers":0}),
            json!({"kind":"click","x":25,"y":16,"method":"Runtime.evaluate"}),
            json!({"kind":"Runtime.evaluate","expression":"1"}),
        ] {
            if let Ok(event) = serde_json::from_value::<BrowserInput>(input) {
                assert!(event.commands(WIDTH, HEIGHT).is_err());
            }
        }
        let wheel: BrowserInput =
            serde_json::from_value(json!({"kind":"scroll","x":0,"y":0,"deltaX":0,"deltaY":250}))
                .unwrap();
        let (method, params) = wheel.commands(WIDTH, HEIGHT).unwrap().pop().unwrap();
        assert_eq!(method, "Input.dispatchMouseEvent");
        assert_eq!(params["deltaY"], 250.);
        let tap: BrowserInput = serde_json::from_value(json!({"kind":"tap","x":7,"y":9})).unwrap();
        assert_eq!(
            tap.commands(WIDTH, HEIGHT).unwrap(),
            vec![
                (
                    "Input.dispatchTouchEvent",
                    json!({"type":"touchStart","touchPoints":[{"x":7,"y":9}]})
                ),
                (
                    "Input.dispatchTouchEvent",
                    json!({"type":"touchEnd","touchPoints":[]})
                ),
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn abandoned_takeover_expires_and_cannot_be_renewed() {
        let manager = BrowserManager::new();
        manager.manual.lock().await.replace(Lease {
            sprite: "alpha".into(),
            token: "original".into(),
            last_active: Instant::now(),
            field: None,
        });
        assert!(!manager.in_use(Some("other")).await);
        assert!(manager.renew("other", "original").await.is_err());
        assert!(manager.renew("alpha", "wrong").await.is_err());
        assert!(manager.in_use(None).await);
        tokio::time::advance(INACTIVE).await;
        assert!(manager.renew("alpha", "original").await.is_err());
        assert!(!manager.in_use(None).await);
        manager.finish("alpha", "original", true).await;
        assert!(manager.manual.lock().await.is_none());
    }

    // Exercise the public tool path, including executable discovery, without a
    // provider, an external site, shared profile or desktop display.
    async fn control(
        broker: &ToolBroker,
        id: &str,
        lease: &str,
        frame: &BrowserFrame,
        event: BrowserInput,
    ) -> BrowserFrame {
        broker
            .browser_input(id, lease, &frame.document_id, event)
            .await
            .unwrap();
        broker.browser_frame(id, lease).await.unwrap()
    }

    async fn check_pointer(broker: &ToolBroker, id: &str, lease: &str, frame: &BrowserFrame) {
        use BrowserInput::*;
        let doc = &frame.document_id;
        for (x, y, expected) in [
            (435, 120, "pointer"),
            (435, 175, "text"),
            (435, 235, "not-allowed"),
            (435, 295, "default"),
            (435, 355, "text"),
            (609, 355, "default"),
            (950, 540, "default"),
        ] {
            let value = broker
                .browser_input(id, lease, doc, Hover { x, y })
                .await
                .unwrap();
            assert_eq!(value, json!({"cursor":expected}), "hit {x}, {y}");
        }
        for invalid in [
            Hover { x: WIDTH, y: 10 },
            Tap { x: WIDTH, y: 10 },
            CopyAt { x: 0, y: HEIGHT },
            Select {
                x: 0,
                y: HEIGHT,
                end_x: 20,
                end_y: 30,
            },
            Select {
                x: 0,
                y: 0,
                end_x: WIDTH,
                end_y: 10,
            },
        ] {
            assert_eq!(
                broker
                    .browser_input(id, lease, doc, invalid)
                    .await
                    .unwrap_err(),
                failure("invalid_request")
            );
        }
        assert_eq!(
            broker
                .browser_input(
                    id,
                    lease,
                    "stale",
                    Select {
                        x: 420,
                        y: 355,
                        end_x: 550,
                        end_y: 355
                    }
                )
                .await
                .unwrap_err(),
            failure("document_changed")
        );
        let probe = |expression: &'static str| async move {
            let mut slot = broker.browser.existing(id).await.unwrap();
            let session = slot.session.as_mut().unwrap();
            session
                .evaluate_for_document(&frame.page_id, expression)
                .await
                .unwrap()
        };
        assert_eq!(frame.touch_enabled, frame.engine == "chrome");
        if frame.touch_enabled {
            assert_eq!(
                probe("document.getElementById('link').dataset.moved").await,
                "yes"
            );
            probe(
                r#"(() => {
                    window.taps = [];
                    for (const type of ['touchstart', 'touchend', 'click']) {
                        document.addEventListener(type, e => {
                            if (e.isTrusted) window.taps.push(type);
                        }, {passive:true});
                    }
                    return true;
                })()"#,
            )
            .await;
            broker
                .browser_input(id, lease, doc, Tap { x: 950, y: 540 })
                .await
                .unwrap();
            assert_eq!(
                probe("new Promise(resolve => setTimeout(() => resolve(taps), 100))").await,
                json!(["touchstart", "touchend", "click"])
            );
        } else {
            assert_eq!(
                broker
                    .browser_input(id, lease, doc, Tap { x: 950, y: 540 })
                    .await
                    .unwrap_err(),
                failure("invalid_request")
            );
        }
        assert_eq!(probe("typeof window.siteProperty").await, "undefined");
        probe("document.getElementById('locked').focus()").await;
        for (x, end_x) in [(421, 558), (558, 421)] {
            let event = Select {
                x,
                y: 355,
                end_x,
                end_y: 355,
            };
            assert_eq!(
                broker.browser_input(id, lease, doc, event).await.unwrap(),
                Value::Null
            );
            assert_eq!(
                probe("getSelection().toString().trim()").await,
                "Orbit text"
            );
            assert_eq!(
                probe("document.getElementById('note').hasAttribute('data-clicked')").await,
                false
            );
        }
        // Start with a field focused, as WebKit can when a tab opens.
        probe("document.getElementById('public').focus()").await;
        broker
            .browser_input(id, lease, doc, Click { x: 430, y: 355 })
            .await
            .unwrap();
        assert_eq!(probe("globalThis.solarCopyTarget?.id").await, "note");
        assert_eq!(probe("document.activeElement.tagName").await, "BODY");
        broker
            .browser_input(
                id,
                lease,
                doc,
                Key {
                    key: "a".into(),
                    modifiers: 2,
                },
            )
            .await
            .unwrap();
        assert_eq!(probe("globalThis.solarCopyTarget").await, Value::Null);
        assert_eq!(
            probe("getSelection().toString().includes('Orbit text')").await,
            true
        );
    }

    async fn check_controls(broker: &ToolBroker, ctx: &ToolContext, origin: &str) {
        use BrowserInput::*;
        let id = &ctx.sprite_id;
        let (lease, blank) = broker
            .open_browser_for_user(ctx)
            .await
            .unwrap()
            .into_parts();
        let controls = serde_json::to_value(&blank).unwrap();
        assert_eq!(controls["clipboardEnabled"], true);
        assert_eq!(
            broker
                .browser_input(id, &lease, &blank.document_id, Hover { x: 0, y: 0 })
                .await
                .unwrap(),
            json!({"cursor":"default"})
        );
        assert_eq!(blank.url, "about:blank");
        assert_eq!(controls["tabs"].as_array().unwrap().len(), 1);
        assert_eq!(controls["profiles"][0]["id"], "default");
        let first = controls["tabs"][0]["id"].as_str().unwrap().to_owned();
        for event in [
            Navigate {
                url: "file:///tmp".into(),
            },
            Navigate {
                url: "https://user:secret@example.test".into(),
            },
            CloseTab { id: first.clone() },
            CloseProfile {
                id: "default".into(),
            },
            NewProfile {
                name: " DEFAULT ".into(),
            },
        ] {
            assert!(
                broker
                    .browser_input(id, &lease, &blank.document_id, event)
                    .await
                    .is_err()
            );
        }
        let a = control(
            broker,
            id,
            &lease,
            &blank,
            Navigate {
                url: format!("{origin}/remember?secret=private#private"),
            },
        )
        .await;
        assert_eq!(a.url, format!("{origin}/remember"));
        check_pointer(broker, id, &lease, &a).await;
        let b = control(broker, id, &lease, &a, NewTab).await;
        assert_eq!(b.url, "about:blank");
        assert!(
            broker
                .browser_input(
                    id,
                    &lease,
                    &a.document_id,
                    Text {
                        text: "stale".into()
                    }
                )
                .await
                .is_err()
        );
        let second = serde_json::to_value(&b).unwrap()["tabs"][1]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let b = control(
            broker,
            id,
            &lease,
            &b,
            Navigate {
                url: format!("{origin}/check"),
            },
        )
        .await;
        broker.browser_release(id, &lease).await;
        let inspected = broker
            .execute("browser_inspect", json!({}), ctx)
            .await
            .unwrap();
        assert!(inspected.content.contains("Recognized"));
        let (lease, again) = broker
            .open_browser_for_user(ctx)
            .await
            .unwrap()
            .into_parts();
        assert_eq!(again.url, b.url);
        let profile = control(
            broker,
            id,
            &lease,
            &again,
            NewProfile {
                name: "Work".into(),
            },
        )
        .await;
        let meta = serde_json::to_value(&profile).unwrap();
        assert_eq!(meta["tabs"].as_array().unwrap().len(), 1);
        assert_eq!(meta["profiles"][1]["active"], true);
        assert_eq!(meta["ephemeral"], controls["ephemeral"]);
        let work = meta["profiles"][1]["id"].as_str().unwrap().to_owned();
        assert!(
            broker
                .browser_input(
                    id,
                    &lease,
                    &again.document_id,
                    Text {
                        text: "stale".into()
                    }
                )
                .await
                .is_err()
        );
        let check = control(
            broker,
            id,
            &lease,
            &profile,
            Navigate {
                url: format!("{origin}/check"),
            },
        )
        .await;
        broker.browser_release(id, &lease).await;
        let inspected = broker
            .execute("browser_inspect", json!({}), ctx)
            .await
            .unwrap();
        assert!(inspected.content.contains("Guest"));
        let (lease, other) = broker
            .open_browser_for_user(ctx)
            .await
            .unwrap()
            .into_parts();
        assert_eq!(check.url, other.url);
        let original = control(
            broker,
            id,
            &lease,
            &other,
            SelectProfile {
                id: "default".into(),
            },
        )
        .await;
        assert_eq!(original.url, b.url);
        let restored = control(broker, id, &lease, &original, SelectTab { id: first }).await;
        assert_eq!(restored.url, a.url);
        let restored = control(broker, id, &lease, &restored, CloseTab { id: second }).await;
        let restored = control(
            broker,
            id,
            &lease,
            &restored,
            CloseProfile { id: work.clone() },
        )
        .await;
        assert!(
            broker
                .browser_input(
                    id,
                    &lease,
                    &restored.document_id,
                    SelectProfile { id: work }
                )
                .await
                .is_err()
        );
        let meta = serde_json::to_value(&restored).unwrap();
        assert_eq!(meta["profiles"].as_array().unwrap().len(), 1);
        assert_eq!(meta["tabs"].as_array().unwrap().len(), 1);
        let mut current = control(
            broker,
            id,
            &lease,
            &restored,
            Navigate {
                url: format!("{origin}/check"),
            },
        )
        .await;
        assert_eq!(serde_json::to_value(&current).unwrap()["canGoBack"], true);
        for (event, path) in [(Back, "remember"), (Forward, "check"), (Reload, "check")] {
            broker
                .browser_input(id, &lease, &current.document_id, event)
                .await
                .unwrap();
            current = timeout(Duration::from_secs(8), async {
                loop {
                    if let Ok(frame) = broker.browser_frame(id, &lease).await
                        && frame.url == format!("{origin}/{path}")
                        && frame.document_id != current.document_id
                    {
                        break frame;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .expect("Browser history did not reach the expected page");
        }
        broker.browser_release(id, &lease).await;
    }

    #[derive(Default)]
    struct HeldRedirect {
        arrived: tokio::sync::Notify,
        resume: tokio::sync::Notify,
    }

    impl HeldRedirect {
        async fn check_timeout(&self, broker: &ToolBroker, id: &str, lease: &str, code: &str) {
            timeout(Duration::from_secs(8), self.arrived.notified())
                .await
                .expect("redirect never reached the local server");
            // First read the old view while the destination is waiting to
            // commit, then age the deadline without slowing the live fixture.
            let error = match broker.browser_frame(id, lease).await {
                // Some Chrome builds block reads during navigation. Others
                // continue returning the last view. Both need a deadline.
                Err(error) => Some(error),
                Ok(_) => {
                    tokio::time::pause();
                    tokio::time::advance(Duration::from_secs(21)).await;
                    tokio::time::resume();
                    broker.browser_frame(id, lease).await.err()
                }
            };
            self.resume.notify_one();
            assert_eq!(error, Some(failure(code)));
        }
    }

    async fn check_popup_navigation(
        broker: &ToolBroker,
        id: &str,
        origin: &str,
        foreground: bool,
        held: Option<&HeldRedirect>,
    ) {
        use BrowserInput::*;
        use base64::{Engine, engine::general_purpose::STANDARD};
        let (lease, frame) = broker.browser_take_over(id).await.unwrap().into_parts();
        let frame = if foreground {
            let visible =
                control(broker, id, &lease, &frame, SetForeground { enabled: true }).await;
            assert_eq!(visible.foreground, Some(true));
            visible
        } else {
            frame
        };
        let input = async |frame: &BrowserFrame, event| {
            broker
                .browser_input(id, &lease, &frame.document_id, event)
                .await
        };
        let until = async |path: &str, count: usize| {
            timeout(Duration::from_secs(8), async {
                loop {
                    let page = broker.browser_frame(id, &lease).await.unwrap_or_else(|error| {
                        panic!("Waiting for {path} with {count} tabs (foreground={foreground}): {error}")
                    });
                    let tabs = serde_json::to_value(&page.controls).unwrap()["tabs"].clone();
                    if page.url == format!("{origin}/{path}")
                        && tabs.as_array().unwrap().len() == count
                    {
                        return page;
                    }
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("Waiting for {path} with {count} tabs"))
        };
        let active_id = |f: &BrowserFrame| {
            serde_json::to_value(&f.controls).unwrap()["tabs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|tab| tab["active"] == true)
                .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let opener = control(
            broker,
            id,
            &lease,
            &frame,
            Navigate {
                url: format!("{origin}/opener"),
            },
        )
        .await;
        assert!(opener.context_menu_enabled);
        let link = ContextMenu { x: 450, y: 120 };
        let menu = input(&opener, link).await.unwrap();
        assert_eq!(menu["link"], true);
        let copied = input(&opener, CopyLink { x: 450, y: 120 }).await.unwrap();
        assert_eq!(
            copied["items"][0]["data"],
            STANDARD.encode(format!("{origin}/check"))
        );
        let field = input(&opener, ContextMenu { x: 450, y: 172 })
            .await
            .unwrap();
        assert_eq!(field["editable"], true);
        let custom = input(&opener, ContextMenu { x: 450, y: 355 })
            .await
            .unwrap();
        assert_eq!(custom["handled"], true);
        assert!(input(&opener, OpenLink { x: 450, y: 120 }).await.is_err());
        input(&opener, ContextMenu { x: 450, y: 120 })
            .await
            .unwrap();
        input(&opener, OpenLink { x: 450, y: 120 }).await.unwrap();
        let link = until("check", 2).await;
        let opener = control(
            broker,
            id,
            &lease,
            &link,
            CloseTab {
                id: active_id(&link),
            },
        )
        .await;
        assert_eq!(opener.url, format!("{origin}/opener"));
        // An ordinary anchor defaults to noopener, but still opens a real tab.
        input(&opener, Click { x: 450, y: 534 }).await.unwrap();
        let external = until("check", 2).await;
        let opener = control(
            broker,
            id,
            &lease,
            &external,
            CloseTab {
                id: active_id(&external),
            },
        )
        .await;

        // The popup follows an HTTP redirect and a script redirect. A real
        // window.opener must survive both to deliver the callback.
        input(&opener, Click { x: 450, y: 585 }).await.unwrap();
        if let Some(held) = held {
            held.check_timeout(broker, id, &lease, "popup_timeout")
                .await;
        }
        let popup = until("callback", 2).await;
        assert_ne!(active_id(&opener), active_id(&popup));
        assert_eq!(
            input(
                &opener,
                Text {
                    text: "stale".into()
                }
            )
            .await
            .unwrap_err(),
            failure("document_changed")
        );
        // The subwindow may already have closed before the JS reply arrives.
        let _ = input(&popup, Click { x: 450, y: 643 }).await;
        let returned = until("received", 1).await;
        assert_eq!(active_id(&returned), active_id(&opener));
        assert_ne!(opener.document_id, returned.document_id);
        assert_eq!(
            input(&popup, Click { x: 450, y: 120 }).await.unwrap_err(),
            failure("document_changed")
        );
        let returned = if let Some(held) = held {
            input(&returned, Click { x: 450, y: 686 }).await.unwrap();
            held.check_timeout(broker, id, &lease, "redirect_timeout")
                .await;
            until("callback", 1).await
        } else {
            returned
        };
        // Restore the original page and profile for the handback checks.
        let restored = if foreground {
            control(
                broker,
                id,
                &lease,
                &returned,
                SetForeground { enabled: false },
            )
            .await
        } else {
            returned
        };
        if !foreground || frame.engine == "webkit" {
            input(&restored, Navigate { url: frame.url }).await.unwrap();
        }
        broker.browser_release(id, &lease).await;
    }

    async fn check_presentation(broker: &ToolBroker, id: &str) {
        use BrowserInput::*;
        let BrowserTakeover { lease, frame } = broker.browser_take_over(id).await.unwrap();
        assert!(frame.resizable && frame.stream_enabled);
        if frame.engine == "chrome" {
            assert!(frame.browser_version.is_some());
        }
        let small = control(
            broker,
            id,
            &lease,
            &frame,
            Resize {
                width: 392,
                height: 810,
            },
        )
        .await;
        assert_eq!((small.width, small.height), (392, 810));
        assert_eq!(frame.page_id, small.page_id);
        assert_ne!(frame.document_id, small.document_id);
        for (doc, input, reason) in [
            (
                &frame.document_id,
                Click { x: 20, y: 20 },
                "document_changed",
            ),
            (
                &small.document_id,
                Click { x: 392, y: 20 },
                "invalid_request",
            ),
            (
                &small.document_id,
                Resize {
                    width: 0,
                    height: 800,
                },
                "invalid_request",
            ),
            (
                &small.document_id,
                Resize {
                    width: 2561,
                    height: 240,
                },
                "invalid_request",
            ),
        ] {
            assert_eq!(
                broker
                    .browser_input(id, &lease, doc, input)
                    .await
                    .unwrap_err(),
                failure(reason)
            );
        }
        {
            let mut slot = broker.browser.existing(id).await.unwrap();
            let session = slot.session.as_mut().unwrap();
            assert_eq!(
                session.evaluate("[innerWidth,innerHeight]").await.unwrap(),
                json!([392, 810])
            );
        }
        let mut current = small;
        if current.foreground == Some(false)
            && (cfg!(target_os = "macos") || std::env::var_os("SOLAR_TEST_FOREGROUND").is_some())
        {
            let shown = control(
                broker,
                id,
                &lease,
                &current,
                SetForeground { enabled: true },
            )
            .await;
            assert_eq!(shown.foreground, Some(true));
            assert_eq!((shown.width, shown.height), (392, 810));
            if shown.engine == "chrome" {
                assert_eq!(shown.url, "about:blank");
                assert_ne!(shown.page_id, current.page_id);
            } else {
                assert_eq!(shown.page_id, current.page_id);
            }
            {
                let mut slot = broker.browser.existing(id).await.unwrap();
                let session = slot.session.as_mut().unwrap();
                timeout(Duration::from_secs(5), async {
                    while session.evaluate("document.visibilityState").await.unwrap() != "visible" {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                })
                .await
                .expect("the foreground tab did not become visible");
            }
            let again = control(broker, id, &lease, &shown, SetForeground { enabled: false }).await;
            assert_eq!(again.foreground, Some(false));
            assert_eq!(again.page_id, current.page_id);
            current = again;
        }
        let restored = control(
            broker,
            id,
            &lease,
            &current,
            Resize {
                width: WIDTH,
                height: HEIGHT,
            },
        )
        .await;
        assert_ne!(restored.document_id, frame.document_id);
        let fingerprint = restored.frame_id.clone();
        assert!(restored.changed_since(Some(&fingerprint)).is_none());
        broker.browser_release(id, &lease).await;
    }

    async fn exercise_chrome(access: LocalAccess) {
        let root = tempfile::tempdir().unwrap();
        let data_directory = root.path().join("sprite");
        let workspace = data_directory.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mut ctx = ToolContext {
            local_access: access,
            sprite_id: "alpha".into(),
            data_directory,
            workspace,
            allow_host_execution: true,
            screen_share_allowed: false,
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            cancellation: Default::default(),
            progress: None,
        };
        let private = root.path().join("blocked");
        if access == LocalAccess::GuardedAccount {
            std::fs::create_dir(&private).unwrap();
            std::fs::write(private.join("private.txt"), "PRIVATE-FIXTURE").unwrap();
            ctx.denied_roots.push(private.clone());
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let held = (access == LocalAccess::UserAccount)
            .then(|| std::sync::Arc::new(HeldRedirect::default()));
        let server_gate = held.clone();
        let server = tokio::spawn(async move {
            let html = r#"<!doctype html><title>Solar browser test</title>
                <script>
                  if(location.pathname==='/redirect') location.replace('/callback?private=token#hidden');
                  if(location.pathname==='/opener') addEventListener('message', event=>{
                    if(event.origin===location.origin && event.data==='done') history.pushState({}, '', '/received');
                  });
                  if(location.pathname==='/remember') document.cookie='solarFixture=yes; Path=/';
                  if(location.pathname==='/check') document.title=document.cookie.includes('solarFixture=yes')?'Recognized':'Guest';
                </script>
                <input readonly id="locked">
                <input id="public"><button onclick="document.title='Activated'">Check</button>
                <input type="password" autocomplete="off" style="position:absolute;left:30px;top:100px;width:180px;height:40px" id="private">
                <button style="position:absolute;left:30px;top:200px;width:180px;height:40px" onclick="if(document.querySelector('#private').value==='sample') document.title='Returned'">Finish</button>
                <script>window.siteProperty='spoof';</script>
                <style>.hit {position:absolute;left:420px;width:210px;height:40px;font:20px/40px monospace}</style>
                <a class="hit" id="link" href="/check" style="top:100px" onmousemove="this.dataset.moved='yes'">Link</a>
                <input class="hit" style="top:155px">
                <button disabled class="hit" style="top:215px">Disabled</button>
                <div class="hit" style="top:275px;cursor:url(data:image/png;base64,AA==),pointer">Spoof</div>
                <div class="hit" id="note" oncontextmenu="if(event.button===2) event.preventDefault()" style="top:335px" onclick="this.dataset.clicked='yes'">Orbit text</div>
                <textarea class="hit" style="top:395px" id="paste-text"></textarea>
                <div class="hit" style="top:455px" id="paste-media" tabindex="0"
                    onpaste="this.textContent=Array.from(event.clipboardData.files,f=>f.name).join('|');event.preventDefault()"></div>
                <a class="hit" href="/check" style="top:510px" target="_blank">Open</a>
                <button class="hit" style="top:565px" onclick="window.open('/begin','_blank')">Popup</button>
                <button class="hit" style="top:670px" onclick="location.assign('/begin')">Continue</button>
                <button class="hit" style="top:625px" onclick="opener.postMessage('done',location.origin);window.close()">Return</button>"#;
            while let Ok((mut socket, _)) = listener.accept().await {
                let gate = server_gate.clone();
                tokio::spawn(async move {
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                        html.len(),
                        html
                    );
                    let mut request = [0; 4096];
                    if socket.read(&mut request).await.is_ok() {
                        if request.starts_with(b"GET /redirect ")
                            && let Some(gate) = gate
                        {
                            gate.arrived.notify_one();
                            gate.resume.notified().await;
                        }
                        let bytes = if request.starts_with(b"GET /begin ") {
                            b"HTTP/1.1 302 Found\r\nLocation: /redirect\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".as_slice()
                        } else {
                            response.as_bytes()
                        };
                        let _ = socket.write_all(bytes).await;
                    }
                });
            }
        });
        let broker = ToolBroker::new(root.path().into()).unwrap();
        let id = ctx.sprite_id.as_str();
        assert!(broker.browser_take_over(id).await.is_err());
        check_controls(&broker, &ctx, &origin).await;
        super::super::clipboard::exercise_clipboard(&broker, &ctx, &origin).await;
        check_presentation(&broker, id).await;
        check_popup_navigation(&broker, id, &origin, false, held.as_deref()).await;
        if cfg!(target_os = "macos")
            || (access == LocalAccess::UserAccount
                && std::env::var_os("SOLAR_TEST_FOREGROUND").is_some())
        {
            check_popup_navigation(&broker, id, &origin, true, held.as_deref()).await;
        }
        // Exercise the decision boundary against a real document without
        // installing trust roots or disabling HTTPS validation in the fixture.
        for allow in [true, false] {
            let review = {
                let mut slot = broker.browser.existing(id).await.unwrap();
                let session = slot.session.as_mut().unwrap();
                let (doc, origin, _) = session.document().await.unwrap();
                let review = super::super::MixedContentReview {
                    id: doc,
                    origin,
                    failed: false,
                };
                session.pending = Some(review.clone());
                review
            };
            let mut stale = review.clone();
            stale.id.push('x');
            assert_eq!(
                broker
                    .resolve_browser_review(id, stale, true)
                    .await
                    .unwrap_err(),
                failure("document_changed")
            );
            assert!(broker.browser_take_over(id).await.is_err());
            let blocked = broker
                .execute("browser_inspect", json!({}), &ctx)
                .await
                .unwrap_err();
            assert_eq!(blocked, failure("mixed_pending"));
            let result = broker.resolve_browser_review(id, review, allow).await;
            if allow {
                assert!(result.unwrap().content.contains("Recognized"));
            } else {
                assert_eq!(result.unwrap_err(), failure("mixed_declined"));
                assert_eq!(
                    broker
                        .execute("browser_screenshot", json!({}), &ctx)
                        .await
                        .unwrap_err(),
                    failure("mixed_declined")
                );
            }
        }
        let opened = broker
            .execute(
                "browser_open",
                json!({"url":format!("{origin}/?fixture=1")}),
                &ctx,
            )
            .await
            .unwrap();
        assert!(opened.content.contains("Solar browser test"));
        for (selector, reason) in [
            ("#missing", "element_missing"),
            ("[", "invalid_selector"),
            ("#locked", "field_readonly"),
        ] {
            let error = broker
                .execute(
                    "browser_type",
                    json!({"selector":selector,"text":"sensitive"}),
                    &ctx,
                )
                .await
                .unwrap_err();
            assert_eq!(error, failure(reason));
        }
        broker
            .execute(
                "browser_type",
                json!({"selector":"#public","text":"manual-field-value"}),
                &ctx,
            )
            .await
            .unwrap();
        broker
            .execute("browser_click", json!({"selector":"button"}), &ctx)
            .await
            .unwrap();
        let first = broker
            .execute("browser_inspect", json!({}), &ctx)
            .await
            .unwrap();
        assert!(
            first.content.contains("Activated") && !first.content.contains("manual-field-value")
        );
        let screenshot = broker
            .execute("browser_screenshot", json!({}), &ctx)
            .await
            .unwrap();
        assert_eq!(screenshot.images[0].mime_type, "image/png");
        let reservation = broker.reserve_browser(id).await.unwrap();
        assert!(
            broker
                .execute("browser_inspect", json!({}), &ctx)
                .await
                .is_err()
        );
        let BrowserTakeover { lease, frame } = broker.browser_take_over(id).await.unwrap();
        assert_eq!(frame.origin, origin);
        assert!(frame.jpeg.starts_with("/9j/"));
        assert_eq!((frame.width, frame.height), (1280, 800));
        assert!(broker.browser_take_over(id).await.is_err());
        assert!(broker.browser_frame("beta", &lease).await.is_err());
        assert!(broker.browser_frame(id, "wrong").await.is_err());
        assert!(
            broker
                .browser_input(
                    id,
                    &lease,
                    "stale",
                    BrowserInput::Text {
                        text: "not-delivered".into()
                    }
                )
                .await
                .is_err()
        );
        for event in [
            BrowserInput::Click { x: 80, y: 125 },
            BrowserInput::Text {
                text: "samplex".into(),
            },
            BrowserInput::Key {
                key: "Backspace".into(),
                modifiers: 0,
            },
            BrowserInput::Click { x: 80, y: 225 },
        ] {
            broker
                .browser_input(id, &lease, &frame.document_id, event)
                .await
                .unwrap();
        }
        let updated = broker.browser_frame(id, &lease).await.unwrap();
        assert_eq!(updated.document_id, frame.document_id);
        assert_ne!(updated.jpeg, frame.jpeg);
        drop(reservation);
        broker.browser_release(id, "wrong").await;
        assert!(broker.browser_in_use().await);
        assert!(
            broker
                .execute("browser_screenshot", json!({}), &ctx)
                .await
                .is_err()
        );
        broker.browser_release(id, &lease).await;
        assert!(!broker.browser_in_use().await);
        assert!(broker.browser_frame(id, &lease).await.is_err());
        broker
            .execute("browser_handoff", json!({"reason":"Check the form"}), &ctx)
            .await
            .unwrap();
        let result = broker
            .execute("browser_inspect", json!({}), &ctx)
            .await
            .unwrap();
        assert!(result.content.contains("Returned") && !result.content.contains("sample"));
        // Ensure a real navigation after the frame was displayed cannot
        // redirect pending typing or paste into the new page.
        let previous = broker.browser_take_over(id).await.unwrap();
        assert!(!previous.frame.field_input_enabled);
        assert_eq!(
            broker
                .browser_input(
                    id,
                    &previous.lease,
                    &previous.frame.document_id,
                    BrowserInput::FocusedField
                )
                .await
                .unwrap(),
            Value::Null
        );
        {
            let mut slot = broker.browser.existing(id).await.unwrap();
            let session = slot.session.as_mut().unwrap();
            let nav = session
                .call("Page.navigate", json!({"url":format!("{origin}/other")}))
                .await
                .unwrap();
            session
                .wait_for_document(nav["loaderId"].as_str())
                .await
                .unwrap();
        }
        let err = broker
            .browser_input(
                id,
                &previous.lease,
                &previous.frame.document_id,
                BrowserInput::Text {
                    text: "discard".into(),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err, failure("document_changed"));
        broker.browser_release(id, &previous.lease).await;
        #[cfg(unix)]
        if access == LocalAccess::UserAccount {
            super::super::field::exercise_form(&broker, id).await;
        }
        if access == LocalAccess::GuardedAccount {
            let mut slot = broker.browser.existing(id).await.unwrap();
            let session = slot.session.as_mut().unwrap();
            let url = url::Url::from_file_path(private.join("private.txt")).unwrap();
            let nav = session
                .call("Page.navigate", json!({"url":url.as_str()}))
                .await;
            if cfg!(target_os = "macos") {
                assert!(nav.is_err());
            } else {
                session
                    .wait_for_document(nav.unwrap()["loaderId"].as_str())
                    .await
                    .unwrap();
            }
            assert!(
                !session
                    .evaluate("document.body?.innerText || ''")
                    .await
                    .unwrap()
                    .to_string()
                    .contains("PRIVATE-FIXTURE")
            );
        }
        broker.invalidate_workspace_sessions().await;
        assert!(broker.browser_take_over(id).await.is_err());
        broker.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    #[ignore = "Requires installed Chrome or SOLAR_BROWSER_EXECUTABLE"]
    async fn chrome_handoff_account() {
        exercise_chrome(LocalAccess::UserAccount).await;
    }

    #[tokio::test]
    #[ignore = "Requires installed Chrome and support for the host's nested sandbox"]
    async fn chrome_handoff_guarded() {
        exercise_chrome(LocalAccess::GuardedAccount).await;
    }
}
