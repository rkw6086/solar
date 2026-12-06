use super::RemoteSprite;
use crate::{relay_connections::ConnectedRelay, relay_host::RelayHost};
use serde_json::Value;
use solar_relay_client::{
    RelayStatus, active_device,
    journal::{Journal, Receipt},
};
use solar_relay_protocol::{
    DISCOVERY_TTL_SECS, Envelope, HostedSprite, Payload, PublicDevice, Role, Roster,
};
use std::{
    collections::HashMap,
    fs::File,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{RwLock, oneshot};

pub(super) type Notify = Arc<dyn Fn(&str, Option<&str>) + Send + Sync>;

const PROBE_INTERVAL: Duration = Duration::from_secs(20);
const OFFLINE_PROBE_INTERVAL: Duration = Duration::from_secs(120);
const ACTIVE_FOR: Duration = Duration::from_secs(50);
const MAX_PENDING: usize = 128;
const MAX_SPRITES_PER_HOST: usize = 128;

struct Pending {
    sender: String,
    reply: oneshot::Sender<Payload>,
}

struct PendingRequest<'a> {
    pending: &'a Mutex<HashMap<String, Pending>>,
    id: &'a str,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(self.id);
        }
    }
}

struct Inventory {
    sprites: Vec<RemoteSprite>,
    checked_at: Instant,
}

pub(super) struct Session {
    pub(super) connection: ConnectedRelay,
    _inbox_lock: File,
    reachable: AtomicBool,
    roster: RwLock<Option<Roster>>,
    inventory: Mutex<HashMap<String, Inventory>>,
    probes: Mutex<HashMap<String, Instant>>,
    pending: Mutex<HashMap<String, Pending>>,
}

impl Session {
    pub(super) fn open(connection: ConnectedRelay) -> Result<(Arc<Self>, Journal), String> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(connection.data.join("mailbox.lock"))
            .map_err(|_| "Solar could not open the private Relay inbox lock.")?;
        lock.try_lock()
            .map_err(|_| "Another Solar instance is using this Relay inbox.")?;
        let journal = Journal::open(&connection.data.join("mailbox.sqlite3"))
            .map_err(|_| "Solar could not open the private Relay inbox.")?;
        Ok((
            Arc::new(Self {
                connection,
                _inbox_lock: lock,
                reachable: AtomicBool::new(false),
                roster: RwLock::new(None),
                inventory: Mutex::new(HashMap::new()),
                probes: Mutex::new(HashMap::new()),
                pending: Mutex::new(HashMap::new()),
            }),
            journal,
        ))
    }

    pub(super) fn sprites(&self) -> Vec<RemoteSprite> {
        if !self.connection.is_current() {
            return Vec::new();
        }
        let Ok(inventory) = self.inventory.lock() else {
            return Vec::new();
        };
        let reachable = self.reachable.load(Ordering::Acquire);
        let mut result = Vec::new();
        for host in inventory.values() {
            let online = reachable && host.checked_at.elapsed() < ACTIVE_FOR;
            result.extend(host.sprites.iter().cloned().map(|mut sprite| {
                sprite.online = online;
                sprite
            }));
        }
        result.sort_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then_with(|| left.host_id.cmp(&right.host_id))
                .then_with(|| left.sprite_id.cmp(&right.sprite_id))
        });
        result
    }

    pub(super) async fn target(
        &self,
        host_id: &str,
        sprite_id: &str,
    ) -> Result<PublicDevice, String> {
        self.require_current()?;
        if !self.reachable.load(Ordering::Acquire) {
            return Err("Solar cannot reach Relay right now.".into());
        }
        let roster = self.roster.read().await;
        let peer = roster
            .as_ref()
            .and_then(|roster| active_device(roster, host_id))
            .ok_or("This host is no longer paired with Solar Relay.")?;
        let inventory = self
            .inventory
            .lock()
            .map_err(|_| "The remote Sprite list is unavailable.")?;
        let shared = inventory.get(host_id).filter(|host| {
            host.sprites
                .iter()
                .any(|sprite| sprite.sprite_id == sprite_id)
        });
        let Some(shared) = shared else {
            return Err("This Sprite is unavailable or is no longer shared by its host.".into());
        };
        if shared.checked_at.elapsed() >= ACTIVE_FOR {
            return Err("The Sprite’s host is offline.".into());
        }
        Ok(peer.clone())
    }

    pub(super) fn set_reachable(&self, notify: &Notify, value: bool) {
        if self.reachable.swap(value, Ordering::AcqRel) != value {
            notify("", None);
        }
    }

    pub(super) fn retire(&self, notify: &Notify) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.clear();
        }
        self.set_reachable(notify, false);
    }

    pub(super) async fn clear_cached_peers(&self, notify: &Notify) {
        *self.roster.write().await = None;
        if let Ok(mut inventory) = self.inventory.lock() {
            inventory.clear();
        }
        if let Ok(mut probes) = self.probes.lock() {
            probes.clear();
        }
        self.retire(notify);
        notify("", None);
    }

    fn require_current(&self) -> Result<(), String> {
        if !self.connection.is_current() {
            return Err("The Solar Relay connection changed. Reopen the remote Sprite.".into());
        }
        Ok(())
    }

    pub(super) async fn call(
        &self,
        to: &PublicDevice,
        request: Payload,
        wait: Duration,
    ) -> Result<Payload, String> {
        let envelope = self.seal(to, &request)?;
        let (sender, receiver) = oneshot::channel();
        {
            let mut pending = self
                .pending
                .lock()
                .map_err(|_| "The Relay request queue is unavailable.")?;
            if pending.len() >= MAX_PENDING {
                return Err("Solar has too many Relay requests in progress.".into());
            }
            pending.insert(
                envelope.id.clone(),
                Pending {
                    sender: to.id.clone(),
                    reply: sender,
                },
            );
        }
        let _registration = PendingRequest {
            pending: &self.pending,
            id: &envelope.id,
        };
        let reply = tokio::time::timeout(wait, async {
            self.post(&envelope).await?;
            receiver.await.map_err(|_| "The Relay request ended before the Sprite replied.".to_owned())
        }).await.map_err(|_| "The remote Sprite did not respond. Refresh its history before retrying a message or action.")??;
        self.require_current()?;
        Ok(reply)
    }

    pub(super) async fn send(&self, to: &PublicDevice, payload: Payload) -> Result<(), String> {
        let envelope = self.seal(to, &payload)?;
        self.post(&envelope).await
    }

    fn seal(&self, peer: &PublicDevice, payload: &Payload) -> Result<Envelope, String> {
        let relay = &self.connection.relay;
        relay
            .identity
            .seal(peer, &relay.audience, payload)
            .map_err(|error| error.to_string())
    }

    async fn post(&self, envelope: &Envelope) -> Result<(), String> {
        self.require_current()?;
        let relay = &self.connection.relay;
        // Retransmit the same envelope UUID after a lost response. Relay deduplicates it.
        match relay.post("/v1/messages", envelope).await {
            Err(error)
                if error
                    .downcast_ref::<RelayStatus>()
                    .is_none_or(|status| status.0.is_server_error()) =>
            {
                self.require_current()?;
                relay
                    .post("/v1/messages", envelope)
                    .await
                    .map_err(|error| error.to_string())
            }
            result => result.map_err(|error| error.to_string()),
        }
    }

    pub(super) async fn sync(
        self: &Arc<Self>,
        notify: &Notify,
        host: &RelayHost,
        journal: &mut Journal,
    ) -> anyhow::Result<()> {
        let relay = &self.connection.relay;
        let roster = relay
            .roster(&self.connection.data, &self.connection.trust)
            .await?;
        self.update_roster(notify, &roster).await;
        let reconnected = !self.reachable.load(Ordering::Acquire);
        self.set_reachable(notify, true);
        self.probe_peers(notify, &roster);
        journal.remove_expired(chrono::Utc::now().timestamp())?;
        self.flush(journal, &roster).await?;
        for envelope in relay.inbox().await? {
            self.require_current().map_err(anyhow::Error::msg)?;
            let sender = active_device(&roster, &envelope.from)
                .filter(|peer| peer.id != relay.identity.public().id);
            if let Some(sender) = sender
                && let Ok(payload) = relay.identity.open(&envelope, sender, &relay.audience)
            {
                self.receive(notify, host, journal, &envelope, sender, payload)
                    .await?;
            }
            relay.ack(&envelope.id).await?;
        }
        self.flush(journal, &roster).await?;
        let update = host.updates().ok().flatten().or_else(|| {
            reconnected.then(|| Payload::HostActivity {
                sprite_ids: Vec::new(),
            })
        });
        if let Some(update) = update {
            for peer in
                peers(&roster, &relay.identity.public().id).filter(|peer| peer.role != Role::Sprite)
            {
                if let Ok(envelope) = self.seal(peer, &update) {
                    // These are refresh hints. Durable replies have already been flushed.
                    if let Err(error) = relay.post("/v1/messages", &envelope).await
                        && error
                            .downcast_ref::<RelayStatus>()
                            .is_none_or(|status| status.0.is_server_error())
                    {
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    async fn update_roster(&self, notify: &Notify, roster: &Roster) {
        *self.roster.write().await = Some(roster.clone());
        if let Ok(mut probes) = self.probes.lock() {
            probes.retain(|id, _| active_device(roster, id).is_some());
        }
        if let Ok(mut inventory) = self.inventory.lock() {
            let count = inventory.len();
            inventory.retain(|id, _| active_device(roster, id).is_some());
            if inventory.len() != count {
                notify("", None);
            }
        }
    }

    async fn receive(
        &self,
        notify: &Notify,
        host: &RelayHost,
        journal: &mut Journal,
        envelope: &Envelope,
        sender: &PublicDevice,
        payload: Payload,
    ) -> anyhow::Result<()> {
        if let Some(id) = payload.response_to() {
            if let Ok(mut pending) = self.pending.lock()
                && pending
                    .get(id)
                    .is_some_and(|request| request.sender == sender.id)
                && let Some(request) = pending.remove(id)
            {
                let _ = request.reply.send(payload);
            }
            return Ok(());
        }
        match payload {
            Payload::Discover { .. } | Payload::ForSprite { .. } if sender.role != Role::Sprite => {
                let relay = &self.connection.relay;
                let durable = match &payload {
                    Payload::Discover { .. } => false,
                    Payload::ForSprite { payload, .. } => !matches!(
                        payload.as_ref(),
                        Payload::Ping
                            | Payload::Status { .. }
                            | Payload::Threads { .. }
                            | Payload::AttachmentRequest { .. }
                    ),
                    _ => true,
                };
                let receipt = durable.then(|| journal.receive(envelope)).transpose()?;
                let reply = match receipt {
                    Some(Receipt::Complete) => return Ok(()),
                    Some(Receipt::Uncertain) => Some(request_error(
                        &envelope.id,
                        "The host could not confirm the previous request. Refresh the Sprite before retrying.",
                    )),
                    None | Some(Receipt::New) => match host
                        .handle(relay, sender, &envelope.id, payload, journal)
                        .await
                    {
                        Ok(reply) => reply,
                        Err(error) => Some(request_error(&envelope.id, &error)),
                    },
                };
                let reply = match reply {
                    Some(reply) => Some(
                        relay
                            .identity
                            .seal(sender, &relay.audience, &reply)
                            .or_else(|_| {
                                relay.identity.seal(
                                    sender,
                                    &relay.audience,
                                    &request_error(
                                        &envelope.id,
                                        "The reply is too large. Request a smaller history page.",
                                    ),
                                )
                            })?,
                    ),
                    None => None,
                };
                if durable {
                    journal.complete(&envelope.id, reply.as_ref())?;
                } else if let Some(reply) = reply {
                    // Read-only requests can be repeated without recording a receipt.
                    let _ = relay.post("/v1/messages", &reply).await;
                }
            }
            Payload::HostActivity { sprite_ids } if sender.role != Role::Sprite => {
                if sprite_ids.is_empty() {
                    if let Ok(mut probes) = self.probes.lock() {
                        probes.remove(&sender.id);
                    }
                    notify(&sender.id, None);
                }
                if let Ok(inventory) = self.inventory.lock()
                    && let Some(host) = inventory.get(&sender.id)
                {
                    for sprite in host.sprites.iter().filter(|sprite| {
                        sprite_ids
                            .iter()
                            .take(MAX_SPRITES_PER_HOST)
                            .any(|id| id == &sprite.sprite_id)
                    }) {
                        notify(&sender.id, Some(&sprite.sprite_id));
                    }
                }
            }
            Payload::State { details, .. }
                if sender.role == Role::Sprite && details["kind"] == "activity" =>
            {
                notify(&sender.id, None);
            }
            _ => {}
        }
        Ok(())
    }

    async fn flush(&self, journal: &mut Journal, roster: &Roster) -> anyhow::Result<()> {
        let relay = &self.connection.relay;
        let mut after = 0;
        for _ in 0..32 {
            let Some((rowid, envelope)) = journal.pending_after(after)? else {
                break;
            };
            after = rowid;
            if active_device(roster, &envelope.to).is_some()
                && let Err(error) = relay.post("/v1/messages", &envelope).await
            {
                if error
                    .downcast_ref::<RelayStatus>()
                    .is_some_and(|status| status.0 == reqwest::StatusCode::INSUFFICIENT_STORAGE)
                {
                    continue;
                }
                return Err(error);
            }
            journal.sent(&envelope.id)?;
        }
        Ok(())
    }

    fn probe_peers(self: &Arc<Self>, notify: &Notify, roster: &Roster) {
        let Ok(mut probes) = self.probes.lock() else {
            return;
        };
        let now = Instant::now();
        for peer in peers(roster, &self.connection.relay.identity.public().id)
            .filter(|peer| probes.get(&peer.id).is_none_or(|next| *next <= now))
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
        {
            let next = now + PROBE_INTERVAL;
            probes.insert(peer.id.clone(), next);
            let session = self.clone();
            let notify = notify.clone();
            tokio::spawn(async move {
                let request = if peer.role == Role::Sprite {
                    Payload::Status {
                        conversation_id: None,
                        before: None,
                        limit: Some(1),
                    }
                } else {
                    Payload::Discover {
                        expires_at: chrono::Utc::now().timestamp() + DISCOVERY_TTL_SECS,
                    }
                };
                if let Ok(reply) = session.call(&peer, request, Duration::from_secs(18)).await {
                    session.record_inventory(&notify, &peer, reply).await;
                } else if let Ok(mut probes) = session.probes.lock()
                    && probes.get(&peer.id) == Some(&next)
                {
                    probes.insert(peer.id, Instant::now() + OFFLINE_PROBE_INTERVAL);
                }
            });
        }
    }

    async fn record_inventory(&self, notify: &Notify, peer: &PublicDevice, reply: Payload) {
        let sprites: Vec<RemoteSprite> = match reply {
            Payload::HostInventory {
                host_name, sprites, ..
            } if peer.role != Role::Sprite => {
                let host_name = display_text(&host_name, 80, "Solar desktop");
                sprites
                    .into_iter()
                    .take(MAX_SPRITES_PER_HOST)
                    .filter_map(|sprite| display_sprite(&peer.id, Some(&host_name), sprite))
                    .collect()
            }
            Payload::State { name, details, .. }
                if peer.role == Role::Sprite && details["kind"] == "status" =>
            {
                let Some(id) = member_string(&details, "spriteId") else {
                    return;
                };
                display_sprite(
                    &peer.id,
                    None,
                    HostedSprite {
                        id: id.to_owned(),
                        name,
                        role: member_string(&details, "role")
                            .unwrap_or("Assistant")
                            .to_owned(),
                        color: member_string(&details, "color")
                            .unwrap_or("#86a5d7")
                            .to_owned(),
                        avatar_seed: member_string(&details, "avatarSeed")
                            .unwrap_or(id)
                            .to_owned(),
                    },
                )
                .into_iter()
                .collect()
            }
            _ => return,
        };
        let roster = self.roster.read().await;
        if roster
            .as_ref()
            .and_then(|roster| active_device(roster, &peer.id))
            != Some(peer)
        {
            return;
        }
        let Ok(mut inventory) = self.inventory.lock() else {
            return;
        };
        let changed = inventory.get(&peer.id).is_none_or(|previous| {
            previous.sprites != sprites || previous.checked_at.elapsed() >= ACTIVE_FOR
        });
        inventory.insert(
            peer.id.clone(),
            Inventory {
                sprites,
                checked_at: Instant::now(),
            },
        );
        if changed {
            notify(&peer.id, None);
        }
    }
}

fn peers<'a>(roster: &'a Roster, me: &'a str) -> impl Iterator<Item = &'a PublicDevice> {
    std::iter::once(&roster.owner)
        .chain(
            roster
                .members
                .iter()
                .filter(|member| member.active)
                .map(|member| &member.device),
        )
        .filter(move |peer| peer.id != me)
}

fn request_error(id: &str, error: &str) -> Payload {
    Payload::ChatResult {
        request_id: id.to_owned(),
        conversation_id: None,
        text: String::new(),
        error: Some(error.to_owned()),
    }
}

fn member_string<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value.get(field)?.as_str()
}

fn display_text(value: &str, max: usize, default: &str) -> String {
    let value: String = value
        .chars()
        .filter(|ch| !ch.is_control())
        .take(max)
        .collect();
    if value.trim().is_empty() {
        default.to_owned()
    } else {
        value
    }
}

fn display_sprite(
    host_id: &str,
    host_name: Option<&str>,
    sprite: HostedSprite,
) -> Option<RemoteSprite> {
    crate::engine::validate_id(&sprite.id).ok()?;
    let color = if sprite.color.len() == 7
        && sprite.color.starts_with('#')
        && sprite.color.as_bytes()[1..]
            .iter()
            .all(u8::is_ascii_hexdigit)
    {
        sprite.color
    } else {
        "#86a5d7".to_owned()
    };
    Some(RemoteSprite {
        host_id: host_id.to_owned(),
        sprite_id: sprite.id.clone(),
        name: display_text(&sprite.name, 80, "Remote Sprite"),
        role: display_text(&sprite.role, 80, "Assistant"),
        avatar_seed: Some(display_text(&sprite.avatar_seed, 120, &sprite.id)),
        color,
        host_name: host_name.map(str::to_owned),
        online: true,
    })
}
