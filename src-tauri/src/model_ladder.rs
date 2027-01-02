//! Shared model priority ladder used by every Orbit.
//!
//! One ordered list of provider models, daily health, and automatic fallback
//! replace the old per-Orbit model picker.

use crate::{
    engine::Engine,
    model::{Orbit, now},
};
use chrono::Local;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use solar_agent_core::{
    AgentError, AgentErrorKind, AgentEvent, ConversationMessage, MessageContent, MessageRole,
    StopReason, TurnCommand, TurnRequest, turn_control,
};
use solar_providers::{ProviderKind, ProviderProfile};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

pub(crate) const STORE_KIND: &str = "model_ladder";
pub(crate) const STORE_ID: &str = "app";
pub(crate) const FALLBACK_CONTEXT_WINDOW: u32 = 128_000;
pub(crate) const NO_MODEL_MESSAGE: &str =
    "Add a model in Settings → Models before this Orbit can respond.";
pub(crate) const ALL_DISABLED_MESSAGE: &str = "Every model is unavailable today. Refresh health in Settings → Models, or wait until tomorrow.";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelLadder {
    #[serde(default)]
    pub entries: Vec<ModelLadderEntry>,
    #[serde(default)]
    pub health: Vec<ModelHealth>,
    #[serde(default)]
    pub migrated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelLadderEntry {
    pub provider_id: String,
    pub model: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_enabled() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ModelHealthStatus {
    Healthy,
    DisabledToday,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelHealth {
    pub provider_id: String,
    pub model: String,
    #[serde(default)]
    pub status: ModelHealthStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_checked_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_checked_day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_day: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelLadderEntryView {
    pub provider_id: String,
    pub provider_name: String,
    pub model: String,
    pub enabled: bool,
    pub status: ModelHealthStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_checked_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub context_window: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ModelLadderView {
    pub entries: Vec<ModelLadderEntryView>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LadderChoice {
    pub provider_id: String,
    pub model: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FailureClass {
    Fallback { reason: String },
    Content,
    Cancelled,
    Other,
}

pub(crate) fn local_day() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

pub(crate) fn entry_key(provider_id: &str, model: &str) -> String {
    format!("{provider_id}\u{1f}{model}")
}

pub(crate) fn migrate_entries(
    orbits: &[Orbit],
    providers: &[ProviderProfile],
) -> Vec<ModelLadderEntry> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let push = |entries: &mut Vec<ModelLadderEntry>,
                seen: &mut HashSet<String>,
                provider_id: &str,
                model: &str| {
        let provider_id = provider_id.trim();
        let model = model.trim();
        if provider_id.is_empty() || model.is_empty() {
            return;
        }
        if seen.insert(entry_key(provider_id, model)) {
            entries.push(ModelLadderEntry {
                provider_id: provider_id.to_owned(),
                model: model.to_owned(),
                enabled: true,
            });
        }
    };
    for orbit in orbits {
        push(&mut entries, &mut seen, &orbit.provider_id, &orbit.model);
    }
    for provider in providers {
        for model in &provider.models {
            push(&mut entries, &mut seen, &provider.id, model);
        }
    }
    entries
}

pub(crate) fn merge_catalog(
    ladder: &mut ModelLadder,
    orbits: &[Orbit],
    providers: &[ProviderProfile],
) {
    let provider_ids: HashSet<_> = providers
        .iter()
        .map(|provider| provider.id.as_str())
        .collect();
    ladder
        .entries
        .retain(|entry| provider_ids.contains(entry.provider_id.as_str()));
    ladder
        .health
        .retain(|health| provider_ids.contains(health.provider_id.as_str()));
    let mut seen: HashSet<String> = ladder
        .entries
        .iter()
        .map(|entry| entry_key(&entry.provider_id, &entry.model))
        .collect();
    for extra in migrate_entries(orbits, providers) {
        if seen.insert(entry_key(&extra.provider_id, &extra.model)) {
            ladder.entries.push(extra);
        }
    }
}

pub(crate) fn health_for<'a>(
    ladder: &'a ModelLadder,
    provider_id: &str,
    model: &str,
) -> Option<&'a ModelHealth> {
    ladder
        .health
        .iter()
        .find(|health| health.provider_id == provider_id && health.model == model)
}

pub(crate) fn displayed_status(health: Option<&ModelHealth>, today: &str) -> ModelHealthStatus {
    let Some(health) = health else {
        return ModelHealthStatus::Unknown;
    };
    if health.disabled_day.as_deref() == Some(today) {
        return ModelHealthStatus::DisabledToday;
    }
    if health.last_checked_day.as_deref() == Some(today) {
        return health.status;
    }
    if health.status == ModelHealthStatus::DisabledToday {
        return ModelHealthStatus::Unknown;
    }
    health.status
}

pub(crate) fn is_disabled_today(health: Option<&ModelHealth>, today: &str) -> bool {
    health.is_some_and(|health| health.disabled_day.as_deref() == Some(today))
}

pub(crate) fn should_run_health_check(
    health: Option<&ModelHealth>,
    today: &str,
    force: bool,
) -> bool {
    if force {
        return true;
    }
    health.and_then(|health| health.last_checked_day.as_deref()) != Some(today)
}

pub(crate) fn classify_failure(error: &AgentError) -> FailureClass {
    if error.kind == AgentErrorKind::Cancelled {
        return FailureClass::Cancelled;
    }
    if matches!(
        error.kind,
        AgentErrorKind::ContextWindowExceeded | AgentErrorKind::InvalidRequest
    ) {
        return FailureClass::Content;
    }
    let text = error.message.to_ascii_lowercase();
    if text_indicates_content_error(&text) {
        return FailureClass::Content;
    }
    if let Some(reason) = fallback_reason(error, &text) {
        return FailureClass::Fallback { reason };
    }
    FailureClass::Other
}

fn text_indicates_content_error(text: &str) -> bool {
    text.contains("context_length")
        || text.contains("context window")
        || text.contains("maximum context")
        || text.contains("too many tokens")
        || text.contains("invalid_request")
        || text.contains("invalid request")
}

fn fallback_reason(error: &AgentError, text: &str) -> Option<String> {
    if text.contains("quota")
        || text.contains("insufficient_quota")
        || text.contains("billing")
        || text.contains("exceeded your current")
    {
        return Some("quota exhausted".into());
    }
    match error.kind {
        AgentErrorKind::RateLimited => Some("rate limited".into()),
        AgentErrorKind::Authentication => Some("authentication failed".into()),
        AgentErrorKind::Transport => Some("timed out".into()),
        AgentErrorKind::Provider => {
            if text.contains("overloaded")
                || text.contains("over capacity")
                || text.contains("capacity")
                || text.contains("529")
                || text.contains("503")
            {
                Some("over capacity".into())
            } else {
                Some("server error".into())
            }
        }
        _ => None,
    }
}

pub(crate) fn switch_message(next_model: &str, previous_model: &str, reason: &str) -> String {
    format!("Switched to {next_model}, {previous_model} was unavailable ({reason})")
}

pub(crate) fn known_context_window(profile: &ProviderProfile, model: &str) -> u32 {
    profile
        .catalog_context_window(model)
        .filter(|window| *window > 0)
        .unwrap_or(FALLBACK_CONTEXT_WINDOW)
}

pub(crate) fn select_next(
    ladder: &ModelLadder,
    today: &str,
    skip: &HashSet<String>,
    usable: impl Fn(&ModelLadderEntry) -> bool,
) -> Option<LadderChoice> {
    ladder.entries.iter().find_map(|entry| {
        if !entry.enabled {
            return None;
        }
        let key = entry_key(&entry.provider_id, &entry.model);
        if skip.contains(&key) {
            return None;
        }
        if is_disabled_today(health_for(ladder, &entry.provider_id, &entry.model), today) {
            return None;
        }
        usable(entry).then(|| LadderChoice {
            provider_id: entry.provider_id.clone(),
            model: entry.model.clone(),
        })
    })
}

pub(crate) fn reorder_entries(
    entries: &[ModelLadderEntry],
    order: &[(String, String)],
) -> Result<Vec<ModelLadderEntry>, String> {
    if order.len() != entries.len() {
        return Err("Keep every model on the ladder when reordering.".into());
    }
    let mut remaining: HashMap<String, ModelLadderEntry> = entries
        .iter()
        .cloned()
        .map(|entry| (entry_key(&entry.provider_id, &entry.model), entry))
        .collect();
    let mut next = Vec::with_capacity(entries.len());
    for (provider_id, model) in order {
        let key = entry_key(provider_id, model);
        let Some(entry) = remaining.remove(&key) else {
            return Err("The model ladder changed. Reload Settings and try again.".into());
        };
        next.push(entry);
    }
    if !remaining.is_empty() {
        return Err("Keep every model on the ladder when reordering.".into());
    }
    Ok(next)
}

impl Engine {
    pub(crate) fn load_ladder(&self) -> Result<ModelLadder, String> {
        Ok(self
            .store
            .get::<ModelLadder>(STORE_KIND, STORE_ID)?
            .unwrap_or_default())
    }

    fn save_ladder(&self, ladder: &ModelLadder) -> Result<(), String> {
        self.store.put(STORE_KIND, STORE_ID, ladder)
    }

    pub(crate) fn ensure_model_ladder(&self) -> Result<ModelLadder, String> {
        let _write = self
            .model_ladder_write
            .lock()
            .map_err(|_| "Model ladder is unavailable")?;
        let mut ladder = self.load_ladder()?;
        let orbits = self.store.list::<Orbit>("orbits")?;
        let providers = self.store.list::<ProviderProfile>("providers")?;
        if !ladder.migrated {
            ladder.entries = migrate_entries(&orbits, &providers);
            ladder.migrated = true;
            self.save_ladder(&ladder)?;
            self.stamp_primary_model(&ladder)?;
            return Ok(ladder);
        }
        let before = ladder.clone();
        merge_catalog(&mut ladder, &orbits, &providers);
        if ladder != before {
            self.save_ladder(&ladder)?;
            self.stamp_primary_model(&ladder)?;
        }
        Ok(ladder)
    }

    fn stamp_primary_model(&self, ladder: &ModelLadder) -> Result<(), String> {
        let Some(primary) = ladder.entries.iter().find(|entry| entry.enabled) else {
            return Ok(());
        };
        for mut orbit in self.store.list::<Orbit>("orbits")? {
            if orbit.provider_id == primary.provider_id && orbit.model == primary.model {
                continue;
            }
            orbit.provider_id = primary.provider_id.clone();
            orbit.model = primary.model.clone();
            self.store.put("orbits", &orbit.id, &orbit)?;
        }
        Ok(())
    }

    pub fn model_ladder_view(&self) -> Result<ModelLadderView, String> {
        let ladder = self.ensure_model_ladder()?;
        let providers = self.store.list::<ProviderProfile>("providers")?;
        let today = local_day();
        let names: HashMap<_, _> = providers
            .iter()
            .map(|provider| (provider.id.as_str(), provider))
            .collect();
        let entries = ladder
            .entries
            .iter()
            .map(|entry| {
                let health = health_for(&ladder, &entry.provider_id, &entry.model);
                let profile = names.get(entry.provider_id.as_str());
                ModelLadderEntryView {
                    provider_id: entry.provider_id.clone(),
                    provider_name: profile
                        .map(|provider| provider.name.clone())
                        .unwrap_or_else(|| "Unknown provider".into()),
                    model: entry.model.clone(),
                    enabled: entry.enabled,
                    status: displayed_status(health, &today),
                    last_checked_at: health.and_then(|health| health.last_checked_at.clone()),
                    reason: health.and_then(|health| health.reason.clone()),
                    context_window: profile
                        .map(|provider| known_context_window(provider, &entry.model))
                        .unwrap_or(FALLBACK_CONTEXT_WINDOW),
                }
            })
            .collect();
        Ok(ModelLadderView { entries })
    }

    pub fn save_model_ladder(
        &self,
        entries: Vec<ModelLadderEntry>,
    ) -> Result<ModelLadderView, String> {
        self.ensure_running()?;
        let _write = self
            .model_ladder_write
            .lock()
            .map_err(|_| "Model ladder is unavailable")?;
        let mut ladder = self.load_ladder()?;
        let current: HashSet<_> = ladder
            .entries
            .iter()
            .map(|entry| entry_key(&entry.provider_id, &entry.model))
            .collect();
        let incoming: HashSet<_> = entries
            .iter()
            .map(|entry| entry_key(&entry.provider_id, &entry.model))
            .collect();
        if current != incoming {
            return Err("Keep every connected model on the ladder.".into());
        }
        let trimmed: Vec<_> = entries
            .into_iter()
            .map(|mut entry| {
                entry.model = entry.model.trim().to_owned();
                entry.provider_id = entry.provider_id.trim().to_owned();
                entry
            })
            .collect();
        let order: Vec<_> = trimmed
            .iter()
            .map(|entry| (entry.provider_id.clone(), entry.model.clone()))
            .collect();
        let mut reordered = reorder_entries(&ladder.entries, &order)?;
        for (entry, saved) in reordered.iter_mut().zip(trimmed) {
            entry.enabled = saved.enabled;
        }
        ladder.entries = reordered;
        ladder.migrated = true;
        self.save_ladder(&ladder)?;
        drop(_write);
        self.stamp_primary_model(&ladder)?;
        self.changed();
        self.model_ladder_view()
    }

    pub(crate) fn ladder_choice_usable(&self, entry: &ModelLadderEntry) -> bool {
        let Ok(profile) = self.provider(&entry.provider_id) else {
            return false;
        };
        match profile.kind {
            ProviderKind::OpenAi | ProviderKind::LiteLlm => true,
            ProviderKind::Claude
                if !self
                    .settings()
                    .is_ok_and(|settings| settings.experimental_claude) =>
            {
                false
            }
            _ => self.providers.status(&profile).unwrap_or(false),
        }
    }

    pub(crate) fn next_ladder_choice(
        &self,
        skip: &HashSet<String>,
    ) -> Result<Option<(LadderChoice, ProviderProfile)>, String> {
        let ladder = self.ensure_model_ladder()?;
        let today = local_day();
        let Some(choice) = select_next(&ladder, &today, skip, |entry| {
            self.ladder_choice_usable(entry)
        }) else {
            return Ok(None);
        };
        let profile = self.provider(&choice.provider_id)?;
        Ok(Some((choice, profile)))
    }

    pub(crate) fn has_ladder_model(&self) -> bool {
        self.next_ladder_choice(&HashSet::new())
            .ok()
            .flatten()
            .is_some()
    }

    pub(crate) fn assign_primary_model(&self, orbit: &mut Orbit) -> Result<(), String> {
        if let Some((choice, _)) = self.next_ladder_choice(&HashSet::new())? {
            orbit.provider_id = choice.provider_id;
            orbit.model = choice.model;
        } else {
            orbit.provider_id.clear();
            orbit.model.clear();
        }
        Ok(())
    }

    pub(crate) fn disable_model_today(
        &self,
        provider_id: &str,
        model: &str,
        reason: &str,
    ) -> Result<(), String> {
        let _write = self
            .model_ladder_write
            .lock()
            .map_err(|_| "Model ladder is unavailable")?;
        let mut ladder = self.load_ladder()?;
        let today = local_day();
        upsert_health(
            &mut ladder,
            ModelHealth {
                provider_id: provider_id.to_owned(),
                model: model.to_owned(),
                status: ModelHealthStatus::DisabledToday,
                last_checked_at: Some(now()),
                last_checked_day: Some(today.clone()),
                reason: Some(reason.to_owned()),
                disabled_day: Some(today),
            },
        );
        self.save_ladder(&ladder)?;
        drop(_write);
        self.changed();
        Ok(())
    }

    fn record_health(
        &self,
        provider_id: &str,
        model: &str,
        status: ModelHealthStatus,
        reason: Option<String>,
        disable: bool,
    ) -> Result<(), String> {
        let _write = self
            .model_ladder_write
            .lock()
            .map_err(|_| "Model ladder is unavailable")?;
        let mut ladder = self.load_ladder()?;
        let today = local_day();
        upsert_health(
            &mut ladder,
            ModelHealth {
                provider_id: provider_id.to_owned(),
                model: model.to_owned(),
                status,
                last_checked_at: Some(now()),
                last_checked_day: Some(today.clone()),
                reason,
                disabled_day: disable.then_some(today),
            },
        );
        self.save_ladder(&ladder)?;
        drop(_write);
        self.changed();
        Ok(())
    }

    pub async fn refresh_model_health(self: &Arc<Self>) -> Result<ModelLadderView, String> {
        self.run_due_health_checks(true).await?;
        self.model_ladder_view()
    }

    pub fn start_model_health(self: &Arc<Self>) -> Result<(), String> {
        let runtime = crate::engine::background_runtime()?;
        let engine = Arc::downgrade(self);
        runtime.spawn(async move {
            loop {
                let Some(engine) = engine.upgrade() else {
                    break;
                };
                if engine.ensure_running().is_ok()
                    && let Err(error) = engine.run_due_health_checks(false).await
                {
                    eprintln!("Solar model health: {error}");
                }
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        });
        Ok(())
    }

    pub(crate) async fn run_due_health_checks(self: &Arc<Self>, force: bool) -> Result<(), String> {
        let _operation = self.reset_operations.read().await;
        self.ensure_running()?;
        let ladder = self.ensure_model_ladder()?;
        let today = local_day();
        for entry in &ladder.entries {
            if !entry.enabled {
                continue;
            }
            let health = health_for(&ladder, &entry.provider_id, &entry.model).cloned();
            if !should_run_health_check(health.as_ref(), &today, force) {
                continue;
            }
            self.check_one_model(&entry.provider_id, &entry.model)
                .await?;
        }
        Ok(())
    }

    async fn check_one_model(
        self: &Arc<Self>,
        provider_id: &str,
        model: &str,
    ) -> Result<(), String> {
        let profile = match self.provider(provider_id) {
            Ok(profile) => profile,
            Err(error) => {
                self.record_health(
                    provider_id,
                    model,
                    ModelHealthStatus::Unknown,
                    Some(error),
                    false,
                )?;
                return Ok(());
            }
        };
        if profile.kind == ProviderKind::Claude && !self.settings()?.experimental_claude {
            self.record_health(
                provider_id,
                model,
                ModelHealthStatus::Unknown,
                Some("Experimental Claude subscription access is disabled".into()),
                false,
            )?;
            return Ok(());
        }
        let runtime = match tokio::time::timeout(
            Duration::from_secs(30),
            self.providers.runtime(&profile, model),
        )
        .await
        {
            Ok(Ok(runtime)) => runtime,
            Ok(Err(error)) => {
                let classified = classify_failure(&AgentError::new(
                    AgentErrorKind::Authentication,
                    error.clone(),
                ));
                let disable = matches!(classified, FailureClass::Fallback { .. });
                self.record_health(
                    provider_id,
                    model,
                    if disable {
                        ModelHealthStatus::DisabledToday
                    } else {
                        ModelHealthStatus::Unknown
                    },
                    Some(error),
                    disable,
                )?;
                return Ok(());
            }
            Err(_) => {
                self.record_health(
                    provider_id,
                    model,
                    ModelHealthStatus::DisabledToday,
                    Some("timed out".into()),
                    true,
                )?;
                return Ok(());
            }
        };
        match ping_model(runtime, model).await {
            Ok(()) => {
                self.record_health(
                    provider_id,
                    model,
                    ModelHealthStatus::Healthy,
                    Some("Healthy".into()),
                    false,
                )?;
            }
            Err(error) => match classify_failure(&error) {
                FailureClass::Fallback { reason } => {
                    self.record_health(
                        provider_id,
                        model,
                        ModelHealthStatus::DisabledToday,
                        Some(reason),
                        true,
                    )?;
                }
                FailureClass::Cancelled => {}
                FailureClass::Content | FailureClass::Other => {
                    self.record_health(
                        provider_id,
                        model,
                        ModelHealthStatus::Unknown,
                        Some(error.message),
                        false,
                    )?;
                }
            },
        }
        Ok(())
    }

    pub(crate) async fn resolved_context_window(
        &self,
        profile: &ProviderProfile,
        model: &str,
    ) -> u32 {
        if let Some(limit) = self.providers.model_input_limit(profile, model).await {
            return limit;
        }
        known_context_window(profile, model)
    }
}

fn upsert_health(ladder: &mut ModelLadder, health: ModelHealth) {
    if let Some(existing) = ladder
        .health
        .iter_mut()
        .find(|item| item.provider_id == health.provider_id && item.model == health.model)
    {
        *existing = health;
    } else {
        ladder.health.push(health);
    }
}

async fn ping_model(
    runtime: Arc<dyn solar_agent_core::AgentRuntime>,
    model: &str,
) -> Result<(), AgentError> {
    let mut request = TurnRequest::new(
        model.to_owned(),
        vec![ConversationMessage {
            role: MessageRole::User,
            content: MessageContent::Text("Reply with the single word OK.".into()),
        }],
    );
    request.max_output_tokens = Some(8);
    request.system_prompt = Some("You are a health check. Reply with OK.".into());
    let cancel = CancellationToken::new();
    let (commands, control) = turn_control();
    let operation = async {
        let mut events = tokio::time::timeout(
            Duration::from_secs(30),
            runtime.start_turn(request, control),
        )
        .await
        .map_err(|_| {
            AgentError::new(
                AgentErrorKind::Transport,
                "The model health check timed out.",
            )
        })??;
        let mut saw_stop = false;
        while let Some(event) = tokio::time::timeout(Duration::from_secs(30), events.next())
            .await
            .map_err(|_| {
                AgentError::new(
                    AgentErrorKind::Transport,
                    "The model health check timed out.",
                )
            })?
        {
            match event? {
                AgentEvent::TurnStopped {
                    reason: StopReason::Completed | StopReason::MaxTokens,
                } => {
                    saw_stop = true;
                    break;
                }
                AgentEvent::TurnStopped { reason } => {
                    return Err(AgentError::new(
                        AgentErrorKind::Provider,
                        format!("Health check stopped: {reason:?}"),
                    ));
                }
                _ => {}
            }
        }
        if saw_stop {
            Ok(())
        } else {
            Err(AgentError::new(
                AgentErrorKind::Transport,
                "The model health check ended early.",
            ))
        }
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(AgentError::new(AgentErrorKind::Cancelled, "Cancelled")),
        result = tokio::time::timeout(Duration::from_secs(45), operation) => {
            result.unwrap_or_else(|_| Err(AgentError::new(AgentErrorKind::Transport, "The model health check timed out.")))
        }
    };
    if result.is_err() {
        let _ = commands.try_send(TurnCommand::Cancel);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::ProviderDraft;
    use solar_providers::ProviderKind;

    fn orbit(id: &str, provider: &str, model: &str) -> Orbit {
        Orbit {
            id: id.into(),
            name: id.into(),
            role: "Helper".into(),
            tasks: String::new(),
            personality: String::new(),
            instructions: String::new(),
            color: "#fff".into(),
            avatar_seed: None,
            model: model.into(),
            provider_id: provider.into(),
            autonomy: "ask".into(),
            tool_grants: vec![],
            project_ids: vec![],
            x: None,
            y: None,
            enabled: true,
        }
    }

    fn provider(id: &str, models: &[&str]) -> ProviderProfile {
        ProviderProfile {
            id: id.into(),
            name: id.into(),
            kind: ProviderKind::OpenAi,
            base_url: "http://127.0.0.1:9/v1".into(),
            models: models.iter().map(|model| (*model).to_owned()).collect(),
            experimental: false,
        }
    }

    #[test]
    fn migration_seeds_in_use_models_before_the_rest_of_the_catalog() {
        let entries = migrate_entries(
            &[
                orbit("a", "openai", "gpt-4.1"),
                orbit("b", "claude", "sonnet"),
                orbit("c", "openai", "gpt-4.1"),
            ],
            &[
                provider("openai", &["gpt-4.1", "gpt-4o"]),
                provider("claude", &["sonnet", "opus"]),
                provider("local", &["llama"]),
            ],
        );
        let order: Vec<_> = entries
            .iter()
            .map(|entry| format!("{}:{}", entry.provider_id, entry.model))
            .collect();
        assert_eq!(
            order,
            [
                "openai:gpt-4.1",
                "claude:sonnet",
                "openai:gpt-4o",
                "claude:opus",
                "local:llama"
            ]
        );
    }

    #[test]
    fn migration_keeps_an_orbit_model_missing_from_the_catalog() {
        let entries = migrate_entries(
            &[orbit("a", "openai", "custom-alias")],
            &[provider("openai", &["gpt-4o"])],
        );
        assert_eq!(entries[0].model, "custom-alias");
        assert_eq!(entries[1].model, "gpt-4o");
    }

    #[test]
    fn ladder_selection_follows_order_and_skips_disabled_entries() {
        let ladder = ModelLadder {
            entries: vec![
                ModelLadderEntry {
                    provider_id: "a".into(),
                    model: "one".into(),
                    enabled: false,
                },
                ModelLadderEntry {
                    provider_id: "a".into(),
                    model: "two".into(),
                    enabled: true,
                },
                ModelLadderEntry {
                    provider_id: "a".into(),
                    model: "three".into(),
                    enabled: true,
                },
            ],
            health: vec![ModelHealth {
                provider_id: "a".into(),
                model: "two".into(),
                status: ModelHealthStatus::DisabledToday,
                last_checked_at: None,
                last_checked_day: Some("2027-01-01".into()),
                reason: Some("rate limited".into()),
                disabled_day: Some("2027-01-01".into()),
            }],
            migrated: true,
        };
        let choice = select_next(&ladder, "2027-01-01", &HashSet::new(), |_| true).unwrap();
        assert_eq!(choice.model, "three");
        let recovered = select_next(&ladder, "2027-01-02", &HashSet::new(), |_| true).unwrap();
        assert_eq!(recovered.model, "two");
    }

    #[test]
    fn daily_health_runs_once_per_model_unless_forced() {
        let health = ModelHealth {
            provider_id: "a".into(),
            model: "one".into(),
            status: ModelHealthStatus::Healthy,
            last_checked_at: Some("2027-01-01T08:00:00Z".into()),
            last_checked_day: Some("2027-01-01".into()),
            reason: Some("Healthy".into()),
            disabled_day: None,
        };
        assert!(!should_run_health_check(Some(&health), "2027-01-01", false));
        assert!(should_run_health_check(Some(&health), "2027-01-01", true));
        assert!(should_run_health_check(Some(&health), "2027-01-02", false));
        assert!(should_run_health_check(None, "2027-01-01", false));
    }

    #[test]
    fn fallback_covers_unhealthy_signals_and_skips_content_errors() {
        let cases = [
            (AgentErrorKind::RateLimited, "429", "rate limited"),
            (
                AgentErrorKind::Provider,
                "server overloaded 529",
                "over capacity",
            ),
            (AgentErrorKind::Provider, "503 unavailable", "over capacity"),
            (AgentErrorKind::Provider, "internal boom", "server error"),
            (AgentErrorKind::Transport, "deadline", "timed out"),
            (
                AgentErrorKind::Authentication,
                "unauthorized",
                "authentication failed",
            ),
            (
                AgentErrorKind::RateLimited,
                "insufficient_quota",
                "quota exhausted",
            ),
        ];
        for (kind, message, reason) in cases {
            assert_eq!(
                classify_failure(&AgentError::new(kind, message)),
                FailureClass::Fallback {
                    reason: reason.into()
                },
                "{message}"
            );
        }
        assert_eq!(
            classify_failure(&AgentError::new(
                AgentErrorKind::InvalidRequest,
                "bad request"
            )),
            FailureClass::Content
        );
        assert_eq!(
            classify_failure(&AgentError::new(
                AgentErrorKind::ContextWindowExceeded,
                "too long"
            )),
            FailureClass::Content
        );
        assert_eq!(
            classify_failure(&AgentError::new(
                AgentErrorKind::InvalidRequest,
                "maximum context length exceeded"
            )),
            FailureClass::Content
        );
    }

    #[test]
    fn reorder_requires_the_same_models() {
        let entries = vec![
            ModelLadderEntry {
                provider_id: "a".into(),
                model: "one".into(),
                enabled: true,
            },
            ModelLadderEntry {
                provider_id: "a".into(),
                model: "two".into(),
                enabled: true,
            },
        ];
        let next = reorder_entries(
            &entries,
            &[("a".into(), "two".into()), ("a".into(), "one".into())],
        )
        .unwrap();
        assert_eq!(next[0].model, "two");
        assert!(reorder_entries(&entries, &[("a".into(), "one".into())]).is_err());
    }

    #[test]
    fn engine_migrates_per_orbit_models_without_dropping_connections() {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().into()).unwrap();
        engine
            .save_provider(ProviderDraft {
                profile: provider("openai", &["gpt-4.1", "gpt-4o"]),
                api_key: Some("k".into()),
            })
            .unwrap();
        engine
            .save_provider(ProviderDraft {
                profile: provider("local", &["llama"]),
                api_key: None,
            })
            .unwrap();
        engine
            .store
            .put("orbits", "alpha", &orbit("alpha", "openai", "gpt-4o"))
            .unwrap();
        engine
            .store
            .put("orbits", "beta", &orbit("beta", "local", "llama"))
            .unwrap();
        let view = engine.model_ladder_view().unwrap();
        let order: Vec<_> = view
            .entries
            .iter()
            .map(|entry| format!("{}:{}", entry.provider_id, entry.model))
            .collect();
        assert_eq!(order.len(), 3);
        assert!(order[..2].contains(&"openai:gpt-4o".to_string()));
        assert!(order[..2].contains(&"local:llama".to_string()));
        assert_eq!(order[2], "openai:gpt-4.1");
        assert!(view.entries.iter().all(|entry| entry.context_window > 0));
    }

    #[test]
    fn refresh_clears_disabled_today_after_a_healthy_result_is_recorded() {
        let mut ladder = ModelLadder {
            entries: vec![ModelLadderEntry {
                provider_id: "a".into(),
                model: "one".into(),
                enabled: true,
            }],
            health: vec![ModelHealth {
                provider_id: "a".into(),
                model: "one".into(),
                status: ModelHealthStatus::DisabledToday,
                last_checked_at: None,
                last_checked_day: Some(local_day()),
                reason: Some("rate limited".into()),
                disabled_day: Some(local_day()),
            }],
            migrated: true,
        };
        upsert_health(
            &mut ladder,
            ModelHealth {
                provider_id: "a".into(),
                model: "one".into(),
                status: ModelHealthStatus::Healthy,
                last_checked_at: Some(now()),
                last_checked_day: Some(local_day()),
                reason: Some("Healthy".into()),
                disabled_day: None,
            },
        );
        assert_eq!(
            displayed_status(health_for(&ladder, "a", "one"), &local_day()),
            ModelHealthStatus::Healthy
        );
        assert!(!is_disabled_today(
            health_for(&ladder, "a", "one"),
            &local_day()
        ));
    }
}
