use crate::{model::*, store::Store};
use serde::{Deserialize, Serialize};
use solar_providers::{ProviderKind, ProviderProfile, ProviderService};
use solar_tools::{McpConfig, McpTransport, ToolBroker};
use std::collections::BTreeMap;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::{Notify, broadcast, oneshot};
use tokio_util::sync::CancellationToken;

pub(crate) const SHELL_ACCESS_KIND: &str = "sprite_shell_access";

pub struct Engine {
    pub(crate) headless: bool,
    pub(crate) store: Store,
    pub(crate) providers: ProviderService,
    pub(crate) vault: crate::secret_vault::SecretVault,
    pub(crate) project_diff_observations: crate::tool_diffs::ProjectDiffObservations,
    pub(crate) project_observation_tracker: crate::project_observation::ProjectObservationTracker,
    pub(crate) memory_index: Arc<crate::memory_index::MemoryIndex>,
    #[cfg(feature = "desktop")]
    pub(crate) terminals: crate::relay_terminal::Terminals,
    #[cfg(feature = "desktop")]
    pub(crate) tunnels: crate::tunnel::Tunnels,
    #[cfg(feature = "desktop")]
    pub(crate) remote_browser: crate::relay_browser::RemoteBrowser,
    #[cfg(feature = "desktop")]
    pub(crate) browser_popups: crate::desktop_browser::Popups,
    pub(crate) tools: ToolBroker,
    pub(crate) data_dir: PathBuf,
    pub(crate) events: broadcast::Sender<AppEvent>,
    pub(crate) attention_created: broadcast::Sender<AttentionItem>,
    pub(crate) active: Mutex<HashMap<String, CancellationToken>>,
    pub(crate) autonomy_write: Mutex<()>,
    pub(crate) autonomy_change: tokio::sync::watch::Sender<()>,
    pub(crate) recovered_runs: Mutex<Vec<String>>,
    pub(crate) chat_schedule: Mutex<crate::runs::ChatSchedule>,
    pub(crate) resetting_orbits: Mutex<HashSet<String>>,
    pub(crate) approvals: Mutex<HashMap<String, (Approval, oneshot::Sender<bool>)>>,
    pub(crate) computer_action_gate: tokio::sync::Mutex<()>,
    sharing: Mutex<Option<ScreenShare>>,
    // The native broker owns one physical share. Serialize grants and native
    // calls so a request cannot use permission from a previous thread.
    pub(crate) screen_share_gate: tokio::sync::Mutex<()>,
    orbit_lifecycle: Mutex<HashMap<String, Arc<tokio::sync::RwLock<()>>>>,
    pub(crate) model_active: Mutex<usize>,
    pub(crate) model_notify: Notify,
    pub(crate) conversation_creation: Mutex<()>,
    // A write generation also detects deletion and recreation of an identical
    // profile while its model-generated instructions are still in flight.
    pub(crate) orbit_write: Mutex<HashMap<String, u64>>,
    mcp_connected: Mutex<HashSet<String>>,
    #[cfg(feature = "desktop")]
    pub(crate) mcp_oauth_attempt: tokio::sync::Mutex<()>,
    pub(crate) mcp_oauth_writes: Arc<tokio::sync::Mutex<()>>,
    pub(crate) mcp_oauth_epoch: std::sync::atomic::AtomicU64,
    pub(crate) desktop_expanded: std::sync::atomic::AtomicBool,
    pub(crate) attention: Mutex<crate::attention::AttentionQueue>,
    pub(crate) settings_write: Mutex<()>,
    pub(crate) workspace_write: Mutex<()>,
    pub(crate) sharing_write: Mutex<()>,
    pub(crate) routine_write: Mutex<()>,
    #[cfg(any(feature = "desktop", test))]
    pub(crate) skill_edits: Mutex<()>,
    pub(crate) attachment_write: Mutex<()>,
    pub(crate) resetting: std::sync::atomic::AtomicBool,
    pub(crate) updating: std::sync::atomic::AtomicBool,
    exiting: std::sync::atomic::AtomicBool,
    #[cfg_attr(not(any(feature = "desktop", test)), allow(dead_code))]
    pub(crate) maintenance: tokio::sync::Mutex<()>,
    pub(crate) reset_operations: tokio::sync::RwLock<()>,
}

#[derive(Clone)]
struct ScreenShare {
    sprite_id: String,
    conversation_id: String,
}

impl ScreenShare {
    fn matches(&self, sprite_id: Option<&str>, conversation_id: Option<&str>) -> bool {
        sprite_id.is_none_or(|id| self.sprite_id == id)
            && conversation_id.is_none_or(|id| self.conversation_id == id)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDraft {
    #[serde(flatten)]
    pub profile: ProviderProfile,
    pub api_key: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct McpCredentials {
    #[serde(default)]
    pub(crate) env: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) oauth: Option<crate::mcp_oauth::SavedAuthorization>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerDraft {
    #[serde(flatten)]
    pub(crate) server: McpServer,
    pub(crate) env: Option<BTreeMap<String, String>>,
    pub(crate) headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub(crate) clear_credentials: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrbitExport {
    schema_version: u32,
    orbit: Orbit,
}

pub(crate) use crate::validation::{validate_id, validate_text};

fn team_title(title: &str) -> Result<&str, String> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > 200 || title.chars().any(char::is_control) {
        return Err("Enter a Team name between 1 and 200 characters on one line.".into());
    }
    Ok(title)
}

fn team_objective(objective: &str) -> Result<&str, String> {
    let objective = objective.trim();
    if objective.is_empty()
        || objective.chars().count() > 2000
        || objective
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
        return Err("Enter a Team objective between 1 and 2,000 characters.".into());
    }
    Ok(objective)
}

fn validate_team_members(sprite_ids: &[String]) -> Result<(), String> {
    let unique: HashSet<_> = sprite_ids.iter().collect();
    if unique.len() < 2 || unique.len() != sprite_ids.len() {
        return Err("Choose at least two different Sprites for the Team.".into());
    }
    Ok(())
}

/// Synchronous desktop commands run on the UI thread, outside Tokio's entered
/// context. Obtain a handle explicitly before accepting background work.
pub(crate) fn background_runtime() -> Result<tokio::runtime::Handle, String> {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        return Ok(handle);
    }
    #[cfg(feature = "desktop")]
    {
        Ok(tauri::async_runtime::handle().inner().clone())
    }
    #[cfg(not(feature = "desktop"))]
    {
        Err("Solar background work requires a running Tokio runtime".into())
    }
}

impl Engine {
    pub fn open(data_dir: PathBuf) -> Result<Arc<Self>, String> {
        Self::open_with_mode(data_dir, false)
    }

    /// Open a standalone Engine whose process tools are confined to the
    /// container Sprite's private workspace and tool state.
    pub fn open_headless(data_dir: PathBuf) -> Result<Arc<Self>, String> {
        Self::open_with_mode(data_dir, true)
    }

    fn open_with_mode(data_dir: PathBuf, headless: bool) -> Result<Arc<Self>, String> {
        std::fs::create_dir_all(&data_dir).map_err(|e| e.to_string())?;
        let settings_store = Store::open_profile(&data_dir)?;
        let (events, _) = broadcast::channel(256);
        let (attention_created, _) = broadcast::channel(128);
        let engine = Arc::new(Self {
            headless,
            store: settings_store,
            providers: ProviderService::new(&data_dir)?,
            vault: crate::secret_vault::SecretVault::open(&data_dir)?,
            project_diff_observations: Default::default(),
            project_observation_tracker: Default::default(),
            memory_index: Arc::new(crate::memory_index::MemoryIndex::new(&data_dir)),
            #[cfg(feature = "desktop")]
            terminals: Default::default(),
            #[cfg(feature = "desktop")]
            tunnels: Default::default(),
            #[cfg(feature = "desktop")]
            remote_browser: Default::default(),
            #[cfg(feature = "desktop")]
            browser_popups: Default::default(),
            tools: ToolBroker::new(data_dir.clone())?,
            data_dir,
            events,
            attention_created,
            active: Mutex::new(HashMap::new()),
            autonomy_write: Mutex::new(()),
            autonomy_change: tokio::sync::watch::channel(()).0,
            recovered_runs: Mutex::new(Vec::new()),
            chat_schedule: Mutex::new(Default::default()),
            resetting_orbits: Mutex::new(HashSet::new()),
            approvals: Mutex::new(HashMap::new()),
            computer_action_gate: tokio::sync::Mutex::new(()),
            sharing: Mutex::new(None),
            screen_share_gate: tokio::sync::Mutex::new(()),
            orbit_lifecycle: Mutex::new(HashMap::new()),
            model_active: Mutex::new(0),
            model_notify: Notify::new(),
            conversation_creation: Mutex::new(()),
            orbit_write: Mutex::new(HashMap::new()),
            mcp_connected: Mutex::new(HashSet::new()),
            #[cfg(feature = "desktop")]
            mcp_oauth_attempt: tokio::sync::Mutex::new(()),
            mcp_oauth_writes: Arc::new(tokio::sync::Mutex::new(())),
            mcp_oauth_epoch: std::sync::atomic::AtomicU64::new(0),
            desktop_expanded: std::sync::atomic::AtomicBool::new(false),
            attention: Mutex::new(crate::attention::AttentionQueue::default()),
            settings_write: Mutex::new(()),
            workspace_write: Mutex::new(()),
            sharing_write: Mutex::new(()),
            routine_write: Mutex::new(()),
            #[cfg(any(feature = "desktop", test))]
            skill_edits: Mutex::new(()),
            attachment_write: Mutex::new(()),
            resetting: std::sync::atomic::AtomicBool::new(false),
            updating: std::sync::atomic::AtomicBool::new(false),
            exiting: std::sync::atomic::AtomicBool::new(false),
            maintenance: tokio::sync::Mutex::new(()),
            reset_operations: tokio::sync::RwLock::new(()),
        });
        engine.initialize_profile()?;
        engine.link_legacy_routine_threads()?;
        for sprite in engine.store.list::<Orbit>("orbits")? {
            engine.store.main_thread(&sprite.id)?;
        }
        engine.recover()?;
        engine.clean_recovered_jobs()?;
        engine.store.recover_unclaimed_checklist_threads(None)?;
        if let Err(error) = engine.prune_routine_threads() {
            eprintln!("Solar routine history cleanup: {error}");
        }
        Ok(engine)
    }

    pub fn start_background_services(self: &Arc<Self>) -> Result<(), String> {
        self.start_memory_index();
        self.resume_recovered_runs();
        self.start_routines()
    }

    fn initialize_profile(&self) -> Result<(), String> {
        // Orbits are always created explicitly by the user. In particular, an
        // empty profile after first launch, reset, or deleting the final Orbit
        // must stay empty when Solar starts again.
        if self.store.get::<Settings>("settings", "app")?.is_none() {
            self.store.put("settings", "app", &Settings::default())?;
        }
        Ok(())
    }

    fn recover(&self) -> Result<(), String> {
        for mut task in self.store.list::<Task>("tasks")? {
            if ["queued", "running", "waiting"].contains(&task.status.as_str()) {
                let requested_stop = self
                    .store
                    .get::<bool>("stop_requests", &task.id)?
                    .unwrap_or(false);
                let recovery = self.recover_history(&task);
                let mut notice = if requested_stop {
                    "Cancelled"
                } else {
                    "Solar stopped before this run finished."
                };
                task.status = if requested_stop {
                    "cancelled"
                } else {
                    "interrupted"
                }
                .into();
                if let Err(error) = &recovery {
                    task.status = "failed".into();
                    task.can_resume = false;
                    notice = "Solar could not restore this run. Review its tool activity before continuing.";
                    task.error = Some(format!("{notice} {error}"));
                } else {
                    task.error = Some(notice.into());
                }
                self.store.put("tasks", &task.id, &task)?;
                if recovery.is_ok() {
                    self.store.discard_run_journal(&task)?;
                }
                self.store.remove("stop_requests", &task.id)?;
                if task.can_resume {
                    let _ = self.record_stopped_run(&task, notice.into());
                    if !requested_stop {
                        self.recovered_runs
                            .lock()
                            .map_err(|_| "Run recovery is unavailable")?
                            .push(task.id.clone());
                    }
                } else if recovery.is_err() {
                    let _ = self.message(
                        &task.conversation_id,
                        Some(task.sprite_id.clone()),
                        "system",
                        notice.into(),
                    );
                }
                self.block_interrupted_checklist_item(&task)?;
            }
        }
        Ok(())
    }

    pub(crate) fn invalidate_workspace_sessions(&self) {
        #[cfg(feature = "desktop")]
        {
            self.terminals.clear();
            self.remote_browser.clear();
        }
        let cleanup = self.tools.invalidate_workspace_sessions();
        if let Ok(runtime) = background_runtime() {
            runtime.spawn(cleanup);
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AppEvent> {
        self.events.subscribe()
    }
    pub(crate) fn ensure_running(&self) -> Result<(), String> {
        if self.updating.load(std::sync::atomic::Ordering::SeqCst) {
            Err("Solar is installing an update. Please wait for it to restart.".into())
        } else if self.resetting.load(std::sync::atomic::Ordering::SeqCst) {
            Err("Solar is resetting. Wait for setup to restart.".into())
        } else if self.exiting.load(std::sync::atomic::Ordering::SeqCst) {
            Err("Solar is quitting.".into())
        } else {
            Ok(())
        }
    }
    pub(crate) fn changed(&self) {
        let _ = self.events.send(AppEvent::State);
    }
    pub fn settings(&self) -> Result<Settings, String> {
        Ok(self.store.get("settings", "app")?.unwrap_or_default())
    }

    pub fn bootstrap(&self) -> Result<Bootstrap, String> {
        let orbits = self.store.list::<Orbit>("orbits")?;
        let sprite_ids: HashSet<_> = orbits.iter().map(|sprite| sprite.id.as_str()).collect();
        // Retired Sprites keep their private archives on disk. Group conversations
        // remain available to their other participants.
        let mut conversations: Vec<_> = self
            .store
            .list::<Conversation>("conversations")?
            .into_iter()
            .filter(|chat| {
                chat.sprite_ids.len() != 1 || sprite_ids.contains(chat.sprite_ids[0].as_str())
            })
            .collect();
        self.store.attach_thread_activity(&mut conversations)?;
        let providers = self
            .store
            .list::<ProviderProfile>("providers")?
            .into_iter()
            .map(|profile| {
                let connected = self.providers.status(&profile).unwrap_or(false);
                ProviderView { profile, connected }
            })
            .collect();
        let mut tasks = self.store.recent_tasks(100)?;
        for task in &mut tasks {
            if matches!(task.status.as_str(), "cancelled" | "interrupted")
                && task.user_message_id.is_some()
            {
                task.can_resume = conversations.iter().any(|chat| {
                    chat.id == task.conversation_id
                        && chat.permits_responder(&task.sprite_id)
                        && Self::resumable_chat(chat)
                }) && !self.store.resume_superseded(task)?;
            }
        }
        let projects = self.store.list("projects")?;
        let project_denials = self.current_project_denials(&projects)?;
        let sharing = self
            .sharing
            .lock()
            .map_err(|_| "Sharing lock unavailable")?
            .clone();
        Ok(Bootstrap {
            orbits,
            providers,
            projects,
            project_denials,
            shared_folders: self.store.list("shared_folders")?,
            conversations,
            routines: self
                .store
                .list::<Routine>("routines")?
                .into_iter()
                .map(|mut routine| {
                    // The folder watcher snapshot is only used by the scheduler.
                    routine.observed_signature = None;
                    routine
                })
                .collect(),
            tasks,
            approvals: self
                .approvals
                .lock()
                .map_err(|_| "Approval lock unavailable")?
                .values()
                .map(|(a, _)| a.clone())
                .collect(),
            settings: self.settings()?,
            mcp_servers: self
                .store
                .list::<McpServer>("mcp")?
                .into_iter()
                .map(|mut server| {
                    server.connected = self
                        .mcp_connected
                        .lock()
                        .map(|ids| ids.contains(&server.id))
                        .unwrap_or(false);
                    server.oauth_connected =
                        crate::mcp_oauth::load_credentials(&self.providers, &server.id).is_ok_and(
                            |credentials| {
                                credentials.oauth.is_some_and(|grant| {
                                    server.transport == "http"
                                        && server
                                            .url
                                            .as_deref()
                                            .is_some_and(|url| grant.belongs_to(url))
                                })
                            },
                        );
                    server
                })
                .collect(),
            sharing_sprite_ids: sharing
                .iter()
                .map(|share| share.sprite_id.clone())
                .collect(),
            sharing_conversation_id: sharing.map(|share| share.conversation_id),
            desktop_expanded: self
                .desktop_expanded
                .load(std::sync::atomic::Ordering::SeqCst),
            attention_items: self.attention_items()?,
        })
    }

    pub fn save_orbit(&self, orbit: Orbit) -> Result<Orbit, String> {
        let mut writes = self
            .orbit_write
            .lock()
            .map_err(|_| "Sprite storage unavailable")?;
        let saved = self.save_orbit_inner(orbit)?;
        *writes.entry(saved.id.clone()).or_default() += 1;
        Ok(saved)
    }

    /// Update only the avatar, preserving profile edits and private instructions.
    pub fn set_orbit_avatar(&self, sprite_id: &str, avatar_seed: String) -> Result<Orbit, String> {
        validate_id(sprite_id)?;
        validate_id(&avatar_seed)?;
        let mut writes = self
            .orbit_write
            .lock()
            .map_err(|_| "Sprite storage unavailable")?;
        let mut orbit = self.orbit(sprite_id)?;
        orbit.avatar_seed = Some(avatar_seed);
        let saved = self.save_orbit_inner(orbit)?;
        *writes.entry(saved.id.clone()).or_default() += 1;
        Ok(saved)
    }

    pub(crate) fn save_new_orbit(
        &self,
        orbit: Orbit,
        token: &CancellationToken,
    ) -> Result<Orbit, String> {
        let mut writes = self
            .orbit_write
            .lock()
            .map_err(|_| "Sprite storage unavailable")?;
        if token.is_cancelled() {
            return Err("Sprite creation cancelled".into());
        }
        if self.store.get::<Orbit>("orbits", &orbit.id)?.is_some() {
            return Err("This Sprite already exists. Open its profile to edit it.".into());
        }
        let saved = self.save_orbit_inner(orbit)?;
        *writes.entry(saved.id.clone()).or_default() += 1;
        Ok(saved)
    }

    pub(crate) fn orbit_profile_snapshot(&self, sprite_id: &str) -> Result<(Orbit, u64), String> {
        let writes = self
            .orbit_write
            .lock()
            .map_err(|_| "Sprite storage unavailable")?;
        Ok((self.orbit(sprite_id)?, *writes.get(sprite_id).unwrap_or(&0)))
    }

    /// Commit only if the profile the model expanded is still current. The
    /// model call happens outside this lock, so ordinary saves remain usable.
    pub(crate) fn save_expanded_orbit(
        &self,
        orbit: Orbit,
        original: &Orbit,
        generation: u64,
        token: &CancellationToken,
    ) -> Result<Orbit, String> {
        let mut writes = self
            .orbit_write
            .lock()
            .map_err(|_| "Sprite storage unavailable")?;
        self.ensure_running()?;
        if token.is_cancelled() {
            return Err("Sprite setup cancelled".into());
        }
        let current = self.orbit(&original.id)?;
        if orbit.id != original.id
            || *writes.get(&original.id).unwrap_or(&0) != generation
            || serde_json::to_value(&current).map_err(|e| e.to_string())?
                != serde_json::to_value(original).map_err(|e| e.to_string())?
        {
            return Err("This Sprite changed while its instructions were being updated. Reopen its settings and try again.".into());
        }
        let saved = self.save_orbit_inner(orbit)?;
        *writes.entry(saved.id.clone()).or_default() += 1;
        Ok(saved)
    }

    pub(crate) fn save_orbit_inner(&self, mut orbit: Orbit) -> Result<Orbit, String> {
        self.ensure_running()?;
        if orbit.id.is_empty() {
            orbit.id = id();
        }
        validate_id(&orbit.id)?;
        if let Some(seed) = &orbit.avatar_seed {
            validate_id(seed)?;
        }
        validate_text(&orbit.name, "Name", 100)?;
        validate_text(&orbit.role, "Role", 300)?;
        if orbit.tasks.len() > 32_000 {
            return Err("Sprite tasks are too long".into());
        }
        if orbit.instructions.len() > 32_000 || orbit.personality.len() > 8_000 {
            return Err("Sprite instructions are too long".into());
        }
        if !["ask", "workspace", "trusted"].contains(&orbit.autonomy.as_str()) {
            return Err("Unknown autonomy setting".into());
        }
        if orbit.x.is_some_and(|n| !n.is_finite()) || orbit.y.is_some_and(|n| !n.is_finite()) {
            return Err("Invalid desktop position".into());
        }
        for project in &orbit.project_ids {
            self.project(project)?;
        }
        if !orbit.provider_id.is_empty() {
            self.provider(&orbit.provider_id)?;
        }
        let previous = self.store.get::<Orbit>("orbits", &orbit.id)?;
        let deny_changes = previous
            .as_ref()
            .map(|previous| self.project_denial_changes(previous, &orbit))
            .transpose()?
            .flatten();
        let revoked_project = previous.as_ref().is_some_and(|previous| {
            previous
                .project_ids
                .iter()
                .any(|project| !orbit.project_ids.contains(project))
        });
        if let Some((_, next)) = &deny_changes {
            self.store_project_denials(&orbit.id, next)?;
        }
        let saved = (|| {
            if revoked_project {
                self.cancel_project_access_tasks(&orbit.id)?;
            }
            if previous.as_ref().is_some_and(|previous| {
                !orbit.enabled
                    || previous.provider_id != orbit.provider_id
                    || previous.model != orbit.model
                    || (previous.autonomy == "trusted" && orbit.autonomy != "trusted")
                    || (previous.autonomy == "workspace" && orbit.autonomy == "ask")
            }) {
                self.cancel_orbit_tasks(&orbit.id)?;
            }
            self.store.put("orbits", &orbit.id, &orbit)?;
            self.sync_workspace(&orbit.id)
                .and_then(|_| self.store.main_thread(&orbit.id).map(|_| ()))
        })();
        if let Err(error) = saved {
            if let Some((old, _)) = &deny_changes {
                self.store_project_denials(&orbit.id, old)?;
            }
            if let Some(previous) = previous {
                self.store.put("orbits", &orbit.id, &previous)?;
                let _ = self.sync_workspace(&orbit.id);
            } else {
                self.store.remove("orbits", &orbit.id)?;
            }
            return Err(error);
        }
        if !orbit.enabled {
            #[cfg(feature = "desktop")]
            self.tunnels.revoke_sprite(&orbit.id);
            self.clear_orbit_attention(&orbit.id);
        }
        self.changed();
        Ok(orbit)
    }

    pub fn delete_orbit(&self, sprite_id: &str) -> Result<(), String> {
        let mut writes = self
            .orbit_write
            .lock()
            .map_err(|_| "Sprite storage unavailable")?;
        self.orbit(sprite_id)?;
        let private_chats: Vec<String> = self
            .store
            .list::<Conversation>("conversations")?
            .into_iter()
            .filter(|chat| chat.sprite_ids.len() == 1 && chat.sprite_ids[0] == sprite_id)
            .map(|chat| chat.id)
            .collect();
        self.invalidate_workspace_sessions();
        for task in self.store.list::<Task>("tasks")? {
            if task.sprite_id == sprite_id {
                self.stop_task(&task.id)?;
            }
        }
        #[cfg(feature = "desktop")]
        crate::relay_sharing::forget_sprite(self, sprite_id)?;
        self.store.remove(SHELL_ACCESS_KIND, sprite_id)?;
        self.store.remove("orbits", sprite_id)?;
        for conversation_id in private_chats {
            self.clear_conversation_attachments(&conversation_id)?;
        }
        let mut shares = self.shared_folders()?;
        for share in &mut shares {
            share.sprite_ids.retain(|id| id != sprite_id);
        }
        shares.retain(|share| share.all_sprites || !share.sprite_ids.is_empty());
        self.store.replace_shared_folders(shares)?;
        *writes.entry(sprite_id.to_owned()).or_default() += 1;
        self.clear_orbit_attention(sprite_id);
        self.changed();
        Ok(())
    }

    fn cancel_orbit_tasks(&self, sprite_id: &str) -> Result<(), String> {
        self.invalidate_workspace_sessions();
        let active: Vec<_> = self
            .active
            .lock()
            .map_err(|_| "Task state unavailable")?
            .keys()
            .cloned()
            .collect();
        for id in active {
            let should_stop = {
                let schedule = self
                    .chat_schedule
                    .lock()
                    .map_err(|_| "Chat scheduling is unavailable")?;
                self.task(&id)?.is_some_and(|task| {
                    task.sprite_id == sprite_id && !schedule.awaiting_unaddressed_team_turn(&task)
                })
            };
            if should_stop {
                self.stop_task(&id)?;
            }
        }
        Ok(())
    }

    fn cancel_provider_tasks(&self, provider_id: &str) -> Result<(), String> {
        for orbit in self.store.list::<Orbit>("orbits")? {
            if orbit.provider_id == provider_id {
                self.cancel_orbit_tasks(&orbit.id)?;
            }
        }
        Ok(())
    }

    pub fn orbit(&self, sprite_id: &str) -> Result<Orbit, String> {
        self.store
            .get("orbits", sprite_id)?
            .ok_or_else(|| "Sprite no longer exists".into())
    }

    pub(crate) fn sprite_lifecycle(
        &self,
        sprite_id: &str,
    ) -> Result<Arc<tokio::sync::RwLock<()>>, String> {
        Ok(self
            .orbit_lifecycle
            .lock()
            .map_err(|_| "Sprite lifecycle is unavailable")?
            .entry(sprite_id.into())
            .or_insert_with(|| Arc::new(tokio::sync::RwLock::new(())))
            .clone())
    }
    pub fn provider(&self, provider_id: &str) -> Result<ProviderProfile, String> {
        self.store
            .get("providers", provider_id)?
            .ok_or_else(|| "Connect a model provider in Settings first".into())
    }
    pub fn project(&self, project_id: &str) -> Result<Project, String> {
        self.store
            .get("projects", project_id)?
            .ok_or_else(|| "Project no longer exists".into())
    }
    pub(crate) fn workspace(&self, sprite_id: &str) -> Result<PathBuf, String> {
        validate_id(sprite_id)?;
        let path = self.store.orbit_dir(sprite_id)?.join("workspace");
        let meta =
            std::fs::symlink_metadata(&path).map_err(|_| "Sprite workspace is unavailable")?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err("Sprite workspace must be a private real directory".into());
        }
        path.canonicalize().map_err(|e| e.to_string())
    }

    pub fn save_provider(&self, mut draft: ProviderDraft) -> Result<ProviderView, String> {
        self.ensure_running()?;
        if draft.profile.id.is_empty() {
            draft.profile.id = id();
        }
        validate_id(&draft.profile.id)?;
        validate_text(&draft.profile.name, "Provider name", 100)?;
        if matches!(
            draft.profile.kind,
            ProviderKind::OpenAi | ProviderKind::LiteLlm
        ) {
            let endpoint = url::Url::parse(&draft.profile.base_url)
                .map_err(|_| "Enter a valid provider URL")?;
            if !["http", "https"].contains(&endpoint.scheme())
                || endpoint.host_str().is_none()
                || !endpoint.username().is_empty()
                || endpoint.password().is_some()
                || endpoint.query().is_some()
                || endpoint.fragment().is_some()
            {
                return Err("Provider URL must use HTTP(S) without embedded credentials, query, or fragment".into());
            }
        }
        if draft.profile.kind == ProviderKind::Claude && !self.settings()?.experimental_claude {
            return Err("Enable experimental Claude subscriptions and acknowledge the provider warning first".into());
        }
        if self
            .store
            .get::<ProviderProfile>("providers", &draft.profile.id)?
            .is_some()
        {
            self.cancel_provider_tasks(&draft.profile.id)?;
        }
        if let Some(key) = draft.api_key.filter(|s| !s.trim().is_empty()) {
            self.providers.set_api_key(&draft.profile, &key)?;
        }
        self.store
            .put("providers", &draft.profile.id, &draft.profile)?;
        let connected = self.providers.status(&draft.profile)?;
        self.changed();
        Ok(ProviderView {
            profile: draft.profile,
            connected,
        })
    }

    pub async fn discover_models(&self, provider_id: &str) -> Result<Vec<String>, String> {
        let _operation = self.reset_operations.read().await;
        self.ensure_running()?;
        let profile = self.provider(provider_id)?;
        let models = self.providers.discover_models(&profile).await?;
        let mut current = self.provider(provider_id)?;
        if current.kind != profile.kind || current.base_url != profile.base_url {
            return Err("Provider changed while model discovery was running. Try again.".into());
        }
        if !models.is_empty() {
            current.models = models.clone();
            self.store.put("providers", provider_id, &current)?;
        }
        self.changed();
        Ok(models)
    }

    pub async fn start_login(&self, provider_id: &str) -> Result<serde_json::Value, String> {
        let _operation = self.reset_operations.read().await;
        self.ensure_running()?;
        let profile = self.provider(provider_id)?;
        if profile.kind == ProviderKind::Claude && !self.settings()?.experimental_claude {
            return Err("Experimental Claude subscriptions are disabled".into());
        }
        let start = self.providers.begin_login(&profile).await?;
        serde_json::to_value(start).map_err(|e| e.to_string())
    }

    pub fn logout_provider(&self, provider_id: &str) -> Result<(), String> {
        self.cancel_provider_tasks(provider_id)?;
        self.providers.logout(&self.provider(provider_id)?)?;
        self.changed();
        Ok(())
    }

    pub fn save_project(&self, project: Project) -> Result<Project, String> {
        self.ensure_running()?;
        let project = self.prepare_project(project)?;
        let _writes = self
            .orbit_write
            .lock()
            .map_err(|_| "Sprite storage unavailable")?;
        self.ensure_running()?;
        let previous = self.store.get::<Project>("projects", &project.id)?;
        let scope_changed = previous.as_ref().is_none_or(|previous| {
            previous.directory != project.directory || previous.git_url != project.git_url
        });
        self.store.put("projects", &project.id, &project)?;
        if scope_changed {
            self.invalidate_workspace_sessions();
            // Existing shells captured their exclusions when launched. Stop
            // them after publishing the new scope so no old command retains
            // access to a newly registered or relocated project folder.
            for token in self
                .active
                .lock()
                .map_err(|_| "Task state unavailable")?
                .values()
            {
                token.cancel();
            }
        }
        if let Err(error) = self.sync_all_workspaces() {
            if let Some(previous) = previous {
                self.store.put("projects", &project.id, &previous)?;
            } else {
                self.store.remove("projects", &project.id)?;
            }
            let _ = self.sync_all_workspaces();
            return Err(error);
        }
        self.changed();
        Ok(project)
    }

    pub fn create_conversation(
        &self,
        sprite_ids: Vec<String>,
        lead_sprite_id: String,
        title: String,
        project_id: Option<String>,
    ) -> Result<Conversation, String> {
        self.create_conversation_with_routine(sprite_ids, lead_sprite_id, title, project_id, None)
    }

    pub fn create_team(
        &self,
        sprite_ids: Vec<String>,
        lead_sprite_id: String,
        title: &str,
        objective: &str,
        project_id: Option<String>,
    ) -> Result<Conversation, String> {
        validate_team_members(&sprite_ids)?;
        self.create_conversation_record(
            sprite_ids,
            lead_sprite_id,
            team_title(title)?.to_owned(),
            project_id,
            None,
            team_objective(objective)?.to_owned(),
        )
    }

    pub fn update_team(
        &self,
        conversation_id: &str,
        sprite_ids: Vec<String>,
        lead_sprite_id: String,
        title: &str,
        objective: Option<&str>,
    ) -> Result<Conversation, String> {
        let title = team_title(title)?;
        let objective = objective.map(team_objective).transpose()?;
        validate_team_members(&sprite_ids)?;
        // Match Sprite deletion's lock order and exclude new submissions during roster changes.
        let _writes = self
            .orbit_write
            .lock()
            .map_err(|_| "Sprite storage unavailable")?;
        let _active = self.active.lock().map_err(|_| "Task lock unavailable")?;
        let _conversation = self
            .conversation_creation
            .lock()
            .map_err(|_| "Conversation lock unavailable")?;
        self.ensure_running()?;
        let previous = self
            .store
            .get::<Conversation>("conversations", conversation_id)?
            .filter(Conversation::is_team)
            .ok_or("Team not found")?;
        if sprite_ids != previous.sprite_ids || lead_sprite_id != previous.lead_sprite_id {
            if self.store.has_active_team_runs(conversation_id)? {
                return Err(
                    "Finish or stop the Team’s active work before changing its Sprites.".into(),
                );
            }
            self.validate_conversation_members(
                &sprite_ids,
                &lead_sprite_id,
                previous.project_id.as_deref(),
            )?;
        }
        let team = self.store.edit_team(conversation_id, |team| {
            team.title = title.to_owned();
            if let Some(objective) = objective {
                team.objective = objective.to_owned();
            }
            team.sprite_ids = sprite_ids;
            team.lead_sprite_id = lead_sprite_id;
            Ok(())
        })?;
        self.changed();
        Ok(team)
    }

    pub(crate) fn update_team_objective(
        &self,
        conversation_id: &str,
        sprite_id: &str,
        objective: &str,
    ) -> Result<Conversation, String> {
        self.ensure_running()?;
        let objective = team_objective(objective)?;
        let team = self.store.edit_team(conversation_id, |team| {
            if !team.sprite_ids.iter().any(|id| id == sprite_id) {
                return Err("This Sprite is no longer on the Team.".into());
            }
            team.objective = objective.to_owned();
            Ok(())
        })?;
        self.changed();
        Ok(team)
    }

    #[cfg(any(feature = "desktop", test))]
    pub(crate) fn delete_team_chat(&self, conversation_id: &str) -> Result<(), String> {
        validate_id(conversation_id)?;
        let _operation = self
            .reset_operations
            .try_read()
            .map_err(|_| "Solar is busy")?;
        let removed = {
            // Follow the same lock order as Team edits and chat submissions.
            let _writes = self
                .orbit_write
                .lock()
                .map_err(|_| "Sprite storage unavailable")?;
            let active = self.active.lock().map_err(|_| "Task lock unavailable")?;
            let _conversation = self
                .conversation_creation
                .lock()
                .map_err(|_| "Conversation lock unavailable")?;
            let _attachments = self
                .attachment_write
                .lock()
                .map_err(|_| "Attachment storage is busy")?;
            self.ensure_running()?;
            self.store.delete_team_threads(
                conversation_id,
                |task| active.contains_key(task),
                |ids| self.remove_thread_attachment_directories(ids),
            )?
        };
        for id in removed {
            self.clear_thread_attention(&id);
        }
        self.changed();
        Ok(())
    }

    pub fn open_main_thread(&self, sprite_id: &str) -> Result<Conversation, String> {
        self.ensure_running()?;
        let (thread, changed) = self.store.main_thread(sprite_id)?;
        if changed {
            self.changed();
        }
        Ok(thread)
    }

    pub fn rename_thread(
        &self,
        conversation_id: &str,
        title: &str,
    ) -> Result<Conversation, String> {
        self.ensure_running()?;
        let thread = self.store.rename_thread(conversation_id, title, |_| true)?;
        self.changed();
        Ok(thread)
    }

    pub(crate) fn create_conversation_with_routine(
        &self,
        sprite_ids: Vec<String>,
        lead_sprite_id: String,
        title: String,
        project_id: Option<String>,
        routine_id: Option<String>,
    ) -> Result<Conversation, String> {
        self.create_conversation_record(
            sprite_ids,
            lead_sprite_id,
            title,
            project_id,
            routine_id,
            String::new(),
        )
    }

    pub(crate) fn validate_conversation_members(
        &self,
        sprite_ids: &[String],
        lead_sprite_id: &str,
        project_id: Option<&str>,
    ) -> Result<(), String> {
        if !sprite_ids.iter().any(|id| id == lead_sprite_id) {
            return Err("Choose at least one Sprite and a lead from the team".into());
        }
        let denied = project_id
            .map(|id| {
                self.project(id)
                    .and_then(|project| self.current_project_denials(&[project]))
            })
            .transpose()?
            .unwrap_or_default();
        for sprite_id in sprite_ids {
            let orbit = self.orbit(sprite_id)?;
            if !orbit.enabled {
                return Err(format!("{} is disabled", orbit.name));
            }
            if let Some(project_id) = project_id
                && (!orbit.project_ids.iter().any(|id| id == project_id)
                    || denied.iter().any(|item| item.sprite_id == orbit.id))
            {
                return Err(format!(
                    "Add this project to {}’s context before selecting it for the conversation",
                    orbit.name
                ));
            }
        }
        Ok(())
    }

    fn create_conversation_record(
        &self,
        sprite_ids: Vec<String>,
        lead_sprite_id: String,
        title: String,
        project_id: Option<String>,
        routine_id: Option<String>,
        objective: String,
    ) -> Result<Conversation, String> {
        self.ensure_running()?;
        let _lock = self
            .conversation_creation
            .lock()
            .map_err(|_| "Conversation lock unavailable")?;
        let project_id = project_id.filter(|s| !s.is_empty());
        self.validate_conversation_members(&sprite_ids, &lead_sprite_id, project_id.as_deref())?;
        if sprite_ids.len() == 1 && routine_id.is_none() && project_id.is_none() {
            return self.open_main_thread(&lead_sprite_id);
        }
        if sprite_ids.len() == 1
            && routine_id.is_none()
            && let Some(existing) = self
                .store
                .list::<Conversation>("conversations")?
                .into_iter()
                .find(|c| {
                    c.sprite_ids == sprite_ids
                        && c.project_id == project_id
                        && !c.is_routine()
                        && c.delegation_ancestry.is_empty()
                })
        {
            return Ok(existing);
        }
        let conversation = Conversation {
            latest_assistant_at: None,
            id: id(),
            title: if title.trim().is_empty() {
                "New conversation".into()
            } else {
                title
            },
            objective,
            sprite_ids,
            lead_sprite_id,
            project_id,
            created_at: now(),
            main_thread: false,
            parent_conversation_id: None,
            parent_item_id: None,
            delegation_ancestry: Vec::new(),
            routine_run: routine_id.is_some(),
            routine_id,
        };
        self.store
            .put("conversations", &conversation.id, &conversation)?;
        self.changed();
        Ok(conversation)
    }

    pub fn messages(&self, conversation_id: &str) -> Result<Vec<Message>, String> {
        self.store.messages(conversation_id)
    }

    pub fn message_page(
        &self,
        conversation_id: &str,
        before: Option<&str>,
        limit: u16,
    ) -> Result<Vec<Message>, String> {
        self.store.message_page(conversation_id, before, limit)
    }

    pub fn task(&self, task_id: &str) -> Result<Option<Task>, String> {
        self.store.get("tasks", task_id)
    }

    /// Threads with a running turn or a turn waiting on approval.
    pub fn working_thread_ids(&self, sprite_ids: &[String]) -> Result<HashSet<String>, String> {
        self.store.working_thread_ids(sprite_ids)
    }

    pub(crate) fn message(
        &self,
        conversation_id: &str,
        sprite_id: Option<String>,
        role: &str,
        content: String,
    ) -> Result<Message, String> {
        self.message_with_attachments(conversation_id, sprite_id, role, content, Vec::new())
    }

    pub(crate) fn message_with_attachments(
        &self,
        conversation_id: &str,
        sprite_id: Option<String>,
        role: &str,
        content: String,
        attachments: Vec<ChatAttachment>,
    ) -> Result<Message, String> {
        let message = Message {
            id: id(),
            conversation_id: conversation_id.into(),
            sprite_id,
            role: role.into(),
            content,
            created_at: now(),
            attachments,
            tool_activity: None,
            task_id: None,
        };
        if role == "user" {
            self.store.save_user_input(&message)?;
        } else {
            self.store.save_message(&message)?;
        }
        let _ = self.events.send(AppEvent::Message(message.clone()));
        Ok(message)
    }

    pub fn memories(
        &self,
        sprite_id: Option<&str>,
        project_id: Option<&str>,
    ) -> Result<Vec<Memory>, String> {
        Ok(self
            .store
            .list::<Memory>("memories")?
            .into_iter()
            .filter(|m| {
                if sprite_id.is_none() && project_id.is_none() {
                    return true;
                }
                m.is_system()
                    || sprite_id.is_some_and(|id| m.sprite_ids().iter().any(|owner| owner == id))
                    || project_id
                        .is_some_and(|id| m.project_ids().iter().any(|project| project == id))
            })
            .collect())
    }

    pub fn save_memory(&self, mut memory: Memory) -> Result<Memory, String> {
        self.ensure_running()?;
        if memory.id.is_empty() {
            memory.id = id();
        }
        validate_id(&memory.id)?;
        validate_text(&memory.content, "Memory", 16_000)?;
        memory.sprite_ids = memory.sprite_ids();
        memory.project_ids = memory.project_ids();
        if !memory.sprite_ids.is_empty() && !memory.project_ids.is_empty() {
            return Err("Choose Sprite sharing or project sharing for a memory".into());
        }
        for owner in &memory.sprite_ids {
            self.orbit(owner)?;
        }
        for project in &memory.project_ids {
            self.project(project)?;
        }
        // One private owner lives in that Orbit's database; shared memories live centrally.
        memory.sprite_id = (memory.sprite_ids.len() == 1).then(|| memory.sprite_ids[0].clone());
        memory.project_id = (memory.project_ids.len() == 1).then(|| memory.project_ids[0].clone());
        if memory.created_at.is_empty() {
            memory.created_at = now();
        }
        self.store.put("memories", &memory.id, &memory)?;
        self.memory_index.changed.notify_one();
        self.changed();
        Ok(memory)
    }

    pub fn delete_memory(&self, memory_id: &str) -> Result<(), String> {
        self.store.remove("memories", memory_id)?;
        self.changed();
        Ok(())
    }

    pub fn export_orbit(&self, sprite_id: &str) -> Result<String, String> {
        let mut orbit = self.orbit(sprite_id)?;
        orbit.provider_id.clear();
        orbit.project_ids.clear();
        orbit.x = None;
        orbit.y = None;
        serde_json::to_string_pretty(&OrbitExport {
            schema_version: 1,
            orbit,
        })
        .map_err(|e| e.to_string())
    }

    pub fn import_orbit(&self, profile_json: &str) -> Result<Orbit, String> {
        if profile_json.len() > 64_000 {
            return Err("Sprite profile is too large".into());
        }
        let mut export: OrbitExport =
            serde_json::from_str(profile_json).map_err(|e| e.to_string())?;
        if export.schema_version != 1 {
            return Err("Unsupported Sprite profile version".into());
        }
        export.orbit.id = id();
        export.orbit.provider_id.clear();
        export.orbit.project_ids.clear();
        export.orbit.autonomy = "ask".into();
        export.orbit.x = None;
        export.orbit.y = None;
        self.save_orbit(export.orbit)
    }

    pub fn save_settings(&self, mut settings: Settings) -> Result<Settings, String> {
        self.ensure_running()?;
        let _write = self
            .settings_write
            .lock()
            .map_err(|_| "Settings are unavailable")?;
        settings.max_concurrent = settings.max_concurrent.clamp(1, 8);
        settings.max_concurrent_subagents = settings.max_concurrent_subagents.clamp(1, 8);
        settings.max_stalled_attempts = settings.max_stalled_attempts.clamp(1, 8);
        settings.attention_volume = if settings.attention_volume.is_finite() {
            settings.attention_volume.clamp(0.0, 1.0)
        } else {
            0.35
        };
        let previous = self.settings()?;
        // The explicit onboarding commands own progress. A settings form that
        // was opened on an earlier slide must not accidentally rewind it.
        settings.onboarding_complete = previous.onboarding_complete;
        settings.onboarding_step = previous.onboarding_step;
        settings.sound_effects_volume = if settings.sound_effects_volume.is_finite() {
            settings.sound_effects_volume.clamp(0.0, 0.5)
        } else {
            0.25
        };
        if previous.experimental_claude && !settings.experimental_claude {
            for profile in self.store.list::<ProviderProfile>("providers")? {
                if profile.kind == ProviderKind::Claude {
                    self.cancel_provider_tasks(&profile.id)?;
                }
            }
        }
        self.store.put("settings", "app", &settings)?;
        if previous.routine_thread_retention_hours != settings.routine_thread_retention_hours
            && let Err(error) =
                self.apply_routine_retention(settings.routine_thread_retention_hours)
        {
            eprintln!("Solar routine history cleanup: {error}");
        }
        self.model_notify.notify_waiters();
        self.model_notify.notify_one();
        self.autonomy_change.send_replace(());
        self.changed();
        Ok(settings)
    }

    pub fn save_routine(&self, routine: Routine) -> Result<Routine, String> {
        self.ensure_running()?;
        let _write = self
            .routine_write
            .lock()
            .map_err(|_| "Routine storage unavailable")?;
        self.save_routine_locked(routine)
    }

    pub(crate) fn update_routine_with<F>(
        &self,
        routine_id: &str,
        update: F,
    ) -> Result<Routine, String>
    where
        F: FnOnce(&mut Routine) -> Result<(), String>,
    {
        self.ensure_running()?;
        let _write = self
            .routine_write
            .lock()
            .map_err(|_| "Routine storage unavailable")?;
        validate_id(routine_id)?;
        let mut routine = self
            .store
            .get::<Routine>("routines", routine_id)?
            .ok_or("Routine not found")?;
        update(&mut routine)?;
        if routine.id != routine_id {
            return Err("A routine's identifier cannot be changed".into());
        }
        self.save_routine_locked(routine)
    }

    fn save_routine_locked(&self, mut routine: Routine) -> Result<Routine, String> {
        if routine.id.is_empty() {
            routine.id = id();
        }
        validate_id(&routine.id)?;
        let previous = self.store.get::<Routine>("routines", &routine.id)?;
        self.orbit(&routine.sprite_id)?;
        validate_text(&routine.prompt, "Routine prompt", 16_000)?;
        if !["cron", "interval", "folder", "completion"].contains(&routine.trigger.as_str()) {
            return Err("Unknown routine trigger".into());
        }
        if routine.title.trim().is_empty() {
            routine.title = routine
                .prompt
                .lines()
                .next()
                .unwrap_or("Routine")
                .chars()
                .take(100)
                .collect();
        }
        validate_text(&routine.title, "Routine title", 160)?;
        if routine.trigger == "cron" {
            crate::routines::parse_cron(&routine.cron)?;
        }
        routine.interval_minutes = routine.interval_minutes.clamp(1, 43_200);
        if routine.trigger == "folder" && routine.project_id.is_none() {
            return Err("Folder routines need a project".into());
        }
        if let Some(project_id) = &routine.project_id {
            self.project(project_id)?;
            if !self
                .orbit(&routine.sprite_id)?
                .project_ids
                .contains(project_id)
            {
                return Err("Add this project to the Sprite’s context first".into());
            }
        }
        // These fields belong to the scheduler, not an editor or agent. Keep
        // an existing schedule's history while restarting folder observation
        // when its source changes.
        routine.last_run_at = previous
            .as_ref()
            .and_then(|previous| previous.last_run_at.clone())
            .or_else(|| Some(now()));
        routine.observed_signature = previous.and_then(|previous| {
            (previous.trigger == routine.trigger && previous.project_id == routine.project_id)
                .then_some(previous.observed_signature)
                .flatten()
        });
        self.store.put("routines", &routine.id, &routine)?;
        self.changed();
        Ok(routine)
    }

    pub fn delete_routine(&self, routine_id: &str) -> Result<(), String> {
        self.delete_routine_checked(routine_id, |_| Ok(()))
    }

    pub(crate) fn delete_routine_checked<F>(&self, routine_id: &str, check: F) -> Result<(), String>
    where
        F: FnOnce(&Routine) -> Result<(), String>,
    {
        self.ensure_running()?;
        let _write = self
            .routine_write
            .lock()
            .map_err(|_| "Routine storage unavailable")?;
        validate_id(routine_id)?;
        let routine = self
            .store
            .get::<Routine>("routines", routine_id)?
            .ok_or("Routine not found")?;
        check(&routine)?;
        self.store.remove("routines", routine_id)?;
        self.changed();
        Ok(())
    }

    #[cfg(feature = "desktop")]
    pub(crate) async fn take_over_browser(
        &self,
        sprite_id: &str,
    ) -> Result<solar_tools::BrowserTakeover, String> {
        self.take_over_browser_for(sprite_id, None).await
    }

    #[cfg(feature = "desktop")]
    pub(crate) async fn take_over_browser_for(
        &self,
        sprite_id: &str,
        approval_id: Option<&str>,
    ) -> Result<solar_tools::BrowserTakeover, String> {
        let _operation = self.reset_operations.read().await;
        // Match the order in execute_tool. Wait out previous input and screen
        // capture before showing any private page, including on a manual open.
        let _computer = self.computer_action_gate.lock().await;
        let _sharing = self.screen_share_gate.lock().await;
        self.ensure_running()?;
        validate_id(sprite_id)?;
        if !self.orbit(sprite_id)?.enabled
            || self
                .resetting_orbits
                .lock()
                .map_err(|_| "Sprite reset state unavailable")?
                .contains(sprite_id)
        {
            return Err("This Sprite is unavailable.".into());
        }
        if self.screen_share_matches(None, None)? {
            return Err("Stop screen sharing before opening a Sprite’s browser.".into());
        }
        if self.headless {
            return Err("Browser takeover requires a desktop Sprite.".into());
        }
        let denied = self.protected_roots_for(&[sprite_id.to_owned()])?;
        let handoff = self
            .approvals
            .lock()
            .map_err(|_| "Approvals are unavailable.")?
            .values()
            .any(|(approval, _)| {
                approval.sprite_id == sprite_id
                    && approval.tool == "browser_handoff"
                    && approval_id.is_none_or(|id| approval.id == id)
            });
        if approval_id.is_some() && !handoff {
            return Err("This browser handoff is no longer pending.".into());
        }
        // A handoff must use the original page. Never replace it silently if it closed.
        if handoff {
            return self
                .tools
                .browser_take_over_scoped(
                    sprite_id,
                    cfg!(target_os = "macos") && !denied.is_empty(),
                )
                .await;
        }
        let workspace = self.workspace(sprite_id)?;
        std::fs::create_dir_all(&workspace).map_err(|_| "The Sprite workspace is unavailable.")?;
        let context = solar_tools::ToolContext {
            local_access: if denied.is_empty() {
                solar_tools::LocalAccess::UserAccount
            } else {
                solar_tools::LocalAccess::GuardedAccount
            },
            sprite_id: sprite_id.to_owned(),
            data_directory: self.store.orbit_dir(sprite_id)?,
            allowed_roots: vec![workspace.clone()],
            workspace,
            mounts: self.sync_workspace(sprite_id).unwrap_or_default(),
            denied_roots: denied,
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        self.tools.open_browser_for_user(&context).await
    }

    pub(crate) async fn private_browser_active(&self) -> bool {
        #[cfg(feature = "desktop")]
        if self.browser_popups.active(None) || self.tunnels.client_active() {
            return true;
        }
        self.tools.browser_in_use().await
    }

    pub async fn start_screen_share(
        &self,
        sprite_id: &str,
        conversation_id: &str,
    ) -> Result<(), String> {
        let _operation = self.reset_operations.read().await;
        let _sharing = self.screen_share_gate.lock().await;
        self.ensure_running()?;
        validate_id(sprite_id)?;
        validate_id(conversation_id)?;
        let sprite = self.orbit(sprite_id)?;
        let conversation = self
            .store
            .get::<Conversation>("conversations", conversation_id)?;
        if !sprite.enabled || !conversation.is_some_and(|chat| chat.permits_responder(sprite_id)) {
            return Err("Choose an enabled Sprite in this thread to share your screen.".into());
        }
        if self
            .resetting_orbits
            .lock()
            .map_err(|_| "Sprite reset state unavailable")?
            .contains(sprite_id)
        {
            return Err(
                "Wait for this Sprite to finish clearing its data before sharing your screen."
                    .into(),
            );
        }
        if self.private_browser_active().await {
            return Err("Close the private browser view before sharing your screen.".into());
        }
        self.tools.start_screen_share(sprite_id).await?;
        *self
            .sharing
            .lock()
            .map_err(|_| "Sharing lock unavailable")? = Some(ScreenShare {
            sprite_id: sprite_id.into(),
            conversation_id: conversation_id.into(),
        });
        self.changed();
        Ok(())
    }

    pub(crate) fn screen_share_active(
        &self,
        sprite_id: &str,
        conversation_id: &str,
    ) -> Result<bool, String> {
        self.screen_share_matches(Some(sprite_id), Some(conversation_id))
    }

    pub(crate) fn screen_share_matches(
        &self,
        sprite_id: Option<&str>,
        conversation_id: Option<&str>,
    ) -> Result<bool, String> {
        Ok(self
            .sharing
            .lock()
            .map_err(|_| "Sharing lock unavailable")?
            .as_ref()
            .is_some_and(|share| share.matches(sprite_id, conversation_id)))
    }

    pub async fn stop_screen_share(
        &self,
        sprite_id: &str,
        conversation_id: &str,
    ) -> Result<(), String> {
        self.stop_matching_screen_share(Some(sprite_id), Some(conversation_id))
            .await
    }

    pub(crate) async fn finish_screen_share(&self, conversation_id: &str) -> Result<(), String> {
        self.stop_matching_screen_share(None, Some(conversation_id))
            .await
    }

    pub(crate) async fn stop_sprite_screen_share(&self, sprite_id: &str) -> Result<(), String> {
        self.stop_matching_screen_share(Some(sprite_id), None).await
    }

    async fn stop_matching_screen_share(
        &self,
        sprite_id: Option<&str>,
        conversation_id: Option<&str>,
    ) -> Result<(), String> {
        if !self.screen_share_matches(sprite_id, conversation_id)? {
            return Ok(());
        }
        let _sharing = self.screen_share_gate.lock().await;
        let stopped = {
            let mut share = self
                .sharing
                .lock()
                .map_err(|_| "Sharing lock unavailable")?;
            if !share
                .as_ref()
                .is_some_and(|active| active.matches(sprite_id, conversation_id))
            {
                return Ok(());
            }
            share.take()
        };
        let Some(stopped) = stopped else {
            return Ok(());
        };
        let result = self.tools.stop_screen_share(&stopped.sprite_id).await;
        self.changed();
        result
    }

    pub(crate) async fn poll_screen_share(&self) {
        let Ok(_sharing) = self.screen_share_gate.try_lock() else {
            return;
        };
        let Some(share) = self.sharing.lock().ok().and_then(|active| active.clone()) else {
            return;
        };
        let context = solar_tools::ToolContext {
            local_access: solar_tools::LocalAccess::UserAccount,
            sprite_id: share.sprite_id.clone(),
            data_directory: self.data_dir.clone(),
            workspace: self.data_dir.clone(),
            allowed_roots: Vec::new(),
            mounts: Vec::new(),
            denied_roots: Vec::new(),
            allow_host_execution: false,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        if let Ok(Ok(output)) = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            self.tools
                .execute("native_permissions", serde_json::json!({}), &context),
        )
        .await
            && serde_json::from_str::<serde_json::Value>(&output.content)
                .ok()
                .and_then(|value| value["sharing"].as_bool())
                == Some(false)
        {
            if let Ok(mut active) = self.sharing.lock() {
                *active = None;
            }
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                self.tools.stop_screen_share(&share.sprite_id),
            )
            .await;
            self.changed();
        }
    }

    pub async fn save_mcp_server(&self, draft: McpServerDraft) -> Result<McpServer, String> {
        let _operation = self.reset_operations.read().await;
        self.ensure_running()?;
        crate::mcp_setup::validate_draft(&draft)?;
        let mut server = draft.server;
        if server.id.is_empty() {
            server.id = id();
        }
        validate_id(&server.id)?;
        validate_text(&server.name, "Server name", 100)?;
        if !["stdio", "http"].contains(&server.transport.as_str()) {
            return Err("Unknown MCP transport".into());
        }
        self.cancel_mcp_tasks(&server.id)?;
        self.tools.disconnect_mcp(&server.id).await?;
        self.mcp_connected
            .lock()
            .map_err(|_| "MCP lock unavailable")?
            .remove(&server.id);
        let _write = self.mcp_oauth_writes.lock().await;
        server.revision = self
            .store
            .get::<McpServer>("mcp", &server.id)?
            .map(|s| s.revision)
            .unwrap_or(0)
            .saturating_add(1);
        let mut credentials = if draft.clear_credentials {
            McpCredentials::default()
        } else {
            crate::mcp_oauth::load_credentials(&self.providers, &server.id)?
        };
        let oauth_changed = credentials.oauth.as_ref().is_some_and(|grant| {
            server.transport != "http"
                || !server
                    .url
                    .as_deref()
                    .is_some_and(|url| grant.belongs_to(url))
        });
        if oauth_changed {
            credentials.oauth = None;
        }
        let write_credentials = draft.clear_credentials
            || oauth_changed
            || draft.env.is_some()
            || draft.headers.is_some();
        if let Some(env) = draft.env {
            credentials.env = env;
        }
        if let Some(headers) = draft.headers {
            credentials.headers = headers;
        }
        if write_credentials {
            crate::mcp_oauth::save_credentials(&self.providers, &server.id, &credentials)?;
        }
        server.has_credentials = !credentials.env.is_empty() || !credentials.headers.is_empty();
        server.oauth_connected = false;
        server.connected = false;
        self.store.put("mcp", &server.id, &server)?;
        self.mcp_oauth_epoch
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        server.oauth_connected = credentials.oauth.is_some();
        self.changed();
        Ok(server)
    }

    pub async fn connect_mcp(&self, server_id: &str) -> Result<usize, String> {
        let _operation = self.reset_operations.read().await;
        self.ensure_running()?;
        let server: McpServer = self
            .store
            .get("mcp", server_id)?
            .ok_or("MCP server not found")?;
        if !server.enabled {
            return Err("Enable this MCP server before connecting".into());
        }
        let revision = server.revision;
        let credentials = crate::mcp_oauth::load_credentials(&self.providers, server_id)?;
        let authorization = credentials.oauth.as_ref().and_then(|grant| {
            (server.transport == "http"
                && server
                    .url
                    .as_deref()
                    .is_some_and(|url| grant.belongs_to(url)))
            .then(|| {
                grant.resolver(
                    server_id.into(),
                    self.providers.clone(),
                    self.mcp_oauth_writes.clone(),
                )
            })
        });
        let remote = server.transport == "http";
        let transport = if server.transport == "stdio" {
            McpTransport::Stdio {
                command: server.command.ok_or("A command is required")?,
                args: server.args,
                env: credentials.env,
            }
        } else {
            McpTransport::Http {
                url: server.url.ok_or("A URL is required")?,
                headers: credentials.headers,
            }
        };
        let config = McpConfig {
            id: server.id,
            name: server.name,
            transport,
        };
        let definitions = match authorization {
            Some(authorization) => self.tools.connect_mcp_authorized(config, authorization).await,
            None if self.headless => self.tools.connect_container_mcp(config).await,
            None => self.tools.connect_mcp(config, true).await,
        }.map_err(|error| {
            if remote && error.starts_with("MCP HTTP 401") {
                "MCP server returned HTTP 401. Use browser sign-in for OAuth, or check the saved HTTP credentials.".into()
            } else {
                error
            }
        })?;
        if self
            .store
            .get::<McpServer>("mcp", server_id)?
            .is_none_or(|current| !current.enabled || current.revision != revision)
        {
            self.tools.disconnect_mcp(server_id).await?;
            return Err("MCP configuration changed while connecting. Connect again with the current settings.".into());
        }
        self.mcp_connected
            .lock()
            .map_err(|_| "MCP lock unavailable")?
            .insert(server_id.into());
        self.changed();
        Ok(definitions.len())
    }

    pub async fn delete_mcp_server(&self, server_id: &str) -> Result<(), String> {
        let _operation = self.reset_operations.read().await;
        self.ensure_running()?;
        self.cancel_mcp_tasks(server_id)?;
        self.tools.disconnect_mcp(server_id).await?;
        self.mcp_connected
            .lock()
            .map_err(|_| "MCP lock unavailable")?
            .remove(server_id);
        let _write = self.mcp_oauth_writes.lock().await;
        self.store.remove("mcp", server_id)?;
        self.providers.delete_integration_secret(server_id)?;
        self.mcp_oauth_epoch
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.changed();
        Ok(())
    }

    fn cancel_mcp_tasks(&self, server_id: &str) -> Result<(), String> {
        let prefix = format!("mcp__{server_id}__");
        for task in self.store.list::<Task>("tasks")? {
            if task.summary.contains(&prefix) {
                self.stop_task(&task.id)?;
            }
        }
        Ok(())
    }

    pub(crate) fn defer_run_recovery(&self, task: &Task) -> bool {
        self.exiting.load(std::sync::atomic::Ordering::SeqCst) && task.can_resume
    }

    pub async fn shutdown_for_exit(&self) {
        self.exiting
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.memory_index.stopped.cancel();
        self.shutdown().await;
    }

    pub async fn shutdown(&self) {
        crate::orbit_prompt::cancel_all_analyses();
        if let Ok(active) = self.active.lock() {
            for token in active.values() {
                token.cancel();
            }
        }
        let _sharing = self.screen_share_gate.lock().await;
        #[cfg(feature = "desktop")]
        {
            self.terminals.clear();
            self.remote_browser.clear();
            self.tunnels.clear();
        }
        self.tools.shutdown().await;
        if let Ok(mut share) = self.sharing.lock() {
            *share = None;
        }
    }
}

#[cfg(test)]
mod screen_share_tests {
    use super::*;

    #[tokio::test]
    async fn screen_share_cleanup_stays_with_its_thread_during_replacement() {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().into()).unwrap();
        let share_gate = engine.screen_share_gate.lock().await;
        *engine.sharing.lock().unwrap() = Some(ScreenShare {
            sprite_id: "sprite".into(),
            conversation_id: "first-thread".into(),
        });

        assert!(
            engine
                .screen_share_active("sprite", "first-thread")
                .unwrap()
        );
        assert!(
            !engine
                .screen_share_active("sprite", "other-thread")
                .unwrap()
        );
        assert!(!engine.screen_share_active("other", "first-thread").unwrap());

        let mut unrelated = std::pin::pin!(engine.finish_screen_share("other-thread"));
        assert!(matches!(
            futures::poll!(&mut unrelated),
            std::task::Poll::Ready(Ok(()))
        ));

        let mut old_run = std::pin::pin!(engine.finish_screen_share("first-thread"));
        assert!(futures::poll!(&mut old_run).is_pending());
        // A later user gesture replaces the grant before the old run can clean up.
        *engine.sharing.lock().unwrap() = Some(ScreenShare {
            sprite_id: "sprite".into(),
            conversation_id: "other-thread".into(),
        });
        drop(share_gate);
        old_run.await.unwrap();
        assert!(
            engine
                .screen_share_active("sprite", "other-thread")
                .unwrap()
        );
        engine.finish_screen_share("other-thread").await.unwrap();
        assert!(
            !engine
                .screen_share_active("sprite", "other-thread")
                .unwrap()
        );
    }
}
