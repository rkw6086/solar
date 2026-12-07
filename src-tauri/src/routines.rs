use crate::{
    engine::{Engine, background_runtime, validate_id},
    model::{Conversation, Orbit, Routine, Task, now},
};
use chrono::{Local, Utc};
use std::str::FromStr;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime},
};

/// Five-field local-time cron; after sleep, coalesce missed runs into one run.
pub(crate) fn parse_cron(value: &str) -> Result<croner::Cron, String> {
    if value.split_whitespace().count() != 5 || value.len() > 256 {
        return Err("Use a five-part cron schedule: minute hour day month weekday".into());
    }
    croner::Cron::from_str(value).map_err(|error| format!("Invalid schedule: {error}"))
}
fn cron_due(
    value: &str,
    last_run: Option<&str>,
    now: chrono::DateTime<Utc>,
) -> Result<bool, String> {
    let cron = parse_cron(value)?;
    let Some(last) = last_run.and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok()) else {
        return Ok(false);
    };
    let next = cron
        .find_next_occurrence(&last.with_timezone(&Local), false)
        .map_err(|error| format!("Cannot calculate next scheduled run: {error}"))?;
    Ok(next.with_timezone(&Utc) <= now)
}

impl Engine {
    pub(crate) fn rollover_daily_checklists(&self, today: chrono::NaiveDate) -> Result<(), String> {
        let _operation = self
            .reset_operations
            .try_read()
            .map_err(|_| "Solar is busy")?;
        self.ensure_running()?;
        if self.store.rollover_checklists(&today.to_string())? {
            self.changed();
        }
        Ok(())
    }

    pub(crate) fn prune_routine_threads(&self) -> Result<(), String> {
        let _settings = self
            .settings_write
            .lock()
            .map_err(|_| "Settings are unavailable")?;
        self.apply_routine_retention(self.settings()?.routine_thread_retention_hours)
    }

    /// Called with settings_write held so switching to Never cannot race a sweep.
    pub(crate) fn apply_routine_retention(&self, hours: u32) -> Result<(), String> {
        if hours == 0 || self.ensure_running().is_err() {
            return Ok(());
        }
        let Some(cutoff) = Utc::now().checked_sub_signed(chrono::Duration::hours(hours.into()))
        else {
            return Ok(());
        };
        let cutoff = cutoff.to_rfc3339();
        let candidates = self.store.old_routine_thread_ids(&cutoff)?;
        let mut changed = false;
        let mut failure = None;
        for id in candidates {
            let Ok(_operation) = self.reset_operations.try_read() else {
                break;
            };
            if self.ensure_running().is_err() {
                break;
            }
            let result = (|| {
                // Sends take these locks in the same order. Once either a user
                // message or a task is accepted it participates in the age check.
                let active = self.active.lock().map_err(|_| "Task lock unavailable")?;
                let _attachments = self
                    .attachment_write
                    .lock()
                    .map_err(|_| "Attachment storage is busy")?;
                self.store.prune_routine_thread(
                    &id,
                    &cutoff,
                    |task| active.contains_key(task),
                    || self.remove_thread_attachment_directory(&id),
                )
            })();
            match result {
                Ok(true) => {
                    changed = true;
                    self.clear_thread_attention(&id);
                }
                Ok(false) => {}
                Err(error) => {
                    failure.get_or_insert_with(|| {
                        format!("Couldn't clean up routine thread {id}: {error}")
                    });
                }
            }
        }
        if changed {
            self.changed();
        }
        failure.map_or(Ok(()), Err)
    }

    pub(crate) fn link_legacy_routine_threads(&self) -> Result<(), String> {
        const MARKER: &str = "routine_thread_ids_v1";
        if self.store.get::<bool>("meta", MARKER)? == Some(true) {
            return Ok(());
        }
        let legacy: Vec<_> = self
            .store
            .list::<Conversation>("conversations")?
            .into_iter()
            .filter(|chat| {
                !chat.is_routine()
                    && !chat.main_thread
                    && chat.parent_conversation_id.is_none()
                    && chat.sprite_ids.len() == 1
                    && chat.title.starts_with("Routine · ")
            })
            .collect();
        let mut updates = Vec::new();
        if !legacy.is_empty() {
            let mut definitions = HashMap::new();
            let mut launches = HashMap::new();
            let mut index_definition = |routine: Routine| {
                for title in [
                    routine_thread_title(&routine),
                    format!(
                        "Routine · {}",
                        routine.prompt.chars().take(45).collect::<String>()
                    ),
                ] {
                    let key = (
                        routine.sprite_id.clone(),
                        routine.project_id.clone(),
                        title,
                        routine.prompt.clone(),
                    );
                    definitions
                        .entry(key)
                        .or_insert_with(HashSet::new)
                        .insert(routine.id.clone());
                }
            };
            for routine in self.store.list("routines")? {
                index_definition(routine);
            }
            // Older versions recorded the routine ID on successful tool calls. A run
            // receipt names its exact thread; create/update receipts preserve earlier
            // instructions and titles even after the user changes a routine.
            let owners = legacy
                .iter()
                .map(|chat| chat.sprite_ids[0].as_str())
                .collect();
            self.store
                .visit_routine_receipts(&owners, |owner, tool, output| {
                    if tool == "routine_run" {
                        if let (Some(chat), Some(id)) = (
                            output["conversationId"].as_str(),
                            output["routineId"].as_str(),
                        ) {
                            launches
                                .entry((owner, chat.to_owned()))
                                .or_insert_with(HashSet::new)
                                .insert(id.to_owned());
                        }
                    } else if let Ok(routine) = serde_json::from_value::<Routine>(output)
                        && routine.sprite_id == owner
                    {
                        index_definition(routine);
                    }
                })?;
            for mut chat in legacy {
                let owner = &chat.sprite_ids[0];
                let mut candidates = launches.get(&(owner.clone(), chat.id.clone()));
                if candidates.is_none()
                    && self.store.get::<Orbit>("orbits", owner)?.is_some()
                    && let Some(prompt) = self.store.first_message_text(&chat.id)?
                {
                    candidates = definitions.get(&(
                        owner.clone(),
                        chat.project_id.clone(),
                        chat.title.clone(),
                        prompt,
                    ));
                }
                chat.routine_run = true;
                if let Some(ids) = candidates
                    && ids.len() == 1
                {
                    chat.routine_id = ids.iter().next().cloned();
                }
                let value = serde_json::to_value(&chat).map_err(|e| e.to_string())?;
                updates.push(("conversations", chat.id, value));
            }
        }
        updates.push(("meta", MARKER.to_owned(), true.into()));
        self.store.put_batch(updates)
    }

    pub fn start_routines(self: &Arc<Self>) -> Result<(), String> {
        let runtime = background_runtime()?;
        let engine = Arc::downgrade(self);
        runtime.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(3600)).await;
                let Some(engine) = engine.upgrade() else {
                    break;
                };
                let _ = tokio::task::spawn_blocking(move || {
                    if let Err(error) = engine.prune_routine_threads() {
                        eprintln!("Solar routine history cleanup: {error}");
                    }
                })
                .await;
            }
        });
        let engine = Arc::downgrade(self);
        runtime.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut checklist_day = None;
            loop {
                interval.tick().await;
                let Some(engine) = engine.upgrade() else {
                    break;
                };
                let today = Local::now().date_naive();
                if checklist_day != Some(today) && engine.ensure_running().is_ok() {
                    let checker = Arc::clone(&engine);
                    match tokio::task::spawn_blocking(move || {
                        checker.rollover_daily_checklists(today)
                    })
                    .await
                    {
                        Ok(Ok(())) => checklist_day = Some(today),
                        Ok(Err(error)) => eprintln!("Solar daily task rollover: {error}"),
                        Err(error) => eprintln!("Solar daily task rollover interrupted: {error}"),
                    }
                }
                if let Err(error) = engine.tick_routines() {
                    eprintln!("Solar routine scheduler: {error}");
                }
            }
        });
        let engine = Arc::downgrade(self);
        runtime.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(2));
            loop {
                interval.tick().await;
                let Some(engine) = engine.upgrade() else {
                    break;
                };
                // Update/reset installation holds the writer until its native
                // processes are quiesced. Do not restart a helper underneath it.
                let Ok(_operation) = engine.reset_operations.try_read() else {
                    continue;
                };
                if engine.ensure_running().is_err() {
                    continue;
                }
                let has_sharing = engine
                    .sharing
                    .lock()
                    .map(|s| !s.is_empty())
                    .unwrap_or(false);
                if !has_sharing {
                    continue;
                }
                let context = solar_tools::ToolContext {
                    local_access: solar_tools::LocalAccess::UserAccount,
                    sprite_id: String::new(),
                    data_directory: engine.data_dir.clone(),
                    workspace: engine.data_dir.clone(),
                    allowed_roots: Vec::new(),
                    mounts: Vec::new(),
                    denied_roots: vec![],
                    allow_host_execution: false,
                    screen_share_allowed: false,
                    cancellation: Default::default(),
                    progress: None,
                };
                if let Ok(Ok(output)) = tokio::time::timeout(
                    Duration::from_secs(3),
                    engine
                        .tools
                        .execute("native_permissions", serde_json::json!({}), &context),
                )
                .await
                    && serde_json::from_str::<serde_json::Value>(&output.content)
                        .ok()
                        .and_then(|v| v["sharing"].as_bool())
                        == Some(false)
                {
                    if let Ok(mut sharing) = engine.sharing.lock() {
                        sharing.clear();
                    }
                    engine.changed();
                }
            }
        });
        Ok(())
    }

    fn tick_routines(self: &Arc<Self>) -> Result<(), String> {
        if self.ensure_running().is_err() {
            return Ok(());
        }
        for routine in self.store.list::<Routine>("routines")? {
            if self.ensure_running().is_err() {
                break;
            }
            if let Err(error) = self.tick_routine(&routine.id) {
                // A removed project or Orbit must not prevent other routines
                // from being checked during this scheduler tick.
                eprintln!("Solar routine {}: {error}", routine.id);
            }
        }
        Ok(())
    }

    fn tick_routine(self: &Arc<Self>, routine_id: &str) -> Result<(), String> {
        let _write = self
            .routine_write
            .lock()
            .map_err(|_| "Routine storage unavailable")?;
        let Some(mut routine) = self.store.get::<Routine>("routines", routine_id)? else {
            return Ok(());
        };
        if !routine.enabled || routine.trigger == "completion" {
            return Ok(());
        }
        if !self.orbit(&routine.sprite_id)?.enabled {
            return Ok(());
        }
        self.validate_routine_target(&routine)?;
        let busy = self.store.list::<Task>("tasks")?.iter().any(|task| {
            task.sprite_id == routine.sprite_id
                && ["queued", "running", "waiting"].contains(&task.status.as_str())
        });
        if busy {
            return Ok(());
        }
        let due = if routine.trigger == "folder" {
            let project = self.project(
                routine
                    .project_id
                    .as_deref()
                    .ok_or("Folder routine has no project")?,
            )?;
            let directory = self.project_directory_for_sprite(&project, &routine.sprite_id)?;
            if project.git_url.is_some() && !directory.is_dir() {
                return Ok(());
            }
            let signature = directory_signature(&directory)?;
            let changed = routine
                .observed_signature
                .as_ref()
                .is_some_and(|previous| previous != &signature);
            if routine.observed_signature.as_ref() != Some(&signature) {
                routine.observed_signature = Some(signature);
                self.store.put("routines", &routine.id, &routine)?;
            }
            changed
        } else if routine.trigger == "cron" {
            cron_due(&routine.cron, routine.last_run_at.as_deref(), Utc::now())?
        } else if routine.trigger == "interval" {
            routine
                .last_run_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|last| {
                    Utc::now().signed_duration_since(last).num_seconds()
                        >= i64::from(routine.interval_minutes) * 60
                })
                .unwrap_or(false)
        } else {
            return Err("Unknown routine trigger".into());
        };
        if due {
            self.launch_routine_locked(routine)?;
        }
        Ok(())
    }

    pub(crate) fn trigger_completion_routines(self: &Arc<Self>, sprite_id: &str) {
        let Ok(routines) = self.store.list::<Routine>("routines") else {
            return;
        };
        for routine in routines
            .into_iter()
            .filter(|r| r.enabled && r.trigger == "completion" && r.sprite_id == sprite_id)
        {
            if let Err(error) = self.launch_routine(&routine.id, true) {
                eprintln!("Solar completion routine: {error}");
            }
        }
    }

    pub fn run_routine(self: &Arc<Self>, routine_id: &str) -> Result<Conversation, String> {
        self.run_routine_checked(routine_id, |_| Ok(()))
    }

    pub(crate) fn run_routine_checked<F>(
        self: &Arc<Self>,
        routine_id: &str,
        check: F,
    ) -> Result<Conversation, String>
    where
        F: FnOnce(&Routine) -> Result<(), String>,
    {
        self.launch_routine_checked(routine_id, false, check)
    }

    fn launch_routine(
        self: &Arc<Self>,
        routine_id: &str,
        scheduled: bool,
    ) -> Result<Conversation, String> {
        self.launch_routine_checked(routine_id, scheduled, |_| Ok(()))
    }

    fn launch_routine_checked<F>(
        self: &Arc<Self>,
        routine_id: &str,
        scheduled: bool,
        check: F,
    ) -> Result<Conversation, String>
    where
        F: FnOnce(&Routine) -> Result<(), String>,
    {
        validate_id(routine_id)?;
        let _write = self
            .routine_write
            .lock()
            .map_err(|_| "Routine storage unavailable")?;
        let routine = self
            .store
            .get::<Routine>("routines", routine_id)?
            .ok_or("Routine not found")?;
        check(&routine)?;
        if scheduled && !routine.enabled {
            return Err("This routine is disabled".into());
        }
        if scheduled && routine.trigger != "completion" {
            return Err("This routine no longer runs after task completion".into());
        }
        self.launch_routine_locked(routine)
    }

    fn validate_routine_target(&self, routine: &Routine) -> Result<(), String> {
        let orbit = self.orbit(&routine.sprite_id)?;
        if !orbit.enabled {
            return Err("This Sprite is disabled".into());
        }
        if routine.trigger == "folder" && routine.project_id.is_none() {
            return Err("Folder routines need a project".into());
        }
        if let Some(project_id) = &routine.project_id {
            self.project(project_id)?;
            if !orbit.project_ids.contains(project_id) {
                return Err("Add this project to the Sprite’s context first".into());
            }
        }
        Ok(())
    }

    // The caller holds routine_write so a scheduler snapshot cannot recreate a
    // deleted routine or overwrite an edit made while it was being checked.
    fn launch_routine_locked(
        self: &Arc<Self>,
        mut routine: Routine,
    ) -> Result<Conversation, String> {
        self.ensure_running()?;
        background_runtime()?;
        self.validate_routine_target(&routine)?;
        let conversation = self.create_conversation_with_routine(
            vec![routine.sprite_id.clone()],
            routine.sprite_id.clone(),
            routine_thread_title(&routine),
            routine.project_id.clone(),
            Some(routine.id.clone()),
        )?;
        self.enqueue_message(&conversation.id, routine.prompt.clone(), false)?;
        routine.last_run_at = Some(now());
        self.store.put("routines", &routine.id, &routine)?;
        self.changed();
        Ok(conversation)
    }
}

fn routine_thread_title(routine: &Routine) -> String {
    format!(
        "Routine · {}",
        routine.title.chars().take(80).collect::<String>()
    )
}

fn directory_signature(path: &Path) -> Result<String, String> {
    let mut entries = Vec::new();
    let mut pending = vec![path.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let metadata = entry.path().symlink_metadata().map_err(|e| e.to_string())?;
            if metadata.file_type().is_symlink() {
                continue;
            }
            if entries.len() >= 50_000 {
                return Err(
                    "Folder routine exceeds 50,000 entries; choose a smaller project folder".into(),
                );
            }
            if metadata.is_dir() {
                pending.push(entry.path());
            }
            let modified = metadata
                .modified()
                .unwrap_or(SystemTime::UNIX_EPOCH)
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            entries.push(format!(
                "{}:{}:{modified}",
                entry.path().display(),
                metadata.len()
            ));
        }
    }
    entries.sort();
    Ok(entries.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Project;

    #[test]
    fn cron_rejects_invalid_fields_and_coalesces_due_runs() {
        assert!(parse_cron("not a schedule").is_err());
        assert!(parse_cron("* * * * * *").is_err());
        assert!(parse_cron("60 * * * *").is_err());
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-19T12:00:30Z")
            .unwrap()
            .with_timezone(&Utc);
        assert!(!cron_due("* * * * *", Some("2026-11-19T12:00:10Z"), now).unwrap());
        assert!(cron_due("* * * * *", Some("2026-11-19T11:59:10Z"), now).unwrap());
        assert!(cron_due("* * * * *", Some("2026-11-18T11:59:10Z"), now).unwrap());
        assert!(!cron_due("* * * * *", None, now).unwrap());
    }

    fn routine(id: &str) -> Routine {
        Routine {
            title: String::new(),
            cron: String::new(),
            id: id.into(),
            sprite_id: "assistant".into(),
            prompt: "Summarize the latest changes.".into(),
            interval_minutes: 60,
            enabled: true,
            project_id: None,
            trigger: "interval".into(),
            last_run_at: None,
            observed_signature: None,
        }
    }

    fn project(engine: &Engine, path: &Path) {
        engine
            .save_project(Project {
                git_url: None,
                git_identity: None,
                id: "project".into(),
                name: "Project".into(),
                directory: path.to_string_lossy().into(),
                description: String::new(),
            })
            .unwrap();
        let mut orbit = engine.orbit("assistant").unwrap();
        orbit.project_ids = vec!["project".into()];
        engine.save_orbit(orbit).unwrap();
    }

    #[test]
    fn saving_keeps_scheduler_metadata_and_resets_changed_folder_sources() {
        let root = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        project(&engine, folder.path());
        let mut draft = routine("routine");
        draft.last_run_at = Some("client timestamp".into());
        draft.observed_signature = Some("client signature".into());
        let created = engine.save_routine(draft).unwrap();
        assert_ne!(created.last_run_at.as_deref(), Some("client timestamp"));
        assert!(created.observed_signature.is_none());

        let mut stored = created.clone();
        stored.last_run_at = Some("2026-01-01T00:00:00Z".into());
        stored.observed_signature = Some("scheduler signature".into());
        engine.store.put("routines", &stored.id, &stored).unwrap();
        let mut edit = stored.clone();
        edit.prompt = "A new task.".into();
        edit.last_run_at = None;
        edit.observed_signature = Some("stale editor signature".into());
        let updated = engine.save_routine(edit).unwrap();
        assert_eq!(updated.last_run_at, stored.last_run_at);
        assert_eq!(updated.observed_signature, stored.observed_signature);

        let mut edit = updated;
        edit.trigger = "folder".into();
        edit.project_id = Some("project".into());
        let changed = engine.save_routine(edit).unwrap();
        assert_eq!(changed.last_run_at, stored.last_run_at);
        assert!(changed.observed_signature.is_none());
    }

    #[test]
    fn deleting_a_routine_is_persistent_and_does_not_restore_stale_snapshots() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        engine.save_routine(routine("routine")).unwrap();
        engine.delete_routine("routine").unwrap();
        // A scheduler which copied the ID before the deletion sees no work.
        engine.tick_routine("routine").unwrap();
        assert!(
            engine
                .delete_routine("routine")
                .unwrap_err()
                .contains("not found")
        );
        drop(engine);
        let reopened = Engine::open(root.path().into()).unwrap();
        assert!(
            reopened
                .store
                .list::<Routine>("routines")
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn manual_run_accepts_paused_routines_and_revalidates_project_context() {
        let root = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        project(&engine, folder.path());
        let mut paused = routine("paused");
        paused.enabled = false;
        paused.project_id = Some("project".into());
        let saved = engine.save_routine(paused).unwrap();
        let chat = engine.run_routine(&saved.id).unwrap();
        assert!(chat.title.starts_with("Routine ·"));
        assert_eq!(chat.project_id.as_deref(), Some("project"));
        assert_eq!(engine.messages(&chat.id).unwrap()[0].content, saved.prompt);
        assert_eq!(engine.store.list::<Task>("tasks").unwrap().len(), 1);

        let mut orbit = engine.orbit("assistant").unwrap();
        orbit.project_ids.clear();
        engine.save_orbit(orbit.clone()).unwrap();
        let before = engine
            .store
            .get::<Routine>("routines", &saved.id)
            .unwrap()
            .unwrap();
        assert!(
            engine
                .run_routine(&saved.id)
                .unwrap_err()
                .contains("context")
        );
        assert_eq!(engine.store.list::<Task>("tasks").unwrap().len(), 1);
        assert_eq!(
            engine
                .store
                .get::<Routine>("routines", &saved.id)
                .unwrap()
                .unwrap()
                .last_run_at,
            before.last_run_at
        );
        orbit.enabled = false;
        engine.save_orbit(orbit).unwrap();
        assert!(
            engine
                .run_routine(&saved.id)
                .unwrap_err()
                .contains("disabled")
        );
    }

    #[tokio::test]
    async fn updating_pauses_due_routines_without_consuming_their_schedule() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let mut due = engine.save_routine(routine("due-during-update")).unwrap();
        due.last_run_at = Some("2020-01-01T00:00:00Z".into());
        engine.store.put("routines", &due.id, &due).unwrap();

        engine
            .updating
            .store(true, std::sync::atomic::Ordering::SeqCst);
        engine.tick_routines().unwrap();
        assert!(engine.store.list::<Task>("tasks").unwrap().is_empty());
        let stored = engine
            .store
            .get::<Routine>("routines", &due.id)
            .unwrap()
            .unwrap();
        assert_eq!(stored.last_run_at, due.last_run_at);

        engine
            .updating
            .store(false, std::sync::atomic::Ordering::SeqCst);
        engine.tick_routines().unwrap();
        assert_eq!(engine.store.list::<Task>("tasks").unwrap().len(), 1);
    }

    #[tokio::test]
    async fn each_run_keeps_its_routine_id_across_renames_and_dm_reopen() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let direct = || {
            engine
                .create_conversation(
                    vec!["assistant".into()],
                    "assistant".into(),
                    "Routine · Halo".into(),
                    None,
                )
                .unwrap()
        };
        let dm = direct();
        let mut routine = engine.save_routine(routine("daily")).unwrap();
        let first = engine.run_routine(&routine.id).unwrap();
        routine.title = "Renamed schedule".into();
        engine.save_routine(routine.clone()).unwrap();
        let second = engine.run_routine(&routine.id).unwrap();
        assert_ne!(first.id, second.id);
        assert_ne!(first.title, second.title);
        for run in [first, second] {
            let stored: Conversation = engine.store.get("conversations", &run.id).unwrap().unwrap();
            assert!(stored.is_routine());
            assert_eq!(stored.routine_id.as_deref(), Some("daily"));
            assert_ne!(stored.id, dm.id);
        }
        assert!(!dm.is_routine());
        assert_eq!(direct().id, dm.id);
    }

    #[test]
    fn opening_old_profile_links_only_unambiguous_routine_threads() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let mut sprite = engine.orbit("assistant").unwrap();
        sprite.name = "Routine · Pilot".into();
        engine.save_orbit(sprite).unwrap();
        let mut old = routine("unique");
        old.title = "Daily review".into();
        engine.save_routine(old.clone()).unwrap();
        let mut duplicate = old.clone();
        duplicate.title = "Duplicated".into();
        duplicate.id = "first".into();
        duplicate.prompt = "Review another thing".into();
        engine.save_routine(duplicate.clone()).unwrap();
        duplicate.id = "second".into();
        engine.save_routine(duplicate.clone()).unwrap();
        let mut earlier = old.clone();
        earlier.title = "Morning review".into();
        earlier.prompt = "Old instructions".into();

        for (id, title, prompt) in [
            (
                "unique-run",
                "Routine · Daily review".to_string(),
                old.prompt.as_str(),
            ),
            (
                "old-format-run",
                format!("Routine · {}", old.prompt),
                old.prompt.as_str(),
            ),
            (
                "ambiguous-run",
                "Routine · Duplicated".to_string(),
                duplicate.prompt.as_str(),
            ),
            (
                "mismatched-run",
                "Routine · Daily review".to_string(),
                "Different initial instruction",
            ),
            (
                "edited-run",
                routine_thread_title(&earlier),
                earlier.prompt.as_str(),
            ),
            (
                "receipt-run",
                "Routine · Deleted schedule".to_string(),
                "Even older instructions",
            ),
        ] {
            engine
                .store
                .put(
                    "conversations",
                    id,
                    &serde_json::json!({
                        "id":id, "title":title, "spriteIds":["assistant"], "leadSpriteId":"assistant",
                        "createdAt":now(), "projectId":null
                    }),
                )
                .unwrap();
            engine.message(id, None, "user", prompt.into()).unwrap();
        }
        for (tool, result) in [
            ("routine_create", serde_json::to_value(earlier).unwrap()),
            (
                "routine_run",
                serde_json::json!({"routineId":"deleted", "conversationId":"receipt-run"}),
            ),
        ] {
            let mut receipt = engine
                .message("unique-run", Some("assistant".into()), "tool", tool.into())
                .unwrap();
            receipt.tool_activity = Some(crate::model::ToolActivity {
                name: tool.into(),
                status: "completed".into(),
                output: result.to_string(),
                task_id: "task".into(),
                call_id: tool.into(),
                arguments: serde_json::json!({}),
                truncated: false,
                exit_code: None,
                diffs: vec![],
            });
            engine.store.save_message(&receipt).unwrap();
        }
        engine
            .store
            .remove("meta", "routine_thread_ids_v1")
            .unwrap();
        drop(engine);
        let reopened = Engine::open(root.path().into()).unwrap();
        let chats = reopened
            .store
            .list::<Conversation>("conversations")
            .unwrap();
        let main = reopened.open_main_thread("assistant").unwrap();
        assert!(main.main_thread && !main.is_routine());
        assert_eq!(main.title, "Routine · Pilot");
        assert_eq!(chats.len(), 7);
        for chat in chats.into_iter().filter(|chat| chat.id != main.id) {
            assert!(chat.is_routine());
            let expected = match chat.id.as_str() {
                "unique-run" | "old-format-run" | "edited-run" => Some("unique"),
                "receipt-run" => Some("deleted"),
                "ambiguous-run" | "mismatched-run" => None,
                id => panic!("Unexpected migrated conversation {id}"),
            };
            assert_eq!(chat.routine_id.as_deref(), expected);
        }
    }

    #[tokio::test]
    async fn stale_routine_does_not_block_other_due_routines() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let mut stale = routine("a-stale");
        stale.sprite_id = "removed-orbit".into();
        stale.last_run_at = Some("2020-01-01T00:00:00Z".into());
        engine.store.put("routines", &stale.id, &stale).unwrap();
        let mut due = engine.save_routine(routine("z-due")).unwrap();
        due.last_run_at = stale.last_run_at;
        engine.store.put("routines", &due.id, &due).unwrap();
        engine.tick_routines().unwrap();
        let tasks = engine.store.list::<Task>("tasks").unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].sprite_id, "assistant");
        let stored = engine
            .store
            .get::<Routine>("routines", &due.id)
            .unwrap()
            .unwrap();
        assert_ne!(stored.last_run_at, due.last_run_at);
    }

    #[tokio::test]
    async fn folder_observation_requires_access_and_only_runs_after_a_change() {
        let root = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        project(&engine, folder.path());
        let mut watch = routine("watch");
        watch.trigger = "folder".into();
        watch.project_id = Some("project".into());
        engine.save_routine(watch).unwrap();
        engine.tick_routines().unwrap();
        assert!(engine.store.list::<Task>("tasks").unwrap().is_empty());
        std::fs::write(folder.path().join("new.txt"), "new work").unwrap();
        let mut orbit = engine.orbit("assistant").unwrap();
        orbit.project_ids.clear();
        engine.save_orbit(orbit.clone()).unwrap();
        engine.tick_routines().unwrap();
        assert!(engine.store.list::<Task>("tasks").unwrap().is_empty());
        orbit.project_ids = vec!["project".into()];
        engine.save_orbit(orbit).unwrap();
        engine.tick_routines().unwrap();
        assert_eq!(engine.store.list::<Task>("tasks").unwrap().len(), 1);
    }

    #[cfg(not(feature = "desktop"))]
    #[test]
    fn manual_run_without_runtime_does_not_record_a_launch() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        let saved = engine.save_routine(routine("routine")).unwrap();
        assert!(
            engine
                .run_routine(&saved.id)
                .unwrap_err()
                .contains("runtime")
        );
        assert!(engine.store.list::<Task>("tasks").unwrap().is_empty());
        assert!(
            engine
                .store
                .list::<Conversation>("conversations")
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            engine
                .store
                .get::<Routine>("routines", &saved.id)
                .unwrap()
                .unwrap()
                .last_run_at,
            saved.last_run_at
        );
    }
}
