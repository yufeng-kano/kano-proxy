//! Provider adapter contract (docs/providers.md). Adapters
//! return HTTP responses whose bodies stream; `Response` is the axum response type.

use std::sync::Arc;

use async_trait::async_trait;
use axum::response::Response;
use http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::pool::acquire::AcquiredAccount;
use crate::utils::reasoning::ReasoningEffort;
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

/// Opaque client-supplied ids; never generated here. The first three are Grok's stickiness
/// headers, forwarded to it verbatim. `client_session` is the conversation id a coding agent
/// sends in a header of its own, read by OpenCode Go alone (docs/providers.md § OpenCode Go).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AffinityIds {
    pub conv_id: Option<String>,
    pub session_id: Option<String>,
    pub turn_idx: Option<String>,
    pub client_session: Option<String>,
}

/// The normalized chat request every adapter receives.
#[derive(Debug, Clone, Default)]
pub struct ChatCompletionRequest {
    /// The exact client-sent model string (a group endpoint's model name, or `provider/model`).
    pub raw_model: String,
    pub upstream_model: String,
    pub messages: Vec<Value>,
    pub stream: Option<bool>,
    pub max_tokens: Option<u64>,
    pub tools: Option<Value>,
    pub tool_choice: Option<Value>,
    pub response_format: Option<Value>,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub stop: Option<Vec<String>>,
    pub prompt_cache_key: Option<String>,
    pub affinity: Option<AffinityIds>,
    /// Set only by `POST /openai/v1/responses` when every resolved candidate is codex.
    pub responses_body: Option<Map<String, Value>>,
    /// The OpenAI Chat Completions-shaped body this request came from.
    pub raw_body: Map<String, Value>,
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

/// One candidate's request edits (docs/providers.md § Request edits): the columns on its
/// account row. A shared row is the owner's account, so it carries the owner's edits, the only
/// ones that apply to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestEdits {
    pub strip_fast_mode: bool,
    pub strip_claude_code_line: bool,
    pub force_cache_ttl_1h: bool,
    /// Parsed `upstream_accounts.request_body_json` (custom endpoints and CLI providers only).
    /// Merged into the outgoing generation body right before sending, after template expansion.
    pub request_body: Option<Arc<Map<String, Value>>>,
}

impl RequestEdits {
    /// Whether any switch that mutates the shared body before the adapter runs is enabled.
    pub fn has_body_switches(&self) -> bool {
        self.strip_fast_mode || self.strip_claude_code_line || self.force_cache_ttl_1h
    }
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
