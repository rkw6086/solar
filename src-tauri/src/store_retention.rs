use super::{Store, private_connection};
use crate::model::Conversation;
#[cfg(any(feature = "desktop", test))]
use crate::{model::Task, store::query_document};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

const OLD_ROUTINE: &str = "kind='conversations'
    AND COALESCE(json_extract(data,'$.mainThread'),0)=0
    AND (json_extract(data,'$.routineRun')=1 OR json_type(data,'$.routineId')='text')
    AND julianday(json_extract(data,'$.createdAt')) <= julianday(?1)
    AND (json_extract(data,'$.renamedAt') IS NULL OR
         julianday(json_extract(data,'$.renamedAt')) <= julianday(?1))";

impl Store {
    #[cfg(any(feature = "desktop", test))]
    pub(crate) fn delete_team_threads(
        &self,
        team_id: &str,
        task_is_active: impl Fn(&str) -> bool,
        clear_files: impl FnOnce(&[String]) -> Result<(), String>,
    ) -> Result<Vec<String>, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let state = &mut *state;
        let main = state
            .main
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let row = query_document(&main, "conversations", team_id)?.ok_or("Team chat not found")?;
        let team: Conversation = serde_json::from_str(&row.data).map_err(|e| e.to_string())?;
        if !team.is_team() {
            return Err("Only a Team chat can be deleted here.".into());
        }
        let rows: Vec<String> = main
            .prepare("WITH RECURSIVE related(id) AS (
                SELECT ?1 UNION
                SELECT c.id FROM documents c JOIN related r
                ON json_extract(c.data,'$.parentConversationId')=r.id WHERE c.kind='conversations'
              ) SELECT data FROM documents WHERE kind='conversations' AND id IN (SELECT id FROM related)")
            .and_then(|mut statement| statement.query_map([team_id], |row| row.get(0))?.collect())
            .map_err(|e| e.to_string())?;
        let mut threads = Vec::new();
        let mut owners = std::collections::BTreeSet::new();
        let mut task_query = main
            .prepare("SELECT data FROM documents WHERE kind='tasks' AND json_extract(data,'$.conversationId')=?1")
            .map_err(|e| e.to_string())?;
        for row in rows {
            let thread: Conversation = serde_json::from_str(&row).map_err(|e| e.to_string())?;
            owners.extend(thread.sprite_ids);
            let tasks: Vec<String> = task_query
                .query_map([&thread.id], |row| row.get(0))
                .and_then(|rows| rows.collect())
                .map_err(|e| e.to_string())?;
            let mut task_ids = Vec::new();
            for data in tasks {
                let task: Task = serde_json::from_str(&data).map_err(|e| e.to_string())?;
                if task_is_active(&task.id)
                    || !matches!(
                        task.status.as_str(),
                        "completed" | "failed" | "cancelled" | "interrupted"
                    )
                {
                    return Err(
                        "Stop or finish the Team’s active work before deleting the chat.".into(),
                    );
                }
                owners.insert(task.sprite_id);
                task_ids.push(task.id);
            }
            threads.push((thread.id, task_ids));
        }
        drop(task_query);

        // Former members can still own private context for a deleted Team's threads.
        if let Some(profile) = &state.profile {
            for sprite in &owners {
                if profile.locations().contains_key(sprite) {
                    private_connection(profile, &mut state.orbit_dbs, sprite)?;
                }
            }
        }
        let owners: Vec<String> = owners.into_iter().collect();
        let mut private = Vec::new();
        for (sprite, db) in &mut state.orbit_dbs {
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
            for (id, tasks) in &threads {
                remove_transcript(
                    &tx,
                    id,
                    std::slice::from_ref(sprite),
                    tasks.iter().map(String::as_str),
                )?;
            }
            private.push(tx);
        }
        for (id, tasks) in &threads {
            remove_transcript(&main, id, &owners, tasks.iter().map(String::as_str))?;
            remove_thread_documents(&main, id)?;
            for task in tasks {
                main.execute(
                    "DELETE FROM documents WHERE kind='stop_requests' AND id=?1",
                    [task],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        let ids: Vec<String> = threads.into_iter().map(|(id, _)| id).collect();
        clear_files(&ids)?;
        // Keep Team metadata until cleanup has succeeded so an interrupted deletion can be retried.
        for tx in private {
            tx.commit().map_err(|e| e.to_string())?;
        }
        main.commit().map_err(|e| e.to_string())?;
        Ok(ids)
    }

    pub(crate) fn old_routine_thread_ids(&self, cutoff: &str) -> Result<Vec<String>, String> {
        let state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let sql = format!("SELECT id FROM documents WHERE {OLD_ROUTINE}");
        let mut statement = state.main.prepare(&sql).map_err(|e| e.to_string())?;
        statement
            .query_map([cutoff], |r| r.get(0))
            .and_then(|rows| rows.collect())
            .map_err(|e| e.to_string())
    }

    pub(crate) fn prune_routine_thread(
        &self,
        id: &str,
        cutoff: &str,
        task_is_active: impl Fn(&str) -> bool,
        clear_files: impl FnOnce() -> Result<(), String>,
    ) -> Result<bool, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let state = &mut *state;
        // A new send or a concurrent rename may have happened after enumeration.
        let main = state
            .main
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let sql = format!("SELECT data FROM documents WHERE id=?2 AND {OLD_ROUTINE}");
        let Some(chat) = main
            .query_row(&sql, params![cutoff, id], |r| r.get::<_, String>(0))
            .optional()
            .map_err(|e| e.to_string())?
        else {
            return Ok(false);
        };
        let chat: Conversation = serde_json::from_str(&chat).map_err(|e| e.to_string())?;

        let tasks: Vec<(String, bool)> = main
            .prepare(
                "SELECT id, COALESCE(
                json_extract(data,'$.status') IN ('completed','failed','cancelled','interrupted')
                AND julianday(updated_at) <= julianday(?2)
                AND julianday(json_extract(data,'$.createdAt')) <= julianday(?2), 0)
             FROM documents WHERE kind='tasks' AND json_extract(data,'$.conversationId')=?1",
            )
            .and_then(|mut s| {
                s.query_map(params![id, cutoff], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect()
            })
            .map_err(|e| e.to_string())?;
        if tasks
            .iter()
            .any(|(task, expired)| !*expired || task_is_active(task))
            || has_remaining_activity(&main, id, cutoff)?
            || has_active_child_task(&main, id, task_is_active)?
        {
            return Ok(false);
        }
        // Group transcript data lives in the main DB. Each participant can also
        // own a private model context and journal. Check all of them before deleting.
        if let Some(profile) = &state.profile {
            for sprite in &chat.sprite_ids {
                if profile.locations().contains_key(sprite) {
                    private_connection(profile, &mut state.orbit_dbs, sprite)?;
                }
            }
        }
        let mut private = Vec::new();
        for (sprite, db) in &mut state.orbit_dbs {
            if chat.sprite_ids.contains(sprite) {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(|e| e.to_string())?;
                if has_remaining_activity(&tx, id, cutoff)? {
                    return Ok(false);
                }
                private.push((sprite, tx));
            }
        }
        let task_ids = || tasks.iter().map(|(task, _)| task.as_str());
        for (sprite, tx) in &private {
            remove_transcript(tx, id, std::slice::from_ref(*sprite), task_ids())?;
        }
        // Commit the thread record last: cleanup can be retried after an I/O
        // failure without leaving unreachable attachments or private records.
        remove_transcript(&main, id, &chat.sprite_ids, task_ids())?;
        remove_thread_documents(&main, id)?;
        clear_files()?;
        for (_, tx) in private {
            tx.commit().map_err(|e| e.to_string())?;
        }
        main.commit().map_err(|e| e.to_string())?;
        Ok(true)
    }
}

fn has_active_child_task(
    db: &Connection,
    id: &str,
    task_is_active: impl Fn(&str) -> bool,
) -> Result<bool, String> {
    // Delegated threads remain independently usable. Keep their parent and
    // its links while work is in flight, including when a child was reopened.
    let mut statement = db.prepare(
        "WITH RECURSIVE descendants(id) AS (
            SELECT id FROM documents WHERE kind='conversations' AND json_extract(data,'$.parentConversationId')=?1
            UNION
            SELECT d.id FROM descendants c JOIN documents d
            ON d.kind='conversations' AND json_extract(d.data,'$.parentConversationId')=c.id)
         SELECT id, COALESCE(json_extract(data,'$.status') IN ('completed','failed','cancelled','interrupted'),0)
           FROM documents WHERE kind='tasks' AND json_extract(data,'$.conversationId') IN (SELECT id FROM descendants)"
    ).map_err(|e| e.to_string())?;
    let rows = statement
        .query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)))
        .map_err(|e| e.to_string())?;
    for row in rows {
        let (task_id, finished) = row.map_err(|e| e.to_string())?;
        if !finished || task_is_active(&task_id) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn has_remaining_activity(db: &Connection, id: &str, cutoff: &str) -> Result<bool, String> {
    // Invalid timestamps conservatively keep their thread. The existing
    // (conversation_id, created_at) index covers this check without loading bodies.
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM thread_checklists WHERE conversation_id=?1 AND status!='completed')
            OR EXISTS(SELECT 1 FROM messages WHERE conversation_id=?1
            AND NOT COALESCE(julianday(created_at) <= julianday(?2), 0))",
        params![id, cutoff],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

fn remove_transcript<'a>(
    db: &Connection,
    id: &str,
    members: &[String],
    tasks: impl Iterator<Item = &'a str>,
) -> Result<(), String> {
    for statement in [
        "DELETE FROM messages WHERE conversation_id=?1",
        "DELETE FROM model_inputs WHERE conversation_id=?1",
        "DELETE FROM model_contexts WHERE conversation_id=?1",
        "DELETE FROM thread_checklists WHERE conversation_id=?1",
        "DELETE FROM task_goals WHERE conversation_id=?1",
        "DELETE FROM documents WHERE kind='task_jobs' AND json_extract(data,'$.conversationId')=?1",
        "UPDATE thread_checklists SET thread_id=NULL,assigned_sprite_id=NULL WHERE thread_id=?1",
    ] {
        db.execute(statement, [id]).map_err(|e| e.to_string())?;
    }
    for sprite in members {
        db.execute("DELETE FROM documents WHERE kind IN ('history','history_origin','last_user') AND id=?1",
            [format!("{id}_{sprite}")]).map_err(|e| e.to_string())?;
    }
    for task in tasks {
        db.execute("DELETE FROM documents WHERE kind='runs' AND id=?1", [task])
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn remove_thread_documents(db: &Connection, id: &str) -> Result<(), String> {
    db.execute(
        "DELETE FROM documents WHERE kind='tasks' AND json_extract(data,'$.conversationId')=?1",
        [id],
    )
    .map_err(|e| e.to_string())?;
    db.execute(
        "DELETE FROM documents WHERE (kind='conversations' AND id=?1)
         OR (kind='task_goal_focus' AND (id=?1 OR json_extract(data,'$.origin')=?1))",
        [id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{
        engine::Engine,
        model::{AttentionItem, Conversation, Message, Routine, Settings, Task},
        test_support,
    };
    use chrono::{Duration, Utc};
    use rusqlite::params;
    use serde_json::json;
    use std::fs;

    fn hours_ago(hours: i64) -> String {
        (Utc::now() - Duration::hours(hours)).to_rfc3339()
    }

    fn seed_chat(engine: &Engine, id: &str, routine: bool, group: bool) {
        let members = if group {
            vec!["assistant", "second"]
        } else {
            vec!["assistant"]
        };
        engine
            .store
            .put(
                "conversations",
                id,
                &json!({
                    "id":id,"title":id,"spriteIds":members,"leadSpriteId":"assistant",
                    "projectId":null,"createdAt":hours_ago(96),"routineRun":routine,
                    "routineId":routine.then_some("daily")
                }),
            )
            .unwrap();
    }

    fn seed_message(engine: &Engine, id: &str, hours: i64) {
        engine
            .store
            .save_user_input(&Message {
                id: format!("input-{id}"),
                conversation_id: id.into(),
                sprite_id: None,
                role: "user".into(),
                content: "Check the project.".into(),
                created_at: hours_ago(hours),
                attachments: vec![],
                tool_activity: None,
                task_id: None,
            })
            .unwrap();
    }

    fn seed_task(engine: &Engine, id: &str, status: &str, last_updated_hours: i64) {
        let task_id = format!("task-{id}");
        engine
            .store
            .put(
                "tasks",
                &task_id,
                &Task {
                    id: task_id.clone(),
                    conversation_id: id.into(),
                    sprite_id: "assistant".into(),
                    status: status.into(),
                    summary: "".into(),
                    error: None,
                    created_at: hours_ago(96),
                    user_message_id: None,
                    can_resume: false,
                    resumed_from_task_id: None,
                    automatic_resume: false,
                },
            )
            .unwrap();
        engine
            .store
            .0
            .lock()
            .unwrap()
            .main
            .execute(
                "UPDATE documents SET updated_at=?1 WHERE kind='tasks' AND id=?2",
                params![hours_ago(last_updated_hours), task_id],
            )
            .unwrap();
    }

    fn exists(engine: &Engine, id: &str) -> bool {
        engine
            .store
            .get::<Conversation>("conversations", id)
            .unwrap()
            .is_some()
    }

    #[test]
    fn delete_team_chat_removes_its_threads_without_affecting_other_chats() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        test_support::add_assistant(&engine);
        let mut second = engine.orbit("assistant").unwrap();
        second.id = "second".into();
        second.name = "Second".into();
        engine.save_orbit(second).unwrap();
        for (id, group) in [("team", true), ("delegated", false), ("private", false)] {
            seed_chat(&engine, id, false, group);
            seed_message(&engine, id, 1);
            let attachments = root.path().join("attachments").join(id);
            fs::create_dir_all(&attachments).unwrap();
            fs::write(attachments.join("sample"), "attached file").unwrap();
        }
        let mut child = engine
            .store
            .get::<Conversation>("conversations", "delegated")
            .unwrap()
            .unwrap();
        child.parent_conversation_id = Some("team".into());
        engine
            .store
            .put("conversations", &child.id, &child)
            .unwrap();
        seed_task(&engine, "delegated", "running", 1);
        assert!(
            engine
                .delete_team_chat("team")
                .unwrap_err()
                .contains("active work")
        );
        assert!(exists(&engine, "team") && exists(&engine, "delegated"));
        assert!(root.path().join("attachments/team/sample").is_file());
        assert!(engine.delete_team_chat("private").is_err());

        seed_task(&engine, "delegated", "cancelled", 1);
        engine
            .store
            .put("stop_requests", "task-delegated", &true)
            .unwrap();
        engine
            .request_attention(crate::model::AttentionItem {
                id: "team-done".into(),
                sprite_id: "assistant".into(),
                task_id: "task-delegated".into(),
                conversation_id: "team".into(),
                kind: "message".into(),
                title: "Team finished".into(),
                created_at: hours_ago(1),
            })
            .unwrap();
        engine.delete_team_chat("team").unwrap();
        for id in ["team", "delegated"] {
            assert!(!exists(&engine, id));
            assert!(!root.path().join("attachments").join(id).exists());
            assert!(engine.store.messages(id).unwrap().is_empty());
        }
        assert!(
            engine
                .store
                .get::<Task>("tasks", "task-delegated")
                .unwrap()
                .is_none()
        );
        assert!(
            engine
                .store
                .get::<bool>("stop_requests", "task-delegated")
                .unwrap()
                .is_none()
        );
        assert!(engine.attention_items().unwrap().is_empty());
        let deleted_private_messages: usize = engine
            .store
            .0
            .lock()
            .unwrap()
            .connection(Some("assistant"))
            .unwrap()
            .query_row(
                "SELECT count(*) FROM messages WHERE conversation_id='delegated'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(deleted_private_messages, 0);
        assert!(exists(&engine, "private"));
        assert_eq!(engine.store.messages("private").unwrap().len(), 1);
        assert!(root.path().join("attachments/private/sample").is_file());
        assert!(engine.orbit("assistant").is_ok() && engine.orbit("second").is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn scheduler_expires_old_history_without_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        test_support::add_assistant(&engine);
        seed_chat(&engine, "old-while-open", true, false);
        let mut events = engine.subscribe();
        engine.start_routines().unwrap();
        tokio::task::yield_now().await;
        assert!(exists(&engine, "old-while-open"));
        tokio::time::advance(std::time::Duration::from_secs(3600)).await;
        tokio::time::resume();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while exists(&engine, "old-while-open") {
                events.recv().await.unwrap();
            }
        })
        .await
        .expect("hourly cleanup did not run");
    }

    #[test]
    fn reading_old_lists_keeps_history_and_respects_priorities() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        test_support::add_assistant(&engine);
        seed_chat(&engine, "dm", false, false);
        engine.store.0.lock().unwrap().connection(Some("assistant")).unwrap().execute(
            "INSERT INTO thread_checklists(id,conversation_id,sprite_id,title,status,created_at,created_day,completed_day)
             VALUES('due','dm','assistant','Open item','pending','2025-05-05T22:00:00Z','2025-05-05',NULL),
                   ('done','dm','assistant','Earlier item','completed','2025-05-05T21:00:00Z','2025-05-05','2025-05-05')",
            [],
        ).unwrap();
        let (items, changed) = engine.store.visible_checklist("dm", "2025-05-06").unwrap();
        assert!(!changed);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].completed_day.as_deref(), Some("2025-05-05"));
        assert_eq!(items[1].priority, "normal");
        assert!(!items[1].carryover);
    }

    #[cfg(unix)]
    #[test]
    fn unsafe_attachment_directory_preserves_its_thread_and_can_retry() {
        let root = tempfile::tempdir().unwrap();
        let unrelated = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        test_support::add_assistant(&engine);
        seed_chat(&engine, "retry", true, false);
        seed_message(&engine, "retry", 96);
        seed_chat(&engine, "other-expired", true, false);
        let attachments = root.path().join("attachments");
        fs::create_dir_all(&attachments).unwrap();
        fs::write(unrelated.path().join("keep"), "unrelated").unwrap();
        let link = attachments.join("retry");
        std::os::unix::fs::symlink(unrelated.path(), &link).unwrap();

        assert!(engine.prune_routine_threads().is_err());
        assert!(exists(&engine, "retry"));
        assert_eq!(engine.messages("retry").unwrap().len(), 1);
        assert!(!exists(&engine, "other-expired"));
        fs::remove_file(link).unwrap();
        engine.prune_routine_threads().unwrap();
        assert!(!exists(&engine, "retry"));
        assert_eq!(
            fs::read_to_string(unrelated.path().join("keep")).unwrap(),
            "unrelated"
        );
    }

    #[test]
    fn unfinished_checklist_items_protect_a_stale_routine_until_they_are_resolved() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        test_support::add_assistant(&engine);
        for status in ["pending", "in_progress", "blocked"] {
            seed_chat(&engine, status, true, false);
            engine
                .execute_checklist(
                    status,
                    "assistant",
                    &json!({"steps":[{"title":"Open work","status":status}]}),
                )
                .unwrap();
        }
        engine.prune_routine_threads().unwrap();
        for status in ["pending", "in_progress", "blocked"] {
            assert!(exists(&engine, status));
            let items = engine.get_thread_tasks(status).unwrap();
            assert_eq!(items.len(), 1);
            engine
                .execute_checklist(
                    status,
                    "assistant",
                    &json!({"steps":[{"id":items[0].id,"status":"completed"}]}),
                )
                .unwrap();
        }
        engine.prune_routine_threads().unwrap();
        for id in ["pending", "in_progress", "blocked"] {
            assert!(!exists(&engine, id));
        }
    }

    #[test]
    fn keeps_active_or_recent_threads_and_purges_only_expired_routine_data() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        test_support::add_assistant(&engine);
        let mut second = engine.orbit("assistant").unwrap();
        second.id = "second".into();
        second.name = "Second".into();
        engine.save_orbit(second).unwrap();
        engine
            .save_routine(Routine {
                id: "daily".into(),
                title: "Daily".into(),
                sprite_id: "assistant".into(),
                prompt: "Summarize the project".into(),
                trigger: "cron".into(),
                cron: "0 12 * * *".into(),
                interval_minutes: 0,
                enabled: false,
                project_id: None,
                last_run_at: None,
                observed_signature: None,
            })
            .unwrap();
        for id in [
            "private-old",
            "group-old",
            "private-fresh",
            "group-fresh",
            "recent-task",
            "renamed",
            "child-active-parent",
            "queued",
            "running",
            "waiting",
            "active",
            "dm",
            "group",
        ] {
            seed_chat(
                &engine,
                id,
                !matches!(id, "dm" | "group"),
                id.starts_with("group"),
            );
            seed_message(&engine, id, if id.ends_with("fresh") { 1 } else { 90 });
            let status = match id {
                "queued" | "running" | "waiting" => id,
                _ => "completed",
            };
            seed_task(
                &engine,
                id,
                status,
                if id == "recent-task" { 2 } else { 84 },
            );
        }
        engine.rename_thread("renamed", "Keep reviewing").unwrap();
        seed_chat(&engine, "sub-thread", false, false);
        engine.store.0.lock().unwrap().main.execute(
            "UPDATE documents SET data=json_set(data,'$.parentConversationId','child-active-parent') WHERE kind='conversations' AND id='sub-thread'",
            [],
        ).unwrap();
        seed_task(&engine, "sub-thread", "running", 84);
        engine
            .active
            .lock()
            .unwrap()
            .insert("task-active".into(), Default::default());
        let attachment_root = root.path().join("attachments");
        for id in ["private-old", "group-old", "dm"] {
            engine
                .store
                .put(
                    "task_goal_focus",
                    id,
                    &json!({
                        "id":format!("goal-{id}-assistant"),"sprite":"assistant","origin":id
                    }),
                )
                .unwrap();
            fs::create_dir_all(attachment_root.join(id)).unwrap();
            fs::write(attachment_root.join(id).join("sample"), "payload").unwrap();
            engine
                .store
                .put("runs", &format!("task-{id}"), &json!({}))
                .unwrap();
            let mut state = engine.store.0.lock().unwrap();
            let members: &[&str] = if id == "group-old" {
                &["assistant", "second"]
            } else {
                &["assistant"]
            };
            for sprite in members {
                let db = state.connection(Some(sprite)).unwrap();
                db.execute("INSERT INTO model_contexts(conversation_id,sprite_id,messages,summary,summary_version) VALUES(?1,?2,'[]','remember','1')",
                    params![id,sprite]).unwrap();
                db.execute("INSERT INTO thread_checklists(id,conversation_id,sprite_id,title,status,created_at,created_day)
                    VALUES(?1,?2,?3,'Check project','completed',?4,'2026-01-01')",
                    params![format!("check-{id}-{sprite}"), id,sprite,hours_ago(96)]).unwrap();
                db.execute("INSERT INTO task_goals(id,conversation_id,sprite_id,title,objective,success_criteria,priority,summary,created_at,updated_at)
                    VALUES(?1,?2,?3,'Goal','','','normal','',?4,?4)",
                    params![format!("goal-{id}-{sprite}"), id,sprite,hours_ago(96)]).unwrap();
                db.execute(
                    "INSERT INTO task_goal_items(item_id,goal_id) VALUES(?1,?2)",
                    params![
                        format!("check-{id}-{sprite}"),
                        format!("goal-{id}-{sprite}")
                    ],
                )
                .unwrap();
                db.execute("INSERT INTO documents(kind,id,data,updated_at) VALUES('last_user',?1,'null',?2)",
                    params![format!("{id}_{sprite}"),hours_ago(96)]).unwrap();
            }
        }
        engine.store.0.lock().unwrap().connection(Some("assistant")).unwrap().execute(
            "UPDATE thread_checklists SET thread_id='private-old',assigned_sprite_id='assistant' WHERE conversation_id='dm'", [],
        ).unwrap();
        engine
            .request_attention(AttentionItem {
                id: "old-notice".into(),
                task_id: "task-private-old".into(),
                sprite_id: "assistant".into(),
                conversation_id: "private-old".into(),
                kind: "message".into(),
                title: "Done".into(),
                created_at: hours_ago(84),
            })
            .unwrap();
        engine.prune_routine_threads().unwrap();
        for id in [
            "private-fresh",
            "group-fresh",
            "recent-task",
            "renamed",
            "child-active-parent",
            "queued",
            "running",
            "waiting",
            "active",
            "dm",
            "group",
        ] {
            assert!(exists(&engine, id), "{id} should be preserved");
            assert_eq!(engine.messages(id).unwrap().len(), 1);
        }
        assert!(
            engine
                .store
                .get::<Routine>("routines", "daily")
                .unwrap()
                .is_some()
        );
        assert!(engine.attention_items().unwrap().is_empty());
        assert!(attachment_root.join("dm/sample").exists());
        let state = engine.store.0.lock().unwrap();
        for db in std::iter::once(&state.main).chain(state.orbit_dbs.values()) {
            for id in ["private-old", "group-old"] {
                assert!(!attachment_root.join(id).exists());
                for table in [
                    "messages",
                    "model_inputs",
                    "model_contexts",
                    "thread_checklists",
                    "task_goals",
                ] {
                    let query = format!("SELECT COUNT(*) FROM {table} WHERE conversation_id=?1");
                    assert_eq!(
                        db.query_row(&query, [id], |r| r.get::<_, i64>(0)).unwrap(),
                        0,
                        "{table} retained {id}"
                    );
                }
                assert_eq!(
                    db.query_row(
                        "SELECT COUNT(*) FROM task_goal_items WHERE goal_id LIKE ?1",
                        [format!("goal-{id}-%")],
                        |r| r.get::<_, i64>(0)
                    )
                    .unwrap(),
                    0
                );
                let count: i64 = db
                    .query_row(
                        "SELECT COUNT(*) FROM documents WHERE id IN (?1,?2,?3,?4)",
                        params![
                            id,
                            format!("task-{id}"),
                            format!("{id}_assistant"),
                            format!("{id}_second")
                        ],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(count, 0, "retained documents for {id}");
            }
        }
        let private = &state.orbit_dbs["assistant"];
        let link: (Option<String>, Option<String>) = private.query_row(
            "SELECT thread_id,assigned_sprite_id FROM thread_checklists WHERE conversation_id='dm'",
            [], |r| Ok((r.get(0)?, r.get(1)?))
        ).unwrap();
        assert_eq!(link, (None, None));
        assert_eq!(
            private
                .query_row(
                    "SELECT summary FROM model_contexts WHERE conversation_id='dm'",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
            "remember"
        );
    }

    #[test]
    fn defaults_to_72_hours_persists_never_and_expires_on_startup_and_settings_change() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        test_support::add_assistant(&engine);
        assert_eq!(
            serde_json::from_value::<Settings>(json!({}))
                .unwrap()
                .routine_thread_retention_hours,
            72
        );
        assert_eq!(
            engine.settings().unwrap().routine_thread_retention_hours,
            72
        );
        seed_chat(&engine, "startup-old", true, false);
        drop(engine);
        let engine = Engine::open(root.path().into()).unwrap();
        assert!(!exists(&engine, "startup-old"));
        let mut settings = engine.settings().unwrap();
        settings.routine_thread_retention_hours = 0;
        engine.save_settings(settings).unwrap();
        seed_chat(&engine, "kept-forever", true, false);
        engine.prune_routine_threads().unwrap();
        drop(engine);
        let engine = Engine::open(root.path().into()).unwrap();
        let mut settings = engine.settings().unwrap();
        assert_eq!(settings.routine_thread_retention_hours, 0);
        assert!(exists(&engine, "kept-forever"));
        settings.routine_thread_retention_hours = 24;
        engine.save_settings(settings).unwrap();
        assert!(!exists(&engine, "kept-forever"));
        drop(engine);
        assert_eq!(
            Engine::open(root.path().into())
                .unwrap()
                .settings()
                .unwrap()
                .routine_thread_retention_hours,
            24
        );
    }
}
