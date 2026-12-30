use super::{RemoteOrbit, companion::LocalHost};
use crate::{model::AttentionItem, relay_connections::ConnectedRelay, validation::validate_id};
use futures::{StreamExt, stream};
use serde::Serialize;
use serde_json::Value;
use solar_relay_client::{
    RelayStatus, active_device,
    journal::{Journal, Receipt},
};
use solar_relay_protocol::{
    DISCOVERY_TTL_SECS, Envelope, HostedOrbit, Payload, PublicDevice, RelayAttention, Role, Roster,
    canonical_orbit_signal, unsupported_by_sprite_host,
};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Notify as Wake, RwLock, oneshot};

pub(super) type Notify = Arc<dyn Fn(&str, Option<&str>) + Send + Sync>;
pub(super) type AttentionNotify =
    Arc<dyn Fn(&str, Vec<RelayAttention>, Option<Vec<String>>) + Send + Sync>;

const PROBE_INTERVAL: Duration = Duration::from_secs(20);
const OFFLINE_PROBE_INTERVAL: Duration = Duration::from_secs(120);
const ACTIVE_FOR: Duration = Duration::from_secs(50);
const MAX_PENDING: usize = 128;
const MAX_ORBITS_PER_HOST: usize = 128;
const ROSTER_INTERVAL: Duration = Duration::from_secs(8);
const ACTIVE_POLL: Duration = Duration::from_millis(300);
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(3);
const MANUAL_PULL_TIMEOUT: Duration = Duration::from_secs(8);
const MANUAL_CONCURRENCY: usize = 16;
const ATTENTION_TTL_MS: i64 = 24 * 60 * 60 * 1000;
const ATTENTION_CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;

#[derive(Clone, Copy, Serialize)]
#[serde(tag = "stage", rename_all = "camelCase")]
pub(crate) enum ManualSyncProgress {
    Checking,
    Pulling { completed: usize, total: usize },
    Publishing { completed: usize, total: usize },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ManualSyncReport {
    pub(super) peer_count: usize,
    pub(super) pull_attempted: usize,
    pub(super) responded: usize,
    pub(super) publish_attempted: usize,
    pub(super) published: usize,
}

struct ManualSync {
    pull: bool,
    publish: Option<Payload>,
    progress: Arc<dyn Fn(ManualSyncProgress) + Send + Sync>,
    result: oneshot::Sender<Result<ManualSyncReport, String>>,
}

struct Pending {
    sender: String,
    reply: oneshot::Sender<Payload>,
    interactive: bool,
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

struct DialectProbe<'a> {
    session: &'a Session,
    peer_id: String,
    waiter: Arc<Wake>,
    finished: bool,
}

impl Drop for DialectProbe<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        // A cancelled history or thread request must not leave later callers
        // waiting forever for a dialect probe that will never finish.
        if !self.session.dialect_known(&self.peer_id) {
            self.session.clear_dialect_probe(&self.peer_id);
        }
        self.waiter.notify_waiters();
    }
}

struct Inventory {
    orbits: Vec<RemoteOrbit>,
    teams: Vec<RemoteOrbit>,
    teams_checked_at: Option<Instant>,
    checked_at: Instant,
    sampled_at: i64,
    version: String,
}

struct VerifiedRoster {
    roster: Arc<Roster>,
    checked_at: Instant,
}

#[derive(Default)]
struct InitialDiscovery {
    started: bool,
    pending: HashSet<String>,
    total: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PeerDialect {
    Orbit,
    Sprite,
}

pub(super) struct Session {
    pub(super) connection: ConnectedRelay,
    _inbox_lock: File,
    reachable: AtomicBool,
    supports_wait: AtomicBool,
    roster: RwLock<Option<VerifiedRoster>>,
    inventory: Mutex<HashMap<String, Inventory>>,
    #[cfg(target_os = "android")]
    widget_hosts: Mutex<HashSet<String>>,
    probes: Mutex<HashMap<String, Instant>>,
    pending: Mutex<HashMap<String, Pending>>,
    wake: Wake,
    manual: Mutex<Option<ManualSync>>,
    manual_running: AtomicBool,
    activity_running: AtomicBool,
    initial_discovery: Mutex<InitialDiscovery>,
    attention_notify: OnceLock<AttentionNotify>,
    published_approval_ids: Mutex<Option<Vec<String>>>,
    attention_approvals: Mutex<HashMap<String, (i64, Vec<String>)>>,
    /// Peers whose Relay dialect has been observed this session.
    peer_dialect: Mutex<HashMap<String, PeerDialect>>,
    /// Devices with positive evidence of a pre-rename host, kept across restarts.
    prerename_hosts: Mutex<HashSet<String>>,
    /// User hosts already probed for a Sprite-era dialect this session.
    dialect_probed: Mutex<HashSet<String>>,
    /// Waiters for an in-flight dialect probe, keyed by peer id.
    dialect_probe_wait: Mutex<HashMap<String, Arc<Wake>>>,
    #[cfg(test)]
    posted: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    probe_hold_ms: std::sync::atomic::AtomicU64,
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
        let prerename_hosts = load_prerename_hosts(&connection.data);
        Ok((
            Arc::new(Self {
                #[cfg(target_os = "android")]
                widget_hosts: Mutex::new(super::widgets::cached_hosts(&connection)),
                connection,
                _inbox_lock: lock,
                reachable: AtomicBool::new(false),
                supports_wait: AtomicBool::new(false),
                roster: RwLock::new(None),
                inventory: Mutex::new(HashMap::new()),
                probes: Mutex::new(HashMap::new()),
                pending: Mutex::new(HashMap::new()),
                wake: Wake::new(),
                manual: Mutex::new(None),
                manual_running: AtomicBool::new(false),
                activity_running: AtomicBool::new(false),
                initial_discovery: Mutex::new(InitialDiscovery::default()),
                attention_notify: OnceLock::new(),
                published_approval_ids: Mutex::new(None),
                attention_approvals: Mutex::new(HashMap::new()),
                peer_dialect: Mutex::new(HashMap::new()),
                prerename_hosts: Mutex::new(prerename_hosts),
                dialect_probed: Mutex::new(HashSet::new()),
                dialect_probe_wait: Mutex::new(HashMap::new()),
                #[cfg(test)]
                posted: std::sync::atomic::AtomicUsize::new(0),
                #[cfg(test)]
                probe_hold_ms: std::sync::atomic::AtomicU64::new(0),
            }),
            journal,
        ))
    }

    pub(super) fn set_attention_notify(&self, callback: AttentionNotify) {
        let _ = self.attention_notify.set(callback);
    }

    pub(super) fn authorized_hosts(&self) -> Option<Vec<String>> {
        let roster = self.roster.try_read().ok()?;
        let roster = roster.as_ref()?;
        Some(
            peers(&roster.roster, &self.connection.relay.identity.public().id)
                .map(|peer| peer.id.clone())
                .collect(),
        )
    }

    pub(super) fn orbits(&self) -> Vec<RemoteOrbit> {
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
            result.extend(host.orbits.iter().cloned().map(|mut orbit| {
                orbit.online = online;
                orbit
            }));
            if host
                .teams_checked_at
                .is_some_and(|time| time.elapsed() < ACTIVE_FOR)
            {
                result.extend(host.teams.iter().cloned().map(|mut team| {
                    team.online = online;
                    team
                }));
            }
        }
        result.sort_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then_with(|| left.host_id.cmp(&right.host_id))
                .then_with(|| left.orbit_id.cmp(&right.orbit_id))
        });
        result
    }

    /// A host that replied with no Orbits must drop its cached widgets. A
    /// paired host we haven't heard from yet can still show an offline face.
    #[cfg(target_os = "android")]
    pub(super) fn widget_availability(&self) -> (Vec<String>, Option<Instant>) {
        if !self.connection.is_current() {
            return (Vec::new(), None);
        }
        let (Ok(hosts), Ok(inventory)) = (self.widget_hosts.lock(), self.inventory.lock()) else {
            return (Vec::new(), None);
        };
        let pending = hosts
            .iter()
            .filter(|id| !inventory.contains_key(*id))
            .cloned()
            .collect();
        let expiry = inventory
            .values()
            .filter(|entry| !entry.orbits.is_empty() && entry.checked_at.elapsed() < ACTIVE_FOR)
            .map(|entry| entry.checked_at + ACTIVE_FOR)
            .min();
        (pending, expiry)
    }

    pub(super) async fn paired_peer(&self, device_id: &str) -> Result<PublicDevice, String> {
        self.require_current()?;
        let roster = self
            .connection
            .relay
            .roster(&self.connection.data, &self.connection.trust)
            .await
            .map_err(|error| error.to_string())?;
        active_device(&roster, device_id)
            .cloned()
            .ok_or_else(|| "That MCP agent is not paired.".to_owned())
    }

    pub(super) fn peer_for_route(&self, host_id: &str) -> Option<String> {
        let inventory = self.inventory.lock().ok()?;
        inventory
            .keys()
            .find(|peer| super::qualified_host(&self.connection.trust.audience, peer) == host_id)
            .cloned()
    }

    pub(super) fn is_team(&self, host_id: &str, id: &str) -> bool {
        self.inventory.lock().is_ok_and(|inventory| {
            inventory
                .get(host_id)
                .is_some_and(|host| host.teams.iter().any(|team| team.orbit_id == id))
        })
    }

    pub(super) fn initial_discovery_progress(&self) -> Option<(usize, usize)> {
        let initial = self.initial_discovery.lock().ok()?;
        if initial.pending.is_empty() {
            return None;
        }
        Some((initial.total - initial.pending.len(), initial.total))
    }

    fn settle_initial_peer(&self, notify: &Notify, id: &str) {
        if let Ok(mut initial) = self.initial_discovery.lock()
            && initial.pending.remove(id)
        {
            notify("", None);
        }
    }

    pub(super) fn request_sync(
        &self,
        pull: bool,
        publish: Option<Payload>,
        progress: Arc<dyn Fn(ManualSyncProgress) + Send + Sync>,
    ) -> Result<oneshot::Receiver<Result<ManualSyncReport, String>>, String> {
        self.require_current()?;
        if self.manual_running.swap(true, Ordering::AcqRel) {
            return Err("A Solar Relay sync is already in progress.".into());
        }
        let Ok(mut queued) = self.manual.lock() else {
            self.manual_running.store(false, Ordering::Release);
            return Err("Solar could not schedule the Relay sync.".into());
        };
        let (result, receiver) = oneshot::channel();
        progress(ManualSyncProgress::Checking);
        *queued = Some(ManualSync {
            pull,
            publish,
            progress,
            result,
        });
        self.wake.notify_one();
        Ok(receiver)
    }

    pub(super) async fn wait_for_work(&self, delay: Duration) {
        // A current Relay paces the next authenticated GET itself. Keep the
        // timer for legacy servers and exponential backoff after failures.
        if self.reachable.load(Ordering::Acquire) && self.supports_wait.load(Ordering::Acquire) {
            return;
        }
        let interactive = self.manual_running.load(Ordering::Acquire)
            || self
                .pending
                .lock()
                .is_ok_and(|pending| pending.values().any(|request| request.interactive));
        let delay = if interactive && self.reachable.load(Ordering::Acquire) {
            delay.min(ACTIVE_POLL)
        } else {
            delay
        };
        tokio::select! {
            _ = self.wake.notified() => (),
            _ = tokio::time::sleep(delay) => (),
        }
    }

    pub(super) async fn target(
        &self,
        host_id: &str,
        orbit_id: &str,
    ) -> Result<PublicDevice, String> {
        self.require_current()?;
        if !self.reachable.load(Ordering::Acquire) {
            return Err("Solar cannot reach Relay right now.".into());
        }
        let roster = self.roster.read().await;
        let peer = roster
            .as_ref()
            .and_then(|verified| active_device(&verified.roster, host_id))
            .ok_or("This host is no longer paired with Solar Relay.")?;
        let inventory = self
            .inventory
            .lock()
            .map_err(|_| "The remote Orbit list is unavailable.")?;
        let shared = inventory.get(host_id).filter(|host| {
            host.orbits.iter().any(|orbit| orbit.orbit_id == orbit_id)
                || (host
                    .teams_checked_at
                    .is_some_and(|time| time.elapsed() < ACTIVE_FOR)
                    && host.teams.iter().any(|team| team.orbit_id == orbit_id))
        });
        let Some(shared) = shared else {
            return Err("This Orbit is unavailable or is no longer shared by its host.".into());
        };
        if shared.checked_at.elapsed() >= ACTIVE_FOR {
            return Err("The Orbit’s host is offline.".into());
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
        if let Ok(mut queued) = self.manual.lock()
            && let Some(manual) = queued.take()
        {
            self.finish_manual(manual, Err("The Solar Relay connection changed.".into()));
        }
        self.set_reachable(notify, false);
    }

    pub(super) async fn clear_cached_peers(&self, notify: &Notify) {
        *self.roster.write().await = None;
        #[cfg(target_os = "android")]
        if let Ok(mut hosts) = self.widget_hosts.lock() {
            hosts.clear();
        }
        if let Ok(mut inventory) = self.inventory.lock() {
            inventory.clear();
        }
        if let Ok(mut probes) = self.probes.lock() {
            probes.clear();
        }
        if let Ok(mut dialect) = self.peer_dialect.lock() {
            dialect.clear();
        }
        if let Ok(mut probed) = self.dialect_probed.lock() {
            probed.clear();
        }
        if let Ok(mut waiters) = self.dialect_probe_wait.lock() {
            waiters.clear();
        }
        if let Ok(mut initial) = self.initial_discovery.lock() {
            *initial = InitialDiscovery::default();
        }
        self.retire(notify);
        notify("", None);
    }

    fn require_current(&self) -> Result<(), String> {
        if !self.connection.is_current() {
            return Err("The Solar Relay connection changed. Reopen the remote Orbit.".into());
        }
        Ok(())
    }

    pub(super) async fn call(
        &self,
        to: &PublicDevice,
        request: Payload,
        wait: Duration,
    ) -> Result<Payload, String> {
        self.call_inner(to, request, wait, true).await
    }

    async fn call_inner(
        &self,
        to: &PublicDevice,
        request: Payload,
        wait: Duration,
        interactive: bool,
    ) -> Result<Payload, String> {
        self.ensure_dialect(to, &request).await?;
        self.call_ready(to, request, wait, interactive).await
    }

    async fn call_ready(
        &self,
        to: &PublicDevice,
        request: Payload,
        wait: Duration,
        interactive: bool,
    ) -> Result<Payload, String> {
        if self.speaks_sprite(&to.id) && unsupported_by_sprite_host(&request) {
            return Err(
                "This host is still on a pre-rename Solar version and cannot use that feature."
                    .into(),
            );
        }
        let envelope = self.seal(to, &request)?;
        // An update can contain a write-only credential. Drop the plaintext
        // request immediately, before waiting for the encrypted reply.
        drop(request);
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
                    interactive,
                },
            );
        }
        let _registration = PendingRequest {
            pending: &self.pending,
            id: &envelope.id,
        };
        let reply = tokio::time::timeout(wait, async {
            self.post(&envelope).await?;
            if !self.supports_wait.load(Ordering::Acquire) {
                self.wake.notify_one();
            }
            receiver.await.map_err(|_| "The Relay request ended before the Orbit replied.".to_owned())
        }).await.map_err(|_| "The remote Orbit did not respond. Refresh its history before retrying a message or action.")??;
        self.require_current()?;
        Ok(reply)
    }

    pub(super) async fn send(&self, to: &PublicDevice, payload: Payload) -> Result<(), String> {
        let envelope = self.seal(to, &payload)?;
        self.post(&envelope).await
    }

    fn note_dialect(&self, peer_id: &str, payload: &Payload, sprite_dialect: bool) {
        let observed = if payload_reports_updated_host(payload) {
            Some(PeerDialect::Orbit)
        } else if sprite_dialect {
            Some(PeerDialect::Sprite)
        } else if canonical_orbit_signal(payload) {
            Some(PeerDialect::Orbit)
        } else {
            None
        };
        if let (Some(observed), Ok(mut dialect)) = (observed, self.peer_dialect.lock()) {
            dialect.insert(peer_id.to_owned(), observed);
        }
        match observed {
            Some(PeerDialect::Sprite) => self.remember_prerename_host(peer_id),
            Some(PeerDialect::Orbit) => self.forget_prerename_host(peer_id),
            None => {}
        }
    }

    #[cfg(test)]
    pub(super) fn posted_count(&self) -> usize {
        self.posted.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(super) fn hold_dialect_probe(&self, millis: u64) {
        self.probe_hold_ms.store(millis, Ordering::SeqCst);
    }

    pub(super) fn dialect_known(&self, peer_id: &str) -> bool {
        self.peer_dialect
            .lock()
            .is_ok_and(|dialect| dialect.contains_key(peer_id))
    }

    fn speaks_sprite(&self, peer_id: &str) -> bool {
        self.peer_dialect
            .lock()
            .is_ok_and(|dialect| dialect.get(peer_id) == Some(&PeerDialect::Sprite))
    }

    async fn ensure_dialect(&self, peer: &PublicDevice, request: &Payload) -> Result<(), String> {
        // Only a paired desktop host can still be speaking the Sprite dialect.
        // Headless Orbit workers and MCP agents never used that wire format.
        // Discover, DiscoverTeams, and Ping are themselves dialect probes.
        if !peer.role.is_user()
            || self.dialect_known(&peer.id)
            || matches!(
                request,
                Payload::Discover { .. } | Payload::DiscoverTeams { .. } | Payload::Ping
            )
        {
            return Ok(());
        }
        loop {
            if self.dialect_known(&peer.id) {
                return Ok(());
            }
            if self.mark_dialect_probed(&peer.id) {
                let waiter = self.probe_waiter(&peer.id);
                let mut probe = DialectProbe {
                    session: self,
                    peer_id: peer.id.clone(),
                    waiter: waiter.clone(),
                    finished: false,
                };
                #[cfg(test)]
                {
                    let hold = self.probe_hold_ms.load(Ordering::SeqCst);
                    if hold > 0 {
                        tokio::time::sleep(Duration::from_millis(hold)).await;
                    }
                }
                // Probe through the ready path so this cannot recurse into ensure_dialect.
                let now = chrono::Utc::now().timestamp();
                let probed = self
                    .call_ready(
                        peer,
                        Payload::Discover {
                            expires_at: now + DISCOVERY_TTL_SECS,
                        },
                        Duration::from_secs(18),
                        false,
                    )
                    .await;
                probe.finished = true;
                waiter.notify_waiters();
                if probed.is_err() || !self.dialect_known(&peer.id) {
                    self.clear_dialect_probe(&peer.id);
                    return Err(
                        "Solar could not tell whether this host still uses the pre-rename Sprite protocol."
                            .into(),
                    );
                }
                return Ok(());
            }
            let waiter = self.probe_waiter(&peer.id);
            let notified = waiter.notified();
            if self.dialect_known(&peer.id) {
                return Ok(());
            }
            if tokio::time::timeout(Duration::from_secs(20), notified)
                .await
                .is_err()
            {
                return Err(
                    "Solar could not tell whether this host still uses the pre-rename Sprite protocol."
                        .into(),
                );
            }
        }
    }

    fn probe_waiter(&self, peer_id: &str) -> Arc<Wake> {
        self.dialect_probe_wait
            .lock()
            .ok()
            .map(|mut waiters| {
                waiters
                    .entry(peer_id.to_owned())
                    .or_insert_with(|| Arc::new(Wake::new()))
                    .clone()
            })
            .unwrap_or_else(|| Arc::new(Wake::new()))
    }

    fn mark_dialect_probed(&self, peer_id: &str) -> bool {
        self.dialect_probed
            .lock()
            .is_ok_and(|mut probed| probed.insert(peer_id.to_owned()))
    }

    fn clear_dialect_probe(&self, peer_id: &str) {
        if let Ok(mut probed) = self.dialect_probed.lock() {
            probed.remove(peer_id);
        }
    }

    fn prerename_path(&self) -> std::path::PathBuf {
        self.connection.data.join("prerename-hosts.json")
    }

    fn remember_prerename_host(&self, peer_id: &str) {
        if let Ok(mut hosts) = self.prerename_hosts.lock()
            && hosts.insert(peer_id.to_owned())
        {
            save_prerename_hosts(&self.prerename_path(), &hosts);
        }
    }

    fn forget_prerename_host(&self, peer_id: &str) {
        if let Ok(mut hosts) = self.prerename_hosts.lock()
            && hosts.remove(peer_id)
        {
            save_prerename_hosts(&self.prerename_path(), &hosts);
        }
    }

    fn remembered_prerename_host(&self, peer_id: &str) -> bool {
        self.prerename_hosts
            .lock()
            .is_ok_and(|hosts| hosts.contains(peer_id))
    }

    fn host_version(&self, peer_id: &str) -> Option<String> {
        self.inventory
            .lock()
            .ok()
            .and_then(|inventory| inventory.get(peer_id).map(|host| host.version.clone()))
            .filter(|version| !version.is_empty())
    }

    fn positive_prerename_evidence(&self, peer_id: &str) -> bool {
        self.remembered_prerename_host(peer_id)
            || self.speaks_sprite(peer_id)
            || self
                .host_version(peer_id)
                .is_some_and(|version| prerename_version(&version))
    }

    fn confirmed_updated_host(&self, peer_id: &str) -> bool {
        if self.positive_prerename_evidence(peer_id) {
            return false;
        }
        (self.dialect_known(peer_id) && !self.speaks_sprite(peer_id))
            || self
                .host_version(peer_id)
                .is_some_and(|version| !prerename_version(&version) && version != "unknown")
    }

    pub(super) async fn assess_prerename_hosts(&self) -> Result<PrerenameGuard, String> {
        if self.roster.read().await.is_none() {
            let roster = self
                .connection
                .relay
                .roster(&self.connection.data, &self.connection.trust)
                .await
                .map_err(|_| {
                    "Solar could not read this Relay’s device list to check for a pre-rename host."
                        .to_owned()
                })?;
            *self.roster.write().await = Some(VerifiedRoster {
                roster: Arc::new(roster),
                checked_at: Instant::now(),
            });
        }
        let (members, revoked) = {
            let roster = self.roster.read().await;
            roster
                .as_ref()
                .map(|verified| {
                    let active: HashSet<String> = peers(
                        &verified.roster,
                        &self.connection.relay.identity.public().id,
                    )
                    .filter(|peer| peer.role.is_user())
                    .map(|peer| peer.id.clone())
                    .collect();
                    let revoked = verified
                        .roster
                        .members
                        .iter()
                        .filter(|member| !active.contains(&member.device.id))
                        .map(|member| member.device.id.clone())
                        .collect::<Vec<_>>();
                    let members = peers(
                        &verified.roster,
                        &self.connection.relay.identity.public().id,
                    )
                    .filter(|peer| peer.role.is_user())
                    .cloned()
                    .collect::<Vec<_>>();
                    (members, revoked)
                })
                .unwrap_or_default()
        };
        for peer_id in revoked {
            self.forget_prerename_host(&peer_id);
        }
        let mut unknown = false;
        for peer in members {
            if let Some(version) = self.host_version(&peer.id) {
                if prerename_version(&version) {
                    self.remember_prerename_host(&peer.id);
                } else if version != "unknown" {
                    self.forget_prerename_host(&peer.id);
                }
            }
            if self.positive_prerename_evidence(&peer.id) {
                return Ok(PrerenameGuard::Block);
            }
            if self.confirmed_updated_host(&peer.id) {
                continue;
            }
            // Reuse the normal dialect probe so a slow pre-rename host can still
            // be recognized from Discover, without waiting past that probe.
            let _ = self
                .ensure_dialect(
                    &peer,
                    &Payload::Status {
                        conversation_id: None,
                        before: None,
                        limit: Some(1),
                    },
                )
                .await;
            if let Some(version) = self.host_version(&peer.id) {
                if prerename_version(&version) {
                    self.remember_prerename_host(&peer.id);
                } else if version != "unknown" {
                    self.forget_prerename_host(&peer.id);
                }
            }
            if self.positive_prerename_evidence(&peer.id) {
                return Ok(PrerenameGuard::Block);
            }
            if !self.confirmed_updated_host(&peer.id) {
                unknown = true;
            }
        }
        Ok(if unknown {
            PrerenameGuard::Warn
        } else {
            PrerenameGuard::Clear
        })
    }

    #[cfg(test)]
    pub(super) fn remembered_prerename_host_for_test(&self, peer_id: &str) -> bool {
        self.remembered_prerename_host(peer_id)
    }

    #[cfg(test)]
    pub(super) async fn set_roster_for_test(&self, roster: solar_relay_protocol::Roster) {
        *self.roster.write().await = Some(VerifiedRoster {
            roster: Arc::new(roster),
            checked_at: Instant::now(),
        });
    }

    #[cfg(test)]
    pub(super) fn peer_dialect_clear_for_test(&self) {
        if let Ok(mut dialect) = self.peer_dialect.lock() {
            dialect.clear();
        }
    }

    #[cfg(test)]
    pub(super) fn note_dialect_for_test(&self, peer_id: &str, sprite: bool) {
        if let Ok(mut dialect) = self.peer_dialect.lock() {
            dialect.insert(
                peer_id.to_owned(),
                if sprite {
                    PeerDialect::Sprite
                } else {
                    PeerDialect::Orbit
                },
            );
        }
        if sprite {
            self.remember_prerename_host(peer_id);
        } else {
            self.forget_prerename_host(peer_id);
        }
    }

    #[cfg(test)]
    pub(super) fn observe_reply_for_test(
        &self,
        peer_id: &str,
        payload: &Payload,
        sprite_dialect: bool,
    ) {
        self.note_dialect(peer_id, payload, sprite_dialect);
    }

    #[cfg(test)]
    pub(super) fn speaks_sprite_for_test(&self, peer_id: &str) -> bool {
        self.speaks_sprite(peer_id)
    }

    fn seal(&self, peer: &PublicDevice, payload: &Payload) -> Result<Envelope, String> {
        let relay = &self.connection.relay;
        let sealed = if self.speaks_sprite(&peer.id) {
            relay.identity.seal_sprite(peer, &relay.audience, payload)
        } else {
            relay.identity.seal(peer, &relay.audience, payload)
        };
        sealed.map_err(|error| error.to_string())
    }

    async fn post(&self, envelope: &Envelope) -> Result<(), String> {
        #[cfg(test)]
        self.posted.fetch_add(1, Ordering::SeqCst);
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
        host: &LocalHost,
        journal: &mut Journal,
    ) -> anyhow::Result<()> {
        let manual = self.manual.lock().ok().and_then(|mut queued| queued.take());
        let (roster, reconnected) = match self
            .pull_mail(notify, host, journal, manual.is_some())
            .await
        {
            Ok(result) => result,
            Err(error) => {
                if let Some(manual) = manual {
                    self.finish_manual(
                        manual,
                        Err("Solar could not reach or verify Relay.".into()),
                    );
                }
                return Err(error);
            }
        };
        if let Some(manual) = manual {
            let session = self.clone();
            let notify = notify.clone();
            let roster = roster.clone();
            tokio::spawn(async move { session.run_manual(&notify, &roster, manual).await });
        } else if !self.manual_running.load(Ordering::Acquire) {
            self.probe_peers(notify, &roster);
        }
        self.publish_activity(host, &roster, reconnected);
        let _ = self.queue_attention(host, &roster, journal);
        Ok(())
    }

    async fn pull_mail(
        &self,
        notify: &Notify,
        host: &LocalHost,
        journal: &mut Journal,
        force: bool,
    ) -> anyhow::Result<(Arc<Roster>, bool)> {
        let relay = &self.connection.relay;
        let reconnected = !self.reachable.load(Ordering::Acquire);
        let receive =
            |wait| relay.receive_inbox(&self.connection.data, &self.connection.trust, wait);
        let batch = if force || reconnected || !self.supports_wait.load(Ordering::Acquire) {
            receive(Duration::ZERO).await?
        } else {
            // Manual sync and locally queued replies can interrupt an idle
            // wait. No message is consumed until the explicit ACK below.
            tokio::select! {
                biased;
                _ = self.wake.notified() => receive(Duration::ZERO).await?,
                batch = receive(super::POLL_INTERVAL) => batch?,
            }
        };
        self.supports_wait
            .store(batch.supports_wait, Ordering::Release);
        self.require_current().map_err(anyhow::Error::msg)?;
        let received = batch.messages;
        let roster = if let Some(roster) = batch.roster {
            let roster = Arc::new(roster);
            self.update_roster(notify, &roster).await;
            roster
        } else {
            // Only empty polls may reuse the last verified membership.
            anyhow::ensure!(received.is_empty(), "Missing Relay membership");
            self.verified_roster(notify, force || reconnected).await?
        };
        self.set_reachable(notify, true);
        journal.remove_expired(chrono::Utc::now().timestamp())?;
        let mut ack_ids = Vec::with_capacity(received.len());
        let mut read_replies = Vec::new();
        let mut reply_bytes = 0;
        for envelope in received {
            self.require_current().map_err(anyhow::Error::msg)?;
            let sender = active_device(&roster, &envelope.from)
                .filter(|peer| peer.id != relay.identity.public().id);
            if let Some(sender) = sender
                && let Ok((payload, sprite_dialect)) =
                    relay
                        .identity
                        .open_dialect(&envelope, sender, &relay.audience)
            {
                self.note_dialect(&sender.id, &payload, sprite_dialect);
                if let Some(reply) = self
                    .receive(notify, host, journal, &envelope, sender, payload)
                    .await?
                {
                    reply_bytes += reply.ciphertext.len();
                    read_replies.push(reply);
                }
            }
            ack_ids.push(envelope.id);
            // A small request can produce a large attachment. Flush the
            // processed prefix alongside chat replies before taking more.
            // Unprocessed requests remain queued for a fresh membership check.
            if reply_bytes >= 8 * 1024 * 1024 {
                break;
            }
        }

        let send_reads = self.send_reads(read_replies);
        let durable = self.flush(journal, &roster);
        tokio::try_join!(send_reads, durable)?;
        if !ack_ids.is_empty() {
            relay
                .post("/v1/ack", &solar_relay_protocol::Ack { ids: ack_ids })
                .await?;
            // Drain a backlog without waiting a full idle poll between batches.
            if !batch.supports_wait {
                self.wake.notify_one();
            }
        }
        Ok((roster, reconnected))
    }

    async fn send_reads(&self, replies: Vec<Envelope>) -> anyhow::Result<()> {
        let deliveries = stream::iter(replies)
            .map(|reply| async move {
                if !self.deliver(&reply).await? {
                    // Reuse the envelope ID after a transient delivery failure.
                    // Read requests expire at the caller, so cap the retry and
                    // avoid adding private history responses to the outbox.
                    if let Ok(retry) =
                        tokio::time::timeout(DELIVERY_TIMEOUT, self.deliver(&reply)).await
                    {
                        retry?;
                    }
                }
                Ok::<_, anyhow::Error>(())
            })
            .buffer_unordered(4);
        tokio::pin!(deliveries);
        while let Some(result) = deliveries.next().await {
            result?;
        }
        Ok(())
    }

    async fn verified_roster(&self, notify: &Notify, refresh: bool) -> anyhow::Result<Arc<Roster>> {
        if !refresh
            && let Some(verified) = self.roster.read().await.as_ref()
            && verified.checked_at.elapsed() < ROSTER_INTERVAL
        {
            return Ok(verified.roster.clone());
        }
        let relay = &self.connection.relay;
        let roster = Arc::new(
            relay
                .roster(&self.connection.data, &self.connection.trust)
                .await?,
        );
        self.update_roster(notify, &roster).await;
        Ok(roster)
    }

    async fn update_roster(&self, notify: &Notify, roster: &Arc<Roster>) {
        *self.roster.write().await = Some(VerifiedRoster {
            roster: roster.clone(),
            checked_at: Instant::now(),
        });
        #[cfg(target_os = "android")]
        if let Ok(mut hosts) = self.widget_hosts.lock() {
            let authorized = peers(roster, &self.connection.relay.identity.public().id)
                .map(|peer| peer.id.clone())
                .collect();
            if *hosts != authorized {
                *hosts = authorized;
                notify("", None);
            }
        }
        if let Ok(mut initial) = self.initial_discovery.lock() {
            if initial.started {
                initial
                    .pending
                    .retain(|id| active_device(roster, id).is_some());
            } else {
                initial.started = true;
                initial.pending = peers(roster, &self.connection.relay.identity.public().id)
                    .map(|peer| peer.id.clone())
                    .collect();
                initial.total = initial.pending.len();
            }
        }
        if let Ok(mut probes) = self.probes.lock() {
            probes.retain(|id, _| active_device(roster, id).is_some());
        }
        let revoked_attention = if let Ok(mut approvals) = self.attention_approvals.lock() {
            let count = approvals.len();
            approvals.retain(|id, _| active_device(roster, id).is_some());
            approvals.len() != count
        } else {
            false
        };
        let revoked_inventory = if let Ok(mut inventory) = self.inventory.lock() {
            let count = inventory.len();
            inventory.retain(|id, _| active_device(roster, id).is_some());
            inventory.len() != count
        } else {
            false
        };
        if revoked_attention || revoked_inventory {
            notify("", None);
        }
    }

    async fn receive(
        &self,
        notify: &Notify,
        host: &LocalHost,
        journal: &mut Journal,
        envelope: &Envelope,
        sender: &PublicDevice,
        payload: Payload,
    ) -> anyhow::Result<Option<Envelope>> {
        if let Some(id) = payload.response_to() {
            if let Ok(mut pending) = self.pending.lock()
                && pending
                    .get(id)
                    .is_some_and(|request| request.sender == sender.id)
                && let Some(request) = pending.remove(id)
            {
                let _ = request.reply.send(payload);
            }
            return Ok(None);
        }
        match payload {
            Payload::Discover { .. }
            | Payload::DiscoverTeams { .. }
            | Payload::ForOrbit { .. }
            | Payload::ForTeam { .. }
            | Payload::StandIn { .. }
            | Payload::AgentApprovals { .. }
            | Payload::AgentGrant { .. }
            | Payload::StandInHistory { .. }
                if sender.role.is_user() || sender.role.is_agent() =>
            {
                let relay = &self.connection.relay;
                let durable = match &payload {
                    Payload::Discover { .. } | Payload::DiscoverTeams { .. } => false,
                    Payload::ForOrbit { payload, .. } | Payload::ForTeam { payload, .. } => {
                        !matches!(
                            payload.as_ref(),
                            Payload::Ping
                                | Payload::Status { .. }
                                | Payload::Threads { .. }
                                | Payload::RoutineThreads { .. }
                                | Payload::OrbitResources { .. }
                                | Payload::Secret { action: solar_relay_protocol::SecretAction::Code { .. } | solar_relay_protocol::SecretAction::Reveal { .. }, .. }
                                | Payload::ProjectDiff { .. }
                                | Payload::OpenTunnel { .. }
                                // Only Open needs a durable replay receipt. All terminal I/O
                                // is scoped to an in-memory session and monotonic sequence.
                                | Payload::Terminal { action: solar_relay_protocol::TerminalAction::Exchange { .. } | solar_relay_protocol::TerminalAction::Close { .. }, .. }
                                | Payload::AttachmentRequest { .. }
                        )
                    }
                    _ => true,
                };
                let receipt = durable.then(|| journal.receive(envelope)).transpose()?;
                let reply = match receipt {
                    Some(Receipt::Complete) => return Ok(None),
                    Some(Receipt::Uncertain) => Some(request_error(
                        &envelope.id,
                        "The host could not confirm the previous request. Refresh the Orbit before retrying.",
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
                        self.seal(sender, &reply)
                            .or_else(|_| {
                                self.seal(
                                    sender,
                                    &request_error(
                                        &envelope.id,
                                        "The reply is too large. Request a smaller history page.",
                                    ),
                                )
                            })
                            .map_err(anyhow::Error::msg)?,
                    ),
                    None => None,
                };
                if durable {
                    journal.complete(&envelope.id, reply.as_ref())?;
                } else {
                    // Read replies are delivered together before acknowledging the batch.
                    return Ok(reply);
                }
            }
            snapshot @ Payload::HostSnapshot { expires_at, .. } if sender.role.is_user() => {
                let now = chrono::Utc::now().timestamp();
                if expires_at > now
                    && expires_at <= now + DISCOVERY_TTL_SECS + 10
                    && self
                        .record_inventory(
                            notify,
                            sender,
                            snapshot,
                            expires_at - DISCOVERY_TTL_SECS,
                            true,
                        )
                        .await
                {
                    self.settle_initial_peer(notify, &sender.id);
                }
            }
            Payload::HostActivity { orbit_ids } if sender.role.is_user() => {
                if orbit_ids.is_empty() {
                    if let Ok(mut probes) = self.probes.lock() {
                        probes.remove(&sender.id);
                    }
                    notify(&sender.id, None);
                    self.wake.notify_one();
                }
                if let Ok(inventory) = self.inventory.lock()
                    && let Some(host) = inventory.get(&sender.id)
                {
                    for orbit in host.orbits.iter().chain(&host.teams).filter(|orbit| {
                        orbit_ids
                            .iter()
                            .take(MAX_ORBITS_PER_HOST)
                            .any(|id| id == &orbit.orbit_id)
                    }) {
                        notify(&sender.id, Some(&orbit.orbit_id));
                    }
                }
            }
            Payload::HostAttention {
                items,
                approval_ids,
                sampled_at,
            } if sender.role.is_user() || sender.role.is_orbit() => {
                self.notify_attention(sender, items, approval_ids, sampled_at);
            }
            Payload::State {
                name,
                version,
                details,
                ..
            } if sender.role == Role::Orbit && details["kind"] == "activity" => {
                self.notify_worker_attention(sender, name.clone(), &details);
                // Current workers include a public profile in each encrypted
                // activity event. Refresh paired clients immediately after edits.
                let now = chrono::Utc::now().timestamp();
                let sampled = details["sampledAt"].as_i64().unwrap_or_default() / 1000;
                if sampled > now - DISCOVERY_TTL_SECS
                    && sampled <= now + 10
                    && details["orbitId"] == sender.id
                    && self
                        .record_inventory(
                            notify,
                            sender,
                            Payload::State {
                                request_id: None,
                                name,
                                version,
                                details,
                            },
                            sampled,
                            true,
                        )
                        .await
                {
                    self.settle_initial_peer(notify, &sender.id);
                } else {
                    notify(&sender.id, None);
                }
            }
            _ => {}
        }
        Ok(None)
    }

    fn queue_attention(
        &self,
        host: &LocalHost,
        roster: &Roster,
        journal: &mut Journal,
    ) -> anyhow::Result<()> {
        self.require_current().map_err(anyhow::Error::msg)?;
        let recipients = peers(roster, &self.connection.relay.identity.public().id)
            .filter(|peer| peer.role.is_user())
            .collect::<Vec<_>>();
        if recipients.is_empty() {
            return Ok(());
        }
        host.publish_attention(|items, ids| {
            let mut previous = self
                .published_approval_ids
                .lock()
                .map_err(|_| anyhow::anyhow!("Relay approval state is unavailable"))?;
            if items.is_empty() && previous.as_ref() == Some(&ids) {
                return Ok(());
            }
            let payload = Payload::HostAttention {
                items,
                approval_ids: Some(ids.clone()),
                sampled_at: chrono::Utc::now().timestamp_millis(),
            };
            let envelopes = recipients
                .iter()
                .map(|peer| self.seal(peer, &payload))
                .collect::<Result<Vec<_>, _>>()
                .map_err(anyhow::Error::msg)?;
            journal.enqueue(&envelopes)?;
            *previous = Some(ids);
            self.wake.notify_one();
            Ok(())
        })
    }

    fn notify_attention(
        &self,
        sender: &PublicDevice,
        items: Vec<RelayAttention>,
        approval_ids: Option<Vec<String>>,
        sampled_at: i64,
    ) {
        let Some(callback) = self.attention_notify.get() else {
            return;
        };
        let now = chrono::Utc::now().timestamp_millis();
        if sampled_at < now - ATTENTION_TTL_MS || sampled_at > now + ATTENTION_CLOCK_SKEW_MS {
            return;
        }
        let (changed, active) = {
            let Ok(mut states) = self.attention_approvals.lock() else {
                return;
            };
            let changed = approval_ids
                .filter(|_| {
                    states
                        .get(&sender.id)
                        .is_none_or(|(last, _)| sampled_at >= *last)
                })
                .map(|ids| {
                    let mut ids: Vec<_> = ids
                        .into_iter()
                        .take(256)
                        .filter(|id| validate_id(id).is_ok())
                        .collect();
                    ids.sort_unstable();
                    ids.dedup();
                    states.insert(sender.id.clone(), (sampled_at, ids.clone()));
                    ids
                });
            (changed, states.get(&sender.id).map(|(_, ids)| ids.clone()))
        };
        let items = items
            .into_iter()
            .take(64)
            .filter_map(|mut item| {
                let (prefix, id) = item.id.split_once(':')?;
                if !matches!(
                    (prefix, item.kind.as_str()),
                    ("task", "failed" | "message") | ("approval", "approval")
                ) || validate_id(id).is_err()
                    || validate_id(&item.orbit.id).is_err()
                    || validate_id(&item.conversation_id).is_err()
                    || (sender.role == Role::Orbit && sender.id != item.orbit.id)
                    || (item.kind == "approval"
                        && active.as_ref().is_some_and(|ids| {
                            ids.binary_search_by(|known| known.as_str().cmp(id))
                                .is_err()
                        }))
                {
                    return None;
                }
                let created = chrono::DateTime::parse_from_rfc3339(&item.created_at)
                    .ok()?
                    .timestamp_millis();
                if created < now - ATTENTION_TTL_MS || created > now + ATTENTION_CLOCK_SKEW_MS {
                    return None;
                }
                item.title = display_text(&item.title, 160, "Your Orbit needs attention");
                Some(item)
            })
            .collect::<Vec<_>>();
        if !items.is_empty() || changed.is_some() {
            callback(&sender.id, items, changed);
        }
    }

    fn notify_worker_attention(&self, sender: &PublicDevice, name: String, details: &Value) {
        if self.attention_notify.get().is_none() {
            return;
        }
        let orbit = HostedOrbit {
            id: sender.id.clone(),
            name,
            role: member_string(details, "role")
                .unwrap_or("Assistant")
                .to_owned(),
            color: member_string(details, "color")
                .unwrap_or("#86a5d7")
                .to_owned(),
            avatar_seed: member_string(details, "avatarSeed")
                .unwrap_or(&sender.id)
                .to_owned(),
        };
        let items = details["attentionItems"]
            .as_array()
            .into_iter()
            .flatten()
            .take(64)
            .filter_map(|item| serde_json::from_value::<AttentionItem>(item.clone()).ok())
            .filter(|item| item.orbit_id == sender.id)
            .map(|item| RelayAttention {
                id: item.id,
                orbit: orbit.clone(),
                conversation_id: item.conversation_id,
                kind: item.kind,
                title: item.title,
                created_at: item.created_at,
            })
            .collect();
        let ids = details["approvals"].as_array().map(|approvals| {
            approvals
                .iter()
                .take(256)
                .filter_map(|approval| member_string(approval, "id").map(str::to_owned))
                .collect()
        });
        let at = details["sampledAt"]
            .as_i64()
            .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
        self.notify_attention(sender, items, ids, at);
    }

    async fn deliver(&self, envelope: &Envelope) -> anyhow::Result<bool> {
        self.require_current().map_err(anyhow::Error::msg)?;
        // Leave time for large attachment replies without letting failed small
        // deliveries hold up the next batch.
        let extra = (envelope.ciphertext.len() / (256 * 1024)).min(27) as u64;
        let delivery = self.connection.relay.post("/v1/messages", envelope);
        match tokio::time::timeout(DELIVERY_TIMEOUT + Duration::from_secs(extra), delivery).await {
            Ok(Ok(())) => Ok(true),
            Ok(Err(error))
                if error.downcast_ref::<RelayStatus>().is_some_and(|status| {
                    matches!(
                        status.0,
                        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
                    )
                }) =>
            {
                Err(error)
            }
            _ => Ok(false),
        }
    }

    async fn flush(&self, journal: &mut Journal, roster: &Roster) -> anyhow::Result<()> {
        let mut after = 0;
        let mut pending = Vec::new();
        // Only the oldest reply per recipient is selected by Journal. Deliver
        // across recipients concurrently, preserving each recipient's order.
        for _ in 0..8 {
            let Some((rowid, envelope)) = journal.pending_after(after)? else {
                break;
            };
            after = rowid;
            if active_device(roster, &envelope.to).is_some() {
                pending.push(envelope);
            } else {
                journal.sent(&envelope.id)?;
            }
        }
        let deliveries = stream::iter(pending)
            .map(|envelope| async move {
                self.deliver(&envelope)
                    .await
                    .map(|delivered| (envelope.id, delivered))
            })
            .buffer_unordered(4);
        tokio::pin!(deliveries);
        while let Some(result) = deliveries.next().await {
            let (id, delivered) = result?;
            if delivered {
                journal.sent(&id)?;
                self.wake.notify_one();
            }
        }
        Ok(())
    }

    fn publish_activity(self: &Arc<Self>, host: &LocalHost, roster: &Roster, reconnected: bool) {
        if self.activity_running.swap(true, Ordering::AcqRel) {
            return;
        }
        let update = host.updates().ok().flatten().or_else(|| {
            reconnected.then(|| Payload::HostActivity {
                orbit_ids: Vec::new(),
            })
        });
        let Some(update) = update else {
            self.activity_running.store(false, Ordering::Release);
            return;
        };
        let recipients = peers(roster, &self.connection.relay.identity.public().id)
            .filter(|peer| peer.role.is_user())
            .cloned()
            .collect::<Vec<_>>();
        let session = self.clone();
        tokio::spawn(async move {
            let update = Arc::new(update);
            let sends = stream::iter(recipients)
                .map(|peer: PublicDevice| {
                    let session = session.clone();
                    let update = update.clone();
                    async move { session.publish_to(&peer, &update).await }
                })
                .buffer_unordered(8);
            tokio::pin!(sends);
            while sends.next().await.is_some() {}
            session.activity_running.store(false, Ordering::Release);
        });
    }

    async fn publish_to(&self, peer: &PublicDevice, snapshot: &Payload) -> bool {
        if self
            .roster
            .read()
            .await
            .as_ref()
            .and_then(|state| active_device(&state.roster, &peer.id))
            != Some(peer)
        {
            return false;
        }
        match self.seal(peer, snapshot) {
            Ok(envelope) => self.deliver(&envelope).await.unwrap_or(false),
            Err(_) => false,
        }
    }

    async fn run_manual(self: &Arc<Self>, notify: &Notify, roster: &Roster, manual: ManualSync) {
        let peers = peers(roster, &self.connection.relay.identity.public().id)
            .cloned()
            .collect::<Vec<_>>();
        let mut report = ManualSyncReport {
            peer_count: peers.len(),
            pull_attempted: 0,
            responded: 0,
            publish_attempted: 0,
            published: 0,
        };
        if let Some(snapshot) = &manual.publish {
            let snapshot = Arc::new(snapshot.clone());
            let desktops = peers
                .iter()
                .filter(|peer| peer.role.is_user())
                .cloned()
                .collect::<Vec<_>>();
            let total = desktops.len();
            (manual.progress)(ManualSyncProgress::Publishing {
                completed: 0,
                total,
            });
            let sends = stream::iter(desktops)
                .map(|peer: PublicDevice| {
                    let session = self.clone();
                    let snapshot = snapshot.clone();
                    async move { session.publish_to(&peer, &snapshot).await }
                })
                .buffer_unordered(MANUAL_CONCURRENCY);
            tokio::pin!(sends);
            while let Some(published) = sends.next().await {
                report.publish_attempted += 1;
                report.published += usize::from(published);
                (manual.progress)(ManualSyncProgress::Publishing {
                    completed: report.publish_attempted,
                    total,
                });
            }
        }
        if manual.pull {
            let total = peers.len();
            (manual.progress)(ManualSyncProgress::Pulling {
                completed: 0,
                total,
            });
            let probes = stream::iter(peers)
                .map(|peer: PublicDevice| {
                    let session = self.clone();
                    let notify = notify.clone();
                    async move {
                        let now = chrono::Utc::now().timestamp();
                        let responded = match session
                            .call(&peer, discovery_request(&peer, now), MANUAL_PULL_TIMEOUT)
                            .await
                        {
                            Ok(reply) => {
                                session
                                    .record_inventory(&notify, &peer, reply, now, true)
                                    .await
                            }
                            Err(_) => false,
                        };
                        session.settle_initial_peer(&notify, &peer.id);
                        if responded && peer.role.is_user() {
                            session.read_teams(&notify, &peer).await;
                        }
                        responded
                    }
                })
                .buffer_unordered(MANUAL_CONCURRENCY);
            tokio::pin!(probes);
            while let Some(responded) = probes.next().await {
                report.pull_attempted += 1;
                report.responded += usize::from(responded);
                (manual.progress)(ManualSyncProgress::Pulling {
                    completed: report.pull_attempted,
                    total,
                });
            }
        }
        self.finish_manual(manual, self.require_current().map(|()| report));
    }

    fn finish_manual(&self, manual: ManualSync, result: Result<ManualSyncReport, String>) {
        self.manual_running.store(false, Ordering::Release);
        let _ = manual.result.send(result);
    }

    fn probe_peers(self: &Arc<Self>, notify: &Notify, roster: &Roster) {
        let Ok(mut probes) = self.probes.lock() else {
            return;
        };
        let now = Instant::now();
        for peer in peers(roster, &self.connection.relay.identity.public().id)
            .filter(|peer| !peer.role.is_agent())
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
                let now = chrono::Utc::now().timestamp();
                let request = discovery_request(&peer, now);
                if let Ok(reply) = session
                    .call_inner(&peer, request, Duration::from_secs(18), false)
                    .await
                {
                    if session
                        .record_inventory(&notify, &peer, reply, now, false)
                        .await
                        && peer.role.is_user()
                    {
                        session.read_teams(&notify, &peer).await;
                    }
                } else if let Ok(mut probes) = session.probes.lock()
                    && probes.get(&peer.id) == Some(&next)
                {
                    probes.insert(peer.id.clone(), Instant::now() + OFFLINE_PROBE_INTERVAL);
                }
                session.settle_initial_peer(&notify, &peer.id);
            });
        }
    }

    async fn read_teams(&self, notify: &Notify, peer: &PublicDevice) {
        // A Team requires at least two shared members. Companions never host
        // any, and record_inventory has already removed ineligible Teams.
        if !self.inventory.lock().is_ok_and(|inventory| {
            inventory
                .get(&peer.id)
                .is_some_and(|host| host.orbits.len() >= 2)
        }) {
            return;
        }
        let request = Payload::DiscoverTeams {
            expires_at: chrono::Utc::now().timestamp() + DISCOVERY_TTL_SECS,
        };
        let Ok(Payload::HostTeams {
            host_name, teams, ..
        }) = self
            .call_inner(peer, request, Duration::from_secs(12), false)
            .await
        else {
            return;
        };
        let roster = self.roster.read().await;
        if roster
            .as_ref()
            .and_then(|state| active_device(&state.roster, &peer.id))
            != Some(peer)
        {
            return;
        }
        let Ok(mut inventory) = self.inventory.lock() else {
            return;
        };
        let Some(host) = inventory.get_mut(&peer.id) else {
            return;
        };
        let host_name = display_text(&host_name, 80, "Solar desktop");
        let mut seen = HashSet::new();
        let teams: Vec<_> = teams
            .into_iter()
            .take(MAX_ORBITS_PER_HOST)
            .filter(|team| {
                team.orbit_ids.len() >= 2
                    && team.orbit_ids.len() <= MAX_ORBITS_PER_HOST
                    && seen.insert(team.id.clone())
                    && team.orbit_ids.contains(&team.lead_orbit_id)
                    && !host.orbits.iter().any(|orbit| orbit.orbit_id == team.id)
                    && team
                        .orbit_ids
                        .iter()
                        .all(|id| host.orbits.iter().any(|orbit| &orbit.orbit_id == id))
            })
            .filter_map(|team| {
                let lead = host
                    .orbits
                    .iter()
                    .find(|orbit| orbit.orbit_id == team.lead_orbit_id)?;
                let mut entry = display_orbit(
                    &peer.id,
                    Some(&host_name),
                    HostedOrbit {
                        id: team.id.clone(),
                        name: team.name,
                        role: "Team".into(),
                        color: lead.color.clone(),
                        avatar_seed: team.id,
                    },
                )?;
                entry.kind = Some("team");
                entry.objective = Some(
                    team.objective
                        .chars()
                        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                        .take(6000)
                        .collect(),
                );
                entry.orbit_ids = team.orbit_ids;
                Some(entry)
            })
            .collect();
        let changed = host.teams != teams;
        host.teams = teams;
        host.teams_checked_at = Some(Instant::now());
        if changed {
            notify(&peer.id, None);
        }
    }

    async fn record_inventory(
        &self,
        notify: &Notify,
        peer: &PublicDevice,
        reply: Payload,
        sampled_at: i64,
        force_notify: bool,
    ) -> bool {
        let snapshot = matches!(&reply, Payload::HostSnapshot { .. });
        let orbits: Vec<RemoteOrbit> = match reply {
            Payload::HostInventory {
                host_name,
                version,
                orbits,
                ..
            }
            | Payload::HostSnapshot {
                host_name,
                version,
                orbits,
                ..
            } if peer.role.is_user() => {
                let host_name = display_text(&host_name, 80, "Solar desktop");
                let version = display_text(&version, 80, "unknown");
                if prerename_version(&version) {
                    self.remember_prerename_host(&peer.id);
                } else if version != "unknown" {
                    self.forget_prerename_host(&peer.id);
                }
                orbits
                    .into_iter()
                    .take(MAX_ORBITS_PER_HOST)
                    .filter_map(|orbit| {
                        display_orbit(&peer.id, Some(&host_name), orbit).map(|mut orbit| {
                            orbit.version = Some(version.clone());
                            orbit
                        })
                    })
                    .collect()
            }
            Payload::State {
                name,
                version,
                details,
                ..
            } => {
                let Some(orbit) = display_worker(peer, name, version, &details) else {
                    return false;
                };
                vec![orbit]
            }
            _ => return false,
        };
        let roster = self.roster.read().await;
        if roster
            .as_ref()
            .and_then(|state| active_device(&state.roster, &peer.id))
            != Some(peer)
        {
            return false;
        }
        let Ok(mut inventory) = self.inventory.lock() else {
            return false;
        };
        if let Some(previous) = inventory.get_mut(&peer.id)
            && (previous.sampled_at > sampled_at || (snapshot && previous.sampled_at == sampled_at))
        {
            if !snapshot {
                previous.checked_at = Instant::now();
                if force_notify {
                    notify(&peer.id, None);
                }
            }
            return !snapshot;
        }
        let version = orbits
            .iter()
            .find_map(|orbit| orbit.version.clone())
            .unwrap_or_default();
        let changed = inventory.get(&peer.id).is_none_or(|previous| {
            previous.orbits != orbits || previous.checked_at.elapsed() >= ACTIVE_FOR
        });
        let (mut teams, teams_checked_at) = inventory.remove(&peer.id).map_or_else(
            || (Vec::new(), None),
            |old| (old.teams, old.teams_checked_at),
        );
        let previous_team_count = teams.len();
        teams.retain(|team| {
            team.orbit_ids
                .iter()
                .all(|id| orbits.iter().any(|orbit| &orbit.orbit_id == id))
        });
        let changed = changed || teams.len() != previous_team_count;
        inventory.insert(
            peer.id.clone(),
            Inventory {
                orbits,
                teams,
                teams_checked_at,
                checked_at: Instant::now(),
                sampled_at,
                version,
            },
        );
        if changed || force_notify {
            notify(&peer.id, None);
        }
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PrerenameGuard {
    Clear,
    Block,
    Warn,
}

fn load_prerename_hosts(data: &std::path::Path) -> HashSet<String> {
    std::fs::read(data.join("prerename-hosts.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_prerename_hosts(path: &std::path::Path, hosts: &HashSet<String>) {
    if let Ok(bytes) = serde_json::to_vec(hosts) {
        let _ = std::fs::write(path, bytes);
    }
}

fn prerename_version(version: &str) -> bool {
    version
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .next()
        .and_then(|value| value.split('.').next())
        .and_then(|major| major.parse::<u64>().ok())
        .is_some_and(|major| major < 2)
}

fn payload_reports_updated_host(payload: &Payload) -> bool {
    match payload {
        Payload::HostInventory { version, .. }
        | Payload::HostSnapshot { version, .. }
        | Payload::State { version, .. } => {
            !version.is_empty() && version != "unknown" && !prerename_version(version)
        }
        Payload::ForOrbit { payload, .. } | Payload::ForTeam { payload, .. } => {
            payload_reports_updated_host(payload)
        }
        _ => false,
    }
}

fn discovery_request(peer: &PublicDevice, now: i64) -> Payload {
    if peer.role.is_orbit() {
        Payload::Status {
            conversation_id: None,
            before: None,
            limit: Some(1),
        }
    } else {
        Payload::Discover {
            expires_at: now + DISCOVERY_TTL_SECS,
        }
    }
}

fn peers<'a>(roster: &'a Roster, me: &'a str) -> impl Iterator<Item = &'a PublicDevice> {
    std::iter::once(&roster.owner)
        .chain(roster.active_members().map(|member| &member.device))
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

fn display_worker(
    peer: &PublicDevice,
    name: String,
    version: String,
    details: &Value,
) -> Option<RemoteOrbit> {
    if peer.role != Role::Orbit
        || !matches!(member_string(details, "kind"), Some("status" | "activity"))
    {
        return None;
    }
    let id = member_string(details, "orbitId")?;
    let mut orbit = display_orbit(
        &peer.id,
        None,
        HostedOrbit {
            id: id.to_owned(),
            name,
            role: member_string(details, "role")
                .unwrap_or("Assistant")
                .to_owned(),
            color: member_string(details, "color")
                .unwrap_or("#86a5d7")
                .to_owned(),
            avatar_seed: member_string(details, "avatarSeed")
                .unwrap_or(id)
                .to_owned(),
        },
    )?;
    orbit.container = true;
    orbit.configurable = peer.id == id && details["configurable"] == true;
    orbit.version = Some(display_text(&version, 80, "unknown"));
    Some(orbit)
}

pub(super) fn display_orbit(
    host_id: &str,
    host_name: Option<&str>,
    orbit: HostedOrbit,
) -> Option<RemoteOrbit> {
    crate::validation::validate_id(&orbit.id).ok()?;
    let color = if orbit.color.len() == 7
        && orbit.color.starts_with('#')
        && orbit.color.as_bytes()[1..]
            .iter()
            .all(u8::is_ascii_hexdigit)
    {
        orbit.color
    } else {
        "#86a5d7".to_owned()
    };
    Some(RemoteOrbit {
        host_id: host_id.to_owned(),
        orbit_id: orbit.id.clone(),
        name: display_text(&orbit.name, 80, "Remote Orbit"),
        relay_id: String::new(),
        relay_name: String::new(),
        kind: None,
        objective: None,
        orbit_ids: Vec::new(),
        role: display_text(&orbit.role, 80, "Assistant"),
        avatar_seed: Some(display_text(&orbit.avatar_seed, 120, &orbit.id)),
        color,
        host_name: host_name.map(str::to_owned),
        container: false,
        configurable: false,
        version: None,
        online: true,
    })
}

#[cfg(test)]
mod worker_tests {
    use super::*;
    use solar_relay_protocol::Identity;

    #[test]
    fn container_controls_require_worker_identity_and_a_matching_capability() {
        let worker = Identity::generate(Role::Orbit);
        let client = Identity::generate(Role::Client);
        let mut state = serde_json::json!({"orbitId":worker.public().id,"kind":"status"});
        let metadata = |peer: &PublicDevice, details: &Value| {
            display_worker(peer, "Nova".into(), "1.0.9".into(), details)
        };
        let older = metadata(worker.public(), &state).unwrap();
        assert!(older.container && !older.configurable);
        state["configurable"] = true.into();
        assert!(metadata(client.public(), &state).is_none());
        assert!(metadata(worker.public(), &state).unwrap().configurable);
        state["kind"] = "activity".into();
        let after_save = metadata(worker.public(), &state).unwrap();
        assert!(after_save.container && after_save.configurable);
        assert_eq!(after_save.version.as_deref(), Some("1.0.9"));
        state["orbitId"] = "different".into();
        assert!(!metadata(worker.public(), &state).unwrap().configurable);
    }
}
