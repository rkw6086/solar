//! Derived memory embeddings live beside their source records.
use super::{Store, query_document};
use crate::model::Memory;
use rusqlite::{Connection, ffi, params};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::OnceLock};

pub(super) fn register_extension() -> Result<(), String> {
    static REGISTERED: OnceLock<i32> = OnceLock::new();
    let code = *REGISTERED.get_or_init(|| {
        // sqlite-vec's crate exposes the C entry point without its arguments.
        // This is the entry point signature that SQLite supplies at open.
        unsafe {
            ffi::sqlite3_auto_extension(Some(std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(
                    *mut ffi::sqlite3,
                    *mut *mut std::ffi::c_char,
                    *const ffi::sqlite3_api_routines,
                ) -> std::ffi::c_int,
            >(
                sqlite_vec::sqlite3_vec_init as *const ()
            )))
        }
    });
    if code == ffi::SQLITE_OK {
        Ok(())
    } else {
        Err(format!("Could not register SQLite vector search ({code})"))
    }
}

pub(super) fn initialize(db: &mut Connection) -> Result<(), String> {
    let tx = db.transaction().map_err(|error| error.to_string())?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS memory_embeddings (
             id TEXT PRIMARY KEY,
             model TEXT NOT NULL,
             content_hash TEXT NOT NULL,
             embedding BLOB NOT NULL CHECK(
                 typeof(embedding)='blob' AND length(embedding)>0 AND length(embedding)%4=0
             )
         ) WITHOUT ROWID;
         CREATE TRIGGER IF NOT EXISTS memory_embedding_on_delete
             AFTER DELETE ON documents WHEN old.kind='memories'
             BEGIN DELETE FROM memory_embeddings WHERE id=old.id; END;
         CREATE TRIGGER IF NOT EXISTS memory_embedding_on_edit
             AFTER UPDATE OF data ON documents WHEN new.kind='memories'
             AND json_extract(new.data,'$.content') IS NOT json_extract(old.data,'$.content')
             BEGIN DELETE FROM memory_embeddings WHERE id=old.id; END;",
    )
    .map_err(|error| error.to_string())?;
    tx.commit().map_err(|error| error.to_string())
}

pub(super) fn keyword_query(query: &str) -> String {
    query
        .split_whitespace()
        .take(12)
        .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" OR ")
}

fn vector_bytes(embedding: &[f32]) -> Result<Vec<u8>, String> {
    if embedding.iter().any(|value| !value.is_finite())
        || embedding.iter().all(|value| *value == 0.0)
    {
        return Err("Memory embedding is empty, zero, or non-finite".into());
    }
    Ok(embedding
        .iter()
        .flat_map(|value| value.to_ne_bytes())
        .collect())
}

fn content_hash(content: &str) -> String {
    format!("{:x}", Sha256::digest(content.as_bytes()))
}

impl Store {
    pub(crate) fn has_saved_memories(&self) -> Result<bool, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let private = state.sprite_ids();
        for owner in std::iter::once(None).chain(private.iter().map(|id| Some(id.as_str()))) {
            let exists = state
                .connection(owner)?
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM documents WHERE kind='memories')",
                    [],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(|error| error.to_string())?;
            if exists {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn pending_memory_embeddings(
        &self,
        model: &str,
        limit: usize,
    ) -> Result<Vec<Memory>, String> {
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let mut pending = Vec::new();
        let private = state.sprite_ids();
        let profile = state.profile.is_some();
        for owner in std::iter::once(None).chain(private.iter().map(|id| Some(id.as_str()))) {
            let remaining = limit - pending.len();
            if remaining == 0 {
                break;
            }
            let mut stmt = state
                .connection(owner)?
                .prepare(
                    "SELECT d.data FROM documents d
                     LEFT JOIN memory_embeddings e ON e.id=d.id AND e.model=?1
                     WHERE d.kind='memories' AND e.id IS NULL
                       AND (?3=0 OR json_extract(d.data,'$.spriteId') IS ?4)
                     ORDER BY d.id LIMIT ?2",
                )
                .map_err(|error| error.to_string())?;
            // A stranded copy with mismatched physical ownership cannot receive
            // a derived row. Leave its original text intact and read past it.
            let rows = stmt
                .query_map(params![model, remaining, profile, owner], |row| {
                    row.get::<_, String>(0)
                })
                .map_err(|error| error.to_string())?;
            for row in rows {
                let memory = serde_json::from_str(&row.map_err(|error| error.to_string())?)
                    .map_err(|_| "Invalid stored memory")?;
                pending.push(memory);
            }
        }
        Ok(pending)
    }

    pub(crate) fn save_memory_embedding(
        &self,
        memory: &Memory,
        model: &str,
        embedding: &[f32],
    ) -> Result<bool, String> {
        let bytes = vector_bytes(embedding)?;
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let owner = memory
            .sprite_id
            .as_deref()
            .filter(|_| state.profile.is_some());
        if let Some(owner) = owner
            && !state
                .profile
                .as_ref()
                .is_some_and(|profile| profile.locations().contains_key(owner))
        {
            return Ok(false);
        }
        let db = state.connection(owner)?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let Some(current) = query_document(&tx, "memories", &memory.id)? else {
            return Ok(false);
        };
        let current: Memory =
            serde_json::from_str(&current.data).map_err(|_| "Invalid stored memory")?;
        if current.content != memory.content || current.sprite_id != memory.sprite_id {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO memory_embeddings(id,model,content_hash,embedding) VALUES(?1,?2,?3,?4)
             ON CONFLICT(id) DO UPDATE SET model=excluded.model,content_hash=excluded.content_hash,
                 embedding=excluded.embedding",
            params![memory.id, model, content_hash(&memory.content), bytes],
        )
        .map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(true)
    }

    pub(crate) fn rank_memory_embeddings(
        &self,
        eligible: &[Memory],
        model: &str,
        embedding: &[f32],
        limit: usize,
    ) -> Result<Vec<(String, f32)>, String> {
        let bytes = vector_bytes(embedding)?;
        let matches = self.rank_memory_rows(eligible, limit, |db, memories| {
            let choices: Vec<_> = memories
                .iter()
                .map(|memory| (&memory.id, content_hash(&memory.content)))
                .collect();
            let choices = serde_json::to_string(&choices).map_err(|error| error.to_string())?;
            rank_rows(
                db,
                "SELECT e.id, vec_distance_cosine(e.embedding, ?2) AS distance
                 FROM json_each(?1) AS allowed
                 JOIN memory_embeddings e ON e.id = json_extract(allowed.value,'$[0]')
                 JOIN documents d ON d.kind='memories' AND d.id=e.id
                 WHERE e.model=?3 AND length(e.embedding)=length(?2)
                    AND e.content_hash=json_extract(allowed.value,'$[1]')
                 ORDER BY distance, e.id LIMIT ?4",
                params![choices, bytes, model, limit],
            )
        })?;
        Ok(matches
            .into_iter()
            .map(|(id, distance)| (id, distance as f32))
            .collect())
    }

    pub(crate) fn rank_memory_keywords(
        &self,
        eligible: &[Memory],
        query: &str,
        limit: usize,
    ) -> Result<Vec<String>, String> {
        let query = keyword_query(query);
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let matches = self.rank_memory_rows(eligible, limit, |db, memories| {
            let ids: Vec<_> = memories.iter().map(|memory| &memory.id).collect();
            let ids = serde_json::to_string(&ids).map_err(|error| error.to_string())?;
            rank_rows(
                db,
                "SELECT memory_search.id, bm25(memory_search) AS score
                 FROM memory_search
                 JOIN documents d ON d.kind='memories' AND d.id=memory_search.id
                 WHERE memory_search MATCH ?1 AND memory_search.id IN (SELECT value FROM json_each(?2))
                 ORDER BY score, memory_search.id LIMIT ?3",
                params![query, ids, limit],
            )
        })?;
        Ok(matches.into_iter().map(|(id, _)| id).collect())
    }

    // These candidates have already been scoped by the task's complete audience.
    // Keep the cutoff inside that set in each DB, then merge the bounded results.
    fn rank_memory_rows(
        &self,
        eligible: &[Memory],
        limit: usize,
        search: impl Fn(&Connection, &[&Memory]) -> Result<Vec<(String, f64)>, String>,
    ) -> Result<Vec<(String, f64)>, String> {
        if limit == 0 || eligible.is_empty() {
            return Ok(Vec::new());
        }
        let mut state = self.0.lock().map_err(|_| "Database lock unavailable")?;
        let mut groups: BTreeMap<Option<&str>, Vec<&Memory>> = BTreeMap::new();
        for memory in eligible {
            let owner = memory
                .sprite_id
                .as_deref()
                .filter(|_| state.profile.is_some());
            groups.entry(owner).or_default().push(memory);
        }
        let mut hits = Vec::new();
        for (owner, memories) in groups {
            if let Some(owner) = owner
                && !state
                    .profile
                    .as_ref()
                    .is_some_and(|profile| profile.locations().contains_key(owner))
            {
                continue;
            }
            hits.extend(search(state.connection(owner)?, &memories)?);
        }
        hits.sort_by(|(left_id, left), (right_id, right)| {
            left.total_cmp(right).then_with(|| left_id.cmp(right_id))
        });
        hits.truncate(limit);
        Ok(hits)
    }
}

fn rank_rows(
    db: &Connection,
    sql: &str,
    parameters: impl rusqlite::Params,
) -> Result<Vec<(String, f64)>, String> {
    db.prepare(sql)
        .map_err(|error| error.to_string())?
        .query_map(parameters, |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|error| error.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::now, store::tests::orbit};

    const MODEL: &str = "fixture-v1";

    fn memory(id: &str, content: &str, owner: Option<&str>) -> Memory {
        Memory {
            id: id.into(),
            content: content.into(),
            sprite_id: owner.map(str::to_owned),
            sprite_ids: owner.into_iter().map(str::to_owned).collect(),
            project_id: None,
            project_ids: Vec::new(),
            created_at: now(),
        }
    }

    #[test]
    fn indexes_an_existing_record_and_retries_after_an_edit_or_model_change() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("before.sqlite");
        let original = memory("preferences", "Keep invoices on Fridays", None);
        {
            // A pre-extension profile already has its original memory rows.
            let db = Connection::open(&path).unwrap();
            db.execute_batch(
                "CREATE TABLE documents(kind TEXT,id TEXT,data TEXT,updated_at TEXT,PRIMARY KEY(kind,id));
                 CREATE VIRTUAL TABLE memory_search USING fts5(id UNINDEXED, content);
                 PRAGMA user_version=2;",
            )
            .unwrap();
            db.execute(
                "INSERT INTO documents VALUES('memories',?1,?2,?3)",
                params![
                    original.id,
                    serde_json::to_string(&original).unwrap(),
                    original.created_at,
                ],
            )
            .unwrap();
            db.execute(
                "INSERT INTO memory_search VALUES(?1,?2)",
                params![original.id, original.content],
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let pending = store.pending_memory_embeddings(MODEL, 1).unwrap();
        assert_eq!(pending[0].content, original.content);
        assert_eq!(
            store.rank_memory_keywords(&pending, "invoices", 1).unwrap(),
            ["preferences"]
        );
        assert!(
            store
                .save_memory_embedding(&original, MODEL, &[1.0, 0.0])
                .unwrap()
        );
        assert!(
            store
                .pending_memory_embeddings(MODEL, 1)
                .unwrap()
                .is_empty()
        );
        drop(store);

        let store = Store::open(&path).unwrap();
        assert!(
            store
                .pending_memory_embeddings(MODEL, 1)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .pending_memory_embeddings("fixture-v2", 1)
                .unwrap()
                .len(),
            1
        );
        let hits = store
            .rank_memory_embeddings(&pending, MODEL, &[1.0, 0.0], 1)
            .unwrap();
        assert_eq!(hits, [("preferences".to_owned(), 0.0)]);

        let mut edited = original.clone();
        edited.content = "Send invoices every Tuesday".into();
        store.put("memories", &edited.id, &edited).unwrap();
        assert!(
            !store
                .save_memory_embedding(&original, MODEL, &[1.0, 0.0])
                .unwrap()
        );
        assert!(
            store
                .rank_memory_embeddings(&pending, MODEL, &[1.0, 0.0], 1)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store.pending_memory_embeddings(MODEL, 1).unwrap()[0].content,
            edited.content
        );
        assert!(
            store
                .save_memory_embedding(&edited, MODEL, &[0.0, 1.0])
                .unwrap()
        );
        store.remove("memories", &edited.id).unwrap();
        assert!(
            !store
                .save_memory_embedding(&edited, MODEL, &[0.0, 1.0])
                .unwrap()
        );
        let db = Connection::open(&path).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM memory_embeddings", [], |r| r
                .get::<_, u32>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn ranks_only_eligible_memories_and_keeps_their_vectors_with_their_owners() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open_profile(root.path()).unwrap();
        for owner in ["halo", "aurora"] {
            store.put("orbits", owner, &orbit(owner, owner)).unwrap();
        }
        let mut private = memory("private", "Solar platform", Some("halo"));
        let public = memory("public", "Solar platform release testing", None);
        let inaccessible = memory("other", "Solar", Some("aurora"));
        let mut restricted_project = memory("restricted-project", "Solar", None);
        restricted_project.project_id = Some("restricted".into());
        for (source, vector) in [
            (&private, [0.0, 1.0]),
            (&public, [0.8, 0.6]),
            (&inaccessible, [1.0, 0.0]),
            (&restricted_project, [1.0, 0.0]),
        ] {
            store.put("memories", &source.id, source).unwrap();
            assert!(store.save_memory_embedding(source, MODEL, &vector).unwrap());
        }
        let eligible = [private.clone(), public.clone()];
        let hits = store
            .rank_memory_embeddings(&eligible, MODEL, &[1.0, 0.0], 1)
            .unwrap();
        assert_eq!(hits[0].0, public.id);
        let hits = store.rank_memory_keywords(&eligible, "solar", 2).unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits.contains(&private.id) && hits.contains(&public.id));
        let old_copy = private.clone();
        private.sprite_id = None;
        private.sprite_ids.clear();
        store.put("memories", &private.id, &private).unwrap();
        assert!(
            !store
                .save_memory_embedding(&old_copy, MODEL, &[0.0, 1.0])
                .unwrap()
        );
        let pending = store.pending_memory_embeddings(MODEL, 8).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, private.id);
        assert_eq!(pending[0].sprite_id, None);

        store.reset_orbit_data("aurora").unwrap();
        let db = Connection::open(store.orbit_dir("aurora").unwrap().join("orbit.sqlite")).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM memory_embeddings", [], |r| r
                .get::<_, u32>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn interrupted_scope_move_copies_cannot_block_the_pending_batch() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open_profile(root.path()).unwrap();
        assert!(!store.has_saved_memories().unwrap());
        store.put("orbits", "halo", &orbit("halo", "Halo")).unwrap();
        let old = memory("moving", "Previous copy", None);
        let moved = memory("moving", "New private copy", Some("halo"));
        store.put("memories", &old.id, &old).unwrap();
        {
            // Create the second copy as the copy-first operation does before
            // it removes the first location.
            let mut state = store.0.lock().unwrap();
            super::super::put_documents(
                state.connection(Some("halo")).unwrap(),
                vec![(
                    "memories",
                    moved.id.clone(),
                    serde_json::to_value(&moved).unwrap(),
                )],
            )
            .unwrap();
        }
        for source in [old, moved] {
            let batch = store.pending_memory_embeddings(MODEL, 1).unwrap();
            assert_eq!(batch[0].content, source.content);
            assert!(
                store
                    .save_memory_embedding(&batch[0], MODEL, &[1.0, 0.0])
                    .unwrap()
            );
        }
        assert!(
            store
                .pending_memory_embeddings(MODEL, 1)
                .unwrap()
                .is_empty()
        );
        assert!(store.has_saved_memories().unwrap());
    }
}
