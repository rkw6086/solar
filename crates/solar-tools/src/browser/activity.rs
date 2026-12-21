//! Idle shutdown for the browser process Solar owns. CDP reports only a
//! rate-limited pulse from a private JS world. Never collect the key, pointer
//! position, field, clipboard data or URL as evidence of activity.
use super::{BrowserSession, Slot};
use serde_json::{Value, json};
use std::{sync::Weak, time::Duration};
use tokio::{
    sync::Mutex,
    time::{Instant, sleep, timeout},
};

pub(super) const IDLE: Duration = Duration::from_secs(5 * 60);
const POLL: Duration = Duration::from_secs(5);
const WORLD: &str = "SolarActivity";
const INPUT: &str = r#"
(() => {
  let last = -Infinity;
  function active(event) {
    if (!event.isTrusted || document.visibilityState !== "visible") return;
    const now = performance.now();
    if (now - last < 1000) return;
    last = now;
    globalThis.solarActive("");
  }
  for (const name of ["keydown", "pointerdown", "pointermove", "wheel", "touchstart"]) {
    addEventListener(name, active, {capture: true, passive: true});
  }
})()
"#;

impl BrowserSession {
    pub(super) async fn track_input(&mut self, session: &str) -> Result<(), String> {
        self.send_to(
            session,
            "Runtime.addBinding",
            json!({"name":"solarActive","executionContextName":WORLD}),
        )
        .await?;
        self.send_to(
            session,
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"worldName":WORLD,"source":INPUT,"runImmediately":true}),
        )
        .await?;
        Ok(())
    }

    pub(super) fn observe_activity(&mut self, event: &Value) {
        if event["method"] == "Runtime.bindingCalled"
            && event["params"]["name"] == "solarActive"
            && event["params"]["payload"] == ""
        {
            self.last_activity = Instant::now();
        }
    }

    pub(super) fn watch_idle(&self, slot: Weak<Mutex<Slot>>) {
        // Weak handles prevent a task from keeping a closed window alive or
        // affecting another browser that subsequently reused this Sprite slot.
        let closed = self.closed.clone();
        tokio::spawn(async move {
            loop {
                sleep(POLL).await;
                let Some(slot) = slot.upgrade() else {
                    return;
                };
                let mut slot = slot.lock().await;
                let Some(session) = slot.session.as_mut() else {
                    return;
                };
                if closed.is_cancelled() {
                    return;
                }
                if !matches!(session._child.try_wait(), Ok(None)) || session.close_if_idle().await {
                    *slot = Slot::default();
                    return;
                }
            }
        });
    }

    pub(super) async fn has_live_window(&mut self) -> bool {
        let _ = timeout(Duration::from_secs(2), self.sync_chrome_tabs(true)).await;
        self.chrome_tabs.has_pages()
    }

    pub(super) async fn close_if_idle(&mut self) -> bool {
        // Drain trusted input even while the Sprite is paused for a handoff.
        // Browser-level discovery also observes new sign-in popups. A stuck
        // renderer or dialog must not prevent closing a now idle window.
        if self.has_live_window().await && self.last_activity.elapsed() < IDLE {
            return false;
        }
        // Give Chrome a bounded opportunity to flush this profile. On timeout
        // the slot drops its child and owned process group as on cancellation.
        let _ = timeout(Duration::from_secs(2), async {
            let _ = self.send_command("Browser.close", json!({}), true).await;
            let _ = self._child.wait().await;
        })
        .await;
        true
    }
}
