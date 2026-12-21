//! Manual controls only. Keep the browser process and CDP target IDs private.
//! The webview only sees opaque IDs for this Sprite's tabs and their popups.
use super::{BrowserSession, failure, takeover::BrowserInput};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};
use tokio::time::Instant;
use uuid::Uuid;

mod popups;

const MAX_TABS: usize = 12;
const COMMIT_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Default)]
pub(super) struct ChromeTabs {
    profiles: Vec<ChromeProfile>,
    active: usize,
    workspace: std::path::PathBuf,
    page: Option<ActivePage>,
    opening: Option<OpeningPopup>,
}

// Chrome keeps serving screenshots of the last committed page while a form
// submission or redirect is waiting for response headers. Track only CDP
// identities and elapsed time, never URLs, request bodies or page text.
struct ActivePage {
    session: String,
    frame: String,
    navigating: Option<Instant>,
}

struct OpeningPopup {
    target: String,
    // None once reported. A late response can still open the real tab.
    deadline: Option<Instant>,
}

struct ChromeProfile {
    id: String,
    name: String,
    context: Value,
    tabs: Vec<ChromeTab>,
    selected: usize,
}

impl ChromeTabs {
    pub(super) fn note_main_frame(&mut self, session: &str, frame: &str) {
        if !self
            .page
            .as_ref()
            .is_some_and(|page| page.session == session && page.frame == frame)
        {
            self.page = Some(ActivePage {
                session: session.into(),
                frame: frame.into(),
                navigating: None,
            });
        }
    }

    pub(super) fn observe_navigation(&mut self, event: &Value, session: &str) {
        let Some(page) = self.page.as_mut() else {
            return;
        };
        if page.session != session || event["sessionId"] != session {
            return;
        }
        let params = &event["params"];
        let method = event["method"].as_str();
        if method == Some("Page.frameNavigated") {
            // Stop at commit. Waiting for all subresources would time out
            // streaming pages and forms legitimately waiting for the user.
            if params["frame"]["parentId"].is_null() {
                page.navigating = None;
            }
        } else if params["frameId"] == page.frame {
            match method {
                Some("Page.frameStartedNavigating")
                    if !matches!(
                        params["navigationType"].as_str(),
                        Some("sameDocument" | "historySameDocument")
                    ) =>
                {
                    page.navigating.get_or_insert_with(Instant::now);
                }
                Some(
                    "Page.frameStoppedLoading"
                    | "Page.navigatedWithinDocument"
                    | "Page.frameDetached",
                ) => page.navigating = None,
                _ => {}
            }
        }
    }

    pub(super) fn timeout_phase(&self, session: &str, fallback: &'static str) -> &'static str {
        if self
            .page
            .as_ref()
            .is_some_and(|page| page.session == session && page.navigating.is_some())
        {
            "redirect_timeout"
        } else if self.opening.as_ref().is_some_and(|p| p.deadline.is_some()) {
            "popup_timeout"
        } else {
            fallback
        }
    }

    pub(super) fn check_navigation(&mut self) -> Result<(), String> {
        if let Some(page) = &mut self.page
            && page
                .navigating
                .is_some_and(|start| start.elapsed() >= COMMIT_TIMEOUT)
        {
            // Do not repeat a form submission or prevent reopening the tab.
            page.navigating = None;
            return Err(failure("redirect_timeout"));
        }
        Ok(())
    }

    pub(super) fn initialize(&mut self, context: Value, workspace: &std::path::Path) {
        self.workspace = workspace.into();
        self.profiles.push(ChromeProfile {
            id: "default".into(),
            name: "Default".into(),
            context,
            tabs: Vec::new(),
            selected: 0,
        });
    }
    fn current(&self) -> &ChromeProfile {
        &self.profiles[self.active]
    }
    fn current_mut(&mut self) -> &mut ChromeProfile {
        &mut self.profiles[self.active]
    }
    fn profile(&self, id: &str) -> Result<usize, String> {
        self.profiles
            .iter()
            .position(|p| p.id == id)
            .ok_or_else(|| failure("profile_unavailable"))
    }
}

#[derive(Clone)]
struct ChromeTab {
    id: String,
    target: String,
    session: String,
    opener: Option<String>,
    title: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Tab {
    id: String,
    title: String,
    active: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Controls {
    profiles: Vec<Profile>,
    tabs: Vec<Tab>,
    can_go_back: bool,
    can_go_forward: bool,
}

#[derive(Serialize, Deserialize)]
struct Profile {
    id: String,
    name: String,
    active: bool,
}

impl Controls {
    fn new_profile_name(&self, name: &str) -> Result<String, String> {
        if self.profiles.len() >= 4 {
            return Err(failure("profile_limit"));
        }
        let name = name.trim();
        if name.is_empty()
            || name.chars().count() > 32
            || name.chars().any(char::is_control)
            || self
                .profiles
                .iter()
                .any(|p| p.name.to_lowercase() == name.to_lowercase())
        {
            return Err(failure("profile_name"));
        }
        Ok(name.into())
    }
}

fn history_id(history: &Value, delta: i64) -> Option<i64> {
    let index = usize::try_from(history["currentIndex"].as_i64()?.checked_add(delta)?).ok()?;
    let entry = history["entries"].get(index)?;
    let address = entry["url"].as_str()?;
    if address != "about:blank" && crate::http_url(address).is_err() {
        return None;
    }
    entry["id"].as_i64()
}

fn metrics(width: u32, height: u32) -> Value {
    json!({"width":width, "height":height, "deviceScaleFactor":1, "mobile":false})
}

impl BrowserSession {
    pub(super) async fn resize_chrome(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.call("Emulation.setDeviceMetricsOverride", metrics(width, height))
            .await?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    async fn show_chrome_application(&self, enabled: bool) -> bool {
        let (Some(pid), Ok(helper)) = (self._child.id(), crate::native::helper_executable()) else {
            return false;
        };
        let mut command = tokio::process::Command::new(helper);
        command
            .arg("--chrome-window")
            .arg(pid.to_string())
            .arg(if enabled { "show" } else { "hide" })
            .current_dir("/")
            .env_clear()
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        matches!(tokio::time::timeout(Duration::from_secs(2),command.status()).await,
            Ok(Ok(status)) if status.success())
    }

    pub(super) async fn present_chrome(&mut self, enabled: bool) -> Result<(), String> {
        if !self.headed {
            return if enabled {
                Err(failure("foreground_unavailable"))
            } else {
                Ok(())
            };
        }
        // On Mac the Dock can reject minimization or report stale window
        // bounds. Ask AppKit to hide this one application before falling back
        // to Chrome's individual window controls.
        #[cfg(target_os = "macos")]
        if self.show_chrome_application(enabled).await && !enabled {
            return Ok(());
        }
        if enabled {
            let profile = self.chrome_tabs.current();
            let tab = profile
                .tabs
                .get(profile.selected)
                .ok_or_else(|| failure("tab_unavailable"))?
                .clone();
            self.focus_chrome(&tab).await
        } else {
            self.hide_other_windows(None).await
        }
    }

    pub(super) async fn chrome_minimized(&mut self) -> Result<bool, String> {
        let profile = self.chrome_tabs.current();
        let tab = profile
            .tabs
            .get(profile.selected)
            .ok_or_else(|| failure("tab_unavailable"))?;
        let info = self
            .send_command(
                "Browser.getWindowForTarget",
                json!({"targetId":tab.target}),
                true,
            )
            .await?;
        Ok(info["bounds"]["windowState"] == "minimized")
    }

    async fn chrome_window(&mut self, target: &str) -> Result<i64, String> {
        let window = self
            .send_command(
                "Browser.getWindowForTarget",
                json!({"targetId":target}),
                true,
            )
            .await?;
        window["windowId"]
            .as_i64()
            .ok_or_else(|| failure("foreground_unavailable"))
    }

    async fn window_minimized(&mut self, id: i64, minimize: bool) -> Result<(), String> {
        // Window managers may acknowledge a request before the animation finishes,
        // or ignore it entirely. Don't report a window as hidden until confirmed.
        for attempt in 0..=25 {
            let info = self
                .send_command("Browser.getWindowBounds", json!({"windowId":id}), true)
                .await?;
            let state = info["bounds"]["windowState"]
                .as_str()
                .ok_or_else(|| failure("foreground_unavailable"))?;
            if (state == "minimized") == minimize {
                return Ok(());
            }
            if attempt == 0 {
                let state = if minimize { "minimized" } else { "normal" };
                self.send_command(
                    "Browser.setWindowBounds",
                    json!({"windowId":id, "bounds":{"windowState":state}}),
                    true,
                )
                .await?;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        #[cfg(test)]
        eprintln!("Chrome window state did not reach minimized={minimize}");
        Err(failure("foreground_unavailable"))
    }

    async fn hide_other_windows(&mut self, keep: Option<i64>) -> Result<(), String> {
        // Resolve only targets created by this session. Multiple tabs can share
        // a native window, and the user may have detached one since creation.
        let mut targets: Vec<_> = self
            .chrome_tabs
            .profiles
            .iter()
            .flat_map(|p| p.tabs.iter().map(|t| t.target.clone()))
            .collect();
        if keep.is_none() {
            self.include_pending_windows(&mut targets).await?;
        }
        let mut windows = BTreeSet::new();
        for target in targets {
            let id = self.chrome_window(&target).await?;
            if Some(id) != keep && windows.insert(id) {
                self.window_minimized(id, true).await?;
            }
        }
        Ok(())
    }

    async fn focus_chrome(&mut self, tab: &ChromeTab) -> Result<(), String> {
        if self.headed {
            let window = self.chrome_window(&tab.target).await?;
            // An authentication window can depend on its opener staying
            // visible. Leave Chrome in charge of their native relationship.
            if tab.opener.is_none() {
                self.hide_other_windows(Some(window)).await?;
            }
            self.window_minimized(window, false).await?;
        }
        self.send_command(
            "Target.activateTarget",
            json!({"targetId":tab.target}),
            true,
        )
        .await?;
        if self.headed {
            self.send_to(&tab.session, "Page.bringToFront", json!({}))
                .await?;
        }
        Ok(())
    }

    pub(super) async fn new_chrome_tab(&mut self) -> Result<(), String> {
        if self.chrome_tabs.current().tabs.len() >= MAX_TABS {
            return Err(failure("tab_limit"));
        }
        let profile = self.chrome_tabs.current();
        let tab = self
            .create_chrome_tab(profile.context.clone(), profile.tabs.is_empty())
            .await?;
        self.session_id = tab.session.clone();
        let profile = self.chrome_tabs.current_mut();
        profile.selected = profile.tabs.len();
        profile.tabs.push(tab);
        Ok(())
    }

    // Stage the attachment before publishing it. A cancelled or timed-out
    // setup must never route the previous page's input into a partial tab.
    async fn create_chrome_tab(
        &mut self,
        mut context: Value,
        first: bool,
    ) -> Result<ChromeTab, String> {
        if self.headed && first {
            context["newWindow"] = json!(true);
        }
        let target = self
            .send_command("Target.createTarget", context, true)
            .await?;
        let id = target["targetId"]
            .as_str()
            .ok_or_else(|| failure("tab_unavailable"))?;
        let result = self.attach_chrome_tab(id, None).await;
        if result.is_err() {
            let _ = self
                .send_command("Target.closeTarget", json!({"targetId":id}), true)
                .await;
        }
        result
    }

    async fn attach_chrome_tab(
        &mut self,
        target: &str,
        opener: Option<String>,
    ) -> Result<ChromeTab, String> {
        let attached = self
            .send_command(
                "Target.attachToTarget",
                json!({"targetId":target,"flatten":true}),
                true,
            )
            .await?;
        let session = attached["sessionId"]
            .as_str()
            .ok_or_else(|| failure("tab_unavailable"))?;
        for (method, params) in [
            ("Page.enable", json!({})),
            ("Page.setLifecycleEventsEnabled", json!({"enabled":true})),
            ("Runtime.enable", json!({})),
            (
                "Emulation.setDeviceMetricsOverride",
                metrics(self.width, self.height),
            ),
        ] {
            self.send_to(session, method, params).await?;
        }
        let tab = ChromeTab {
            id: Uuid::new_v4().to_string(),
            target: target.to_owned(),
            session: session.into(),
            opener,
            title: "New tab".into(),
        };
        if tab.opener.is_none() && self.headed && self.foreground {
            self.focus_chrome(&tab).await?;
        }
        Ok(tab)
    }

    async fn activate_chrome_tab(&mut self, profile: usize, index: usize) -> Result<(), String> {
        let tab = self.chrome_tabs.profiles[profile]
            .tabs
            .get(index)
            .ok_or_else(|| failure("tab_unavailable"))?
            .clone();
        // Metrics overrides are per target. The viewer may have resized while
        // this tab or profile was inactive.
        self.send_to(
            &tab.session,
            "Emulation.setDeviceMetricsOverride",
            metrics(self.width, self.height),
        )
        .await?;
        if !self.headed || self.foreground {
            self.focus_chrome(&tab).await?;
        }
        if self.session_id != tab.session {
            // Returning to a still-live opener must invalidate old coordinates.
            self.viewport_revision += 1;
        }
        self.session_id = tab.session;
        self.chrome_tabs.active = profile;
        self.chrome_tabs.current_mut().selected = index;
        Ok(())
    }

    pub(super) async fn controls(&mut self) -> Result<Controls, String> {
        if self.session_id.is_empty() {
            let tabs = self.call("Solar.tabs", json!({})).await?;
            return serde_json::from_value(tabs).map_err(|_| failure("tab_unavailable"));
        }
        let tabs = self
            .chrome_tabs
            .current()
            .tabs
            .iter()
            .map(|tab| Tab {
                id: tab.id.clone(),
                title: tab.title.clone(),
                active: tab.session == self.session_id,
            })
            .collect();
        let history = self.call("Page.getNavigationHistory", json!({})).await?;
        let profiles = self
            .chrome_tabs
            .profiles
            .iter()
            .enumerate()
            .map(|(index, p)| Profile {
                id: p.id.clone(),
                name: p.name.clone(),
                active: index == self.chrome_tabs.active,
            })
            .collect();
        Ok(Controls {
            profiles,
            tabs,
            can_go_back: history_id(&history, -1).is_some(),
            can_go_forward: history_id(&history, 1).is_some(),
        })
    }

    async fn activate_profile(&mut self, index: usize) -> Result<(), String> {
        self.activate_chrome_tab(index, self.chrome_tabs.profiles[index].selected)
            .await
    }

    async fn dispose_profile(&mut self, index: usize) -> Result<(), String> {
        if index == 0 {
            return Err(failure("profile_unavailable"));
        }
        if self.chrome_tabs.active == index {
            self.activate_profile(0).await?;
        }
        let context = &self.chrome_tabs.profiles[index].context["browserContextId"];
        self.send_command(
            "Target.disposeBrowserContext",
            json!({"browserContextId":context}),
            true,
        )
        .await?;
        self.chrome_tabs.profiles.remove(index);
        if self.chrome_tabs.active > index {
            self.chrome_tabs.active -= 1;
        }
        Ok(())
    }

    async fn new_profile(&mut self, name: String) -> Result<(), String> {
        // Never accept a directory, existing CDP context or target ID from the client.
        let private = self
            .send_command(
                "Target.createBrowserContext",
                json!({"disposeOnDetach":true}),
                true,
            )
            .await?;
        let context = private["browserContextId"]
            .as_str()
            .ok_or_else(|| failure("profile_unavailable"))?;
        let args = json!({"url":"about:blank","browserContextId":context});
        let setup = async {
            self.send_command("Browser.setDownloadBehavior",json!({
                "browserContextId":context,"behavior":"allow","downloadPath":self.chrome_tabs.workspace
            }),true).await?;
            self.create_chrome_tab(args.clone(), true).await
        }.await;
        let tab = match setup {
            Ok(tab) => tab,
            Err(error) => {
                let _ = self
                    .send_command("Target.disposeBrowserContext", private, true)
                    .await;
                return Err(error);
            }
        };
        self.session_id = tab.session.clone();
        self.chrome_tabs.active = self.chrome_tabs.profiles.len();
        self.chrome_tabs.profiles.push(ChromeProfile {
            id: Uuid::new_v4().to_string(),
            name,
            context: args,
            tabs: vec![tab],
            selected: 0,
        });
        Ok(())
    }

    pub(super) async fn control(&mut self, mut event: BrowserInput) -> Result<(), String> {
        use BrowserInput::*;
        if let NewProfile { name } = &mut event {
            *name = self.controls().await?.new_profile_name(name)?;
        }
        if let Navigate { url } = event {
            if url.len() > 8192 || url.chars().any(char::is_control) {
                return Err(failure("invalid_url"));
            }
            let address = crate::http_url(&url).map_err(|_| failure("invalid_url"))?;
            return self.navigate(&address).await;
        }
        if self.session_id.is_empty() {
            let (method, params) = match event {
                NewProfile { name } => ("Solar.newProfile", json!({"name":name})),
                SelectProfile { id } => ("Solar.selectProfile", json!({"id":id})),
                CloseProfile { id } => ("Solar.closeProfile", json!({"id":id})),
                Back => ("Solar.back", json!({})),
                Forward => ("Solar.forward", json!({})),
                Reload => ("Solar.reload", json!({})),
                NewTab => ("Solar.newTab", json!({})),
                CloseTab { id } => ("Solar.closeTab", json!({"id":id})),
                SelectTab { id } => ("Solar.selectTab", json!({"id":id})),
                _ => return Err(failure("invalid_request")),
            };
            self.call(method, params).await?;
            return Ok(());
        }
        match event {
            NewProfile { name } => self.new_profile(name).await?,
            SelectProfile { id } => {
                self.activate_profile(self.chrome_tabs.profile(&id)?)
                    .await?
            }
            CloseProfile { id } => self.dispose_profile(self.chrome_tabs.profile(&id)?).await?,
            NewTab => self.new_chrome_tab().await?,
            CloseTab { ref id } | SelectTab { ref id } => {
                let index = self
                    .chrome_tabs
                    .current()
                    .tabs
                    .iter()
                    .position(|t| t.id == *id)
                    .ok_or_else(|| failure("tab_unavailable"))?;
                if matches!(event, SelectTab { .. }) {
                    self.activate_chrome_tab(self.chrome_tabs.active, index)
                        .await?;
                } else {
                    let tabs = &self.chrome_tabs.current().tabs;
                    if tabs.len() <= 1 {
                        return Err(failure("tab_unavailable"));
                    }
                    let closing = tabs[index].clone();
                    self.send_command(
                        "Target.closeTarget",
                        json!({"targetId":closing.target}),
                        true,
                    )
                    .await?;
                    let profile = self.chrome_tabs.current_mut();
                    profile.tabs.remove(index);
                    if closing.session == self.session_id {
                        // A separate popup window can refuse minimization.
                        // Close it before focusing the opener.
                        profile.selected = profile
                            .tabs
                            .iter()
                            .position(|t| Some(&t.target) == closing.opener.as_ref())
                            .unwrap_or_else(|| index.min(profile.tabs.len() - 1));
                        self.activate_profile(self.chrome_tabs.active).await?;
                    } else if index < profile.selected {
                        profile.selected -= 1;
                    }
                }
            }
            Back | Forward => {
                let history = self.call("Page.getNavigationHistory", json!({})).await?;
                let id = history_id(&history, if matches!(event, Back) { -1 } else { 1 })
                    .ok_or_else(|| failure("tab_unavailable"))?;
                self.call("Page.navigateToHistoryEntry", json!({"entryId":id}))
                    .await?;
            }
            Reload => {
                self.call("Page.reload", json!({})).await?;
            }
            _ => return Err(failure("invalid_request")),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn navigation_deadline_ignores_idle_forms_other_frames_and_cancelled_loads() {
        let mut tabs = ChromeTabs::default();
        tabs.note_main_frame("viewer", "root");
        let start = |session, frame, kind| {
            json!({
                "sessionId":session, "method":"Page.frameStartedNavigating",
                "params":{"frameId":frame, "navigationType":kind}
            })
        };
        for event in [
            start("other", "root", "differentDocument"),
            start("viewer", "ad", "differentDocument"),
            start("viewer", "root", "sameDocument"),
        ] {
            tabs.observe_navigation(&event, "viewer");
        }
        tokio::time::advance(COMMIT_TIMEOUT).await;
        tabs.check_navigation().unwrap();

        let begin = start("viewer", "root", "differentDocument");
        for done in [
            json!({"sessionId":"viewer","method":"Page.frameNavigated","params":{"frame":{"id":"root"}}}),
            json!({"sessionId":"viewer","method":"Page.frameStoppedLoading","params":{"frameId":"root"}}),
        ] {
            tabs.observe_navigation(&begin, "viewer");
            tabs.observe_navigation(&done, "viewer");
            tokio::time::advance(COMMIT_TIMEOUT).await;
            tabs.check_navigation().unwrap();
        }
        tabs.observe_navigation(&begin, "viewer");
        tokio::time::advance(COMMIT_TIMEOUT).await;
        tabs.observe_navigation(&begin, "viewer");
        tabs.note_main_frame("viewer", "root");
        assert_eq!(tabs.check_navigation(), Err(failure("redirect_timeout")));
        tabs.check_navigation().unwrap();
    }
}
