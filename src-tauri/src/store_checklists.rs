//! Each Sprite's goals and tasks live in its own database, scoped to their originating thread.
use super::{Store, StoreState, query_document};
use crate::{
    checklist::{Edit, Goal, Item, MISSING_ITEM},
    model::{Conversation, id, now},
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};

struct DelegatedItem {
    title: String,
    status: String,
    thread_id: Option<String>,
    assignee: Option<String>,
    goal_paused: bool,
}

fn goal_from_row(row: &rusqlite::Row<'_>, offset: usize) -> rusqlite::Result<Goal> {
    Ok(Goal {
        id: row.get(offset)?,
        title: row.get(offset + 1)?,
        objective: row.get(offset + 2)?,
        success_criteria: row.get(offset + 3)?,
        priority: row.get(offset + 4)?,
        status: if row.get(offset + 5)? {
            "paused"
        } else {
            "active"
        }
        .into(),
        summary: row.get(offset + 6)?,
        created_at: row.get(offset + 7)?,
        updated_at: row.get(offset + 8)?,
        conversation_id: row.get(offset + 9)?,
        ..Goal::default()
    })
}

fn items(
    db: &Connection,
    threads: &[impl serde::Serialize],
    sprite: &str,
    goals_only: bool,
) -> rusqlite::Result<Vec<Item>> {
    // Older rows have no detail record. Leave them unassigned and use the
    // current title until a Sprite saves a more specific prompt.
    let threads = serde_json::to_string(threads)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let mut list = db.prepare(
        "SELECT c.id,c.sprite_id,c.title,c.status,c.priority,c.carryover,c.created_at,c.thread_id,
                COALESCE(NULLIF(d.prompt,''),c.title),COALESCE(d.success_criteria,''),
                COALESCE(d.progress,''),COALESCE(d.verification,''),d.job_id,
                (SELECT json_group_array(dependency_id ORDER BY rowid)
                 FROM thread_checklist_dependencies WHERE item_id=c.id),
                c.completed_day,g.id,g.title,g.objective,g.success_criteria,g.priority,
                g.paused,g.summary,g.created_at,g.updated_at,g.conversation_id
         FROM thread_checklists c LEFT JOIN thread_checklist_details d ON d.item_id=c.id
         LEFT JOIN task_goal_items m ON m.item_id=c.id
         LEFT JOIN task_goals g ON g.id=m.goal_id AND g.sprite_id=c.sprite_id AND g.conversation_id=c.conversation_id
         WHERE c.conversation_id IN (SELECT value FROM json_each(?1)) AND c.sprite_id=?2
           AND (g.id IS NOT NULL OR (?3=0 AND m.goal_id IS NULL))
         ORDER BY c.carryover DESC, c.priority='high' DESC, c.created_at, c.rowid",
    )?
    .query_map(params![threads, sprite, goals_only], |row| {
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
            completed_day: row.get(14)?,
            goal: (!matches!(row.get_ref(15)?, rusqlite::types::ValueRef::Null))
                .then(|| goal_from_row(row, 15)).transpose()?,
        })
    })?
    .collect::<rusqlite::Result<Vec<_>>>()?;
    describe_goals(&mut list);
    Ok(list)
}

fn completion_summary(total: usize) -> String {
    if total == 1 {
        "Completed the task.".into()
    } else {
        format!("Completed all {total} tasks.")
    }
}

#[derive(Default)]
struct Progress {
    total: usize,
    completed: usize,
    actionable: bool,
}

impl Progress {
    fn describe(&self, goal: &mut Goal) {
        goal.total = self.total;
        goal.completed = self.completed;
        if self.completed == self.total {
            goal.status = "completed".into();
            if goal.summary.is_empty() {
                goal.summary = completion_summary(self.total);
            }
        } else if goal.status != "paused" && !self.actionable {
            goal.status = "blocked".into();
        }
    }
}

// Compute progress from the same snapshot as the tasks. Delegated work can
// finish independently, without a second write to maintain cached counts.
fn describe_goals(items: &mut [Item]) {
    let done: HashSet<_> = items
        .iter()
        .filter(|i| i.status == "completed")
        .map(|i| i.id.as_str())
        .collect();
    let mut progress: HashMap<String, Progress> = HashMap::new();
    for item in items.iter() {
        let Some(goal) = &item.goal else { continue };
        let entry = progress.entry(goal.id.clone()).or_default();
        entry.total += 1;
        if item.status == "completed" {
            entry.completed += 1;
        } else if item.status != "blocked"
            && item.depends_on.iter().all(|d| done.contains(d.as_str()))
        {
            entry.actionable = true;
        }
    }
    for goal in items.iter_mut().filter_map(|i| i.goal.as_mut()) {
        progress[&goal.id].describe(goal);
    }
}

fn conversation(state: &StoreState, conversation: &str) -> Result<Conversation, String> {
    let record = query_document(&state.main, "conversations", conversation)?
        .ok_or("This thread no longer exists.")?;
    serde_json::from_str(&record.data).map_err(|e| e.to_string())
}

fn check_member(state: &StoreState, thread: &str, sprite: &str) -> Result<(), String> {
    if !conversation(state, thread)?
        .sprite_ids
        .iter()
        .any(|s| s == sprite)
    {
        return Err("This Sprite is not in this thread.".into());
    }
    Ok(())
}

fn save_goal(db: &Connection, thread: &str, sprite: &str, goal: &Goal) -> Result<(), String> {
    if goal.conversation_id != thread || goal.id.trim().is_empty() {
        return Err("Invalid goal for this thread.".into());
    }
    // Don't write the generated fallback back to the database on reopen.
    let summary = if goal.status == "completed" && goal.summary == completion_summary(goal.total) {
        ""
    } else {
        &goal.summary
    };
    // Recheck pause under the same transaction as the edits in case the user
    // paused a goal after a tool call was prepared.
    let saved = db.execute(
        "INSERT INTO task_goals(id,conversation_id,sprite_id,title,objective,success_criteria,
                                priority,summary,created_at,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?9)
         ON CONFLICT(id) DO UPDATE SET
            title=excluded.title, objective=excluded.objective, success_criteria=excluded.success_criteria,
            priority=excluded.priority, summary=excluded.summary, updated_at=excluded.updated_at
         WHERE task_goals.conversation_id=?2 AND task_goals.sprite_id=?3 AND task_goals.paused=0",
        params![goal.id, thread, sprite, goal.title, goal.objective, goal.success_criteria,
                goal.priority, summary, now()],
    ).map_err(|e| e.to_string())?;
    if saved == 0 {
        return Err(
            "Invalid task checklist: goal unavailable or paused for this Sprite in this thread."
                .into(),
        );
    }
    Ok(())
}

fn apply_edit(
    db: &Connection,
    conversation: &str,
    sprite: &str,
    change: &Edit,
    day: &str,
    job_id: Option<&str>,
    goal_id: Option<&str>,
) -> Result<(), String> {
    let existing = if let Some(id) = &change.id {
        Some(id.clone())
    } else {
        // A goal can span several runs. Legacy rows retain their job boundary.
        let matched: Option<(String, String)> = db.query_row(
            "SELECT c.id,c.status FROM thread_checklists c
             LEFT JOIN thread_checklist_details d ON d.item_id=c.id
             LEFT JOIN task_goal_items m ON m.item_id=c.id
             WHERE c.conversation_id=?1 AND c.sprite_id=?2 AND c.title=?3
               AND m.goal_id IS ?6
               AND (?6 IS NOT NULL OR d.job_id IS ?4 OR (d.job_id IS NULL AND c.status='completed' AND ?5='completed'))
             ORDER BY c.rowid DESC LIMIT 1",
            params![conversation, sprite, change.title, job_id, change.status, goal_id], |row| Ok((row.get(0)?,row.get(1)?)),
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
                 priority=coalesce(?6,priority)
             WHERE conversation_id=?1 AND sprite_id=?2 AND id=?3
               AND (?8 IS NULL OR EXISTS(SELECT 1 FROM task_goal_items WHERE item_id=?3 AND goal_id=?8))",
                params![
                    conversation,
                    sprite,
                    id,
                    change.title,
                    change.status,
                    change.priority,
                    day,
                    goal_id
                ],
            )
            .map_err(|e| e.to_string())?;
        if found == 0 {
            return Err(MISSING_ITEM.into());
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
        if let Some(goal_id) = goal_id {
            db.execute(
                "INSERT INTO task_goal_items(item_id,goal_id) VALUES(?1,?2)",
                params![id, goal_id],
            )
            .map_err(|e| e.to_string())?;
        }
        id
    };
    if (job_id.is_none() || goal_id.is_none())
        && change.title.is_none()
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
                 SELECT ?1,id FROM thread_checklists WHERE id=?2 AND conversation_id=?3 AND sprite_id=?4
                 AND (SELECT goal_id FROM task_goal_items WHERE item_id=?1)
                  IS (SELECT goal_id FROM task_goal_items WHERE item_id=?2)",
                params![item_id, dependency, conversation, sprite],
            ).map_err(|e| e.to_string())?;
            if count == 0 {
                return Err("Invalid task checklist: dependsOn must reference saved tasks on this Sprite’s checklist in the same thread and goal.".into());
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
        self.edit_goal_checklist(thread, sprite, edits, day, job_id, None)
    }

    pub(crate) fn edit_goal_checklist(
        &self,
        thread: &str,
        sprite: &str,
        edits: &[Edit],
        day: &str,
        job_id: Option<&str>,
        goal: Option<&Goal>,
    ) -> Result<(Vec<Item>, bool), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        check_member(&state, thread, sprite)?;
        let owner = state.profile.as_ref().map(|_| sprite);
        let tx = state
            .connection(owner)?
            .transaction()
            .map_err(|e| e.to_string())?;
        if let Some(goal) = goal {
            save_goal(&tx, thread, sprite, goal)?;
        }
        for (index, change) in edits.iter().enumerate() {
            apply_edit(
                &tx,
                thread,
                sprite,
                change,
                day,
                job_id,
                goal.map(|g| g.id.as_str()),
            )
            .map_err(|e| format!("Checklist step {} failed. {e}", index + 1))?;
        }
        let list = items(&tx, &[thread], sprite, false).map_err(|e| e.to_string())?;
        if let Some(goal) = goal
            && !list
                .iter()
                .any(|i| i.goal.as_ref().is_some_and(|g| g.id == goal.id))
        {
            return Err("Include at least one task when creating a goal.".into());
        }
        if edits
            .iter()
            .any(|edit| edit.depends_on.is_some() || edit.status.is_some())
        {
            validate_dependencies(&list)?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok((list, goal.is_some() || !edits.is_empty()))
    }

    #[cfg(any(feature = "desktop", test))]
    pub(crate) fn set_goal_paused(
        &self,
        thread: &str,
        sprite: &str,
        goal_id: &str,
        paused: bool,
    ) -> Result<(), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        check_member(&state, thread, sprite)?;
        let owner = state.profile.as_ref().map(|_| sprite);
        let saved = state
            .connection(owner)?
            .execute(
                "UPDATE task_goals SET paused=?4, updated_at=?5
             WHERE conversation_id=?1 AND sprite_id=?2 AND id=?3
             AND EXISTS(SELECT 1 FROM task_goal_items m JOIN thread_checklists c ON c.id=m.item_id
                        WHERE m.goal_id=?3 AND c.status!='completed')",
                params![thread, sprite, goal_id, paused, now()],
            )
            .map_err(|e| e.to_string())?;
        if saved == 0 {
            return Err("No unfinished goal found for this Sprite in this thread.".into());
        }
        Ok(())
    }

    /// The caller grants the thread set. Keep the owner check even when
    /// all Sprites are using a single database.
    pub(crate) fn owner_goal_items(
        &self,
        sprite: &str,
        allowed_threads: &[String],
    ) -> Result<Vec<Item>, String> {
        if allowed_threads.is_empty() {
            return Ok(Vec::new());
        }
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owner = state.profile.as_ref().map(|_| sprite);
        items(state.connection(owner)?, allowed_threads, sprite, true).map_err(|e| e.to_string())
    }

    /// Header-only read. Resolve the selected goal without loading prompts,
    /// task history or unrelated goal metadata.
    #[cfg(any(feature = "desktop", test))]
    pub(crate) fn goal_summary(
        &self,
        thread: &str,
        sprite: &str,
        goal_id: &str,
    ) -> Result<Option<Goal>, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        if state
            .profile
            .as_ref()
            .is_some_and(|profile| !profile.locations().contains_key(sprite))
        {
            return Ok(None);
        }
        let owner = state.profile.as_ref().map(|_| sprite);
        state
            .connection(owner)?
            .query_row(
                "SELECT g.id,g.title,g.objective,g.success_criteria,g.priority,
                    g.paused,g.summary,g.created_at,g.updated_at,g.conversation_id,
                    count(*),sum(c.status='completed'),
                    max(c.status IN ('pending','in_progress') AND NOT EXISTS(
                        SELECT 1 FROM thread_checklist_dependencies d
                        JOIN thread_checklists p ON p.id=d.dependency_id
                        WHERE d.item_id=c.id AND p.status!='completed'))
             FROM task_goals g
             JOIN task_goal_items m ON m.goal_id=g.id
             JOIN thread_checklists c ON c.id=m.item_id
                AND c.conversation_id=g.conversation_id AND c.sprite_id=g.sprite_id
             WHERE g.conversation_id=?1 AND g.sprite_id=?2 AND g.id=?3
             GROUP BY g.id",
                params![thread, sprite, goal_id],
                |row| {
                    let mut goal = goal_from_row(row, 0)?;
                    Progress {
                        total: row.get(10)?,
                        completed: row.get(11)?,
                        actionable: row.get(12)?,
                    }
                    .describe(&mut goal);
                    Ok(goal)
                },
            )
            .optional()
            .map_err(|e| e.to_string())
    }

    pub(crate) fn visible_checklist(
        &self,
        thread: &str,
        _day: &str,
    ) -> Result<(Vec<Item>, bool), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let chat = conversation(&state, thread)?;
        let mut all = Vec::new();
        for sprite in chat.sprite_ids {
            if state
                .profile
                .as_ref()
                .is_some_and(|profile| !profile.locations().contains_key(&sprite))
            {
                continue;
            }
            let owner = state.profile.as_ref().map(|_| sprite.as_str());
            all.extend(
                items(state.connection(owner)?, &[thread], &sprite, false)
                    .map_err(|e| e.to_string())?,
            );
        }
        all.sort_by(|a, b| {
            b.carryover
                .cmp(&a.carryover)
                .then_with(|| (b.priority == "high").cmp(&(a.priority == "high")))
                .then_with(|| a.created_at.cmp(&b.created_at))
        });
        Ok((all, false))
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
        let saved = tx
            .query_row(
                "SELECT title,status,thread_id,assigned_sprite_id,
                    EXISTS(SELECT 1 FROM task_goal_items m JOIN task_goals g ON g.id=m.goal_id
                           WHERE m.item_id=?3 AND g.paused=1)
             FROM thread_checklists
             WHERE conversation_id=?1 AND sprite_id=?2 AND id=?3",
                params![parent, owner, item],
                |row| {
                    Ok(DelegatedItem {
                        title: row.get(0)?,
                        status: row.get(1)?,
                        thread_id: row.get(2)?,
                        assignee: row.get(3)?,
                        goal_paused: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or("Task not found in this checklist. Read the list to find its id.")?;
        if saved.goal_paused {
            return Err("This goal is paused. Resume it before delegating a task.".into());
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn open(path: &std::path::Path) -> Store {
        let store = Store::open(path).unwrap();
        for id in ["one", "two"] {
            store
                .put(
                    "conversations",
                    id,
                    &json!({
                        "id":id, "title":"Team", "spriteIds":["first","other"],
                        "leadSpriteId":"first", "createdAt":"today"
                    }),
                )
                .unwrap();
        }
        store
    }

    fn goal(id: &str, thread: &str) -> Goal {
        Goal {
            id: id.into(),
            title: id.into(),
            priority: "normal".into(),
            conversation_id: thread.into(),
            ..Goal::default()
        }
    }

    fn edit(store: &Store, goal: Option<&Goal>, steps: Value) -> Result<Vec<Item>, String> {
        let edits: Vec<Edit> = serde_json::from_value(steps).unwrap();
        let thread = goal.map_or("one", |g| g.conversation_id.as_str());
        store
            .edit_goal_checklist(thread, "first", &edits, "2026-01-02", None, goal)
            .map(|(list, _)| list)
    }

    #[test]
    fn goals_bound_retries_updates_dependencies_and_batched_reads() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir.path().join("goals.sqlite"));
        let a = goal("alpha", "one");
        let b = goal("beta", "one");
        let add = json!([{"title":"Verify"}]);
        edit(&store, None, add.clone()).unwrap();
        edit(&store, Some(&a), add.clone()).unwrap();
        edit(&store, Some(&b), add.clone()).unwrap();
        edit(&store, None, add.clone()).unwrap();
        let list = edit(&store, Some(&a), add.clone()).unwrap();
        assert_eq!(list.len(), 3);
        let a_id = &list[1].id;
        let renamed = Goal {
            title: "Should roll back".into(),
            ..b.clone()
        };
        for outside in [&list[0].id, a_id] {
            assert!(
                edit(
                    &store,
                    Some(&renamed),
                    json!([{"id":outside, "title":"Wrong"}])
                )
                .is_err()
            );
            assert!(
                edit(
                    &store,
                    Some(&renamed),
                    json!([{"title":"Invalid", "dependsOn":[outside]}])
                )
                .is_err()
            );
        }
        assert!(edit(&store, None, json!([{"id":a_id, "dependsOn":[list[2].id]}])).is_err());
        assert!(edit(&store, Some(&goal("alpha", "two")), add.clone()).is_err());
        edit(&store, Some(&goal("gamma", "two")), add).unwrap();
        let all = store
            .owner_goal_items("first", &["one".into(), "two".into()])
            .unwrap();
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|i| i.title == "Verify" && i.goal.is_some()));
        let one = store.owner_goal_items("first", &["one".into()]).unwrap();
        assert_eq!(one.len(), 2);
        assert_eq!(one[1].goal.as_ref().unwrap().title, "beta");
        assert!(
            store
                .owner_goal_items("other", &["one".into()])
                .unwrap()
                .is_empty()
        );
        assert!(store.owner_goal_items("first", &[]).unwrap().is_empty());
        assert!(
            store
                .goal_summary("one", "other", "alpha")
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .goal_summary("two", "first", "alpha")
                .unwrap()
                .is_none()
        );
    }

    fn header(store: &Store) -> Goal {
        store
            .goal_summary("one", "first", "alpha")
            .unwrap()
            .unwrap()
    }

    #[test]
    fn goal_progress_tracks_dependencies_pause_restart_and_internal_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("goals.sqlite");
        let store = open(&path);
        let a = goal("alpha", "one");
        let list = edit(
            &store,
            Some(&a),
            json!([{"title":"Access","status":"blocked"}]),
        )
        .unwrap();
        let first = &list[0].id;
        let tasks = edit(
            &store,
            Some(&a),
            json!([{"title":"Verify","dependsOn":[first]}]),
        )
        .unwrap();
        let second = &tasks[1].id;
        assert_eq!(tasks[1].goal.as_ref().unwrap().status, "blocked");
        assert_eq!(json!(header(&store)), json!(tasks[1].goal));
        assert!(
            store
                .set_goal_paused("one", "other", "alpha", true)
                .is_err()
        );
        assert!(
            store
                .set_goal_paused("two", "first", "alpha", true)
                .is_err()
        );
        store
            .set_goal_paused("one", "first", "alpha", true)
            .unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        assert!(edit(&store, Some(&a), json!([{"id":first,"status":"completed"}])).is_err());
        let paused = edit(&store, None, json!([{"id":first,"status":"completed"}])).unwrap();
        assert_eq!(paused[0].goal.as_ref().unwrap().status, "paused");
        assert_eq!(json!(header(&store)), json!(paused[0].goal));
        assert!(
            store
                .reserve_checklist_thread("one", "first", second, "first")
                .is_err()
        );
        store
            .set_goal_paused("one", "first", "alpha", false)
            .unwrap();
        let active = store.owner_goal_items("first", &["one".into()]).unwrap();
        let g = active[0].goal.as_ref().unwrap();
        assert_eq!((g.status.as_str(), g.completed, g.total), ("active", 1, 2));
        assert_eq!(json!(header(&store)), json!(g));
        let done = edit(&store, None, json!([{"id":second,"status":"completed"}])).unwrap();
        let completed = header(&store);
        assert_eq!(json!(completed), json!(done[0].goal));
        for task in done {
            let g = task.goal.unwrap();
            assert_eq!(
                (g.status.as_str(), g.completed, g.total),
                ("completed", 2, 2)
            );
            assert!(!g.summary.is_empty());
            assert_eq!(task.completed_day.as_deref(), Some("2026-01-02"));
        }
        edit(
            &store,
            Some(&completed),
            json!([{"id":second,"status":"pending"}]),
        )
        .unwrap();
        let reopened = header(&store);
        assert_eq!(reopened.status, "active");
        assert!(reopened.summary.is_empty());
    }
}
