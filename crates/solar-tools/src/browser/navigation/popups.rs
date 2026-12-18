//! CDP owns opener relationships. Attaching to the actual child keeps POST
//! bodies, window.opener, postMessage, temporary URLs and script close intact.
use super::{BrowserSession, ChromeProfile, MAX_TABS, Value, failure, json};

fn web_title(target: &Value) -> Option<String> {
    let url = target["url"].as_str()?;
    if url == "about:blank" {
        return Some("New tab".into());
    }
    crate::http_url(url).ok()?.host_str().map(str::to_owned)
}

impl ChromeProfile {
    // openerId is present even on implicit noopener anchors. Do not try to
    // match by URL or title, both of which are controlled by the site.
    fn owned_child<'a>(&self, target: &'a Value, targets: &[Value]) -> Option<(&'a str, &'a str)> {
        let child = target["targetId"].as_str()?;
        let opener = target["openerId"].as_str()?;
        let context = target["browserContextId"].as_str()?;
        if child.is_empty()
            || context.is_empty()
            || target["type"] != "page"
            || !target["subtype"].is_null()
            || self.tabs.iter().any(|tab| tab.target == child)
            || !self.tabs.iter().any(|tab| tab.target == opener)
            || self.context["browserContextId"]
                .as_str()
                .is_some_and(|id| id != context)
            || !targets
                .iter()
                .any(|t| t["targetId"] == opener && t["browserContextId"] == context)
        {
            return None;
        }
        Some((child, opener))
    }

    fn popup<'a>(
        &self,
        target: &'a Value,
        targets: &[Value],
    ) -> Option<(&'a str, &'a str, String)> {
        let (child, opener) = self.owned_child(target, targets)?;
        if target["attached"] == true {
            return None;
        }
        Some((child, opener, web_title(target)?))
    }

    fn refresh(&mut self, targets: &[Value]) {
        let Some(active) = self.tabs.get(self.selected) else {
            return;
        };
        let selected = active.target.clone();
        let opener = active.opener.clone();
        self.tabs.retain_mut(|tab| {
            let Some(target) = targets.iter().find(|t| t["targetId"] == tab.target) else {
                return false;
            };
            tab.title = web_title(target).unwrap_or_else(|| "New tab".into());
            true
        });
        self.selected = self
            .tabs
            .iter()
            .position(|tab| tab.target == selected)
            .or_else(|| {
                self.tabs
                    .iter()
                    .position(|tab| Some(&tab.target) == opener.as_ref())
            })
            .unwrap_or_else(|| self.selected.min(self.tabs.len().saturating_sub(1)));
    }
}

impl BrowserSession {
    // The viewer can close between a click and the next refresh. Include
    // pending child windows when hiding, without attaching to their contents.
    pub(super) async fn include_pending_windows(
        &mut self,
        ids: &mut Vec<String>,
    ) -> Result<(), String> {
        let response = self
            .send_command("Target.getTargets", json!({}), true)
            .await?;
        let targets = response["targetInfos"]
            .as_array()
            .ok_or_else(|| failure("tab_unavailable"))?;
        ids.retain(|id| targets.iter().any(|target| target["targetId"] == *id));
        for target in targets {
            if let Some((id, _)) = self
                .chrome_tabs
                .profiles
                .iter()
                .find_map(|profile| profile.owned_child(target, targets))
            {
                ids.push(id.to_owned());
            }
        }
        Ok(())
    }
    // Only the interactive viewer may discover and select new page targets.
    pub(in crate::browser) async fn sync_chrome_tabs(&mut self) -> Result<(), String> {
        if self.session_id.is_empty() {
            return Ok(());
        }
        self.refresh_targets(!self.headed || self.foreground).await
    }

    // A callback can close after handback. Recover the opener without ever
    // automatically delivering the old tab's action to it.
    pub(in crate::browser) async fn recover_chrome_popup(&mut self) -> Result<bool, String> {
        if self.session_id.is_empty() {
            return Ok(false);
        }
        let profile = self.chrome_tabs.current();
        if !profile
            .tabs
            .get(profile.selected)
            .is_some_and(|tab| tab.opener.is_some())
        {
            return Ok(false);
        }
        let old = self.session_id.clone();
        self.refresh_targets(false).await?;
        Ok(old != self.session_id)
    }

    async fn refresh_targets(&mut self, discover: bool) -> Result<(), String> {
        let response = self
            .send_command("Target.getTargets", json!({}), true)
            .await?;
        let targets = response["targetInfos"]
            .as_array()
            .ok_or_else(|| failure("tab_unavailable"))?;
        for profile in &mut self.chrome_tabs.profiles {
            profile.refresh(targets);
        }
        let profile = self.chrome_tabs.current();
        let Some(current) = profile.tabs.get(profile.selected) else {
            return Err(failure("tab_unavailable"));
        };
        if current.session != self.session_id {
            self.activate_chrome_tab(self.chrome_tabs.active, profile.selected)
                .await?;
        }
        if !discover {
            return Ok(());
        }
        for target in targets {
            let profile = self.chrome_tabs.current();
            let Some((id, opener, title)) = profile.popup(target, targets) else {
                continue;
            };
            if profile.tabs.len() >= MAX_TABS {
                // Only ever close an identified child of a controlled page.
                let _ = self
                    .send_command("Target.closeTarget", json!({"targetId":id}), true)
                    .await;
                continue;
            }
            let select = profile.tabs[profile.selected].target == opener;
            let Ok(mut tab) = self.attach_chrome_tab(id, Some(opener.into())).await else {
                // Some callbacks already closed between discovery and attach.
                continue;
            };
            tab.title = title;
            let profile = self.chrome_tabs.current_mut();
            let index = profile.tabs.len();
            profile.tabs.push(tab);
            if select {
                self.activate_chrome_tab(self.chrome_tabs.active, index)
                    .await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::ChromeTab;
    use super::*;

    fn tab(id: &str, opener: Option<&str>) -> ChromeTab {
        ChromeTab {
            id: format!("opaque-{id}"),
            target: id.into(),
            session: format!("session-{id}"),
            opener: opener.map(str::to_string),
            title: String::new(),
        }
    }

    fn profile() -> ChromeProfile {
        ChromeProfile {
            id: "default".into(),
            name: "Default".into(),
            context: json!({"url":"about:blank"}),
            tabs: vec![tab("owner", None), tab("other", None)],
            selected: 0,
        }
    }

    #[test]
    fn only_web_children_of_known_tabs_in_the_same_context_are_adopted() {
        let mut profile = profile();
        let snapshot = [json!({"targetId":"owner","browserContextId":"private"})];
        let child = json!({"type":"page","targetId":"child","browserContextId":"private",
            "openerId":"owner","canAccessOpener":false,"url":"https://login.test/go?token=sensitive#value"});
        assert_eq!(
            profile.popup(&child, &snapshot),
            Some(("child", "owner", "login.test".into()))
        );
        for (key, value) in [
            ("targetId", json!("owner")),
            ("type", json!("iframe")),
            ("subtype", json!("prerender")),
            ("openerId", json!("unknown")),
            ("openerId", Value::Null),
            ("attached", json!(true)),
            ("browserContextId", json!("foreign")),
            ("browserContextId", Value::Null),
            ("url", json!("file:///etc/passwd")),
            ("url", json!("chrome://settings")),
            ("url", json!("data:text/html,page")),
            ("url", json!("https://user:secret@host.test")),
        ] {
            let mut wrong = child.clone();
            wrong[key] = value;
            assert!(profile.popup(&wrong, &snapshot).is_none(), "{key}");
        }
        profile.context["browserContextId"] = json!("other");
        assert!(profile.popup(&child, &snapshot).is_none());
    }

    #[test]
    fn script_close_restores_opener_even_with_other_tabs_and_redirects() {
        let mut profile = profile();
        profile.tabs.push(tab("child", Some("owner")));
        profile.selected = 2;
        let targets = [
            json!({"targetId":"owner","url":"https://app.test/"}),
            json!({"targetId":"other","url":"about:blank"}),
            json!({"targetId":"child","url":"https://callback.test/ok?private"}),
        ];
        profile.refresh(&targets);
        assert_eq!(profile.tabs[profile.selected].title, "callback.test");
        profile.refresh(&targets[..2]);
        assert_eq!(profile.tabs[profile.selected].target, "owner");
        profile.refresh(&targets[1..2]);
        assert_eq!(profile.tabs[profile.selected].target, "other");
    }
}
