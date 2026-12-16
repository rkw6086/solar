use crate::{model::AttentionItem, relay_remote::RemoteSprite, validation::validate_id};
use serde::Serialize;
use solar_relay_protocol::RelayAttention;
use std::{collections::VecDeque, sync::Mutex};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use tauri::Manager;
use tauri::{AppHandle, Emitter, State, WebviewWindow};

const MAX_PENDING: usize = 64;
const MAX_SEEN: usize = 512;

#[derive(Clone, Serialize)]
pub(crate) struct PresentedAttention {
    #[serde(flatten)]
    pub(crate) item: AttentionItem,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) remote: Option<RemoteSprite>,
}

impl From<AttentionItem> for PresentedAttention {
    fn from(item: AttentionItem) -> Self {
        Self { item, remote: None }
    }
}

impl PresentedAttention {
    fn sender(&self) -> (Option<&str>, &str) {
        (
            self.remote.as_ref().map(|sprite| sprite.host_id.as_str()),
            &self.item.sprite_id,
        )
    }

    fn is_in_chat(&self, host: &str, conversation: &str) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|sprite| sprite.host_id == host)
            && self.item.conversation_id == conversation
    }
}

#[derive(Default)]
struct Inbox {
    items: Vec<PresentedAttention>,
    seen: VecDeque<String>,
    active_chat: Option<(String, String)>,
    revision: u64,
    #[cfg(any(target_os = "android", target_os = "ios"))]
    foreground: bool,
}

impl Inbox {
    fn presented(&self) -> Vec<PresentedAttention> {
        crate::model::grouped_notifications(&self.items, |notice| (notice.sender().0, &notice.item))
    }

    fn dismiss(&mut self, id: &str) {
        if let Some(current) = self.presented().into_iter().find(|n| n.item.id == id) {
            self.items
                .retain(|other| other.sender() != current.sender());
        }
    }

    fn receive(
        &mut self,
        relay_id: &str,
        host_id: &str,
        items: Vec<RelayAttention>,
        approvals: Option<Vec<String>>,
    ) -> bool {
        let mut changed = false;
        for notice in items.into_iter().take(MAX_PENDING) {
            let (prefix, kind) = match notice.kind.as_str() {
                "approval" => ("approval:", "approval"),
                "failed" => ("task:", "failed"),
                "message" => ("task:", "message"),
                _ => continue,
            };
            let Some(source_id) = notice.id.strip_prefix(prefix) else {
                continue;
            };
            if validate_id(source_id).is_err() || validate_id(&notice.conversation_id).is_err() {
                continue;
            }
            let Some(mut sprite) = RemoteSprite::from_attention(host_id, notice.sprite) else {
                continue;
            };
            sprite.set_relay(relay_id);
            let id = format!("relay:{host_id}:{}", notice.id);
            if self.seen.contains(&id) {
                continue;
            }
            self.seen.push_back(id.clone());
            if self.seen.len() > MAX_SEEN {
                self.seen.pop_front();
            }
            let notice = PresentedAttention {
                item: AttentionItem {
                    id,
                    sprite_id: sprite.sprite_id.clone(),
                    task_id: String::new(),
                    conversation_id: notice.conversation_id,
                    kind: kind.to_owned(),
                    title: notice
                        .title
                        .chars()
                        .filter(|ch| !ch.is_control())
                        .take(160)
                        .collect(),
                    created_at: notice.created_at.chars().take(40).collect(),
                },
                remote: Some(sprite),
            };
            if kind != "approval"
                && let Some(slot) = self.items.iter_mut().find(|old| {
                    old.item.kind != "approval"
                        && old.sender() == notice.sender()
                        && old.item.conversation_id == notice.item.conversation_id
                })
            {
                if notice.item.created_at >= slot.item.created_at {
                    *slot = notice;
                    changed = true;
                }
                continue;
            }
            let insert_at = if kind == "approval" {
                self.items
                    .iter()
                    .position(|entry| entry.item.kind != "approval")
                    .unwrap_or(self.items.len())
            } else {
                self.items.len()
            };
            self.items.insert(insert_at, notice);
            if self.items.len() > MAX_PENDING {
                let remove_at = self
                    .items
                    .iter()
                    .position(|entry| entry.item.kind != "approval")
                    .unwrap_or(0);
                self.items.remove(remove_at);
            }
            changed = true;
        }

        if let Some(approvals) = approvals {
            let prefix = format!("relay:{host_id}:approval:");
            let before = self.items.len();
            self.items.retain(|notice| {
                notice
                    .item
                    .id
                    .strip_prefix(&prefix)
                    .is_none_or(|id| approvals.iter().any(|approval| approval == id))
            });
            changed |= before != self.items.len();
        }
        changed
    }

    fn unseen(&mut self, visible: bool) -> Vec<PresentedAttention> {
        if visible && let Some((host, conversation)) = &self.active_chat {
            self.items
                .retain(|notice| !notice.is_in_chat(host, conversation));
        }
        let grouped = self.presented();
        self.items.retain(|notice| {
            !grouped.iter().any(|current| {
                current.sender() == notice.sender() && current.item.supersedes(&notice.item)
            })
        });
        grouped
    }
}

#[derive(Default)]
pub(crate) struct RemoteAttention(Mutex<Inbox>);

impl RemoteAttention {
    pub(crate) fn receive(
        &self,
        app: &AppHandle,
        relay_id: &str,
        host_id: &str,
        items: Vec<RelayAttention>,
        approvals: Option<Vec<String>>,
    ) {
        let Ok(mut inbox) = self.0.lock() else { return };
        let previous: std::collections::HashSet<_> = inbox
            .items
            .iter()
            .map(|notice| notice.item.id.clone())
            .collect();
        let changed = inbox.receive(relay_id, host_id, items, approvals);
        let fresh: Vec<_> = inbox
            .items
            .iter()
            .filter(|notice| !previous.contains(&notice.item.id))
            .cloned()
            .collect();
        #[cfg(target_os = "android")]
        let foreground = inbox.foreground;
        #[cfg(target_os = "android")]
        let alerts = inbox
            .unseen(foreground)
            .into_iter()
            .filter(|notice| !previous.contains(&notice.item.id))
            .collect();
        drop(inbox);
        if changed {
            if !fresh.is_empty() {
                let _ = app.emit_to("main", "solar://thread-attention", &fresh);
            }
            self.refresh(app);
            #[cfg(target_os = "android")]
            crate::android_notifications::post(app, foreground, alerts);
        }
    }

    pub(crate) fn unseen(&self, app: &AppHandle) -> Vec<PresentedAttention> {
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let visible = app.get_webview_window("main").is_some_and(|window| {
            window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true)
        });
        // Android reports every native window as invisible. Use actual app
        // lifecycle events on phones so viewed chats consume their notices.
        #[cfg(any(target_os = "android", target_os = "ios"))]
        let visible = self.0.lock().is_ok_and(|inbox| inbox.foreground);
        let (items, consumed) = self.0.lock().map_or_else(
            |_| (Vec::new(), false),
            |mut inbox| {
                let before = inbox.items.len();
                let items = inbox.unseen(visible);
                let consumed = inbox.items.len() != before;
                (items, consumed)
            },
        );
        if consumed {
            let _ = app.emit_to("main", "solar://relay-attention", &items);
        }
        items
    }

    #[cfg(any(feature = "desktop", target_os = "android"))]
    pub(crate) fn item(&self, id: &str) -> Option<PresentedAttention> {
        self.0
            .lock()
            .ok()?
            .presented()
            .into_iter()
            .find(|notice| notice.item.id == id)
    }

    pub(crate) fn dismiss(&self, app: &AppHandle, id: &str) {
        if let Ok(mut inbox) = self.0.lock() {
            inbox.dismiss(id);
        }
        self.refresh(app);
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    pub(crate) fn set_foreground(&self, app: &AppHandle, foreground: bool) {
        if let Ok(mut inbox) = self.0.lock() {
            inbox.foreground = foreground;
        }
        self.refresh(app);
    }

    pub(crate) fn retain_hosts(&self, app: &AppHandle, relay_id: &str, hosts: &[String]) {
        let changed = self.0.lock().is_ok_and(|mut inbox| {
            let before = inbox.items.len();
            inbox.items.retain(|notice| {
                notice.remote.as_ref().is_some_and(|sprite| {
                    sprite.relay_id != relay_id || hosts.contains(&sprite.host_id)
                })
            });
            before != inbox.items.len()
        });
        if changed {
            self.refresh(app);
        }
    }

    fn refresh(&self, app: &AppHandle) {
        let _ = app.emit_to("main", "solar://relay-attention", self.unseen(app));
        #[cfg(target_os = "android")]
        crate::relay_remote::widgets::refresh(app);
        #[cfg(feature = "desktop")]
        crate::desktop_attention::refresh(app);
    }
}

#[cfg(all(feature = "relay-mobile", not(feature = "desktop")))]
#[tauri::command]
pub(crate) fn dismiss_remote_attention(
    app: AppHandle,
    window: WebviewWindow,
    remote: State<'_, RemoteAttention>,
    id: String,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Open Solar to dismiss notifications.".into());
    }
    remote.dismiss(&app, &id);
    Ok(())
}

#[tauri::command]
pub(crate) fn get_remote_attention(
    app: AppHandle,
    window: WebviewWindow,
    remote: State<'_, RemoteAttention>,
) -> Result<Vec<PresentedAttention>, String> {
    if window.label() != "main" {
        return Err("Open Solar’s main window to view Relay notifications.".into());
    }
    Ok(remote.unseen(&app))
}

#[tauri::command]
pub(crate) fn set_active_remote_chat(
    app: AppHandle,
    window: WebviewWindow,
    remote: State<'_, RemoteAttention>,
    host_id: Option<String>,
    conversation_id: Option<String>,
    revision: u64,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Open Solar’s main window to view a remote chat.".into());
    }
    let current = host_id.zip(conversation_id);
    if let Some((host, conversation)) = current.as_ref() {
        validate_id(host)?;
        validate_id(conversation)?;
    }
    {
        let mut inbox = remote
            .0
            .lock()
            .map_err(|_| "Relay notifications are unavailable.")?;
        if revision <= inbox.revision {
            return Ok(());
        }
        inbox.revision = revision;
        inbox.active_chat = current;
    }
    remote.refresh(&app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use solar_relay_protocol::HostedSprite;

    fn notice(id: &str, kind: &str) -> RelayAttention {
        RelayAttention {
            id: id.into(),
            sprite: HostedSprite {
                id: "sprite".into(),
                name: "Example Sprite".into(),
                role: "Research".into(),
                color: "#ab9874".into(),
                avatar_seed: "sprite".into(),
            },
            conversation_id: "thread".into(),
            kind: kind.into(),
            title: "An update".into(),
            created_at: "2026-12-06T00:00:00Z".into(),
        }
    }

    #[test]
    fn relay_notifications_are_deduplicated_and_seen_only_on_the_matching_host() {
        let mut inbox = Inbox {
            active_chat: Some(("first".into(), "thread".into())),
            ..Inbox::default()
        };
        for host in ["first", "second"] {
            assert!(inbox.receive("relay", host, vec![notice("task:dup", "message")], None));
        }
        assert_eq!(inbox.unseen(false).len(), 2);
        let visible = inbox.unseen(true);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].item.id, "relay:second:task:dup");
        assert!(!inbox.receive("relay", "first", vec![notice("task:dup", "message")], None));
        assert_eq!(inbox.unseen(false).len(), 1);
    }

    #[test]
    fn replacing_and_dismissing_remote_updates_respects_the_host_and_sender() {
        let mut inbox = Inbox::default();
        let mut reply = notice("task:next", "message");
        reply.conversation_id = "different".into();
        for host in ["a", "b"] {
            inbox.receive(
                "relay",
                host,
                vec![notice("task:first", "message"), reply.clone()],
                None,
            );
        }
        inbox.dismiss("relay:a:task:first");
        let current = inbox.unseen(false);
        assert_eq!(current.len(), 2);
        assert_eq!(current[0].item.id, "relay:a:task:next");
        inbox.dismiss(&current[0].item.id);
        assert_eq!(inbox.unseen(false).len(), 1);
        assert_eq!(inbox.items[0].item.id, "relay:b:task:next");
    }

    #[test]
    fn relay_notifications_clear_only_resolved_approvals_for_the_reporting_host() {
        let mut inbox = Inbox::default();
        for host in ["first", "second"] {
            assert!(inbox.receive(
                "relay",
                host,
                vec![
                    notice("approval:pending", "approval"),
                    notice("task:done", "message")
                ],
                Some(vec!["pending".into()])
            ));
        }
        assert!(inbox.receive("relay", "first", Vec::new(), Some(Vec::new())));
        let remaining = inbox.unseen(false);
        assert_eq!(remaining.len(), 2);
        assert_eq!(remaining[1].item.id, "relay:first:task:done");
        assert_eq!(remaining[0].item.id, "relay:second:approval:pending");
        assert!(!inbox.receive(
            "relay",
            "first",
            vec![notice("preview:ignored", "message")],
            None
        ));
    }
}
