use super::{Store, query_document};
use crate::model::{Conversation, Message, Orbit, Task, id, now};
use rusqlite::{OptionalExtension, TransactionBehavior, params};

impl Store {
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
        if parent.sprite_ids != thread.sprite_ids
            || parent.project_id != thread.project_id
            || !parent.sprite_ids.contains(&thread.lead_sprite_id)
        {
            return Err("The parent thread’s participants or project changed.".into());
        }
        if let Some(existing) = query_document(&tx, "conversations", &thread.id)? {
            let saved: Conversation =
                serde_json::from_str(&existing.data).map_err(|e| e.to_string())?;
            if saved.parent_conversation_id != thread.parent_conversation_id
                || saved.parent_item_id != thread.parent_item_id
                || saved.lead_sprite_id != thread.lead_sprite_id
                || saved.sprite_ids != thread.sprite_ids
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

    /// An explicitly delegated brief is model input, attributed to its Sprite
    /// in the transcript rather than displayed as something the user typed.
    pub(crate) fn save_delegated_brief(&self, message: &Message) -> Result<(), String> {
        self.persist_message(message, true, None)
    }

    /// Preserve the oldest unscoped direct chat on upgrade. Once marked, its ID wins
    /// even when another eligible thread is imported or has an earlier timestamp.
    pub(crate) fn main_thread(&self, sprite_id: &str) -> Result<(Conversation, bool), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let tx = state
            .main
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let profile = query_document(&tx, "orbits", sprite_id)?.ok_or("Sprite no longer exists")?;
        let sprite: Orbit = serde_json::from_str(&profile.data).map_err(|e| e.to_string())?;
        let existing: Option<String> = tx.query_row(
            "SELECT data FROM documents WHERE kind='conversations'
             AND json_extract(data,'$.leadSpriteId')=?1 AND json_array_length(data,'$.spriteIds')=1
             AND json_extract(data,'$.spriteIds[0]')=?1 AND nullif(json_extract(data,'$.projectId'),'') IS NULL
             AND coalesce(json_extract(data,'$.routineRun'),0)=0 AND json_extract(data,'$.routineId') IS NULL
             AND coalesce(json_array_length(data,'$.delegationAncestry'),0)=0 AND json_extract(data,'$.parentConversationId') IS NULL
             ORDER BY coalesce(json_extract(data,'$.mainThread'),0) DESC, json_extract(data,'$.createdAt'), id LIMIT 1",
            [sprite_id], |row| row.get(0),
        ).optional().map_err(|e| e.to_string())?;
        let (thread, changed) = if let Some(data) = existing {
            let mut thread: Conversation =
                serde_json::from_str(&data).map_err(|e| e.to_string())?;
            let changed = !thread.main_thread || thread.title != sprite.name;
            if changed {
                thread.main_thread = true;
                thread.title = sprite.name;
                tx.execute(
                    "UPDATE documents SET data=json_set(data,'$.mainThread',json('true'),'$.title',?2),
                     updated_at=?3 WHERE kind='conversations' AND id=?1",
                    params![thread.id, thread.title, now()],
                ).map_err(|e| e.to_string())?;
            }
            (thread, changed)
        } else {
            let thread = Conversation {
                id: id(),
                title: sprite.name,
                sprite_ids: vec![sprite_id.into()],
                lead_sprite_id: sprite_id.into(),
                project_id: None,
                created_at: now(),
                main_thread: true,
                parent_conversation_id: None,
                parent_item_id: None,
                delegation_ancestry: Vec::new(),
                routine_run: false,
                routine_id: None,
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
                "The main thread uses its Sprite’s name. Rename the Sprite in its settings.".into(),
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
}
