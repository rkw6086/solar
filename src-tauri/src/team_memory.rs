//! Convert team conversations into private Orbit memories, then hide the chats.
//! Original rows stay in SQLite. This path never calls `delete_team_chat`.

use crate::{
    engine::Engine,
    model::{Conversation, Memory, Message, Orbit, now},
    validation::validate_id,
};
use sha2::{Digest, Sha256};
use solar_agent_core::{ConversationMessage, MessageContent, MessageRole, TurnRequest};
use std::{collections::HashSet, time::Duration};
use tokio_util::sync::CancellationToken;

const MIGRATION_KIND: &str = "team_memory_migrations";

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TeamMigration {
    team_id: String,
    content_hash: String,
    status: String,
    memory_ids: Vec<String>,
    pending_orbit_ids: Vec<String>,
    archived_at: Option<String>,
}

impl Engine {
    /// Deterministic pass used on startup. Hides team chats even when a model
    /// or a remote member is unavailable.
    pub fn migrate_team_chats(&self) -> Result<(), String> {
        for team in self.team_roots()? {
            self.migrate_one_team(&team, None)?;
        }
        Ok(())
    }

    pub async fn finish_team_summaries(&self) -> Result<(), String> {
        for team in self.team_roots()? {
            let Some(record) = self.store.get::<TeamMigration>(MIGRATION_KIND, &team.id)? else {
                continue;
            };
            if record.status != "needs_summary" && record.pending_orbit_ids.is_empty() {
                continue;
            }
            let summary = self.summarize_team(&team).await;
            self.migrate_one_team(&team, summary.as_deref())?;
        }
        Ok(())
    }

    fn team_roots(&self) -> Result<Vec<Conversation>, String> {
        Ok(self
            .store
            .list::<Conversation>("conversations")?
            .into_iter()
            .filter(|chat| chat.is_team())
            .collect())
    }

    fn migrate_one_team(&self, team: &Conversation, summary: Option<&str>) -> Result<(), String> {
        let family = self.team_family(team)?;
        let hash = transcript_hash(self, &family)?;
        let previous = self.store.get::<TeamMigration>(MIGRATION_KIND, &team.id)?;
        if let Some(record) = &previous
            && record.content_hash == hash
            && record.status == "done"
            && record.pending_orbit_ids.is_empty()
            && family.iter().all(|chat| chat.archived)
        {
            return Ok(());
        }

        let extracts = deterministic_extracts(self, team, &family)?;
        let source = source_label(team);
        let mut memory_ids = previous
            .as_ref()
            .map(|record| record.memory_ids.clone())
            .unwrap_or_default();
        let mut pending = Vec::new();
        let local: HashSet<String> = self
            .store
            .list::<Orbit>("orbits")?
            .into_iter()
            .map(|orbit| orbit.id)
            .collect();

        for orbit_id in &team.orbit_ids {
            if !local.contains(orbit_id) {
                pending.push(orbit_id.clone());
                continue;
            }
            for (key, text) in &extracts {
                let id = memory_id(&team.id, orbit_id, key);
                self.write_team_memory(orbit_id, team, &id, &format!("{source}: {text}"))?;
                if !memory_ids.contains(&id) {
                    memory_ids.push(id);
                }
            }
            if let Some(summary) = summary.filter(|text| !text.trim().is_empty()) {
                let id = memory_id(&team.id, orbit_id, "summary");
                self.write_team_memory(
                    orbit_id,
                    team,
                    &id,
                    &format!("{source}: {}", summary.trim()),
                )?;
                if !memory_ids.contains(&id) {
                    memory_ids.push(id);
                }
            }
        }

        let status = if !pending.is_empty() {
            "pending_remote"
        } else if summary.is_some() {
            "done"
        } else if previous
            .as_ref()
            .is_some_and(|record| record.status == "done")
            && previous
                .as_ref()
                .is_some_and(|record| record.content_hash == hash)
        {
            "done"
        } else {
            "needs_summary"
        };

        for mut chat in family {
            if !chat.archived {
                chat.archived = true;
                self.store.put("conversations", &chat.id, &chat)?;
            }
        }

        let record = TeamMigration {
            team_id: team.id.clone(),
            content_hash: hash,
            status: status.into(),
            memory_ids,
            pending_orbit_ids: pending,
            archived_at: Some(
                previous
                    .and_then(|record| record.archived_at)
                    .unwrap_or_else(now),
            ),
        };
        self.store.put(MIGRATION_KIND, &team.id, &record)?;
        self.changed();
        Ok(())
    }

    fn team_family(&self, team: &Conversation) -> Result<Vec<Conversation>, String> {
        let all = self.store.list::<Conversation>("conversations")?;
        let mut ids = HashSet::from([team.id.clone()]);
        let mut changed = true;
        while changed {
            changed = false;
            for chat in &all {
                if let Some(parent) = &chat.parent_conversation_id
                    && ids.contains(parent)
                    && ids.insert(chat.id.clone())
                {
                    changed = true;
                }
            }
        }
        Ok(all
            .into_iter()
            .filter(|chat| ids.contains(&chat.id))
            .collect())
    }

    fn write_team_memory(
        &self,
        orbit_id: &str,
        team: &Conversation,
        memory_id: &str,
        content: &str,
    ) -> Result<(), String> {
        validate_id(memory_id)?;
        let content = clip(content, 16_000);
        let memory = Memory {
            id: memory_id.into(),
            orbit_ids: vec![orbit_id.into()],
            project_ids: team.project_id.iter().cloned().collect(),
            orbit_id: Some(orbit_id.into()),
            project_id: team.project_id.clone(),
            content,
            created_at: self
                .store
                .get::<Memory>("memories", memory_id)?
                .map(|existing| existing.created_at)
                .unwrap_or_else(now),
        };
        self.store.put("memories", memory_id, &memory)?;
        self.memory_index.changed.notify_one();
        Ok(())
    }

    async fn summarize_team(&self, team: &Conversation) -> Option<String> {
        let _lead = self.orbit(&team.lead_orbit_id).ok()?;
        let (choice, profile) = self.next_ladder_choice(&Default::default()).ok()??;
        if !self.providers.status(&profile).unwrap_or(false)
            && !matches!(
                profile.kind,
                solar_providers::ProviderKind::OpenAi | solar_providers::ProviderKind::LiteLlm
            )
        {
            return None;
        }
        let family = self.team_family(team).ok()?;
        let mut transcript = String::new();
        for chat in &family {
            for message in self.messages(&chat.id).ok()? {
                if message.content.trim().is_empty() {
                    continue;
                }
                transcript.push_str(&message.role);
                transcript.push_str(": ");
                transcript.push_str(message.content.trim());
                transcript.push('\n');
                if transcript.len() > 12_000 {
                    break;
                }
            }
        }
        if transcript.trim().is_empty() {
            return None;
        }
        let runtime = self.providers.runtime(&profile, &choice.model).await.ok()?;
        let mut request = TurnRequest::new(
            choice.model.clone(),
            vec![ConversationMessage {
                role: MessageRole::User,
                content: MessageContent::Text(transcript),
            }],
        );
        request.system_prompt = Some(
            "Summarize this team chat for one Orbit's private memory. Keep decisions, facts, open questions, and constraints. Do not invent details. Return plain sentences only.".into(),
        );
        request.max_output_tokens = Some(800);
        crate::context_summary::collect_text(
            &runtime,
            request,
            &CancellationToken::new(),
            Duration::from_secs(90),
            8_000,
        )
        .await
    }
}

fn deterministic_extracts(
    engine: &Engine,
    team: &Conversation,
    family: &[Conversation],
) -> Result<Vec<(String, String)>, String> {
    let mut lines = Vec::new();
    if !team.objective.trim().is_empty() {
        lines.push((
            "objective".into(),
            format!("Objective: {}", team.objective.trim()),
        ));
    }
    let names = team
        .orbit_ids
        .iter()
        .map(|id| {
            engine
                .orbit(id)
                .map(|orbit| orbit.name)
                .unwrap_or_else(|_| id.clone())
        })
        .collect::<Vec<_>>()
        .join(", ");
    lines.push(("members".into(), format!("Members: {names}")));
    if let Some(project_id) = &team.project_id
        && let Ok(project) = engine.project(project_id)
    {
        lines.push(("project".into(), format!("Project: {}", project.name)));
    }
    for chat in family {
        if let Ok(items) = engine.get_thread_tasks(&chat.id) {
            for item in items {
                let state = if item.status == "done" || item.status == "completed" {
                    "done"
                } else {
                    "open"
                };
                lines.push((
                    format!("check-{}", item.id),
                    format!("Checklist ({state}): {}", item.title),
                ));
            }
        }
        for message in engine.messages(&chat.id)? {
            if let Some(line) = decision_line(&message) {
                lines.push((format!("msg-{}", message.id), line));
            }
        }
    }
    Ok(lines)
}

fn decision_line(message: &Message) -> Option<String> {
    if message.role != "user" {
        return None;
    }
    let text = message.content.trim();
    if text.len() < 12 {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let decision = ["we will", "we'll", "decide", "decision", "ship", "agreed"]
        .iter()
        .any(|needle| lower.contains(needle));
    decision.then(|| format!("Decision: {text}"))
}

fn source_label(team: &Conversation) -> String {
    let date = team
        .created_at
        .get(..10)
        .unwrap_or(team.created_at.as_str());
    let title = if team.title.trim().is_empty() {
        "Team chat"
    } else {
        team.title.trim()
    };
    format!("From {title} ({date})")
}

fn memory_id(team_id: &str, orbit_id: &str, key: &str) -> String {
    let digest = Sha256::digest(format!("{team_id}\n{orbit_id}\n{key}").as_bytes());
    format!("tm-{}", hex(&digest[..16]))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn transcript_hash(engine: &Engine, family: &[Conversation]) -> Result<String, String> {
    let mut hasher = Sha256::new();
    for chat in family {
        hasher.update(chat.id.as_bytes());
        hasher.update(chat.title.as_bytes());
        hasher.update(chat.objective.as_bytes());
        for message in engine.messages(&chat.id)? {
            hasher.update(message.id.as_bytes());
            hasher.update(message.content.as_bytes());
        }
    }
    Ok(hex(&hasher.finalize()))
}

fn clip(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

pub(crate) fn hidden_team_chat(chat: &Conversation) -> bool {
    chat.archived || chat.is_team() || chat.orbit_ids.iter().collect::<HashSet<_>>().len() > 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Orbit;

    fn orbit(id: &str) -> Orbit {
        Orbit {
            id: id.into(),
            name: id.into(),
            role: "Helper".into(),
            personality: String::new(),
            instructions: String::new(),
            tasks: String::new(),
            color: "#123456".into(),
            avatar_seed: None,
            model: String::new(),
            provider_id: String::new(),
            autonomy: "ask".into(),
            tool_grants: vec![],
            project_ids: vec![],
            x: None,
            y: None,
            enabled: true,
        }
    }

    fn seeded() -> (tempfile::TempDir, std::sync::Arc<Engine>, Conversation) {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().into()).unwrap();
        engine.save_orbit(orbit("nova")).unwrap();
        engine.save_orbit(orbit("halo")).unwrap();
        let team = engine
            .create_team(
                vec!["nova".into(), "halo".into()],
                "nova".into(),
                "Launch planning",
                "Plan the release.",
                None,
            )
            .unwrap();
        engine
            .message(&team.id, None, "user", "We will ship Friday.".into())
            .unwrap();
        (directory, engine, team)
    }

    #[test]
    fn migration_is_idempotent_and_keeps_the_original_rows() {
        let (_directory, engine, team) = seeded();
        engine.migrate_team_chats().unwrap();
        let first = engine.memories(Some("nova"), None).unwrap();
        engine.migrate_team_chats().unwrap();
        let second = engine.memories(Some("nova"), None).unwrap();
        assert_eq!(first.len(), second.len());
        assert_eq!(
            first.iter().map(|memory| &memory.id).collect::<Vec<_>>(),
            second.iter().map(|memory| &memory.id).collect::<Vec<_>>()
        );
        let stored = engine
            .store
            .get::<Conversation>("conversations", &team.id)
            .unwrap()
            .unwrap();
        assert!(stored.archived);
        assert_eq!(
            engine.messages(&team.id).unwrap().len(),
            1,
            "archive must keep the original messages"
        );
        assert!(
            engine
                .bootstrap()
                .unwrap()
                .conversations
                .iter()
                .all(|chat| chat.id != team.id)
        );
    }

    #[test]
    fn each_orbit_gets_private_memories() {
        let (_directory, engine, _team) = seeded();
        engine.migrate_team_chats().unwrap();
        let nova = engine.memories(Some("nova"), None).unwrap();
        let halo = engine.memories(Some("halo"), None).unwrap();
        assert!(!nova.is_empty() && !halo.is_empty());
        assert!(nova.iter().all(|memory| memory.orbit_ids() == ["nova"]));
        assert!(halo.iter().all(|memory| memory.orbit_ids() == ["halo"]));
        assert!(nova.iter().all(|memory| !memory.visible_to("halo", &[])));
        assert!(halo.iter().all(|memory| !memory.visible_to("nova", &[])));
        assert!(
            nova.iter()
                .any(|memory| memory.content.contains("We will ship Friday"))
        );
    }

    #[test]
    fn missing_model_writes_deterministic_memories_and_hides_the_chat() {
        let (_directory, engine, team) = seeded();
        engine.migrate_team_chats().unwrap();
        let record = engine
            .store
            .get::<TeamMigration>(MIGRATION_KIND, &team.id)
            .unwrap()
            .unwrap();
        assert_eq!(record.status, "needs_summary");
        assert!(record.memory_ids.iter().all(|id| !id.ends_with("summary")));
        assert!(
            engine
                .bootstrap()
                .unwrap()
                .conversations
                .iter()
                .all(|chat| chat.id != team.id)
        );
    }

    #[test]
    fn remote_member_is_skipped_and_the_chat_is_still_hidden() {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().into()).unwrap();
        engine.save_orbit(orbit("nova")).unwrap();
        let team = Conversation {
            id: "team-remote".into(),
            latest_assistant_at: None,
            title: "Shared launch".into(),
            objective: "Plan the release.".into(),
            orbit_ids: vec!["nova".into(), "remote-halo".into()],
            lead_orbit_id: "nova".into(),
            project_id: None,
            created_at: now(),
            main_thread: false,
            parent_conversation_id: None,
            parent_item_id: None,
            delegation_ancestry: vec![],
            routine_id: None,
            routine_run: false,
            archived: false,
        };
        engine.store.put("conversations", &team.id, &team).unwrap();
        engine.migrate_team_chats().unwrap();
        let record = engine
            .store
            .get::<TeamMigration>(MIGRATION_KIND, &team.id)
            .unwrap()
            .unwrap();
        assert_eq!(record.status, "pending_remote");
        assert_eq!(record.pending_orbit_ids, ["remote-halo"]);
        assert!(!engine.memories(Some("nova"), None).unwrap().is_empty());
        assert!(
            engine
                .store
                .get::<Conversation>("conversations", &team.id)
                .unwrap()
                .unwrap()
                .archived
        );
    }
}
