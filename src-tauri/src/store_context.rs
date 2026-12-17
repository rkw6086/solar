//! SQLite state used to construct model requests, independently of the rendered chat log.
use super::{Store, StoreState, query_document};
use crate::model::{Message, Task, now};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use solar_agent_core::ConversationMessage;
use std::collections::HashSet;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ModelContext {
    pub messages: Vec<ConversationMessage>,
    pub summary: String,
    pub summary_version: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub last_user_id: Option<String>,
}

pub(super) fn initialize(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS model_contexts (
            conversation_id TEXT NOT NULL, sprite_id TEXT NOT NULL, messages TEXT NOT NULL,
            summary TEXT NOT NULL, summary_version TEXT NOT NULL, provider_id TEXT, model TEXT, last_user_id TEXT,
            PRIMARY KEY(conversation_id, sprite_id));
         CREATE TABLE IF NOT EXISTS model_inputs (
            sequence INTEGER PRIMARY KEY, message_id TEXT NOT NULL UNIQUE, conversation_id TEXT NOT NULL,
            payload TEXT);
         CREATE INDEX IF NOT EXISTS model_inputs_pending ON model_inputs(conversation_id,sequence)
            WHERE payload IS NOT NULL;
         CREATE INDEX IF NOT EXISTS model_inputs_thread ON model_inputs(conversation_id);
         CREATE INDEX IF NOT EXISTS tasks_thread ON documents(json_extract(data,'$.conversationId'))
            WHERE kind='tasks';",
    )
    .map_err(|e| e.to_string())?;
    if query_document(db, "meta", "model_input_backfill_v1")?.is_none() {
        let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT OR IGNORE INTO model_inputs(message_id,conversation_id,payload)
            SELECT id,conversation_id,NULL FROM messages WHERE json_extract(data,'$.role')='user'
            ORDER BY created_at,rowid",
            [],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT OR IGNORE INTO documents(kind,id,data,updated_at)
            VALUES('meta','model_input_backfill_v1','true',?1)",
            [now()],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }
    Ok(())
}

// Legacy runs stored their current user's ID in the task and their protocol history separately.
// Import payloads only for real pending requests. All other display rows stay out of model context.
pub(super) fn import_pending_inputs(state: &mut StoreState) -> Result<(), String> {
    if query_document(&state.main, "meta", "model_pending_inputs_v1")?.is_some() {
        return Ok(());
    }
    let pending: Vec<(String, String, String)> = {
        let mut stmt = state
            .main
            .prepare(
                "SELECT json_extract(data,'$.conversationId'), json_extract(data,'$.spriteId'),
                    json_extract(data,'$.userMessageId') FROM documents WHERE kind='tasks'
             AND json_extract(data,'$.status') IN ('running','waiting','queued')
             AND json_type(data,'$.userMessageId')='text'
             AND json_type(data,'$.conversationId')='text' AND json_type(data,'$.spriteId')='text'",
            )
            .map_err(|e| e.to_string())?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?
    };
    for (conversation, sprite, id) in pending {
        if !is_member(state, &conversation, &sprite)? {
            continue;
        }
        let context_owner = state.profile.as_ref().map(|_| sprite.as_str());
        let last = last_input_id(state.connection(context_owner)?, &conversation, &sprite)?;
        let input_owner = state.message_owner(&conversation)?;
        let db = state.connection(input_owner.as_deref())?;
        let after = last
            .as_deref()
            .map(|id| order(db, &conversation, id))
            .transpose()?
            .flatten();
        if order(db, &conversation, &id)? > after {
            db.execute(
                "UPDATE model_inputs SET payload=(SELECT data FROM messages WHERE id=?1 AND conversation_id=?2)
                 WHERE message_id=?1 AND conversation_id=?2 AND payload IS NULL",
                params![id, conversation],
            ).map_err(|e| e.to_string())?;
        }
    }
    state
        .main
        .execute(
            "INSERT OR IGNORE INTO documents(kind,id,data,updated_at)
         VALUES('meta','model_pending_inputs_v1','true',?1)",
            [now()],
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn terminal_task(db: &Connection, task_id: &str, sprite_id: &str) -> Result<bool, String> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM documents WHERE kind='tasks' AND id=?1
            AND json_extract(data,'$.spriteId')=?2
            AND json_extract(data,'$.status') IN ('completed','failed','cancelled','interrupted'))",
        params![task_id, sprite_id],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

pub(super) fn retire_finished_journals(
    state: &mut StoreState,
    sprite_id: &str,
) -> Result<(), String> {
    // A crash between saving the terminal task and freeing its checkpoint leaves an obsolete
    // journal. Scan its ID only; active tasks still need their checkpoints for recovery.
    let ids: Vec<String> = {
        let db = state.connection(Some(sprite_id))?;
        let mut stmt = db
            .prepare("SELECT id FROM documents WHERE kind='runs'")
            .map_err(|e| e.to_string())?;
        stmt.query_map([], |r| r.get(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?
    };
    let mut finished = Vec::new();
    for id in ids {
        if terminal_task(&state.main, &id, sprite_id)? {
            finished.push(id);
        }
    }
    if finished.is_empty() {
        return Ok(());
    }
    let tx = state
        .connection(Some(sprite_id))?
        .transaction()
        .map_err(|e| e.to_string())?;
    for id in finished {
        tx.execute("DELETE FROM documents WHERE kind='runs' AND id=?1", [id])
            .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

pub(super) fn save_input(db: &Connection, message: &Message, data: &str) -> Result<(), String> {
    db.execute(
        "INSERT INTO model_inputs(message_id,conversation_id,payload) VALUES(?1,?2,?3)
         ON CONFLICT(message_id) DO UPDATE SET payload=excluded.payload WHERE model_inputs.payload IS NOT NULL",
        params![message.id, message.conversation_id, data],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(super) fn clear_private(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "DELETE FROM model_contexts; DELETE FROM model_inputs; DELETE FROM thread_checklists;
        DELETE FROM task_goals;
        DELETE FROM documents WHERE kind IN ('runs','history','history_origin','last_user')",
    )
    .map_err(|e| e.to_string())
}

pub(super) fn clear_group_inputs(db: &Connection, sprite_id: &str) -> Result<(), String> {
    // Team conversations survive a reset, but the reset Sprite's goals do not.
    db.execute(
        "DELETE FROM documents WHERE (kind='task_goal_focus' AND json_extract(data,'$.sprite')=?1)
            OR (kind='task_jobs' AND json_extract(data,'$.spriteId')=?1)",
        [sprite_id],
    )
    .map_err(|e| e.to_string())?;
    // Visible group messages survive Sprite reset. Previously accepted prompts cannot be replayed into a fresh model context.
    db.execute(
        "UPDATE model_inputs SET payload=NULL WHERE payload IS NOT NULL AND conversation_id IN
         (SELECT id FROM documents WHERE kind='conversations' AND json_extract(data,'$.leadSpriteId')=?1)",
        [sprite_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(super) fn clear_sprite(state: &mut StoreState, sprite_id: &str) -> Result<(), String> {
    let tx = state
        .connection(Some(sprite_id))?
        .transaction()
        .map_err(|e| e.to_string())?;
    clear_private(&tx)?;
    tx.commit().map_err(|e| e.to_string())?;
    clear_group_inputs(&state.main, sprite_id)
}

fn input_state(
    db: &Connection,
    conversation_id: &str,
    message_id: &str,
) -> Result<Option<(i64, bool)>, String> {
    db.query_row(
        "SELECT sequence,payload IS NOT NULL FROM model_inputs WHERE conversation_id=?1 AND message_id=?2",
        params![conversation_id, message_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(|e| e.to_string())
}

fn order(db: &Connection, conversation_id: &str, message_id: &str) -> Result<Option<i64>, String> {
    Ok(input_state(db, conversation_id, message_id)?.map(|(sequence, _)| sequence))
}

fn consume(db: &Connection, conversation_id: &str, sequence: i64) -> Result<(), String> {
    db.execute(
        "UPDATE model_inputs SET payload=NULL WHERE conversation_id=?1 AND sequence<=?2 AND payload IS NOT NULL",
        params![conversation_id, sequence],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn is_member(state: &StoreState, conversation_id: &str, sprite_id: &str) -> Result<bool, String> {
    if state.profile.is_none() {
        return Ok(true);
    }
    state
        .main
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM documents WHERE kind='orbits' AND id=?2)
             AND EXISTS(SELECT 1 FROM documents d, json_each(d.data,'$.spriteIds') m
                WHERE d.kind='conversations' AND d.id=?1 AND m.value=?2)",
            params![conversation_id, sprite_id],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())
}

fn context_owner(
    state: &StoreState,
    conversation_id: &str,
    sprite_id: &str,
) -> Result<Option<String>, String> {
    if !is_member(state, conversation_id, sprite_id)? {
        return Err(
            "Conversation or Sprite no longer exists, or the Sprite is not a member".into(),
        );
    }
    Ok(state.profile.as_ref().map(|_| sprite_id.to_owned()))
}

fn upsert_context(
    db: &Connection,
    conversation_id: &str,
    sprite_id: &str,
    context: &ModelContext,
) -> Result<(), String> {
    let messages = serde_json::to_string(&context.messages).map_err(|e| e.to_string())?;
    db.execute(
        "INSERT INTO model_contexts(conversation_id,sprite_id,messages,summary,summary_version,provider_id,model,last_user_id)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(conversation_id,sprite_id) DO UPDATE SET
          messages=excluded.messages, summary=excluded.summary,
          summary_version=excluded.summary_version, provider_id=excluded.provider_id,
          model=excluded.model, last_user_id=excluded.last_user_id",
        params![conversation_id, sprite_id, messages, context.summary, context.summary_version,
            context.provider_id, context.model, context.last_user_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn remove_legacy(db: &Connection, conversation_id: &str, sprite_id: &str) -> Result<(), String> {
    db.execute(
        "DELETE FROM documents WHERE id=?1 AND kind IN ('history','history_origin','last_user')",
        [format!("{conversation_id}_{sprite_id}")],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn last_input_id(
    db: &Connection,
    conversation_id: &str,
    sprite_id: &str,
) -> Result<Option<String>, String> {
    let row: Option<Option<String>> = db
        .query_row(
            "SELECT last_user_id FROM model_contexts WHERE conversation_id=?1 AND sprite_id=?2",
            params![conversation_id, sprite_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(id) = row {
        return Ok(id);
    }
    query_document(db, "last_user", &format!("{conversation_id}_{sprite_id}"))?
        .map(|row| serde_json::from_str(&row.data))
        .transpose()
        .map_err(|e| e.to_string())
}

fn load_context(
    db: &mut Connection,
    conversation_id: &str,
    sprite_id: &str,
    migrate_legacy: bool,
) -> Result<ModelContext, String> {
    let row = db
        .query_row(
            "SELECT messages,summary,summary_version,provider_id,model,last_user_id FROM model_contexts
             WHERE conversation_id=?1 AND sprite_id=?2",
            params![conversation_id, sprite_id],
            |row| {
                Ok((row.get::<_, String>(0)?, ModelContext {
                    summary: row.get(1)?, summary_version: row.get(2)?, provider_id: row.get(3)?,
                    model: row.get(4)?, last_user_id: row.get(5)?, ..ModelContext::default()
                }))
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some((messages, mut context)) = row {
        context.messages = serde_json::from_str(&messages).map_err(|e| e.to_string())?;
        return Ok(context);
    }

    let key = format!("{conversation_id}_{sprite_id}");
    let history = query_document(db, "history", &key)?;
    let origin = query_document(db, "history_origin", &key)?;
    let last_user = query_document(db, "last_user", &key)?;
    if history.is_none() && origin.is_none() && last_user.is_none() {
        return Ok(ModelContext::default());
    }
    #[derive(Deserialize)]
    struct LegacyOrigin {
        provider_id: String,
        model: String,
    }
    let origin = origin
        .map(|row| serde_json::from_str::<LegacyOrigin>(&row.data))
        .transpose()
        .map_err(|e| e.to_string())?;
    let context = ModelContext {
        messages: history
            .map(|row| serde_json::from_str(&row.data))
            .transpose()
            .map_err(|e| e.to_string())?
            .unwrap_or_default(),
        provider_id: origin.as_ref().map(|origin| origin.provider_id.clone()),
        model: origin.map(|origin| origin.model),
        last_user_id: last_user
            .map(|row| serde_json::from_str(&row.data))
            .transpose()
            .map_err(|e| e.to_string())?,
        ..ModelContext::default()
    };
    if migrate_legacy {
        let tx = db.transaction().map_err(|e| e.to_string())?;
        upsert_context(&tx, conversation_id, sprite_id, &context)?;
        remove_legacy(&tx, conversation_id, sprite_id)?;
        tx.commit().map_err(|e| e.to_string())?;
    }
    Ok(context)
}

impl Store {
    pub(crate) fn excluded_inputs(
        &self,
        conversation_id: &str,
        cancelling: &HashSet<String>,
    ) -> Result<HashSet<String>, String> {
        let state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let mut stmt = state.main.prepare(
            "SELECT json_extract(data,'$.userMessageId') FROM documents WHERE kind='tasks'
             AND json_extract(data,'$.conversationId')=?1 AND json_type(data,'$.userMessageId')='text'
             AND (json_extract(data,'$.status') IN ('cancelled','interrupted','failed')
                  OR id IN (SELECT value FROM json_each(?2)))",
        ).map_err(|e| e.to_string())?;
        let active_ids = serde_json::to_string(cancelling).map_err(|e| e.to_string())?;
        stmt.query_map(params![conversation_id, active_ids], |r| r.get(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())
    }

    pub(crate) fn discard_run_journal(&self, task: &Task) -> Result<(), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        if !terminal_task(&state.main, &task.id, &task.sprite_id)? {
            return Ok(());
        }
        let owner = state.profile.as_ref().map(|_| task.sprite_id.as_str());
        state
            .connection(owner)?
            .execute(
                "DELETE FROM documents WHERE kind='runs' AND id=?1",
                [&task.id],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub(crate) fn model_context(
        &self,
        conversation_id: &str,
        sprite_id: &str,
    ) -> Result<ModelContext, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owner = context_owner(&state, conversation_id, sprite_id)?;
        let context = load_context(
            state.connection(owner.as_deref())?,
            conversation_id,
            sprite_id,
            true,
        )?;
        if let Some(id) = &context.last_user_id {
            let input_owner = state.message_owner(conversation_id)?;
            let db = state.connection(input_owner.as_deref())?;
            if let Some(cursor) = order(db, conversation_id, id)? {
                consume(db, conversation_id, cursor)?;
            }
        }
        Ok(context)
    }

    /// Recall accepted context without opening a thread, replaying its input, or
    /// changing its model checkpoints. The caller only supplies the Sprite owner.
    pub(crate) fn own_main_model_context(&self, sprite_id: &str) -> Result<ModelContext, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let Some(thread) = super::threads::preferred_main_thread(&state.main, sprite_id)? else {
            return Ok(ModelContext::default());
        };
        let owner = context_owner(&state, &thread.id, sprite_id)?;
        load_context(
            state.connection(owner.as_deref())?,
            &thread.id,
            sprite_id,
            false,
        )
    }

    /// Read the checkpoint for the latest completed Team turn before this input.
    /// Private checkpoints are projected by the caller. This read never consumes input.
    pub(crate) fn team_handoff_context(
        &self,
        conversation: &crate::model::Conversation,
        recipient: &str,
        through: &str,
    ) -> Result<Option<(String, ModelContext)>, String> {
        if !conversation.is_team() || !conversation.sprite_ids.iter().any(|id| id == recipient) {
            return Ok(None);
        }
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        if !is_member(&state, &conversation.id, recipient)? {
            return Ok(None);
        }
        let previous: Option<(String, String)> = state.main.query_row(
            "SELECT sprite.id, input.message_id FROM documents t
             JOIN model_inputs input ON input.conversation_id=?1
               AND input.message_id=json_extract(t.data,'$.userMessageId')
             JOIN documents team ON team.kind='conversations' AND team.id=?1
             JOIN json_each(team.data,'$.spriteIds') member ON member.value=json_extract(t.data,'$.spriteId')
             JOIN documents sprite ON sprite.kind='orbits' AND sprite.id=member.value
             WHERE t.kind='tasks' AND json_extract(t.data,'$.conversationId')=?1
               AND json_extract(t.data,'$.status')='completed'
               AND input.sequence < (SELECT sequence FROM model_inputs WHERE conversation_id=?1 AND message_id=?2)
             ORDER BY input.sequence DESC, t.updated_at DESC, t.id DESC LIMIT 1",
            params![conversation.id, through],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().map_err(|error| error.to_string())?;
        let Some((sprite_id, input_id)) = previous.filter(|(id, _)| id != recipient) else {
            return Ok(None);
        };
        let owner = context_owner(&state, &conversation.id, &sprite_id)?;
        let context = load_context(
            state.connection(owner.as_deref())?,
            &conversation.id,
            &sprite_id,
            false,
        )?;
        // A later failed run may have overwritten that Sprite's checkpoint.
        Ok((context.last_user_id.as_deref() == Some(&input_id)).then_some((sprite_id, context)))
    }

    pub(crate) fn input_order(
        &self,
        conversation_id: &str,
        id: &str,
    ) -> Result<Option<i64>, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owner = state.message_owner(conversation_id)?;
        order(state.connection(owner.as_deref())?, conversation_id, id)
    }

    /// Accepted inputs retain their position after processing deletes their payload.
    pub(crate) fn resume_superseded(&self, task: &Task) -> Result<bool, String> {
        let Some(request) = task.user_message_id.as_deref() else {
            return Ok(false);
        };
        if self.has_resume(&task.id)? {
            return Ok(true);
        }
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owner = state.message_owner(&task.conversation_id)?;
        let db = state.connection(owner.as_deref())?;
        db.query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM model_inputs WHERE conversation_id=?1
                 AND sequence > (SELECT sequence FROM model_inputs WHERE conversation_id=?1 AND message_id=?2)
             ) OR EXISTS(
                 SELECT 1 FROM messages WHERE conversation_id=?1 AND created_at>?3 AND id<>?2
                 AND json_extract(data,'$.role')='user'
                 AND json_extract(data,'$.steeringTaskId') IS NOT ?4
             )",
            params![task.conversation_id, request, task.created_at, task.id],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())
    }

    pub(crate) fn model_inputs(
        &self,
        conversation_id: &str,
        after: Option<&str>,
        through: &str,
    ) -> Result<Vec<Message>, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owner = state.message_owner(conversation_id)?;
        let db = state.connection(owner.as_deref())?;
        let start = after
            .map(|id| order(db, conversation_id, id))
            .transpose()?
            .flatten()
            .unwrap_or(0);
        let (end, pending) = input_state(db, conversation_id, through)?
            .ok_or("Pending model input is unavailable")?;
        if end <= start || !pending {
            return Err("This message was already processed by a later run".into());
        }
        let mut stmt = db
            .prepare(
                "SELECT payload FROM model_inputs WHERE conversation_id=?1 AND sequence>?2 AND sequence<=?3
                 AND payload IS NOT NULL ORDER BY sequence",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![conversation_id, start, end], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|e| e.to_string())?;
        rows.map(|row| {
            serde_json::from_str(&row.map_err(|e| e.to_string())?).map_err(|e| e.to_string())
        })
        .collect()
    }

    pub(crate) fn save_model_journal(
        &self,
        task: &Task,
        journal: &Value,
        context: Option<&ModelContext>,
    ) -> Result<(), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owner = context_owner(&state, &task.conversation_id, &task.sprite_id)?;
        if state.owner("runs", &task.id, journal)? != owner {
            return Err("Journal owner does not match task".into());
        }
        let input_owner = state.message_owner(&task.conversation_id)?;
        let mut cursor = None;
        let mut current_context = context;
        if let Some(context) = context {
            let previous = last_input_id(
                state.connection(owner.as_deref())?,
                &task.conversation_id,
                &task.sprite_id,
            )?;
            let db = state.connection(input_owner.as_deref())?;
            let incoming = context
                .last_user_id
                .as_deref()
                .map(|id| input_state(db, &task.conversation_id, id))
                .transpose()?
                .flatten();
            let sequence = incoming.map(|(sequence, _)| sequence);
            let latest = previous
                .as_deref()
                .map(|id| order(db, &task.conversation_id, id))
                .transpose()?
                .flatten();
            // Recovery can visit older tasks after a newer task checkpointed. Preserve their
            // journals, but never let a stale (or discarded) prompt rewind the model state.
            let discarded = incoming.is_some_and(|(_, pending)| !pending) && latest != sequence;
            if latest > sequence
                || discarded
                || (context.last_user_id.is_some() && incoming.is_none())
            {
                current_context = None;
            } else {
                cursor = sequence;
            }
        }
        let tx: Transaction<'_> = state
            .connection(owner.as_deref())?
            .transaction()
            .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO documents(kind,id,data,updated_at) VALUES('runs',?1,?2,?3)
            ON CONFLICT(kind,id) DO UPDATE SET data=excluded.data,updated_at=excluded.updated_at",
            params![task.id, journal.to_string(), now()],
        )
        .map_err(|e| e.to_string())?;
        if let Some(context) = current_context {
            upsert_context(&tx, &task.conversation_id, &task.sprite_id, context)?;
            remove_legacy(&tx, &task.conversation_id, &task.sprite_id)?;
            if input_owner == owner
                && let Some(cursor) = cursor
            {
                consume(&tx, &task.conversation_id, cursor)?;
            }
        }
        tx.commit().map_err(|e| e.to_string())?;
        // Group inputs live in the shared database. The committed private context is authoritative if
        // the app exits before this cleanup. model_context reclaims the same consumed range on read.
        if input_owner != owner
            && let Some(cursor) = cursor
        {
            consume(
                state.connection(input_owner.as_deref())?,
                &task.conversation_id,
                cursor,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Orbit;
    use crate::{engine::Engine, model::ChatAttachment, test_support::add_assistant};
    use serde_json::json;
    use solar_agent_core::{MessageContent, MessageRole};

    fn input(id: &str, conversation_id: &str) -> Message {
        Message {
            id: id.into(),
            conversation_id: conversation_id.into(),
            sprite_id: None,
            role: "user".into(),
            content: format!("prompt {id}"),
            created_at: "same-timestamp".into(),
            attachments: vec![],
            tool_activity: None,
            task_id: None,
        }
    }

    fn context(id: &str, version: &str) -> ModelContext {
        ModelContext {
            messages: vec![ConversationMessage {
                role: MessageRole::Assistant,
                content: MessageContent::Text(format!("answer to {id}")),
            }],
            summary: format!("summary {version}"),
            summary_version: version.into(),
            provider_id: Some("provider".into()),
            model: Some("model".into()),
            last_user_id: Some(id.into()),
        }
    }

    fn task(store: &Store, user: &Message, orbit: &str) -> Task {
        let task = Task {
            id: format!("task-{}", user.id),
            conversation_id: user.conversation_id.clone(),
            sprite_id: orbit.into(),
            status: "completed".into(),
            summary: String::new(),
            error: None,
            created_at: now(),
            user_message_id: Some(user.id.clone()),
            can_resume: false,
            resumed_from_task_id: None,
            automatic_resume: false,
        };
        store.put("tasks", &task.id, &task).unwrap();
        task
    }

    #[test]
    fn upgrade_keeps_transcript_and_imports_only_user_inputs_with_attachments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.sqlite");
        let store = Store::open(&path).unwrap();
        let old = input("first", "dm");
        let mut next = input("second", "dm");
        next.attachments.push(ChatAttachment {
            id: "file".into(),
            name: "note.txt".into(),
            mime_type: "text/plain".into(),
            size: 23,
            kind: "text".into(),
        });
        let mut shown = input("tool", "dm");
        shown.role = "tool".into();
        for message in [&old, &shown, &next] {
            store.save_message(message).unwrap();
        }
        let mut queued = task(&store, &next, "sol");
        queued.status = "queued".into();
        store.put("tasks", &queued.id, &queued).unwrap();
        let legacy = context("first", "");
        store.put("history", "dm_sol", &legacy.messages).unwrap();
        store
            .put(
                "history_origin",
                "dm_sol",
                &json!({"provider_id":"provider","model":"model"}),
            )
            .unwrap();
        store.put("last_user", "dm_sol", &"first").unwrap();
        store.0.lock().unwrap().main.execute_batch(
            "DELETE FROM model_inputs; DELETE FROM documents WHERE kind='meta' AND id IN ('model_input_backfill_v1','model_pending_inputs_v1')"
        ).unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        let migrated = store.model_context("dm", "sol").unwrap();
        assert_eq!(migrated.messages, legacy.messages);
        assert_eq!(migrated.last_user_id, legacy.last_user_id);
        assert_eq!(migrated.provider_id, legacy.provider_id);
        assert_eq!(migrated.model, legacy.model);
        assert!(migrated.summary.is_empty());
        assert!(store.get::<Value>("history", "dm_sol").unwrap().is_none());
        let pending = store.model_inputs("dm", None, "second").unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].attachments[0].id, "file");
        assert!(store.input_order("dm", "tool").unwrap().is_none());
        assert_eq!(store.messages("dm").unwrap().len(), 3);
        drop(store);
        let store = Store::open(&path).unwrap();
        assert!(store.model_inputs("dm", None, "first").is_err());
        assert_eq!(
            store
                .model_inputs("dm", Some("first"), "second")
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn long_legacy_history_is_migrated_intact_and_kept_separate_from_the_chat_log() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("solar.sqlite")).unwrap();
        let messages: Vec<_> = (0..90)
            .map(|index| ConversationMessage {
                role: MessageRole::User,
                content: MessageContent::Text(format!("Note {index} {}", "word ".repeat(290))),
            })
            .collect();
        let visible = input("chat-log-entry", "dm");
        store.save_message(&visible).unwrap();
        store.put("history", "dm_sol", &messages).unwrap();
        let context = store.model_context("dm", "sol").unwrap();
        assert!(context.summary.is_empty());
        assert!(context.summary_version.is_empty());
        assert_eq!(context.messages, messages);
        assert!(store.get::<Value>("history", "dm_sol").unwrap().is_none());
        assert_eq!(store.model_context("dm", "sol").unwrap().messages, messages);
        let displayed = store.messages("dm").unwrap();
        assert_eq!(displayed.len(), 1);
        assert_eq!(displayed[0].id, visible.id);
        assert_eq!(displayed[0].content, visible.content);
        let corrupt = json!([{"role": "unknown", "content": false}]);
        store.put("history", "bad_sol", &corrupt).unwrap();
        assert!(store.model_context("bad", "sol").is_err());
        assert_eq!(
            store.get::<Value>("history", "bad_sol").unwrap(),
            Some(corrupt)
        );
    }

    #[test]
    fn excluded_inputs_are_limited_to_the_current_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("solar.sqlite")).unwrap();
        let active = task(&store, &input("pending", "dm"), "sol");
        let mut stopped = task(&store, &input("stopped", "dm"), "sol");
        stopped.status = "interrupted".into();
        store.put("tasks", &stopped.id, &stopped).unwrap();
        let mut failed = task(&store, &input("failed-before-dispatch", "dm"), "sol");
        failed.status = "failed".into();
        store.put("tasks", &failed.id, &failed).unwrap();
        let other = task(&store, &input("other", "group"), "sol");
        let _ = task(&store, &input("completed", "dm"), "sol");
        let excluded = store
            .excluded_inputs("dm", &HashSet::from([active.id, other.id]))
            .unwrap();
        assert_eq!(
            excluded,
            HashSet::from([
                "pending".to_string(),
                "stopped".to_string(),
                "failed-before-dispatch".to_string()
            ])
        );
    }

    #[test]
    fn busy_chat_unapplied_steering_survives_restart_without_becoming_queued_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("solar.sqlite");
        let steer = input("correction", "dm");
        let queued = input("queued", "dm");
        {
            let store = Store::open(&path).unwrap();
            store.save_steering(&steer, "in-flight-task").unwrap();
            store.save_user_input(&queued).unwrap();
        }
        let store = Store::open(&path).unwrap();
        let recorded_task: String = store
            .0
            .lock()
            .unwrap()
            .main
            .query_row(
                "SELECT json_extract(data, '$.steeringTaskId') FROM messages WHERE id=?1",
                [&steer.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(recorded_task, "in-flight-task");
        assert!(
            store
                .messages("dm")
                .unwrap()
                .iter()
                .any(|m| m.id == steer.id)
        );
        let pending = store.model_inputs("dm", None, &queued.id).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, queued.id);
        assert!(store.input_order("dm", &steer.id).unwrap().is_none());
    }

    #[test]
    fn resume_input_keeps_its_queue_position_after_reopen_without_a_chat_row() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("solar.sqlite");
        let original = input("original", "dm");
        let mut resume = input("resume", "dm");
        resume.role = "system".into();
        let next = input("next", "dm");
        {
            let store = Store::open(&path).unwrap();
            store.save_user_input(&original).unwrap();
            store.save_resume_input(&resume).unwrap();
            store.save_user_input(&next).unwrap();
        }
        let store = Store::open(&path).unwrap();
        let pending = store
            .model_inputs("dm", Some(&original.id), &next.id)
            .unwrap();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].id, resume.id);
        assert_eq!(pending[0].content, resume.content);
        assert_eq!(pending[1].id, next.id);
        let displayed = store.messages("dm").unwrap();
        assert_eq!(displayed.len(), 2);
        assert_eq!(displayed[0].id, original.id);
        assert_eq!(displayed[1].id, next.id);
    }

    #[test]
    fn accepted_followups_supersede_stopped_runs_in_their_own_thread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("solar.sqlite");
        let store = Store::open(&path).unwrap();
        let mut original = input("original", "dm");
        original.created_at = "2026-01-01T00:00:00+00:00".into();
        store.save_user_input(&original).unwrap();
        let mut stopped = task(&store, &original, "sol");
        stopped.created_at = "2026-01-01T00:00:00+00:00".into();
        let mut correction = input("correction", "dm");
        correction.created_at = "2026-01-01T00:00:01+00:00".into();
        store.save_steering(&correction, &stopped.id).unwrap();
        store
            .save_user_input(&input("other", "different-thread"))
            .unwrap();
        assert!(!store.resume_superseded(&stopped).unwrap());

        let mut continued = input("continuation", "dm");
        continued.role = "system".into();
        store.save_resume_input(&continued).unwrap();
        let mut latest = task(&store, &continued, "sol");
        latest.created_at = "2026-01-01T00:00:02+00:00".into();
        assert!(store.resume_superseded(&stopped).unwrap());
        assert!(!store.resume_superseded(&latest).unwrap());

        let mut later = input("later", "dm");
        later.created_at = "2026-01-01T00:00:03+00:00".into();
        store.save_steering(&later, "another-run").unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        assert!(store.resume_superseded(&stopped).unwrap());
        assert!(store.resume_superseded(&latest).unwrap());
    }

    #[test]
    fn journal_and_cursor_roll_back_together_and_stale_recovery_cannot_rewind() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("solar.sqlite")).unwrap();
        let a = input("first", "dm");
        let b = input("second", "dm");
        let c = input("third", "dm");
        for msg in [&a, &b, &c] {
            store.save_user_input(msg).unwrap();
        }
        let a_task = task(&store, &a, "sol");
        let b_task = task(&store, &b, "sol");
        let c_task = task(&store, &c, "sol");
        store
            .save_model_journal(&b_task, &json!({"state":"initial"}), None)
            .unwrap();
        store.0.lock().unwrap().main.execute_batch(
            "CREATE TRIGGER fail_context BEFORE INSERT ON model_contexts BEGIN SELECT RAISE(ABORT,'full disk'); END"
        ).unwrap();
        let b_context = context("second", "fold1");
        assert!(
            store
                .save_model_journal(&b_task, &json!({"state":"committed"}), Some(&b_context))
                .is_err()
        );
        assert_eq!(
            store.get::<Value>("runs", &b_task.id).unwrap().unwrap()["state"],
            "initial"
        );
        assert_eq!(store.model_inputs("dm", None, "second").unwrap().len(), 2);
        store
            .0
            .lock()
            .unwrap()
            .main
            .execute_batch("DROP TRIGGER fail_context")
            .unwrap();
        store
            .save_model_journal(&b_task, &json!({"state":"committed"}), Some(&b_context))
            .unwrap();
        let updated = ModelContext {
            summary: "Updated checkpoint summary".into(),
            ..b_context
        };
        store
            .save_model_journal(&b_task, &json!({"state":"checkpoint"}), Some(&updated))
            .unwrap();
        store
            .save_model_journal(
                &a_task,
                &json!({"state":"recovered"}),
                Some(&context("first", "old")),
            )
            .unwrap();
        let saved = store.model_context("dm", "sol").unwrap();
        assert_eq!(saved.summary, updated.summary);
        assert_eq!(saved.summary_version, updated.summary_version);
        assert_eq!(saved.last_user_id.as_deref(), Some("second"));
        assert_eq!(
            store.get::<Value>("runs", &a_task.id).unwrap().unwrap()["state"],
            "recovered"
        );
        store.save_message(&a).unwrap();
        assert!(store.model_inputs("dm", None, "first").is_err());
        assert!(
            store.input_order("dm", "first").unwrap() < store.input_order("dm", "second").unwrap()
        );
        assert_eq!(store.model_inputs("dm", None, "third").unwrap().len(), 1);
        store
            .save_model_journal(&c_task, &json!({}), Some(&context("third", "fold2")))
            .unwrap();
        assert_eq!(
            store.model_context("dm", "sol").unwrap().summary_version,
            "fold2"
        );
        store.save_message(&input("display-only", "dm")).unwrap();
        assert!(store.model_inputs("dm", None, "display-only").is_err());
        assert!(store.input_order("dm", "display-only").unwrap().is_none());
        assert_eq!(store.messages("dm").unwrap().len(), 4);
    }

    #[test]
    fn group_context_stays_private_and_old_prompts_do_not_replay_after_reset_or_delete() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path().into()).unwrap();
        add_assistant(&engine);
        let mut peer = engine.orbit("assistant").unwrap();
        peer.id = "peer".into();
        peer.name = "Peer".into();
        engine.save_orbit(peer).unwrap();
        let group = engine
            .create_conversation(
                vec!["assistant".into(), "peer".into()],
                "assistant".into(),
                "Team".into(),
                None,
            )
            .unwrap();
        let user = input("first", &group.id);
        engine.store.save_user_input(&user).unwrap();
        let user_task = task(&engine.store, &user, "assistant");
        engine
            .store
            .save_model_journal(&user_task, &json!({}), Some(&context("first", "before")))
            .unwrap();
        let global = Store::open(&dir.path().join("solar.sqlite")).unwrap();
        assert!(
            global
                .model_context(&group.id, "assistant")
                .unwrap()
                .messages
                .is_empty()
        );
        assert!(
            engine
                .store
                .model_context(&group.id, "peer")
                .unwrap()
                .messages
                .is_empty()
        );
        let pending = input("pending", &group.id);
        engine.store.save_user_input(&pending).unwrap();
        engine
            .execute_checklist(
                &group.id,
                "assistant",
                &json!({
                    "goal":{"title":"First release"},"steps":[{"title":"Verify the build"}]
                }),
            )
            .unwrap();
        engine.store.reset_orbit_data("peer").unwrap();
        assert!(
            engine
                .store
                .get::<serde_json::Value>("task_goal_focus", &group.id)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            engine
                .store
                .model_inputs(&group.id, None, "pending")
                .unwrap()
                .len(),
            1
        );
        engine.store.reset_orbit_data("assistant").unwrap();
        assert!(
            engine
                .store
                .get::<serde_json::Value>("task_goal_focus", &group.id)
                .unwrap()
                .is_none()
        );
        assert!(engine.get_thread_tasks(&group.id).unwrap().is_empty());
        assert!(
            engine
                .store
                .save_model_journal(&user_task, &json!({}), Some(&context("first", "before")))
                .is_err()
        );
        drop(engine);
        let store = Store::open_profile(dir.path()).unwrap();
        assert!(
            store
                .model_context(&group.id, "assistant")
                .unwrap()
                .messages
                .is_empty()
        );
        assert!(store.model_inputs(&group.id, None, "pending").is_err());
        let next = input("after-reset", &group.id);
        store.save_user_input(&next).unwrap();
        assert_eq!(
            store.model_inputs(&group.id, None, &next.id).unwrap().len(),
            1
        );
        let next_task = task(&store, &next, "assistant");
        store
            .save_model_journal(
                &next_task,
                &json!({}),
                Some(&context("after-reset", "fresh")),
            )
            .unwrap();
        let old_sprite: Orbit = store.get("orbits", "assistant").unwrap().unwrap();
        store.remove("orbits", "assistant").unwrap();
        assert!(
            store
                .save_model_journal(
                    &next_task,
                    &json!({}),
                    Some(&context("after-reset", "fresh"))
                )
                .is_err()
        );
        assert_eq!(store.messages(&group.id).unwrap().len(), 3);
        drop(store);
        let store = Store::open_profile(dir.path()).unwrap();
        assert!(store.model_context(&group.id, "assistant").is_err());
        assert!(store.get::<Value>("runs", &next_task.id).unwrap().is_none());
        store.put("orbits", "assistant", &old_sprite).unwrap();
        store
            .save_model_journal(
                &next_task,
                &json!({}),
                Some(&context("after-reset", "stale")),
            )
            .unwrap();
        assert!(
            store
                .model_context(&group.id, "assistant")
                .unwrap()
                .messages
                .is_empty()
        );
        assert!(store.model_inputs(&group.id, None, "after-reset").is_err());
    }

    #[test]
    fn finished_checkpoints_are_reclaimed_on_restart_and_active_checkpoints_survive() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path().into()).unwrap();
        add_assistant(&engine);
        let dm = engine
            .create_conversation(
                vec!["assistant".into()],
                "assistant".into(),
                "DM".into(),
                None,
            )
            .unwrap();
        let user = input("first", &dm.id);
        engine.store.save_user_input(&user).unwrap();
        let finished = task(&engine.store, &user, "assistant");
        engine
            .store
            .save_model_journal(&finished, &json!("terminal"), Some(&context("first", "")))
            .unwrap();
        let mut running = finished.clone();
        running.id = "still-running".into();
        running.status = "running".into();
        engine.store.put("tasks", &running.id, &running).unwrap();
        engine
            .store
            .save_model_journal(&running, &json!("recover this"), None)
            .unwrap();
        engine.store.discard_run_journal(&running).unwrap();
        drop(engine);
        let store = Store::open_profile(dir.path()).unwrap();
        assert!(store.get::<Value>("runs", &finished.id).unwrap().is_none());
        assert_eq!(
            store.get::<Value>("runs", &running.id).unwrap(),
            Some(json!("recover this"))
        );
        assert_eq!(
            store.model_context(&dm.id, "assistant").unwrap().messages,
            context("first", "").messages
        );
        running.status = "interrupted".into();
        store.put("tasks", &running.id, &running).unwrap();
        store.discard_run_journal(&running).unwrap();
        assert!(store.get::<Value>("runs", &running.id).unwrap().is_none());
    }
}
