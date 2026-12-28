//! Provider adapter contract (docs/providers.md). Adapters
//! return HTTP responses whose bodies stream; `Response` is the axum response type.

use std::sync::Arc;

use async_trait::async_trait;
use axum::response::Response;
use http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use crate::convert::request::{AffinityIds, ChatCompletionRequest, RequestEdits};
use crate::pool::acquire::AcquiredAccount;
use crate::AppState;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageWindow {
    pub label: String,
    /// Percent used, 0–100 (not a 0–1 fraction).
    pub utilization: Option<f64>,
    pub resets_at: Option<String>,
    /// Replaces the percent caption when set — a pool extension's own "used / ceiling" reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// The quota scope this window meters (docs/providers.md § Routing module "Quota
    /// scopes"). `None` gates the whole account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// The window's length, set only where it is a fact (docs/providers.md § Usage cache "Window
    /// fields"). The admin UI's pace mark reads it; routing never does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_seconds: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AccountUsage {
    pub windows: Vec<UsageWindow>,
    /// Show a borrower the account's own credit balance and whether it routes on it, both read
    /// by the core off the row's stored facts. A pool extension sets it only where it also shows the
    /// account's own windows (docs/extensions.md § Pool extension).
    pub show_credits: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpstreamModel {
    pub id: String,
    pub display_name: Option<String>,
}

#[derive(Debug, Default)]
pub struct ListedModels {
    pub models: Vec<UpstreamModel>,
    pub error: Option<String>,
}

#[derive(Debug, Default)]
pub struct FetchedUsage {
    pub windows: Vec<UsageWindow>,
    pub account: Map<String, Value>,
    pub stale: bool,
    pub error: Option<String>,
    /// Usage endpoint blocked (e.g. chatgpt bot wall); account may still be usable.
    pub edge_blocked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioInput {
    Convert,
    Passthrough,
}

/// Per-call context: `api_key_id` scopes per-caller cache state; the deadline is the
/// dispatch-scoped `first_byte_timeout`.
#[derive(Debug, Clone, Default)]
pub struct CallExtras {
    pub api_key_id: Option<String>,
    pub first_byte_timeout: Option<std::time::Duration>,
    /// This candidate's account switches. The dispatch caller has already applied them to the
    /// body; an adapter only reads them where it adds content of its own (claude-code's line).
    pub edits: RequestEdits,
}

#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    #[error("this adapter does not implement {0}")]
    Unsupported(&'static str),
    #[error(transparent)]
    Transport(#[from] crate::upstream::transport::TransportError),
    #[error("{0}")]
    Other(#[from] anyhow::Error),
}

/// A multipart audio transcription request as received from the client.
#[derive(Debug, Clone)]
pub struct AudioForm {
    pub fields: Vec<(String, String)>,
    pub file_name: String,
    pub file_content_type: String,
    pub file: bytes::Bytes,
}

/// Proxy-internal reset hint (epoch ms), for adapters whose upstream states the reset in the
/// **body** rather than a header — antigravity's 429 carries a `RetryInfo` detail, and only its
/// adapter can classify quota exhaustion apart from a transient throttle (docs/providers.md
/// § Antigravity). Set by an adapter on the response it hands back; no upstream ever sends it,
/// so this cannot change what the other providers already do.
pub const RATELIMIT_RESET_HINT_HEADER: &str = "x-kano-ratelimit-reset";

/// Proxy-internal mark for a `403`/`429` that is about the model asked for and not about the
/// account, set by an adapter whose one credential fronts models from many vendors
/// (docs/providers.md § OpenCode Go "Refusals"). The walk reads and removes it.
pub const MODEL_REFUSAL_HEADER: &str = "x-kano-model-refusal";

#[async_trait]
pub trait ProviderAdapter: Send + Sync {
    /// Builtin `ProviderId`, or a custom provider's slug for BYO adapters.
    fn id(&self) -> &str;

    /// How an OpenAI `input_audio` part reaches this upstream (docs/api.md § Audio input);
    /// `None` means the OpenAI route answers `400 unsupported_modality`.
    fn audio_input(&self) -> Option<AudioInput> {
        None
    }

    async fn chat_completions(
        &self,
        cx: &AppState,
        account: &AcquiredAccount,
        req: &ChatCompletionRequest,
        extras: &CallExtras,
    ) -> Result<Response, AdapterError>;

    fn has_messages(&self) -> bool {
        false
    }
    /// Whether [`messages`](Self::messages) rewrites the request into another wire format instead
    /// of passing the body through.
    fn converts_messages(&self) -> bool {
        false
    }
    /// Whether an Anthropic request reaches this upstream as the client sent it. Decides
    /// `cache_control` handling and whether the tool-loop guard runs (docs/api.md § Degenerate
    /// tool-call loop guard).
    fn passes_messages_through(&self) -> bool {
        self.has_messages() && !self.converts_messages()
    }
    /// Whether the upstream answers auto mode's standalone subagent review (`max_tokens: 0` after
    /// a trailing `tool_use`). Where it does not, the proxy classifies the tool uses itself.
    fn answers_subagent_review(&self) -> bool {
        self.passes_messages_through()
    }
    /// Whether the upstream runs the advisor tool; the proxy runs it for every other one
    /// (docs/api.md § "Advisor tool").
    fn runs_advisor(&self) -> bool {
        false
    }
    /// Whether `chat_completions` answers `responses_body` in the Responses wire format.
    fn speaks_responses(&self) -> bool {
        false
    }
    /// Anthropic Messages entry (claude-code / custom-anthropic passthrough, grok conversion).
    async fn messages(
        &self,
        _cx: &AppState,
        _account: &AcquiredAccount,
        _body: &Value,
        _headers: &HeaderMap,
        _extras: &CallExtras,
    ) -> Result<Response, AdapterError> {
        Err(AdapterError::Unsupported("messages"))
    }

    fn has_audio_transcriptions(&self) -> bool {
        false
    }
    async fn audio_transcriptions(
        &self,
        _cx: &AppState,
        _account: &AcquiredAccount,
        _form: &AudioForm,
        _raw_model: &str,
        _upstream_model: &str,
        _extras: &CallExtras,
    ) -> Result<Response, AdapterError> {
        Err(AdapterError::Unsupported("audio_transcriptions"))
    }

    fn has_count_tokens(&self) -> bool {
        false
    }
    /// Whether Anthropic `count_tokens` should be answered locally with the in-process
    /// `o200k_base` estimator when `has_count_tokens()` is false (docs/api.md § count_tokens).
    fn estimate_count_tokens(&self) -> bool {
        false
    }
    /// Native Anthropic count_tokens (same providers as `messages`). Never streams.
    async fn count_tokens(
        &self,
        _cx: &AppState,
        _account: &AcquiredAccount,
        _body: &Value,
        _headers: &HeaderMap,
        _extras: &CallExtras,
    ) -> Result<Response, AdapterError> {
        Err(AdapterError::Unsupported("count_tokens"))
    }

    /// Whether an account with these stored profile facts can serve `upstream_model`.
    /// Must fail open on missing facts.
    fn supports_model(&self, _meta: Option<&Map<String, Value>>, _upstream_model: &str) -> bool {
        true
    }

    /// The quota scope `upstream_model` draws on, for an upstream that meters one account in
    /// separate pools per model family (docs/providers.md § Routing module "Quota scopes").
    /// `None` — the default — means one pool: every window and every bench covers the account.
    fn quota_scope(&self, _upstream_model: &str) -> Option<&'static str> {
        None
    }

    /// Whether an account may opt in to keep routing on paid credits past an exhausted usage
    /// window (docs/providers.md § Codex "Credit spillover"). Gates `allow_credits` writes; the
    /// adapter must store `credits` in the account facts for the flag to have any effect.
    fn supports_credit_spillover(&self) -> bool {
        false
    }

    /// Whether the adapter can carry a client's fast-mode field upstream, so that an account may
    /// opt in to having it removed (docs/providers.md § Request edits).
    fn supports_strip_fast_mode(&self) -> bool {
        true
    }

    /// Whether the upstream reads Anthropic `cache_control`, so that an account may opt in to the
    /// 1h cache TTL (docs/providers.md § Request edits).
    fn supports_cache_ttl(&self) -> bool {
        false
    }

    fn has_list_models(&self) -> bool {
        false
    }
    async fn list_models(&self, _cx: &AppState, _account: &AcquiredAccount) -> ListedModels {
        ListedModels::default()
    }

    fn has_fetch_usage(&self) -> bool {
        false
    }
    async fn fetch_usage(&self, _cx: &AppState, _account: &AcquiredAccount) -> FetchedUsage {
        FetchedUsage::default()
    }

    /// Refresh the credential when it is about to expire; the default returns it unchanged.
    async fn refresh_if_needed(&self, _cx: &AppState, account: AcquiredAccount) -> Result<AcquiredAccount, AdapterError> {
        Ok(account)
    }
}

pub type DynAdapter = Arc<dyn ProviderAdapter>;
