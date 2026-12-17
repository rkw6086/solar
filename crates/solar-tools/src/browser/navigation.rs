//! Manual controls only. Keep the browser process and CDP target IDs private.
//! The webview only sees opaque IDs for tabs Solar opened for this Sprite.
use super::{BrowserSession, HEIGHT, WIDTH, failure, takeover::BrowserInput};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Default)]
pub(super) struct ChromeTabs {
    profiles: Vec<ChromeProfile>,
    active: usize,
    workspace: std::path::PathBuf,
}

struct ChromeProfile {
    id: String,
    name: String,
    context: Value,
    tabs: Vec<ChromeTab>,
    selected: usize,
}

impl ChromeTabs {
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

struct ChromeTab {
    id: String,
    target: String,
    session: String,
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

impl BrowserSession {
    pub(super) async fn new_chrome_tab(&mut self) -> Result<(), String> {
        if self.chrome_tabs.current().tabs.len() >= 12 {
            return Err(failure("tab_limit"));
        }
        let tab = self
            .create_chrome_tab(self.chrome_tabs.current().context.clone())
            .await?;
        self.session_id = tab.session.clone();
        let profile = self.chrome_tabs.current_mut();
        profile.selected = profile.tabs.len();
        profile.tabs.push(tab);
        Ok(())
    }

    // Stage the attachment before publishing it. A cancelled or timed-out
    // setup must never route the previous page's input into a partial tab.
    async fn create_chrome_tab(&mut self, context: Value) -> Result<ChromeTab, String> {
        let target = self
            .send_command("Target.createTarget", context, true)
            .await?;
        let id = target["targetId"]
            .as_str()
            .ok_or_else(|| failure("tab_unavailable"))?;
        let result = self.attach_chrome_tab(id).await;
        if result.is_err() {
            let _ = self
                .send_command("Target.closeTarget", json!({"targetId":id}), true)
                .await;
        }
        result
    }

    async fn attach_chrome_tab(&mut self, target: &str) -> Result<ChromeTab, String> {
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
                json!({
                    "width":WIDTH, "height":HEIGHT, "deviceScaleFactor":1,"mobile":false
                }),
            ),
        ] {
            self.send_to(session, method, params).await?;
        }
        Ok(ChromeTab {
            id: Uuid::new_v4().to_string(),
            target: target.to_owned(),
            session: session.into(),
        })
    }

    async fn activate_chrome_tab(&mut self, index: usize) -> Result<(), String> {
        let tab = self
            .chrome_tabs
            .current()
            .tabs
            .get(index)
            .ok_or_else(|| failure("tab_unavailable"))?;
        let session = tab.session.clone();
        self.send_command(
            "Target.activateTarget",
            json!({"targetId":tab.target}),
            true,
        )
        .await?;
        self.session_id = session;
        self.chrome_tabs.current_mut().selected = index;
        Ok(())
    }

    pub(super) async fn controls(&mut self) -> Result<Controls, String> {
        if self.session_id.is_empty() {
            let tabs = self.call("Solar.tabs", json!({})).await?;
            return serde_json::from_value(tabs).map_err(|_| failure("tab_unavailable"));
        }
        let targets = self
            .send_command("Target.getTargets", json!({}), true)
            .await?;
        let targets = targets["targetInfos"]
            .as_array()
            .ok_or_else(|| failure("tab_unavailable"))?;
        let tabs = self
            .chrome_tabs
            .current()
            .tabs
            .iter()
            .map(|tab| {
                let title = targets
                    .iter()
                    .find(|t| t["targetId"] == tab.target)
                    .and_then(|t| t["url"].as_str())
                    .and_then(|url| crate::http_url(url).ok())
                    .and_then(|url| url.host_str().map(str::to_owned))
                    .unwrap_or_else(|| "New tab".into());
                Tab {
                    id: tab.id.clone(),
                    title,
                    active: tab.session == self.session_id,
                }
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
        let profile = &self.chrome_tabs.profiles[index];
        let tab = &profile.tabs[profile.selected];
        let session = tab.session.clone();
        self.send_command(
            "Target.activateTarget",
            json!({"targetId":tab.target}),
            true,
        )
        .await?;
        self.session_id = session;
        self.chrome_tabs.active = index;
        Ok(())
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
            self.create_chrome_tab(args.clone()).await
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
                    self.activate_chrome_tab(index).await?;
                } else {
                    let tabs = &self.chrome_tabs.current().tabs;
                    if tabs.len() <= 1 {
                        return Err(failure("tab_unavailable"));
                    }
                    if tabs[index].session == self.session_id {
                        let next = if index + 1 < tabs.len() {
                            index + 1
                        } else {
                            index - 1
                        };
                        self.activate_chrome_tab(next).await?;
                    }
                    self.send_command(
                        "Target.closeTarget",
                        json!({"targetId":self.chrome_tabs.current().tabs[index].target}),
                        true,
                    )
                    .await?;
                    let profile = self.chrome_tabs.current_mut();
                    profile.tabs.remove(index);
                    if index < profile.selected {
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
