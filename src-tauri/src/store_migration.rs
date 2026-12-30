//! Upgrade Solar-owned references without rewriting identifiers or user-supplied text.
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::Value;

#[path = "legacy_tool_data.rs"]
mod tool_data;

const VERSION: i64 = 5;

pub(super) fn upgrade(db: &mut Connection) -> Result<(), String> {
    let version = |db: &Connection| {
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .map_err(|e| e.to_string())
    };
    match version(db)? {
        VERSION => return Ok(()),
        0..=4 => {}
        _ => return Err("This Solar database has an unsupported version".into()),
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    // Another instance may have completed the upgrade while SQLite was granting our write lock.
    match version(&tx)? {
        VERSION => return tx.commit().map_err(|e| e.to_string()),
        0..=4 => {}
        _ => return Err("This Solar database has an unsupported version".into()),
    }
    rename_column(&tx, "model_contexts", "sprite_id", "orbit_id")?;
    rename_column(&tx, "thread_checklists", "sprite_id", "orbit_id")?;
    rename_column(
        &tx,
        "thread_checklists",
        "assigned_sprite_id",
        "assigned_orbit_id",
    )?;
    rename_column(&tx, "task_goals", "sprite_id", "orbit_id")?;
    recreate_owner_indexes(&tx)?;

    for (table, column, kind, filter) in [
        (
            "documents",
            "data",
            "kind",
            "kind IN ('conversations','memories','tasks','routines','shared_folders','skills','project_denials','history','runs','relay_sharing','task_goal_focus','task_jobs')",
        ),
        ("messages", "data", "'messages'", "1"),
        (
            "model_inputs",
            "payload",
            "'model_inputs'",
            "payload IS NOT NULL",
        ),
        ("model_contexts", "messages", "'model_contexts'", "1"),
    ] {
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
                [table],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if exists {
            migrate_rows(&tx, table, column, kind, filter)?;
        }
    }
    tx.pragma_update(None, "user_version", VERSION)
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

fn table_exists(db: &Connection, table: &str) -> Result<bool, String> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [table],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

fn column_exists(db: &Connection, table: &str, column: &str) -> Result<bool, String> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
        params![table, column],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

fn rename_column(db: &Connection, table: &str, old: &str, new: &str) -> Result<(), String> {
    if !table_exists(db, table)? {
        return Ok(());
    }
    let has_old = column_exists(db, table, old)?;
    let has_new = column_exists(db, table, new)?;
    if has_old && has_new {
        return Err(format!("Conflicting {old} and {new} columns in {table}"));
    }
    if has_old {
        db.execute_batch(&format!("ALTER TABLE {table} RENAME COLUMN {old} TO {new}"))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn recreate_owner_indexes(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "DROP INDEX IF EXISTS conversations_by_lead;
         DROP INDEX IF EXISTS checklist_by_thread;
         DROP INDEX IF EXISTS goals_by_thread;",
    )
    .map_err(|e| e.to_string())?;
    if table_exists(db, "documents")? {
        db.execute_batch(
            "CREATE INDEX IF NOT EXISTS conversations_by_lead ON documents(json_extract(data,'$.leadOrbitId')) WHERE kind='conversations';",
        )
        .map_err(|e| e.to_string())?;
    }
    if table_exists(db, "thread_checklists")? && column_exists(db, "thread_checklists", "orbit_id")?
    {
        db.execute_batch(
            "CREATE INDEX IF NOT EXISTS checklist_by_thread ON thread_checklists(conversation_id,orbit_id);",
        )
        .map_err(|e| e.to_string())?;
    }
    if table_exists(db, "task_goals")? && column_exists(db, "task_goals", "orbit_id")? {
        db.execute_batch(
            "CREATE INDEX IF NOT EXISTS goals_by_thread ON task_goals(conversation_id,orbit_id);",
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn migrate_rows(
    db: &Connection,
    table: &str,
    column: &str,
    kind: &str,
    filter: &str,
) -> Result<(), String> {
    // Page IDs first so updates cannot disrupt the scan. Load one actual record at a time:
    // an old in-flight run or transcript entry can contain large tool results and attachments.
    let mut keys = db
        .prepare(&format!(
            "SELECT rowid,{kind} FROM {table} WHERE rowid>=?1 AND {filter} ORDER BY rowid LIMIT 128"
        ))
        .map_err(|e| e.to_string())?;
    let mut read = db
        .prepare(&format!("SELECT {column} FROM {table} WHERE rowid=?1"))
        .map_err(|e| e.to_string())?;
    let mut write = db
        .prepare(&format!("UPDATE {table} SET {column}=?2 WHERE rowid=?1"))
        .map_err(|e| e.to_string())?;
    let mut start = i64::MIN;
    loop {
        let page: Vec<(i64, String)> = keys
            .query_map([start], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        let Some((last, _)) = page.last() else { break };
        let next = last.checked_add(1);
        for (rowid, kind) in page {
            let raw: String = read
                .query_row([rowid], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            let mut value: Value = serde_json::from_str(&raw).map_err(|_| {
                format!("Cannot migrate malformed {kind} record {rowid} in {table}")
            })?;
            let mut changed = migrate_owner(&kind, &mut value)?;
            if matches!(
                kind.as_str(),
                "messages" | "model_inputs" | "model_contexts" | "history" | "runs"
            ) {
                changed |= tool_data::migrate(&kind, &mut value);
            }
            if changed {
                write
                    .execute(params![rowid, value.to_string()])
                    .map_err(|e| e.to_string())?;
            }
        }
        let Some(next) = next else { break };
        start = next;
    }
    Ok(())
}

fn migrate_owner(kind: &str, value: &mut Value) -> Result<bool, String> {
    if kind == "project_denials" {
        let Some(items) = value.as_array_mut() else {
            return Err("Invalid project_denials record in Solar database".into());
        };
        let mut changed = false;
        for item in items {
            changed |= rename_fields(kind, item, &[("spriteId", "orbitId")])?;
        }
        return Ok(changed);
    }
    let keys: &[(&str, &str)] = match kind {
        "conversations" => &[("spriteIds", "orbitIds"), ("leadSpriteId", "leadOrbitId")],
        "memories" => &[("spriteId", "orbitId"), ("spriteIds", "orbitIds")],
        "shared_folders" => &[("spriteIds", "orbitIds"), ("allSprites", "allOrbits")],
        "skills" => &[("spriteIds", "orbitIds")],
        "tasks" | "routines" | "messages" | "model_inputs" | "task_jobs" => {
            &[("spriteId", "orbitId")]
        }
        "relay_sharing" => &[("sprites", "orbits")],
        "task_goal_focus" => &[("sprite", "orbit")],
        _ => return Ok(false),
    };
    let mut changed = rename_fields(kind, value, keys)?;
    if kind == "skills"
        && let Some(record) = value.as_object_mut()
        && record.get("scope").and_then(Value::as_str) == Some("sprite")
    {
        record.insert("scope".into(), "orbit".into());
        changed = true;
    }
    Ok(changed)
}

fn rename_fields(kind: &str, value: &mut Value, keys: &[(&str, &str)]) -> Result<bool, String> {
    let record = value
        .as_object_mut()
        .ok_or_else(|| format!("Invalid {kind} record in Solar database"))?;
    let mut changed = false;
    for &(old, new) in keys {
        if let Some(old_value) = record.remove(old) {
            if record
                .get(new)
                .is_some_and(|existing| existing != &old_value)
            {
                return Err(format!(
                    "Conflicting {old} and {new} in a stored {kind} record"
                ));
            }
            record.insert(new.into(), old_value);
            changed = true;
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::{Conversation, Memory, Routine, SharedFolder},
        store::{Store, tests::orbit},
    };
    use serde_json::json;
    use std::fs;

    fn put(db: &Connection, kind: &str, id: &str, value: &Value) {
        db.execute(
            "INSERT INTO documents(kind,id,data,updated_at) VALUES(?1,?2,?3,'before')",
            params![kind, id, value.to_string()],
        )
        .unwrap();
    }

    #[test]
    fn upgrades_shared_and_private_databases_and_toml_before_routing() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open_profile(root.path()).unwrap();
        store.put("orbits", "halo", &orbit("halo", "Halo")).unwrap();
        let private_dir = store.orbit_dir("halo").unwrap();
        let private_file = private_dir.join("orbit.sqlite");
        let shared_file = root.path().join("solar.sqlite");
        let config = root.path().join("config.toml");
        drop(store);
        let mut legacy_toml = fs::read_to_string(&config)
            .unwrap()
            .replace("version = 3", "version = 2 # keep this comment")
            .replace("shared_folders = []", "")
            .replace("routines = []", "")
            .replace("orbitClusters", "spriteClusters");
        legacy_toml += r#"
[[shared_folders]]
id = "shared"
name = "The text spriteIds belongs to the user"
directory = "/tmp"
mountPath = "shared/example"
"spriteIds" = ["halo"] # keep recipients comment
[[routines]]
id = "daily"
title = "Daily"
spriteId = "halo"
prompt = "Keep spriteId in ordinary text."
intervalMinutes = 30
enabled = false
trigger = "interval"
"#;
        fs::write(&config, &legacy_toml).unwrap();
        let private_config = fs::read_to_string(private_dir.join("config.toml")).unwrap();
        let shared = Connection::open(&shared_file).unwrap();
        let private = Connection::open(&private_file).unwrap();
        for db in [&shared, &private] {
            db.execute_batch("ALTER TABLE model_contexts RENAME COLUMN orbit_id TO sprite_id; PRAGMA user_version=2").unwrap();
        }
        put(
            &shared,
            "conversations",
            "dm",
            &json!({
                "id":"dm", "title":"Private", "spriteIds":["halo"], "leadSpriteId":"halo",
                "createdAt":"before", "projectId":null,
            }),
        );
        put(
            &shared,
            "tasks",
            "task",
            &json!({
                "id":"task", "conversationId":"dm", "spriteId":"halo", "status":"running",
                "summary":"Keep spriteId here.", "createdAt":"before","userMessageId":"input",
            }),
        );
        put(
            &private,
            "memories",
            "memory",
            &json!({
                "id":"memory","spriteId":"halo","spriteIds":["halo"],"projectId":null,"createdAt":"before","content":"Private old fact",
            }),
        );
        private
            .execute(
                "INSERT INTO memory_search(id,content) VALUES('memory','Private old fact')",
                [],
            )
            .unwrap();
        let message = json!({
            "id":"input","conversationId":"dm","spriteId":null,"role":"user","content":"The string spriteId belongs here.","createdAt":"before"
        }).to_string();
        private
            .execute(
                "INSERT INTO messages VALUES('input','dm',?1,'before')",
                [&message],
            )
            .unwrap();
        private.execute("INSERT INTO model_inputs(message_id,conversation_id,payload) VALUES('input','dm',?1)", [&message]).unwrap();
        private.execute("INSERT INTO model_contexts(conversation_id,sprite_id,messages,summary,summary_version)
                         VALUES('dm','halo','[]','keep spriteId in summary','v')", []).unwrap();
        drop((shared, private));

        for _ in 0..2 {
            let store = Store::open_profile(root.path()).unwrap();
            let dm: Conversation = store.get("conversations", "dm").unwrap().unwrap();
            assert_eq!(dm.orbit_ids, ["halo"]);
            assert_eq!(dm.lead_orbit_id, "halo");
            assert_eq!(store.orbit_dir("halo").unwrap(), private_dir);
            assert_eq!(
                store.messages("dm").unwrap()[0].content,
                "The string spriteId belongs here."
            );
            assert_eq!(store.model_inputs("dm", None, "input").unwrap().len(), 1);
            assert_eq!(
                store.model_context("dm", "halo").unwrap().summary,
                "keep spriteId in summary"
            );
            assert_eq!(
                store
                    .get::<Memory>("memories", "memory")
                    .unwrap()
                    .unwrap()
                    .orbit_ids(),
                ["halo"]
            );
            assert_eq!(
                store
                    .matching_memories("Private", Some("halo"), None)
                    .unwrap(),
                ["memory"]
            );
            assert_eq!(
                store
                    .get::<Routine>("routines", "daily")
                    .unwrap()
                    .unwrap()
                    .orbit_id,
                "halo"
            );
            assert_eq!(
                store
                    .get::<SharedFolder>("shared_folders", "shared")
                    .unwrap()
                    .unwrap()
                    .orbit_ids,
                ["halo"]
            );
            let private = Connection::open(&private_file).unwrap();
            let names: i64 = private.query_row("SELECT count(*) FROM pragma_table_info('model_contexts') WHERE name='sprite_id'", [], |r|r.get(0)).unwrap();
            assert_eq!(names, 0);
            assert_eq!(
                private
                    .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                5
            );
            let values: (String, String, String) = private
                .query_row(
                    "SELECT (SELECT data FROM documents WHERE kind='memories' AND id='memory'),
                        (SELECT data FROM messages WHERE id='input'),
                        (SELECT payload FROM model_inputs WHERE message_id='input')",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            for value in [values.0, values.1, values.2] {
                let value: Value = serde_json::from_str(&value).unwrap();
                assert!(value.get("orbitId").is_some());
                assert!(value.get("spriteId").is_none() && value.get("spriteIds").is_none());
            }
            let shared = Connection::open(&shared_file).unwrap();
            let task: String = shared
                .query_row(
                    "SELECT data FROM documents WHERE kind='tasks' AND id='task'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&task).unwrap()["orbitId"],
                "halo"
            );
            let central_private: i64 = shared
                .query_row(
                    "SELECT count(*) FROM documents WHERE kind='memories' AND id='memory'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(central_private, 0);
        }
        let text = fs::read_to_string(config).unwrap();
        assert!(text.contains("version = 3 # keep this comment"));
        assert!(text.contains("orbitIds = [\"halo\"] # keep recipients comment"));
        assert!(text.contains("orbitId = \"halo\""));
        assert!(text.contains("Keep spriteId in ordinary text."));
        assert!(text.contains("The text spriteIds belongs to the user"));
        assert_eq!(
            fs::read_to_string(private_dir.join("config.toml")).unwrap(),
            private_config
        );
    }

    #[test]
    fn conflicting_owners_roll_back_columns_records_and_version() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA user_version=2;
            CREATE TABLE model_contexts(conversation_id TEXT, sprite_id TEXT, messages TEXT, PRIMARY KEY(conversation_id,sprite_id));
            CREATE TABLE documents(kind TEXT, id TEXT, data TEXT, updated_at TEXT, PRIMARY KEY(kind,id));").unwrap();
        put(&db, "tasks", "first", &json!({"spriteId":"one"}));
        put(
            &db,
            "tasks",
            "conflict",
            &json!({"spriteId":"one","orbitId":"two"}),
        );
        assert!(upgrade(&mut db).unwrap_err().contains("Conflicting"));
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
        db.prepare("SELECT sprite_id FROM model_contexts").unwrap();
        let id: String = db
            .query_row(
                "SELECT json_extract(data,'$.spriteId') FROM documents WHERE id='first'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(id, "one");
    }

    #[test]
    fn old_ipc_owner_fields_cannot_turn_a_private_memory_into_a_system_memory() {
        let memory =
            json!({"id":"private","spriteId":"halo","content":"Private fact","createdAt":"now"});
        let memory: Memory = serde_json::from_value(memory).unwrap();
        assert_eq!(memory.orbit_id.as_deref(), Some("halo"));
        assert!(!memory.is_system());
        let folder = json!({"id":"share","name":"Share","directory":"/tmp","mountPath":"shared/tmp","spriteIds":["halo"]});
        let folder: SharedFolder = serde_json::from_value(folder).unwrap();
        assert_eq!(folder.orbit_ids, ["halo"]);
        assert!(!folder.all_orbits);
    }

    #[test]
    fn master_config_with_conflicting_ids_stays_intact() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        let original =
            "version = 2\n[[shared_folders]]\nspriteIds=['old']\norbitIds=['different']\n";
        fs::write(&path, original).unwrap();
        assert!(
            Store::open_profile(root.path())
                .err()
                .unwrap()
                .contains("Conflicting")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn schema_four_upgrade_from_version_three_is_safe_and_idempotent() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open_profile(root.path()).unwrap();
        store.put("orbits", "halo", &orbit("halo", "Halo")).unwrap();
        drop(store);

        let db = Connection::open(root.path().join("solar.sqlite")).unwrap();
        db.execute(
            "INSERT INTO documents(kind,id,data,updated_at) VALUES('relay_sharing','work',?1,'before')
             ON CONFLICT(kind,id) DO UPDATE SET data=excluded.data",
            params![json!({"sprites":["halo"],"teams":[]}).to_string()],
        )
        .unwrap();
        db.execute_batch("PRAGMA user_version=3;").unwrap();
        drop(db);

        for _ in 0..2 {
            let store = Store::open_profile(root.path()).unwrap();
            let grants: Value = store.get("relay_sharing", "work").unwrap().unwrap();
            assert_eq!(grants["orbits"], json!(["halo"]));
            assert!(grants.get("sprites").is_none());
            drop(store);
            let db = Connection::open(root.path().join("solar.sqlite")).unwrap();
            assert_eq!(
                db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                5
            );
        }
    }

    #[test]
    fn schema_five_rewrites_sprite_era_goal_focus_and_jobs_after_an_in_place_upgrade() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open_profile(root.path()).unwrap();
        store.put("orbits", "halo", &orbit("halo", "Halo")).unwrap();
        drop(store);

        let db = Connection::open(root.path().join("solar.sqlite")).unwrap();
        let focus = json!({
            "id": "goal-halo",
            "sprite": "halo",
            "origin": "7c2e1d0a-4b5f-4a19-9c8e-1234567890ab"
        });
        let job = json!({
            "taskId": "run-halo",
            "conversationId": "7c2e1d0a-4b5f-4a19-9c8e-1234567890ab",
            "spriteId": "halo",
            "id": "grant-halo",
            "authorized": true,
            "paused": false,
            "attempts": {}
        });
        put(&db, "task_goal_focus", "dm-halo", &focus);
        put(&db, "task_jobs", "run-halo", &job);
        db.execute_batch("PRAGMA user_version=4;").unwrap();
        drop(db);

        let store = Store::open_profile(root.path()).unwrap();
        let migrated_focus: Value = store.get("task_goal_focus", "dm-halo").unwrap().unwrap();
        assert_eq!(migrated_focus["orbit"], "halo");
        assert!(migrated_focus.get("sprite").is_none());
        let migrated_job: Value = store.get("task_jobs", "run-halo").unwrap().unwrap();
        assert_eq!(migrated_job["orbitId"], "halo");
        assert!(migrated_job.get("spriteId").is_none());
        drop(store);

        let db = Connection::open(root.path().join("solar.sqlite")).unwrap();
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            5
        );
    }
}
