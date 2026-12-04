//! Local sentence embeddings for Solar's memory index. Only fixed model assets
//! are downloaded. Memory text and search queries stay in this process.

use candle_core::{Device, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::bert::{BertModel, Config, DTYPE};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokenizers::{Tokenizer, TruncationParams};
use tokio::sync::{Mutex, OnceCell};

const REVISION: &str = "1110a243fdf4706b3f48f1d95db1a4f5529b4d41";
const MODEL_URL: &str = "https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/resolve";
pub const MEMORY_EMBEDDING_MODEL: &str =
    "all-MiniLM-L6-v2@1110a243fdf4706b3f48f1d95db1a4f5529b4d41-mean-v1";
pub const MEMORY_EMBEDDING_DIMENSIONS: usize = 384;

// The sentence-transformers configuration uses 256 wordpieces. Overlap the
// model windows so longer notes can still contribute their later sentences.
const WINDOW_TOKENS: usize = 256;
const WINDOW_OVERLAP: usize = 32;
const MAX_TEXT_BYTES: usize = 16_000;

struct Asset {
    name: &'static str,
    bytes: usize,
    sha256: &'static str,
}

impl Asset {
    fn valid(&self, bytes: &[u8]) -> bool {
        bytes.len() == self.bytes && format!("{:x}", Sha256::digest(bytes)) == self.sha256
    }

    fn read_cached(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if file.metadata()?.len() != self.bytes as u64 {
            return Ok(None);
        }
        let mut bytes = Vec::with_capacity(self.bytes);
        file.take((self.bytes + 1) as u64).read_to_end(&mut bytes)?;
        Ok(self.valid(&bytes).then_some(bytes))
    }
}

const CONFIG: Asset = Asset {
    name: "config.json",
    bytes: 612,
    sha256: "953f9c0d463486b10a6871cc2fd59f223b2c70184f49815e7efbcab5d8908b41",
};
const TOKENIZER: Asset = Asset {
    name: "tokenizer.json",
    bytes: 466_247,
    sha256: "be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037",
};
const WEIGHTS: Asset = Asset {
    name: "model.safetensors",
    bytes: 90_868_376,
    sha256: "53aa51172d142c89d9012cce15ae4d6cc0ca6895895114379cacb4fab128d9db",
};

#[derive(Clone)]
pub struct LocalMemoryEmbedder(Arc<EmbeddingState>);

struct EmbeddingState {
    cache_dir: PathBuf,
    model: OnceCell<Arc<SentenceModel>>,
    // Backfill and foreground queries use the same small CPU pool and take
    // turns. Retain the lease in the blocking job if an async caller cancels.
    inference: Arc<Mutex<()>>,
}

impl LocalMemoryEmbedder {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self(Arc::new(EmbeddingState {
            cache_dir,
            model: OnceCell::new(),
            inference: Arc::new(Mutex::new(())),
        }))
    }

    pub fn is_ready(&self) -> bool {
        self.0.model.initialized()
    }

    pub async fn prepare(&self) -> Result<(), String> {
        self.model().await.map(|_| ())
    }

    pub async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>, String> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let model = self.model().await?.clone();
        let lease = self.0.inference.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            model
                .pool
                .install(|| texts.iter().map(|text| model.embed(text)).collect())
        })
        .await
        .map_err(|_| "The local memory embedding task stopped unexpectedly".to_owned())?
    }

    async fn model(&self) -> Result<&Arc<SentenceModel>, String> {
        self.0
            .model
            .get_or_try_init(|| SentenceModel::prepare(&self.0.cache_dir))
            .await
    }
}

struct SentenceModel {
    bert: BertModel,
    tokenizer: Tokenizer,
    pool: rayon::ThreadPool,
}

impl SentenceModel {
    async fn prepare(cache_dir: &Path) -> Result<Arc<Self>, String> {
        let config = load_asset(cache_dir, &CONFIG).await?;
        let tokenizer = load_asset(cache_dir, &TOKENIZER).await?;
        let weights = load_asset(cache_dir, &WEIGHTS).await?;
        tokio::task::spawn_blocking(move || Self::new(&config, &tokenizer, weights).map(Arc::new))
            .await
            .map_err(|_| "The local memory model could not finish loading".to_owned())?
    }

    fn new(config: &[u8], tokenizer: &[u8], weights: Vec<u8>) -> Result<Self, String> {
        let config: Config = serde_json::from_slice(config)
            .map_err(|_| "The memory model configuration is invalid".to_owned())?;
        let mut tokenizer = Tokenizer::from_bytes(tokenizer)
            .map_err(|_| "The memory model tokenizer is invalid".to_owned())?;
        tokenizer.with_padding(None);
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: WINDOW_TOKENS,
                stride: WINDOW_OVERLAP,
                ..Default::default()
            }))
            .map_err(|_| "The memory model tokenizer could not be configured".to_owned())?;
        let variables = VarBuilder::from_buffered_safetensors(weights, DTYPE, &Device::Cpu)
            .map_err(|_| "The memory model weights are invalid".to_owned())?;
        let bert = BertModel::load(variables, &config)
            .map_err(|_| "The local memory model could not be initialized".to_owned())?;
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .thread_name(|i| format!("solar-memory-embedding-{i}"))
            .build()
            .map_err(|_| "The local memory embedding workers could not start".to_owned())?;
        Ok(Self {
            bert,
            tokenizer,
            pool,
        })
    }

    fn embed(&self, text: &str) -> Result<Vec<f32>, String> {
        let text = &text[..text.floor_char_boundary(MAX_TEXT_BYTES.min(text.len()))];
        let encoding = self
            .tokenizer
            .encode(text, true)
            .map_err(|_| "The memory tokenizer could not encode text".to_owned())?;
        let mut sums = vec![0.0f32; MEMORY_EMBEDDING_DIMENSIONS];
        for (index, window) in std::iter::once(&encoding)
            .chain(encoding.get_overflowing())
            .enumerate()
        {
            let tokens = window.get_ids();
            let embedding = self
                .embed_window(tokens, window.get_type_ids())
                .map_err(|_| "The local memory model could not embed text".to_owned())?;
            if embedding.len() != MEMORY_EMBEDDING_DIMENSIONS {
                return Err("The local memory model returned an invalid embedding size".into());
            }
            let weight = if index == 0 {
                tokens.len()
            } else {
                tokens.len().saturating_sub(WINDOW_OVERLAP + 2).max(1)
            } as f32;
            for (sum, value) in sums.iter_mut().zip(embedding) {
                *sum += value * weight;
            }
        }
        let norm = sums.iter().map(|value| value * value).sum::<f32>().sqrt();
        if !norm.is_finite() || norm <= f32::EPSILON {
            return Err("The local memory model returned an invalid embedding".into());
        }
        for value in &mut sums {
            *value /= norm;
        }
        Ok(sums)
    }

    fn embed_window(&self, tokens: &[u32], types: &[u32]) -> candle_core::Result<Vec<f32>> {
        let tokens = Tensor::new(tokens, &self.bert.device)?.unsqueeze(0)?;
        let types = Tensor::new(types, &self.bert.device)?.unsqueeze(0)?;
        self.bert
            .forward(&tokens, &types, None)?
            .mean(1)?
            .squeeze(0)?
            .to_vec1()
    }
}

async fn load_asset(cache_dir: &Path, asset: &'static Asset) -> Result<Vec<u8>, String> {
    let path = cache_dir.join(asset.name);
    let cached = tokio::task::spawn_blocking({
        let path = path.clone();
        move || asset.read_cached(&path)
    })
    .await
    .map_err(|_| "The memory model cache could not be checked".to_owned())?
    .map_err(|_| "The memory model cache could not be read".to_owned())?;
    if let Some(bytes) = cached {
        return Ok(bytes);
    }

    // The only input to any network request is a fixed, pinned asset name.
    let mut response = reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|_| "The memory model download client could not start".to_owned())?
        .get(format!("{MODEL_URL}/{REVISION}/{}", asset.name))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| format!("The memory model could not download {}", asset.name))?;
    let mut bytes = Vec::with_capacity(asset.bytes);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| format!("Downloading {} was interrupted", asset.name))?
    {
        if chunk.len() > asset.bytes - bytes.len() {
            return Err(format!(
                "The memory model returned an invalid {} size",
                asset.name
            ));
        }
        bytes.extend_from_slice(&chunk);
    }

    tokio::task::spawn_blocking(move || {
        if !asset.valid(&bytes) {
            return Err(format!("The memory model could not verify {}", asset.name));
        }
        store_asset(&path, &bytes)
            .map_err(|_| format!("The memory model could not cache {}", asset.name))?;
        Ok(bytes)
    })
    .await
    .map_err(|_| "The memory model cache write did not finish".to_owned())?
}

fn store_asset(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let cache_dir = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "Missing model cache directory")
    })?;
    std::fs::create_dir_all(cache_dir)?;
    let mut file = tempfile::NamedTempFile::new_in(cache_dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|failure| failure.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "loads the 91 MB pinned local model; set SOLAR_EMBEDDING_TEST_CACHE to a verified cache"]
    async fn local_model_ranks_a_paraphrase_ahead_of_unrelated_text() {
        let directory = tempfile::tempdir().unwrap();
        let cache = std::env::var_os("SOLAR_EMBEDDING_TEST_CACHE")
            .map(PathBuf::from)
            .unwrap_or_else(|| directory.path().to_owned());
        let embedder = LocalMemoryEmbedder::new(cache);
        assert!(!embedder.is_ready());
        embedder.prepare().await.unwrap();
        assert!(embedder.is_ready());
        let vectors = embedder
            .embed(vec![
                "What is my preference for sending bills?".into(),
                "Email invoices every Friday.".into(),
                "Film photographs should be stored in a cool, dark room.".into(),
            ])
            .await
            .unwrap();
        assert!(embedder.is_ready());
        assert_eq!(vectors.len(), 3);
        let similarity = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
        let related = similarity(&vectors[0], &vectors[1]);
        let unrelated = similarity(&vectors[0], &vectors[2]);
        assert!(related > unrelated + 0.1, "{related:.3} vs {unrelated:.3}");
        eprintln!("Related cosine {related:.3}, unrelated cosine {unrelated:.3}");
        assert!((similarity(&vectors[0], &vectors[0]) - 1.0).abs() < 1e-5);
    }
}
