//! Signing in to a builtin provider (docs/auth.md § Provider accounts): one module per
//! provider, each with the two halves of its flow. What a login needs from this project — the
//! pending row, the reconnect guard, the encrypted account — is `routes::providers::login`'s
//! work, so nothing here touches the database.

mod antigravity;
mod claude_code;
mod codex;
mod grok;
mod opencode_go;

use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::Value;

use super::ProviderId;
use crate::db::accounts::iso_from_ms;
use crate::pool::StoredCredential;
use crate::AppState;

/// A login that can be finished: what `complete` reads back, and what the browser is told.
pub struct StartedLogin {
    /// Stored between the two halves. An object; the route adds keys of its own to it.
    pub pending: Value,
    /// The response fields besides `login_id`. An object.
    pub fields: Value,
}

/// The account a finished login binds.
pub struct CompletedLogin {
    pub credential: StoredCredential,
    pub label: String,
    pub external_account_id: Option<String>,
    /// Stored as `account_meta_json`. An object.
    pub meta: Value,
}

#[derive(Debug)]
pub struct LoginRefusal {
    pub status: StatusCode,
    pub message: String,
    /// The upstream's own words, answered beside `message` where the provider's flow does so.
    pub detail: Option<String>,
    /// This login can never be approved, so its pending row goes with the answer.
    pub is_final: bool,
}

impl LoginRefusal {
    fn bad_request(message: impl Into<String>) -> Self {
        Self { status: StatusCode::BAD_REQUEST, message: message.into(), detail: None, is_final: false }
    }

    fn bad_gateway(message: impl Into<String>) -> Self {
        Self { status: StatusCode::BAD_GATEWAY, ..Self::bad_request(message) }
    }
}

/// What the user pasted from the provider's callback page. A device flow has nothing to paste.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Callback {
    pub code: String,
    pub oauth_state: Option<String>,
}

pub async fn start(cx: &AppState, provider: ProviderId) -> Result<StartedLogin, LoginRefusal> {
    match provider {
        ProviderId::ClaudeCode => Ok(claude_code::start(cx)),
        ProviderId::Codex => codex::start(cx).await,
        ProviderId::Antigravity => antigravity::start(cx),
        ProviderId::Grok => grok::start(cx).await,
        ProviderId::OpencodeGo => opencode_go::start(cx).await,
    }
}

pub fn parse_callback(provider: ProviderId, raw: &str) -> Result<Callback, LoginRefusal> {
    match provider {
        ProviderId::ClaudeCode => claude_code::parse_callback(raw),
        ProviderId::Antigravity => antigravity::parse_callback(raw),
        ProviderId::Codex | ProviderId::Grok | ProviderId::OpencodeGo => Ok(Callback::default()),
    }
}

/// `pending` is the [`StartedLogin::pending`] of the same login. A device flow that is not
/// approved yet is a refusal too: the page polls until it changes.
pub async fn complete(
    cx: &AppState,
    provider: ProviderId,
    pending: Value,
    callback: &Callback,
) -> Result<CompletedLogin, LoginRefusal> {
    match provider {
        ProviderId::ClaudeCode => claude_code::complete(cx, pending, callback).await,
        ProviderId::Codex => codex::complete(cx, &pending).await,
        ProviderId::Antigravity => antigravity::complete(cx, pending, callback).await,
        ProviderId::Grok => grok::complete(cx, &pending).await,
        ProviderId::OpencodeGo => opencode_go::complete(cx, &pending).await,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
struct OAuthTokens {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    /// Seconds until the refresh token itself stops working, where the provider states it
    /// (Claude Code does). That is the day the sign-in ends: docs/providers.md § Sign-in state.
    #[serde(default)]
    refresh_token_expires_in: Option<i64>,
}

impl OAuthTokens {
    fn expires_at(&self, now_ms: i64) -> Option<String> {
        self.expires_in.map(|secs| iso_from_ms(now_ms + secs * 1000))
    }
}

/// `HTTP <status>` when an upstream failure carried no text of its own.
fn failure_detail(status: StatusCode, text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        format!("HTTP {}", status.as_u16())
    } else {
        text.to_string()
    }
}
