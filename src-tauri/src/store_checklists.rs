//! Each Sprite's task items live in its own database. Dates for rollover are local calendar days.
use super::{Store, StoreState, query_document};
use crate::{
    checklist::{Edit, Item, local_day},
    model::{Conversation, id, now},
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;

struct DelegatedItem {
    title: String,
    status: String,
    thread_id: Option<String>,
    assignee: Option<String>,
}

fn rollover(db: &Connection, day: &str) -> rusqlite::Result<bool> {
    let cleared = db.execute(
        "DELETE FROM thread_checklists WHERE status='completed' AND completed_day < ?1",
        [day],
    )?;
    let promoted = db.execute(
        "UPDATE thread_checklists SET carryover=1, priority='high'
         WHERE status!='completed' AND created_day < ?1 AND carryover=0",
        [day],
    )?;
    Ok(cleared + promoted > 0)
}

fn items(db: &Connection, conversation: &str, sprite: &str) -> rusqlite::Result<Vec<Item>> {
    // Older rows have no detail record. Leave them unassigned and use the
    // current title until a Sprite saves a more specific prompt.
    db.prepare(
        "SELECT id,sprite_id,title,status,priority,carryover,created_at,thread_id,
                COALESCE(NULLIF(prompt,''),title),COALESCE(success_criteria,''),
                COALESCE(progress,''),COALESCE(verification,''),job_id,
                (SELECT json_group_array(dependency_id ORDER BY rowid)
                 FROM thread_checklist_dependencies WHERE item_id=c.id)
         FROM thread_checklists c LEFT JOIN thread_checklist_details d ON d.item_id=c.id
         WHERE conversation_id=?1 AND sprite_id=?2
         ORDER BY carryover DESC, priority='high' DESC, created_at, c.rowid",
    )?
    .query_map(params![conversation, sprite], |row| {
        Ok(Item {
            id: row.get(0)?,
            sprite_id: row.get(1)?,
            title: row.get(2)?,
            status: row.get(3)?,
            priority: row.get(4)?,
            carryover: row.get(5)?,
            created_at: row.get(6)?,
            thread_id: row.get(7)?,
            prompt: row.get(8)?,
            success_criteria: row.get(9)?,
            progress: row.get(10)?,
            verification: row.get(11)?,
            job_id: row.get(12)?,
            job_paused: false,
            depends_on: serde_json::from_str(&row.get::<_, String>(13)?).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    13,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
        })
    })?
    .collect()
}

fn conversation(state: &StoreState, conversation: &str) -> Result<Conversation, String> {
    let record = query_document(&state.main, "conversations", conversation)?
        .ok_or("This thread no longer exists.")?;
    serde_json::from_str(&record.data).map_err(|e| e.to_string())
}

fn apply_edit(
    db: &Connection,
    conversation: &str,
    sprite: &str,
    change: &Edit,
    day: &str,
    job_id: Option<&str>,
) -> Result<(), String> {
    let existing = if let Some(id) = &change.id {
        Some(id.clone())
    } else {
        // An exact-title retry may reuse a task within this job. Adopting
        // another job's instructions or a previous plan needs an explicit ID.
        let matched: Option<(String, String)> = db.query_row(
            "SELECT c.id,c.status FROM thread_checklists c
             LEFT JOIN thread_checklist_details d ON d.item_id=c.id
             WHERE c.conversation_id=?1 AND c.sprite_id=?2 AND c.title=?3
               AND (d.job_id IS ?4 OR (d.job_id IS NULL AND c.status='completed' AND ?5='completed'))
             ORDER BY c.rowid DESC LIMIT 1",
            params![conversation, sprite, change.title, job_id, change.status], |row| Ok((row.get(0)?,row.get(1)?)),
        ).optional().map_err(|e| e.to_string())?;
        if matched
            .as_ref()
            .is_some_and(|(_, status)| status == "completed")
            && change.status.as_deref() == Some("pending")
        {
            return Ok(());
        }
        matched.map(|(id, _)| id)
    };
    let item_id = if let Some(id) = existing {
        let found = db
            .execute(
                "UPDATE thread_checklists SET title=coalesce(?4,title), status=coalesce(?5,status),
                 completed_day=CASE WHEN ?5='completed' THEN coalesce(completed_day,?7)
                                    WHEN ?5 IS NULL THEN completed_day ELSE NULL END,
                 priority=CASE WHEN carryover=1 THEN 'high' ELSE coalesce(?6,priority) END
             WHERE conversation_id=?1 AND sprite_id=?2 AND id=?3",
                params![
                    conversation,
                    sprite,
                    id,
                    change.title,
                    change.status,
                    change.priority,
                    day
                ],
            )
            .map_err(|e| e.to_string())?;
        if found == 0 {
            return Err(
                "Task not found in this Sprite’s checklist for this thread. Call task_checklist with {} and use a returned id. To create a task, send a title and omit id.".into(),
            );
        }
        id
    } else {
        let id = id();
        let status = change.status.as_deref().unwrap_or("pending");
        db.execute(
            "INSERT INTO thread_checklists(id,conversation_id,sprite_id,title,status,priority,created_at,created_day,completed_day)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![id,conversation,sprite,change.title,status,change.priority.as_deref().unwrap_or("normal"),now(),day,(status=="completed").then_some(day)],
        ).map_err(|e| e.to_string())?;
        id
    };
    if change.title.is_none()
        && change.status.is_none()
        && change.priority.is_none()
        && change.prompt.is_none()
        && change.success_criteria.is_none()
        && change.progress.is_none()
        && change.verification.is_none()
        && change.depends_on.is_none()
    {
        return Ok(());
    }
    db.execute(
        "INSERT INTO thread_checklist_details(item_id,prompt,success_criteria,progress,verification,job_id)
         SELECT id,?2,?3,?4,?5,CASE WHEN status!='completed' THEN ?6 END
         FROM thread_checklists WHERE id=?1
         ON CONFLICT(item_id) DO UPDATE SET
             prompt=coalesce(excluded.prompt,prompt),
             success_criteria=coalesce(excluded.success_criteria,success_criteria),
             progress=coalesce(excluded.progress,progress),
             verification=coalesce(excluded.verification,verification),
             job_id=coalesce(excluded.job_id,job_id)",
        params![item_id, change.prompt, change.success_criteria, change.progress, change.verification, job_id],
    ).map_err(|e| e.to_string())?;
    if let Some(ids) = &change.depends_on {
        db.execute(
            "DELETE FROM thread_checklist_dependencies WHERE item_id=?1",
            [&item_id],
        )
        .map_err(|e| e.to_string())?;
        for dependency in ids {
            let count = db.execute(
                "INSERT INTO thread_checklist_dependencies(item_id,dependency_id)
                 SELECT ?1,id FROM thread_checklists WHERE id=?2 AND conversation_id=?3 AND sprite_id=?4",
                params![item_id, dependency, conversation, sprite],
            ).map_err(|e| e.to_string())?;
            if count == 0 {
                return Err("Invalid task checklist: dependsOn must reference saved tasks on this Sprite’s checklist in this thread.".into());
            }
        }
    }
    Ok(())
}

// Check the final graph once per batch. Replacing a dependency on one item
// and removing the inverse link on another must be atomic and order-independent.
fn validate_dependencies(list: &[Item]) -> Result<(), String> {
    let mut dependents: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut remaining = Vec::with_capacity(list.len());
    let mut ready = Vec::new();
    for (index, item) in list.iter().enumerate() {
        remaining.push(item.depends_on.len());
        if item.depends_on.is_empty() {
            ready.push(index);
        }
        for dependency in &item.depends_on {
            dependents.entry(dependency).or_default().push(index);
        }
    }
    while let Some(index) = ready.pop() {
        if let Some(children) = dependents.get(list[index].id.as_str()) {
            for &child in children {
                if list[child].status == "completed" && list[index].status != "completed" {
                    return Err("Invalid task checklist: finish the prerequisites before completing a dependent step.".into());
                }
                remaining[child] -= 1;
                if remaining[child] == 0 {
                    ready.push(child);
                }
            }
        }
    }
    if remaining.into_iter().any(|count| count > 0) {
        return Err("Invalid task checklist: dependsOn would create a dependency cycle.".into());
    }
    Ok(())
}

impl Store {
    pub(crate) fn edit_checklist(
        &self,
        thread: &str,
        sprite: &str,
        edits: &[Edit],
        day: &str,
    ) -> Result<(Vec<Item>, bool), String> {
        self.edit_job_checklist(thread, sprite, edits, day, None)
    }

    pub(crate) fn edit_job_checklist(
        &self,
        thread: &str,
        sprite: &str,
        edits: &[Edit],
        day: &str,
        job_id: Option<&str>,
    ) -> Result<(Vec<Item>, bool), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        if !conversation(&state, thread)?
            .sprite_ids
            .iter()
            .any(|s| s == sprite)
        {
            return Err("This Sprite is not in this thread.".into());
        }
        let owner = state.profile.as_ref().map(|_| sprite);
        let tx = state
            .connection(owner)?
            .transaction()
            .map_err(|e| e.to_string())?;
        let changed = rollover(&tx, day).map_err(|e| e.to_string())?;
        for (index, change) in edits.iter().enumerate() {
            apply_edit(&tx, thread, sprite, change, day, job_id)
                .map_err(|e| format!("Checklist step {} failed. {e}", index + 1))?;
        }
        let list = items(&tx, thread, sprite).map_err(|e| e.to_string())?;
        if edits
            .iter()
            .any(|edit| edit.depends_on.is_some() || edit.status.is_some())
        {
            validate_dependencies(&list)?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok((list, changed || !edits.is_empty()))
    }

    pub(crate) fn visible_checklist(
        &self,
        thread: &str,
        day: &str,
    ) -> Result<(Vec<Item>, bool), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let chat = conversation(&state, thread)?;
        let mut all = Vec::new();
        let mut changed = false;
        for sprite in chat.sprite_ids {
            if state
                .profile
                .as_ref()
                .is_some_and(|profile| !profile.locations().contains_key(&sprite))
            {
                continue;
            }
            let owner = state.profile.as_ref().map(|_| sprite.as_str());
            let tx = state
                .connection(owner)?
                .transaction()
                .map_err(|e| e.to_string())?;
            changed |= rollover(&tx, day).map_err(|e| e.to_string())?;
            all.extend(items(&tx, thread, &sprite).map_err(|e| e.to_string())?);
            tx.commit().map_err(|e| e.to_string())?;
        }
        all.sort_by(|a, b| {
            b.carryover
                .cmp(&a.carryover)
                .then_with(|| (b.priority == "high").cmp(&(a.priority == "high")))
                .then_with(|| a.created_at.cmp(&b.created_at))
        });
        Ok((all, changed))
    }

    pub(crate) fn rollover_checklists(&self, day: &str) -> Result<bool, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owners = state.sprite_ids();
        let mut changed = false;
        for owner in owners
            .iter()
            .map(|s| Some(s.as_str()))
            .chain(std::iter::once(None))
        {
            let tx = state
                .connection(owner)?
                .transaction()
                .map_err(|e| e.to_string())?;
            changed |= rollover(&tx, day).map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
        }
        Ok(changed)
    }

    /// Resolve an omitted Sprite on repeated delegation before validating its
    /// current permissions. Reservation rechecks the assignment under its write lock.
    pub(crate) fn checklist_assignee(
        &self,
        parent: &str,
        owner: &str,
        item: &str,
    ) -> Result<Option<String>, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let db_owner = state.profile.as_ref().map(|_| owner);
        state.connection(db_owner)?.query_row(
            "SELECT assigned_sprite_id FROM thread_checklists WHERE id=?1 AND conversation_id=?2 AND sprite_id=?3 AND thread_id IS NOT NULL",
            params![item,parent,owner], |row| row.get::<_,Option<String>>(0),
        ).optional().map(Option::flatten).map_err(|e| e.to_string())
    }

    pub(crate) fn reserve_checklist_thread(
        &self,
        parent: &str,
        owner: &str,
        item: &str,
        target: &str,
    ) -> Result<(String, String), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let chat = conversation(&state, parent)?;
        if ![owner, target]
            .iter()
            .all(|sprite| chat.sprite_ids.iter().any(|member| member == sprite))
        {
            return Err("Choose a Sprite in this conversation.".into());
        }
        let db_owner = state.profile.as_ref().map(|_| owner);
        let tx = state
            .connection(db_owner)?
            .transaction()
            .map_err(|e| e.to_string())?;
        rollover(&tx, &local_day()).map_err(|e| e.to_string())?;
        let saved = tx
            .query_row(
                "SELECT title,status,thread_id,assigned_sprite_id FROM thread_checklists
             WHERE conversation_id=?1 AND sprite_id=?2 AND id=?3",
                params![parent, owner, item],
                |row| {
                    Ok(DelegatedItem {
                        title: row.get(0)?,
                        status: row.get(1)?,
                        thread_id: row.get(2)?,
                        assignee: row.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or("Task not found in this checklist. Read the list to find its id.")?;
        let child = if let Some(linked) = saved.thread_id {
            if saved.assignee.as_deref() != Some(target) {
                return Err("This task is already assigned to another Sprite. Call task_delegate with the same itemId and omit spriteId to review the original assignment.".into());
            }
            linked
        } else {
            if saved.status == "completed" {
                return Err("This task is already complete.".into());
            }
            let waiting: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM thread_checklist_dependencies d
                 JOIN thread_checklists c ON c.id=d.dependency_id
                 WHERE d.item_id=?1 AND c.status!='completed')",
                    [item],
                    |row| row.get(0),
                )
                .map_err(|e| e.to_string())?;
            if waiting {
                return Err("Finish this task’s dependencies before delegating it.".into());
            }
            let child = id();
            tx.execute("UPDATE thread_checklists SET thread_id=?2,assigned_sprite_id=?3,status='in_progress' WHERE id=?1",
                params![item,child,target]).map_err(|e|e.to_string())?;
            child
        };
        tx.commit().map_err(|e| e.to_string())?;
        if matches!(saved.status.as_str(), "pending" | "completed")
            && query_document(&state.main, "conversations", &child)?.is_none()
        {
            if saved.status == "completed" {
                return Err("This task is already complete.".into());
            }
            state.connection(db_owner)?.execute(
                "UPDATE thread_checklists SET status='in_progress' WHERE id=?1 AND thread_id=?2 AND status='pending'",
                params![item, child],
            ).map_err(|e| e.to_string())?;
        }
        Ok((child, saved.title))
    }

    /// A private checklist reservation precedes the shared child+task transaction.
    /// Restore its actionable status if that transaction failed or Solar exited in between.
    /// Keep the assigned UUID so reattempts still converge on a single thread.
    pub(crate) fn recover_unclaimed_checklist_threads(
        &self,
        only: Option<(&str, &str)>,
    ) -> Result<(), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owners = if state.profile.is_none() {
            vec![None]
        } else if let Some((sprite, _)) = only {
            vec![Some(sprite.to_owned())]
        } else {
            state.sprite_ids().into_iter().map(Some).collect()
        };
        for owner in owners {
            let child_ids: Vec<String> = state.connection(owner.as_deref())?.prepare(
                "SELECT DISTINCT thread_id FROM thread_checklists
                 WHERE status='in_progress' AND thread_id IS NOT NULL AND (?1 IS NULL OR thread_id=?1)"
            ).and_then(|mut stmt| stmt.query_map([only.map(|(_, child)| child)], |r|r.get(0))?.collect())
            .map_err(|e|e.to_string())?;
            for child in child_ids {
                if query_document(&state.main, "conversations", &child)?.is_none() {
                    state.connection(owner.as_deref())?.execute(
                        "UPDATE thread_checklists SET status='pending' WHERE status='in_progress' AND thread_id=?1",
                        [child],
                    ).map_err(|e|e.to_string())?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn block_checklist_thread(
        &self,
        parent: &str,
        owner: &str,
        item: &str,
        child: &str,
    ) -> Result<bool, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        if state
            .profile
            .as_ref()
            .is_some_and(|profile| !profile.locations().contains_key(owner))
        {
            return Ok(false);
        }
        let db_owner = state.profile.as_ref().map(|_| owner);
        state.connection(db_owner)?.execute(
            "UPDATE thread_checklists SET status='blocked', completed_day=NULL
             WHERE conversation_id=?1 AND sprite_id=?2 AND id=?3 AND thread_id=?4 AND status='in_progress'",
            params![parent, owner, item, child],
        ).map(|count| count > 0).map_err(|e| e.to_string())
    }
}
