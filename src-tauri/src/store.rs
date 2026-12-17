use crate::{
    model::{Message, Task, now},
    profile_config::{CONFIG_KINDS, ProfileConfig, secure_directory, secure_file},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

pub struct Store(Mutex<StoreState>);

#[path = "store_checklists.rs"]
mod checklists;
#[path = "store_context.rs"]
mod context;
#[path = "store_memory_vectors.rs"]
mod memory_vectors;
#[path = "store_migration.rs"]
mod migration;
#[path = "store_retention.rs"]
mod retention;
pub(crate) use context::ModelContext;
#[path = "store_threads.rs"]
mod threads;

struct StoreState {
    main: Connection,
    profile: Option<ProfileConfig>,
    orbit_dbs: BTreeMap<String, Connection>,
}

#[derive(Clone)]
struct Document {
    id: String,
    data: String,
    updated_at: String,
}

fn private_kind(kind: &str) -> bool {
    matches!(
        kind,
        "memories" | "runs" | "history" | "history_origin" | "last_user"
    )
}

fn open_connection(path: &Path, private: bool) -> Result<Connection, String> {
    memory_vectors::register_extension()?;
    if private {
        secure_file(path)?;
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut sidecar = path.as_os_str().to_os_string();
            sidecar.push(suffix);
            secure_file(Path::new(&sidecar))?;
        }
    }
    let mut connection = Connection::open(path).map_err(|e| e.to_string())?;
    if private {
        secure_file(path)?;
    }
    connection
        .busy_timeout(Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    connection
        .execute_batch(
            "PRAGMA journal_mode=WAL;
         PRAGMA foreign_keys=ON;
         CREATE TABLE IF NOT EXISTS documents (
             kind TEXT NOT NULL, id TEXT NOT NULL, data TEXT NOT NULL,
             updated_at TEXT NOT NULL, PRIMARY KEY(kind,id));
         CREATE INDEX IF NOT EXISTS tasks_recent ON documents(updated_at DESC,id) WHERE kind='tasks';
         CREATE INDEX IF NOT EXISTS tasks_resumed_from ON documents(json_extract(data,'$.resumedFromTaskId')) WHERE kind='tasks';
         CREATE INDEX IF NOT EXISTS routine_threads ON documents(kind)
             WHERE kind='conversations' AND COALESCE(json_extract(data,'$.mainThread'),0)=0
             AND (json_extract(data,'$.routineRun')=1 OR json_type(data,'$.routineId')='text');
         CREATE INDEX IF NOT EXISTS thread_children ON documents(json_extract(data,'$.parentConversationId'))
             WHERE kind='conversations';
         CREATE INDEX IF NOT EXISTS conversations_by_lead ON documents(json_extract(data,'$.leadSpriteId')) WHERE kind='conversations';
         CREATE TABLE IF NOT EXISTS messages (
             id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL, data TEXT NOT NULL,
             created_at TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS messages_conversation ON messages(conversation_id,created_at);
         CREATE INDEX IF NOT EXISTS assistant_activity ON messages(conversation_id,created_at DESC)
             WHERE json_valid(data) AND json_extract(data,'$.role')='assistant' AND length(trim(json_extract(data,'$.content')))>0;
         CREATE TABLE IF NOT EXISTS thread_checklists (
             id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL, sprite_id TEXT NOT NULL,
             title TEXT NOT NULL, status TEXT NOT NULL, priority TEXT NOT NULL DEFAULT 'normal',
             carryover INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, created_day TEXT NOT NULL,
             completed_day TEXT, thread_id TEXT UNIQUE, assigned_sprite_id TEXT);
         CREATE INDEX IF NOT EXISTS checklist_by_thread ON thread_checklists(conversation_id,sprite_id);
         CREATE TABLE IF NOT EXISTS task_goals (
             id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL, sprite_id TEXT NOT NULL,
             title TEXT NOT NULL, objective TEXT NOT NULL, success_criteria TEXT NOT NULL,
             priority TEXT NOT NULL, summary TEXT NOT NULL, paused INTEGER NOT NULL DEFAULT 0,
             created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS goals_by_thread ON task_goals(conversation_id,sprite_id);
         CREATE TABLE IF NOT EXISTS task_goal_items (
             item_id TEXT PRIMARY KEY REFERENCES thread_checklists(id) ON DELETE CASCADE,
             goal_id TEXT NOT NULL REFERENCES task_goals(id) ON DELETE CASCADE);
         CREATE INDEX IF NOT EXISTS items_by_goal ON task_goal_items(goal_id);
         CREATE TRIGGER IF NOT EXISTS touch_task_goal AFTER UPDATE ON thread_checklists
         BEGIN
             UPDATE task_goals SET updated_at=max(updated_at,strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))
             WHERE id=(SELECT goal_id FROM task_goal_items WHERE item_id=NEW.id);
         END;
         CREATE TABLE IF NOT EXISTS thread_checklist_details (
             item_id TEXT PRIMARY KEY REFERENCES thread_checklists(id) ON DELETE CASCADE,
             prompt TEXT, success_criteria TEXT, progress TEXT, verification TEXT, job_id TEXT);
         CREATE TABLE IF NOT EXISTS thread_checklist_dependencies (
             item_id TEXT NOT NULL REFERENCES thread_checklists(id) ON DELETE CASCADE,
             dependency_id TEXT NOT NULL REFERENCES thread_checklists(id) ON DELETE CASCADE,
             PRIMARY KEY (item_id, dependency_id));
         CREATE INDEX IF NOT EXISTS checklist_dependents ON thread_checklist_dependencies(dependency_id);
         CREATE VIRTUAL TABLE IF NOT EXISTS memory_search USING fts5(id UNINDEXED, content);",
        )
        .map_err(|e| e.to_string())?;
    migration::upgrade(&mut connection)?;
    context::initialize(&connection)?;
    memory_vectors::initialize(&mut connection)?;
    Ok(connection)
}

fn query_document(db: &Connection, kind: &str, id: &str) -> Result<Option<Document>, String> {
    db.query_row(
        "SELECT id,data,updated_at FROM documents WHERE kind=?1 AND id=?2",
        params![kind, id],
        |r| {
            Ok(Document {
                id: r.get(0)?,
                data: r.get(1)?,
                updated_at: r.get(2)?,
            })
        },
    )
    .optional()
    .map_err(|e| e.to_string())
}

fn query_documents(db: &Connection, kind: &str) -> Result<Vec<Document>, String> {
    let mut statement = db
        .prepare(
            "SELECT id,data,updated_at FROM documents WHERE kind=?1 ORDER BY updated_at DESC,id",
        )
        .map_err(|e| e.to_string())?;
    statement
        .query_map([kind], |r| {
            Ok(Document {
                id: r.get(0)?,
                data: r.get(1)?,
                updated_at: r.get(2)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())
}

fn put_documents(db: &mut Connection, documents: Vec<(&str, String, Value)>) -> Result<(), String> {
    let tx = db.transaction().map_err(|e| e.to_string())?;
    for (kind, id, value) in documents {
        tx.execute("INSERT INTO documents(kind,id,data,updated_at) VALUES(?1,?2,?3,?4) ON CONFLICT(kind,id) DO UPDATE SET data=excluded.data,updated_at=excluded.updated_at", params![kind,id,value.to_string(),now()]).map_err(|e| e.to_string())?;
        if kind == "memories" {
            tx.execute("DELETE FROM memory_search WHERE id=?1", [&id])
                .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO memory_search(id,content) VALUES(?1,?2)",
                params![id, value["content"].as_str().unwrap_or("")],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())
}

fn remove_document(db: &mut Connection, kind: &str, id: &str) -> Result<(), String> {
    let tx = db.transaction().map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM documents WHERE kind=?1 AND id=?2",
        params![kind, id],
    )
    .map_err(|e| e.to_string())?;
    if kind == "memories" {
        tx.execute("DELETE FROM memory_search WHERE id=?1", [id])
            .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

fn private_connection<'a>(
    profile: &ProfileConfig,
    databases: &'a mut BTreeMap<String, Connection>,
    owner: &str,
) -> Result<&'a mut Connection, String> {
    if !databases.contains_key(owner) {
        let path = profile.orbit_dir(owner)?.join("orbit.sqlite");
        databases.insert(owner.into(), open_connection(&path, true)?);
    }
    databases
        .get_mut(owner)
        .ok_or_else(|| "Sprite database is unavailable".into())
}

impl StoreState {
    fn connection(&mut self, owner: Option<&str>) -> Result<&mut Connection, String> {
        let Some(owner) = owner else {
            return Ok(&mut self.main);
        };
        let profile = self
            .profile
            .as_ref()
            .ok_or("Sprite storage requires a Solar profile")?;
        private_connection(profile, &mut self.orbit_dbs, owner)
    }

    fn sprite_ids(&self) -> Vec<String> {
        self.profile
            .as_ref()
            .map(|p| p.locations().keys().cloned().collect())
            .unwrap_or_default()
    }

    fn owner(&self, kind: &str, id: &str, data: &Value) -> Result<Option<String>, String> {
        let Some(profile) = &self.profile else {
            return Ok(None);
        };
        let owner = match kind {
            "memories" => data
                .get("spriteId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            "runs" => {
                let task = query_document(&self.main, "tasks", id)?
                    .ok_or("Private run has no task owner")?;
                serde_json::from_str::<Value>(&task.data).map_err(|e| e.to_string())?["spriteId"]
                    .as_str()
                    .map(str::to_owned)
            }
            "history" | "history_origin" | "last_user" => {
                let candidates: Vec<_> = profile
                    .locations()
                    .keys()
                    .filter(|sprite_id| id.ends_with(&format!("_{sprite_id}")))
                    .cloned()
                    .collect();
                if candidates.len() == 1 {
                    candidates.into_iter().next()
                } else {
                    let mut matches = Vec::new();
                    for sprite_id in candidates {
                        let conversation_id = id.strip_suffix(&format!("_{sprite_id}")).unwrap();
                        if let Some(conversation) =
                            query_document(&self.main, "conversations", conversation_id)?
                        {
                            let value: Value = serde_json::from_str(&conversation.data)
                                .map_err(|e| e.to_string())?;
                            if value["spriteIds"].as_array().is_some_and(|ids| {
                                ids.iter().any(|id| id.as_str() == Some(&sprite_id))
                            }) {
                                matches.push(sprite_id);
                            }
                        }
                    }
                    if matches.len() > 1 {
                        return Err("Ambiguous Sprite history key".into());
                    }
                    matches.into_iter().next()
                }
            }
            _ => return Ok(None),
        };
        if let Some(owner) = &owner {
            if !profile.locations().contains_key(owner) {
                return Err("Private record references an unknown Sprite".into());
            }
        } else if kind != "memories" {
            return Err("Cannot determine the Sprite for this private record".into());
        }
        Ok(owner)
    }

    fn message_owner(&self, conversation_id: &str) -> Result<Option<String>, String> {
        if self.profile.is_none() {
            return Ok(None);
        }
        let Some(conversation) = query_document(&self.main, "conversations", conversation_id)?
        else {
            return Ok(None);
        };
        let value: Value = serde_json::from_str(&conversation.data).map_err(|e| e.to_string())?;
        let Some(orbits) = value["spriteIds"].as_array() else {
            return Err("Conversation has invalid Sprite membership".into());
        };
        if orbits.len() != 1 {
            return Ok(None);
        }
        let owner = orbits[0]
            .as_str()
            .ok_or("Conversation has invalid Sprite membership")?;
        if !self
            .profile
            .as_ref()
            .unwrap()
            .locations()
            .contains_key(owner)
        {
            return Err("Conversation references an unknown Sprite".into());
        }
        Ok(Some(owner.into()))
    }

    fn sync_configuration(&mut self) -> Result<(), String> {
        let profile = self
            .profile
            .as_ref()
            .ok_or("Solar profile is unavailable")?;
        let documents = profile.documents()?;
        let locations = serde_json::to_value(profile.locations()).map_err(|e| e.to_string())?;
        let tx = self.main.transaction().map_err(|e| e.to_string())?;
        for kind in CONFIG_KINDS {
            tx.execute("DELETE FROM documents WHERE kind=?1", [kind])
                .map_err(|e| e.to_string())?;
        }
        for (kind, id, data) in documents {
            tx.execute(
                "INSERT INTO documents(kind,id,data,updated_at) VALUES(?1,?2,?3,?4)",
                params![kind, id, data.to_string(), now()],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.execute("INSERT INTO documents(kind,id,data,updated_at) VALUES('meta','orbit_directories',?1,?2) ON CONFLICT(kind,id) DO UPDATE SET data=excluded.data,updated_at=excluded.updated_at",params![locations.to_string(),now()]).map_err(|e|e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    fn detach_memory_audience(&mut self, kind: &str, removed_id: &str) -> Result<(), String> {
        if !["orbits", "projects"].contains(&kind) {
            return Ok(());
        }
        for row in self.documents("memories")? {
            let mut memory: crate::model::Memory =
                serde_json::from_str(&row.data).map_err(|e| e.to_string())?;
            let mut orbits = memory.sprite_ids();
            let mut projects = memory.project_ids();
            let audience = if kind == "orbits" {
                &mut orbits
            } else {
                &mut projects
            };
            if !audience.iter().any(|id| id == removed_id) {
                continue;
            }
            audience.retain(|id| id != removed_id);
            if orbits.is_empty() && projects.is_empty() {
                // Losing the final attachment must never turn a private fact public.
                remove_document(&mut self.main, "memories", &memory.id)?;
                for owner in self.sprite_ids() {
                    remove_document(self.connection(Some(&owner))?, "memories", &memory.id)?;
                }
                continue;
            }
            memory.sprite_id = (orbits.len() == 1).then(|| orbits[0].clone());
            memory.project_id = (projects.len() == 1).then(|| projects[0].clone());
            memory.sprite_ids = orbits;
            memory.project_ids = projects;
            let data = serde_json::to_value(&memory).map_err(|e| e.to_string())?;
            let owner = self.owner("memories", &memory.id, &data)?;
            // Preserve the remaining readers' copy before removing old locations.
            put_documents(
                self.connection(owner.as_deref())?,
                vec![("memories", memory.id.clone(), data)],
            )?;
            if owner.is_some() {
                remove_document(&mut self.main, "memories", &memory.id)?;
            }
            for old_owner in self.sprite_ids() {
                if owner.as_deref() != Some(&old_owner) {
                    remove_document(self.connection(Some(&old_owner))?, "memories", &memory.id)?;
                }
            }
        }
        Ok(())
    }

    fn document(&mut self, kind: &str, id: &str) -> Result<Option<Document>, String> {
        let mut result = query_document(&self.main, kind, id)?;
        if private_kind(kind) {
            for owner in self.sprite_ids() {
                if let Some(document) = query_document(self.connection(Some(&owner))?, kind, id)?
                    && result
                        .as_ref()
                        .is_none_or(|old| old.updated_at < document.updated_at)
                {
                    result = Some(document);
                }
            }
        }
        Ok(result)
    }

    fn documents(&mut self, kind: &str) -> Result<Vec<Document>, String> {
        let mut result = query_documents(&self.main, kind)?;
        if private_kind(kind) {
            for owner in self.sprite_ids() {
                result.extend(query_documents(self.connection(Some(&owner))?, kind)?);
            }
        }
        result.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
        let mut seen = HashSet::new();
        result.retain(|row| seen.insert(row.id.clone()));
        Ok(result)
    }
}

impl Store {
    /// Standalone database mode, retained for fixtures and small local stores.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut state = StoreState {
            main: open_connection(path, false)?,
            profile: None,
            orbit_dbs: BTreeMap::new(),
        };
        context::import_pending_inputs(&mut state)?;
        Ok(Self(Mutex::new(state)))
    }

    /// Open the current ~/.solar-style layout. This does not import legacy app
    /// directories. TOML profiles replace their SQLite configuration cache.
    pub fn open_profile(root: &Path) -> Result<Self, String> {
        secure_directory(root)?;
        let mut state = StoreState {
            main: open_connection(&root.join("solar.sqlite"), true)?,
            profile: None,
            orbit_dbs: BTreeMap::new(),
        };
        let locations = query_document(&state.main, "meta", "orbit_directories")?
            .map(|row| {
                serde_json::from_str::<BTreeMap<String, String>>(&row.data)
                    .map_err(|e| e.to_string())
            })
            .transpose()?
            .unwrap_or_default();
        state.profile = Some(ProfileConfig::open(root, locations)?);
        state.sync_configuration()?;
        for owner in state.sprite_ids() {
            context::retire_finished_journals(&mut state, &owner)?;
        }
        context::import_pending_inputs(&mut state)?;
        Ok(Self(Mutex::new(state)))
    }

    pub fn orbit_dir(&self, sprite_id: &str) -> Result<PathBuf, String> {
        self.0
            .lock()
            .map_err(|_| "Database lock unavailable")?
            .profile
            .as_ref()
            .ok_or("Sprite storage requires a Solar profile")?
            .orbit_dir(sprite_id)
    }

    /// One approved home request becomes one configuration update, not a
    /// sequence of partially visible per-file grants.
    pub(crate) fn replace_shared_folders(
        &self,
        folders: Vec<crate::model::SharedFolder>,
    ) -> Result<(), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let previous = state
            .profile
            .as_ref()
            .ok_or("Solar profile is unavailable")?
            .shared_folders()
            .to_vec();
        let documents = folders
            .iter()
            .map(|folder| {
                Ok((
                    folder.id.clone(),
                    serde_json::to_string(folder).map_err(|e| e.to_string())?,
                ))
            })
            .collect::<Result<Vec<_>, String>>()?;
        state
            .profile
            .as_mut()
            .unwrap()
            .replace_shared_folders(folders)?;
        let result = (|| {
            let tx = state.main.transaction().map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM documents WHERE kind='shared_folders'", [])
                .map_err(|e| e.to_string())?;
            for (id, data) in documents {
                tx.execute("INSERT INTO documents(kind,id,data,updated_at) VALUES('shared_folders',?1,?2,?3)", params![id, data, now()]).map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())
        })();
        if let Err(error) = result {
            state
                .profile
                .as_mut()
                .unwrap()
                .replace_shared_folders(previous)?;
            return Err(error);
        }
        Ok(())
    }

    pub fn put_batch(&self, documents: Vec<(&str, String, Value)>) -> Result<(), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        if state.profile.is_some()
            && documents
                .iter()
                .any(|(kind, _, _)| CONFIG_KINDS.contains(kind))
        {
            return Err("Configuration files must be updated individually".into());
        }
        let mut target: Option<Option<String>> = None;
        for (kind, id, data) in &documents {
            let owner = state.owner(kind, id, data)?;
            if target.as_ref().is_some_and(|previous| previous != &owner) {
                return Err("A transaction cannot span multiple Sprite databases".into());
            }
            target = Some(owner);
        }
        let owner = target.flatten();
        put_documents(state.connection(owner.as_deref())?, documents)
    }

    pub fn put<T: Serialize>(&self, kind: &str, id: &str, value: &T) -> Result<(), String> {
        let data = serde_json::to_value(value).map_err(|e| e.to_string())?;
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        if CONFIG_KINDS.contains(&kind) && state.profile.is_some() {
            state.profile.as_mut().unwrap().put(kind, id, data)?;
            state.sync_configuration()?;
            if kind == "orbits" {
                state.connection(Some(id))?;
            }
            return Ok(());
        }
        let owner = state.owner(kind, id, &data)?;
        put_documents(
            state.connection(owner.as_deref())?,
            vec![(kind, id.into(), data)],
        )?;
        // Reassigning a memory keeps one authoritative copy. Copy first, then
        // remove stale locations so a write failure never destroys its content.
        if kind == "memories" {
            if owner.is_some() {
                remove_document(&mut state.main, kind, id)?;
            }
            for old_owner in state.sprite_ids() {
                if owner.as_deref() != Some(&old_owner) {
                    remove_document(state.connection(Some(&old_owner))?, kind, id)?;
                }
            }
        }
        Ok(())
    }

    pub fn get<T: DeserializeOwned>(&self, kind: &str, id: &str) -> Result<Option<T>, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        state
            .document(kind, id)?
            .map(|row| serde_json::from_str(&row.data).map_err(|e| e.to_string()))
            .transpose()
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn document_ids(&self, kind: &str) -> Result<Vec<String>, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        Ok(state
            .documents(kind)?
            .into_iter()
            .map(|row| row.id)
            .collect())
    }

    pub fn list<T: DeserializeOwned>(&self, kind: &str) -> Result<Vec<T>, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        state
            .documents(kind)?
            .into_iter()
            .map(|row| serde_json::from_str(&row.data).map_err(|e| e.to_string()))
            .collect()
    }

    /// Include long-running turns even when newer tasks fill the history window.
    pub fn recent_tasks(&self, limit: usize) -> Result<Vec<Task>, String> {
        let state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let mut statement = state
            .main
            .prepare(
                "WITH recent AS (
               SELECT id FROM documents WHERE kind='tasks'
               AND json_extract(data,'$.status') NOT IN ('running','waiting')
               ORDER BY updated_at DESC,id LIMIT ?1
             ) SELECT data FROM documents WHERE kind='tasks'
             AND (json_extract(data,'$.status') IN ('running','waiting') OR id IN (SELECT id FROM recent))
             ORDER BY updated_at DESC,id",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([limit], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.map(|row| {
            serde_json::from_str(&row.map_err(|e| e.to_string())?).map_err(|e| e.to_string())
        })
        .collect()
    }

    pub(crate) fn working_thread_ids(
        &self,
        sprite_ids: &[String],
    ) -> Result<HashSet<String>, String> {
        let sprite_ids = serde_json::to_string(sprite_ids).map_err(|error| error.to_string())?;
        let state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let mut statement = state
            .main
            .prepare(
                "SELECT DISTINCT json_extract(data,'$.conversationId') FROM documents
             WHERE kind='tasks' AND json_extract(data,'$.status') IN ('running','waiting')
             AND json_type(data,'$.conversationId')='text'
             AND json_extract(data,'$.spriteId') IN (SELECT value FROM json_each(?1))",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([sprite_ids], |row| row.get::<_, String>(0))
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<_, _>>()
            .map_err(|error| error.to_string())
    }

    pub(crate) fn recent_sprite_thread_tasks(
        &self,
        sprite_id: &str,
        conversation_id: &str,
        limit: usize,
    ) -> Result<Vec<Task>, String> {
        let state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let mut statement = state
            .main
            .prepare(
                "SELECT data FROM documents WHERE kind='tasks'
             AND json_extract(data,'$.spriteId')=?1 AND json_extract(data,'$.conversationId')=?2
             ORDER BY updated_at DESC,id LIMIT ?3",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map(
                rusqlite::params![sprite_id, conversation_id, limit],
                |row| row.get::<_, String>(0),
            )
            .map_err(|e| e.to_string())?;
        rows.map(|row| {
            serde_json::from_str(&row.map_err(|e| e.to_string())?).map_err(|e| e.to_string())
        })
        .collect()
    }

    pub fn remove(&self, kind: &str, id: &str) -> Result<(), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        state.detach_memory_audience(kind, id)?;
        if CONFIG_KINDS.contains(&kind) && state.profile.is_some() {
            state.profile.as_mut().unwrap().remove(kind, id)?;
            state.sync_configuration()?;
            if kind == "orbits" {
                context::clear_sprite(&mut state, id)?;
            }
            return Ok(());
        }
        remove_document(&mut state.main, kind, id)?;
        if private_kind(kind) {
            for owner in state.sprite_ids() {
                remove_document(state.connection(Some(&owner))?, kind, id)?;
            }
        }
        Ok(())
    }

    pub fn save_message(&self, message: &Message) -> Result<(), String> {
        self.persist_message(message, false, None)
    }

    /// A correction belongs to its active run. It remains in the transcript on
    /// restart, but must never be replayed from the ordinary queue.
    pub(crate) fn save_steering(&self, message: &Message, task_id: &str) -> Result<(), String> {
        self.persist_message(message, false, Some(task_id))
    }

    pub(crate) fn save_user_input(&self, message: &Message) -> Result<(), String> {
        if message.role != "user" {
            return Err("Only user requests may enter the model input queue".into());
        }
        self.persist_message(message, true, None)
    }

    pub(crate) fn save_resume_input(&self, message: &Message) -> Result<(), String> {
        // A resume needs a durable queue position for Rig and restart recovery.
        // Keep its internal prompt out of the visible chat transcript.
        let data = serde_json::to_string(message).map_err(|e| e.to_string())?;
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owner = state.message_owner(&message.conversation_id)?;
        context::save_input(state.connection(owner.as_deref())?, message, &data)
    }

    pub(crate) fn has_resume(&self, task_id: &str) -> Result<bool, String> {
        let state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        state.main.query_row(
            "SELECT EXISTS (SELECT 1 FROM documents WHERE kind='tasks' AND json_extract(data,'$.resumedFromTaskId')=?1)",
            [task_id],
            |row| row.get(0),
        ).map_err(|e| e.to_string())
    }

    pub(crate) fn resume_requests(
        &self,
        conversation_id: &str,
        request_id: &str,
        attempt_ids: &[String],
    ) -> Result<Vec<Message>, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owner = state.message_owner(conversation_id)?;
        let attempt_ids = serde_json::to_string(attempt_ids).map_err(|e| e.to_string())?;
        let mut statement = state
            .connection(owner.as_deref())?
            .prepare(
                "SELECT data FROM messages
             WHERE conversation_id=?1 AND (id=?2 OR json_extract(data,'$.steeringTaskId') IN
                 (SELECT value FROM json_each(?3)))
             ORDER BY created_at,rowid",
            )
            .map_err(|e| e.to_string())?;
        let messages: Vec<Message> = statement
            .query_map(params![conversation_id, request_id, attempt_ids], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|e| e.to_string())?
            .map(|row| {
                serde_json::from_str(&row.map_err(|e| e.to_string())?).map_err(|e| e.to_string())
            })
            .collect::<Result<_, _>>()?;
        if !messages
            .iter()
            .any(|message| message.id == request_id && message.role == "user")
        {
            return Err("The original chat request is unavailable.".into());
        }
        Ok(messages)
    }

    fn persist_message(
        &self,
        message: &Message,
        enqueue: bool,
        steering_task: Option<&str>,
    ) -> Result<(), String> {
        let data = if let Some(task_id) = steering_task {
            let mut record = serde_json::to_value(message).map_err(|e| e.to_string())?;
            record["steeringTaskId"] = task_id.into();
            record.to_string()
        } else {
            serde_json::to_string(message).map_err(|e| e.to_string())?
        };
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owner = state.message_owner(&message.conversation_id)?;
        let connection = state.connection(owner.as_deref())?;
        let write_message = |db: &Connection| {
            db.execute(
                "INSERT INTO messages(id,conversation_id,data,created_at) VALUES(?1,?2,?3,?4)
                ON CONFLICT(id) DO UPDATE SET data=excluded.data",
                params![
                    message.id,
                    message.conversation_id,
                    data,
                    message.created_at
                ],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
        };
        if !enqueue {
            return write_message(connection);
        }
        let tx = connection.transaction().map_err(|e| e.to_string())?;
        write_message(&tx)?;
        context::save_input(&tx, message, &data)?;
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn messages(&self, conversation_id: &str) -> Result<Vec<Message>, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owner = state.message_owner(conversation_id)?;
        let mut statement = state
            .connection(owner.as_deref())?
            .prepare("SELECT data FROM messages WHERE conversation_id=?1 ORDER BY created_at,rowid")
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([conversation_id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.map(|r| {
            serde_json::from_str(&r.map_err(|e| e.to_string())?).map_err(|e| e.to_string())
        })
        .collect()
    }

    pub(crate) fn message_page(
        &self,
        conversation_id: &str,
        before: Option<&str>,
        limit: u16,
    ) -> Result<Vec<Message>, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owner = state.message_owner(conversation_id)?;
        let connection = state.connection(owner.as_deref())?;
        let mut statement = connection
            .prepare(
                "SELECT data FROM messages
                   WHERE conversation_id=?1 AND (
                      ?2 IS NULL OR (created_at,rowid) <
                        (SELECT created_at,rowid FROM messages
                         WHERE conversation_id=?1 AND id=?2)
                   )
                   ORDER BY created_at DESC,rowid DESC LIMIT ?3",
            )
            .map_err(|err| err.to_string())?;
        let rows = statement
            .query_map(
                rusqlite::params![conversation_id, before, limit.clamp(1, 100)],
                |row| row.get::<_, String>(0),
            )
            .map_err(|err| err.to_string())?;
        let mut messages: Vec<Message> = rows
            .map(|row| {
                serde_json::from_str(&row.map_err(|err| err.to_string())?)
                    .map_err(|err| err.to_string())
            })
            .collect::<Result<_, _>>()?;
        messages.reverse();
        Ok(messages)
    }

    pub(crate) fn visit_routine_receipts(
        &self,
        sprite_ids: &HashSet<&str>,
        mut visit: impl FnMut(String, String, Value),
    ) -> Result<(), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owners = state.sprite_ids();
        for owner in std::iter::once(None).chain(
            owners
                .iter()
                .filter(|id| sprite_ids.contains(id.as_str()))
                .map(|id| Some(id.as_str())),
        ) {
            let mut statement = state.connection(owner)?.prepare(
                "SELECT json_extract(data,'$.spriteId'), json_extract(data,'$.toolActivity.name'),
                        json_extract(data,'$.toolActivity.output') FROM messages
                 WHERE json_extract(data,'$.role')='tool'
                   AND json_extract(data,'$.toolActivity.name') IN ('routine_run','routine_create','routine_update')
                   AND json_extract(data,'$.toolActivity.status')='completed'
                   AND json_type(data,'$.spriteId')='text'
                   AND json_type(data,'$.toolActivity.output')='text'
                   AND length(json_extract(data,'$.toolActivity.output'))<=65536"
            ).map_err(|e| e.to_string())?;
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (sprite_id, tool, output) = row.map_err(|e| e.to_string())?;
                if sprite_ids.contains(sprite_id.as_str())
                    && let Ok(value) = serde_json::from_str(&output)
                {
                    visit(sprite_id, tool, value);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn first_message_text(
        &self,
        conversation_id: &str,
    ) -> Result<Option<String>, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owner = state.message_owner(conversation_id)?;
        state.connection(owner.as_deref())?.query_row(
            "SELECT CASE WHEN json_extract(data,'$.role') = 'user' THEN json_extract(data,'$.content') END
             FROM messages WHERE conversation_id=?1 ORDER BY created_at,rowid LIMIT 1",
            [conversation_id],
            |row| row.get(0),
        ).optional().map(Option::flatten).map_err(|e| e.to_string())
    }

    pub fn matching_memories(
        &self,
        query: &str,
        sprite_id: Option<&str>,
        project_id: Option<&str>,
    ) -> Result<Vec<String>, String> {
        let query = memory_vectors::keyword_query(query);
        if query.is_empty() {
            return Ok(vec![]);
        }
        fn search(db: &Connection, query: &str) -> Result<Vec<String>, String> {
            let mut stmt = db.prepare("SELECT memory_search.id FROM memory_search JOIN documents d ON d.kind='memories' AND d.id=memory_search.id WHERE memory_search MATCH ?1 ORDER BY rank LIMIT 100").map_err(|e|e.to_string())?;
            stmt.query_map(params![query], |r| r.get(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())
        }
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let mut ids = search(&state.main, &query)?;
        if state.profile.is_some()
            && let Some(owner) = sprite_id
        {
            ids.extend(search(state.connection(Some(owner))?, &query)?);
        }
        let projects: Vec<String> = project_id.into_iter().map(str::to_owned).collect();
        ids.retain(|id| {
            state
                .document("memories", id)
                .ok()
                .flatten()
                .and_then(|row| serde_json::from_str::<crate::model::Memory>(&row.data).ok())
                .is_some_and(|memory| memory.visible_to(sprite_id.unwrap_or(""), &projects))
        });
        let mut seen = HashSet::new();
        ids.retain(|id| seen.insert(id.clone()));
        ids.truncate(30);
        Ok(ids)
    }

    /// Clear one Orbit's learned/chat data without changing its profile or files.
    /// The caller must stop its active work and hold its execution lock first.
    pub(crate) fn reset_orbit_data(&self, sprite_id: &str) -> Result<(), String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let profile = state
            .profile
            .as_ref()
            .ok_or("Sprite reset requires a Solar profile")?;
        if !profile.locations().contains_key(sprite_id) {
            return Err("Sprite not found".into());
        }
        let private_chats: Vec<String> = query_documents(&state.main, "conversations")?
            .into_iter()
            .filter_map(|row| {
                let value: Value = serde_json::from_str(&row.data).ok()?;
                let members = value["spriteIds"].as_array()?;
                (members.len() == 1 && members[0].as_str() == Some(sprite_id)).then_some(row.id)
            })
            .collect();
        // Orbit-private tables contain no other Orbit's or shared project data.
        let private = state.connection(Some(sprite_id))?;
        let tx = private.transaction().map_err(|error| error.to_string())?;
        context::clear_private(&tx)?;
        tx.execute("DELETE FROM documents WHERE kind='memories'", [])
            .map_err(|error| error.to_string())?;
        tx.execute("DELETE FROM messages", [])
            .map_err(|error| error.to_string())?;
        tx.execute("DELETE FROM memory_search", [])
            .map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())?;

        // Keep shared group messages/conversations and other Orbits' activity.
        let tx = state
            .main
            .transaction()
            .map_err(|error| error.to_string())?;
        context::clear_group_inputs(&tx, sprite_id)?;
        for conversation_id in private_chats {
            tx.execute(
                "DELETE FROM documents WHERE kind IN ('conversations','task_goal_focus') AND id=?1",
                [&conversation_id],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "DELETE FROM messages WHERE conversation_id=?1",
                [&conversation_id],
            )
            .map_err(|error| error.to_string())?;
        }
        tx.execute(
            "DELETE FROM documents WHERE kind='tasks' AND json_extract(data,'$.spriteId')=?1",
            [sprite_id],
        )
        .map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_shared_folder_cache_update_restores_authoritative_config() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open_profile(root.path()).unwrap();
        store.0.lock().unwrap().main.execute_batch(
            "CREATE TRIGGER fail_share BEFORE INSERT ON documents WHEN NEW.kind = 'shared_folders' BEGIN SELECT RAISE(ABORT, 'test failure'); END;"
        ).unwrap();
        let folder = crate::model::SharedFolder {
            id: "test-share".into(),
            name: "Shared".into(),
            directory: root.path().to_string_lossy().into_owned(),
            mount_path: "shared/test".into(),
            all_sprites: true,
            sprite_ids: vec![],
            writable: false,
        };
        assert!(store.replace_shared_folders(vec![folder]).is_err());
        assert!(
            store
                .list::<crate::model::SharedFolder>("shared_folders")
                .unwrap()
                .is_empty()
        );
        drop(store);
        let reopened = Store::open_profile(root.path()).unwrap();
        assert!(
            reopened
                .list::<crate::model::SharedFolder>("shared_folders")
                .unwrap()
                .is_empty()
        );
    }
    use crate::model::{Memory, Orbit};

    pub(super) fn orbit(id: &str, name: &str) -> Orbit {
        Orbit {
            id: id.into(),
            name: name.into(),
            role: "Assistant".into(),
            tasks: String::new(),
            personality: "Calm".into(),
            instructions: String::new(),
            color: "#fff".into(),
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

    #[test]
    fn memory_index_updates_and_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("solar.sqlite");
        let store = Store::open(&path).unwrap();
        let mut memory = Memory {
            sprite_ids: Vec::new(),
            project_ids: Vec::new(),
            id: "one".into(),
            sprite_id: Some("a".into()),
            project_id: None,
            content: "solar energy".into(),
            created_at: now(),
        };
        store.put("memories", &memory.id, &memory).unwrap();
        assert_eq!(
            store.matching_memories("solar", Some("a"), None).unwrap(),
            ["one"]
        );
        memory.content = "lunar geology".into();
        store.put("memories", &memory.id, &memory).unwrap();
        assert!(
            store
                .matching_memories("solar", Some("a"), None)
                .unwrap()
                .is_empty()
        );
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(
            store.matching_memories("lunar", Some("a"), None).unwrap(),
            ["one"]
        );
        store.remove("memories", "one").unwrap();
        assert!(
            store
                .matching_memories("lunar", Some("a"), None)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn orbit_profiles_are_authoritative_and_directories_stay_stable() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_profile(dir.path()).unwrap();
        store.put("orbits", "a", &orbit("a", "Nova")).unwrap();
        store.put("orbits", "b", &orbit("b", "NOVA")).unwrap();
        let a = store.orbit_dir("a").unwrap();
        let b = store.orbit_dir("b").unwrap();
        assert_ne!(a, b);
        assert!(a.join("config.toml").exists());
        assert!(a.join("orbit.sqlite").exists());
        store.put("orbits", "a", &orbit("a", "Renamed")).unwrap();
        assert_eq!(store.orbit_dir("a").unwrap(), a);
        drop(store);
        let path = a.join("config.toml");
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("Renamed", "Hand edited");
        std::fs::write(&path, text).unwrap();
        let store = Store::open_profile(dir.path()).unwrap();
        assert_eq!(
            store.get::<Orbit>("orbits", "a").unwrap().unwrap().name,
            "Hand edited"
        );
    }

    #[test]
    fn private_records_live_in_their_orbit_database_and_batches_stay_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_profile(dir.path()).unwrap();
        store.put("orbits", "a", &orbit("a", "Nova")).unwrap();
        store.put("orbits", "b", &orbit("b", "Lyra")).unwrap();
        let memory = Memory {
            sprite_ids: Vec::new(),
            project_ids: Vec::new(),
            id: "one".into(),
            sprite_id: Some("a".into()),
            project_id: None,
            content: "private lunar geology".into(),
            created_at: now(),
        };
        store.put("memories", "one", &memory).unwrap();
        store
            .put("tasks", "run-a", &serde_json::json!({"spriteId":"a"}))
            .unwrap();
        store
            .put_batch(vec![
                (
                    "runs",
                    "run-a".into(),
                    serde_json::json!({"history_key":"chat_a"}),
                ),
                ("history", "chat_a".into(), serde_json::json!(["private"])),
            ])
            .unwrap();
        assert!(
            store
                .put_batch(vec![
                    ("history", "bad_a".into(), serde_json::json!([])),
                    ("history", "bad_b".into(), serde_json::json!([]))
                ])
                .is_err()
        );
        assert!(store.get::<Value>("history", "bad_a").unwrap().is_none());
        let global = Store::open(&dir.path().join("solar.sqlite")).unwrap();
        assert!(global.get::<Memory>("memories", "one").unwrap().is_none());
        assert!(global.get::<Value>("history", "chat_a").unwrap().is_none());
        let private = Store::open(&store.orbit_dir("a").unwrap().join("orbit.sqlite")).unwrap();
        assert_eq!(
            private
                .get::<Memory>("memories", "one")
                .unwrap()
                .unwrap()
                .content,
            memory.content
        );
        assert_eq!(
            store.matching_memories("lunar", Some("a"), None).unwrap(),
            ["one"]
        );
        assert!(
            store
                .matching_memories("lunar", Some("b"), None)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn invalid_toml_is_preserved_and_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[invalid").unwrap();
        assert!(Store::open_profile(dir.path()).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "[invalid");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_config_and_orbit_directories_are_rejected() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        symlink(target.path(), dir.path().join("orbits")).unwrap();
        assert!(Store::open_profile(dir.path()).is_err());
    }
    #[test]
    fn single_orbit_chats_are_private_and_group_chats_are_shared() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_profile(dir.path()).unwrap();
        store.put("orbits", "a", &orbit("a", "Sol")).unwrap();
        store.put("orbits", "b", &orbit("b", "Lyra")).unwrap();
        store
            .put(
                "conversations",
                "private",
                &serde_json::json!({"spriteIds":["a"]}),
            )
            .unwrap();
        store
            .put(
                "conversations",
                "shared",
                &serde_json::json!({"spriteIds":["a","b"]}),
            )
            .unwrap();
        for conversation_id in ["private", "shared"] {
            store
                .save_message(&Message {
                    id: conversation_id.into(),
                    conversation_id: conversation_id.into(),
                    sprite_id: None,
                    role: "user".into(),
                    content: "hello".into(),
                    created_at: now(),
                    attachments: Vec::new(),
                    tool_activity: None,
                    task_id: None,
                })
                .unwrap();
            assert_eq!(store.messages(conversation_id).unwrap().len(), 1);
        }
        let global = Store::open(&dir.path().join("solar.sqlite")).unwrap();
        assert!(global.messages("private").unwrap().is_empty());
        assert_eq!(global.messages("shared").unwrap().len(), 1);
        let private = Store::open(&store.orbit_dir("a").unwrap().join("orbit.sqlite")).unwrap();
        assert_eq!(private.messages("private").unwrap().len(), 1);
        assert!(private.messages("shared").unwrap().is_empty());
    }

    #[test]
    fn malformed_or_externally_edited_configuration_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_profile(dir.path()).unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[broken").unwrap();
        assert!(
            store
                .put("settings", "app", &crate::model::Settings::default())
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[broken");
        std::fs::remove_file(&path).unwrap();
        drop(store);
        let store = Store::open_profile(dir.path()).unwrap();
        let changed = std::fs::read_to_string(&path)
            .unwrap()
            .replace("maxConcurrent = 2", "maxConcurrent = 3");
        std::fs::write(&path, &changed).unwrap();
        assert!(
            store
                .put("settings", "app", &crate::model::Settings::default())
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), changed);
    }

    #[test]
    fn ambiguous_history_keys_are_rejected_and_mcp_namespaces_cannot_collide() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_profile(dir.path()).unwrap();
        store.put("orbits", "qa", &orbit("qa", "QA")).unwrap();
        store
            .put("orbits", "a_qa", &orbit("a_qa", "Other QA"))
            .unwrap();
        assert!(
            store
                .put("history", "chat_a_qa", &serde_json::json!([]))
                .is_err()
        );
        store
            .put(
                "conversations",
                "chat",
                &serde_json::json!({"spriteIds":["a_qa"]}),
            )
            .unwrap();
        store
            .put("history", "chat_a_qa", &serde_json::json!(["safe"]))
            .unwrap();
        let server = |id: &str| crate::model::McpServer {
            id: id.into(),
            name: "MCP".into(),
            transport: "http".into(),
            command: None,
            args: vec![],
            url: Some("http://localhost/".into()),
            enabled: false,
            connected: false,
            has_credentials: false,
            oauth_connected: false,
            revision: 1,
        };
        store.put("mcp", "My-Server", &server("My-Server")).unwrap();
        assert!(store.put("mcp", "my_server", &server("my_server")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_database_files_are_rejected() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        symlink(outside.path(), dir.path().join("solar.sqlite")).unwrap();
        assert!(Store::open_profile(dir.path()).is_err());
        std::fs::remove_file(dir.path().join("solar.sqlite")).unwrap();
        let store = Store::open_profile(dir.path()).unwrap();
        store.put("orbits", "a", &orbit("a", "Sol")).unwrap();
        let path = store.orbit_dir("a").unwrap().join("orbit.sqlite");
        drop(store);
        std::fs::remove_file(&path).unwrap();
        symlink(outside.path(), &path).unwrap();
        assert!(Store::open_profile(dir.path()).is_err());
    }
    #[test]
    fn deleting_audiences_preserves_remaining_readers_without_making_memories_public() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open_profile(root.path()).unwrap();
        store.put("orbits", "a", &orbit("a", "Nova")).unwrap();
        store.put("orbits", "b", &orbit("b", "Lyra")).unwrap();
        for project in ["p1", "p2"] {
            store.put("projects", project, &serde_json::json!({"id":project,"name":project,"directory":root.path().join(project),"description":""})).unwrap();
        }
        let memory = |id: &str, orbits: Vec<String>, projects: Vec<String>| Memory {
            id: id.into(),
            sprite_id: (orbits.len() == 1).then(|| orbits[0].clone()),
            project_id: (projects.len() == 1).then(|| projects[0].clone()),
            sprite_ids: orbits,
            project_ids: projects,
            content: "Kept private".into(),
            created_at: now(),
        };
        for item in [
            memory("private", vec!["a".into()], vec![]),
            memory("shared", vec!["a".into(), "b".into()], vec![]),
            memory("project-shared", vec![], vec!["p1".into(), "p2".into()]),
            memory("global", vec![], vec![]),
        ] {
            store.put("memories", &item.id, &item).unwrap();
        }
        store.remove("orbits", "a").unwrap();
        assert!(
            store
                .get::<Memory>("memories", "private")
                .unwrap()
                .is_none()
        );
        let shared = store.get::<Memory>("memories", "shared").unwrap().unwrap();
        assert_eq!(shared.sprite_ids(), vec!["b"]);
        assert!(!shared.is_system());
        let main = Store::open(&root.path().join("solar.sqlite")).unwrap();
        assert!(main.get::<Memory>("memories", "shared").unwrap().is_none());
        store.remove("orbits", "b").unwrap();
        assert!(store.get::<Memory>("memories", "shared").unwrap().is_none());
        store.remove("projects", "p1").unwrap();
        let shared = store
            .get::<Memory>("memories", "project-shared")
            .unwrap()
            .unwrap();
        assert_eq!(shared.project_ids(), vec!["p2"]);
        assert!(!shared.is_system());
        store.remove("projects", "p2").unwrap();
        assert!(
            store
                .get::<Memory>("memories", "project-shared")
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .get::<Memory>("memories", "global")
                .unwrap()
                .unwrap()
                .is_system()
        );
    }
}
