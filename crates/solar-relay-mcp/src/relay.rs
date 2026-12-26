//! Encrypted Relay mailbox client for the MCP sidecar. Keys stay in this process.
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use solar_relay_client::{Relay, Trust, active_device, identity, pin_trust, read_trust};
use solar_relay_protocol::{
    PairingDiscovery, PairingStatus, Payload, PublicDevice, Role, Roster, pairing_code,
};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::RwLock;

const CALL_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone)]
pub struct AgentRelay {
    data: PathBuf,
    allow_http: bool,
    inner: Arc<RwLock<Inner>>,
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

impl AgentRelay {
    pub fn new(data: PathBuf, allow_http: bool) -> Self {
        Self {
            data,
            allow_http,
            inner: Arc::new(RwLock::new(Inner::default())),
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

    pub async fn ensure_paired(&self, audience: &str) -> Result<()> {
        std::fs::create_dir_all(&self.data)?;
        let identity = identity(&self.data, Role::Agent)?;
        if self.data.join("relay.json").exists() {
            let trust = read_trust(&self.data)?;
            let relay = Relay::new(identity, trust.audience.clone(), None, self.allow_http)?;
            if relay.roster(&self.data, &trust).await.is_ok() {
                let mut inner = self.inner.write().await;
                inner.trust = Some(trust);
                inner.paired = true;
                inner.pairing_code = None;
                return Ok(());
            }
        }
        self.begin_pairing(audience).await
    }

    async fn begin_pairing(&self, audience: &str) -> Result<()> {
        let identity = identity(&self.data, Role::Agent)?;
        let discovery = Relay::discover(audience).await?;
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
        {
            let mut inner = self.inner.write().await;
            inner.pairing_code = Some(code.clone());
            inner.pairing_id = Some(request.id.clone());
            inner.paired = false;
        }
        eprintln!("Solar Relay MCP confirmation code: {code}");
        let data = self.data.clone();
        let allow_http = self.allow_http;
        let this = self.clone();
        tokio::spawn(async move {
            if let Err(error) = this
                .finish_pairing(data, discovery, request.id, allow_http)
                .await
            {
                eprintln!("Solar Relay MCP pairing failed: {error}");
            }
        });
        Ok(())
    }

    async fn finish_pairing(
        &self,
        data: PathBuf,
        discovery: PairingDiscovery,
        request_id: String,
        allow_http: bool,
    ) -> Result<()> {
        let identity = identity(&data, Role::Agent)?;
        let relay = Relay::new(identity, discovery.public_url.clone(), None, allow_http)?;
        loop {
            let result = relay.pairing_result(&request_id).await?;
            match result.status {
                PairingStatus::Approved => {
                    let owner = discovery
                        .owner
                        .clone()
                        .context("Pairing lost the Relay owner.")?;
                    let trust = Trust {
                        audience: discovery.public_url.clone(),
                        owner,
                    };
                    pin_trust(&data, &trust, allow_http)?;
                    relay.roster(&data, &trust).await?;
                    let mut inner = self.inner.write().await;
                    inner.trust = Some(trust);
                    inner.paired = true;
                    inner.pairing_code = None;
                    return Ok(());
                }
                PairingStatus::Rejected => bail!("The owner declined this MCP agent."),
                PairingStatus::Pending => tokio::time::sleep(Duration::from_secs(2)).await,
            }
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
            if let Ok(reply) = call(&relay, peer, request).await {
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
            if let Ok(Payload::State { details, .. }) = call(&relay, peer, payload).await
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
        match call(&relay, peer, request).await? {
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
}

fn peers<'a>(roster: &'a Roster, me: &'a PublicDevice) -> impl Iterator<Item = &'a PublicDevice> {
    std::iter::once(&roster.owner)
        .chain(roster.active_members().map(|member| &member.device))
        .filter(move |peer| peer.id != me.id)
}

async fn call(relay: &Relay, peer: &PublicDevice, payload: Payload) -> Result<Payload> {
    let envelope = relay.identity.seal(peer, &relay.audience, &payload)?;
    relay.post("/v1/messages", &envelope).await?;
    let deadline = tokio::time::Instant::now() + CALL_TIMEOUT;
    loop {
        let inbox = relay.inbox().await?;
        for message in inbox {
            if message.from != peer.id {
                continue;
            }
            if let Ok(reply) = relay.identity.open(&message, peer, &relay.audience)
                && reply.response_to() == Some(envelope.id.as_str())
            {
                let _ = relay.ack(&message.id).await;
                return Ok(reply);
            }
            let _ = relay.ack(&message.id).await;
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("The Orbit host did not reply in time.");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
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
