use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{
    Engine as _,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use serde_json::{Value, json};
use solar_lib::{
    AttachmentUpload,
    engine::{Engine, McpServerDraft, ProviderDraft},
    model::{AppEvent, Bootstrap, Conversation, Orbit},
};
use solar_providers::{ProviderKind, ProviderProfile};
use solar_relay_client::journal::{CHUNK_MAX, FILE_MAX, Journal, Part, Receipt, TOTAL_MAX};
use solar_relay_client::{Relay, RelayStatus, Trust, active_device, identity, learn_trust};
use solar_relay_protocol::{
    Ack, Attachment, Envelope, Payload, ResourceKind, Role, Roster, TaskAction,
};
use std::{collections::HashMap, env, fs::File, io::Read, path::Path, sync::Arc, time::Duration};
use tokio::{sync::broadcast, time};

#[path = "settings.rs"]
mod settings;

const PROVIDER_ID: &str = "remote-provider";
const DEFAULT_PROVIDER_URL: &str = "https://api.openai.com/v1";
const POLL_INTERVAL: Duration = Duration::from_secs(2);

pub(crate) struct Worker {
    engine: Arc<Engine>,
    orbit: Orbit,
    journal: Journal,
    events: broadcast::Receiver<AppEvent>,
    dirty: bool,
    managed_path: std::path::PathBuf,
    revision: String,
}

pub(crate) async fn run(
    data: &Path,
    configured_url: Option<&str>,
    transport: Option<&str>,
    trust_file: Option<&Path>,
    allow_http: bool,
) -> Result<()> {
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data.join("worker.lock"))?;
    lock.try_lock()
        .context("Solar Orbit is already running for this data volume")?;
    let identity = identity(data, Role::Orbit)?;
    #[cfg(target_os = "linux")]
    if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } != 0 {
        bail!("Cannot protect the Orbit process from local inspection");
    }
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
    let enrollment = async {
        let mut waiting_logged = false;
        loop {
            if let Some(trust) = learn_trust(data, trust_file, allow_http)? {
                return Ok::<_, anyhow::Error>(trust);
            }
            if !waiting_logged {
                eprintln!("Waiting for the Solar Relay owner to enroll this Orbit");
                waiting_logged = true;
            }
            time::sleep(POLL_INTERVAL).await;
        }
    };
    let trust = tokio::select! {
        result = enrollment => result?,
        _ = &mut shutdown => return Ok(()),
    };
    if let Some(configured_url) = configured_url {
        ensure!(
            solar_relay_client::canonical_url(configured_url, allow_http)? == trust.audience,
            "Configured Relay URL differs from the pinned owner record"
        );
    }
    let relay = Relay::new(identity, trust.audience.clone(), transport, allow_http)?;
    let mut worker = Worker::open(data, &relay.identity.public().id).await?;
    let result = tokio::select! {
        result = worker.poll(&relay, data, &trust) => result,
        _ = &mut shutdown => Ok(()),
    };
    worker.engine.shutdown_for_exit().await;
    result
}

async fn shutdown_signal() {
    #[cfg(unix)]
    if let Ok(mut signals) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => (),
            _ = signals.recv() => (),
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

fn env_value(key: &str) -> Option<String> {
    env::var(key).ok().filter(|value| !value.trim().is_empty())
}

fn provider_key() -> Result<Option<String>> {
    if let Some(path) = env::var_os("SOLAR_ORBIT_API_KEY_FILE") {
        let mut key = String::new();
        File::open(path)
            .context("Cannot open the Orbit provider key file")?
            .take(32_769)
            .read_to_string(&mut key)
            .context("Cannot read the Orbit provider key file")?;
        ensure!(
            key.len() <= 32_768 && !key.trim().is_empty(),
            "The Orbit provider key file is empty or too large"
        );
        return Ok(Some(key.trim().to_owned()));
    }
    Ok(env_value("SOLAR_ORBIT_API_KEY"))
}

impl Worker {
    async fn open(data: &Path, orbit_id: &str) -> Result<Self> {
        Self::open_with(
            data,
            orbit_id,
            Self::provision,
            env::var_os("SOLAR_ORBIT_MCP_CONFIG_FILE"),
        )
        .await
    }

    async fn open_with(
        data: &Path,
        orbit_id: &str,
        provision: impl FnOnce(&Engine, &mut Orbit) -> Result<()>,
        mcp_config: Option<std::ffi::OsString>,
    ) -> Result<Self> {
        let data_dir = solar_relay_client::private_dir(&data.join("engine"))?;
        let engine = Engine::open_headless(data_dir).map_err(as_error)?;
        let existing = engine.orbit(orbit_id).ok();
        let mut orbit = existing.clone().unwrap_or_else(|| Orbit {
            id: orbit_id.into(),
            name: "Remote Orbit".into(),
            role: "Assistant".into(),
            tasks: String::new(),
            personality: "Curious, clear and thoughtful".into(),
            instructions: String::new(),
            color: "#86a5d7".into(),
            avatar_seed: Some(orbit_id.into()),
            model: String::new(),
            provider_id: String::new(),
            autonomy: "workspace".into(),
            tool_grants: Vec::new(),
            project_ids: Vec::new(),
            x: None,
            y: None,
            enabled: true,
        });
        let managed_path = data.join("client-settings.json");
        let managed = managed_path.try_exists()?
            && solar_relay_client::read_local_record::<String>(&managed_path)? == orbit_id
            && existing.is_some();
        if !managed {
            provision(&engine, &mut orbit)?;
        }
        if let Some(previous) = existing
            && serde_json::to_value(previous)? == serde_json::to_value(&orbit)?
        {
            // Preserve recovered task state when no provisioning field changed.
        } else {
            orbit = engine.save_orbit(orbit).map_err(as_error)?;
        }
        if let Some(path) = mcp_config {
            let drafts: Vec<McpServerDraft> = solar_relay_client::read_record(Path::new(&path))?;
            ensure!(
                drafts.len() <= 32,
                "Configure at most 32 MCP servers on one Orbit"
            );
            for draft in drafts {
                engine.save_mcp_server(draft).await.map_err(as_error)?;
            }
        }
        for server in engine.bootstrap().map_err(as_error)?.mcp_servers {
            if server.enabled && engine.connect_mcp(&server.id).await.is_err() {
                // Connection errors can contain private provider details.
                eprintln!("A configured MCP server did not connect");
            }
        }
        let events = engine.subscribe();
        engine.start_background_services().map_err(as_error)?;
        engine.start_model_health().map_err(as_error)?;
        let journal = Journal::open(&data.join("mailbox.sqlite3"))?;
        Ok(Self {
            engine,
            orbit,
            journal,
            events,
            dirty: true,
            managed_path,
            revision: uuid::Uuid::new_v4().to_string(),
        })
    }

    fn provision(engine: &Engine, orbit: &mut Orbit) -> Result<()> {
        if let Some(name) = env_value("SOLAR_ORBIT_NAME") {
            orbit.name = name;
        }
        if let Some(model) = env_value("SOLAR_ORBIT_MODEL") {
            orbit.model = model;
        }
        if let Some(role) = env_value("SOLAR_ORBIT_ROLE") {
            orbit.role = role;
        }
        if let Some(instructions) = env_value("SOLAR_ORBIT_INSTRUCTIONS") {
            orbit.instructions = instructions;
        }
        if let Some(personality) = env_value("SOLAR_ORBIT_PERSONALITY") {
            orbit.personality = personality;
        }
        if let Some(tasks) = env_value("SOLAR_ORBIT_TASKS") {
            orbit.tasks = tasks;
        }
        if let Some(autonomy) = env_value("SOLAR_ORBIT_AUTONOMY") {
            orbit.autonomy = autonomy;
        }
        let endpoint = env_value("SOLAR_ORBIT_PROVIDER_URL");
        let key = provider_key()?;
        if !orbit.model.is_empty() || endpoint.is_some() || key.is_some() {
            let profile = engine.provider(PROVIDER_ID).ok();
            let base_url = endpoint
                .or_else(|| profile.as_ref().map(|profile| profile.base_url.clone()))
                .unwrap_or_else(|| DEFAULT_PROVIDER_URL.into());
            let draft = ProviderProfile {
                id: PROVIDER_ID.into(),
                name: "Container provider".into(),
                kind: ProviderKind::OpenAi,
                base_url,
                models: settings::models(&orbit.model),
                experimental: false,
            };
            if key.is_none()
                && profile
                    .as_ref()
                    .is_some_and(|old| old.base_url != draft.base_url)
            {
                engine.logout_provider(PROVIDER_ID).map_err(as_error)?;
            }
            if profile.as_ref() != Some(&draft) || key.is_some() {
                engine
                    .save_provider(ProviderDraft {
                        profile: draft,
                        api_key: key,
                    })
                    .map_err(as_error)?;
            }
            orbit.provider_id = PROVIDER_ID.into();
        }
        Ok(())
    }

    async fn poll(&mut self, relay: &Relay, data: &Path, trust: &Trust) -> Result<()> {
        let mut delay = POLL_INTERVAL;
        let mut connected = false;
        let mut failure = false;
        loop {
            let wait = if connected && !failure {
                POLL_INTERVAL
            } else {
                Duration::ZERO
            };
            match self.sync(relay, data, trust, wait).await {
                Ok(poll_again) => {
                    if !connected {
                        eprintln!("Solar Orbit connected to its Relay");
                        connected = true;
                    } else if failure {
                        eprintln!("Solar Orbit reconnected to its Relay");
                    }
                    failure = false;
                    delay = POLL_INTERVAL;
                    if poll_again {
                        continue;
                    }
                }
                Err(error) => {
                    if !failure {
                        eprintln!("Solar Orbit could not sync with its Relay: {error:#}");
                    }
                    failure = true;
                    delay = (delay * 2).min(Duration::from_secs(30));
                }
            }
            time::sleep(delay).await;
        }
    }

    async fn sync(
        &mut self,
        relay: &Relay,
        data: &Path,
        trust: &Trust,
        wait: Duration,
    ) -> Result<bool> {
        let inbox = relay.receive_inbox(data, trust, wait).await?;
        self.journal
            .remove_expired(chrono::Utc::now().timestamp())?;
        let pending = self.journal.has_pending()?;
        if !wait.is_zero()
            && inbox.messages.is_empty()
            && !pending
            && !self.dirty
            && self.events.is_empty()
        {
            // An idle wait needs no second round trip to fetch the same roster.
            return Ok(inbox.supports_wait);
        }
        let roster = match inbox.roster {
            Some(roster) => roster,
            None => relay.roster(data, trust).await?,
        };
        if pending {
            self.flush(relay, &roster).await?;
        }
        let mut ids = Vec::with_capacity(inbox.messages.len());
        let mut queued_bytes = 0;
        for envelope in inbox.messages {
            ids.push(envelope.id.clone());
            let Some(sender) = active_device(&roster, &envelope.from)
                .filter(|peer| is_client(peer.role) || peer.role.is_agent())
            else {
                // Queue delivery must not make an untrusted or revoked identity
                // a source of executable commands.
                continue;
            };
            let Ok(payload) = relay.identity.open(&envelope, sender, &relay.audience) else {
                continue;
            };
            let response = match self.journal.receive(&envelope)? {
                Receipt::Complete => continue,
                Receipt::Uncertain => Some(error_response(
                    &envelope.id,
                    "The Orbit received this request but could not confirm its result. Check the current conversation or task state before retrying.",
                )),
                Receipt::New => match if sender.role.is_agent() {
                    self.handle_agent(sender, &envelope, payload).await
                } else {
                    self.handle(&envelope, payload).await
                } {
                    Ok(result) => result,
                    Err(error) => Some(error_response(&envelope.id, &error.to_string())),
                },
            };
            let response = if let Some(response) = response {
                Some(relay.identity.seal(sender, &relay.audience, &response).or_else(|_| {
                    relay.identity.seal(sender, &relay.audience, &error_response(&envelope.id, "The response is too large to relay. Request a smaller history page."))
                })?)
            } else {
                None
            };
            self.journal.complete(&envelope.id, response.as_ref())?;
            // Several small attachment requests can each generate a large reply.
            // Drain those before the full batch can fill the durable outbox.
            if let Some(reply) = response {
                queued_bytes += reply.ciphertext.len();
                if queued_bytes >= 8 * 1024 * 1024 {
                    // ACK only this prefix. Recheck membership before the
                    // next large reply and let pending chat receipts out.
                    break;
                }
            }
        }
        if queued_bytes > 0 {
            self.flush(relay, &roster).await?;
        }
        // Only acknowledge after the entire batch is durable. If delivery or
        // ACK fails, receipts prevent retries from running a command twice.
        let received = !ids.is_empty();
        if received {
            relay.post("/v1/ack", &Ack { ids }).await?;
        }
        self.publish_updates(relay, &roster).await?;
        // A waiting Relay paces empty polls. Older Relays need the original
        // sleep when idle, but can drain a backlog after a successful ACK.
        Ok(inbox.supports_wait || received)
    }

    async fn flush(&self, relay: &Relay, roster: &Roster) -> Result<()> {
        let mut after = 0;
        for _ in 0..32 {
            let Some((rowid, envelope)) = self.journal.pending_after(after)? else {
                break;
            };
            after = rowid;
            if active_device(roster, &envelope.to).is_some()
                && let Err(error) = relay.post("/v1/messages", &envelope).await
            {
                if error
                    .downcast_ref::<RelayStatus>()
                    .is_some_and(|error| error.0 == reqwest::StatusCode::INSUFFICIENT_STORAGE)
                {
                    continue;
                }
                return Err(error);
            }
            self.journal.sent(&envelope.id)?;
        }
        Ok(())
    }

    async fn publish_updates(&mut self, relay: &Relay, roster: &Roster) -> Result<()> {
        let mut messages = HashMap::new();
        for _ in 0..256 {
            match self.events.try_recv() {
                Ok(AppEvent::Message(message)) => {
                    self.dirty = true;
                    messages.insert(message.id.clone(), message);
                }
                Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) => self.dirty = true,
                Err(_) => break,
            }
        }
        if !self.dirty {
            return Ok(());
        }
        let state = self.bootstrap()?;
        let mut recent: Vec<_> = messages
            .into_values()
            .filter(|message| {
                state
                    .conversations
                    .iter()
                    .any(|thread| thread.id == message.conversation_id)
            })
            .collect();
        recent.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        let after = recent.len().saturating_sub(12);
        let payload = self.state(
            None,
            json!({
                "kind": "activity",
                "orbitId": self.orbit.id,
                "configurable": true,
                "avatarSeed": self.orbit.avatar_seed,
                "color": self.orbit.color,
                "role": self.orbit.role,
                "sampledAt": chrono::Utc::now().timestamp_millis(),
                "tasks": state.tasks.into_iter().take(20).collect::<Vec<_>>(),
                "approvals": state.approvals,
                "attentionItems": state.attention_items,
                "messages": &recent[after..],
            }),
        );
        for peer in std::iter::once(&roster.owner)
            .chain(roster.active_members().map(|entry| &entry.device))
            .filter(|peer| is_client(peer.role))
        {
            let envelope = relay.identity.seal(peer, &relay.audience, &payload)?;
            // Events can be reconstructed from an encrypted status request.
            // A full offline peer mailbox must not block command receipts.
            let _ = relay.post("/v1/messages", &envelope).await;
        }
        self.dirty = false;
        Ok(())
    }

    fn bootstrap(&self) -> Result<Bootstrap> {
        let mut state = self.engine.bootstrap().map_err(as_error)?;
        state
            .conversations
            .retain(|thread| thread.lead_orbit_id == self.orbit.id);
        state.tasks.retain(|task| task.orbit_id == self.orbit.id);
        state
            .approvals
            .retain(|approval| approval.orbit_id == self.orbit.id);
        state
            .attention_items
            .retain(|item| item.orbit_id == self.orbit.id);
        state
            .routines
            .retain(|routine| routine.orbit_id == self.orbit.id);
        for routine in &mut state.routines {
            routine.strip_host_metadata();
        }
        Ok(state)
    }

    fn conversation(&self, requested: Option<&str>) -> Result<String> {
        if let Some(id) = requested {
            ensure!(
                self.bootstrap()?
                    .conversations
                    .iter()
                    .any(|thread| thread.id == id),
                "The requested conversation is unavailable on this Orbit"
            );
            Ok(id.to_owned())
        } else {
            Ok(self
                .engine
                .open_main_thread(&self.orbit.id)
                .map_err(as_error)?
                .id)
        }
    }

    fn state(&self, request_id: Option<String>, details: Value) -> Payload {
        Payload::State {
            request_id,
            name: self.orbit.name.clone(),
            version: env!("CARGO_PKG_VERSION").into(),
            details,
        }
    }

    fn thread_page(
        &self,
        request_id: &str,
        routine_id: Option<&str>,
        before: Option<&str>,
        limit: Option<u16>,
    ) -> Result<Payload> {
        let mut threads = ordered_threads(self.bootstrap()?.conversations);
        if let Some(routine_id) = routine_id {
            self.engine
                .require_relay_routine(&self.orbit.id, routine_id)
                .map_err(as_error)?;
            threads.retain(|thread| thread.routine_id.as_deref() == Some(routine_id));
            for thread in &mut threads {
                thread.project_id = None;
            }
        }
        let working = self
            .engine
            .working_thread_ids(std::slice::from_ref(&self.orbit.id))
            .map_err(as_error)?;
        let active_conversations: Vec<_> = threads
            .iter()
            .filter(|thread| working.contains(&thread.id))
            .collect();
        let start = if let Some(cursor) = before {
            threads
                .iter()
                .position(|thread| thread.id == cursor)
                .context("That thread cursor expired. Request the first page again.")?
                + 1
        } else {
            0
        };
        let last = (start + usize::from(limit.unwrap_or(64).clamp(1, 100))).min(threads.len());
        let next_cursor = (last < threads.len()).then(|| &threads[last - 1].id);
        Ok(self.state(
            Some(request_id.to_owned()),
            json!({
                "kind": "threads",
                "conversations": &threads[start..last],
                "nextCursor": next_cursor,
                "activeConversations": active_conversations,
            }),
        ))
    }

    async fn handle_agent(
        &mut self,
        sender: &solar_relay_protocol::PublicDevice,
        envelope: &Envelope,
        payload: Payload,
    ) -> Result<Option<Payload>> {
        let engine = self.engine.clone();
        if !solar_lib::standin::permits_orbit(&engine, &sender.id, &self.orbit.id)
            .map_err(|error| anyhow!(error))?
        {
            bail!("This MCP agent cannot use that Orbit.");
        }
        match payload {
            Payload::Ping => Ok(Some(Payload::Pong {
                request_id: envelope.id.clone(),
            })),
            Payload::Discover { .. } => Ok(Some(self.state(
                Some(envelope.id.clone()),
                json!({
                    "kind": "status",
                    "orbitId": self.orbit.id,
                    "role": self.orbit.role,
                    "color": self.orbit.color,
                    "avatarSeed": self.orbit.avatar_seed,
                }),
            ))),
            Payload::AgentApprovals { orbit_id } => {
                if orbit_id.as_deref().is_some_and(|id| id != self.orbit.id) {
                    bail!("This MCP agent cannot use that Orbit.");
                }
                let approvals = solar_lib::standin::pending_approvals(
                    &engine,
                    &sender.id,
                    Some(&self.orbit.id),
                )
                .map_err(|error| anyhow!(error))?;
                Ok(Some(self.state(
                    Some(envelope.id.clone()),
                    json!({"kind":"agentApprovals","approvals": approvals}),
                )))
            }
            Payload::StandInHistory { orbit_id } => {
                if orbit_id.as_deref().is_some_and(|id| id != self.orbit.id) {
                    bail!("This MCP agent cannot use that Orbit.");
                }
                let items = solar_lib::standin::history(&engine, Some(&self.orbit.id))
                    .map_err(|error| anyhow!(error))?;
                Ok(Some(self.state(
                    Some(envelope.id.clone()),
                    json!({"kind":"standInHistory","items": items}),
                )))
            }
            Payload::Chat {
                text,
                conversation_id,
                attachments,
                attachment_transfers,
                ..
            } => {
                ensure!(
                    !self.orbit.model.is_empty(),
                    "Open this Orbit’s settings to choose its AI connection and model before starting a chat."
                );
                let thread = solar_lib::standin::agent_thread(&engine, &sender.id, &self.orbit.id)
                    .map_err(|error| anyhow!(error))?;
                if conversation_id.as_deref().is_some_and(|id| id != thread.id) {
                    bail!("That conversation does not belong to this MCP agent.");
                }
                let uploads = self.uploads(&envelope.from, attachments, &attachment_transfers)?;
                let ids = if uploads.is_empty() {
                    Vec::new()
                } else {
                    self.engine
                        .stage_chat_files(&thread.id, uploads)
                        .map_err(as_error)?
                        .into_iter()
                        .map(|attachment| attachment.id)
                        .collect()
                };
                let submission = self
                    .engine
                    .submit_chat_message_to(&thread.id, text, ids, None)
                    .map_err(as_error)?;
                if !attachment_transfers.is_empty() {
                    let _ = self
                        .journal
                        .delete_files(&envelope.from, &attachment_transfers);
                }
                Ok(Some(self.state(
                    Some(envelope.id.clone()),
                    json!({
                        "kind": "chatAccepted",
                        "conversationId": thread.id,
                        "submission": submission,
                    }),
                )))
            }
            Payload::Status {
                conversation_id,
                before,
                limit,
            } => {
                let thread = solar_lib::standin::agent_thread(&engine, &sender.id, &self.orbit.id)
                    .map_err(|error| anyhow!(error))?;
                if conversation_id.as_deref().is_some_and(|id| id != thread.id) {
                    bail!("That conversation does not belong to this MCP agent.");
                }
                self.handle(
                    envelope,
                    Payload::Status {
                        conversation_id: Some(thread.id),
                        before,
                        limit,
                    },
                )
                .await
            }
            Payload::Threads { .. } => {
                let thread = solar_lib::standin::agent_thread(&engine, &sender.id, &self.orbit.id)
                    .map_err(|error| anyhow!(error))?;
                Ok(Some(self.state(
                    Some(envelope.id.clone()),
                    json!({
                        "kind": "threads",
                        "conversations": [thread],
                        "nextCursor": null,
                        "activeConversations": [],
                    }),
                )))
            }
            Payload::Approval {
                approval_id,
                allow,
                reviewed_command,
                reason,
            } => {
                let approval = self
                    .bootstrap()?
                    .approvals
                    .into_iter()
                    .find(|approval| approval.id == approval_id)
                    .context("This approval is no longer pending")?;
                let reason = solar_lib::standin::require_stand_in(
                    &engine,
                    sender,
                    &approval,
                    reason.as_deref(),
                )
                .map_err(|error| anyhow!(error))?;
                self.engine
                    .resolve_reviewed_approval(&approval_id, allow, reviewed_command || allow)
                    .map_err(as_error)?;
                solar_lib::standin::record_decision(&engine, sender, &approval, allow, &reason)
                    .map_err(|error| anyhow!(error))?;
                Ok(Some(self.state(
                    Some(envelope.id.clone()),
                    json!({"kind":"approvalResolved","approvalId":approval_id,"standIn": true}),
                )))
            }
            Payload::Secret { .. }
            | Payload::ContainerSettings { .. }
            | Payload::StandIn { .. }
            | Payload::AgentGrant { .. }
            | Payload::OrbitResources { .. }
            | Payload::ProjectDiff { .. }
            | Payload::RoutineThreads { .. }
            | Payload::Terminal { .. }
            | Payload::OpenTunnel { .. }
            | Payload::Action { .. } => {
                bail!("This MCP agent is not allowed to perform that action.")
            }
            _ => bail!("This MCP agent is not allowed to perform that action."),
        }
    }

    async fn handle(&mut self, envelope: &Envelope, payload: Payload) -> Result<Option<Payload>> {
        let id = &envelope.id;
        let reply = match payload {
            Payload::Ping => Payload::Pong {
                request_id: id.clone(),
            },
            Payload::Status {
                conversation_id,
                before,
                limit,
            } => {
                let conversation_id = self.conversation(conversation_id.as_deref())?;
                let mut state = self.bootstrap()?;
                let resumable = self
                    .engine
                    .relay_thread_tasks(&self.orbit.id, &conversation_id)
                    .map_err(as_error)?
                    .into_iter()
                    .find(|task| task.can_resume);
                for task in &mut state.tasks {
                    if task.conversation_id == conversation_id {
                        task.can_resume = resumable
                            .as_ref()
                            .is_some_and(|resumable| resumable.id == task.id);
                    }
                }
                let mut conversations = ordered_threads(state.conversations);
                let (checklist, checklist_truncated) = if before.is_none() {
                    self.engine
                        .relay_checklist(
                            &conversation_id,
                            |orbit_id| orbit_id == self.orbit.id,
                            |thread_id| conversations.iter().any(|thread| thread.id == thread_id),
                        )
                        .map_err(as_error)?
                } else {
                    (Vec::new(), false)
                };
                conversations.truncate(64);
                let messages = self
                    .engine
                    .message_page(&conversation_id, before.as_deref(), limit.unwrap_or(24))
                    .map_err(as_error)?;
                self.state(Some(id.clone()), json!({
                    "kind": "status",
                    "configurable": true,
                    "orbitId": self.orbit.id,
                    "avatarSeed": self.orbit.avatar_seed,
                    "color": self.orbit.color,
                    "role": self.orbit.role,
                    "model": self.orbit.model,
                    // Custom endpoints may run without authentication. Only
                    // show the chat's setup prompt for an incomplete profile.
                    "providerConnected": !self.orbit.model.is_empty() && state.providers.iter().any(|p| {
                        p.profile.id == self.orbit.provider_id
                            && (p.connected || p.profile.base_url.trim_end_matches('/') != DEFAULT_PROVIDER_URL)
                    }),
                    "conversationId": conversation_id,
                    "conversations": conversations,
                    "messages": messages,
                    "tasks": state.tasks,
                    "checklistItems": checklist,
                    "checklistTruncated": checklist_truncated,
                    "approvals": state.approvals,
                    "routines": state.routines,
                    "attentionItems": state.attention_items,
                }))
            }
            request @ Payload::Secret { .. } => self
                .engine
                .relay_vault_request(&self.orbit.id, id, request, None)
                .await
                .map_err(as_error)?,
            Payload::ContainerSettings {
                orbit_id,
                expires_at,
                update,
            } => self.handle_settings(id, &orbit_id, expires_at, update)?,
            Payload::StandIn {
                orbit_id,
                expires_at,
                update,
            } => {
                ensure!(orbit_id == self.orbit.id, "Stand-in belongs to this Orbit");
                ensure!(
                    expires_at > chrono::Utc::now().timestamp()
                        && expires_at <= chrono::Utc::now().timestamp() + 5 * 60,
                    "Stand-in request expired"
                );
                let policy = if let Some(update) = update {
                    solar_lib::standin::apply_update(&self.engine, &orbit_id, &update)
                        .map_err(|error| anyhow!(error))?
                } else {
                    solar_lib::standin::policy(&self.engine, &orbit_id)
                        .map_err(|error| anyhow!(error))?
                };
                self.state(Some(id.clone()), json!({"kind":"standIn","policy": policy}))
            }
            Payload::AgentGrant {
                device_id,
                expires_at,
                update,
            } => {
                ensure!(
                    expires_at > chrono::Utc::now().timestamp()
                        && expires_at <= chrono::Utc::now().timestamp() + 5 * 60,
                    "MCP agent grant expired"
                );
                let grant = if let Some(update) = update {
                    solar_lib::standin::save_grant(&self.engine, &update)
                        .map_err(|error| anyhow!(error))?
                } else {
                    solar_lib::standin::grant(&self.engine, &device_id)
                        .map_err(|error| anyhow!(error))?
                        .context("That MCP agent is not configured on this host.")?
                };
                self.state(
                    Some(id.clone()),
                    json!({"kind":"agentGrant","grant": grant}),
                )
            }
            Payload::StandInHistory { orbit_id } => {
                let items = solar_lib::standin::history(
                    &self.engine,
                    orbit_id.as_deref().or(Some(self.orbit.id.as_str())),
                )
                .map_err(|error| anyhow!(error))?;
                self.state(
                    Some(id.clone()),
                    json!({"kind":"standInHistory","items": items}),
                )
            }
            Payload::Threads { before, limit } => {
                self.thread_page(id, None, before.as_deref(), limit)?
            }
            Payload::RoutineThreads {
                routine_id,
                before,
                limit,
            } => self.thread_page(id, Some(&routine_id), before.as_deref(), limit)?,
            Payload::OrbitResources { kind, before } => {
                let orbit_id = &self.orbit.id;
                let shared = |id: &str| id == orbit_id;
                let details = match kind {
                    ResourceKind::Memories => {
                        self.engine
                            .relay_memories_page(orbit_id, before.as_deref(), shared)
                    }
                    ResourceKind::Skills => {
                        self.engine
                            .relay_skills_page(orbit_id, before.as_deref(), shared)
                    }
                    ResourceKind::Routines => {
                        self.engine.relay_routines_page(orbit_id, before.as_deref())
                    }
                    ResourceKind::Secrets => {
                        self.engine.relay_secrets_page(orbit_id, before.as_deref())
                    }
                    ResourceKind::Projects => {
                        self.engine
                            .relay_projects_page(orbit_id, before.as_deref())
                            .await
                    }
                }
                .map_err(as_error)?;
                self.state(Some(id.clone()), details)
            }
            Payload::ProjectDiff { project_id } => {
                let details = self
                    .engine
                    .relay_project_diff(&self.orbit.id, &project_id)
                    .await
                    .map_err(as_error)?;
                self.state(Some(id.clone()), details)
            }
            Payload::Chat {
                text,
                conversation_id,
                recipient_orbit_id,
                attachments,
                attachment_transfers,
            } => {
                ensure!(
                    !self.orbit.model.is_empty(),
                    "Open this Orbit’s settings to choose its AI connection and model before starting a chat."
                );
                let conversation_id = self.conversation(conversation_id.as_deref())?;
                let uploads = self.uploads(&envelope.from, attachments, &attachment_transfers)?;
                let ids = if uploads.is_empty() {
                    Vec::new()
                } else {
                    self.engine
                        .stage_chat_files(&conversation_id, uploads)
                        .map_err(as_error)?
                        .into_iter()
                        .map(|attachment| attachment.id)
                        .collect()
                };
                let submission = self
                    .engine
                    .submit_chat_message_to(&conversation_id, text, ids, recipient_orbit_id)
                    .map_err(as_error)?;
                if !attachment_transfers.is_empty() {
                    let _ = self
                        .journal
                        .delete_files(&envelope.from, &attachment_transfers);
                }
                self.state(Some(id.clone()), json!({
                    "kind": "chatAccepted", "conversationId": conversation_id, "submission": submission,
                }))
            }
            Payload::FilePart {
                transfer_id,
                index,
                total,
                name,
                data,
            } => {
                let bytes = decode(&data, CHUNK_MAX)?;
                self.journal.write_part(Part {
                    owner: &envelope.from,
                    transfer_id: &transfer_id,
                    index,
                    total,
                    name: &name,
                    bytes: &bytes,
                    now: chrono::Utc::now().timestamp(),
                })?;
                return Ok(None);
            }
            Payload::AttachmentRequest {
                conversation_id,
                attachment_id,
            } => {
                self.conversation(Some(&conversation_id))?;
                let (record, bytes) = self
                    .engine
                    .read_chat_file(&conversation_id, &attachment_id)
                    .map_err(as_error)?;
                Payload::File {
                    request_id: Some(id.clone()),
                    name: record.name,
                    data: BASE64_URL_SAFE_NO_PAD.encode(bytes),
                }
            }
            Payload::Approval {
                approval_id,
                allow,
                reviewed_command,
                reason: _,
            } => {
                ensure!(
                    self.bootstrap()?
                        .approvals
                        .iter()
                        .any(|approval| approval.id == approval_id),
                    "This approval is no longer pending"
                );
                self.engine
                    .resolve_reviewed_approval(&approval_id, allow, reviewed_command)
                    .map_err(as_error)?;
                self.state(
                    Some(id.clone()),
                    json!({"kind":"approvalResolved","approvalId":approval_id}),
                )
            }
            Payload::Action { task_id, action } => {
                ensure!(
                    self.engine
                        .task(&task_id)
                        .map_err(as_error)?
                        .is_some_and(|task| task.orbit_id == self.orbit.id),
                    "The requested task is unavailable on this Orbit"
                );
                match action {
                    TaskAction::Stop => {
                        self.engine.stop_task(&task_id).map_err(as_error)?;
                        self.state(
                            Some(id.clone()),
                            json!({"kind":"stopRequested","taskId":task_id}),
                        )
                    }
                    TaskAction::Resume => {
                        let task = self.engine.resume_task(&task_id).map_err(as_error)?;
                        self.state(Some(id.clone()), json!({"kind":"taskResumed","task":task}))
                    }
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(reply))
    }

    fn uploads(
        &self,
        sender: &str,
        inline: Vec<Attachment>,
        transfers: &[String],
    ) -> Result<Vec<AttachmentUpload>> {
        ensure!(
            inline.len().saturating_add(transfers.len()) <= 8,
            "Attach at most eight files per message"
        );
        let mut budget = TOTAL_MAX;
        let mut uploads = Vec::new();
        for attachment in inline {
            let bytes = decode(&attachment.data, FILE_MAX)?;
            budget = budget
                .checked_sub(bytes.len())
                .context("Attachments total more than 20 MiB")?;
            uploads.push(AttachmentUpload {
                name: attachment.name,
                data_base64: BASE64_STANDARD.encode(bytes),
            });
        }
        for (name, bytes) in self.journal.read_files(sender, transfers, budget)? {
            uploads.push(AttachmentUpload {
                name,
                data_base64: BASE64_STANDARD.encode(bytes),
            });
        }
        Ok(uploads)
    }
}

pub(crate) fn is_client(role: Role) -> bool {
    matches!(role, Role::Owner | Role::Client)
}

fn ordered_threads(mut threads: Vec<Conversation>) -> Vec<Conversation> {
    threads.sort_by(|a, b| {
        b.main_thread
            .cmp(&a.main_thread)
            .then(b.created_at.cmp(&a.created_at))
            .then(a.id.cmp(&b.id))
    });
    threads
}

fn decode(data: &str, limit: usize) -> Result<Vec<u8>> {
    ensure!(
        data.len() <= limit.div_ceil(3) * 4,
        "Attachment exceeds its byte limit"
    );
    let bytes = BASE64_URL_SAFE_NO_PAD
        .decode(data)
        .context("Invalid attachment encoding")?;
    ensure!(bytes.len() <= limit, "Attachment exceeds its byte limit");
    Ok(bytes)
}

fn as_error(error: String) -> anyhow::Error {
    anyhow!(error)
}

fn error_response(id: &str, error: &str) -> Payload {
    Payload::ChatResult {
        request_id: id.into(),
        conversation_id: None,
        text: String::new(),
        error: Some(error.into()),
    }
}

#[cfg(test)]
mod vault_tests {
    use super::*;
    use solar_relay_protocol::{Identity, SecretAction, SecretChange, SecretContent, SecretKind};
    const RELAY: &str = "https://relay.example.test";

    #[tokio::test]
    async fn paired_client_can_update_only_its_target_container_vault() {
        let data = tempfile::tempdir().unwrap();
        let host = Identity::generate(Role::Orbit);
        let viewer = Identity::generate(Role::Client);
        let id = &host.public().id;
        let mut worker = Worker::open_with(data.path(), id, |_, _| Ok(()), None)
            .await
            .unwrap();
        let change = |target: &str, change: SecretChange| Payload::Secret {
            orbit_id: target.into(),
            expires_at: chrono::Utc::now().timestamp() + 30,
            action: SecretAction::Change(Box::new(change)),
        };
        let exec = async |worker: &mut Worker, payload: Payload| {
            let message = viewer.seal(host.public(), RELAY, &payload).unwrap();
            let request = host.open(&message, viewer.public(), RELAY).unwrap();
            worker.handle(&message, request).await
        };
        let save = SecretChange::Save {
            id: None,
            revision: None,
            name: "API".into(),
            kind: SecretKind::Password,
            value: Some("fixture-only-password".into()),
            data_base64: None,
            file_name: None,
        };
        assert!(
            exec(&mut worker, change("another", save.clone()))
                .await
                .is_err()
        );
        assert!(matches!(
            exec(&mut worker, change(id, save)).await.unwrap(),
            Some(Payload::SecretResult { code: None, .. })
        ));
        let list = Payload::OrbitResources {
            kind: ResourceKind::Secrets,
            before: None,
        };
        let Some(Payload::State { details, .. }) = exec(&mut worker, list).await.unwrap() else {
            panic!()
        };
        assert_eq!(details["canManageSecrets"], true);
        assert_eq!(details["items"][0]["name"], "API");
        assert_eq!(details["items"][0]["canReveal"], true);
        assert!(!details.to_string().contains("fixture-only-password"));
        let read = |target: &str, kind, expires_at| Payload::Secret {
            orbit_id: target.to_owned(),
            expires_at,
            action: SecretAction::Reveal {
                id: details["items"][0]["id"].as_str().unwrap().into(),
                revision: details["items"][0]["revision"].as_str().unwrap().into(),
                kind,
            },
        };
        let expires = chrono::Utc::now().timestamp() + 30;
        for request in [
            read("another", SecretKind::Password, expires),
            read(id, SecretKind::Password, 0),
            read(id, SecretKind::Text, expires),
        ] {
            assert!(exec(&mut worker, request).await.is_err());
        }
        let reply = exec(&mut worker, read(id, SecretKind::Password, expires))
            .await
            .unwrap();
        assert!(matches!(&reply, Some(Payload::SecretValue {
            content: SecretContent::Password { value }, ..
        }) if value == "fixture-only-password"));
        assert!(!format!("{reply:?}").contains("fixture-only-password"));
        let delete = SecretChange::Delete {
            id: details["items"][0]["id"].as_str().unwrap().into(),
            revision: details["items"][0]["revision"].as_str().unwrap().into(),
        };
        exec(&mut worker, change(id, delete)).await.unwrap();
        assert!(
            exec(&mut worker, read(id, SecretKind::Password, expires))
                .await
                .is_err()
        );
        assert_eq!(
            worker.engine.relay_secrets_page(id, None).unwrap()["items"],
            json!([])
        );
        worker.engine.shutdown_for_exit().await;
    }
}
