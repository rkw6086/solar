//! Project the authenticated companion directory into Android's launcher cache.
//! Nothing in the cache authorizes traffic or includes message/approval contents.
use super::RemoteSprite;
use crate::{relay_connections::ConnectedRelay, remote_attention::PresentedAttention};
use serde::Serialize;
use solar_relay_protocol::Roster;
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

#[cfg(target_os = "android")]
pub(crate) use delivery::refresh;
#[cfg(target_os = "android")]
pub(super) use delivery::{Feed, start};

#[derive(Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
struct WidgetSprite {
    host_id: String,
    sprite_id: String,
    name: String,
    color: String,
    identity: String,
    source: String,
    online: bool,
    busy: bool,
    attention: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread_id: Option<String>,
}

type Working = HashMap<(String, String, String), Instant>;

fn project(
    sprites: Vec<RemoteSprite>,
    notices: &[PresentedAttention],
    working: &Working,
) -> Vec<WidgetSprite> {
    sprites
        .into_iter()
        .filter(|s| s.kind.is_none())
        .map(|sprite| {
            // Inbox order puts approvals first. Hosts are already scoped to a Relay.
            let thread_id = notices
                .iter()
                .find(|n| {
                    n.item.sprite_id == sprite.sprite_id
                        && n.remote
                            .as_ref()
                            .is_some_and(|origin| origin.host_id == sprite.host_id)
                })
                .map(|n| n.item.conversation_id.clone());
            let busy = sprite.online
                && working
                    .keys()
                    .any(|(host, id, _)| host == &sprite.host_id && id == &sprite.sprite_id);
            let source = match sprite.host_name {
                Some(host) => format!("{host} · {}", sprite.relay_name),
                None => sprite.relay_name,
            };
            WidgetSprite {
                identity: sprite
                    .avatar_seed
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| sprite.sprite_id.clone()),
                host_id: sprite.host_id,
                sprite_id: sprite.sprite_id,
                name: sprite.name,
                color: sprite.color,
                source,
                online: sprite.online,
                busy,
                attention: thread_id.is_some(),
                thread_id,
            }
        })
        .collect()
}

/// Preserve cached avatars during offline startup only for a verified, still
/// enrolled device. If both roster formats exist, honor revocations in either.
pub(super) fn cached_hosts(connection: &ConnectedRelay) -> HashSet<String> {
    let mut pending: Option<HashSet<String>> = None;
    let me = connection.relay.identity.public();
    for name in ["roster-v2.json", "roster.json"] {
        let path = connection.data.join(name);
        if !path.exists() {
            continue;
        }
        let Ok(roster) = solar_relay_client::read_local_record::<Roster>(&path) else {
            return HashSet::new();
        };
        if roster
            .verify(&connection.trust.owner, &connection.trust.audience)
            .is_err()
            || roster.active_device(&me.id) != Some(me)
        {
            return HashSet::new();
        }
        let current: HashSet<_> = std::iter::once(&roster.owner)
            .chain(roster.active_members().map(|m| &m.device))
            .filter(|device| device.id != me.id)
            .map(|device| device.id.clone())
            .collect();
        match &mut pending {
            None => pending = Some(current),
            Some(ids) => ids.retain(|id| current.contains(id)),
        }
    }
    pending.unwrap_or_default()
}

#[cfg(target_os = "android")]
mod delivery {
    use super::{WidgetSprite, Working, project};
    use crate::{
        android_notifications,
        relay_remote::{RelayRemote, RemoteHistory, qualified_host, sprite_directory},
        remote_attention::RemoteAttention,
    };
    use serde::Serialize;
    use std::{
        sync::Mutex,
        time::{Duration, Instant},
    };
    use tauri::{AppHandle, Manager};
    use tokio::sync::Notify;

    #[derive(Default)]
    pub(crate) struct Feed {
        wake: Notify,
        working: Mutex<Working>,
    }

    impl Feed {
        // Reuse task snapshots the companion already reads. A chat that closes
        // mid-run must not leave a permanently busy widget.
        pub(crate) fn observe_tasks(&self, host: &str, sprite: &str, history: &RemoteHistory) {
            let Ok(mut working) = self.working.lock() else {
                return;
            };
            let key = (
                host.to_owned(),
                sprite.to_owned(),
                history.conversation_id.clone(),
            );
            let busy = history.tasks.iter().any(|task| {
                task.sprite_id == sprite
                    && matches!(
                        task.status.as_str(),
                        "queued" | "running" | "working" | "waiting" | "awaiting_approval"
                    )
            });
            let changed = if busy {
                working
                    .insert(key, Instant::now() + Duration::from_secs(60))
                    .is_none()
            } else {
                working.remove(&key).is_some()
            };
            if changed {
                self.wake.notify_one();
            }
        }
    }

    #[derive(Serialize, PartialEq, Eq)]
    #[serde(rename_all = "camelCase")]
    struct Directory {
        sprites: Vec<WidgetSprite>,
        offline_hosts: Vec<String>,
    }

    pub(crate) fn refresh(app: &AppHandle) {
        if let Some(remote) = app.try_state::<RelayRemote>() {
            remote.0.widgets.wake.notify_one();
        }
    }

    pub(crate) fn start(app: AppHandle, remote: RelayRemote) {
        tauri::async_runtime::spawn(async move {
            let feed = &remote.0.widgets;
            let mut sent = None;
            loop {
                // Serialize writes, coalesce discovery bursts and only wake for
                // changed state or the next online/busy expiry. No widget polling.
                tokio::time::sleep(Duration::from_millis(180)).await;
                let mut offline_hosts = Vec::new();
                let mut expiry = None;
                let sprites = {
                    let sessions = remote.0.sessions.read().await;
                    for (relay, running) in sessions.iter() {
                        let (pending, deadline) = running.session.widget_availability();
                        offline_hosts.extend(pending.iter().map(|id| qualified_host(relay, id)));
                        expiry = expiry.into_iter().chain(deadline).min();
                    }
                    sprite_directory(&sessions)
                };
                offline_hosts.sort_unstable();
                let notices = app.state::<RemoteAttention>().unseen(&app);
                let Ok(sprites) = feed.working.lock().map(|mut working| {
                    let now = Instant::now();
                    working.retain(|_, deadline| *deadline > now);
                    expiry = expiry.into_iter().chain(working.values().copied()).min();
                    project(sprites, &notices, &working)
                }) else {
                    return;
                };
                let directory = Directory {
                    sprites,
                    offline_hosts,
                };
                if sent.as_ref() != Some(&directory)
                    && android_notifications::call::<()>(&app, "syncWidgets", &directory)
                        .await
                        .is_ok()
                {
                    sent = Some(directory);
                }
                match expiry {
                    Some(deadline) => {
                        let _ =
                            tokio::time::timeout_at(deadline.into(), feed.wake.notified()).await;
                    }
                    None => feed.wake.notified().await,
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::AttentionItem, relay_connections::RelayConnections};
    use solar_relay_client::{Relay, Trust, write_local_record};
    use solar_relay_protocol::{HostedSprite, Identity, Role};

    fn sprite(host: &str) -> RemoteSprite {
        let mut sprite = RemoteSprite::from_attention(
            host,
            HostedSprite {
                id: "sprite".into(),
                name: "Nova".into(),
                role: "Private role".into(),
                color: "#326def".into(),
                avatar_seed: "new-face".into(),
            },
        )
        .unwrap();
        sprite.set_relay("https://relay.example.test");
        sprite
    }

    #[test]
    fn widget_faces_belong_to_one_host_and_never_include_chat_content() {
        let first = sprite("first");
        let mut second = sprite("second");
        second.avatar_seed = None;
        let mut team = first.clone();
        team.kind = Some("team");
        let entries = vec![first.clone(), second, team];
        let notice = PresentedAttention {
            item: AttentionItem {
                id: "task:one".into(),
                sprite_id: "sprite".into(),
                conversation_id: "child".into(),
                task_id: String::new(),
                kind: "message".into(),
                title: "Private text".into(),
                created_at: String::new(),
            },
            remote: Some(first),
        };
        let tasks = Working::from([(
            ("second".into(), "sprite".into(), "main".into()),
            Instant::now(),
        )]);
        let rows = project(entries.clone(), &[notice], &tasks);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].identity, "new-face");
        assert!(rows[0].attention && !rows[0].busy);
        assert_eq!(rows[0].thread_id.as_deref(), Some("child"));
        assert_eq!(rows[1].identity, "sprite");
        assert!(!rows[1].attention && rows[1].busy);
        let payload = serde_json::to_value(rows).unwrap();
        assert_eq!(payload[0]["threadId"], "child");
        assert!(payload[1].get("threadId").is_none());
        assert!(!payload.to_string().contains("Private"));
        let cleared = project(entries, &[], &Working::new());
        assert!(
            cleared
                .iter()
                .all(|s| !s.attention && !s.busy && s.thread_id.is_none())
        );
    }

    #[tokio::test]
    async fn offline_cache_drops_unverified_and_revoked_peers() {
        let folder = tempfile::tempdir().unwrap();
        let owner = Identity::generate(Role::Owner);
        let peer = Identity::generate(Role::Client);
        let trust = Trust {
            owner: owner.public().clone(),
            audience: "https://relay.example.test".into(),
        };
        let relay = Relay::new(owner, trust.audience.clone(), None, false).unwrap();
        let connection = RelayConnections::new(folder.path().into())
            .fixture_connection(relay, trust)
            .await;
        let roster = |active, revision| Roster {
            owner: connection.trust.owner.clone(),
            members: vec![
                connection
                    .relay
                    .identity
                    .membership(
                        peer.public().clone(),
                        active,
                        revision,
                        &connection.trust.audience,
                    )
                    .unwrap(),
            ],
        };
        let current = connection.data.join("roster-v2.json");
        write_local_record(&current, &roster(true, 1)).unwrap();
        assert_eq!(
            cached_hosts(&connection),
            HashSet::from([peer.public().id.clone()])
        );
        write_local_record(&connection.data.join("roster.json"), &roster(false, 2)).unwrap();
        assert!(cached_hosts(&connection).is_empty());
        std::fs::write(current, b"{}").unwrap();
        assert!(cached_hosts(&connection).is_empty());
    }
}
