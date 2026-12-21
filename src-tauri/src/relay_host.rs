//! Executes paired-device requests for Sprites and Teams shared with this Relay.
use crate::{
    AttachmentUpload,
    engine::{Engine, validate_id, validate_text},
    model::{AppEvent, AttentionItem, Conversation, Orbit, Task},
    relay_sharing::{RelayShareScope, read_locked, sharing_scope},
};
use base64::{
    Engine as _,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use serde_json::{Value, json};
use solar_relay_client::{
    Relay,
    journal::{CHUNK_MAX, FILE_MAX, Journal, Part, TOTAL_MAX},
};
use solar_relay_protocol::{
    Attachment, HostedSprite, HostedTeam, Payload, PublicDevice, RelayAttention, ResourceKind,
    Role, TaskAction,
};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};
use tokio::sync::broadcast::{Receiver, error::TryRecvError};

const DISCOVERY_CLOCK_WINDOW_SECONDS: i64 = 5 * 60;
const INITIAL_THREAD_LIMIT: usize = 64;
const DEFAULT_HISTORY_PAGE: u16 = 24;

pub(crate) struct RelayHost {
    engine: Arc<Engine>,
    connection: Option<(String, bool)>,
    events: Mutex<Receiver<AppEvent>>,
    attention: Mutex<AttentionSource>,
}

#[derive(Clone, Copy)]
struct Target<'a> {
    sprite: &'a Orbit,
    team: Option<&'a Conversation>,
}

impl Target<'_> {
    fn id(&self) -> &str {
        self.team
            .map_or(self.sprite.id.as_str(), |team| team.id.as_str())
    }

    fn name(&self) -> &str {
        self.team
            .map_or(self.sprite.name.as_str(), |team| team.title.as_str())
    }

    fn contains(&self, sprite_id: &str) -> bool {
        self.team.map_or(self.sprite.id == sprite_id, |team| {
            team.sprite_ids.iter().any(|id| id == sprite_id)
        })
    }
}

struct AttentionSource {
    events: Receiver<AttentionItem>,
    pending: Vec<AttentionItem>,
}

impl RelayHost {
    pub(crate) fn session_host(&self, relay_id: &str, legacy: bool) -> Self {
        let mut host = Self::new(self.engine.clone());
        host.connection = Some((relay_id.to_owned(), legacy));
        if legacy {
            let _ = sharing_scope(&self.engine, relay_id, legacy);
        }
        host
    }

    pub(crate) fn new(engine: Arc<Engine>) -> Self {
        let events = Mutex::new(engine.subscribe());
        let attention = Mutex::new(AttentionSource {
            events: engine.attention_created.subscribe(),
            pending: Vec::new(),
        });
        Self {
            engine,
            connection: None,
            events,
            attention,
        }
    }

    pub(crate) fn retain_control_peers(&self, peers: &[String]) {
        if let Some((relay, _)) = &self.connection {
            self.engine.terminals.retain_peers(relay, peers);
            self.engine.remote_browser.retain_peers(relay, peers);
            self.engine.tunnels.retain_peers(relay, peers);
        }
    }

    fn scope(&self) -> Result<RelayShareScope, String> {
        let (relay_id, legacy) = self
            .connection
            .as_ref()
            .ok_or("Relay sharing is unavailable.")?;
        sharing_scope(&self.engine, relay_id, *legacy)
    }

    /// The mailbox pump validates the current roster and opens the authenticated
    /// envelope before dispatch. Live terminal and browser traffic skips journals.
    pub(crate) async fn handle(
        &self,
        relay: &Relay,
        sender: &PublicDevice,
        request_id: &str,
        payload: Payload,
        journal: &mut Journal,
    ) -> Result<Option<Payload>, String> {
        let host = relay.identity.public();
        if !paired_user(host.role)
            || !paired_user(sender.role)
            || sender.id == host.id
            || self
                .connection
                .as_ref()
                .is_none_or(|(relay_id, _)| relay_id != &relay.audience)
        {
            return Ok(None);
        }
        self.engine.ensure_running()?;
        match payload {
            Payload::Discover { expires_at } if valid_discovery(expires_at) => {
                Ok(Some(Payload::HostInventory {
                    request_id: request_id.to_owned(),
                    host_name: host_name(&host.id),
                    version: env!("CARGO_PKG_VERSION").into(),
                    sprites: self.inventory(&self.scope()?)?,
                }))
            }
            Payload::DiscoverTeams { expires_at } if valid_discovery(expires_at) => {
                Ok(Some(Payload::HostTeams {
                    request_id: request_id.to_owned(),
                    host_name: host_name(&host.id),
                    teams: self
                        .teams(&self.scope()?)?
                        .into_iter()
                        .map(hosted_team)
                        .collect(),
                }))
            }
            Payload::ForSprite { sprite_id, payload } if payload.is_sprite_request() => {
                validate_id(&sprite_id)?;
                if let Payload::SpriteResources { kind, before } = &*payload
                    && *kind != ResourceKind::Projects
                {
                    return self
                        .sprite_resources(&sprite_id, request_id, *kind, before.as_deref())
                        .map(Some);
                }
                if let Payload::Terminal { expires_at, action } = *payload {
                    let (_, legacy) = self.connection.as_ref().ok_or("No Relay connection.")?;
                    let access = crate::relay_terminal::Access::Paired {
                        relay: &relay.audience,
                        legacy: *legacy,
                        host: &host.id,
                        device: &sender.id,
                        expires_at,
                    };
                    let details = self
                        .engine
                        .terminal_action(&sprite_id, access, action)
                        .await?;
                    let sprite = self.engine.orbit(&sprite_id)?;
                    return Ok(Some(state(
                        Target {
                            sprite: &sprite,
                            team: None,
                        },
                        request_id,
                        details,
                    )));
                }
                let scope = self.scope()?;
                if !scope.permits_sprite(&sprite_id) {
                    return Err("This Sprite is unavailable on this Relay.".into());
                }
                let sprite = self.engine.orbit(&sprite_id)?;
                let target = Target {
                    sprite: &sprite,
                    team: None,
                };
                let (_, legacy) = self.connection.as_ref().ok_or("No Relay connection.")?;
                if matches!(*payload, Payload::Secret { .. }) {
                    return self
                        .engine
                        .relay_vault_request(
                            &sprite_id,
                            request_id,
                            *payload,
                            Some((relay.audience.clone(), *legacy)),
                        )
                        .await
                        .map(Some);
                }
                let browser_peer = || crate::relay_browser::Peer {
                    relay: relay.audience.clone(),
                    host: host.id.clone(),
                    device: sender.id.clone(),
                    sprite: sprite_id.clone(),
                };
                if let Payload::OpenTunnel {
                    expires_at,
                    session_id,
                } = *payload
                {
                    let keys = self
                        .engine
                        .open_host_tunnel(relay, browser_peer(), *legacy, session_id, expires_at)
                        .await?;
                    return Ok(Some(Payload::TunnelReady {
                        request_id: request_id.to_owned(),
                        keys: Box::new(keys),
                    }));
                }
                if let Payload::Browser { expires_at, action } = *payload {
                    if let solar_relay_protocol::BrowserAction::Open {
                        approval_id: Some(id),
                    } = &action
                        && !self.pending_handoff(target, id)?
                    {
                        return Err("That approval is not a browser handoff.".into());
                    }
                    let reply = self
                        .engine
                        .remote_browser_action(
                            &browser_peer(),
                            *legacy,
                            request_id,
                            expires_at,
                            action,
                        )
                        .await?;
                    return Ok(Some(Payload::BrowserResult {
                        request_id: request_id.to_owned(),
                        reply,
                    }));
                }
                if let Payload::Approval {
                    approval_id,
                    allow: true,
                } = payload.as_ref()
                    && self.pending_handoff(target, approval_id)?
                {
                    self.engine
                        .approve_remote_browser(&browser_peer(), *legacy, approval_id)?;
                    return Ok(Some(state(
                        target,
                        request_id,
                        json!({
                            "kind":"approvalResolved","spriteId":sprite_id,"approvalId":approval_id,
                        }),
                    )));
                }
                let mut reply = self
                    .handle_target(target, sender, request_id, *payload, journal)
                    .await?;
                if let Some(Payload::State { details, .. }) = &mut reply
                    && details["kind"] == "status"
                {
                    details["terminalEnabled"] =
                        json!(scope.permits_terminal(&sprite_id, &host.id));
                    details["tunnelEnabled"] = json!(
                        !self.engine.headless && scope.tunnel(&sprite_id, &host.id).is_some()
                    );
                    details["browserEnabled"] =
                        json!(!self.engine.headless && scope.permits_browser(&sprite_id, &host.id));
                }
                Ok(reply)
            }
            Payload::ForTeam { team_id, payload } if payload.is_sprite_request() => {
                if matches!(
                    *payload,
                    Payload::SpriteResources { .. }
                        | Payload::RoutineThreads { .. }
                        | Payload::ProjectDiff { .. }
                        | Payload::Terminal { .. }
                        | Payload::Browser { .. }
                        | Payload::OpenTunnel { .. }
                        | Payload::Secret { .. }
                ) {
                    return Err("Open the shared Sprite to view its resources.".into());
                }
                validate_id(&team_id)?;
                let scope = self.scope()?;
                let team = self
                    .engine
                    .store
                    .get::<Conversation>("conversations", &team_id)?
                    .filter(|team| scope.permits_team(team))
                    .ok_or("This Team is unavailable on this Relay.")?;
                let sprite = self.engine.orbit(&team.lead_sprite_id)?;
                self.handle_target(
                    Target {
                        sprite: &sprite,
                        team: Some(&team),
                    },
                    sender,
                    request_id,
                    *payload,
                    journal,
                )
                .await
            }
            _ => Ok(None),
        }
    }

    fn sprite_resources(
        &self,
        sprite_id: &str,
        request_id: &str,
        kind: ResourceKind,
        before: Option<&str>,
    ) -> Result<Payload, String> {
        let (relay_id, legacy) = self
            .connection
            .as_ref()
            .ok_or("Relay sharing is unavailable.")?;
        let _sharing = self
            .engine
            .conversation_creation
            .lock()
            .map_err(|_| "Relay sharing is unavailable.")?;
        let scope = read_locked(&self.engine, relay_id, *legacy)?;
        if !scope.permits_sprite(sprite_id) {
            return Err("This Sprite is unavailable on this Relay.".into());
        }
        let shared = |id: &str| scope.permits_sprite(id);
        let details = match kind {
            ResourceKind::Memories => self.engine.relay_memories_page(sprite_id, before, shared)?,
            ResourceKind::Skills => self.engine.relay_skills_page(sprite_id, before, shared)?,
            ResourceKind::Routines => self.engine.relay_routines_page(sprite_id, before)?,
            ResourceKind::Secrets => self.engine.relay_secrets_page(sprite_id, before)?,
            ResourceKind::Projects => {
                return Err("Project lists require a direct Sprite request.".into());
            }
        };
        let sprite = self.engine.orbit(sprite_id)?;
        Ok(state(
            Target {
                sprite: &sprite,
                team: None,
            },
            request_id,
            details,
        ))
    }

    fn enabled_sprites(&self) -> Result<Vec<Orbit>, String> {
        Ok(self
            .engine
            .store
            .list::<Orbit>("orbits")?
            .into_iter()
            .filter(|sprite| sprite.enabled)
            .collect())
    }

    fn inventory(&self, scope: &RelayShareScope) -> Result<Vec<HostedSprite>, String> {
        let mut sprites = self.enabled_sprites()?;
        sprites.retain(|sprite| scope.permits_sprite(&sprite.id));
        sprites.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(sprites.into_iter().map(hosted_sprite).collect())
    }

    pub(crate) fn inventory_for_relay(
        &self,
        relay_id: &str,
        legacy: bool,
    ) -> Result<Vec<HostedSprite>, String> {
        self.inventory(&sharing_scope(&self.engine, relay_id, legacy)?)
    }

    fn teams(&self, scope: &RelayShareScope) -> Result<Vec<Conversation>, String> {
        let mut teams = self.engine.store.list::<Conversation>("conversations")?;
        teams.retain(|team| scope.permits_team(team));
        teams.sort_by(|a, b| a.title.cmp(&b.title).then(a.id.cmp(&b.id)));
        Ok(teams)
    }

    pub(crate) fn publish_attention(
        &self,
        publish: impl FnOnce(Vec<RelayAttention>, Vec<String>) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let scope = self.scope().map_err(anyhow::Error::msg)?;
        let mut source = self
            .attention
            .lock()
            .map_err(|_| anyhow::anyhow!("Relay attention is unavailable"))?;
        while source.pending.len() < 64 {
            match source.events.try_recv() {
                Ok(item) => source.pending.push(item),
                Err(TryRecvError::Lagged(_)) => continue,
                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
            }
        }
        let pending_approvals: Vec<_> = self
            .engine
            .approvals
            .lock()
            .map_err(|_| anyhow::anyhow!("Approvals are unavailable"))?
            .values()
            .map(|(approval, _)| approval.clone())
            .collect();
        let mut approvals = Vec::new();
        for approval in pending_approvals {
            if let Some(task) = self
                .engine
                .task(&approval.task_id)
                .map_err(anyhow::Error::msg)?
                && self
                    .conversation_target(&scope, &task.conversation_id, Some(&approval.sprite_id))
                    .map_err(anyhow::Error::msg)?
                    .is_some()
            {
                approvals.push(approval.id);
            }
        }
        approvals.sort_unstable();
        let mut items = Vec::new();
        for item in &source.pending {
            if item.kind == "approval"
                && item.id.strip_prefix("approval:").is_none_or(|id| {
                    approvals
                        .binary_search_by(|approval| approval.as_str().cmp(id))
                        .is_err()
                })
            {
                continue;
            }
            let Some((target_id, team)) = self
                .conversation_target(&scope, &item.conversation_id, Some(&item.sprite_id))
                .map_err(anyhow::Error::msg)?
            else {
                continue;
            };
            let Some(sprite) = self
                .engine
                .store
                .get::<Orbit>("orbits", &item.sprite_id)
                .map_err(anyhow::Error::msg)?
                .filter(|sprite| sprite.enabled)
            else {
                continue;
            };
            let mut sprite = hosted_sprite(sprite);
            if let Some(team) = team {
                sprite.id = target_id;
                sprite.name = team.title;
                sprite.role = "Team".into();
            }
            items.push(RelayAttention {
                id: item.id.clone(),
                sprite,
                conversation_id: item.conversation_id.clone(),
                kind: item.kind.clone(),
                title: item.title.clone(),
                created_at: item.created_at.clone(),
            });
        }
        publish(items, approvals)?;
        source.pending.clear();
        Ok(())
    }

    /// A coalesced, content-free hint. The paired device fetches history or
    /// approvals only for the Sprite it has on screen.
    pub(crate) fn updates(&self) -> Result<Option<Payload>, String> {
        let mut inventory_changed = false;
        let mut conversations = HashSet::new();
        let mut approvals = HashSet::new();
        {
            let mut events = self
                .events
                .lock()
                .map_err(|_| "Relay activity is unavailable.")?;
            for _ in 0..256 {
                match events.try_recv() {
                    Ok(AppEvent::State | AppEvent::Attention) | Err(TryRecvError::Lagged(_)) => {
                        inventory_changed = true;
                    }
                    Ok(AppEvent::Message(message)) => {
                        conversations.insert((message.conversation_id, None));
                    }
                    Ok(AppEvent::Task(task)) => {
                        conversations.insert((task.conversation_id, Some(task.sprite_id)));
                    }
                    Ok(AppEvent::Approval(approval)) => {
                        approvals.insert((approval.task_id, approval.sprite_id));
                    }
                    Ok(AppEvent::ProjectDiffs) => {}
                    Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                }
            }
        }
        if !inventory_changed && approvals.is_empty() && conversations.is_empty() {
            return Ok(None);
        }
        let scope = self.scope()?;
        if inventory_changed {
            return Ok(Some(Payload::HostActivity {
                sprite_ids: Vec::new(),
            }));
        }
        let mut targets = HashSet::new();
        for (task_id, sprite_id) in approvals {
            if let Some(task) = self.engine.task(&task_id)? {
                conversations.insert((task.conversation_id, Some(sprite_id)));
            }
        }
        for (id, sprite_id) in conversations {
            if let Some((target_id, _)) =
                self.conversation_target(&scope, &id, sprite_id.as_deref())?
            {
                targets.insert(target_id);
            }
        }
        if targets.is_empty() {
            return Ok(None);
        }
        let mut sprite_ids: Vec<_> = targets.into_iter().collect();
        sprite_ids.sort();
        Ok(Some(Payload::HostActivity { sprite_ids }))
    }

    fn conversation_target(
        &self,
        scope: &RelayShareScope,
        conversation_id: &str,
        sprite_id: Option<&str>,
    ) -> Result<Option<(String, Option<Conversation>)>, String> {
        let Some(conversation) = self
            .engine
            .store
            .get::<Conversation>("conversations", conversation_id)?
        else {
            return Ok(None);
        };
        if scope.permits_team(&conversation)
            && sprite_id.is_none_or(|id| conversation.sprite_ids.iter().any(|member| member == id))
        {
            return Ok(Some((conversation.id.clone(), Some(conversation))));
        }
        let lead = &conversation.lead_sprite_id;
        if scope.permits_sprite(lead)
            && sprite_id.is_none_or(|id| id == lead)
            && self.direct_conversation(&conversation, lead)?
        {
            return Ok(Some((conversation.lead_sprite_id, None)));
        }
        Ok(None)
    }

    async fn handle_target(
        &self,
        target: Target<'_>,
        sender: &PublicDevice,
        request_id: &str,
        payload: Payload,
        journal: &mut Journal,
    ) -> Result<Option<Payload>, String> {
        let sprite_id = target.id();
        let uploader = if target.team.is_some() {
            format!("{}:team:{sprite_id}", sender.id)
        } else {
            format!("{}:{sprite_id}", sender.id)
        };
        let response = match payload {
            Payload::SpriteResources {
                kind: ResourceKind::Projects,
                before,
            } => {
                let details = self
                    .engine
                    .relay_projects_page(sprite_id, before.as_deref())
                    .await?;
                if !self.scope()?.permits_sprite(sprite_id) {
                    return Err("This Sprite is unavailable on this Relay.".into());
                }
                state(target, request_id, details)
            }
            Payload::ProjectDiff { project_id } => {
                let details = self
                    .engine
                    .relay_project_diff(sprite_id, &project_id)
                    .await?;
                if !self.scope()?.permits_sprite(sprite_id) {
                    return Err("This Sprite is unavailable on this Relay.".into());
                }
                state(target, request_id, details)
            }
            Payload::Ping => Payload::Pong {
                request_id: request_id.to_owned(),
            },
            Payload::Status {
                conversation_id,
                before,
                limit,
            } => self.sprite_status(
                target,
                request_id,
                conversation_id.as_deref(),
                before.as_deref(),
                limit,
            )?,
            Payload::Threads { before, limit } => {
                self.thread_page(target, request_id, before.as_deref(), limit, None)?
            }
            Payload::RoutineThreads {
                routine_id,
                before,
                limit,
            } => self.thread_page(
                target,
                request_id,
                before.as_deref(),
                limit,
                Some(&routine_id),
            )?,
            Payload::Chat {
                text,
                conversation_id,
                recipient_sprite_id,
                attachments,
                attachment_transfers,
            } => {
                if let Some(id) = recipient_sprite_id.as_deref() {
                    validate_id(id)?;
                    if target.team.is_none() || !target.contains(id) {
                        return Err("Choose a Sprite from this Team.".into());
                    }
                }
                let transcript = self.conversation(target, conversation_id.as_deref())?;
                // Bind a pending upload to the peer which sent it and the
                // local Sprite which received it.
                let uploads = chat_uploads(journal, &uploader, attachments, &attachment_transfers)?;
                let submission = self
                    .submit(target, &transcript.id, text, uploads, recipient_sprite_id)
                    .await?;
                if !attachment_transfers.is_empty() {
                    let _ = journal.delete_files(&uploader, &attachment_transfers);
                }
                state(
                    target,
                    request_id,
                    json!({
                        "kind": "chatAccepted",
                        "spriteId": sprite_id,
                        "conversationId": transcript.id,
                        "submission": submission,
                    }),
                )
            }
            Payload::FilePart {
                transfer_id,
                index,
                total,
                name,
                data,
            } => {
                let bytes = decode_bytes(&data, CHUNK_MAX)?;
                journal
                    .write_part(Part {
                        owner: &uploader,
                        transfer_id: &transfer_id,
                        index,
                        total,
                        name: &name,
                        bytes: &bytes,
                        now: chrono::Utc::now().timestamp(),
                    })
                    .map_err(error_message)?;
                return Ok(None);
            }
            Payload::AttachmentRequest {
                conversation_id,
                attachment_id,
            } => {
                let conversation = self.conversation(target, Some(&conversation_id))?;
                let (attachment, data) = self
                    .engine
                    .read_chat_file(&conversation.id, &attachment_id)?;
                Payload::File {
                    request_id: Some(request_id.to_owned()),
                    name: attachment.name,
                    data: BASE64_URL_SAFE_NO_PAD.encode(data),
                }
            }
            Payload::Approval { approval_id, allow } => {
                self.approve(target, &approval_id, allow)?;
                state(
                    target,
                    request_id,
                    json!({
                        "kind": "approvalResolved", "spriteId": sprite_id, "approvalId": approval_id,
                    }),
                )
            }
            Payload::Action { task_id, action } => {
                self.selected_task(target, &task_id)?;
                let details = match action {
                    TaskAction::Stop => {
                        self.engine.stop_task(&task_id)?;
                        json!({"kind":"stopRequested","spriteId":sprite_id,"taskId":task_id})
                    }
                    TaskAction::Resume => {
                        let task = self.engine.resume_task(&task_id)?;
                        json!({"kind":"taskResumed","spriteId":sprite_id,"task":task})
                    }
                };
                state(target, request_id, details)
            }
            _ => return Ok(None),
        };
        Ok(Some(response))
    }

    fn conversation(
        &self,
        target: Target<'_>,
        requested: Option<&str>,
    ) -> Result<Conversation, String> {
        if let Some(team) = target.team {
            if requested.is_none_or(|id| id == team.id) {
                return Ok(team.clone());
            }
            return Err("That conversation does not belong to this Team.".into());
        }
        let sprite_id = target.id();
        let Some(id) = requested else {
            return self.engine.open_main_thread(sprite_id);
        };
        validate_id(id)?;
        if let Some(conversation) = self.engine.store.get::<Conversation>("conversations", id)?
            && self.direct_conversation(&conversation, sprite_id)?
        {
            return Ok(conversation);
        }
        Err("That conversation does not belong to this Sprite.".into())
    }

    fn direct_conversation(
        &self,
        conversation: &Conversation,
        sprite_id: &str,
    ) -> Result<bool, String> {
        let Some(mut parent) = direct_parent(conversation, sprite_id) else {
            return Ok(false);
        };
        // A child can carry private context from its parent. Only follow a
        // fully verifiable chain of direct conversations owned by this Sprite.
        for _ in 0..32 {
            let Some(parent_id) = parent else {
                return Ok(true);
            };
            let Some(ancestor) = self
                .engine
                .store
                .get::<Conversation>("conversations", &parent_id)?
            else {
                return Ok(false);
            };
            let Some(next) = direct_parent(&ancestor, sprite_id) else {
                return Ok(false);
            };
            parent = next;
        }
        Ok(false)
    }

    fn threads(&self, sprite_id: &str) -> Result<Vec<Conversation>, String> {
        let mut threads = Vec::new();
        for thread in self.engine.store.list::<Conversation>("conversations")? {
            if self.direct_conversation(&thread, sprite_id)? {
                threads.push(thread);
            }
        }
        threads.sort_by(|a, b| {
            b.main_thread
                .cmp(&a.main_thread)
                .then(b.created_at.cmp(&a.created_at))
                .then(a.id.cmp(&b.id))
        });
        Ok(threads)
    }

    fn thread_page(
        &self,
        target: Target<'_>,
        request_id: &str,
        before: Option<&str>,
        limit: Option<u16>,
        routine_id: Option<&str>,
    ) -> Result<Payload, String> {
        if let Some(routine_id) = routine_id {
            self.engine.require_relay_routine(target.id(), routine_id)?;
        }
        let mut threads = if target.team.is_some() {
            Vec::new()
        } else {
            self.threads(target.id())?
        };
        if let Some(routine_id) = routine_id {
            threads.retain(|thread| thread.routine_id.as_deref() == Some(routine_id));
            for thread in &mut threads {
                thread.project_id = None;
            }
        }
        let sprite_ids = match target.team {
            Some(team) => team.sprite_ids.as_slice(),
            None => std::slice::from_ref(&target.sprite.id),
        };
        let working = self.engine.working_thread_ids(sprite_ids)?;
        // Keep the history cursor stable as work starts and finishes. Include
        // working rows even if their history pages have not been requested.
        let mut active_team = target
            .team
            .filter(|team| working.contains(&team.id))
            .cloned();
        if let Some(team) = &mut active_team {
            team.project_id = None;
        }
        let start = if let Some(cursor) = before {
            threads
                .iter()
                .position(|thread| thread.id == cursor)
                .ok_or("That thread cursor expired. Request the first page again.")?
                + 1
        } else {
            0
        };
        let last = (start
            + usize::from(limit.unwrap_or(INITIAL_THREAD_LIMIT as u16).clamp(1, 100)))
        .min(threads.len());
        // Activity polls often ask for one row. Read only the page and
        // working rows the requesting client is allowed to see.
        self.engine.store.attach_thread_activity(
            threads
                .iter_mut()
                .enumerate()
                .filter(|(i, thread)| (start..last).contains(i) || working.contains(&thread.id))
                .map(|(_, thread)| thread)
                .chain(active_team.iter_mut()),
        )?;
        let active_conversations: Vec<_> = threads
            .iter()
            .filter(|thread| working.contains(&thread.id))
            .chain(active_team.as_ref())
            .collect();
        let next_cursor = (last < threads.len()).then(|| &threads[last - 1].id);
        Ok(state(
            target,
            request_id,
            json!({
                "kind": "threads", "spriteId": target.id(),
                "conversations": &threads[start..last], "nextCursor": next_cursor,
                "activeConversations": active_conversations,
            }),
        ))
    }

    fn sprite_status(
        &self,
        target: Target<'_>,
        request_id: &str,
        conversation_id: Option<&str>,
        before: Option<&str>,
        limit: Option<u16>,
    ) -> Result<Payload, String> {
        let conversation = self.conversation(target, conversation_id)?;
        let sprite = target.sprite;
        let mut tasks = Vec::new();
        for member in &conversation.sprite_ids {
            tasks.extend(self.engine.relay_thread_tasks(member, &conversation.id)?);
        }
        if target.team.is_some() {
            tasks.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        }
        let task_ids: HashSet<_> = tasks.iter().map(|task| task.id.as_str()).collect();
        let approvals: Vec<_> = self
            .engine
            .approvals
            .lock()
            .map_err(|_| "Approvals are unavailable.")?
            .values()
            .map(|(approval, _)| approval)
            .filter(|approval| {
                target.contains(&approval.sprite_id) && task_ids.contains(approval.task_id.as_str())
            })
            .cloned()
            .collect();
        let messages = self.engine.message_page(
            &conversation.id,
            before,
            limit.unwrap_or(DEFAULT_HISTORY_PAGE),
        )?;
        let (checklist, checklist_truncated) = if before.is_none() {
            self.engine.relay_checklist(
                &conversation.id,
                |id| target.contains(id),
                |id| self.conversation(target, Some(id)).is_ok(),
            )?
        } else {
            (Vec::new(), false)
        };
        let provider_connected = target.team.map_or_else(
            || self.engine.sprite_has_model(sprite),
            |team| self.engine.team_responders(team, None).is_ok(),
        );
        Ok(state(
            target,
            request_id,
            json!({
                "kind": "status",
                "spriteId": target.id(),
                "avatarSeed": sprite.avatar_seed,
                "color": sprite.color,
                "role": sprite.role,
                "providerConnected": provider_connected,
                "conversationId": conversation.id,
                "objective": target.team.map(|team| &team.objective),
                "messages": messages,
                "tasks": tasks,
                "checklistItems": checklist,
                "checklistTruncated": checklist_truncated,
                "approvals": approvals,
            }),
        ))
    }

    async fn submit(
        &self,
        target: Target<'_>,
        conversation_id: &str,
        text: String,
        uploads: Vec<AttachmentUpload>,
        recipient_sprite_id: Option<String>,
    ) -> Result<crate::model::ChatSubmission, String> {
        if uploads.is_empty() || !text.trim().is_empty() {
            validate_text(&text, "Message", 64_000)?;
        } else if text.len() > 64_000 {
            return Err("Message must contain at most 64000 bytes".into());
        }
        let attachment_ids = if uploads.is_empty() {
            Vec::new()
        } else {
            let engine = self.engine.clone();
            let thread = conversation_id.to_owned();
            tokio::task::spawn_blocking(move || engine.stage_chat_files(&thread, uploads))
                .await
                .map_err(|_| "Attachment processing was interrupted.")??
                .into_iter()
                .map(|item| item.id)
                .collect()
        };
        let result = self.engine.submit_relay_chat_message(
            conversation_id,
            text,
            attachment_ids.clone(),
            recipient_sprite_id,
            &|conversation| {
                let (relay_id, legacy) = self.connection.as_ref().ok_or("Relay sharing is unavailable.")?;
                let scope = read_locked(&self.engine, relay_id, *legacy)?;
                let authorized = if let Some(previous) = target.team {
                    scope.permits_team(conversation) && previous.sprite_ids == conversation.sprite_ids
                        && previous.lead_sprite_id == conversation.lead_sprite_id
                } else {
                    scope.permits_sprite(target.id()) && self.direct_conversation(conversation, target.id())?
                };
                if authorized { Ok(()) } else { Err("Relay sharing changed while this message was being prepared. Reopen the chat and try again.".into()) }
            },
        );
        if result.is_err() {
            for attachment in attachment_ids {
                let _ = self.engine.discard_chat_file(conversation_id, &attachment);
            }
        }
        result
    }

    fn selected_task(&self, target: Target<'_>, task_id: &str) -> Result<Task, String> {
        validate_id(task_id)?;
        let task = self
            .engine
            .task(task_id)?
            .filter(|task| target.contains(&task.sprite_id))
            .ok_or("That task does not belong to this chat.")?;
        self.conversation(target, Some(&task.conversation_id))?;
        Ok(task)
    }

    fn pending_handoff(&self, target: Target<'_>, approval_id: &str) -> Result<bool, String> {
        validate_id(approval_id)?;
        let (task_id, handoff) = self
            .engine
            .approvals
            .lock()
            .map_err(|_| "Approvals are unavailable.")?
            .get(approval_id)
            .map(|(approval, _)| approval)
            .filter(|approval| target.contains(&approval.sprite_id))
            .map(|approval| (approval.task_id.clone(), approval.tool == "browser_handoff"))
            .ok_or("That approval does not belong to this chat or is no longer pending.")?;
        self.selected_task(target, &task_id)?;
        Ok(handoff)
    }

    fn approve(&self, target: Target<'_>, approval_id: &str, allow: bool) -> Result<(), String> {
        let handoff = self.pending_handoff(target, approval_id)?;
        // Older clients may display a generic Allow button. They cannot
        // complete a takeover of the host's local browser on the user's behalf.
        if allow && handoff {
            return Err("Finish browser control on the Sprite’s desktop.".into());
        }
        self.engine.resolve_approval(approval_id, allow)
    }
}

fn direct_parent(conversation: &Conversation, sprite_id: &str) -> Option<Option<String>> {
    (conversation.lead_sprite_id == sprite_id
        && !conversation.sprite_ids.is_empty()
        && conversation.sprite_ids.iter().all(|id| id == sprite_id)
        && (conversation.parent_conversation_id.is_some()
            || conversation.delegation_ancestry.is_empty()))
    .then(|| conversation.parent_conversation_id.clone())
}

pub(crate) fn host_name(host_id: &str) -> String {
    format!("Solar Desktop · {}", host_id.get(..6).unwrap_or(host_id))
}

fn hosted_sprite(sprite: Orbit) -> HostedSprite {
    HostedSprite {
        avatar_seed: sprite.avatar_seed.unwrap_or_else(|| sprite.id.clone()),
        id: sprite.id,
        name: sprite.name,
        role: sprite.role,
        color: sprite.color,
    }
}

fn hosted_team(team: Conversation) -> HostedTeam {
    HostedTeam {
        id: team.id,
        name: team.title,
        objective: team.objective,
        sprite_ids: team.sprite_ids,
        lead_sprite_id: team.lead_sprite_id,
    }
}

fn state(target: Target<'_>, request_id: &str, details: Value) -> Payload {
    Payload::State {
        request_id: Some(request_id.to_owned()),
        name: target.name().to_owned(),
        version: env!("CARGO_PKG_VERSION").into(),
        details,
    }
}

fn paired_user(role: Role) -> bool {
    matches!(role, Role::Owner | Role::Client)
}

fn valid_discovery(expires_at: i64) -> bool {
    let now = chrono::Utc::now().timestamp();
    expires_at > now && expires_at <= now + DISCOVERY_CLOCK_WINDOW_SECONDS
}

fn error_message(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn decode_bytes(data: &str, limit: usize) -> Result<Vec<u8>, String> {
    if data.len() > limit.div_ceil(3) * 4 {
        return Err("Attachment exceeds its byte limit.".into());
    }
    let bytes = BASE64_URL_SAFE_NO_PAD
        .decode(data)
        .map_err(|_| "Attachment uses an invalid encoding.")?;
    if bytes.len() > limit {
        return Err("Attachment exceeds its byte limit.".into());
    }
    Ok(bytes)
}

fn chat_uploads(
    journal: &Journal,
    uploader: &str,
    attachments: Vec<Attachment>,
    transfers: &[String],
) -> Result<Vec<AttachmentUpload>, String> {
    if attachments.len().saturating_add(transfers.len()) > 8 {
        return Err("Attach at most eight files to a message.".into());
    }
    let mut budget = TOTAL_MAX;
    let mut uploads = Vec::new();
    for attachment in attachments {
        let bytes = decode_bytes(&attachment.data, FILE_MAX)?;
        budget = budget
            .checked_sub(bytes.len())
            .ok_or("Attachments total more than 20 MiB.")?;
        uploads.push(AttachmentUpload {
            name: attachment.name,
            data_base64: BASE64_STANDARD.encode(bytes),
        });
    }
    for (name, bytes) in journal
        .read_files(uploader, transfers, budget)
        .map_err(error_message)?
    {
        uploads.push(AttachmentUpload {
            name,
            data_base64: BASE64_STANDARD.encode(bytes),
        });
    }
    Ok(uploads)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Approval, now};
    use solar_relay_protocol::Identity;

    pub(super) fn sprite(id: &str) -> Orbit {
        Orbit {
            id: id.into(),
            name: id.into(),
            role: "Assistant".into(),
            tasks: String::new(),
            personality: String::new(),
            instructions: "Private instructions on the host".into(),
            color: "#103060".into(),
            avatar_seed: None,
            model: "private-model".into(),
            provider_id: String::new(),
            autonomy: "ask".into(),
            tool_grants: Vec::new(),
            project_ids: Vec::new(),
            x: None,
            y: None,
            enabled: true,
        }
    }

    #[test]
    fn relay_thread_pages_project_working_rows_within_scope_and_keep_history_cursors() {
        use crate::model::Routine;

        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().to_owned()).unwrap();
        let alpha = engine.save_orbit(sprite("alpha")).unwrap();
        let beta = engine.save_orbit(sprite("beta")).unwrap();
        let alpha_main = engine.open_main_thread(&alpha.id).unwrap();
        let beta_main = engine.open_main_thread(&beta.id).unwrap();
        engine
            .store
            .put(
                "routines",
                "report",
                &Routine {
                    id: "report".into(),
                    title: "Report".into(),
                    cron: "0 9 * * *".into(),
                    sprite_id: alpha.id.clone(),
                    prompt: "Prepare the report".into(),
                    interval_minutes: 1,
                    enabled: true,
                    project_id: None,
                    trigger: "cron".into(),
                    last_run_at: None,
                    observed_signature: None,
                },
            )
            .unwrap();
        let mut report = engine
            .create_conversation_with_routine(
                vec![alpha.id.clone()],
                alpha.id.clone(),
                "Report run".into(),
                None,
                Some("report".into()),
            )
            .unwrap();
        report.project_id = Some("host-only-project".into());
        engine
            .store
            .put("conversations", &report.id, &report)
            .unwrap();
        let mut private_child = report.clone();
        private_child.id = "private-child".into();
        private_child.parent_conversation_id = Some(beta_main.id.clone());
        engine
            .store
            .put("conversations", &private_child.id, &private_child)
            .unwrap();
        let team = engine
            .create_team(
                vec![alpha.id.clone(), beta.id.clone()],
                alpha.id.clone(),
                "Team",
                "Prepare reports",
                None,
            )
            .unwrap();
        for (id, thread, sprite_id, status) in [
            ("queued", &alpha_main, &alpha.id, "queued"),
            ("routine", &report, &alpha.id, "running"),
            ("private-child", &private_child, &alpha.id, "running"),
            ("unshared", &beta_main, &beta.id, "running"),
            ("team", &team, &beta.id, "waiting"),
        ] {
            engine
                .store
                .put(
                    "tasks",
                    id,
                    &Task {
                        id: id.into(),
                        conversation_id: thread.id.clone(),
                        sprite_id: sprite_id.clone(),
                        status: status.into(),
                        summary: String::new(),
                        error: None,
                        created_at: now(),
                        user_message_id: None,
                        can_resume: false,
                        resumed_from_task_id: None,
                        automatic_resume: false,
                    },
                )
                .unwrap();
        }
        let host = RelayHost::new(engine.clone());
        let target = Target {
            sprite: &alpha,
            team: None,
        };
        let page = |target, before, routine| {
            let Payload::State { details, .. } = host
                .thread_page(target, "threads", before, Some(1), routine)
                .unwrap()
            else {
                panic!("expected thread state");
            };
            details
        };
        let reply = engine
            .message(
                &alpha_main.id,
                Some(alpha.id.clone()),
                "assistant",
                "Reply".into(),
            )
            .unwrap();
        engine
            .message(&alpha_main.id, None, "user", "Follow up".into())
            .unwrap();
        let team_reply = engine
            .message(
                &team.id,
                Some(beta.id.clone()),
                "assistant",
                "Team reply".into(),
            )
            .unwrap();
        let first = page(target, None, None);
        assert_eq!(
            first["conversations"][0]["latestAssistantAt"],
            reply.created_at
        );
        assert_eq!(first["conversations"][0]["id"], alpha_main.id);
        assert_eq!(first["nextCursor"], alpha_main.id);
        assert_eq!(first["activeConversations"], json!([report]));
        let routine = page(target, None, Some("report"));
        assert_eq!(routine["activeConversations"].as_array().unwrap().len(), 1);
        assert_eq!(routine["activeConversations"][0]["id"], report.id);
        assert!(routine["activeConversations"][0]["projectId"].is_null());
        let team_page = page(
            Target {
                sprite: &alpha,
                team: Some(&team),
            },
            None,
            None,
        );
        assert_eq!(team_page["conversations"], json!([]));
        let mut team_with_activity = team.clone();
        team_with_activity.latest_assistant_at = Some(team_reply.created_at);
        assert_eq!(
            team_page["activeConversations"],
            json!([team_with_activity])
        );
        let mut finished = engine.task("routine").unwrap().unwrap();
        finished.status = "completed".into();
        engine.store.put("tasks", &finished.id, &finished).unwrap();
        let recent = engine.store.recent_tasks(1).unwrap();
        assert_eq!(recent.len(), 4);
        assert!(recent.iter().any(|task| task.id == "team"));
        let second = page(target, Some(&alpha_main.id), None);
        assert_eq!(second["conversations"], json!([report]));
        assert_eq!(second["activeConversations"], json!([]));
        assert!(second["nextCursor"].is_null());
    }

    #[test]
    fn relay_attention_remains_available_after_local_dismissal_and_delivery_failure() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().to_owned()).unwrap();
        engine.save_orbit(sprite("notice-sprite")).unwrap();
        let conversation = engine.open_main_thread("notice-sprite").unwrap();
        let host = RelayHost::new(engine.clone()).session_host("https://relay.example", true);
        let item = AttentionItem {
            id: "task:completion".into(),
            sprite_id: "notice-sprite".into(),
            task_id: "completion".into(),
            conversation_id: conversation.id.clone(),
            kind: "message".into(),
            title: "Your update is ready".into(),
            created_at: now(),
        };
        engine.request_attention(item.clone()).unwrap();
        engine.dismiss_attention(&item.id).unwrap();
        engine
            .request_attention(AttentionItem {
                id: "preview:local".into(),
                ..item.clone()
            })
            .unwrap();
        assert!(
            host.publish_attention(|items, _| {
                assert_eq!(items.len(), 1);
                Err(anyhow::anyhow!("test relay unavailable"))
            })
            .is_err()
        );
        host.publish_attention(|items, _| {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].id, item.id);
            assert_eq!(items[0].sprite.id, item.sprite_id);
            assert_eq!(items[0].conversation_id, conversation.id);
            Ok(())
        })
        .unwrap();
        host.publish_attention(|items, _| {
            assert!(items.is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[tokio::test]
    async fn discovery_lists_enabled_sprites_without_exporting_private_profiles() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().join("engine")).unwrap();
        engine.save_orbit(sprite("served")).unwrap();
        let mut disabled = sprite("disabled");
        disabled.enabled = false;
        engine.save_orbit(disabled).unwrap();
        let relay = Relay::new(
            Identity::generate(Role::Owner),
            "https://relay.example".into(),
            None,
            false,
        )
        .unwrap();
        let host = RelayHost::new(engine).session_host(&relay.audience, true);
        let peer = Identity::generate(Role::Client);
        let worker = Identity::generate(Role::Sprite);
        let mut journal = Journal::open(&root.path().join("mailbox.sqlite3")).unwrap();
        let discovery = Payload::Discover {
            expires_at: chrono::Utc::now().timestamp() + 30,
        };
        assert!(
            host.handle(
                &relay,
                worker.public(),
                "request",
                discovery.clone(),
                &mut journal
            )
            .await
            .unwrap()
            .is_none()
        );
        let Payload::HostInventory { sprites, .. } = host
            .handle(&relay, peer.public(), "request", discovery, &mut journal)
            .await
            .unwrap()
            .unwrap()
        else {
            panic!("expected an inventory");
        };
        assert_eq!(sprites.len(), 1);
        assert_eq!(sprites[0].id, "served");
        let exported = serde_json::to_string(&sprites).unwrap();
        assert!(!exported.contains("private-model"));
        assert!(!exported.contains("Private instructions"));
    }

    #[tokio::test]
    async fn conversations_tasks_and_approvals_cannot_cross_selected_sprite() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().to_owned()).unwrap();
        engine.save_orbit(sprite("alpha")).unwrap();
        engine.save_orbit(sprite("beta")).unwrap();
        let conversation = engine.open_main_thread("alpha").unwrap();
        let group = engine
            .create_conversation(
                vec!["alpha".into(), "beta".into()],
                "alpha".into(),
                "Group".into(),
                None,
            )
            .unwrap();
        let task = Task {
            id: "fixture-task".into(),
            conversation_id: conversation.id.clone(),
            sprite_id: "alpha".into(),
            status: "waiting".into(),
            summary: "Waiting".into(),
            error: None,
            created_at: now(),
            user_message_id: None,
            can_resume: false,
            resumed_from_task_id: None,
            automatic_resume: false,
        };
        engine.store.put("tasks", &task.id, &task).unwrap();
        let approval = Approval {
            id: "fixture-approval".into(),
            task_id: task.id.clone(),
            sprite_id: "alpha".into(),
            tool: "shell_run".into(),
            arguments: json!({"command":"printf ok"}),
        };
        let (decision, receive) = tokio::sync::oneshot::channel();
        engine
            .approvals
            .lock()
            .unwrap()
            .insert(approval.id.clone(), (approval.clone(), decision));
        let host = RelayHost::new(engine.clone());
        let alpha = engine.orbit("alpha").unwrap();
        let beta = engine.orbit("beta").unwrap();
        let a = Target {
            sprite: &alpha,
            team: None,
        };
        let b = Target {
            sprite: &beta,
            team: None,
        };
        let team = Target {
            sprite: &alpha,
            team: Some(&group),
        };
        assert!(host.conversation(b, Some(&conversation.id)).is_err());
        assert!(host.conversation(a, Some(&group.id)).is_err());
        assert!(host.conversation(b, Some(&group.id)).is_err());
        assert!(host.conversation(team, Some(&conversation.id)).is_err());
        assert!(host.selected_task(b, &task.id).is_err());
        assert!(host.selected_task(team, &task.id).is_err());
        assert!(host.approve(b, &approval.id, true).is_err());
        assert!(host.approve(team, &approval.id, true).is_err());
        host.approve(a, &approval.id, false).unwrap();
        assert!(!receive.await.unwrap());

        let handoff = Approval {
            id: "fixture-handoff".into(),
            tool: "browser_handoff".into(),
            arguments: json!({"reason":"Please sign in."}),
            ..approval
        };
        let (decision, receive) = tokio::sync::oneshot::channel();
        engine
            .approvals
            .lock()
            .unwrap()
            .insert(handoff.id.clone(), (handoff.clone(), decision));
        assert!(
            host.approve(a, &handoff.id, true)
                .unwrap_err()
                .contains("desktop")
        );
        host.approve(a, &handoff.id, false).unwrap();
        assert!(!receive.await.unwrap());
    }

    #[tokio::test]
    async fn team_discovery_and_requests_obey_the_connection_and_current_roster() {
        use crate::relay_sharing::{set_sprite_sharing, set_team_sharing};
        use std::collections::BTreeSet;

        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().join("engine")).unwrap();
        for id in ["nova", "halo"] {
            engine.save_orbit(sprite(id)).unwrap();
        }
        let team = engine
            .create_team(
                vec!["nova".into(), "halo".into()],
                "nova".into(),
                "Launch",
                "Verify the release",
                None,
            )
            .unwrap();
        let relay = Relay::new(
            Identity::generate(Role::Owner),
            "https://relay.example".into(),
            None,
            false,
        )
        .unwrap();
        let peer = Identity::generate(Role::Client);
        let host = RelayHost::new(engine.clone()).session_host(&relay.audience, false);
        let mut journal = Journal::open(&root.path().join("mailbox.sqlite3")).unwrap();
        let discover = Payload::DiscoverTeams {
            expires_at: chrono::Utc::now().timestamp() + 30,
        };
        let status = Payload::Status {
            conversation_id: None,
            before: None,
            limit: None,
        };
        let get_team = Payload::for_team(team.id.clone(), status.clone()).unwrap();
        assert!(
            host.handle(
                &relay,
                peer.public(),
                "before",
                get_team.clone(),
                &mut journal
            )
            .await
            .is_err()
        );
        set_team_sharing(
            &engine,
            &relay.audience,
            false,
            &team.id,
            true,
            BTreeSet::from(["nova".into(), "halo".into()]),
        )
        .unwrap();
        let reply = host
            .handle(&relay, peer.public(), "discover", discover, &mut journal)
            .await
            .unwrap();
        assert!(
            matches!(reply, Some(Payload::HostTeams { teams, .. }) if teams.len() == 1 && teams[0].objective == "Verify the release")
        );
        let reply = host
            .handle(
                &relay,
                peer.public(),
                "team",
                get_team.clone(),
                &mut journal,
            )
            .await
            .unwrap();
        assert!(
            matches!(reply, Some(Payload::State { details, .. }) if details["conversationId"] == team.id)
        );
        let addressed_chat = |recipient: &str| Payload::Chat {
            text: "A targeted request".into(),
            conversation_id: None,
            recipient_sprite_id: Some(recipient.into()),
            attachments: vec![],
            attachment_transfers: vec![],
        };
        for request in [
            Payload::for_sprite("nova".into(), addressed_chat("nova")).unwrap(),
            Payload::for_team(team.id.clone(), addressed_chat("outside")).unwrap(),
        ] {
            assert_eq!(
                host.handle(
                    &relay,
                    peer.public(),
                    "forged-address",
                    request,
                    &mut journal
                )
                .await
                .unwrap_err(),
                "Choose a Sprite from this Team."
            );
        }
        let other = Relay::new(
            Identity::generate(Role::Owner),
            "https://other.example".into(),
            None,
            false,
        )
        .unwrap();
        assert!(
            host.handle(
                &other,
                peer.public(),
                "wrong",
                get_team.clone(),
                &mut journal
            )
            .await
            .unwrap()
            .is_none()
        );
        let lead = engine.orbit("nova").unwrap();
        set_sprite_sharing(&engine, &relay.audience, false, "halo", false).unwrap();
        let rejected = host
            .submit(
                Target {
                    sprite: &lead,
                    team: Some(&team),
                },
                &team.id,
                "Do more work".into(),
                vec![AttachmentUpload {
                    name: "fixture.txt".into(),
                    data_base64: BASE64_STANDARD.encode(b"Keep this private"),
                }],
                Some("halo".into()),
            )
            .await;
        assert!(rejected.unwrap_err().contains("Relay sharing changed"));
        assert!(engine.messages(&team.id).unwrap().is_empty());
        assert!(
            host.handle(&relay, peer.public(), "after", get_team, &mut journal)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn relay_resource_reads_recheck_every_sprites_grant() {
        use crate::{model::Memory, relay_sharing::set_sprite_sharing};

        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().join("engine")).unwrap();
        for id in ["nova", "halo"] {
            engine.save_orbit(sprite(id)).unwrap();
        }
        let relay = Relay::new(
            Identity::generate(Role::Owner),
            "https://relay.example".into(),
            None,
            false,
        )
        .unwrap();
        let host = RelayHost::new(engine.clone()).session_host(&relay.audience, false);
        let peer = Identity::generate(Role::Client);
        let mut journal = Journal::open(&root.path().join("mailbox.sqlite3")).unwrap();
        let request = Payload::for_sprite(
            "nova".into(),
            Payload::SpriteResources {
                kind: ResourceKind::Memories,
                before: None,
            },
        )
        .unwrap();
        for (id, owners) in [("shared", vec!["nova", "halo"]), ("personal", vec!["nova"])] {
            engine
                .save_memory(Memory {
                    id: id.into(),
                    sprite_ids: owners.into_iter().map(str::to_owned).collect(),
                    project_ids: vec![],
                    sprite_id: None,
                    project_id: None,
                    content: id.into(),
                    created_at: now(),
                })
                .unwrap();
        }

        assert!(
            host.handle(
                &relay,
                peer.public(),
                "private",
                request.clone(),
                &mut journal
            )
            .await
            .is_err()
        );
        set_sprite_sharing(&engine, &relay.audience, false, "nova", true).unwrap();
        set_sprite_sharing(&engine, &relay.audience, false, "halo", true).unwrap();
        let response = host
            .handle(
                &relay,
                peer.public(),
                "shared",
                request.clone(),
                &mut journal,
            )
            .await
            .unwrap();
        assert!(
            matches!(response, Some(Payload::State { details, .. }) if details["items"].as_array().unwrap().len() == 2)
        );

        set_sprite_sharing(&engine, &relay.audience, false, "halo", false).unwrap();
        let response = host
            .handle(&relay, peer.public(), "revoked", request, &mut journal)
            .await
            .unwrap();
        assert!(
            matches!(response, Some(Payload::State { details, .. }) if details["items"].as_array().unwrap().len() == 1 && details["items"][0]["id"] == "personal")
        );
    }
}

#[cfg(test)]
#[path = "relay_host_integration.rs"]
mod integration;
