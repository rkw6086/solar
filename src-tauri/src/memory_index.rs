use solar_providers::LocalMemoryEmbedder;
use std::path::Path;

#[cfg(any(feature = "desktop", test))]
mod worker {
    use super::MemoryIndex;
    use crate::engine::Engine;
    use solar_providers::MEMORY_EMBEDDING_MODEL;
    use std::sync::Weak;
    #[cfg(feature = "desktop")]
    use std::{sync::Arc, time::Duration};

    const BATCH_SIZE: usize = 8;
    #[cfg(feature = "desktop")]
    const RECHECK_DELAY: Duration = Duration::from_secs(30);
    #[cfg(feature = "desktop")]
    const RETRY_DELAY: Duration = Duration::from_secs(120);

    #[cfg(feature = "desktop")]
    impl Engine {
        pub(crate) fn start_memory_index(self: &Arc<Self>) {
            let engine = Arc::downgrade(self);
            let index = self.memory_index.clone();
            tokio::spawn(async move {
                while engine.strong_count() != 0 {
                    let indexed = tokio::select! {
                        biased;
                        _ = index.stopped.cancelled() => break,
                        result = index_batch(&engine, &index) => result,
                    };
                    match indexed {
                        Ok(true) => tokio::task::yield_now().await,
                        Ok(false) => {
                            tokio::select! {
                                _ = index.stopped.cancelled() => break,
                                _ = index.changed.notified() => {}
                                _ = tokio::time::sleep(RECHECK_DELAY) => {}
                            }
                        }
                        Err(error) => {
                            eprintln!("Solar memory indexing will retry: {error}");
                            tokio::select! {
                                _ = index.stopped.cancelled() => break,
                                _ = tokio::time::sleep(RETRY_DELAY) => {}
                            }
                        }
                    }
                }
            });
        }
    }

    async fn index_batch(engine: &Weak<Engine>, index: &MemoryIndex) -> Result<bool, String> {
        let (batch, load_existing_index) = {
            let Some(engine) = engine.upgrade() else {
                return Ok(false);
            };
            if engine.ensure_running().is_err() {
                return Ok(false);
            }
            let batch = engine
                .store
                .pending_memory_embeddings(MEMORY_EMBEDDING_MODEL, BATCH_SIZE)?;
            let load_existing_index = batch.is_empty()
                && !index.embedder.is_ready()
                && engine.store.has_saved_memories()?;
            (batch, load_existing_index)
        };
        if batch.is_empty() {
            if load_existing_index {
                index.embedder.prepare().await?;
            }
            return Ok(false);
        }

        let embeddings = index
            .embedder
            .embed(batch.iter().map(|memory| memory.content.clone()).collect())
            .await?;
        let Some(engine) = engine.upgrade() else {
            return Ok(false);
        };
        if engine.ensure_running().is_err() || index.stopped.is_cancelled() {
            return Ok(false);
        }
        if embeddings.len() != batch.len() {
            return Err("The local embedding model returned an incomplete batch.".into());
        }
        let mut indexed = false;
        for (memory, embedding) in batch.iter().zip(&embeddings) {
            // The stored text or owner may have changed while inference ran.
            indexed |=
                engine
                    .store
                    .save_memory_embedding(memory, MEMORY_EMBEDDING_MODEL, embedding)?;
        }
        Ok(indexed)
    }

    #[cfg(test)]
    #[tokio::test]
    #[ignore = "requires the verified local model in SOLAR_EMBEDDING_TEST_CACHE"]
    async fn backfills_existing_memory_and_loads_the_index_after_restart() {
        use crate::model::Memory;
        use std::{fs, path::PathBuf, sync::Arc};

        let cache = PathBuf::from(std::env::var_os("SOLAR_EMBEDDING_TEST_CACHE").unwrap());
        let profile = tempfile::tempdir().unwrap();
        let model_dir = profile.path().join("models").join("memory");
        fs::create_dir_all(&model_dir).unwrap();
        for asset in ["config.json", "tokenizer.json", "model.safetensors"] {
            fs::copy(cache.join(asset), model_dir.join(asset)).unwrap();
        }
        let engine = Engine::open(profile.path().into()).unwrap();
        let memory = engine
            .save_memory(Memory {
                id: "existing-invoicing".into(),
                content: "Only send bills to customers on Fridays.".into(),
                sprite_id: None,
                sprite_ids: Vec::new(),
                project_id: None,
                project_ids: Vec::new(),
                created_at: String::new(),
            })
            .unwrap();
        drop(engine);

        let engine = Engine::open(profile.path().into()).unwrap();
        assert!(
            index_batch(&Arc::downgrade(&engine), &engine.memory_index)
                .await
                .unwrap()
        );
        assert_eq!(engine.memories(None, None).unwrap()[0].id, memory.id);
        drop(engine);

        let engine = Engine::open(profile.path().into()).unwrap();
        assert!(!engine.memory_index.embedder.is_ready());
        assert!(
            !index_batch(&Arc::downgrade(&engine), &engine.memory_index)
                .await
                .unwrap()
        );
        assert!(engine.memory_index.embedder.is_ready());
        let query = engine
            .memory_index
            .embedder
            .embed(vec!["When should I invoice clients?".into()])
            .await
            .unwrap();
        let hits = engine
            .store
            .rank_memory_embeddings(&[memory.clone()], MEMORY_EMBEDDING_MODEL, &query[0], 1)
            .unwrap();
        assert_eq!(hits[0].0, memory.id);
        assert!(hits[0].1 <= 0.72, "paraphrase distance was {}", hits[0].1);
    }
}

pub(crate) struct MemoryIndex {
    pub(crate) embedder: LocalMemoryEmbedder,
    #[cfg(feature = "desktop")]
    pub(crate) changed: tokio::sync::Notify,
    #[cfg(any(feature = "desktop", test))]
    pub(crate) stopped: tokio_util::sync::CancellationToken,
}

impl MemoryIndex {
    pub(crate) fn new(data_dir: &Path) -> Self {
        Self {
            embedder: LocalMemoryEmbedder::new(data_dir.join("models").join("memory")),
            #[cfg(feature = "desktop")]
            changed: tokio::sync::Notify::new(),
            #[cfg(any(feature = "desktop", test))]
            stopped: tokio_util::sync::CancellationToken::new(),
        }
    }
}
