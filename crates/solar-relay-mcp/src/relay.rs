//! Encrypted Relay mailbox client for the MCP sidecar. Keys stay in this process.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use solar_relay_client::{
    Relay, RelayStatus, Trust, active_device, identity, pin_trust, read_local_record, read_trust,
    write_local_record,
};
use solar_relay_protocol::{
    Envelope, PairingRequest, PairingStatus, Payload, PublicDevice, Role, Roster, pairing_code,
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{Mutex, RwLock};

const CALL_TIMEOUT: Duration = Duration::from_secs(20);
const PAIRING_POLL: Duration = Duration::from_secs(2);
const PAIRING_BACKOFF_MIN: Duration = Duration::from_secs(1);
const PAIRING_BACKOFF_MAX: Duration = Duration::from_secs(30);
const PENDING_PAIRING_FILE: &str = "pairing.json";

#[derive(Clone)]
pub struct AgentRelay {
    data: PathBuf,
    allow_http: bool,
    inner: Arc<RwLock<Inner>>,
    inbox: Arc<Mutex<()>>,
    /// Hosts that still speak the pre-rename Sprite wire dialect.
    sprite_hosts: Arc<Mutex<HashSet<String>>>,
    orbit_hosts: Arc<Mutex<HashSet<String>>>,
    dialect_probed: Arc<Mutex<HashSet<String>>>,
    dialect_probe_wait: Arc<Mutex<std::collections::HashMap<String, Arc<tokio::sync::Notify>>>>,
}

#[derive(Default)]
struct Inner {
    trust: Option<Trust>,
    pairing_code: Option<String>,
    pairing_id: Option<String>,
    paired: bool,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingView {
    pub paired: bool,
    pub pairing_code: Option<String>,
    pub status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PendingPairing {
    audience: String,
    owner: PublicDevice,
    request: PairingRequest,
    pairing_code: String,
}

impl AgentRelay {
    pub fn new(data: PathBuf, allow_http: bool) -> Self {
        Self {
            data,
            allow_http,
            inner: Arc::new(RwLock::new(Inner::default())),
            inbox: Arc::new(Mutex::new(())),
            sprite_hosts: Arc::new(Mutex::new(HashSet::new())),
            orbit_hosts: Arc::new(Mutex::new(HashSet::new())),
            dialect_probed: Arc::new(Mutex::new(HashSet::new())),
            dialect_probe_wait: Arc::new(Mutex::new(std::collections::HashMap::new())),
        }
    }

    pub async fn pairing(&self) -> PairingView {
        let inner = self.inner.read().await;
        PairingView {
            paired: inner.paired,
            pairing_code: inner.pairing_code.clone(),
            status: if inner.paired {
                "connected".into()
            } else if inner.pairing_code.is_some() {
                "awaitingApproval".into()
            } else {
                "starting".into()
            },
        }
    }

    pub async fn restore_pairing_state(&self, audience: &str) -> Result<()> {
        std::fs::create_dir_all(&self.data)?;
        identity(&self.data, Role::Agent)?;
        if self.try_restore_paired().await {
            return Ok(());
        }
        if let Some(pending) = load_pending(&self.data)?
            && pending_matches(&pending, audience, self.allow_http)
            && pending.request.expires_at > chrono::Utc::now().timestamp()
        {
            self.apply_pending(&pending).await;
        }
        Ok(())
    }

    pub async fn run_pairing(&self, audience: &str) {
        if let Err(error) = self.restore_pairing_state(audience).await {
            eprintln!("Solar Relay MCP pairing restore failed: {error}");
        }
        let mut backoff = PAIRING_BACKOFF_MIN;
        loop {
            if self.pairing().await.paired {
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            match self.advance_pairing(audience).await {
                Ok(()) => {
                    backoff = PAIRING_BACKOFF_MIN;
                }
                Err(error) => {
                    eprintln!("Solar Relay MCP pairing retry: {error}");
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(PAIRING_BACKOFF_MAX);
                }
            }
        }
    }

    async fn try_restore_paired(&self) -> bool {
        if !self.data.join("relay.json").exists() {
            return false;
        }
        let Ok(trust) = read_trust(&self.data) else {
            return false;
        };
        let Ok(identity) = identity(&self.data, Role::Agent) else {
            return false;
        };
        let Ok(relay) = Relay::new(identity, trust.audience.clone(), None, self.allow_http) else {
            return false;
        };
        if relay.roster(&self.data, &trust).await.is_err() {
            return false;
        }
        let mut inner = self.inner.write().await;
        inner.trust = Some(trust);
        inner.paired = true;
        inner.pairing_code = None;
        inner.pairing_id = None;
        clear_pending(&self.data);
        true
    }

    async fn advance_pairing(&self, audience: &str) -> Result<()> {
        if let Some(pending) = load_pending(&self.data)? {
            if pending_matches(&pending, audience, self.allow_http)
                && pending.request.expires_at > chrono::Utc::now().timestamp()
            {
                self.apply_pending(&pending).await;
                return self.wait_for_pending(&pending).await;
            }
            clear_pending(&self.data);
        }
        match self.begin_pairing(audience).await {
            Ok(pending) => self.wait_for_pending(&pending).await,
            Err(error) if is_conflict(&error) => self.recover_conflict(audience).await,
            Err(error) => Err(error),
        }
    }

    async fn begin_pairing(&self, audience: &str) -> Result<PendingPairing> {
        let identity = identity(&self.data, Role::Agent)?;
        let discovery = Relay::discover_with(audience, self.allow_http).await?;
        let owner = discovery
            .owner
            .clone()
            .context("This Relay does not have an owner yet.")?;
        let request = identity.pairing_request(
            &owner.id,
            &discovery.public_url,
            chrono::Utc::now().timestamp(),
        )?;
        let code = pairing_code(&discovery.public_url, &owner, &request);
        let relay = Relay::new(
            identity,
            discovery.public_url.clone(),
            None,
            self.allow_http,
        )?;
        relay.request_pairing(&request).await?;
        let pending = PendingPairing {
            audience: discovery.public_url,
            owner,
            request,
            pairing_code: code.clone(),
        };
        write_local_record(&pending_path(&self.data), &pending)?;
        self.apply_pending(&pending).await;
        eprintln!("Solar Relay MCP confirmation code: {code}");
        Ok(pending)
    }

    async fn wait_for_pending(&self, pending: &PendingPairing) -> Result<()> {
        let identity = identity(&self.data, Role::Agent)?;
        let relay = Relay::new(identity, pending.audience.clone(), None, self.allow_http)?;
        loop {
            if pending.request.expires_at <= chrono::Utc::now().timestamp() {
                clear_pending(&self.data);
                self.clear_pending_view().await;
                bail!("The pending MCP pairing request expired.");
            }
            match relay.pairing_result(&pending.request.id).await {
                Ok(result) => match result.status {
                    PairingStatus::Approved => {
                        return self
                            .complete_pairing(pending.audience.clone(), pending.owner.clone())
                            .await;
                    }
                    PairingStatus::Rejected => {
                        clear_pending(&self.data);
                        self.clear_pending_view().await;
                        bail!("The owner declined this MCP agent.");
                    }
                    PairingStatus::Pending => tokio::time::sleep(PAIRING_POLL).await,
                },
                Err(error) if is_missing(&error) => {
                    if self
                        .try_recover_membership(&pending.audience, &pending.owner)
                        .await
                    {
                        return Ok(());
                    }
                    clear_pending(&self.data);
                    self.clear_pending_view().await;
                    return Err(error);
                }
                Err(error) => {
                    eprintln!("Solar Relay MCP pairing poll failed: {error}");
                    tokio::time::sleep(PAIRING_POLL).await;
                }
            }
        }
    }

    async fn recover_conflict(&self, audience: &str) -> Result<()> {
        let discovery = Relay::discover_with(audience, self.allow_http).await?;
        if let Some(owner) = discovery.owner.clone()
            && self
                .try_recover_membership(&discovery.public_url, &owner)
                .await
        {
            return Ok(());
        }
        if let Some(pending) = load_pending(&self.data)?
            && pending_matches(&pending, audience, self.allow_http)
            && pending.request.expires_at > chrono::Utc::now().timestamp()
        {
            self.apply_pending(&pending).await;
            return self.wait_for_pending(&pending).await;
        }
        bail!("Relay already has a pending pairing request for this MCP agent.");
    }

    async fn try_recover_membership(&self, audience: &str, owner: &PublicDevice) -> bool {
        let Ok(identity) = identity(&self.data, Role::Agent) else {
            return false;
        };
        let Ok(relay) = Relay::new(identity, audience.to_owned(), None, self.allow_http) else {
            return false;
        };
        let trust = Trust {
            audience: audience.to_owned(),
            owner: owner.clone(),
        };
        if relay.roster(&self.data, &trust).await.is_err() {
            return false;
        }
        self.complete_pairing(audience.to_owned(), owner.clone())
            .await
            .is_ok()
    }

    async fn complete_pairing(&self, audience: String, owner: PublicDevice) -> Result<()> {
        let identity = identity(&self.data, Role::Agent)?;
        let trust = Trust { audience, owner };
        pin_trust(&self.data, &trust, self.allow_http)?;
        let relay = Relay::new(identity, trust.audience.clone(), None, self.allow_http)?;
        relay.roster(&self.data, &trust).await?;
        clear_pending(&self.data);
        let mut inner = self.inner.write().await;
        inner.trust = Some(trust);
        inner.paired = true;
        inner.pairing_code = None;
        inner.pairing_id = None;
        Ok(())
    }

    async fn apply_pending(&self, pending: &PendingPairing) {
        let mut inner = self.inner.write().await;
        inner.pairing_code = Some(pending.pairing_code.clone());
        inner.pairing_id = Some(pending.request.id.clone());
        inner.paired = false;
    }

    async fn clear_pending_view(&self) {
        let mut inner = self.inner.write().await;
        if !inner.paired {
            inner.pairing_code = None;
            inner.pairing_id = None;
        }
    }

    pub async fn list_orbits(&self) -> Result<Vec<Value>> {
        let (relay, trust, roster) = self.session().await?;
        let mut orbits = Vec::new();
        for peer in peers(&roster, relay.identity.public()) {
            if peer.role.is_agent() {
                continue;
            }
            let request = if peer.role.is_orbit() {
                Payload::Status {
                    conversation_id: None,
                    before: None,
                    limit: Some(1),
                }
            } else {
                Payload::Discover {
                    expires_at: chrono::Utc::now().timestamp() + 30,
                }
            };
            if let Ok(reply) = self.call(&relay, peer, request).await {
                match reply {
                    Payload::HostInventory { orbits: hosted, .. } => {
                        for orbit in hosted {
                            orbits.push(serde_json::json!({
                                "hostId": peer.id,
                                "orbitId": orbit.id,
                                "name": orbit.name,
                                "role": orbit.role,
                            }));
                        }
                    }
                    Payload::State { details, name, .. } if peer.role.is_orbit() => {
                        orbits.push(serde_json::json!({
                            "hostId": peer.id,
                            "orbitId": details["orbitId"].as_str().unwrap_or(&peer.id),
                            "name": name,
                            "role": details["role"],
                        }));
                    }
                    _ => {}
                }
            }
        }
        let _ = trust;
        Ok(orbits)
    }

    pub async fn send_message(
        &self,
        host_id: &str,
        orbit_id: &str,
        text: &str,
        conversation_id: Option<String>,
    ) -> Result<Value> {
        ensure!(!text.trim().is_empty(), "Enter a message.");
        let payload = Payload::Chat {
            text: text.to_owned(),
            conversation_id,
            recipient_orbit_id: None,
            attachments: Vec::new(),
            attachment_transfers: Vec::new(),
        };
        self.orbit_call(host_id, orbit_id, payload).await
    }

    pub async fn read_thread(
        &self,
        host_id: &str,
        orbit_id: &str,
        conversation_id: Option<String>,
    ) -> Result<Value> {
        self.orbit_call(
            host_id,
            orbit_id,
            Payload::Status {
                conversation_id,
                before: None,
                limit: Some(24),
            },
        )
        .await
    }

    pub async fn list_approvals(&self, orbit_id: Option<String>) -> Result<Value> {
        let (relay, _, roster) = self.session().await?;
        let mut approvals = Vec::new();
        for peer in peers(&roster, relay.identity.public()) {
            if peer.role.is_agent() {
                continue;
            }
            let payload = if peer.role.is_orbit() {
                if orbit_id.as_deref().is_some_and(|id| id != peer.id) {
                    continue;
                }
                Payload::AgentApprovals {
                    orbit_id: Some(peer.id.clone()),
                }
            } else {
                Payload::AgentApprovals {
                    orbit_id: orbit_id.clone(),
                }
            };
            if let Ok(Payload::State { details, .. }) = self.call(&relay, peer, payload).await
                && let Some(items) = details["approvals"].as_array()
            {
                for item in items {
                    let mut item = item.clone();
                    item["hostId"] = serde_json::json!(peer.id);
                    approvals.push(item);
                }
            }
        }
        Ok(serde_json::json!({ "approvals": approvals }))
    }

    pub async fn resolve_approval(
        &self,
        host_id: &str,
        orbit_id: &str,
        approval_id: &str,
        allow: bool,
        reason: &str,
    ) -> Result<Value> {
        ensure!(!reason.trim().is_empty(), "Enter a reason.");
        self.orbit_call(
            host_id,
            orbit_id,
            Payload::Approval {
                approval_id: approval_id.to_owned(),
                allow,
                reviewed_command: allow,
                reason: Some(reason.to_owned()),
            },
        )
        .await
    }

    async fn orbit_call(&self, host_id: &str, orbit_id: &str, payload: Payload) -> Result<Value> {
        let (relay, _, roster) = self.session().await?;
        let peer = active_device(&roster, host_id).context("That host is not paired.")?;
        let request = if peer.role.is_orbit() {
            ensure!(peer.id == orbit_id, "Choose the container Orbit itself.");
            payload
        } else {
            Payload::for_orbit(orbit_id.to_owned(), payload)?
        };
        match self.call(&relay, peer, request).await? {
            Payload::State { details, .. } => Ok(details),
            other => Ok(serde_json::to_value(other)?),
        }
    }

    async fn session(&self) -> Result<(Relay, Trust, Roster)> {
        let inner = self.inner.read().await;
        ensure!(
            inner.paired,
            "Approve the MCP confirmation code in Solar first."
        );
        let trust = inner.trust.clone().context("Relay trust is unavailable.")?;
        drop(inner);
        let relay = Relay::new(
            identity(&self.data, Role::Agent)?,
            trust.audience.clone(),
            None,
            self.allow_http,
        )?;
        let roster = relay.roster(&self.data, &trust).await?;
        Ok((relay, trust, roster))
    }

    pub async fn run_mailbox(&self, oauth: crate::oauth::Oauth) {
        loop {
            if !self.pairing().await.paired {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            if let Err(error) = self.poll_mailbox(&oauth).await {
                if self.membership_lost(&error).await {
                    let _ = oauth.revoke_all().await;
                    self.mark_unpaired().await;
                } else {
                    eprintln!("Solar Relay MCP mailbox poll failed: {error}");
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            } else {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }
    }

    async fn membership_lost(&self, error: &anyhow::Error) -> bool {
        matches!(relay_status(error), Some(401 | 403 | 404)) || {
            let text = error.to_string().to_ascii_lowercase();
            text.contains("revoked") || text.contains("not a member") || text.contains("membership")
        }
    }

    async fn mark_unpaired(&self) {
        let mut inner = self.inner.write().await;
        inner.paired = false;
        inner.trust = None;
        inner.pairing_code = None;
        inner.pairing_id = None;
    }

    #[cfg(test)]
    pub async fn mark_paired_for_test(&self) {
        let mut inner = self.inner.write().await;
        inner.paired = true;
        inner.pairing_code = None;
    }

    #[cfg(test)]
    pub async fn mark_unpaired_for_test(&self) {
        self.mark_unpaired().await;
    }

    #[cfg(test)]
    pub async fn set_pairing_code_for_test(&self, code: &str) {
        let mut inner = self.inner.write().await;
        inner.paired = false;
        inner.pairing_code = Some(code.to_owned());
    }

    async fn poll_mailbox(&self, oauth: &crate::oauth::Oauth) -> Result<()> {
        let (relay, _, roster) = self.session().await?;
        let _guard = self.inbox.lock().await;
        let inbox = relay.inbox().await?;
        for message in inbox {
            self.handle_mailbox_message(&relay, &roster, oauth, &message)
                .await?;
        }
        Ok(())
    }

    async fn handle_mailbox_message(
        &self,
        relay: &Relay,
        roster: &Roster,
        oauth: &crate::oauth::Oauth,
        message: &Envelope,
    ) -> Result<()> {
        let Some(sender) = active_device(roster, &message.from) else {
            let _ = relay.ack(&message.id).await;
            return Ok(());
        };
        if !sender.role.is_user() {
            // Drop mail from Orbit/agent devices, but ack it so it cannot pin the inbox.
            let _ = relay.ack(&message.id).await;
            return Ok(());
        }
        let payload = match relay.identity.open(message, sender, &relay.audience) {
            Ok(payload) => payload,
            Err(_) => {
                let _ = relay.ack(&message.id).await;
                return Ok(());
            }
        };
        let now = chrono::Utc::now().timestamp();
        let reply = match payload {
            Payload::McpOauthApprovals { expires_at } if valid_oauth_ttl(expires_at, now) => {
                Some(oauth_state(
                    &message.id,
                    serde_json::json!({
                        "kind": "mcpOauthApprovals",
                        "requests": oauth.pending_approvals().await,
                    }),
                ))
            }
            Payload::McpOauthDecision {
                request_id,
                allow,
                code,
                expires_at,
            } if valid_oauth_ttl(expires_at, now) => {
                let result = oauth.decide(&request_id, allow, &code).await;
                Some(oauth_state(
                    &message.id,
                    serde_json::json!({
                        "kind": "mcpOauthDecision",
                        "ok": result.is_ok(),
                        "error": result.err().map(|error| error.to_string()),
                    }),
                ))
            }
            Payload::McpOauthClients { expires_at } if valid_oauth_ttl(expires_at, now) => {
                Some(oauth_state(
                    &message.id,
                    serde_json::json!({
                        "kind": "mcpOauthClients",
                        "clients": oauth.grants().await,
                    }),
                ))
            }
            Payload::McpOauthRevoke {
                client_id,
                expires_at,
            } if valid_oauth_ttl(expires_at, now) => {
                let result = oauth.revoke_client(&client_id).await;
                Some(oauth_state(
                    &message.id,
                    serde_json::json!({
                        "kind": "mcpOauthRevoke",
                        "ok": result.is_ok(),
                    }),
                ))
            }
            _ => None,
        };
        if let Some(reply) = reply {
            let envelope = if self.sprite_hosts.lock().await.contains(&sender.id) {
                relay
                    .identity
                    .seal_sprite(sender, &relay.audience, &reply)?
            } else {
                relay.identity.seal(sender, &relay.audience, &reply)?
            };
            relay.post("/v1/messages", &envelope).await?;
        }
        let _ = relay.ack(&message.id).await;
        Ok(())
    }
}

fn valid_oauth_ttl(expires_at: i64, now: i64) -> bool {
    expires_at > now && expires_at <= now + 120
}

fn oauth_state(request_id: &str, details: serde_json::Value) -> Payload {
    Payload::State {
        request_id: Some(request_id.to_owned()),
        name: "Solar Relay MCP".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        details,
    }
}

fn peers<'a>(roster: &'a Roster, me: &'a PublicDevice) -> impl Iterator<Item = &'a PublicDevice> {
    std::iter::once(&roster.owner)
        .chain(roster.active_members().map(|member| &member.device))
        .filter(move |peer| peer.id != me.id)
}

impl AgentRelay {
    async fn dialect_known(&self, peer_id: &str) -> bool {
        self.sprite_hosts.lock().await.contains(peer_id)
            || self.orbit_hosts.lock().await.contains(peer_id)
    }

    async fn ensure_dialect(
        &self,
        relay: &Relay,
        peer: &PublicDevice,
        request: &Payload,
    ) -> Result<()> {
        if !peer.role.is_user()
            || self.dialect_known(&peer.id).await
            || matches!(
                request,
                Payload::Discover { .. } | Payload::DiscoverTeams { .. } | Payload::Ping
            )
        {
            return Ok(());
        }
        loop {
            if self.dialect_known(&peer.id).await {
                return Ok(());
            }
            let first_probe = self.dialect_probed.lock().await.insert(peer.id.clone());
            if first_probe {
                let waiter = {
                    let mut waiters = self.dialect_probe_wait.lock().await;
                    waiters
                        .entry(peer.id.clone())
                        .or_insert_with(|| Arc::new(tokio::sync::Notify::new()))
                        .clone()
                };
                let probe = Payload::Discover {
                    expires_at: chrono::Utc::now().timestamp() + 30,
                };
                let probed = Box::pin(self.call_ready(relay, peer, probe)).await;
                if probed.is_err() || !self.dialect_known(&peer.id).await {
                    self.dialect_probed.lock().await.remove(&peer.id);
                    waiter.notify_waiters();
                    bail!(
                        "Solar could not tell whether this host still uses the pre-rename Sprite protocol."
                    );
                }
                waiter.notify_waiters();
                return Ok(());
            }
            let waiter = {
                let mut waiters = self.dialect_probe_wait.lock().await;
                waiters
                    .entry(peer.id.clone())
                    .or_insert_with(|| Arc::new(tokio::sync::Notify::new()))
                    .clone()
            };
            let notified = waiter.notified();
            if self.dialect_known(&peer.id).await {
                return Ok(());
            }
            if tokio::time::timeout(Duration::from_secs(20), notified)
                .await
                .is_err()
            {
                bail!(
                    "Solar could not tell whether this host still uses the pre-rename Sprite protocol."
                );
            }
        }
    }

    async fn call(&self, relay: &Relay, peer: &PublicDevice, payload: Payload) -> Result<Payload> {
        self.ensure_dialect(relay, peer, &payload).await?;
        self.call_ready(relay, peer, payload).await
    }

    async fn call_ready(
        &self,
        relay: &Relay,
        peer: &PublicDevice,
        payload: Payload,
    ) -> Result<Payload> {
        let sprite = self.sprite_hosts.lock().await.contains(&peer.id);
        if sprite && solar_relay_protocol::unsupported_by_sprite_host(&payload) {
            bail!("This host is still on a pre-rename Solar version and cannot use that feature.");
        }
        let envelope = if sprite {
            relay
                .identity
                .seal_sprite(peer, &relay.audience, &payload)?
        } else {
            relay.identity.seal(peer, &relay.audience, &payload)?
        };
        relay.post("/v1/messages", &envelope).await?;
        let deadline = tokio::time::Instant::now() + CALL_TIMEOUT;
        loop {
            let _guard = self.inbox.lock().await;
            let inbox = relay.inbox().await?;
            for message in inbox {
                if message.from != peer.id {
                    continue;
                }
                if let Ok((reply, sprite_dialect)) =
                    relay.identity.open_dialect(&message, peer, &relay.audience)
                {
                    if reply_reports_updated_host(&reply) {
                        self.orbit_hosts.lock().await.insert(peer.id.clone());
                        self.sprite_hosts.lock().await.remove(&peer.id);
                    } else if sprite_dialect {
                        self.sprite_hosts.lock().await.insert(peer.id.clone());
                        self.orbit_hosts.lock().await.remove(&peer.id);
                    } else if solar_relay_protocol::canonical_orbit_signal(&reply) {
                        self.orbit_hosts.lock().await.insert(peer.id.clone());
                        self.sprite_hosts.lock().await.remove(&peer.id);
                    }
                    if reply.response_to() == Some(envelope.id.as_str()) {
                        let _ = relay.ack(&message.id).await;
                        return Ok(reply);
                    }
                }
                let _ = relay.ack(&message.id).await;
            }
            drop(_guard);
            if tokio::time::Instant::now() >= deadline {
                bail!("The Orbit host did not reply in time.");
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}

pub async fn notify_timeouts(agent: AgentRelay, webhook: Option<String>) {
    let Some(webhook) = webhook.filter(|url| !url.is_empty()) else {
        return;
    };
    let client = reqwest::Client::new();
    let mut seen = std::collections::HashSet::new();
    loop {
        if agent.pairing().await.paired
            && let Ok(list) = agent.list_approvals(None).await
            && let Some(items) = list["approvals"].as_array()
        {
            for item in items {
                let eligible = item["standInEligible"].as_bool() == Some(true);
                let id = item["id"].as_str().unwrap_or_default().to_owned();
                if eligible && seen.insert(id.clone()) {
                    let body = serde_json::json!({
                        "event": "standInEligible",
                        "orbitId": item["orbitId"],
                        "approvalId": id,
                        "hostId": item["hostId"],
                    });
                    let _ = client.post(&webhook).json(&body).send().await;
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(15)).await;
    }
}

fn reply_reports_updated_host(payload: &Payload) -> bool {
    match payload {
        Payload::HostInventory { version, .. }
        | Payload::HostSnapshot { version, .. }
        | Payload::State { version, .. } => version
            .split(|c: char| !c.is_ascii_digit() && c != '.')
            .next()
            .and_then(|value| value.split('.').next())
            .and_then(|major| major.parse::<u64>().ok())
            .is_some_and(|major| major >= 2),
        Payload::ForOrbit { payload, .. } | Payload::ForTeam { payload, .. } => {
            reply_reports_updated_host(payload)
        }
        _ => false,
    }
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("SOLAR_RELAY_MCP_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/data"))
}

pub fn allow_http() -> bool {
    std::env::var("SOLAR_RELAY_MCP_ALLOW_HTTP")
        .ok()
        .is_none_or(|value| value != "false")
}

pub fn relay_url() -> Result<String> {
    std::env::var("SOLAR_RELAY_MCP_RELAY_URL")
        .or_else(|_| std::env::var("SOLAR_RELAY_PUBLIC_URL"))
        .context("Set SOLAR_RELAY_MCP_RELAY_URL to the Relay address.")
}

fn pending_path(data: &Path) -> PathBuf {
    data.join(PENDING_PAIRING_FILE)
}

fn load_pending(data: &Path) -> Result<Option<PendingPairing>> {
    let path = pending_path(data);
    if !path.exists() {
        return Ok(None);
    }
    Ok(Some(read_local_record(&path)?))
}

fn clear_pending(data: &Path) {
    let _ = std::fs::remove_file(pending_path(data));
}

fn pending_matches(pending: &PendingPairing, audience: &str, allow_http: bool) -> bool {
    solar_relay_client::canonical_url(audience, allow_http)
        .ok()
        .is_some_and(|audience| audience == pending.audience)
}

fn relay_status(error: &anyhow::Error) -> Option<u16> {
    error
        .downcast_ref::<RelayStatus>()
        .map(|status| status.0.as_u16())
}

fn is_conflict(error: &anyhow::Error) -> bool {
    relay_status(error) == Some(409)
}

fn is_missing(error: &anyhow::Error) -> bool {
    relay_status(error) == Some(404)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::{Path as AxumPath, State},
        http::StatusCode,
        routing::{get, post},
    };
    use solar_relay_client::load_identity;
    use solar_relay_protocol::{Identity, PairingDiscovery, PairingResult, PairingStatus, Role};
    use std::sync::Mutex;
    use std::time::Instant;
    use tokio::task::JoinHandle;

    #[derive(Clone)]
    struct MockRelay {
        inner: Arc<Mutex<MockState>>,
    }

    struct MockState {
        audience: String,
        owner: Identity,
        pending: Option<PairingRequest>,
        approved: bool,
        request_count: u32,
    }

    impl MockRelay {
        fn new(audience: String, owner: Identity) -> Self {
            Self {
                inner: Arc::new(Mutex::new(MockState {
                    audience,
                    owner,
                    pending: None,
                    approved: false,
                    request_count: 0,
                })),
            }
        }

        fn approve(&self) {
            self.inner.lock().unwrap().approved = true;
        }

        fn expire_pending(&self) {
            let mut state = self.inner.lock().unwrap();
            state.pending = None;
            state.approved = false;
        }

        fn request_count(&self) -> u32 {
            self.inner.lock().unwrap().request_count
        }
    }

    async fn start_mock(owner: Identity) -> (String, MockRelay, JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let audience = format!("http://{}", listener.local_addr().unwrap());
        let mock = MockRelay::new(audience.clone(), owner);
        let app = Router::new()
            .route("/v1/pairing", get(discover))
            .route("/v2/pairing/requests", post(request_pairing))
            .route("/v1/pairing/requests", post(request_pairing))
            .route("/v2/pairing/requests/{id}", get(pairing_result))
            .route("/v1/pairing/requests/{id}", get(pairing_result))
            .route("/v2/members", get(members))
            .route("/v1/members", get(members))
            .with_state(mock.clone());
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (audience, mock, handle)
    }

    async fn discover(State(mock): State<MockRelay>) -> Json<PairingDiscovery> {
        let state = mock.inner.lock().unwrap();
        Json(PairingDiscovery {
            public_url: state.audience.clone(),
            owner: Some(state.owner.public().clone()),
        })
    }

    async fn request_pairing(
        State(mock): State<MockRelay>,
        Json(request): Json<PairingRequest>,
    ) -> StatusCode {
        let mut state = mock.inner.lock().unwrap();
        state.request_count += 1;
        if state.approved {
            return StatusCode::CONFLICT;
        }
        match &state.pending {
            Some(existing) if existing.id == request.id => StatusCode::NO_CONTENT,
            Some(_) => StatusCode::CONFLICT,
            None => {
                state.pending = Some(request);
                StatusCode::NO_CONTENT
            }
        }
    }

    async fn pairing_result(
        State(mock): State<MockRelay>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<PairingResult>, StatusCode> {
        let state = mock.inner.lock().unwrap();
        let Some(pending) = state.pending.as_ref() else {
            return Err(StatusCode::NOT_FOUND);
        };
        if pending.id != id {
            return Err(StatusCode::NOT_FOUND);
        }
        let membership = if state.approved {
            Some(
                state
                    .owner
                    .membership(pending.device.clone(), true, 1, &state.audience)
                    .unwrap(),
            )
        } else {
            None
        };
        Ok(Json(PairingResult {
            owner: state.owner.public().clone(),
            expires_at: pending.expires_at,
            status: if state.approved {
                PairingStatus::Approved
            } else {
                PairingStatus::Pending
            },
            membership,
            issuer_chain: Vec::new(),
        }))
    }

    async fn members(State(mock): State<MockRelay>) -> Result<Json<Roster>, StatusCode> {
        let state = mock.inner.lock().unwrap();
        if !state.approved {
            return Err(StatusCode::UNAUTHORIZED);
        }
        let pending = state.pending.as_ref().ok_or(StatusCode::UNAUTHORIZED)?;
        let membership = state
            .owner
            .membership(pending.device.clone(), true, 1, &state.audience)
            .unwrap();
        Ok(Json(Roster {
            owner: state.owner.public().clone(),
            members: vec![membership],
        }))
    }

    async fn wait_for_status(agent: &AgentRelay, status: &str) -> PairingView {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let view = agent.pairing().await;
            if view.status == status {
                return view;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "timed out waiting for {status}, last status {}",
                    view.status
                );
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn spawn_pairing(agent: AgentRelay, audience: String) -> JoinHandle<()> {
        tokio::spawn(async move {
            agent.run_pairing(&audience).await;
        })
    }

    #[tokio::test]
    async fn restart_resumes_pending_pairing_without_a_new_request() {
        let owner = Identity::generate(Role::Owner);
        let (audience, mock, _server) = start_mock(owner).await;
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().to_path_buf();

        let first = AgentRelay::new(data.clone(), true);
        let first_task = spawn_pairing(first.clone(), audience.clone());
        let waiting = wait_for_status(&first, "awaitingApproval").await;
        let code = waiting.pairing_code.clone().expect("confirmation code");
        assert!(data.join(PENDING_PAIRING_FILE).exists());
        assert_eq!(mock.request_count(), 1);
        first_task.abort();

        let restarted = AgentRelay::new(data.clone(), true);
        restarted.restore_pairing_state(&audience).await.unwrap();
        let resumed = restarted.pairing().await;
        assert_eq!(resumed.status, "awaitingApproval");
        assert_eq!(resumed.pairing_code.as_deref(), Some(code.as_str()));
        assert!(!resumed.paired);

        let restarted_task = spawn_pairing(restarted.clone(), audience.clone());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(mock.request_count(), 1);
        mock.approve();
        let connected = wait_for_status(&restarted, "connected").await;
        assert!(connected.paired);
        assert!(connected.pairing_code.is_none());
        assert!(!data.join(PENDING_PAIRING_FILE).exists());
        restarted_task.abort();
        let _ = load_identity(&data).unwrap();
    }

    #[tokio::test]
    async fn http_conflict_without_local_pending_state_retries_until_expiry() {
        let owner = Identity::generate(Role::Owner);
        let (audience, mock, _server) = start_mock(owner).await;
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().to_path_buf();

        let first = AgentRelay::new(data.clone(), true);
        let first_task = spawn_pairing(first.clone(), audience.clone());
        wait_for_status(&first, "awaitingApproval").await;
        first_task.abort();
        std::fs::remove_file(data.join(PENDING_PAIRING_FILE)).unwrap();

        let restarted = AgentRelay::new(data.clone(), true);
        let restarted_task = spawn_pairing(restarted.clone(), audience.clone());
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if mock.request_count() >= 2 {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("sidecar did not retry pairing after HTTP 409");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let conflicted = restarted.pairing().await;
        assert!(!conflicted.paired);
        assert_ne!(conflicted.status, "connected");

        mock.expire_pending();
        let waiting = wait_for_status(&restarted, "awaitingApproval").await;
        assert!(waiting.pairing_code.is_some());
        mock.approve();
        let connected = wait_for_status(&restarted, "connected").await;
        assert!(connected.paired);
        restarted_task.abort();
    }

    #[derive(Clone)]
    struct MailboxMock {
        inner: Arc<Mutex<MailboxMockState>>,
    }

    struct MailboxMockState {
        roster: Roster,
        inbox: Vec<Envelope>,
        acked: Vec<String>,
    }

    async fn mailbox_members(State(mock): State<MailboxMock>) -> Json<Roster> {
        Json(mock.inner.lock().unwrap().roster.clone())
    }

    async fn mailbox_inbox(State(mock): State<MailboxMock>) -> Json<solar_relay_protocol::Inbox> {
        Json(solar_relay_protocol::Inbox {
            messages: mock.inner.lock().unwrap().inbox.clone(),
        })
    }

    async fn mailbox_ack(
        State(mock): State<MailboxMock>,
        Json(ack): Json<solar_relay_protocol::Ack>,
    ) -> StatusCode {
        mock.inner.lock().unwrap().acked.extend(ack.ids);
        StatusCode::NO_CONTENT
    }

    #[tokio::test]
    async fn mailbox_acks_and_ignores_non_user_oauth_messages() {
        let owner = Identity::generate(Role::Owner);
        let orbit = Identity::generate(Role::Orbit);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let audience = format!("http://{}", listener.local_addr().unwrap());
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().to_path_buf();
        let agent_identity = identity(&data, Role::Agent).unwrap();
        let roster = Roster {
            owner: owner.public().clone(),
            members: vec![
                owner
                    .membership(agent_identity.public().clone(), true, 1, &audience)
                    .unwrap(),
                owner
                    .membership(orbit.public().clone(), true, 1, &audience)
                    .unwrap(),
            ],
        };
        pin_trust(
            &data,
            &Trust {
                audience: audience.clone(),
                owner: owner.public().clone(),
            },
            true,
        )
        .unwrap();

        let oauth_dir = tempfile::tempdir().unwrap();
        let oauth =
            crate::oauth::Oauth::open(oauth_dir.path().to_path_buf(), "https://mcp.example".into())
                .unwrap();
        let registered = oauth
            .register(crate::oauth::RegisterRequest {
                redirect_uris: vec!["https://client.example/callback".into()],
                client_name: Some("Grok Bot".into()),
                token_endpoint_auth_method: Some("none".into()),
                grant_types: None,
                response_types: None,
            })
            .await
            .unwrap();
        let started = oauth
            .start_session(crate::oauth::AuthorizeRequest {
                client_id: registered.client_id,
                redirect_uri: "https://client.example/callback".into(),
                state: "xyz".into(),
                challenge: crate::oauth::challenge_s256(&"v".repeat(43)),
            })
            .await
            .unwrap();
        let pending = oauth.pending_approvals().await;
        let envelope = orbit
            .seal(
                agent_identity.public(),
                &audience,
                &Payload::McpOauthDecision {
                    request_id: pending[0].request_id.clone(),
                    allow: true,
                    code: started.confirmation_code.clone(),
                    expires_at: chrono::Utc::now().timestamp() + 60,
                },
            )
            .unwrap();
        let message_id = envelope.id.clone();
        let mock = MailboxMock {
            inner: Arc::new(Mutex::new(MailboxMockState {
                roster,
                inbox: vec![envelope],
                acked: Vec::new(),
            })),
        };
        let app = Router::new()
            .route("/v2/members", get(mailbox_members))
            .route("/v1/members", get(mailbox_members))
            .route("/v1/inbox", get(mailbox_inbox))
            .route("/v1/ack", post(mailbox_ack))
            .with_state(mock.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let agent = AgentRelay::new(data, true);
        {
            let mut inner = agent.inner.write().await;
            inner.paired = true;
            inner.trust = Some(Trust {
                audience: audience.clone(),
                owner: owner.public().clone(),
            });
        }
        agent.poll_mailbox(&oauth).await.unwrap();
        let state = mock.inner.lock().unwrap();
        assert!(state.acked.iter().any(|id| id == &message_id));
        drop(state);
        assert_eq!(
            oauth.session_view(&started.session_token).await.status,
            "pending"
        );
        assert!(oauth.grants().await.is_empty());
        server.abort();
    }

    #[tokio::test]
    async fn mcp_calls_to_orbit_and_agent_peers_do_not_probe_discover() {
        let agent = AgentRelay::new(tempfile::tempdir().unwrap().keep(), true);
        let identity = Identity::generate(Role::Agent);
        let relay = Relay::new(identity, "http://127.0.0.1:9".into(), None, true).unwrap();

        let orbit = Identity::generate(Role::Orbit);
        let started = Instant::now();
        let orbit_call = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            agent.call(
                &relay,
                orbit.public(),
                Payload::Status {
                    conversation_id: None,
                    before: None,
                    limit: Some(1),
                },
            ),
        )
        .await;
        assert!(
            orbit_call.is_ok(),
            "Orbit-role MCP call recursed or hung in dialect probing"
        );
        assert!(orbit_call.unwrap().is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(3));

        let sidecar = Identity::generate(Role::Agent);
        let started = Instant::now();
        let agent_call = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            agent.call(
                &relay,
                sidecar.public(),
                Payload::McpOauthApprovals {
                    expires_at: chrono::Utc::now().timestamp() + 30,
                },
            ),
        )
        .await;
        assert!(
            agent_call.is_ok(),
            "Agent-role MCP call probed Discover and waited for a reply the sidecar ignores"
        );
        assert!(agent_call.unwrap().is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(3));

        let owner = Identity::generate(Role::Owner);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let audience = format!("http://{}", listener.local_addr().unwrap());
        let posts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = posts.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let seen = seen.clone();
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = vec![0; 8192];
                    let _ = socket.read(&mut buf).await;
                    if buf.starts_with(b"POST /v1/messages") {
                        seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let _ = socket
                            .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
                            .await;
                    } else {
                        let body = br#"{"messages":[]}"#;
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                            body.len()
                        );
                        let _ = socket.write_all(header.as_bytes()).await;
                        let _ = socket.write_all(body).await;
                    }
                });
            }
        });
        let relay =
            Arc::new(Relay::new(Identity::generate(Role::Agent), audience, None, true).unwrap());
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(400),
            agent.call(
                relay.as_ref(),
                owner.public(),
                Payload::Discover {
                    expires_at: chrono::Utc::now().timestamp() + 30,
                },
            ),
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(posts.load(std::sync::atomic::Ordering::SeqCst), 1);

        let first = agent.clone();
        let second = agent.clone();
        let relay_first = relay.clone();
        let relay_second = relay.clone();
        let owner_peer = owner.public().clone();
        let owner_again = owner_peer.clone();
        let first_call = tokio::spawn(async move {
            first
                .call(
                    relay_first.as_ref(),
                    &owner_peer,
                    Payload::Chat {
                        text: "one".into(),
                        conversation_id: None,
                        recipient_orbit_id: None,
                        attachments: vec![],
                        attachment_transfers: vec![],
                    },
                )
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let second_call = tokio::spawn(async move {
            second
                .call(
                    relay_second.as_ref(),
                    &owner_again,
                    Payload::Chat {
                        text: "two".into(),
                        conversation_id: None,
                        recipient_orbit_id: None,
                        attachments: vec![],
                        attachment_transfers: vec![],
                    },
                )
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            posts.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "a concurrent MCP caller sent a request before the dialect probe finished"
        );
        first_call.abort();
        second_call.abort();
        server.abort();
    }
}
