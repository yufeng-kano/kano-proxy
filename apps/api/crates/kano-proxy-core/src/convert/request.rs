//! What the converters and every adapter are handed.

use std::sync::Arc;

use serde_json::{Map, Value};

use crate::utils::reasoning::ReasoningEffort;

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
