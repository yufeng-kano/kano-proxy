//! The OpenCode Go provider (docs/providers.md § OpenCode Go, docs/auth.md § OpenCode Go).
//!
//! One subscription in front of many vendors' models, each of which answers on both APIs:
//!   - `/openai/v1` → `/openai/v1/chat/completions`, forwarded like a custom OpenAI endpoint
//!   - `/anthropic` → `/anthropic/v1/messages`, forwarded like a custom Anthropic endpoint
//!
//! What this adapter adds to those two forwarders: the device-code sign-in's refresh, the
//! conversation id every request must carry, and sorting a refusal of one model apart from a
//! refusal of the account.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::response::Response;
use http::{HeaderMap, HeaderValue, StatusCode};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::custom_anthropic::forward_native_messages;
use super::custom_openai::{list_models_with, model_entry, non_empty_header, outgoing_body, send_with_effort_retry};
use super::refresh::{refresh_lead_ms, refresh_oauth_credential, RefreshError};
use super::types::{
    AdapterError, AudioInput, CallExtras, ChatCompletionRequest, DynAdapter, FetchedUsage, ListedModels,
    ProviderAdapter, UsageWindow, MODEL_REFUSAL_HEADER, RATELIMIT_RESET_HINT_HEADER,
};
use super::ProviderId;
use crate::AppState;
use crate::app::now_ms;
use crate::convert::openai_anthropic::{content_to_text, prompt_cache_key_from_anthropic_metadata};
use crate::convert::request_edits::fit_session_id;
use crate::db::accounts::{iso_from_ms, parse_iso_ms};
use crate::pool::{AcquiredAccount, StoredCredential};
use crate::upstream::UpstreamRequest;

const API_BASE: &str = "https://opencode.ai/inference/go";

/// OpenCode Console, where the sign-in lives. The login routes and the identity reads share it.
pub(crate) const CONSOLE_BASE: &str = "https://opencode.ai/console/";
pub(crate) const DEVICE_CODE_URL: &str = "https://opencode.ai/console/auth/device/code";
pub(crate) const TOKEN_URL: &str = "https://opencode.ai/console/auth/device/token";
/// OpenCode asks each client to name itself, so this never carries another client's name.
pub(crate) const USER_AGENT: &str = concat!("kano-proxy/", env!("CARGO_PKG_VERSION"));
const DEFAULT_CLIENT_ID: &str = "opencode-cli";

/// The conversation id Go routes and caches by. The routes also use it to hand over the id a
/// client sent in a header of its own.
pub(crate) const SESSION_HEADER: &str = "x-opencode-session";

/// Bound refresh / models / usage fetches so a hung upstream cannot stall a request.
const REFRESH_TIMEOUT: Duration = Duration::from_secs(10);
const REFRESH_LEAD_MS: i64 = 5 * 60 * 1000;

/// Config values are already trimmed and never empty (`config::opt`).
pub(crate) fn client_id(cx: &AppState) -> String {
    cx.config().opencode_oauth_client_id.clone().unwrap_or_else(|| DEFAULT_CLIENT_ID.to_string())
}

/// The credential, this client's name and, for a sign-in, the workspace it was approved for. A
/// pasted API key has no refresh token and belongs to one workspace, so it names none.
fn authorize(request: UpstreamRequest, credential: &StoredCredential) -> UpstreamRequest {
    let request = request
        .header("authorization", &format!("Bearer {}", credential.access_token))
        .header("user-agent", USER_AGENT);
    match (&credential.refresh_token, credential.account_id.as_deref()) {
        (Some(_), Some(org_id)) if !org_id.is_empty() => request.header("x-opencode-org-id", org_id),
        _ => request,
    }
}

async fn refresh(cx: &AppState, account: AcquiredAccount) -> AcquiredAccount {
    let fallback_client_id = client_id(cx);
    refresh_oauth_credential(
        cx,
        account,
        |credential: &StoredCredential| {
            if credential.refresh_token.as_deref().is_none_or(str::is_empty) {
                return false;
            }
            credential
                .expires_at
                .as_deref()
                .and_then(parse_iso_ms)
                .is_none_or(|expires| expires - refresh_lead_ms(credential, expires, REFRESH_LEAD_MS) <= now_ms())
        },
        move |credential: &StoredCredential| {
            let credential = credential.clone();
            let client_id = credential.client_id.clone().filter(|id| !id.is_empty()).unwrap_or_else(|| fallback_client_id.clone());
            async move {
                let request = UpstreamRequest::post(TOKEN_URL)
                    .header("accept", "application/json")
                    .header("user-agent", USER_AGENT)
                    .json(&json!({
                        "grant_type": "refresh_token",
                        "refresh_token": credential.refresh_token,
                        "client_id": client_id,
                    }))
                    .timeout(REFRESH_TIMEOUT);
                let res = cx.transport().send(request).await.map_err(|_| RefreshError::Unusable)?;
                if !res.status.is_success() {
                    return Err(RefreshError::from_response(res).await);
                }
                let answer = res.json_value().await.map_err(|_| RefreshError::Unusable)?;
                let text = |key: &str| answer.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
                let access_token = text("access_token").ok_or(RefreshError::Unusable)?;
                let granted = now_ms();
                // The grant is stamped only with a fresh expiry: against a kept one it would
                // misstate the life.
                let (expires_at, issued_at) = match answer.get("expires_in").and_then(Value::as_f64) {
                    Some(seconds) => (Some(iso_from_ms(granted + (seconds * 1000.0) as i64)), Some(iso_from_ms(granted))),
                    None => (credential.expires_at.clone(), None),
                };
                Ok(StoredCredential {
                    access_token,
                    refresh_token: text("refresh_token").or_else(|| credential.refresh_token.clone()),
                    expires_at,
                    issued_at,
                    account_id: text("org_id").or_else(|| credential.account_id.clone()),
                    ..credential
                })
            }
        },
    )
    .await
}

/// The conversation id the request itself names: the client's own header, else its declared
/// conversation fitted to 64 characters, hashed when a header could not carry it.
fn named_session(client: Option<&str>, declared: Option<&str>) -> Option<String> {
    if let Some(id) = client {
        return Some(id.to_string());
    }
    let fitted = fit_session_id(declared.map(str::trim).filter(|s| !s.is_empty())?);
    if fitted.bytes().all(|b| (b' '..=b'~').contains(&b)) {
        Some(fitted)
    } else {
        Some(hex::encode(Sha256::digest(fitted.as_bytes())))
    }
}

/// The conversation id of a request that names none, from what stays the same on every turn. Only
/// text goes in: a `cache_control` marker moves between turns.
fn opening_session(api_key_id: Option<&str>, system: &str, first_user: &str) -> String {
    let mut hash = Sha256::new();
    for part in [api_key_id.unwrap_or_default(), system, first_user] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    format!("ses_{}", &hex::encode(hash.finalize())[..32])
}

fn is_role(message: &Value, role: &str) -> bool {
    message.get("role").and_then(Value::as_str) == Some(role)
}

fn chat_session(req: &ChatCompletionRequest, api_key_id: Option<&str>) -> String {
    let client = req.affinity.as_ref().and_then(|a| a.client_session.as_deref());
    named_session(client, req.prompt_cache_key.as_deref()).unwrap_or_else(|| {
        let first_user = req.messages.iter().position(|m| is_role(m, "user"));
        let system: String = req.messages[..first_user.unwrap_or(req.messages.len())]
            .iter()
            .filter(|m| is_role(m, "system") || is_role(m, "developer"))
            .map(|m| content_to_text(m.get("content")))
            .collect();
        let first_user = first_user.map(|at| content_to_text(req.messages[at].get("content"))).unwrap_or_default();
        opening_session(api_key_id, &system, &first_user)
    })
}

fn messages_session(body: &Value, headers: &HeaderMap, api_key_id: Option<&str>) -> String {
    let declared = body.as_object().and_then(prompt_cache_key_from_anthropic_metadata);
    named_session(non_empty_header(headers, SESSION_HEADER), declared.as_deref()).unwrap_or_else(|| {
        let first_user = body
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|messages| messages.iter().find(|m| is_role(m, "user")))
            .map(|m| content_to_text(m.get("content")))
            .unwrap_or_default();
        opening_session(api_key_id, &content_to_text(body.get("system")), &first_user)
    })
}

/// Who a `403` or `429` is about (docs/providers.md § OpenCode Go "Refusals").
#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    /// The ordinary penalty applies, until `reset_ms` when upstream stated it.
    Account { reset_ms: Option<i64> },
    Model,
}

fn sort_refusal(status: StatusCode, headers: &HeaderMap, body: &Value, now_ms: i64) -> Refusal {
    let error_text = |key: &str| body.get("error").and_then(|e| e.get(key)).and_then(Value::as_str).unwrap_or_default();
    let metadata = |key: &str| body.get("metadata").and_then(|m| m.get(key)).and_then(Value::as_str);
    let kind = error_text("type");
    if status == StatusCode::TOO_MANY_REQUESTS {
        return match kind {
            "GoUsageLimitError" => Refusal::Account {
                reset_ms: non_empty_header(headers, "retry-after")
                    .and_then(|v| v.trim().parse::<i64>().ok())
                    .filter(|seconds| *seconds > 0)
                    .map(|seconds| now_ms.saturating_add(seconds.saturating_mul(1000))),
            },
            "BudgetLimitError" if metadata("coverage") == Some("all") => {
                Refusal::Account { reset_ms: metadata("resetsAt").and_then(parse_iso_ms) }
            }
            _ => Refusal::Model,
        };
    }
    let about_subscription = kind == "EntitlementError"
        || (metadata("reason").is_some() && metadata("workspace").is_some())
        || error_text("message").to_lowercase().contains("go subscription");
    if about_subscription {
        Refusal::Account { reset_ms: None }
    } else {
        Refusal::Model
    }
}

/// Tells the routing module what a `403` or `429` is about, in the proxy's own headers. The body
/// is read to decide and handed on unchanged.
async fn mark_refusal(account: &AcquiredAccount, response: Response) -> Result<Response, AdapterError> {
    let status = response.status();
    if status != StatusCode::FORBIDDEN && status != StatusCode::TOO_MANY_REQUESTS {
        return Ok(response);
    }
    let (mut parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.map_err(|e| AdapterError::Other(e.into()))?;
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let refusal = sort_refusal(status, &parts.headers, &body, now_ms());
    let error_type = body.pointer("/error/type").and_then(Value::as_str).unwrap_or("unknown");
    tracing::warn!(
        account_id = %account.row.id,
        status = status.as_u16(),
        error_type,
        about_model = refusal == Refusal::Model,
        "OpenCode Go refused a request"
    );
    match refusal {
        Refusal::Model => {
            parts.headers.insert(MODEL_REFUSAL_HEADER, HeaderValue::from_static("1"));
        }
        Refusal::Account { reset_ms: Some(reset_ms) } => {
            parts.headers.insert(RATELIMIT_RESET_HINT_HEADER, HeaderValue::from(reset_ms));
        }
        Refusal::Account { reset_ms: None } => {}
    }
    Ok(Response::from_parts(parts, Body::from(bytes)))
}

/// `GET /v1/usage`'s meters as windows. The month has no fixed length, so none is stated.
fn usage_windows(meters: &Value) -> Vec<UsageWindow> {
    [("rolling", "5h", Some(18_000)), ("weekly", "Week", Some(604_800)), ("monthly", "Month", None)]
        .into_iter()
        .filter_map(|(key, label, window_seconds)| {
            let meter = meters.get(key).filter(|m| m.is_object())?;
            // `percent` is rounded, so `status` alone says whether the limit is used up: a 100
            // that still serves is kept below the mark routing drops an account at.
            let utilization = if meter.get("status").and_then(Value::as_str) == Some("rate-limited") {
                Some(100.0)
            } else {
                meter.get("percent").and_then(Value::as_f64).map(|percent| percent.min(99.0))
            };
            Some(UsageWindow {
                label: label.into(),
                utilization,
                resets_at: meter.get("resetsAt").and_then(Value::as_str).map(str::to_string),
                value: None,
                scope: None,
                window_seconds,
            })
        })
        .collect()
}

fn usage_failure(error: String) -> FetchedUsage {
    FetchedUsage { stale: true, error: Some(error), ..Default::default() }
}

pub struct OpencodeGoAdapter;

pub fn adapter() -> DynAdapter {
    Arc::new(OpencodeGoAdapter)
}

#[async_trait]
impl ProviderAdapter for OpencodeGoAdapter {
    fn id(&self) -> &str {
        ProviderId::OpencodeGo.as_str()
    }

    /// `messages` goes upstream verbatim, so an audio part is OpenCode's call, not ours.
    fn audio_input(&self) -> Option<AudioInput> {
        Some(AudioInput::Passthrough)
    }

    async fn refresh_if_needed(&self, cx: &AppState, account: AcquiredAccount) -> Result<AcquiredAccount, AdapterError> {
        Ok(refresh(cx, account).await)
    }

    async fn chat_completions(
        &self,
        cx: &AppState,
        account: &AcquiredAccount,
        req: &ChatCompletionRequest,
        extras: &CallExtras,
    ) -> Result<Response, AdapterError> {
        let session = chat_session(req, extras.api_key_id.as_deref());
        let response = send_with_effort_retry(cx.transport(), &outgoing_body(req), |body| {
            let request = authorize(UpstreamRequest::post(format!("{API_BASE}/openai/v1/chat/completions")), &account.credential)
                .header(SESSION_HEADER, &session)
                .json(body);
            match extras.first_byte_timeout {
                Some(timeout) => request.timeout(timeout),
                None => request,
            }
        })
        .await?;
        mark_refusal(account, response).await
    }

    fn has_messages(&self) -> bool {
        true
    }

    // Takes Messages but converts them for most of its models, so it counts with those that
    // cannot answer the review.
    fn answers_subagent_review(&self) -> bool {
        false
    }

    fn estimate_count_tokens(&self) -> bool {
        true
    }

    async fn messages(
        &self,
        cx: &AppState,
        account: &AcquiredAccount,
        body: &Value,
        headers: &HeaderMap,
        extras: &CallExtras,
    ) -> Result<Response, AdapterError> {
        let session = messages_session(body, headers, extras.api_key_id.as_deref());
        let url = format!("{API_BASE}/anthropic/v1/messages");
        let response = forward_native_messages(cx.transport(), &url, body, headers, extras, |request| {
            authorize(request, &account.credential).header(SESSION_HEADER, &session)
        })
        .await?;
        mark_refusal(account, response).await
    }

    fn has_list_models(&self) -> bool {
        true
    }

    async fn list_models(&self, cx: &AppState, account: &AcquiredAccount) -> ListedModels {
        let request = authorize(UpstreamRequest::get(format!("{API_BASE}/v1/models")), &account.credential)
            .header("accept", "application/json")
            .timeout(REFRESH_TIMEOUT);
        list_models_with(cx.transport(), request, |entry| {
            // Embedding, decision and image models are listed too; no surface here serves them.
            let chat = entry.get("type").and_then(Value::as_str).is_none_or(|kind| kind == "chat");
            chat.then(|| model_entry(entry, Some("name"))).flatten()
        })
        .await
    }

    fn has_fetch_usage(&self) -> bool {
        true
    }

    async fn fetch_usage(&self, cx: &AppState, account: &AcquiredAccount) -> FetchedUsage {
        let account = refresh(cx, account.clone()).await;
        let request = authorize(UpstreamRequest::get(format!("{API_BASE}/v1/usage")), &account.credential)
            .header("accept", "application/json")
            .timeout(REFRESH_TIMEOUT);
        let res = match cx.transport().send(request).await {
            Ok(res) => res,
            Err(e) => return usage_failure(e.to_string()),
        };
        let status = res.status;
        let body = res.json_value().await;
        if !status.is_success() {
            // "OpenCode Go subscription required." says more than its 403 does. Every other status is
            // stated: the Providers page reads an ended sign-in and a throttled read from it.
            let message = body
                .ok()
                .filter(|_| status == StatusCode::FORBIDDEN)
                .and_then(|b| b.pointer("/error/message").and_then(Value::as_str).filter(|m| !m.is_empty()).map(str::to_string));
            return usage_failure(message.unwrap_or_else(|| format!("usage {}", status.as_u16())));
        }
        let windows = match body {
            Ok(body) => usage_windows(&body["usage"]),
            Err(e) => return usage_failure(e.to_string()),
        };
        if windows.is_empty() {
            return usage_failure("the usage answer carries no meters".into());
        }
        FetchedUsage { windows, ..Default::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::super::custom_openai::test_support::{account, adapter_state, body_json, chat_request};
    use super::*;
    use crate::db::test_support::{insert_account, insert_user, skip_without_db, test_pool, test_state};
    use crate::providers::types::AffinityIds;
    use crate::upstream::transport::{MockTransport, UpstreamResponse};

    const KEY: &str = "go-test-key";
    const CHAT_OK: &str = r#"{"choices":[{"message":{"role":"assistant","content":"hi"},"finish_reason":"stop"}]}"#;

    fn chat(body: Value) -> ChatCompletionRequest {
        chat_request(body, "kimi-k3")
    }

    fn hello() -> Value {
        json!({ "model": "opencode-go/kimi-k3", "messages": [{ "role": "user", "content": "hi" }] })
    }

    fn signed_in() -> AcquiredAccount {
        let mut signed_in = account(KEY);
        signed_in.credential.refresh_token = Some("rt".into());
        signed_in.credential.account_id = Some("wrk_1".into());
        signed_in
    }

    fn respond_error(transport: &MockTransport, status: u16, headers: &'static [(&'static str, &'static str)], body: Value) {
        transport.expect(move |_| {
            let mut response = UpstreamResponse::json(StatusCode::from_u16(status).unwrap(), &body);
            for (name, value) in headers {
                response.headers.insert(*name, HeaderValue::from_static(value));
            }
            Ok(response)
        });
    }

    // ------------------------------------------------------------------- the two surfaces

    #[tokio::test]
    async fn chat_goes_to_the_go_base_with_the_body_as_sent_and_its_own_name() {
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, serde_json::from_str(CHAT_OK).unwrap());
        let state = adapter_state(transport.clone());
        let mut body = hello();
        body["reasoning_effort"] = json!("max");
        body["temperature"] = json!(0.3);
        let res = OpencodeGoAdapter.chat_completions(&state, &account(KEY), &chat(body), &CallExtras::default()).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let sent = &transport.requests()[0];
        assert_eq!(sent.url, "https://opencode.ai/inference/go/openai/v1/chat/completions");
        assert_eq!(sent.header("authorization"), Some("Bearer go-test-key"));
        assert_eq!(sent.header("user-agent"), Some(concat!("kano-proxy/", env!("CARGO_PKG_VERSION"))));
        assert_eq!(sent.header("x-opencode-org-id"), None, "a pasted key belongs to one workspace");
        assert_eq!(
            sent.json(),
            json!({
                "model": "kimi-k3",
                "messages": [{ "role": "user", "content": "hi" }],
                "reasoning_effort": "max",
                "temperature": 0.3,
                "stream_options": { "include_usage": true },
            })
        );
    }

    #[tokio::test]
    async fn a_refused_effort_is_retried_once_on_the_same_session() {
        let transport = MockTransport::new();
        let refusal = "TemplateError: Unexpected reasoning effort high. Supported types are xhigh (default), medium, and low.";
        transport.respond_json(StatusCode::BAD_REQUEST, json!({ "detail": refusal }));
        transport.respond_json(StatusCode::OK, serde_json::from_str(CHAT_OK).unwrap());
        let state = adapter_state(transport.clone());
        let mut body = hello();
        body["reasoning_effort"] = json!("high");
        let mut req = chat(body);
        req.reasoning_effort = Some(crate::utils::reasoning::ReasoningEffort::High);
        let res = OpencodeGoAdapter.chat_completions(&state, &account(KEY), &req, &CallExtras::default()).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let sent = transport.requests();
        assert_eq!(sent[1].json()["reasoning_effort"], "xhigh");
        assert_eq!(sent[0].header(SESSION_HEADER), sent[1].header(SESSION_HEADER));
    }

    #[tokio::test]
    async fn messages_pass_through_natively_with_the_sign_ins_workspace() {
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "type": "message" }));
        let state = adapter_state(transport.clone());
        let body = json!({
            "model": "kimi-k3",
            "max_tokens": 16,
            "system": [{ "type": "text", "text": "s", "cache_control": { "type": "ephemeral" } }],
            "messages": [{ "role": "user", "content": "hi" }],
        });
        let mut headers = HeaderMap::new();
        headers.insert("anthropic-beta", HeaderValue::from_static("client-beta"));
        headers.insert("user-agent", HeaderValue::from_static("claude-cli/2"));
        headers.insert(SESSION_HEADER, HeaderValue::from_static("client-session"));
        let res = OpencodeGoAdapter.messages(&state, &signed_in(), &body, &headers, &CallExtras::default()).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let sent = &transport.requests()[0];
        assert_eq!(sent.url, "https://opencode.ai/inference/go/anthropic/v1/messages");
        assert_eq!(sent.header("authorization"), Some("Bearer go-test-key"));
        assert_eq!(sent.header("x-api-key"), None);
        assert_eq!(sent.header("x-opencode-org-id"), Some("wrk_1"));
        assert_eq!(sent.header("user-agent"), Some(USER_AGENT));
        assert_eq!(sent.header("anthropic-beta"), Some("client-beta"));
        assert_eq!(sent.header(SESSION_HEADER), Some("client-session"));
        assert_eq!(sent.json(), body);
    }

    // ------------------------------------------------------------------- conversation id

    #[test]
    fn a_named_conversation_wins_in_order_and_always_fits_a_header() {
        assert_eq!(named_session(Some("mine"), Some("declared")).as_deref(), Some("mine"));
        assert_eq!(named_session(None, Some(" declared ")).as_deref(), Some("declared"));
        let uuid = "01234567-89ab-cdef-0123-456789abcdef";
        assert_eq!(named_session(None, Some(&format!("user_x_session_{uuid}"))).as_deref(), Some(uuid));
        let hashed = named_session(None, Some("對話")).unwrap();
        assert_eq!(hashed.len(), 64);
        assert!(HeaderValue::from_str(&hashed).is_ok());
        assert_eq!(named_session(None, Some("  ")), None);
        assert_eq!(named_session(None, None), None);
    }

    /// Every later turn of a conversation, on either surface, derives the id its first turn had;
    /// another opening, another system text or another key derives a different one.
    #[test]
    fn an_unnamed_conversation_keeps_its_id_across_turns() {
        let turn = |messages: Value| chat(json!({ "messages": messages }));
        let system = json!({ "role": "system", "content": "be brief" });
        let first = json!({ "role": "user", "content": "hi" });
        let opening = chat_session(&turn(json!([system, first])), Some("key_1"));
        assert!(opening.starts_with("ses_") && opening.len() == 36, "{opening}");
        let later = turn(json!([system, first, { "role": "assistant", "content": "hello" }, { "role": "system", "content": "late" }, { "role": "user", "content": "more" }]));
        assert_eq!(chat_session(&later, Some("key_1")), opening);
        assert_ne!(chat_session(&turn(json!([system, first])), Some("key_2")), opening);
        assert_ne!(chat_session(&turn(json!([first])), Some("key_1")), opening);
        assert_ne!(chat_session(&turn(json!([system, { "role": "user", "content": "yo" }])), Some("key_1")), opening);

        // The cache marker moves to the newest message between turns; the text does not.
        let marked = json!({
            "system": [{ "type": "text", "text": "be brief", "cache_control": { "type": "ephemeral" } }],
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hi", "cache_control": { "type": "ephemeral" } }] }],
        });
        let unmarked = json!({
            "system": "be brief",
            "messages": [{ "role": "user", "content": "hi" }, { "role": "assistant", "content": "hello" }, { "role": "user", "content": "more" }],
        });
        let id = |body: &Value| messages_session(body, &HeaderMap::new(), Some("key_1"));
        assert_eq!(id(&marked), id(&unmarked));
        assert_eq!(id(&marked), opening, "both surfaces agree");
    }

    #[test]
    fn declared_ids_are_read_from_both_surfaces() {
        let mut req = chat(hello());
        req.prompt_cache_key = Some("conv-1".into());
        assert_eq!(chat_session(&req, None), "conv-1");
        req.affinity = Some(AffinityIds { client_session: Some("from-header".into()), ..Default::default() });
        assert_eq!(chat_session(&req, None), "from-header");
        let body = json!({ "metadata": { "user_id": "conv-2" }, "messages": [] });
        assert_eq!(messages_session(&body, &HeaderMap::new(), None), "conv-2");
    }

    // ------------------------------------------------------------------------- refusals

    #[test]
    fn refusals_are_sorted_into_the_account_and_the_model() {
        let now = 1_000_000;
        let sort = |status: u16, headers: &HeaderMap, body: Value| sort_refusal(StatusCode::from_u16(status).unwrap(), headers, &body, now);
        let none = HeaderMap::new();
        let mut retry = HeaderMap::new();
        retry.insert("retry-after", HeaderValue::from_static("120"));

        let limit = json!({ "type": "error", "error": { "type": "GoUsageLimitError", "message": "Go usage limit exceeded" }, "metadata": { "workspace": "wrk", "limitName": "5 hour" } });
        assert_eq!(sort(429, &retry, limit.clone()), Refusal::Account { reset_ms: Some(now + 120_000) });
        assert_eq!(sort(429, &none, limit), Refusal::Account { reset_ms: None });

        let budget = |coverage: &str| json!({ "error": { "type": "BudgetLimitError" }, "metadata": { "coverage": coverage, "resetsAt": "2026-11-01T00:00:00.000Z" } });
        assert_eq!(sort(429, &none, budget("all")), Refusal::Account { reset_ms: parse_iso_ms("2026-11-01T00:00:00.000Z") });
        assert_eq!(sort(429, &none, budget("models")), Refusal::Model);
        let vendor = json!({ "error": { "type": "server_error", "message": "Upstream request failed: Rate limit exceeded." } });
        assert_eq!(sort(429, &retry, vendor), Refusal::Model);
        assert_eq!(sort(429, &none, Value::Null), Refusal::Model);

        let account = Refusal::Account { reset_ms: None };
        let subscription = "An active OpenCode Go subscription is required to use OpenCode Go models.";
        assert_eq!(sort(403, &none, json!({ "error": { "type": "EntitlementError", "message": "no" } })), account);
        assert_eq!(sort(403, &none, json!({ "error": { "type": "permission_error", "message": "paused" }, "metadata": { "workspace": "wrk", "reason": "paused" } })), account);
        assert_eq!(sort(403, &none, json!({ "error": { "type": "permission_error", "message": subscription } })), account);
        let region = json!({ "error": { "type": "permission_error", "message": "This model is not available in your region." }, "metadata": { "workspace": "wrk" } });
        assert_eq!(sort(403, &none, region), Refusal::Model);
    }

    #[tokio::test]
    async fn a_marked_refusal_keeps_its_status_and_body() {
        let transport = MockTransport::new();
        let region = json!({ "error": { "type": "permission_error", "message": "not in your region" } });
        let limit = json!({ "error": { "type": "GoUsageLimitError", "message": "Go usage limit exceeded" } });
        respond_error(&transport, 403, &[], region.clone());
        respond_error(&transport, 429, &[("retry-after", "60")], limit.clone());
        respond_error(&transport, 402, &[], json!({ "error": { "type": "CreditLimitExceeded" } }));
        let state = adapter_state(transport.clone());
        let call = || async { OpencodeGoAdapter.chat_completions(&state, &account(KEY), &chat(hello()), &CallExtras::default()).await.unwrap() };

        let res = call().await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert!(res.headers().contains_key(MODEL_REFUSAL_HEADER));
        assert!(!res.headers().contains_key(RATELIMIT_RESET_HINT_HEADER));
        assert_eq!(body_json(res).await, region);

        let before = now_ms();
        let res = call().await;
        assert!(!res.headers().contains_key(MODEL_REFUSAL_HEADER));
        let hint: i64 = res.headers()[RATELIMIT_RESET_HINT_HEADER].to_str().unwrap().parse().unwrap();
        assert!((before + 60_000..=now_ms() + 60_000).contains(&hint));
        assert_eq!(body_json(res).await, limit);

        let res = call().await;
        assert!(!res.headers().contains_key(MODEL_REFUSAL_HEADER), "402 is the ordinary table's");
    }

    // --------------------------------------------------------------------------- models

    #[tokio::test]
    async fn lists_the_chat_models_under_their_names() {
        let transport = MockTransport::new();
        transport.respond_json(
            StatusCode::OK,
            json!({ "data": [
                { "id": "kimi-k3", "name": "Kimi K3", "type": "chat" },
                { "id": "glm-5.4" },
                { "id": "text-embedding-3-small", "name": "Embedding", "type": "embedding" },
                { "name": "no id" },
            ] }),
        );
        transport.respond_json(StatusCode::UNAUTHORIZED, json!({}));
        let state = adapter_state(transport.clone());
        let listed = OpencodeGoAdapter.list_models(&state, &signed_in()).await;
        assert_eq!(listed.error, None);
        let models: Vec<_> = listed.models.iter().map(|m| (m.id.as_str(), m.display_name.as_deref())).collect();
        assert_eq!(models, [("kimi-k3", Some("Kimi K3")), ("glm-5.4", None)]);
        let sent = &transport.requests()[0];
        assert_eq!(sent.url, "https://opencode.ai/inference/go/v1/models");
        assert_eq!(sent.header("x-opencode-org-id"), Some("wrk_1"));
        assert_eq!(OpencodeGoAdapter.list_models(&state, &signed_in()).await.error.as_deref(), Some("models 401"));
    }

    // ---------------------------------------------------------------------------- usage

    #[tokio::test]
    async fn usage_reads_the_three_meters_and_trusts_their_status() {
        let transport = MockTransport::new();
        transport.respond_json(
            StatusCode::OK,
            json!({ "usage": {
                "rolling": { "status": "ok", "percent": 100, "resetsAt": "2026-11-21T15:00:00.000Z" },
                "weekly": { "status": "rate-limited", "percent": 99, "resetsAt": "2026-11-23T00:00:00.000Z" },
                "monthly": { "status": "ok", "percent": 50, "resetsAt": "2026-12-01T00:00:00.000Z" },
            } }),
        );
        let state = adapter_state(transport.clone());
        let usage = OpencodeGoAdapter.fetch_usage(&state, &account(KEY)).await;
        assert_eq!(transport.requests()[0].url, "https://opencode.ai/inference/go/v1/usage");
        assert_eq!(usage.error, None);
        assert!(usage.account.is_empty(), "an email here would replace the label's workspace");
        let windows: Vec<_> = usage.windows.iter().map(|w| (w.label.as_str(), w.utilization, w.resets_at.as_deref(), w.window_seconds)).collect();
        assert_eq!(
            windows,
            [
                ("5h", Some(99.0), Some("2026-11-21T15:00:00.000Z"), Some(18_000)),
                ("Week", Some(100.0), Some("2026-11-23T00:00:00.000Z"), Some(604_800)),
                ("Month", Some(50.0), Some("2026-12-01T00:00:00.000Z"), None),
            ]
        );
    }

    #[tokio::test]
    async fn a_failed_usage_read_says_why_and_reports_no_windows() {
        let transport = MockTransport::new();
        transport.respond_json(
            StatusCode::FORBIDDEN,
            json!({ "type": "error", "error": { "type": "EntitlementError", "message": "OpenCode Go subscription required." } }),
        );
        // The status is what tells the Providers page the sign-in is over.
        transport.respond_json(StatusCode::UNAUTHORIZED, json!({ "type": "error", "error": { "message": "Invalid API key." } }));
        transport.expect(|_| Ok(UpstreamResponse::from_bytes(StatusCode::BAD_GATEWAY, HeaderMap::new(), "<html>")));
        transport.respond_json(StatusCode::OK, json!({ "usage": {} }));
        let state = adapter_state(transport.clone());
        for expected in ["OpenCode Go subscription required.", "usage 401", "usage 502", "the usage answer carries no meters"] {
            let usage = OpencodeGoAdapter.fetch_usage(&state, &account(KEY)).await;
            assert_eq!(usage.error.as_deref(), Some(expected));
            assert!(usage.stale && usage.windows.is_empty());
        }
    }

    // -------------------------------------------------------------------------- refresh

    #[tokio::test]
    async fn refresh_rotates_the_token_and_follows_the_workspace() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let user = insert_user(&pool, "go-refresh@example.com").await;
        let stale = StoredCredential {
            access_token: "old".into(),
            refresh_token: Some("rt-1".into()),
            expires_at: Some(iso_from_ms(now_ms() + 60_000)),
            account_id: Some("wrk_1".into()),
            client_id: Some("signed-in-with".into()),
            ..Default::default()
        };
        let row = insert_account(&pool, &user.id, "opencode-go", &stale).await;
        transport.respond_json(StatusCode::OK, json!({ "access_token": "new", "refresh_token": "rt-2", "expires_in": 3600, "org_id": "wrk_2" }));

        let fresh = OpencodeGoAdapter.refresh_if_needed(&state, AcquiredAccount { row, credential: stale }).await.unwrap();
        let credential = &fresh.credential;
        assert_eq!((credential.access_token.as_str(), credential.refresh_token.as_deref()), ("new", Some("rt-2")));
        assert_eq!(credential.account_id.as_deref(), Some("wrk_2"));
        assert!(credential.issued_at.is_some() && credential.expires_at.is_some());
        let sent = &transport.requests()[0];
        assert_eq!(sent.url, TOKEN_URL);
        assert_eq!(sent.json(), json!({ "grant_type": "refresh_token", "refresh_token": "rt-1", "client_id": "signed-in-with" }));

        // An hour's token is not due again on the next request.
        OpencodeGoAdapter.refresh_if_needed(&state, fresh).await.unwrap();
        assert_eq!(transport.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_pasted_key_is_never_refreshed() {
        let transport = MockTransport::new();
        let state = adapter_state(transport.clone());
        let same = OpencodeGoAdapter.refresh_if_needed(&state, account(KEY)).await.unwrap();
        assert_eq!(same.credential.access_token, KEY);
        assert!(transport.requests().is_empty());
    }
}
