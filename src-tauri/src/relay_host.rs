//! Executes paired-device requests on the Engine which owns the selected Sprite.
use crate::{
    AttachmentUpload,
    engine::{Engine, validate_id, validate_text},
    model::{AppEvent, AttentionItem, Conversation, Orbit, Task},
};
use base64::{
    Engine as _,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use serde_json::{Value, json};
use solar_providers::ProviderKind;
use solar_relay_client::{
    Relay,
    journal::{CHUNK_MAX, FILE_MAX, Journal, Part, TOTAL_MAX},
};
use solar_relay_protocol::{
    Attachment, HostedSprite, Payload, PublicDevice, RelayAttention, Role, TaskAction,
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
    events: Mutex<Receiver<AppEvent>>,
    attention: Mutex<AttentionSource>,
}

struct AttentionSource {
    events: Receiver<AttentionItem>,
    pending: Vec<AttentionItem>,
}

impl RelayHost {
    pub(crate) fn new(engine: Arc<Engine>) -> Self {
        let events = Mutex::new(engine.subscribe());
        let attention = Mutex::new(AttentionSource {
            events: engine.attention_created.subscribe(),
            pending: Vec::new(),
        });
        Self {
            engine,
            events,
            attention,
        }
    }

    /// The mailbox pump validates the current roster and opens the authenticated
    /// envelope before dispatch, and journals its encrypted reply before ACK.
    pub(crate) async fn handle(
        &self,
        relay: &Relay,
        sender: &PublicDevice,
        request_id: &str,
        payload: Payload,
        journal: &mut Journal,
    ) -> Result<Option<Payload>, String> {
        let host = relay.identity.public();
        if !paired_user(host.role) || !paired_user(sender.role) || sender.id == host.id {
            return Ok(None);
        }
        self.engine.ensure_running()?;
        match payload {
            Payload::Discover { expires_at } => {
                let now = chrono::Utc::now().timestamp();
                if expires_at <= now || expires_at > now + DISCOVERY_CLOCK_WINDOW_SECONDS {
                    return Ok(None);
                }
                Ok(Some(Payload::HostInventory {
                    request_id: request_id.to_owned(),
                    host_name: host_name(&host.id),
                    version: env!("CARGO_PKG_VERSION").into(),
                    sprites: self.inventory()?,
                }))
            }
            Payload::ForSprite { sprite_id, payload } if payload.is_sprite_request() => {
                validate_id(&sprite_id)?;
                let sprite = self.engine.orbit(&sprite_id)?;
                if !sprite.enabled {
                    return Err("This Sprite is disabled on its host.".into());
                }
                self.handle_sprite(&sprite, sender, request_id, *payload, journal)
                    .await
            }
            _ => Ok(None),
        }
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

    pub(crate) fn inventory(&self) -> Result<Vec<HostedSprite>, String> {
        let mut sprites = self.enabled_sprites()?;
        sprites.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(sprites.into_iter().map(hosted_sprite).collect())
    }

    pub(crate) fn publish_attention(
        &self,
        publish: impl FnOnce(Vec<RelayAttention>, Vec<String>) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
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
        let mut approvals: Vec<String> = self
            .engine
            .approvals
            .lock()
            .map_err(|_| anyhow::anyhow!("Approvals are unavailable"))?
            .keys()
            .cloned()
            .collect();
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
            let Some(sprite) = self
                .engine
                .store
                .get::<Orbit>("orbits", &item.sprite_id)
                .map_err(anyhow::Error::msg)?
                .filter(|sprite| sprite.enabled)
            else {
                continue;
            };
            items.push(RelayAttention {
                id: item.id.clone(),
                sprite: hosted_sprite(sprite),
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
        let mut sprite_ids = HashSet::new();
        let mut conversations = HashSet::new();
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
                        conversations.insert(message.conversation_id);
                    }
                    Ok(AppEvent::Task(task)) => {
                        sprite_ids.insert(task.sprite_id);
                    }
                    Ok(AppEvent::Approval(approval)) => {
                        sprite_ids.insert(approval.sprite_id);
                    }
                    Ok(AppEvent::ProjectDiffs) => {}
                    Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                }
            }
        }
        if !inventory_changed && sprite_ids.is_empty() && conversations.is_empty() {
            return Ok(None);
        }
        for id in conversations {
            if let Some(conversation) = self
                .engine
                .store
                .get::<Conversation>("conversations", &id)?
            {
                sprite_ids.insert(conversation.lead_sprite_id);
            }
        }
        let mut sprite_ids: Vec<_> = self
            .enabled_sprites()?
            .into_iter()
            .filter(|sprite| inventory_changed || sprite_ids.contains(&sprite.id))
            .map(|sprite| sprite.id)
            .collect();
        sprite_ids.sort();
        Ok(Some(Payload::HostActivity { sprite_ids }))
    }

    async fn handle_sprite(
        &self,
        sprite: &Orbit,
        sender: &PublicDevice,
        request_id: &str,
        payload: Payload,
        journal: &mut Journal,
    ) -> Result<Option<Payload>, String> {
        let sprite_id = sprite.id.as_str();
        let response = match payload {
            Payload::Ping => Payload::Pong {
                request_id: request_id.to_owned(),
            },
            Payload::Status {
                conversation_id,
                before,
                limit,
            } => self.sprite_status(
                sprite,
                request_id,
                conversation_id.as_deref(),
                before.as_deref(),
                limit,
            )?,
            Payload::Threads { before, limit } => {
                self.thread_page(sprite, request_id, before.as_deref(), limit)?
            }
            Payload::Chat {
                text,
                conversation_id,
                attachments,
                attachment_transfers,
            } => {
                let transcript = self.conversation(sprite_id, conversation_id.as_deref())?;
                // Bind a pending upload to the peer which sent it and the
                // local Sprite which received it.
                let uploader = format!("{}:{sprite_id}", sender.id);
                let uploads = chat_uploads(journal, &uploader, attachments, &attachment_transfers)?;
                let submission = self.submit(&transcript.id, text, uploads).await?;
                if !attachment_transfers.is_empty() {
                    let _ = journal.delete_files(&uploader, &attachment_transfers);
                }
                state(
                    sprite,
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
                let uploader = format!("{}:{sprite_id}", sender.id);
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
                let conversation = self.conversation(sprite_id, Some(&conversation_id))?;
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
                self.approve(sprite_id, &approval_id, allow)?;
                state(
                    sprite,
                    request_id,
                    json!({
                        "kind": "approvalResolved", "spriteId": sprite_id, "approvalId": approval_id,
                    }),
                )
            }
            Payload::Action { task_id, action } => {
                self.selected_task(sprite_id, &task_id)?;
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
                state(sprite, request_id, details)
            }
            _ => return Ok(None),
        };
        Ok(Some(response))
    }

    fn conversation(
        &self,
        sprite_id: &str,
        requested: Option<&str>,
    ) -> Result<Conversation, String> {
        let Some(id) = requested else {
            return self.engine.open_main_thread(sprite_id);
        };
        validate_id(id)?;
        self.engine
            .store
            .get::<Conversation>("conversations", id)?
            .filter(|conversation| belongs_to_sprite(conversation, sprite_id))
            .ok_or_else(|| "That conversation does not belong to this Sprite.".to_owned())
    }

    fn threads(&self, sprite_id: &str) -> Result<Vec<Conversation>, String> {
        let mut threads: Vec<_> = self
            .engine
            .store
            .list::<Conversation>("conversations")?
            .into_iter()
            .filter(|thread| belongs_to_sprite(thread, sprite_id))
            .collect();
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
        sprite: &Orbit,
        request_id: &str,
        before: Option<&str>,
        limit: Option<u16>,
    ) -> Result<Payload, String> {
        let threads = self.threads(&sprite.id)?;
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
        let next_cursor = (last < threads.len()).then(|| &threads[last - 1].id);
        Ok(state(
            sprite,
            request_id,
            json!({
                "kind": "threads", "spriteId": sprite.id,
                "conversations": &threads[start..last], "nextCursor": next_cursor,
            }),
        ))
    }

    fn sprite_status(
        &self,
        sprite: &Orbit,
        request_id: &str,
        conversation_id: Option<&str>,
        before: Option<&str>,
        limit: Option<u16>,
    ) -> Result<Payload, String> {
        let conversation = self.conversation(&sprite.id, conversation_id)?;
        let tasks = self
            .engine
            .relay_thread_tasks(&sprite.id, &conversation.id)?;
        let task_ids: HashSet<_> = tasks.iter().map(|task| task.id.as_str()).collect();
        let approvals: Vec<_> = self
            .engine
            .approvals
            .lock()
            .map_err(|_| "Approvals are unavailable.")?
            .values()
            .map(|(approval, _)| approval)
            .filter(|approval| {
                approval.sprite_id == sprite.id && task_ids.contains(approval.task_id.as_str())
            })
            .cloned()
            .collect();
        let messages = self.engine.message_page(
            &conversation.id,
            before,
            limit.unwrap_or(DEFAULT_HISTORY_PAGE),
        )?;
        let provider_connected = !sprite.model.trim().is_empty()
            && self
                .engine
                .provider(&sprite.provider_id)
                .is_ok_and(|provider| {
                    matches!(provider.kind, ProviderKind::OpenAi | ProviderKind::LiteLlm)
                        || self.engine.providers.status(&provider).unwrap_or(false)
                });
        Ok(state(
            sprite,
            request_id,
            json!({
                "kind": "status",
                "spriteId": sprite.id,
                "avatarSeed": sprite.avatar_seed,
                "color": sprite.color,
                "role": sprite.role,
                "providerConnected": provider_connected,
                "conversationId": conversation.id,
                "messages": messages,
                "tasks": tasks,
                "approvals": approvals,
            }),
        ))
    }

    async fn submit(
        &self,
        conversation_id: &str,
        text: String,
        uploads: Vec<AttachmentUpload>,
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
        let result = self
            .engine
            .submit_chat_message(conversation_id, text, attachment_ids.clone());
        if result.is_err() {
            for attachment in attachment_ids {
                let _ = self.engine.discard_chat_file(conversation_id, &attachment);
            }
        }
        result
    }

    fn selected_task(&self, sprite_id: &str, task_id: &str) -> Result<Task, String> {
        validate_id(task_id)?;
        let task = self
            .engine
            .task(task_id)?
            .filter(|task| task.sprite_id == sprite_id)
            .ok_or("That task does not belong to this Sprite.")?;
        self.conversation(sprite_id, Some(&task.conversation_id))?;
        Ok(task)
    }

    fn approve(&self, sprite_id: &str, approval_id: &str, allow: bool) -> Result<(), String> {
        validate_id(approval_id)?;
        let task_id = self
            .engine
            .approvals
            .lock()
            .map_err(|_| "Approvals are unavailable.")?
            .get(approval_id)
            .map(|(approval, _)| approval)
            .filter(|approval| approval.sprite_id == sprite_id)
            .map(|approval| approval.task_id.clone())
            .ok_or("That approval does not belong to this Sprite or is no longer pending.")?;
        self.selected_task(sprite_id, &task_id)?;
        self.engine.resolve_approval(approval_id, allow)
    }
}

fn belongs_to_sprite(conversation: &Conversation, sprite_id: &str) -> bool {
    conversation.lead_sprite_id == sprite_id
        && conversation
            .sprite_ids
            .iter()
            .any(|participant| participant == sprite_id)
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

fn state(sprite: &Orbit, request_id: &str, details: Value) -> Payload {
    Payload::State {
        request_id: Some(request_id.to_owned()),
        name: sprite.name.clone(),
        version: env!("CARGO_PKG_VERSION").into(),
        details,
    }
}

fn paired_user(role: Role) -> bool {
    matches!(role, Role::Owner | Role::Client)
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
    fn relay_attention_remains_available_after_local_dismissal_and_delivery_failure() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().to_owned()).unwrap();
        engine.save_orbit(sprite("notice-sprite")).unwrap();
        let conversation = engine.open_main_thread("notice-sprite").unwrap();
        let host = RelayHost::new(engine.clone());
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
        let host = RelayHost::new(engine);
        let relay = Relay::new(
            Identity::generate(Role::Owner),
            "https://relay.example".into(),
            None,
            false,
        )
        .unwrap();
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
        let host = RelayHost::new(engine);
        assert!(host.conversation("beta", Some(&conversation.id)).is_err());
        assert!(host.conversation("beta", Some(&group.id)).is_err());
        assert!(host.selected_task("beta", &task.id).is_err());
        assert!(host.approve("beta", &approval.id, true).is_err());
        host.approve("alpha", &approval.id, false).unwrap();
        assert!(!receive.await.unwrap());
    }
}

#[cfg(test)]
#[path = "relay_host_integration.rs"]
mod integration;
