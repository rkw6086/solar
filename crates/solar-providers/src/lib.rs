//! Native Rig providers adapted from Galaxy, with Solar-owned authentication.
mod anthropic_auth;
mod chatgpt;
mod compaction;
mod credential_store;
mod gateway_limits;
mod http_client;
mod memory_embedding;
mod native;
mod openai_compatible;
mod orbit_run;
mod provider_images;
mod request;
mod rig_conversion;
mod service;
mod stream;
mod supergrok;
pub use anthropic_auth::is_claude_subscription_token;
pub use chatgpt::*;
pub use compaction::{RigCompactionPlan, RigContext, render_context_summary};
pub use memory_embedding::{
    LocalMemoryEmbedder, MEMORY_EMBEDDING_DIMENSIONS, MEMORY_EMBEDDING_MODEL,
};
pub use native::*;
pub use openai_compatible::*;
pub use orbit_run::*;
pub use rig_conversion::*;
pub use service::*;
pub use supergrok::SuperGrokRuntime;
