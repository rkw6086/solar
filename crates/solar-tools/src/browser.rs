use crate::shell::ProcessGroup;
use crate::{
    ToolContext, ToolDefinition, ToolImage, ToolOutput, definition, http_url, managed_environment,
    managed_subdirectory, required_str,
};
use base64::Engine;
#[cfg(not(unix))]
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;
#[cfg(not(unix))]
use tokio::net::TcpStream;
#[cfg(not(unix))]
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};

pub fn definitions() -> Vec<ToolDefinition> {
    vec![
        definition(
            "browser_open",
            "Open an HTTP(S) page in a visible Chrome window on this Sprite's computer. The Sprite's separate browser closes after five minutes of inactivity.",
            json!({"url":{"type":"string"}}),
            &["url"],
        ),
        definition(
            "browser_search",
            "Search the web in this Sprite's separate browser profile. Inspect the resulting page for sources.",
            json!({"query":{"type":"string"}}),
            &["query"],
        ),
        definition(
            "browser_inspect",
            "Read the current page title, URL, bounded visible text, and CSS selectors for interactive elements. Form values are excluded.",
            json!({}),
            &[],
        ),
        definition(
            "browser_click",
            "Click a CSS selector on the current page. Inspect the current page first.",
            json!({"selector":{"type":"string"}}),
            &["selector"],
        ),
        definition(
            "browser_type",
            "Replace the value of an editable element selected by CSS and dispatch input/change events.",
            json!({"selector":{"type":"string"},"text":{"type":"string"}}),
            &["selector", "text"],
        ),
        definition(
            "browser_handoff",
            "Pause and ask the user to take over this Sprite's existing Chrome window on the Sprite's computer for a private step such as sign-in. Give a short reason without sensitive data. After handback, inspect the page before continuing.",
            json!({"reason":{"type":"string","minLength":1,"maxLength":300}}),
            &["reason"],
        ),
        definition(
            "browser_screenshot",
            "Capture the current Chrome page as an image.",
            json!({}),
            &[],
        ),
    ]
}

const NO_PAGE: &str = "This Sprite has no open Chrome window. It closes after five idle minutes. Reopen the page with browser_open or browser_search.";
const IN_USE: &str =
    "The user has control of this Sprite's browser. Wait for handback before using it again.";

mod failure;
#[cfg(unix)]
mod pipe;
#[cfg(all(test, any(target_os = "macos", target_os = "linux", windows)))]
mod protected_test;
pub use failure::{browser_failure_kind, failure as browser_failure};
use failure::{failure, navigation_failure};
mod activity;
mod navigation;
use navigation::ChromeTabs;
use tokio::sync::Mutex;
use tokio::time::Instant;
type SessionSlot = Arc<Mutex<Slot>>;

#[derive(Default)]
struct Slot {
    session: Option<BrowserSession>,
    reservation: std::sync::Weak<()>,
}

/// Held for the lifetime of the user's decision, including when a run is
/// cancelled or steered. The browser must remain usable by the human.
pub struct BrowserReservation {
    _hold: Arc<()>,
    _private: Arc<()>,
    closed: crate::CancellationToken,
}

impl BrowserReservation {
    /// Cancels when this window closes, independently of subsequent sessions.
    pub fn expiration(&self) -> crate::CancellationToken {
        self.closed.child_token()
    }

    pub fn is_expired(&self) -> bool {
        self.closed.is_cancelled()
    }
}

pub struct BrowserManager {
    sessions: Mutex<HashMap<String, SessionSlot>>,
    generation: Arc<AtomicU64>,
    handoffs: Arc<()>,
}

impl BrowserManager {
    pub async fn shutdown(&self) {
        self.sessions.lock().await.clear();
    }

    pub async fn invalidate_before(&self, generation: u64) {
        let slots = self
            .sessions
            .lock()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for slot in slots {
            let mut slot = slot.lock().await;
            if slot
                .session
                .as_ref()
                .is_some_and(|session| session.generation < generation)
            {
                *slot = Slot::default();
            }
        }
    }

    #[cfg(test)]
    pub fn new() -> Self {
        Self::with_generation(Arc::new(AtomicU64::new(0)))
    }

    pub fn with_generation(generation: Arc<AtomicU64>) -> Self {
        Self {
            sessions: Mutex::default(),
            generation,
            handoffs: Arc::new(()),
        }
    }

    async fn existing(&self, sprite: &str) -> Result<tokio::sync::OwnedMutexGuard<Slot>, String> {
        let slot = self
            .sessions
            .lock()
            .await
            .get(sprite)
            .cloned()
            .ok_or(NO_PAGE)?;
        let mut slot = slot.lock_owned().await;
        let session = slot.session.as_mut().ok_or(NO_PAGE)?;
        if session.generation != self.generation.load(Ordering::SeqCst)
            || !matches!(session._child.try_wait(), Ok(None))
        {
            return Err(NO_PAGE.into());
        }
        Ok(slot)
    }

    pub async fn reserve(&self, sprite: &str) -> Result<BrowserReservation, String> {
        let mut slot = self.existing(sprite).await?;
        if slot.reservation.upgrade().is_some() {
            return Err(IN_USE.into());
        }
        let session = slot.session.as_mut().ok_or(NO_PAGE)?;
        session.sync_chrome_tabs(false).await?;
        session.document().await?;
        session.call("Page.bringToFront", json!({})).await?;
        session.last_activity = Instant::now();
        let closed = session.closed.clone();
        let hold = Arc::new(());
        slot.reservation = Arc::downgrade(&hold);
        Ok(BrowserReservation {
            _hold: hold,
            _private: self.handoffs.clone(),
            closed,
        })
    }

    async fn prepare(
        &self,
        context: &ToolContext,
        may_open: bool,
    ) -> Result<tokio::sync::OwnedMutexGuard<Slot>, String> {
        if !context.allow_host_execution {
            return Err("Browser automation launches a host browser and requires this Sprite's explicit host-execution grant".into());
        }
        if !context.local_access.uses_user_environment()
            || cfg!(any(target_os = "android", target_os = "ios"))
        {
            return Err("Interactive browsing requires a desktop session with Chrome. Use web_fetch for public pages.".into());
        }
        let slot = self
            .sessions
            .lock()
            .await
            .entry(context.sprite_id.clone())
            .or_default()
            .clone();
        let weak = Arc::downgrade(&slot);
        let mut slot = tokio::select! {
            biased;
            _ = context.cancellation.cancelled() => return Err("Browser tool cancelled".into()),
            slot = slot.lock_owned() => slot,
        };
        if slot.reservation.upgrade().is_some() {
            return Err(IN_USE.into());
        }
        let generation = self.generation.load(Ordering::SeqCst);
        let scope = crate::shell_scope::fingerprint(context)?;
        let directory = profile_directory(context)?;
        if slot.session.as_mut().is_some_and(|session| {
            session.directory != directory
                || session.scope != scope
                || session.generation != generation
                || !matches!(session._child.try_wait(), Ok(None))
        }) {
            *slot = Slot::default();
        }
        if may_open
            && let Some(session) = slot.session.as_mut()
            && !session.has_live_window().await
        {
            *slot = Slot::default();
        }
        if slot.session.is_none() {
            if !may_open {
                return Err(NO_PAGE.into());
            }
            let session = tokio::select! {
                _ = context.cancellation.cancelled() => return Err("Browser tool cancelled".into()),
                session = BrowserSession::launch(&directory, context, scope, generation) => session?,
            };
            session.watch_idle(weak);
            slot.session = Some(session);
        }
        if generation != self.generation.load(Ordering::SeqCst) {
            *slot = Slot::default();
            return Err(
                "Workspace access changed while the browser was starting; retry the tool".into(),
            );
        }
        Ok(slot)
    }

    pub async fn execute(
        &self,
        name: &str,
        args: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, String> {
        let mut slot = self
            .prepare(context, matches!(name, "browser_open" | "browser_search"))
            .await?;
        if slot
            .session
            .as_ref()
            .is_some_and(|session| session.pending.is_some())
        {
            return Err(failure("mixed_pending"));
        }
        let session = slot.session.as_mut().ok_or(NO_PAGE)?;
        session.last_activity = Instant::now();
        let result = tokio::select! {
            biased;
            _ = context.cancellation.cancelled() => Err("Browser tool cancelled".into()),
            result = session.execute_tool(name, args) => result,
        };
        session.last_activity = Instant::now();
        if context.cancellation.is_cancelled() || !session.chrome_tabs.has_pages() {
            *slot = Slot::default();
        }
        result
    }
}

impl BrowserSession {
    async fn execute_tool(&mut self, name: &str, args: &Value) -> Result<ToolOutput, String> {
        self.sync_chrome_tabs(false).await?;
        if self.chrome_tabs.take_changed() && matches!(name, "browser_type" | "browser_click") {
            return Err(failure("document_changed"));
        }
        if matches!(name, "browser_open" | "browser_search") {
            let url = if name == "browser_search" {
                let mut url = http_url("https://duckduckgo.com/")?;
                url.query_pairs_mut()
                    .append_pair("q", required_str(args, "query")?);
                url
            } else {
                http_url(required_str(args, "url")?).map_err(|_| failure("invalid_url"))?
            };
            self.navigate(&url).await?;
            return self.inspect().await;
        }
        if name == "browser_inspect" {
            return self.inspect().await;
        }
        let (id, _) = self.document().await?;
        if self.declined.contains(&id) {
            return Err(failure("mixed_declined"));
        }
        match name {
            "browser_handoff" => Ok(ToolOutput::text(
                "The user handed the browser back. Use browser_inspect to verify the current state before continuing.",
            )),
            "browser_click" | "browser_type" => {
                let selector = json!(required_str(args, "selector")?);
                let text = if name == "browser_type" {
                    json!(
                        args.get("text")
                            .and_then(Value::as_str)
                            .ok_or("text must be a string")?
                    )
                } else {
                    Value::Null
                };
                let expression = format!(
                    "{}({selector},{text})",
                    include_str!("browser/interaction.js").trim()
                );
                let value = self.evaluate_for_document(&id, &expression).await?;
                if let Some(code) = value["failure"].as_str() {
                    return Err(failure(code));
                }
                Ok(ToolOutput::json(value))
            }
            "browser_screenshot" => {
                let response = self
                    .call(
                        "Page.captureScreenshot",
                        json!({"format":"png","captureBeyondViewport":false}),
                    )
                    .await?;
                if id != self.document().await?.0 {
                    return Err(failure("document_changed"));
                }
                let data = response
                    .get("data")
                    .and_then(Value::as_str)
                    .ok_or("Browser returned no image")?;
                if data.len() > 24_000_000 {
                    return Err("Browser image exceeds the capture limit".into());
                }
                let image = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|e| e.to_string())?;
                Ok(ToolOutput {
                    browser_review: None,
                    content: "Current Solar browser viewport".into(),
                    images: vec![ToolImage {
                        data: image,
                        mime_type: "image/png".into(),
                    }],
                })
            }
            _ => Err("Unknown browser operation".into()),
        }
    }
}

fn protected(context: &ToolContext) -> bool {
    context.local_access != crate::LocalAccess::UserAccount || !context.denied_roots.is_empty()
}

fn profile_directory(context: &ToolContext) -> Result<PathBuf, String> {
    managed_subdirectory(&context.data_directory, "browser")
}

// Solar owns this profile. On macOS Chromium otherwise asks the OS Keychain
// for its Safe Storage key. Its documented automation mode avoids that lookup;
// profile files are private, but this is not secret-backed encryption.
fn browser_flags(without_keychain: bool) -> Vec<&'static str> {
    let mut flags = vec![
        // Create the one controlled tab ourselves after connecting. Never
        // attach the Sprite to a restored page, extension or startup tab.
        "--no-startup-window",
        "--disable-extensions",
        "--window-size=1280,800",
        #[cfg(target_os = "linux")]
        // A hidden prompt from a locked Secret Service can otherwise block
        // the first HTTP request. Use an off-the-record context below.
        "--password-store=basic",
        #[cfg(unix)]
        "--remote-debugging-pipe",
        #[cfg(not(unix))]
        "--remote-debugging-port=0",
        #[cfg(not(unix))]
        "--remote-debugging-address=127.0.0.1",
        "--no-first-run",
        "--no-default-browser-check",
        "--profile-directory=Default",
    ];
    if without_keychain {
        flags.push("--use-mock-keychain");
    }
    flags
}

#[cfg(not(unix))]
fn debugging_endpoint(contents: &str) -> Option<String> {
    let mut lines = contents.lines();
    let port = lines.next()?.parse::<u16>().ok()?;
    let id = lines.next()?.strip_prefix("/devtools/browser/")?;
    if port == 0 || uuid::Uuid::try_parse(id).is_err() || lines.next().is_some() {
        return None;
    }
    Some(format!("ws://127.0.0.1:{port}/devtools/browser/{id}"))
}

fn prepare_browser_preferences(
    directory: &Path,
    workspace: &Path,
    without_keychain: bool,
) -> Result<(), String> {
    use cap_std::fs::{Dir, OpenOptions};
    use std::io::{Read, Write};
    let profile = managed_subdirectory(directory, "Default")?;
    let profile = Dir::open_ambient_dir(profile, cap_std::ambient_authority())
        .map_err(|_| "Cannot open Solar's private browser profile")?;
    let mut settings = match profile.symlink_metadata("Preferences") {
        Ok(metadata) => {
            if !metadata.is_file()
                || metadata.file_type().is_symlink()
                || metadata.len() > 4_194_304
            {
                return Err(
                    "Solar browser preferences must be a regular file smaller than 4 MiB".into(),
                );
            }
            let mut options = OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let file = profile
                .open_with("Preferences", &options)
                .map_err(|_| "Cannot read Solar browser preferences")?;
            if !file
                .metadata()
                .map_err(|_| "Cannot inspect Solar browser preferences")?
                .is_file()
            {
                return Err("Solar browser preferences must be a regular file".into());
            }
            let mut bytes = Vec::new();
            file.take(4_194_305)
                .read_to_end(&mut bytes)
                .map_err(|_| "Cannot read Solar browser preferences")?;
            if bytes.len() > 4_194_304 {
                return Err("Solar browser preferences are too large".into());
            }
            serde_json::from_slice::<Value>(&bytes).map_err(|_| "Solar browser preferences are invalid; repair this Sprite's browser profile before reopening it")?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(_) => return Err("Cannot inspect Solar browser preferences".into()),
    };
    let settings = settings
        .as_object_mut()
        .ok_or("Solar browser preferences must be an object")?;
    // Normal HOME locates account tools/settings; generated browser output
    // still belongs in the Sprite's working folder, not the user's Downloads.
    let workspace = workspace
        .to_str()
        .ok_or("Solar browser downloads require a UTF-8 workspace path")?;
    for key in ["download", "savefile"] {
        let preferences = settings.entry(key).or_insert_with(|| json!({}));
        if !preferences.is_object() {
            *preferences = json!({});
        }
        preferences["default_directory"] = json!(workspace);
    }
    if without_keychain {
        // Do not offer password/passkey storage in a profile with no secret-backed key.
        for key in [
            "credentials_enable_service",
            "credentials_enable_passkeys",
            "credentials_enable_automatic_passkey_upgrades",
            "credentials_enable_autosignin",
        ] {
            settings.insert(key.into(), Value::Bool(false));
        }
    }
    let bytes =
        serde_json::to_vec(settings).map_err(|_| "Cannot prepare Solar browser preferences")?;
    let temporary = format!(".solar-browser-{}.tmp", uuid::Uuid::new_v4());
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = profile
            .open_with(&temporary, &options)
            .map_err(|_| "Cannot save private browser preferences")?;
        file.write_all(&bytes)
            .map_err(|_| "Cannot save private browser preferences")?;
        file.sync_all()
            .map_err(|_| "Cannot save private browser preferences")?;
        profile
            .rename(&temporary, &profile, "Preferences")
            .map_err(|_| "Cannot finish private browser preferences")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = profile.remove_file(&temporary);
    }
    result
}

// A script-closed window may detach without answering the outstanding CDP
// command. Only invalidate requests to that session, never other tabs or
// browser-level discovery. Command IDs keep late responses out of later calls.
fn detached_session(message: &Value, session: &str) -> bool {
    !session.is_empty()
        && match message["method"].as_str() {
            Some("Target.detachedFromTarget") => message["params"]["sessionId"] == session,
            Some("Inspector.detached") => message["sessionId"] == session,
            _ => false,
        }
}

struct BrowserSession {
    protected: bool,
    last_activity: Instant,
    closed: crate::CancellationToken,
    directory: PathBuf,
    scope: String,
    generation: u64,
    #[cfg(unix)]
    socket: pipe::BrowserPipe,
    #[cfg(not(unix))]
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    session_id: String,
    next_id: u64,
    loaded_documents: Vec<String>,
    chrome_tabs: ChromeTabs,
    pending: Option<MixedContentReview>,
    approved: Option<String>,
    declined: std::collections::HashSet<String>,
    _child: tokio::process::Child,
    _process_group: ProcessGroup,
}

impl Drop for BrowserSession {
    fn drop(&mut self) {
        self.closed.cancel();
    }
}

fn configure_browser_environment(
    command: &mut tokio::process::Command,
    context: &ToolContext,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if protected(context) {
        // Avoid inheriting shell init, injection flags or credentials. Chrome
        // obtains network and proxy settings from macOS directly.
        command.env_clear();
        for key in [
            "HOME", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE", "TZ", "USER", "LOGNAME",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        return Ok(());
    }
    if context.local_access.uses_user_environment() {
        #[cfg(unix)]
        crate::shell_session::ShellSession::resolve_for_context(None, context)?
            .apply_environment(command);
        // Other platforms inherit their account's environment by default.
    } else {
        command
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .envs(managed_environment(&context.data_directory)?)
            .env("HOME", &context.workspace)
            .env("USERPROFILE", &context.workspace);
    }
    #[cfg(target_os = "linux")]
    for name in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
        "XDG_RUNTIME_DIR",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    Ok(())
}

fn launch_failure(status: std::process::ExitStatus, context: &ToolContext) -> String {
    let hint = if status.success() {
        "Close any other browser using this Sprite’s profile and try again."
    } else if cfg!(target_os = "linux") {
        if context.local_access == crate::LocalAccess::UserAccount {
            "Use a system-installed Chrome or Chromium with OS sandbox support. Ubuntu may block downloaded browser builds."
        } else {
            "Check that your system allows Chrome’s sandbox inside Bubblewrap. Some Ubuntu AppArmor policies block nested user namespaces. Solar kept the workspace restrictions in place."
        }
    } else {
        "Check that Chrome is up to date and local automation is allowed by your browser policy."
    };
    format!("The Solar browser exited during startup ({status}). {hint}")
}

impl BrowserSession {
    async fn launch(
        directory: &Path,
        context: &ToolContext,
        scope: String,
        generation: u64,
    ) -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        if !["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()))
        {
            return Err(failure("window_start_failed"));
        }
        let executable = browser_executable(context)?;
        Self::launch_executable(directory, context, scope, generation, &executable).await
    }

    async fn launch_executable(
        directory: &Path,
        context: &ToolContext,
        scope: String,
        generation: u64,
        executable: &Path,
    ) -> Result<Self, String> {
        prepare_browser_preferences(directory, &context.workspace, true)?;
        #[cfg(not(unix))]
        let active_port = directory.join("DevToolsActivePort");
        #[cfg(not(unix))]
        match tokio::fs::remove_file(&active_port).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err("Cannot clear the previous Solar browser endpoint".into()),
        }
        let mut profile = OsString::from("--user-data-dir=");
        profile.push(directory);
        let mut arguments = vec![profile];
        arguments.extend(
            browser_flags(cfg!(target_os = "macos"))
                .into_iter()
                .map(OsString::from),
        );
        let mut command = crate::shell_scope::browser_command(
            executable,
            &arguments,
            context,
            &[directory.to_owned()],
        )?;
        configure_browser_environment(&mut command, context)?;
        command
            .current_dir(&context.workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for key in ["LANG", "LC_ALL", "LC_CTYPE", "TZ"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        #[cfg(test)]
        command.stderr(Stdio::inherit());
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW for console launchers
        #[cfg(unix)]
        let (child, socket) = pipe::BrowserPipe::spawn(command)
            .map_err(|e| format!("Could not start browser: {e}"))?;
        #[cfg(not(unix))]
        let mut child = command
            .spawn()
            .map_err(|e| format!("Could not start browser: {e}"))?;
        let process_group = ProcessGroup(child.id());
        #[cfg(not(unix))]
        let socket = {
            let mut endpoint = None;
            for _ in 0..100 {
                if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                    return Err(launch_failure(status, context));
                }
                if let Ok(meta) = tokio::fs::symlink_metadata(&active_port).await
                    && meta.is_file()
                    && meta.len() <= 256
                    && let Ok(contents) = tokio::fs::read_to_string(&active_port).await
                    && let Some(url) = debugging_endpoint(&contents)
                {
                    endpoint = Some(url);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let endpoint = endpoint.ok_or(
                "The Solar browser did not open its local automation endpoint. Check that Chrome is up to date and your browser policy allows remote debugging.",
            )?;
            let (socket, _) = tokio::time::timeout(
                Duration::from_secs(5),
                tokio_tungstenite::connect_async(endpoint),
            )
            .await
            .map_err(|_| "The Solar browser took too long to connect")?
            .map_err(
                |_| "Could not connect to the Solar browser. Check your Chrome installation.",
            )?;
            socket
        };
        let mut browser = Self {
            protected: protected(context),
            last_activity: Instant::now(),
            closed: crate::CancellationToken::new(),
            directory: directory.to_owned(),
            scope,
            generation,
            socket,
            session_id: String::new(),
            next_id: 0,
            loaded_documents: Vec::new(),
            chrome_tabs: ChromeTabs::default(),
            pending: None,
            approved: None,
            declined: Default::default(),
            _child: child,
            _process_group: process_group,
        };
        // On Unix the private pipes exist before Chrome has initialized.
        // Wait for a successful CDP round trip before creating a tab.
        if !matches!(
            tokio::time::timeout(
                Duration::from_secs(10),
                browser.call("Browser.getVersion", json!({})),
            )
            .await,
            Ok(Ok(_))
        ) {
            if let Ok(Ok(status)) =
                tokio::time::timeout(Duration::from_millis(150), browser._child.wait()).await
            {
                return Err(launch_failure(status, context));
            }
            return Err("The Solar browser did not open its local automation endpoint. Check that Chrome is up to date and your browser policy allows remote debugging.".into());
        }
        // As before, avoid persisting cookies on Linux (no keyring) and
        // keep protected authentication sessions off the disk.
        let mut target_args = json!({"url":"about:blank","newWindow":true});
        if cfg!(target_os = "linux") || browser.protected {
            let private = browser
                .call(
                    "Target.createBrowserContext",
                    json!({"disposeOnDetach":true}),
                )
                .await?;
            let id = private["browserContextId"]
                .as_str()
                .ok_or("Cannot create a private browser context")?;
            let downloads = if browser.protected {
                json!({"browserContextId":id, "behavior":"deny"})
            } else {
                json!({"browserContextId":id, "behavior":"allow","downloadPath":context.workspace})
            };
            browser
                .call("Browser.setDownloadBehavior", downloads)
                .await?;
            target_args["browserContextId"] = json!(id);
        }
        browser.new_chrome_tab(target_args).await?;
        Ok(browser)
    }

    async fn send(&mut self, message: &Value) -> Result<(), String> {
        #[cfg(unix)]
        return self.socket.send(message).await;
        #[cfg(not(unix))]
        self.socket
            .send(Message::Text(message.to_string().into()))
            .await
            .map_err(|e| e.to_string())
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.send_command(method, params, false).await
    }

    async fn send_command(
        &mut self,
        method: &str,
        params: Value,
        browser_level: bool,
    ) -> Result<Value, String> {
        let session = if browser_level {
            String::new()
        } else {
            self.session_id.clone()
        };
        self.send_to(&session, method, params).await
    }

    async fn send_to(
        &mut self,
        session: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let mut message = json!({"id":id,"method":method,"params":params});
        if !session.is_empty() {
            message["sessionId"] = json!(session);
        }
        tokio::time::timeout(Duration::from_secs(30), async {
            self.send(&message).await?;
            loop {
                #[cfg(unix)]
                let value = self.socket.receive().await?;
                #[cfg(not(unix))]
                let value: Value = {
                    let message = self
                        .socket
                        .next()
                        .await
                        .ok_or("Browser connection closed")?
                        .map_err(|e| e.to_string())?;
                    let Message::Text(text) = message else {
                        continue;
                    };
                    serde_json::from_str(&text).map_err(|e| e.to_string())?
                };
                self.observe_activity(&value);
                self.chrome_tabs
                    .observe_navigation(&value, &self.session_id);
                if detached_session(&value, session) {
                    return Err(failure("document_changed"));
                }
                if value.get("method").and_then(Value::as_str) == Some("Page.lifecycleEvent")
                    && matches!(
                        value["params"]["name"].as_str(),
                        Some("DOMContentLoaded" | "load")
                    )
                    && let Some(loader) = value["params"]["loaderId"].as_str()
                {
                    self.loaded_documents.push(loader.into());
                    if self.loaded_documents.len() > 16 {
                        self.loaded_documents.remove(0);
                    }
                }
                if value.get("id").and_then(Value::as_u64) != Some(id) {
                    continue;
                }
                if let Some(error) = value.get("error") {
                    #[cfg(test)]
                    eprintln!("Browser rejected fixed operation {method}");
                    // Never interpolate a native or CDP error. Even descriptions and
                    // error data can contain credentials or user-entered text.
                    return Err(failure(error.as_str().unwrap_or(match method {
                        "Page.captureScreenshot" => "snapshot_failed",
                        "Page.navigate" => "navigation_failed",
                        "Runtime.evaluate" => "script_failed",
                        _ => "browser_failed",
                    })));
                }
                return Ok(value["result"].clone());
            }
        })
        .await
        .map_err(|_| failure::command_timeout(method))?
    }

    pub(super) async fn evaluate_for_document(
        &mut self,
        document_id: &str,
        expression: &str,
    ) -> Result<Value, String> {
        let mut params = json!({"returnByValue":true,"awaitPromise":true});
        {
            let tree = self.call("Page.getFrameTree", json!({})).await?;
            let frame = &tree["frameTree"]["frame"];
            if frame["loaderId"] != document_id {
                return Err(failure("document_changed"));
            }
            let world = self
                .call(
                    "Page.createIsolatedWorld",
                    json!({
                        "frameId":frame["id"],"worldName":"SolarTools"
                    }),
                )
                .await?;
            let context = world["executionContextId"]
                .as_i64()
                .ok_or_else(|| failure("script_failed"))?;
            // A process swap can recycle a numeric execution context ID.
            // Stamp it first, revalidate the loader, then guard the script
            // inside that same JS global before accessing the document.
            let token = json!(document_id);
            self.call(
                "Runtime.evaluate",
                json!({"contextId": context, "expression": format!("globalThis.solarDocument={token}")}),
            )
            .await?;
            if self.document().await?.0 != document_id {
                return Err(failure("document_changed"));
            }
            params["contextId"] = json!(context);
            params["expression"] = Value::String(format!(
                "globalThis.solarDocument==={token} ? (\n{expression}\n) : ({{solarDocumentChanged:true}})"
            ));
        }
        let mut response = self.call("Runtime.evaluate", params).await?;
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

    // Read the top-level URL from Chrome itself. A site can neither supply its
    // own origin label nor inject credentials or query strings into that label.
    pub(super) async fn document(&mut self) -> Result<(String, String), String> {
        let tree = self.call("Page.getFrameTree", json!({})).await?;
        let frame = &tree["frameTree"]["frame"];
        if let Some(id) = frame["id"].as_str() {
            self.chrome_tabs.note_main_frame(&self.session_id, id);
        }
        let raw = frame["url"]
            .as_str()
            .filter(|raw| !raw.is_empty())
            .ok_or_else(|| failure("no_document"))?;
        let origin = if raw == "about:blank" {
            "null".to_owned()
        } else {
            crate::http_url(raw)
                .map_err(|_| failure("blocked_url"))?
                .origin()
                .ascii_serialization()
        };
        let id = frame["loaderId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| failure("no_document"))?;
        Ok((id.to_owned(), origin))
    }

    async fn evaluate(&mut self, expression: &str) -> Result<Value, String> {
        let response = self
            .call(
                "Runtime.evaluate",
                json!({"expression":expression,"returnByValue":true,"awaitPromise":true}),
            )
            .await?;
        if response.get("exceptionDetails").is_some() {
            return Err(failure("script_failed"));
        }
        Ok(response["result"]["value"].clone())
    }

    async fn navigate(&mut self, url: &url::Url) -> Result<(), String> {
        let previous = self.document().await.ok().map(|(loader, _)| loader);
        let response = match self
            .call("Page.navigate", json!({"url":url.as_str()}))
            .await
        {
            Ok(value) if value["errorText"] == "net::ERR_ABORTED" => None,
            Err(error) if browser_failure_kind(&error) == Some("navigation_cancelled") => None,
            other => Some(other?),
        };
        if self.protected && response.as_ref().is_some_and(|r| r["isDownload"] == true) {
            return Err(failure("blocked_download"));
        }
        if let Some(error) = response.as_ref().and_then(|r| r["errorText"].as_str()) {
            return Err(navigation_failure(error));
        }
        // A redirect may cancel the requested navigation or supersede its
        // loader before DOMContentLoaded. Only probe the new document. Never
        // resend the request or accept a cancellation on the original page.
        if response.is_none() {
            if let Some(previous) = previous {
                for _ in 0..15 {
                    if let Ok((id, origin)) = self.document().await
                        && id != previous
                        && origin != "null"
                    {
                        return self.wait_for_document(None).await;
                    }
                    tokio::time::sleep(Duration::from_millis(80)).await;
                }
            }
            return Err(failure("navigation_cancelled"));
        }
        let loader = response.as_ref().and_then(|r| r["loaderId"].as_str());
        self.wait_for_navigation(loader, previous.as_deref()).await
    }

    async fn wait_for_document(&mut self, loader: Option<&str>) -> Result<(), String> {
        self.wait_for_navigation(loader, None).await
    }

    async fn wait_for_navigation(
        &mut self,
        loader: Option<&str>,
        previous: Option<&str>,
    ) -> Result<(), String> {
        // A lost JS world must not cost a full command timeout for every
        // readiness probe. This budget ends once the document is available,
        // well before someone might need time to type or approve a sign-in.
        tokio::time::timeout(
            Duration::from_secs(8),
            self.probe_document(loader, previous),
        )
        .await
        .map_err(|_| failure("renderer_timeout"))?
    }

    async fn probe_document(
        &mut self,
        loader: Option<&str>,
        previous: Option<&str>,
    ) -> Result<(), String> {
        let mut last = None;
        for _ in 0..40 {
            match self.evaluate("document.readyState").await {
                Ok(state) => {
                    let committed = loader
                        .is_none_or(|id| self.loaded_documents.iter().any(|loaded| loaded == id));
                    if matches!(state.as_str(), Some("interactive" | "complete"))
                        && (committed
                            || (previous.is_some()
                                && self.document().await.is_ok_and(|(id, origin)| {
                                    origin != "null"
                                        && Some(id.as_str()) != previous
                                        && self.loaded_documents.contains(&id)
                                })))
                    {
                        return Ok(());
                    }
                    last = None;
                }
                Err(error)
                    if matches!(
                        browser_failure_kind(&error),
                        Some("script_failed" | "document_changed" | "no_document")
                    ) =>
                {
                    last = Some(error)
                }
                Err(error) => return Err(error),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if let Some(error) = last {
            return Err(error);
        }
        // A streaming document can stay "loading" indefinitely. Allow it if
        // it actually committed. Never report the previous page as success.
        if let (Some(loader), Some(previous)) = (loader, previous) {
            let (current, _) = self.document().await?;
            if current == previous && current != loader {
                return Err(failure("navigation_timeout"));
            }
        }
        Ok(())
    }

    async fn inspect(&mut self) -> Result<ToolOutput, String> {
        let (id, origin) = self.document().await?;
        if self.declined.contains(&id) {
            return Err(failure("mixed_declined"));
        }
        let value = self
            .evaluate_for_document(&id, include_str!("browser/inspect.js"))
            .await?;
        if id != self.document().await?.0 {
            return Err(failure("document_changed"));
        }
        if self.approved.as_ref() != Some(&id)
            && let Some(review) = MixedContentReview::detect(id, origin, &value)
        {
            self.pending = Some(review.clone());
            return Ok(ToolOutput {
                browser_review: Some(review),
                ..Default::default()
            });
        }
        Ok(ToolOutput::json(value))
    }
}

/// A trusted host decision about one document. No page data, query, selector
/// or session cookie is ever included in the approval request.
#[derive(Clone, Debug, PartialEq)]
pub struct MixedContentReview {
    id: String,
    pub origin: String,
    pub failed: bool,
}

impl MixedContentReview {
    fn detect(id: String, origin: String, inspection: &Value) -> Option<Self> {
        if !origin.starts_with("https://") {
            return None;
        }
        let failed = match inspection["mixedContent"].as_str()? {
            "failed" => true,
            "referenced" => false,
            _ => return None,
        };
        Some(Self { id, origin, failed })
    }
}

impl crate::ToolBroker {
    pub async fn reserve_browser(&self, sprite_id: &str) -> Result<BrowserReservation, String> {
        self.browser.reserve(sprite_id).await
    }

    pub async fn browser_in_use(&self) -> bool {
        Arc::strong_count(&self.browser.handoffs) > 1
    }

    /// Bind a pending decision to this window without keeping Chrome or a lock alive.
    pub async fn browser_review_expiration(
        &self,
        sprite: &str,
        review: &MixedContentReview,
    ) -> Result<crate::CancellationToken, String> {
        let slot = self.browser.existing(sprite).await?;
        let session = slot.session.as_ref().ok_or(NO_PAGE)?;
        if session.pending.as_ref() != Some(review) {
            return Err(failure("document_changed"));
        }
        Ok(session.closed.child_token())
    }

    pub async fn resolve_browser_review(
        &self,
        sprite: &str,
        review: MixedContentReview,
        allow: bool,
    ) -> Result<ToolOutput, String> {
        let mut slot = self.browser.existing(sprite).await?;
        let session = slot.session.as_mut().ok_or(NO_PAGE)?;
        if session.pending.as_ref() != Some(&review) {
            return Err(failure("document_changed"));
        }
        session.pending = None;
        if !allow {
            session.declined.insert(review.id);
            return Err(failure("mixed_declined"));
        }
        let (id, origin) = session.document().await?;
        if id != review.id || origin != review.origin {
            return Err(failure("document_changed"));
        }
        session.approved = Some(review.id.clone());
        let output = session.inspect().await?;
        if output.browser_review.is_some() || session.document().await?.0 != review.id {
            session.pending = None;
            session.approved = None;
            return Err(failure("document_changed"));
        }
        if self.browser.generation.load(Ordering::SeqCst) != session.generation {
            return Err(failure("document_changed"));
        }
        Ok(output)
    }
}

fn browser_executable(_context: &ToolContext) -> Result<PathBuf, String> {
    // Protected macOS windows never execute arbitrary programs via the host's
    // override or a path inside the Sprite's writable workspace.
    #[cfg(target_os = "macos")]
    if protected(_context) {
        return find_browser(
            None,
            crate::shell_scope::PROTECTED_CHROME
                .iter()
                .map(PathBuf::from),
        );
    }
    #[cfg(windows)]
    let roots = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from);
    #[cfg(windows)]
    let browsers = [
        r"Google\Chrome\Application\chrome.exe",
        r"Chromium\Application\chrome.exe",
        r"BraveSoftware\Brave-Browser\Application\brave.exe",
        r"Microsoft\Edge\Application\msedge.exe",
    ];

    #[cfg(target_os = "macos")]
    let roots = std::iter::once(PathBuf::from("/Applications"))
        .chain(std::env::home_dir().map(|home| home.join("Applications")));
    #[cfg(target_os = "macos")]
    let browsers = [
        "Google Chrome.app/Contents/MacOS/Google Chrome",
        "Chromium.app/Contents/MacOS/Chromium",
        "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        "Brave Browser.app/Contents/MacOS/Brave Browser",
        "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ];

    #[cfg(not(any(windows, target_os = "macos")))]
    let roots = ["/usr/bin", "/usr/local/bin", "/snap/bin"]
        .into_iter()
        .map(PathBuf::from);
    #[cfg(not(any(windows, target_os = "macos")))]
    let browsers = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "brave-browser",
        "microsoft-edge",
    ];

    find_browser(
        std::env::var_os("SOLAR_BROWSER_EXECUTABLE").map(PathBuf::from),
        roots.flat_map(|root| browsers.into_iter().map(move |name| root.join(name))),
    )
}

fn find_browser(
    configured: Option<PathBuf>,
    mut candidates: impl Iterator<Item = PathBuf>,
) -> Result<PathBuf, String> {
    // The process starts in a writable Sprite workspace. Never resolve a
    // browser relative to it, even when an override was explicitly set.
    let usable = |path: &PathBuf| {
        if !path.is_absolute() || !path.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            path.metadata()
                .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
        }
        #[cfg(not(unix))]
        true
    };
    if let Some(path) = configured {
        return usable(&path).then_some(path).ok_or_else(|| {
            "Set SOLAR_BROWSER_EXECUTABLE to the absolute path of an installed Chrome or Chromium executable.".into()
        });
    }
    candidates.find(usable).ok_or_else(|| {
        "Install Chrome or Chromium, or set SOLAR_BROWSER_EXECUTABLE to the browser's absolute executable path.".into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_popup_detach_only_interrupts_the_matching_session() {
        for event in [
            json!({"method":"Target.detachedFromTarget","params":{"sessionId":"child"}}),
            json!({"method":"Inspector.detached","sessionId":"child"}),
        ] {
            assert!(detached_session(&event, "child"));
            assert!(!detached_session(&event, "opener"));
            assert!(!detached_session(&event, ""));
        }
        assert!(!detached_session(
            &json!({"id":42,"sessionId":"child"}),
            "child"
        ));
    }

    #[test]
    fn review_only_uses_browser_evidence_and_the_verified_secure_origin() {
        let signal =
            json!({"mixedContent":"referenced","url":"https://other.test/secret","text":"secret"});
        assert!(
            MixedContentReview::detect("id".into(), "http://example.test".into(), &signal)
                .is_none()
        );
        assert!(
            MixedContentReview::detect("id".into(), "https://example.test".into(), &json!({}))
                .is_none()
        );
        let review =
            MixedContentReview::detect("id".into(), "https://example.test".into(), &signal)
                .unwrap();
        assert_eq!(review.origin, "https://example.test");
        assert!(!review.failed);
        assert!(
            MixedContentReview::detect(
                "id".into(),
                "https://example.test".into(),
                &json!({"mixedContent":"failed"})
            )
            .unwrap()
            .failed
        );
    }

    #[test]
    fn headed_browser_does_not_start_extra_windows_or_disable_the_sandbox() {
        for flags in [browser_flags(false), browser_flags(true)] {
            for required in [
                "--no-startup-window",
                "--no-first-run",
                "--no-default-browser-check",
            ] {
                assert!(flags.contains(&required));
            }
            assert!(!flags.iter().any(|flag| flag.starts_with("--headless")));
            assert!(!flags.contains(&"--no-sandbox"));
            #[cfg(unix)]
            {
                assert!(flags.contains(&"--remote-debugging-pipe"));
                assert!(
                    !flags
                        .iter()
                        .any(|flag| flag.starts_with("--remote-debugging-port"))
                );
            }
            #[cfg(not(unix))]
            {
                assert!(flags.contains(&"--remote-debugging-address=127.0.0.1"));
                assert!(flags.contains(&"--remote-debugging-port=0"));
            }
        }
    }

    #[test]
    fn discovery_prefers_explicit_browsers_and_rejects_relative_paths() {
        let valid = std::env::current_exe().unwrap();
        let relative = PathBuf::from("chrome");
        let candidates = [relative.clone(), valid.clone()].into_iter();
        assert_eq!(find_browser(None, candidates.clone()).unwrap(), valid);
        assert!(find_browser(Some(relative), candidates).is_err());
        assert_eq!(
            find_browser(Some(valid.clone()), std::iter::empty()).unwrap(),
            valid
        );
    }

    #[cfg(not(unix))]
    #[test]
    fn debugging_endpoint_only_accepts_local_chrome_port_records() {
        let path = "/devtools/browser/2f63c53a-82fc-42d1-9fa4-112233445566";
        assert_eq!(
            debugging_endpoint(&format!("9988\r\n{path}\r\n")),
            Some(format!("ws://127.0.0.1:9988{path}"))
        );
        for invalid in [
            format!("0\n{path}"),
            format!("65536\n{path}"),
            format!("9988\n@example.invalid{path}"),
            format!("9988\n{path}?other"),
            "9988\n/devtools/browser/".into(),
        ] {
            assert!(debugging_endpoint(&invalid).is_none());
        }
    }

    fn context(root: &Path, id: &str) -> ToolContext {
        ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: id.into(),
            data_directory: root.into(),
            workspace: root.join("workspace"),
            allowed_roots: Vec::new(),
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: false,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        }
    }

    #[tokio::test]
    async fn real_chromium_keeps_its_sandbox_and_cannot_read_unshared_files() {
        let Some(executable) = std::env::var_os("SOLAR_TEST_BROWSER_EXECUTABLE") else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let mut orbit = context(&root.path().join("sprite"), "first");
        orbit.local_access = crate::LocalAccess::GuardedAccount;
        orbit.allow_host_execution = true;
        std::fs::create_dir_all(&orbit.workspace).unwrap();
        let profile = profile_directory(&orbit).unwrap();
        let private = root.path().join("unshared.txt");
        std::fs::write(&private, "UNSHARED-CONTENT-MUST-NOT-APPEAR").unwrap();
        orbit.denied_roots.push(private.clone());
        let scope = crate::shell_scope::fingerprint(&orbit).unwrap();
        assert!(!browser_flags(cfg!(target_os = "macos")).contains(&"--no-sandbox"));
        let mut browser =
            BrowserSession::launch_executable(&profile, &orbit, scope, 0, Path::new(&executable))
                .await
                .unwrap();
        browser
            .call(
                "Page.navigate",
                json!({"url":"data:text/html,<title>Solar scope test</title><p>Ready</p>"}),
            )
            .await
            .unwrap();
        browser.wait_for_document(None).await.unwrap();
        assert_eq!(
            browser.evaluate("document.title").await.unwrap(),
            "Solar scope test"
        );
        let url = url::Url::from_file_path(&private).unwrap();
        browser
            .call("Page.navigate", json!({"url":url.as_str()}))
            .await
            .unwrap();
        browser.wait_for_document(None).await.unwrap();
        #[cfg(target_os = "linux")]
        assert!(
            !browser
                .evaluate("document.body?.innerText || ''")
                .await
                .unwrap()
                .to_string()
                .contains("UNSHARED-CONTENT-MUST-NOT-APPEAR")
        );
        for tool in [
            "browser_inspect",
            "browser_screenshot",
            "browser_click",
            "browser_type",
        ] {
            assert!(
                browser
                    .execute_tool(tool, &json!({"selector":"body","text":"ignored"}))
                    .await
                    .is_err()
            );
        }
    }

    #[test]
    fn browser_profiles_live_beneath_each_orbit_directory() {
        let root = tempfile::tempdir().unwrap();
        let first = context(&root.path().join("sol"), "first");
        let second = context(&root.path().join("lyra"), "second");
        let first_profile = profile_directory(&first).unwrap();
        let second_profile = profile_directory(&second).unwrap();
        assert_eq!(first_profile, first.data_directory.join("browser"));
        assert_eq!(second_profile, second.data_directory.join("browser"));
        assert_ne!(first_profile, second_profile);
    }

    #[cfg(unix)]
    #[test]
    fn account_browser_retains_account_home_and_separate_profile() {
        let root = tempfile::tempdir().unwrap();
        let mut orbit = context(root.path(), "first");
        orbit.local_access = crate::LocalAccess::UserAccount;
        let mut command = tokio::process::Command::new("browser-fixture");
        configure_browser_environment(&mut command, &orbit).unwrap();
        let environment: std::collections::BTreeMap<_, _> = command.as_std().get_envs().collect();
        #[cfg(target_os = "linux")]
        for name in ["DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY"] {
            if let Some(value) = std::env::var_os(name) {
                assert_eq!(
                    environment[std::ffi::OsStr::new(name)],
                    Some(value.as_os_str())
                );
            }
        }
        let home = environment[std::ffi::OsStr::new("HOME")].unwrap();
        assert!(Path::new(home).is_absolute());
        assert_ne!(home, orbit.workspace.as_os_str());
        assert_eq!(
            profile_directory(&orbit).unwrap(),
            orbit.data_directory.canonicalize().unwrap().join("browser")
        );
        assert!(!orbit.data_directory.join("config").exists());
        assert!(!orbit.data_directory.join("shell").exists());
        for name in ["SSH_AUTH_SOCK", "XDG_CONFIG_HOME", "GLAB_CONFIG_DIR"] {
            if let Some(inherited) = std::env::var_os(name) {
                assert_eq!(
                    environment[std::ffi::OsStr::new(name)],
                    Some(inherited.as_os_str())
                );
            }
        }
    }

    #[tokio::test]
    async fn account_chromium_can_read_files_outside_the_workspace() {
        let Some(executable) = std::env::var_os("SOLAR_TEST_BROWSER_EXECUTABLE") else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let mut orbit = context(&root.path().join("sprite"), "first");
        orbit.local_access = crate::LocalAccess::UserAccount;
        orbit.allow_host_execution = true;
        std::fs::create_dir_all(&orbit.workspace).unwrap();
        let outside = root.path().join("account-file.txt");
        std::fs::write(&outside, "ACCOUNT-FILE-IS-READABLE").unwrap();
        let profile = profile_directory(&orbit).unwrap();
        let scope = crate::shell_scope::fingerprint(&orbit).unwrap();
        let mut browser =
            BrowserSession::launch_executable(&profile, &orbit, scope, 0, Path::new(&executable))
                .await
                .unwrap();
        #[cfg(unix)]
        assert!(!profile.join("DevToolsActivePort").exists());
        let targets = browser.call("Target.getTargets", json!({})).await.unwrap();
        let pages = targets["targetInfos"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|target| target["type"] == "page")
            .count();
        assert_eq!(pages, 1);
        assert_eq!(
            browser
                .evaluate(
                    "innerWidth > 0 && innerHeight > 0 && document.visibilityState === 'visible'"
                )
                .await
                .unwrap(),
            true
        );
        let screenshot = browser
            .call("Page.captureScreenshot", json!({"format": "png"}))
            .await
            .unwrap();
        let png = base64::engine::general_purpose::STANDARD
            .decode(screenshot["data"].as_str().unwrap())
            .unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let url = url::Url::from_file_path(&outside).unwrap();
        browser
            .call("Page.navigate", json!({"url":url.as_str()}))
            .await
            .unwrap();
        browser.wait_for_document(None).await.unwrap();
        let page = browser
            .evaluate("document.body?.innerText || ''")
            .await
            .unwrap();
        assert!(page.as_str().unwrap().contains("ACCOUNT-FILE-IS-READABLE"));
        browser
            .call(
                "Page.navigate",
                json!({"url":"data:text/html,<a id='download' download='solar-download.txt' href='data:application/octet-stream;base64,d29ya3NwYWNlIGZpbGU='>Download</a>"}),
            )
            .await
            .unwrap();
        browser.wait_for_document(None).await.unwrap();
        browser
            .call(
                "Runtime.evaluate",
                json!({
                    "expression":"document.getElementById('download').click()",
                    "userGesture":true,
                }),
            )
            .await
            .unwrap();
        let downloaded = orbit.workspace.join("solar-download.txt");
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if tokio::fs::read(&downloaded).await.ok().as_deref() == Some(b"workspace file") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn non_desktop_workers_cannot_use_an_existing_host_browser() {
        let root = tempfile::tempdir().unwrap();
        for access in [crate::LocalAccess::Container, crate::LocalAccess::Workspace] {
            let mut orbit = context(root.path(), "first");
            orbit.local_access = access;
            orbit.allow_host_execution = true;
            let error = BrowserManager::new()
                .execute("browser_open", &json!({"url":"http://127.0.0.1"}), &orbit)
                .await
                .unwrap_err();
            assert!(error.contains("desktop session"));
            assert!(!root.path().join("browser").exists());
        }
    }

    #[tokio::test]
    async fn denied_browser_use_does_not_create_a_profile() {
        let root = tempfile::tempdir().unwrap();
        let orbit = context(&root.path().join("sol"), "first");
        let result = BrowserManager::new()
            .execute(
                "browser_open",
                &json!({"url":"https://example.com"}),
                &orbit,
            )
            .await;
        assert!(result.is_err());
        assert!(!orbit.data_directory.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn changed_workspace_link_is_rejected_before_launching_a_browser() {
        let root = tempfile::tempdir().unwrap();
        let approved = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let mut orbit = context(root.path(), "first");
        orbit.allow_host_execution = true;
        std::fs::create_dir_all(&orbit.workspace).unwrap();
        let link = orbit.workspace.join("shared");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        orbit.mounts.push(crate::WorkspaceMount {
            path: link,
            target: approved.path().to_owned(),
            writable: false,
        });
        let result = BrowserManager::new()
            .execute(
                "browser_open",
                &json!({"url":"https://example.com"}),
                &orbit,
            )
            .await;
        assert!(result.is_err());
        assert!(!orbit.data_directory.join("browser").exists());
    }

    #[cfg(unix)]
    #[test]
    fn browser_profile_cannot_redirect_through_a_symlink() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let orbit = context(root.path(), "first");
        std::os::unix::fs::symlink(outside.path(), root.path().join("browser")).unwrap();
        assert!(profile_directory(&orbit).is_err());
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    }
}

#[cfg(test)]
mod credential_tests {
    use super::*;
    #[test]
    fn browser_downloads_and_saved_pages_default_to_the_sprite_workspace() {
        let root = tempfile::tempdir().unwrap();
        let profile = managed_subdirectory(root.path(), "Default").unwrap();
        std::fs::write(
            profile.join("Preferences"),
            r#"{"download":{"prompt_for_download":true,"default_directory":"/previous"},"theme":{"id":"keep"},"credentials_enable_service":true}"#,
        ).unwrap();
        let workspace = root.path().join("workspace");
        prepare_browser_preferences(root.path(), &workspace, false).unwrap();
        let settings: Value =
            serde_json::from_slice(&std::fs::read(profile.join("Preferences")).unwrap()).unwrap();
        assert_eq!(
            settings["download"]["default_directory"],
            workspace.to_str().unwrap()
        );
        assert_eq!(
            settings["savefile"]["default_directory"],
            workspace.to_str().unwrap()
        );
        assert_eq!(settings["download"]["prompt_for_download"], true);
        assert_eq!(settings["theme"]["id"], "keep");
        assert_eq!(settings["credentials_enable_service"], true);
    }

    #[test]
    fn keychain_free_browser_uses_only_private_preferences_and_keeps_other_settings() {
        let root = tempfile::tempdir().unwrap();
        let profile = managed_subdirectory(root.path(), "Default").unwrap();
        std::fs::write(
            profile.join("Preferences"),
            r#"{"theme":{"id":"keep"},"credentials_enable_service":true}"#,
        )
        .unwrap();
        prepare_browser_preferences(root.path(), &root.path().join("workspace"), true).unwrap();
        let settings: Value =
            serde_json::from_slice(&std::fs::read(profile.join("Preferences")).unwrap()).unwrap();
        assert_eq!(settings["theme"]["id"], "keep");
        assert_eq!(settings["credentials_enable_service"], false);
        assert_eq!(settings["credentials_enable_passkeys"], false);
        assert!(browser_flags(true).contains(&"--use-mock-keychain"));
        assert!(!browser_flags(false).contains(&"--use-mock-keychain"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(profile.join("Preferences"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }
    #[cfg(unix)]
    #[test]
    fn browser_preferences_never_follow_a_link_outside_the_profile() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(outside.path(), "preserve").unwrap();
        let profile = managed_subdirectory(root.path(), "Default").unwrap();
        std::os::unix::fs::symlink(outside.path(), profile.join("Preferences")).unwrap();
        assert!(
            prepare_browser_preferences(root.path(), &root.path().join("workspace"), true).is_err()
        );
        assert_eq!(std::fs::read_to_string(outside.path()).unwrap(), "preserve");
    }
}
