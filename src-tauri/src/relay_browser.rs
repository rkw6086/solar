//! Remote control uses the host's exclusive manual browser and its normal file protections.
//! Neither a local browser capability nor arbitrary DevTools methods cross the Relay.
use crate::{
    engine::{Engine, background_runtime},
    relay_sharing::read_locked,
};
use serde_json::{Value, json};
use solar_relay_protocol::{BrowserAction, BrowserReply, MAX_ENVELOPE_BYTES};
use solar_tools::{BrowserFrame, BrowserInput, browser_failure_kind};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const EXPIRED: &str = "Remote browser control ended. Reopen the browser to continue.";
const DISABLED: &str = "Enable browser access for this Sprite and Relay on the host desktop first.";
const BUSY: &str = "Another session already controls the browser. Finish that session first.";
const IDLE: Duration = Duration::from_secs(90);
const CONFIRM: Duration = Duration::from_secs(60);

/// The authenticated mailbox supplies all of these fields, never the action.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Peer {
    pub relay: String,
    pub host: String,
    pub device: String,
    pub sprite: String,
}

struct Lease {
    peer: Peer,
    external: String,
    broker: Option<String>,
    engine: Weak<Engine>,
    cancel: CancellationToken,
    last: Instant,
    sequence: u64,
    approval: Option<String>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.cancel.cancel();
        // Revocation, reset and removal are synchronous, sometimes outside Tokio.
        if let Some(id) = self.broker.take()
            && let Some(engine) = self.engine.upgrade()
            && let Ok(runtime) = background_runtime()
        {
            let sprite = self.peer.sprite.clone();
            runtime.spawn(async move { engine.tools.browser_release(&sprite, &id).await });
        }
    }
}

struct Completion {
    peer: Peer,
    approval: String,
    released: Instant,
}

#[derive(Default)]
struct State {
    active: Option<Lease>,
    completed: Option<Completion>,
    // No persisted receipts or real browser state. Reject repeated open requests
    // even if a previous release arrived before a retransmission.
    opened: HashMap<String, i64>,
}

impl State {
    fn expire(&mut self) {
        if self
            .active
            .as_ref()
            .is_some_and(|s| s.last.elapsed() >= IDLE)
        {
            self.active = None;
        }
        if self
            .completed
            .as_ref()
            .is_some_and(|s| s.released.elapsed() >= CONFIRM)
        {
            self.completed = None;
        }
    }
    fn session(&mut self, peer: &Peer, external: &str) -> Result<&mut Lease, String> {
        self.active
            .as_mut()
            .filter(|s| &s.peer == peer && s.external == external)
            .ok_or_else(|| EXPIRED.into())
    }
}

/// Only one interactive lease can exist across local and remote clients.
#[derive(Default)]
pub(crate) struct RemoteBrowser {
    operation: tokio::sync::Mutex<()>,
    state: Mutex<State>,
}

impl RemoteBrowser {
    fn remove(&self, predicate: impl Fn(&Peer) -> bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.active.as_ref().is_some_and(|s| predicate(&s.peer)) {
            state.active = None;
        }
        if state.completed.as_ref().is_some_and(|s| predicate(&s.peer)) {
            state.completed = None;
        }
    }
    pub(crate) fn revoke(&self, relay: &str, sprite: &str) {
        self.remove(|p| p.relay == relay && p.sprite == sprite)
    }
    pub(crate) fn retain_peers(&self, relay: &str, peers: &[String]) {
        self.remove(|p| p.relay == relay && !peers.contains(&p.device))
    }
    pub(crate) fn clear(&self) {
        self.remove(|_| true)
    }
}

fn safe_error(error: String) -> String {
    if browser_failure_kind(&error).is_some()
        || matches!(
            error.as_str(),
            "Stop screen sharing before opening a Sprite’s browser."
                | "This Sprite has no open web page. Ask it to open a page with browser_open or browser_search first."
                | "The page changed. Check the new page before entering more information."
                | "This browser handoff is no longer pending."
                | "The user has control of this Sprite's browser. Wait for handback before using it again."
                | "The browser stopped responding. Reopen the page to continue."
                | "File access changed. Ask the Sprite to reopen this page in its protected browser."
        )
    {
        error
    } else {
        "The host couldn’t control this browser. Check the page on the desktop and reopen it."
            .into()
    }
}

fn encode_frame(frame: BrowserFrame) -> Result<Value, String> {
    let frame =
        serde_json::to_value(frame).map_err(|_| "Could not prepare the browser preview.")?;
    // Keep space for encryption, Base64, request ID and frame metadata.
    if frame["jpeg"]
        .as_str()
        .is_none_or(|s| s.is_empty() != (frame["paused"] == true) || s.len() > 4_194_304)
        || serde_json::to_vec(&frame).map_or(true, |bytes| bytes.len() > MAX_ENVELOPE_BYTES / 2)
    {
        return Err("The preview is too large for this Relay. Reopen the page on the host.".into());
    }
    Ok(frame)
}

impl Engine {
    fn browser_authorized<T>(
        &self,
        peer: &Peer,
        legacy: bool,
        action: impl FnOnce(&mut State) -> Result<T, String>,
    ) -> Result<T, String> {
        let _sharing = self.conversation_creation.lock().map_err(|_| DISABLED)?;
        self.ensure_running()?;
        if self.headless
            || !read_locked(self, &peer.relay, legacy)?.permits_browser(&peer.sprite, &peer.host)
        {
            return Err(DISABLED.into());
        }
        let mut state = self.remote_browser.state.lock().map_err(|_| EXPIRED)?;
        state.expire();
        action(&mut state)
    }

    pub(crate) fn approve_remote_browser(
        &self,
        peer: &Peer,
        legacy: bool,
        approval: &str,
    ) -> Result<(), String> {
        self.browser_authorized(peer, legacy, |state| {
            if !state
                .completed
                .as_ref()
                .is_some_and(|done| &done.peer == peer && done.approval == approval)
            {
                return Err(
                    "Finish the browser handoff on this device or on the Sprite’s desktop.".into(),
                );
            }
            state.completed = None;
            self.resolve_approval(approval, true)
        })
    }

    pub(crate) async fn remote_browser_action(
        self: &Arc<Self>,
        peer: &Peer,
        legacy: bool,
        request_id: &str,
        expires_at: i64,
        action: BrowserAction,
    ) -> Result<BrowserReply, String> {
        let _serial = self.remote_browser.operation.lock().await;
        let now = chrono::Utc::now().timestamp();
        if expires_at <= now || expires_at > now + 60 {
            return Err(EXPIRED.into());
        }
        let sprite = &peer.sprite;
        if let BrowserAction::Open { approval_id } = action {
            let external = Uuid::new_v4().to_string();
            let cancel = CancellationToken::new();
            self.browser_authorized(peer, legacy, |state| {
                state.opened.retain(|_, expiry| *expiry > now);
                if state.active.is_some() {
                    return Err(BUSY.into());
                }
                if state.opened.len() >= 256 || state.opened.contains_key(request_id) {
                    return Err(EXPIRED.into());
                }
                state.opened.insert(request_id.into(), expires_at);
                state.completed = None;
                state.active = Some(Lease {
                    peer: peer.clone(),
                    external: external.clone(),
                    broker: None,
                    engine: Arc::downgrade(self),
                    cancel: cancel.clone(),
                    last: Instant::now(),
                    sequence: 0,
                    approval: approval_id.clone(),
                });
                Ok(())
            })?;
            let takeover = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(EXPIRED.into()),
                result = self.take_over_browser_for(sprite, approval_id.as_deref()) => result,
            };
            let (broker, frame) = match takeover {
                Ok(t) => t.into_parts(),
                Err(error) => {
                    self.remote_browser.remove(|p| p == peer);
                    return Err(safe_error(error));
                }
            };
            // Recheck sharing after launch and encoding. Revoking access must
            // discard an in-flight preview and relinquish local control.
            let result = encode_frame(frame).and_then(|frame| {
                self.browser_authorized(peer, legacy, |state| {
                    let lease = state.session(peer, &external)?;
                    lease.broker = Some(broker.clone());
                    lease.last = Instant::now();
                    Ok(BrowserReply(json!({"lease":external,"frame":frame})))
                })
            });
            if result.is_err() {
                self.tools.browser_release(sprite, &broker).await;
                self.remote_browser.remove(|p| p == peer);
            }
            return result;
        }

        let releasing = matches!(action, BrowserAction::Release { .. });
        let mut previous_frame = None;
        let (external, input) = match action {
            BrowserAction::Input {
                lease,
                document_id,
                event,
                sequence,
            } => {
                let event = serde_json::from_value::<BrowserInput>(event)
                    .map_err(|_| "Invalid browser input.")?;
                (lease, Some((sequence, document_id, event)))
            }
            BrowserAction::Frame { lease, previous } => {
                previous_frame = previous;
                (lease, None)
            }
            BrowserAction::Release { lease } => (lease, None),
            BrowserAction::Open { .. } => unreachable!(),
        };
        let (broker, cancel) = self.browser_authorized(peer, legacy, |state| {
            let lease = state.session(peer, &external)?;
            if let Some((sequence, _, _)) = &input {
                if lease.sequence.checked_add(1) != Some(*sequence) {
                    return Err("Browser input was out of order. Reopen the preview.".into());
                }
                // Consume before dispatch. A transport or navigation failure must never replay keystrokes.
                lease.sequence = *sequence;
            }
            lease.last = Instant::now();
            Ok((lease.broker.clone().ok_or(EXPIRED)?, lease.cancel.clone()))
        })?;

        if releasing {
            self.tools.browser_release(sprite, &broker).await;
            self.browser_authorized(peer, legacy, |state| {
                let lease = state.session(peer, &external)?;
                lease.broker = None;
                state.completed = lease.approval.take().map(|approval| Completion {
                    peer: peer.clone(),
                    approval,
                    released: Instant::now(),
                });
                state.active = None;
                Ok(())
            })?;
            return Ok(BrowserReply(Value::Null));
        }
        let _operation = self.reset_operations.read().await;
        self.ensure_running()?;
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(EXPIRED.into()),
            result = async {
                if let Some((_, document, event)) = input {
                    self.tools.browser_input(sprite, &broker, &document, event).await.map_err(safe_error)
                } else {
                    let frame = self.tools.browser_frame(sprite, &broker).await.map_err(safe_error)?;
                    match frame.changed_since(previous_frame.as_deref()) {
                        Some(frame) => encode_frame(frame),
                        None => Ok(Value::Null),
                    }
                }
            } => result
        };
        self.browser_authorized(peer, legacy, |state| {
            state.session(peer, &external)?;
            result.map(BrowserReply)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_active_device_on_this_relay_retains_control() {
        let peer = Peer {
            relay: "work".into(),
            host: "desktop".into(),
            device: "phone".into(),
            sprite: "alpha".into(),
        };
        let cancel = CancellationToken::new();
        let browser = RemoteBrowser::default();
        let lease = || Lease {
            peer: peer.clone(),
            external: "external".into(),
            broker: None,
            engine: Weak::new(),
            cancel: cancel.clone(),
            last: Instant::now(),
            sequence: 0,
            approval: None,
        };
        browser.state.lock().unwrap().active = Some(lease());
        browser.retain_peers("home", &[]);
        browser.retain_peers("work", &["phone".to_owned()]);
        assert!(!cancel.is_cancelled());
        browser.retain_peers("work", &[]);
        assert!(cancel.is_cancelled());
        let mut state = browser.state.lock().unwrap();
        assert!(state.active.is_none());
        let mut old = lease();
        old.last = Instant::now() - IDLE;
        state.active = Some(old);
        state.expire();
        assert!(state.active.is_none());
    }

    #[test]
    fn browser_errors_do_not_forward_client_input_or_page_details() {
        let unknown = safe_error("Browser [navigation_dns] private.example".into());
        assert!(!unknown.contains("private.example"));
    }
}
