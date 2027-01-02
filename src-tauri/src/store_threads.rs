use super::{Store, query_document};
use crate::model::{Conversation, Message, Orbit, Task, id, now};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

pub(super) fn preferred_main_thread(
    db: &Connection,
    orbit_id: &str,
) -> Result<Option<Conversation>, String> {
    let existing: Option<String> = db.query_row(
        "SELECT data FROM documents WHERE kind='conversations'
         AND json_extract(data,'$.leadOrbitId')=?1 AND json_array_length(data,'$.orbitIds')=1
         AND json_extract(data,'$.orbitIds[0]')=?1 AND nullif(json_extract(data,'$.projectId'),'') IS NULL
         AND coalesce(json_extract(data,'$.routineRun'),0)=0 AND json_extract(data,'$.routineId') IS NULL
         AND coalesce(json_array_length(data,'$.delegationAncestry'),0)=0 AND json_extract(data,'$.parentConversationId') IS NULL
         ORDER BY coalesce(json_extract(data,'$.mainThread'),0) DESC, json_extract(data,'$.createdAt'), id LIMIT 1",
        [orbit_id], |row| row.get(0),
    ).optional().map_err(|e| e.to_string())?;
    existing
        .map(|data| serde_json::from_str(&data))
        .transpose()
        .map_err(|e| e.to_string())
}

impl Store {
    /// Include only the latest reply time in thread directories. The partial
    /// index keeps this a single seek per thread, even with large transcripts.
    pub(crate) fn attach_thread_activity<'a>(
        &self,
        threads: impl IntoIterator<Item = &'a mut Conversation>,
    ) -> Result<(), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        for thread in threads {
            let owner = match thread.orbit_ids.as_slice() {
                [orbit] if state.profile.is_some() => Some(orbit.as_str()),
                _ => None,
            };
            thread.latest_assistant_at = state.connection(owner)?
                .prepare_cached("SELECT created_at FROM messages WHERE conversation_id=?1
                    AND json_valid(data) AND json_extract(data,'$.role')='assistant' AND length(trim(json_extract(data,'$.content')))>0
                    ORDER BY created_at DESC LIMIT 1")
                .and_then(|mut stmt| stmt.query_row([&thread.id], |row| row.get(0)).optional())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Child metadata and the first task share a single transaction. A retried
    /// tool call observes the previous claim even if Solar stopped mid-run.
    pub(crate) fn claim_task_thread(
        &self,
        thread: &Conversation,
        task: &Task,
    ) -> Result<Option<Task>, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let tx = state
            .main
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let parent_id = thread
            .parent_conversation_id
            .as_deref()
            .ok_or("Missing parent thread")?;
        let row = query_document(&tx, "conversations", parent_id)?
            .ok_or("Parent thread no longer exists")?;
        let parent: Conversation = serde_json::from_str(&row.data).map_err(|e| e.to_string())?;
        if parent.orbit_ids != thread.orbit_ids
            || parent.project_id != thread.project_id
            || !parent.orbit_ids.contains(&thread.lead_orbit_id)
        {
            return Err("The parent thread’s participants or project changed.".into());
        }
        if let Some(existing) = query_document(&tx, "conversations", &thread.id)? {
            let saved: Conversation =
                serde_json::from_str(&existing.data).map_err(|e| e.to_string())?;
            if saved.parent_conversation_id != thread.parent_conversation_id
                || saved.parent_item_id != thread.parent_item_id
                || saved.lead_orbit_id != thread.lead_orbit_id
                || saved.orbit_ids != thread.orbit_ids
                || saved.project_id != thread.project_id
                || saved.delegation_ancestry != thread.delegation_ancestry
            {
                return Err("This task already belongs to a different delegation.".into());
            }
            let row = query_document(&tx, "tasks", &task.id)?.ok_or(
                "The previous delegated run is unavailable. Open its thread to review it.",
            )?;
            return serde_json::from_str(&row.data)
                .map(Some)
                .map_err(|e| e.to_string());
        }
        let add = |kind, id: &str, data: String| {
            tx.execute(
                "INSERT INTO documents(kind,id,data,updated_at) VALUES(?1,?2,?3,?4)",
                params![kind, id, data, task.created_at],
            )
            .map_err(|e| e.to_string())
        };
        add(
            "conversations",
            &thread.id,
            serde_json::to_string(thread).map_err(|e| e.to_string())?,
        )?;
        add(
            "tasks",
            &task.id,
            serde_json::to_string(task).map_err(|e| e.to_string())?,
        )?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(None)
    }

    /// An explicitly delegated brief is model input, attributed to its Orbit
    /// in the transcript rather than displayed as something the user typed.
    pub(crate) fn save_delegated_brief(&self, message: &Message) -> Result<(), String> {
        self.persist_message(message, true, None)
    }

    /// Preserve the oldest unscoped direct chat on upgrade. Once marked, its ID wins
    /// even when another eligible thread is imported or has an earlier timestamp.
    pub(crate) fn main_thread(&self, orbit_id: &str) -> Result<(Conversation, bool), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let tx = state
            .main
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let profile = query_document(&tx, "orbits", orbit_id)?.ok_or("Orbit no longer exists")?;
        let orbit: Orbit = serde_json::from_str(&profile.data).map_err(|e| e.to_string())?;
        let (thread, changed) = if let Some(mut thread) = preferred_main_thread(&tx, orbit_id)? {
            let changed = !thread.main_thread || thread.title != orbit.name;
            if changed {
                thread.main_thread = true;
                thread.title = orbit.name;
                tx.execute(
                    "UPDATE documents SET data=json_set(data,'$.mainThread',json('true'),'$.title',?2),
                     updated_at=?3 WHERE kind='conversations' AND id=?1",
                    params![thread.id, thread.title, now()],
                ).map_err(|e| e.to_string())?;
            }
            (thread, changed)
        } else {
            let thread = Conversation {
                latest_assistant_at: None,
                id: id(),
                title: orbit.name,
                objective: String::new(),
                orbit_ids: vec![orbit_id.into()],
                lead_orbit_id: orbit_id.into(),
                project_id: None,
                created_at: now(),
                main_thread: true,
                parent_conversation_id: None,
                parent_item_id: None,
                delegation_ancestry: Vec::new(),
                routine_run: false,
                routine_id: None,
                archived: false,
            };
            let data = serde_json::to_string(&thread).map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO documents(kind,id,data,updated_at) VALUES('conversations',?1,?2,?3)",
                params![thread.id, data, thread.created_at],
            )
            .map_err(|e| e.to_string())?;
            (thread, true)
        };
        tx.commit().map_err(|e| e.to_string())?;
        Ok((thread, changed))
    }

    pub(crate) fn rename_thread(
        &self,
        conversation_id: &str,
        title: &str,
        visible: impl FnOnce(&Conversation) -> bool,
    ) -> Result<Conversation, String> {
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 200 || title.chars().any(char::is_control) {
            return Err("Choose a single-line thread name between 1 and 200 characters.".into());
        }
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let tx = state
            .main
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let row = query_document(&tx, "conversations", conversation_id)?
            .ok_or("Thread not found or unavailable to this conversation")?;
        let mut thread: Conversation =
            serde_json::from_str(&row.data).map_err(|e| e.to_string())?;
        if !visible(&thread) {
            return Err("Thread not found or unavailable to this conversation".into());
        }
        if thread.main_thread {
            return Err(
                "The main thread uses its Orbit’s name. Rename the Orbit in its settings.".into(),
            );
        }
        if thread.title != title {
            thread.title = title.to_owned();
            tx.execute(
                "UPDATE documents SET data=json_set(data,'$.title',?2,'$.renamedAt',?3),updated_at=?3
                 WHERE kind='conversations' AND id=?1",
                params![conversation_id, title, now()],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(thread)
    }

    pub(crate) fn has_active_team_runs(&self, team_id: &str) -> Result<bool, String> {
        let state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        state.main.query_row(
            "WITH RECURSIVE related(id) AS (
               SELECT ?1 UNION
               SELECT c.id FROM documents c JOIN related r
               ON json_extract(c.data,'$.parentConversationId')=r.id WHERE c.kind='conversations'
             ) SELECT EXISTS (
               SELECT 1 FROM related r JOIN documents t ON json_extract(t.data,'$.conversationId')=r.id
               WHERE t.kind='tasks' AND json_extract(t.data,'$.status') IN ('queued','running','waiting')
             )",
            [team_id], |row| row.get(0),
        ).map_err(|e| e.to_string())
    }

    pub(crate) fn edit_team(
        &self,
        conversation_id: &str,
        edit: impl FnOnce(&mut Conversation) -> Result<(), String>,
    ) -> Result<Conversation, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let tx = state
            .main
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let row = query_document(&tx, "conversations", conversation_id)?.ok_or("Team not found")?;
        let mut team: Conversation = serde_json::from_str(&row.data).map_err(|e| e.to_string())?;
        if !team.is_team() {
            return Err("Team not found".into());
        }
        edit(&mut team)?;
        let orbit_ids = serde_json::to_string(&team.orbit_ids).map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE documents SET data=json_set(data,'$.title',?2,'$.objective',?3,
             '$.orbitIds',json(?4),'$.leadOrbitId',?5),updated_at=?6
             WHERE kind='conversations' AND id=?1",
            params![
                conversation_id,
                team.title,
                team.objective,
                orbit_ids,
                team.lead_orbit_id,
                now()
            ],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(team)
    }
}
