//! Provider adapters (docs/providers.md).

pub mod antigravity;
pub mod antigravity_limits;
pub mod claude_code;
pub mod cli;
pub mod codex;
pub mod codex_count;
pub mod codex_models;
pub mod codex_reasoning_cache;
pub mod codex_replay_history;
pub mod codex_usage;
pub mod custom_anthropic;
pub mod custom_anthropic_tools;
pub mod custom_openai;
pub mod custom_openai_reasoning;
pub mod grok;
pub mod grok_reasoning_cache;
pub mod grok_reasoning_recovery;
pub mod identity;
pub mod login;
pub mod opencode_go;
pub mod refresh;
pub mod registry;
pub mod types;
pub mod usage_refresh;

pub use types::*;
pub use crate::provider_id::{ProviderId, PROVIDERS};
