//! Only attach automation to the tab Solar created and its own web popups.
//! Chrome owns window sizing, ordinary tab selection and the host UI.
use super::{BrowserSession, failure};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;

mod popups;

const MAX_TABS: usize = 12;
const COMMIT_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Default)]
pub(super) struct ChromeTabs {
    profile: ChromeProfile,
    changed: bool,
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

#[derive(Default)]
struct ChromeProfile {
    context: Value,
    tabs: Vec<ChromeTab>,
    selected: usize,
}

impl ChromeTabs {
    pub(super) fn has_pages(&self) -> bool {
        !self.profile.tabs.is_empty()
    }
    pub(super) fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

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
}

struct ChromeTab {
    target: String,
    session: String,
    opener: Option<String>,
}

impl BrowserSession {
    pub(super) async fn new_chrome_tab(&mut self, context: Value) -> Result<(), String> {
        let target = self
            .send_command("Target.createTarget", context.clone(), true)
            .await?;
        let id = target["targetId"]
            .as_str()
            .ok_or_else(|| failure("tab_unavailable"))?;
        let tab = self.attach_chrome_tab(id, None).await?;
        self.session_id = tab.session.clone();
        self.chrome_tabs.profile.context = context;
        self.chrome_tabs.profile.tabs.push(tab);
        self.call("Page.bringToFront", json!({})).await?;
        Ok(())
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
                "Network.setBlockedURLs",
                json!({"urls":["file:*","filesystem:*"]}),
            ),
        ] {
            self.send_to(session, method, params).await?;
        }
        if self.protected {
            self.send_to(
                session,
                "Page.setInterceptFileChooserDialog",
                json!({"enabled":true,"cancel":true}),
            )
            .await?;
        }
        self.track_input(session).await?;
        Ok(ChromeTab {
            target: target.to_owned(),
            session: session.to_owned(),
            opener,
        })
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
