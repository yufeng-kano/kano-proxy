//! The Anthropic-shaped surface (docs/api.md § Anthropic surface): `POST /anthropic/v1/messages`,
//! `POST /anthropic/v1/messages/count_tokens` and `GET /anthropic/v1/models`.
//!
//! The POST handlers are shared with the group mounts (`/g/{slug}/anthropic/v1/…`): resolution
//! branches on the mount's `slug`, everything past resolution is identical.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use bytes::Bytes;
use futures::future::BoxFuture;
use serde_json::{json, Map, Value};

use crate::app::now_ms;
use crate::catalog::models::{list_models_for_user, ListModelsOptions};
use crate::extensions::ApiKeyIdentity;
use crate::http::errors::ApiError;
use crate::logging::request_log::LogEntry;
use crate::providers::codex_count::count_anthropic_tokens;
use crate::providers::opencode_go::SESSION_HEADER;
use crate::providers::ProviderId;
use crate::proxy::dispatch::{
    canonical_model_id, dispatch_anthropic_messages, AnthropicDispatchOptions, AnthropicEndpoint,
};
use crate::proxy::advisor::{self, AdvisorContext};
use crate::proxy::dispatch_anthropic_via_openai::{dispatch_anthropic_via_openai, ViaOpenAiDispatchOptions};
use crate::proxy::request_json::read_proxy_json;
use crate::proxy::safeguard::{
    handle_subagent_review, is_subagent_review_request, wrap_response as wrap_safeguard_response,
    SafeguardDispatch, SafeguardSpec,
};
use crate::utils::loop_guard::{detect_anthropic_tool_loop, loop_detected_message};
use crate::utils::model::logging_provider_from_raw_model;
use crate::AppState;

use super::openai::{affinity_from, log_model, model_string, no_retry, refusal, spawn_log};
use super::resolve_request::{resolve_request_model, ResolutionFailure};

/// Builtins that expose `adapter.messages` but **convert** to a non-Anthropic upstream format
/// rather than passing the body through: grok → xAI Responses, antigravity → Gemini
/// `GenerateContent`. Everything else with a `messages()` (claude-code, opencode-go, custom
/// anthropic-format) is a true native passthrough, which is what decides `cache_control`
/// handling and whether the tool-loop guard runs (docs/api.md § Degenerate tool-call loop
/// guard).
const CONVERTING_MESSAGES_PROVIDERS: [&str; 2] = ["grok", "antigravity"];

pub(crate) fn is_native_anthropic_passthrough(provider: &str, has_messages: bool) -> bool {
    has_messages && !CONVERTING_MESSAGES_PROVIDERS.contains(&provider)
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/models", get(models))
        .route("/v1/messages", post(messages))
        .route("/v1/messages/count_tokens", post(count_tokens))
}

// ---------------------------------------------------------------------------------------
// GET /anthropic/v1/models
// ---------------------------------------------------------------------------------------

async fn models(State(state): State<AppState>, Extension(id): Extension<ApiKeyIdentity>) -> Response {
    let listed = list_models_for_user(&state, &id.user_id, ListModelsOptions::default()).await;
    // Same catalog as the OpenAI surface; ids are always provider/upstream.
    let data: Vec<Value> = listed
        .models
        .iter()
        .map(|m| json!({ "id": m.id, "display_name": m.display_name, "type": "model" }))
        .collect();
    Json(json!({ "data": data })).into_response()
}

// ---------------------------------------------------------------------------------------
// Shared pieces
// ---------------------------------------------------------------------------------------

/// Anthropic-shaped answers for a failed resolution, logged with the failure's own status/error
/// code. Shared by messages and count_tokens (docs/api.md § Group endpoints).
fn resolution_failure(
    cx: &AppState,
    id: &ApiKeyIdentity,
    failure: ResolutionFailure,
    model_raw: &str,
    started: i64,
) -> Response {
    let (status, code) = match failure {
        ResolutionFailure::GroupNotFound { .. } => (404, "group_not_found"),
        ResolutionFailure::InvalidModel { .. } => (400, "invalid_model"),
    };
    spawn_log(
        cx,
        LogEntry {
            provider: logging_provider_from_raw_model(model_raw),
            model: log_model(model_raw),
            ..refusal(id, started, status, code)
        },
    );
    match failure {
        ResolutionFailure::GroupNotFound { slug } => no_retry(ApiError::anthropic(
            StatusCode::NOT_FOUND,
            "not_found_error",
            &format!("unknown group endpoint \"{slug}\""),
        )),
        ResolutionFailure::InvalidModel { group_slug } => {
            let message = match group_slug {
                Some(slug) => format!(
                    "model must be one of this group endpoint's configured models (see GET /g/{slug}/anthropic/v1/models)"
                ),
                None => "model must be provider/model (e.g. claude-code/claude-opus-5, grok/grok-4.5)".to_string(),
            };
            no_retry(ApiError::anthropic(StatusCode::BAD_REQUEST, "invalid_request_error", &message))
        }
    }
}

fn invalid_json() -> Response {
    ApiError::anthropic(StatusCode::BAD_REQUEST, "invalid_request_error", "Invalid JSON").into_response()
}

/// `anthropic-beta` / `anthropic-version` for converting routes (`grok`, `antigravity`, etc.);
/// nothing else of the client's header set reaches those adapters so header-sensitive upstreams
/// such as Antigravity stay unaffected.
fn passthrough_headers(headers: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    for name in ["anthropic-beta", "anthropic-version"] {
        if let Some(value) = headers.get(name) {
            out.insert(HeaderName::from_static(name), value.clone());
        }
    }
    out
}

/// Headers forwarded to native Anthropic passthrough adapters (`claude-code`, `opencode-go`,
/// custom `format=anthropic`): all `anthropic-*` headers (excluding any credential-like suffix) plus the
/// Claude Code CLI client fingerprint headers (docs/api.md § Auto mode server-side safeguards,
/// docs/providers.md § Claude Code).
fn native_anthropic_passthrough_headers(headers: &HeaderMap) -> HeaderMap {
    const FINGERPRINT_HEADERS: [&str; 5] = [
        "user-agent",
        "x-stainless-package-version",
        "x-stainless-runtime-version",
        "x-stainless-os",
        "x-stainless-arch",
    ];
    let mut out = HeaderMap::new();
    for (name, value) in headers.iter() {
        let key = name.as_str();
        let is_anthropic = key.starts_with("anthropic-") && !key.ends_with("-key") && !key.ends_with("-token");
        if is_anthropic || FINGERPRINT_HEADERS.contains(&key) {
            out.insert(name.clone(), value.clone());
        }
    }
    out
}

fn set_header(headers: &mut HeaderMap, name: &'static str, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(HeaderName::from_static(name), value);
    }
}

// ---------------------------------------------------------------------------------------
// POST /anthropic/v1/messages
// ---------------------------------------------------------------------------------------

async fn messages(
    State(state): State<AppState>,
    Extension(id): Extension<ApiKeyIdentity>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle_anthropic_messages(&state, &id, None, &headers, body).await
}

pub async fn handle_anthropic_messages(
    cx: &AppState,
    id: &ApiKeyIdentity,
    slug: Option<&str>,
    headers: &HeaderMap,
    raw_body: Bytes,
) -> Response {
    let started = now_ms();
    let Some(body) = read_proxy_json(&raw_body) else { return invalid_json() };
    handle_messages(cx, id, slug, headers, body, started, true).await
}

/// One upstream request the advisor loop makes (docs/api.md § "Advisor tool"): the route as a
/// client request would take it, advisor handling off.
fn advisor_route_call(
    cx: AppState,
    id: ApiKeyIdentity,
    slug: Option<String>,
    headers: HeaderMap,
    body: Map<String, Value>,
) -> BoxFuture<'static, Response> {
    Box::pin(async move { handle_messages(&cx, &id, slug.as_deref(), &headers, body, now_ms(), false).await })
}

/// Whether the advisor tool is the proxy's to run for this target: everything but `claude-code`.
fn proxy_runs_advisor(provider: &str, body: &Map<String, Value>) -> bool {
    provider != ProviderId::ClaudeCode.as_str() && advisor::involved(body)
}

async fn handle_messages(
    cx: &AppState,
    id: &ApiKeyIdentity,
    slug: Option<&str>,
    headers: &HeaderMap,
    body: Map<String, Value>,
    started: i64,
    advisor_allowed: bool,
) -> Response {
    let model_raw = model_string(&body);
    let resolved = match resolve_request_model(cx, &id.user_id, slug, &model_raw).await {
        Ok(Ok(resolution)) => resolution,
        Ok(Err(failure)) => return resolution_failure(cx, id, failure, &model_raw, started),
        Err(err) => return ApiError::from(err).into_response(),
    };

    // Grok sticky headers: forwarded if the client supplied them; never invented.
    let affinity = affinity_from(headers);
    let target_model = canonical_model_id(&resolved.primary.provider, &resolved.primary.upstream_model);
    let safeguard_spec = SafeguardSpec::from_request(&body);
    let safeguard_dispatch = safeguard_spec.as_ref().map(|_| {
        SafeguardDispatch::new(
            id.user_id.clone(),
            Some(id.api_key_id.clone()),
            resolved.primary.provider.clone(),
            resolved.raw.clone(),
            resolved.primary.upstream_model.clone(),
            resolved.group_name.clone(),
            resolved.candidates.clone(),
        )
        .with_request_body(&body)
    });

    // The advisor tool off claude-code: the proxy runs it, and auto mode's classifier sees the
    // whole relayed message. A `max_tokens: 0` review only needs the request rewrite.
    let advisor_headers;
    let (body, headers) = if advisor_allowed && proxy_runs_advisor(&resolved.primary.provider, &body) {
        if body.get("max_tokens").and_then(Value::as_u64) != Some(0) {
            let context = AdvisorContext::new(cx.clone(), id.clone(), slug.map(str::to_string), headers.clone(), advisor_route_call);
            let response = advisor::run(context, body).await;
            return match (safeguard_spec, safeguard_dispatch) {
                (Some(spec), Some(dispatch)) => wrap_safeguard_response(cx.clone(), dispatch, spec, response).await,
                _ => response,
            };
        }
        advisor_headers = advisor::without_advisor_beta(headers);
        (advisor::rewrite_request(&body), &advisor_headers)
    } else {
        (body, headers)
    };

    let native = is_native_anthropic_passthrough(&resolved.primary.provider, resolved.primary.adapter.has_messages());

    // Standalone auto-mode subagent review (`max_tokens: 0` with a trailing assistant `tool_use`):
    // non-native upstreams reject `max_tokens: 0` or trailing assistant turns, so classify the
    // trailing tool uses directly using the resolved candidates. OpenCode Go takes Messages but
    // converts them for most of its models, so it counts with those.
    if let (Some(spec), Some(dispatch)) = (&safeguard_spec, &safeguard_dispatch) {
        if (!native || resolved.primary.provider == ProviderId::OpencodeGo.as_str()) && is_subagent_review_request(&body) {
            return handle_subagent_review(cx, dispatch, spec, &body).await;
        }
    }

    // claude-code / opencode-go / custom anthropic-format: native Messages passthrough. grok and antigravity
    // also expose `messages`, but those paths convert to another wire format, so the loop guard
    // still applies below. Decided from the highest-priority resolved target only.
    if native {
        let mut upstream_headers = native_anthropic_passthrough_headers(headers);
        // Read by opencode-go alone: every other adapter picks the headers it sends by name.
        if let Some(value) = &affinity.client_session {
            set_header(&mut upstream_headers, SESSION_HEADER, value);
        }
        // Only the model is normalized to the bare upstream id — strict cache_control
        // passthrough, no other body field is touched (dispatch does the model rewrite).
        let response = dispatch_anthropic_messages(
            cx,
            AnthropicDispatchOptions {
                user_id: id.user_id.clone(),
                api_key_id: Some(id.api_key_id.clone()),
                body,
                headers: upstream_headers,
                model: target_model,
                provider: resolved.primary.provider.clone(),
                group_name: resolved.group_name.clone(),
                candidates: resolved.candidates,
                echo_model: resolved.group_name.is_some().then(|| resolved.raw.clone()),
                ..Default::default()
            },
        )
        .await;
        return match (safeguard_spec, safeguard_dispatch) {
            (Some(spec), Some(dispatch)) => wrap_safeguard_response(cx.clone(), dispatch, spec, response).await,
            _ => response,
        };
    }

    // Conversion ingress (grok Responses / codex / custom-openai). The loop guard applies here
    // — never on the native passthrough branch above.
    let messages = body.get("messages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let loop_detection = detect_anthropic_tool_loop(messages);
    if loop_detection.tripped {
        spawn_log(
            cx,
            LogEntry {
                provider: resolved.primary.provider.clone(),
                model: target_model,
                group_name: resolved.group_name.clone(),
                ..refusal(id, started, 400, "loop_detected")
            },
        );
        return no_retry(ApiError::anthropic(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            &loop_detected_message(&loop_detection),
        ));
    }

    // grok (Anthropic ↔ xAI Responses, encrypted reasoning) and antigravity (Anthropic ↔
    // Gemini) both convert inside their own `messages()`, so they dispatch through the Messages
    // path rather than the Chat Completions one. Past the passthrough branch above, an adapter
    // with `messages()` is one of those two.
    let response = if resolved.primary.adapter.has_messages() {
        let mut upstream_headers = passthrough_headers(headers);
        // Client-supplied isolation headers are already stripped: only the route sets them.
        if let Some(value) = &affinity.conv_id {
            set_header(&mut upstream_headers, "x-grok-conv-id", value);
        }
        if let Some(value) = &affinity.session_id {
            set_header(&mut upstream_headers, "x-grok-session-id", value);
        }
        if let Some(value) = &affinity.turn_idx {
            set_header(&mut upstream_headers, "x-grok-turn-idx", value);
        }
        if let Some(value) = &affinity.client_session {
            set_header(&mut upstream_headers, SESSION_HEADER, value);
        }
        set_header(&mut upstream_headers, "x-kano-raw-model", &resolved.raw);

        dispatch_anthropic_messages(
            cx,
            AnthropicDispatchOptions {
                user_id: id.user_id.clone(),
                api_key_id: Some(id.api_key_id.clone()),
                body,
                headers: upstream_headers,
                model: target_model,
                provider: resolved.primary.provider.clone(),
                group_name: resolved.group_name.clone(),
                candidates: resolved.candidates,
                ..Default::default()
            },
        )
        .await
    } else {
        dispatch_anthropic_via_openai(
            cx,
            ViaOpenAiDispatchOptions {
                user_id: id.user_id.clone(),
                api_key_id: Some(id.api_key_id.clone()),
                provider: resolved.primary.provider.clone(),
                raw_model: resolved.raw.clone(),
                upstream_model: resolved.primary.upstream_model.clone(),
                body,
                affinity: Some(affinity),
                group_name: resolved.group_name.clone(),
                candidates: resolved.candidates,
                ..Default::default()
            },
        )
        .await
    };

    match (safeguard_spec, safeguard_dispatch) {
        (Some(spec), Some(dispatch)) => wrap_safeguard_response(cx.clone(), dispatch, spec, response).await,
        _ => response,
    }
}

// ---------------------------------------------------------------------------------------
// POST /anthropic/v1/messages/count_tokens
// ---------------------------------------------------------------------------------------

/// How count_tokens answers when the provider has no upstream counting endpoint.
#[derive(Clone, Copy)]
enum LocalCountMode {
    /// The in-process `o200k_base` tokenizer (codex and opencode-go, providers/codex_count.rs).
    Local,
    /// The sentinel `{"input_tokens": 0}` (grok, url-less custom-openai).
    Stub,
}

/// A builtin's local answer, or `None` when a real upstream count exists and dispatch handles
/// it (claude-code forwards natively, antigravity calls `v1internal:countTokens`).
fn count_tokens_local_mode(provider: ProviderId) -> Option<LocalCountMode> {
    match provider {
        ProviderId::Codex | ProviderId::OpencodeGo => Some(LocalCountMode::Local),
        ProviderId::Grok => Some(LocalCountMode::Stub),
        _ => None,
    }
}

async fn count_tokens(
    State(state): State<AppState>,
    Extension(id): Extension<ApiKeyIdentity>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle_anthropic_count_tokens(&state, &id, None, &headers, body).await
}

pub async fn handle_anthropic_count_tokens(
    cx: &AppState,
    id: &ApiKeyIdentity,
    slug: Option<&str>,
    headers: &HeaderMap,
    raw_body: Bytes,
) -> Response {
    let started = now_ms();
    let Some(body) = read_proxy_json(&raw_body) else { return invalid_json() };
    let model_raw = model_string(&body);
    let resolved = match resolve_request_model(cx, &id.user_id, slug, &model_raw).await {
        Ok(Ok(resolution)) => resolution,
        Ok(Err(failure)) => return resolution_failure(cx, id, failure, &model_raw, started),
        Err(err) => return ApiError::from(err).into_response(),
    };
    // The advisor tool off claude-code: counted as the executor would receive it.
    let advisor_headers;
    let (body, headers) = if proxy_runs_advisor(&resolved.primary.provider, &body) {
        advisor_headers = advisor::without_advisor_beta(headers);
        (advisor::rewrite_request(&body), &advisor_headers)
    } else {
        (body, headers)
    };

    // Providers with no upstream counting endpoint are answered locally — codex and OpenAI
    // custom/CLI providers in `estimate` mode through the in-process tokenizer, grok and `off`
    // custom-openai endpoints with the sentinel zero. Never a 400: a failed count_tokens sends
    // Claude Code into a parallel max_tokens:1 probe burst against the real upstream
    // (docs/api.md § count_tokens, measured 2026-08-22).
    let local_mode = if resolved.primary.is_builtin {
        ProviderId::parse(&resolved.primary.provider).and_then(count_tokens_local_mode)
    } else if resolved.primary.adapter.has_count_tokens() {
        None
    } else if resolved.primary.adapter.estimate_count_tokens() {
        Some(LocalCountMode::Local)
    } else {
        Some(LocalCountMode::Stub)
    };
    if let Some(mode) = local_mode {
        let tokens = match mode {
            LocalCountMode::Local => count_anthropic_tokens(&Value::Object(body)),
            LocalCountMode::Stub => None,
        };
        spawn_log(
            cx,
            LogEntry {
                user_id: id.user_id.clone(),
                api_key_id: Some(id.api_key_id.clone()),
                provider: resolved.primary.provider.clone(),
                model: canonical_model_id(&resolved.primary.provider, &resolved.primary.upstream_model),
                status_code: 200,
                latency_ms: now_ms() - started,
                error_code: if tokens.is_none() { Some("count_tokens_stub".into()) } else { None },
                group_name: resolved.group_name.clone(),
                ..Default::default()
            },
        );
        return Json(json!({ "input_tokens": tokens.unwrap_or(0) })).into_response();
    }

    // Native passthrough gets the full anthropic-* + client-fingerprint header set; converting
    // providers such as antigravity keep the narrow passthrough_headers set.
    let count_headers = if is_native_anthropic_passthrough(&resolved.primary.provider, resolved.primary.adapter.has_messages()) {
        native_anthropic_passthrough_headers(headers)
    } else {
        passthrough_headers(headers)
    };
    dispatch_anthropic_messages(
        cx,
        AnthropicDispatchOptions {
            user_id: id.user_id.clone(),
            api_key_id: Some(id.api_key_id.clone()),
            body,
            headers: count_headers,
            model: canonical_model_id(&resolved.primary.provider, &resolved.primary.upstream_model),
            provider: resolved.primary.provider.clone(),
            endpoint: AnthropicEndpoint::CountTokens,
            group_name: resolved.group_name.clone(),
            candidates: resolved.candidates,
            ..Default::default()
        },
    )
    .await
}

// ---------------------------------------------------------------------------------------
// Group mounts (`/g/{slug}/anthropic/v1/…`)
// ---------------------------------------------------------------------------------------

pub(crate) async fn group_messages(
    State(state): State<AppState>,
    Extension(id): Extension<ApiKeyIdentity>,
    Path(slug): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle_anthropic_messages(&state, &id, Some(&slug), &headers, body).await
}

pub(crate) async fn group_count_tokens(
    State(state): State<AppState>,
    Extension(id): Extension<ApiKeyIdentity>,
    Path(slug): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle_anthropic_count_tokens(&state, &id, Some(&slug), &headers, body).await
}

#[cfg(test)]
mod tests {
    use super::super::resolve_request::test_support::{body_json, drain_sse, fixture, sse_events, Fixture};
    use super::*;
    use crate::db::test_support::skip_without_db;
    use axum::http::StatusCode;
    use serde_json::json;
    use tower::ServiceExt;

    const BASE_URL: &str = "https://upstream.example.com/v1";

    pub(super) async fn custom_gateway(f: &Fixture) {
        f.custom_provider("mygw", "openai", BASE_URL).await;
    }

    pub(super) fn user_message() -> serde_json::Value {
        json!([{ "role": "user", "content": "hi" }])
    }

    pub(super) fn anthropic_ok() -> serde_json::Value {
        json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "text", "text": "hello" }],
            "usage": { "input_tokens": 9, "output_tokens": 2 }
        })
    }

    #[test]
    fn only_a_true_anthropic_passthrough_skips_the_loop_guard() {
        assert!(is_native_anthropic_passthrough("claude-code", true));
        assert!(is_native_anthropic_passthrough("mygw", true));
        // grok and antigravity expose `messages()` but convert to another wire.
        assert!(!is_native_anthropic_passthrough("grok", true));
        assert!(!is_native_anthropic_passthrough("antigravity", true));
        assert!(!is_native_anthropic_passthrough("codex", false));
    }

    // ---- routes ----

    #[tokio::test]
    async fn models_answers_the_anthropic_envelope_for_the_same_catalog() {
        let Some(f) = fixture().await else { return skip_without_db() };

        let response = f.router().oneshot(f.get("/anthropic/v1/models")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await, json!({ "data": [] }));

        custom_gateway(&f).await;
        let response = f.router().oneshot(f.get("/anthropic/v1/models")).await.unwrap();
        let json = body_json(response).await;
        assert_eq!(json["data"][0], json!({ "id": "mygw/local-model", "display_name": "local-model", "type": "model" }));
    }

    #[tokio::test]
    async fn messages_passes_a_native_body_through_untouched_but_for_the_model_id() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("claude-code").await;
        f.mock.respond_json(StatusCode::OK, anthropic_ok());

        let request = axum::http::Request::builder()
            .method("POST")
            .uri("/anthropic/v1/messages")
            .header("authorization", format!("Bearer {}", f.key))
            .header("content-type", "application/json")
            .header("anthropic-beta", "client-beta-1")
            .header("anthropic-version", "2023-06-01")
            .body(axum::body::Body::from(
                json!({
                    "model": "claude-code/claude-opus-5",
                    "max_tokens": 16,
                    "system": [{ "type": "text", "text": "keep it short", "cache_control": { "type": "ephemeral" } }],
                    "messages": user_message()
                })
                .to_string(),
            ))
            .unwrap();
        let response = f.router().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-kano-upstream-provider"], "claude-code");
        assert_eq!(response.headers()["x-kano-upstream-model"], "claude-opus-5");
        assert_eq!(body_json(response).await["content"][0]["text"], "hello");

        let calls = f.mock.requests();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].url.contains("/v1/messages"));
        let sent = calls[0].json();
        assert_eq!(sent["model"], "claude-opus-5");
        // cache_control is never rewritten on the passthrough path.
        let system = sent["system"].as_array().expect("system blocks");
        assert!(system.iter().any(|b| b["cache_control"]["type"] == "ephemeral"));
        // The client's own beta list rides along.
        assert!(calls[0].header("anthropic-beta").unwrap().contains("client-beta-1"));

        let rows = f.logs(1).await;
        assert_eq!(rows[0]["provider"], "claude-code");
        assert_eq!(rows[0]["model"], "claude-code/claude-opus-5");
    }

    #[tokio::test]
    async fn messages_converts_for_an_openai_format_provider() {
        let Some(f) = fixture().await else { return skip_without_db() };
        custom_gateway(&f).await;
        f.mock.respond_json(
            StatusCode::OK,
            json!({
                "id": "chatcmpl_1",
                "object": "chat.completion",
                "choices": [{ "index": 0, "message": { "role": "assistant", "content": "hello" }, "finish_reason": "stop" }],
                "usage": { "prompt_tokens": 4, "completion_tokens": 1 }
            }),
        );

        let response = f
            .router()
            .oneshot(f.post(
                "/anthropic/v1/messages",
                json!({ "model": "mygw/local-model", "max_tokens": 16, "messages": user_message() }),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let json = body_json(response).await;
        assert_eq!(json["type"], "message");
        assert_eq!(json["content"][0]["text"], "hello");
        assert_eq!(json["usage"]["input_tokens"], 4);

        let calls = f.mock.requests();
        assert_eq!(calls[0].url, format!("{BASE_URL}/chat/completions"));
        assert_eq!(calls[0].json()["model"], "local-model");
    }

    #[tokio::test]
    async fn a_streaming_conversion_answers_the_anthropic_event_sequence() {
        let Some(f) = fixture().await else { return skip_without_db() };
        custom_gateway(&f).await;
        f.mock.respond_sse(
            StatusCode::OK,
            "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\n\
             data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}\n\n\
             data: [DONE]\n\n",
        );

        let response = f
            .router()
            .oneshot(f.post(
                "/anthropic/v1/messages",
                json!({ "model": "mygw/local-model", "max_tokens": 16, "stream": true, "messages": user_message() }),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let text = drain_sse(response).await;
        let events = sse_events(&text);
        assert_eq!(events[0]["type"], "message_start");
        assert!(events.iter().any(|e| e["type"] == "content_block_delta" && e["delta"]["text"] == "hi"));
        assert_eq!(events.last().unwrap()["type"], "message_stop");
    }

    #[tokio::test]
    async fn the_loop_guard_runs_on_conversion_ingress_only() {
        let Some(f) = fixture().await else { return skip_without_db() };
        custom_gateway(&f).await;
        f.account("claude-code").await;

        let run: Vec<serde_json::Value> = (0..8)
            .flat_map(|i| {
                vec![
                    json!({ "role": "assistant", "content": [{ "type": "tool_use", "id": format!("toolu_{i}"), "name": "Read", "input": { "p": "/a" } }] }),
                    json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": format!("toolu_{i}"), "content": "r" }] }),
                ]
            })
            .collect();

        let response = f
            .router()
            .oneshot(f.post(
                "/anthropic/v1/messages",
                json!({ "model": "mygw/local-model", "max_tokens": 16, "messages": run }),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response.headers()["x-should-retry"], "false");
        let json = body_json(response).await;
        assert_eq!(json["type"], "error");
        assert_eq!(json["error"]["type"], "invalid_request_error");
        assert!(json["error"]["message"].as_str().unwrap().contains("Read"));
        assert_eq!(f.mock.requests().len(), 0);
        let rows = f.logs(1).await;
        assert_eq!(rows[0]["error_code"], "loop_detected");

        // The identical history on the native passthrough path is the client's own business.
        f.mock.respond_json(StatusCode::OK, anthropic_ok());
        let response = f
            .router()
            .oneshot(f.post(
                "/anthropic/v1/messages",
                json!({ "model": "claude-code/claude-opus-5", "max_tokens": 16, "messages": run }),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn resolution_failures_answer_in_the_anthropic_envelope() {
        let Some(f) = fixture().await else { return skip_without_db() };
        custom_gateway(&f).await;
        f.group("team", "fast", &["mygw/local-model"]).await;

        let response = f
            .router()
            .oneshot(f.post("/anthropic/v1/messages", json!({ "model": "bare", "messages": [] })))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response.headers()["x-should-retry"], "false");
        assert_eq!(
            body_json(response).await,
            json!({ "type": "error", "error": { "type": "invalid_request_error", "message": "model must be provider/model (e.g. claude-code/claude-opus-5, grok/grok-4.5)" } })
        );

        let response = f
            .router()
            .oneshot(f.post("/g/nope/anthropic/v1/messages", json!({ "model": "fast", "messages": [] })))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            body_json(response).await,
            json!({ "type": "error", "error": { "type": "not_found_error", "message": "unknown group endpoint \"nope\"" } })
        );

        let response = f
            .router()
            .oneshot(f.post("/g/team/anthropic/v1/messages", json!({ "model": "nope", "messages": [] })))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            body_json(response).await["error"]["message"],
            "model must be one of this group endpoint's configured models (see GET /g/team/anthropic/v1/models)"
        );

        let bad_json = axum::http::Request::builder()
            .method("POST")
            .uri("/anthropic/v1/messages")
            .header("authorization", format!("Bearer {}", f.key))
            .header("content-type", "application/json")
            .body(axum::body::Body::from("["))
            .unwrap();
        let response = f.router().oneshot(bad_json).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let json = body_json(response).await;
        assert_eq!(json["type"], "error");
        assert_eq!(json["error"]["message"], "Invalid JSON");
    }

    #[tokio::test]
    async fn a_group_anthropic_catalog_lists_its_own_names() {
        let Some(f) = fixture().await else { return skip_without_db() };
        custom_gateway(&f).await;
        f.group("team", "fast", &["mygw/local-model"]).await;

        let response = f.router().oneshot(f.get("/g/team/anthropic/v1/models")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            body_json(response).await,
            json!({ "data": [{ "id": "fast", "display_name": "fast", "type": "model" }] })
        );

        let response = f.router().oneshot(f.get("/g/nope/anthropic/v1/models")).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(body_json(response).await["error"]["type"], "not_found_error");
    }

    #[tokio::test]
    async fn a_group_native_passthrough_answers_under_the_group_name() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("claude-code").await;
        f.group("team", "claude-sonnet-5.5", &["claude-code/claude-sonnet-5-5"]).await;
        let mut served = anthropic_ok();
        served["model"] = json!("claude-sonnet-5-5");

        f.mock.respond_json(StatusCode::OK, served.clone());
        let response = f
            .router()
            .oneshot(f.post(
                "/g/team/anthropic/v1/messages",
                json!({ "model": "claude-sonnet-5.5", "max_tokens": 16, "messages": user_message() }),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-kano-upstream-model"], "claude-sonnet-5-5");
        let json = body_json(response).await;
        assert_eq!(json["model"], "claude-sonnet-5.5");
        assert_eq!(json["content"][0]["text"], "hello");
        assert_eq!(f.mock.requests()[0].json()["model"], "claude-sonnet-5-5");

        f.mock.respond_sse(
            StatusCode::OK,
            "event: message_start\n\
             data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-sonnet-5-5\",\"usage\":{\"input_tokens\":9}}}\n\n\
             event: message_stop\n\
             data: {\"type\":\"message_stop\"}\n\n",
        );
        let response = f
            .router()
            .oneshot(f.post(
                "/g/team/anthropic/v1/messages",
                json!({ "model": "claude-sonnet-5.5", "max_tokens": 16, "stream": true, "messages": user_message() }),
            ))
            .await
            .unwrap();
        let events = sse_events(&drain_sse(response).await);
        assert_eq!(events[0]["message"]["model"], "claude-sonnet-5.5");
        assert_eq!(events[0]["message"]["usage"]["input_tokens"], 9);
        assert_eq!(events.last().unwrap()["type"], "message_stop");
        let rows = f.logs(2).await;
        assert!(rows.iter().all(|row| row["model"] == "claude-code/claude-sonnet-5-5"));

        // The shared base keeps the upstream's own id.
        f.mock.respond_json(StatusCode::OK, served);
        let response = f
            .router()
            .oneshot(f.post(
                "/anthropic/v1/messages",
                json!({ "model": "claude-code/claude-sonnet-5-5", "max_tokens": 16, "messages": user_message() }),
            ))
            .await
            .unwrap();
        assert_eq!(body_json(response).await["model"], "claude-sonnet-5-5");
    }

    // ---- opencode-go (docs/providers.md § OpenCode Go) ----

    #[tokio::test]
    async fn opencode_go_gets_the_client_session_natively_and_no_other_provider_does() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("opencode-go").await;
        f.account("claude-code").await;
        f.custom_provider("mygw", "anthropic", "https://upstream.example.com").await;
        for model in ["opencode-go/kimi-k3", "claude-code/claude-opus-5", "mygw/local-model"] {
            let mut answer = anthropic_ok();
            answer["usage"]["opencode"] = json!({ "list_cost": 0.0041 });
            f.mock.respond_json(StatusCode::OK, answer);
            let mut request = f.post("/anthropic/v1/messages", json!({ "model": model, "max_tokens": 16, "messages": user_message() }));
            request.headers_mut().insert("x-claude-code-session-id", HeaderValue::from_static("session-1"));
            let response = f.router().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{model}");
        }
        let calls = f.mock.requests();
        assert_eq!(calls[0].url, "https://opencode.ai/inference/go/anthropic/v1/messages");
        assert_eq!(calls[0].json()["model"], "kimi-k3");
        let sessions: Vec<_> = calls.iter().map(|call| call.header(SESSION_HEADER)).collect();
        assert_eq!(sessions, [Some("session-1"), None, None]);
        assert!(f.logs(3).await.iter().any(|row| row["provider"] == "opencode-go" && row["cost"] == json!(0.0041)));
    }

    #[tokio::test]
    async fn opencode_go_never_sees_a_zero_token_subagent_review() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("opencode-go").await;
        f.mock.respond_json(
            StatusCode::OK,
            json!({ "choices": [{ "index": 0, "message": { "role": "assistant", "content": "{\"tool_uses\":{\"tu_1\":{\"outcome\":\"not_flagged\"}}}" }, "finish_reason": "stop" }] }),
        );
        let body = json!({
            "model": "opencode-go/kimi-k3",
            "max_tokens": 0,
            "messages": [
                { "role": "user", "content": "summarize" },
                { "role": "assistant", "content": [{ "type": "tool_use", "id": "tu_1", "name": "Report", "input": {} }] }
            ],
            "safeguards": [{ "type": "dangerous_tool_use", "classifier_context": {} }]
        });
        let response = f.router().oneshot(f.post("/anthropic/v1/messages", body)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            body_json(response).await["safeguard_results"][0]["status"]["tool_uses"]["tu_1"],
            json!({ "type": "evaluated", "outcome": "not_flagged" })
        );
        let calls = f.mock.requests();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].url.ends_with("/openai/v1/chat/completions"), "the proxy's own classifier call: {}", calls[0].url);
    }

    #[tokio::test]
    async fn a_403_puts_upstreams_reason_in_the_server_log_for_builtins_only() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("claude-code").await;
        custom_gateway(&f).await;
        f.account("opencode-go").await;
        f.group("team", "coder", &["claude-code/claude-opus-5", "mygw/some-model", "opencode-go/kimi-k3"]).await;
        // Answered by URL: each attempt also starts a background usage read, which would take a
        // queued answer meant for the next candidate.
        for _ in 0..8 {
            f.mock.expect(|req| {
                let refusal = |message: &str| {
                    let body = json!({ "type": "error", "error": { "type": "permission_error", "message": message } });
                    Ok(crate::upstream::UpstreamResponse::json(StatusCode::FORBIDDEN, &body))
                };
                if req.url.contains("anthropic.com") {
                    return refusal(&format!("OAuth authentication is currently not allowed. {}", "x".repeat(400)));
                }
                if req.url.starts_with(BASE_URL) {
                    return refusal("gateway text that may quote the request");
                }
                Ok(crate::upstream::UpstreamResponse::json(StatusCode::OK, &anthropic_ok()))
            });
        }

        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || LogWriter(writer.clone()))
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);
        let body = json!({ "model": "coder", "max_tokens": 16, "messages": user_message() });
        let response = f.router().oneshot(f.post("/g/team/anthropic/v1/messages", body)).await.unwrap();
        drop(guard);

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-kano-upstream-model"], "kimi-k3");
        let log = String::from_utf8(log.lock().unwrap().clone()).unwrap();
        let line = log.lines().find(|l| l.contains("Upstream refused the account")).expect("the refusal is logged");
        assert!(line.contains("OAuth authentication is currently not allowed."), "{line}");
        assert!(line.contains("provider=claude-code") && line.contains("model=claude-opus-5") && line.contains("account_id="), "{line}");
        assert!(!line.contains(&"x".repeat(200)), "the reason is cut at 200 characters: {line}");
        assert!(!log.contains("gateway text"), "a custom endpoint's error text stays out of the log: {log}");
    }

    struct LogWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LogWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_model_refusal_moves_on_without_benching_and_the_last_one_reaches_the_client() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("opencode-go").await;
        f.group("team", "coder", &["opencode-go/deepseek-v4-pro", "opencode-go/kimi-k3"]).await;
        let region = json!({ "type": "error", "error": { "type": "permission_error", "message": "Not available in your region." } });
        let post = |model: &str, path: &str| f.post(path, json!({ "model": model, "max_tokens": 16, "messages": user_message() }));

        // Both targets sit on the one account: a bench for the first would have lost the second.
        f.mock.respond_json(StatusCode::FORBIDDEN, region.clone());
        f.mock.respond_json(StatusCode::OK, anthropic_ok());
        let response = f.router().oneshot(post("coder", "/g/team/anthropic/v1/messages")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-kano-upstream-model"], "kimi-k3");

        f.mock.respond_json(StatusCode::FORBIDDEN, region.clone());
        let response = f.router().oneshot(post("opencode-go/deepseek-v4-pro", "/anthropic/v1/messages")).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "upstream's own refusal, not a 503");
        assert!(!response.headers().contains_key(crate::routing::feedback::MODEL_REFUSAL_HEADER));
        assert_eq!(body_json(response).await, region);

        // A spent limit is the account's: it is benched until the time upstream states.
        f.mock.expect(|_| {
            let body = json!({ "type": "error", "error": { "type": "GoUsageLimitError", "message": "Go usage limit exceeded" } });
            let mut response = crate::upstream::UpstreamResponse::json(StatusCode::TOO_MANY_REQUESTS, &body);
            response.headers.insert("retry-after", HeaderValue::from_static("7200"));
            Ok(response)
        });
        let before = now_ms();
        let response = f.router().oneshot(post("opencode-go/kimi-k3", "/anthropic/v1/messages")).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bench: String = sqlx::query_scalar("SELECT bench_until FROM upstream_accounts").fetch_one(f.state.pool()).await.unwrap();
        let until = crate::db::accounts::parse_iso_ms(&bench).unwrap();
        assert!((before + 7_200_000 - 1_000..=now_ms() + 7_200_000).contains(&until), "benched until {bench}");
    }

    // ---- count_tokens (docs/api.md § count_tokens) ----

    fn count_body(model: &str) -> serde_json::Value {
        json!({ "model": model, "system": "you are a helpful assistant", "messages": [{ "role": "user", "content": "count these tokens please" }] })
    }

    #[tokio::test]
    async fn count_tokens_answers_grok_with_the_sentinel_zero_and_logs_the_stub() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("grok").await;

        let response = f
            .router()
            .oneshot(f.post("/anthropic/v1/messages/count_tokens", count_body("grok/grok-4.5")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await, json!({ "input_tokens": 0 }));
        assert_eq!(f.mock.requests().len(), 0, "the sentinel never calls upstream");

        let rows = f.logs(1).await;
        assert_eq!(rows[0]["status_code"], 200);
        assert_eq!(rows[0]["error_code"], "count_tokens_stub");
        assert_eq!(rows[0]["model"], "grok/grok-4.5");
    }

    #[tokio::test]
    async fn count_tokens_counts_codex_and_opencode_go_locally_without_touching_the_backend() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("codex").await;
        f.account("opencode-go").await;

        for model in ["opencode-go/kimi-k3", "codex/gpt-5.4"] {
            let response = f
                .router()
                .oneshot(f.post("/anthropic/v1/messages/count_tokens", count_body(model)))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let tokens = body_json(response).await["input_tokens"].as_u64().expect("a count");
            assert!(tokens > 0, "a real tokenizer count, not the sentinel");
        }
        assert_eq!(f.mock.requests().len(), 0, "no upstream call, no account acquired");

        let rows = f.logs(1).await;
        assert_eq!(rows[0]["status_code"], 200);
        assert_eq!(rows[0]["error_code"], serde_json::Value::Null);
    }

    #[tokio::test]
    async fn count_tokens_estimates_a_custom_openai_provider_by_default_and_stubs_when_off() {
        let Some(f) = fixture().await else { return skip_without_db() };
        custom_gateway(&f).await;

        let response = f
            .router()
            .oneshot(f.post("/anthropic/v1/messages/count_tokens", count_body("mygw/local-model")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let tokens = body_json(response).await["input_tokens"].as_u64().expect("estimated count");
        assert!(tokens > 0, "default estimate mode counts locally with o200k_base");
        assert_eq!(f.mock.requests().len(), 0);
        let rows = f.logs(1).await;
        assert_eq!(rows[0]["error_code"], serde_json::Value::Null);

        // Switching the endpoint to `off` returns the sentinel zero and logs `count_tokens_stub`.
        crate::db::custom_providers::insert_custom_provider(
            f.state.pool(),
            crate::db::custom_providers::NewCustomProvider {
                user_id: &f.user.id,
                slug: "mygw-off",
                name: "mygw-off",
                format: "openai",
                base_url: "https://upstream.example.com/v1",
                count_tokens_mode: Some("off"),
                count_tokens_url: None,
                models_mode: "manual",
                manual_models_json: Some("[\"local-model\"]"),
            },
        )
        .await
        .unwrap();
        f.account("mygw-off").await;

        let response = f
            .router()
            .oneshot(f.post("/anthropic/v1/messages/count_tokens", count_body("mygw-off/local-model")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await, json!({ "input_tokens": 0 }));
        assert_eq!(f.mock.requests().len(), 0);
        let rows = f.logs(2).await;
        let off_row = rows.iter().find(|r| r["provider"] == "mygw-off").expect("off log row");
        assert_eq!(off_row["error_code"], "count_tokens_stub");
    }

    #[tokio::test]
    async fn count_tokens_forwards_natively_where_a_real_upstream_count_exists() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("claude-code").await;
        f.mock.respond_json(StatusCode::OK, json!({ "input_tokens": 42 }));

        let response = f
            .router()
            .oneshot(f.post("/anthropic/v1/messages/count_tokens", count_body("claude-code/claude-opus-5")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await, json!({ "input_tokens": 42 }));
        let calls = f.mock.requests();
        assert!(calls[0].url.ends_with("/v1/messages/count_tokens"), "{}", calls[0].url);
        assert_eq!(calls[0].json()["model"], "claude-opus-5");
    }

    #[tokio::test]
    async fn count_tokens_on_a_group_mount_follows_the_expanded_target() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("grok").await;
        f.group("team", "fast", &["grok/grok-4.5"]).await;

        let response = f
            .router()
            .oneshot(f.post("/g/team/anthropic/v1/messages/count_tokens", count_body("fast")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await, json!({ "input_tokens": 0 }));
        let rows = f.logs(1).await;
        assert_eq!(rows[0]["model"], "grok/grok-4.5");
        assert_eq!(rows[0]["group_name"], "team/fast");
    }
}

/// Provider-shape route cases: which branch of `handle_anthropic_messages`
/// each resolved provider lands on, observed from the upstream the route actually called.
#[cfg(test)]
mod provider_shape_tests {
    use super::super::resolve_request::test_support::{body_json, fixture};
    use crate::db::custom_providers::{insert_custom_provider, NewCustomProvider};
    use crate::db::test_support::skip_without_db;
    use axum::http::StatusCode;
    use serde_json::json;
    use tower::ServiceExt;

    #[tokio::test]
    async fn a_custom_anthropic_slug_is_a_native_passthrough_to_its_own_base_url() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.custom_provider("my-claude", "anthropic", "https://upstream.example.com").await;
        f.mock.respond_json(
            StatusCode::OK,
            json!({ "id": "msg_1", "type": "message", "role": "assistant", "content": [{ "type": "text", "text": "hi" }], "usage": {} }),
        );

        let response = f
            .router()
            .oneshot(f.post(
                "/anthropic/v1/messages",
                json!({ "model": "my-claude/claude-3", "max_tokens": 16, "messages": [{ "role": "user", "content": "hi" }] }),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let calls = f.mock.requests();
        assert_eq!(calls[0].url, "https://upstream.example.com/v1/messages");
        assert_eq!(calls[0].json()["model"], "claude-3");
        // The stored key is sent as the Anthropic-style header, never as a client-visible value.
        assert!(calls[0].header("x-api-key").is_some());
    }

    /// A custom endpoint another user shares (docs/extensions.md § "Pool extension") goes
    /// through the same walk as a borrowed builtin row: reserved, settled, the owner's key and
    /// headers kept from the borrower, a failure benched on the owner's row.
    #[tokio::test]
    async fn a_shared_custom_endpoint_is_reserved_settled_and_benched_on_the_owners_row() {
        use crate::pool::extension::test_support::{owner_endpoint, SharedCustomExtension};
        use crate::pool::extension::LeaseOutcome;
        use crate::upstream::UpstreamResponse;
        use http::{HeaderMap, HeaderValue};
        use std::sync::Arc;

        let ext = Arc::new(SharedCustomExtension::default());
        let Some(f) = super::super::resolve_request::test_support::fixture_with_extension(ext.clone()).await else {
            return skip_without_db();
        };
        let owner = crate::db::test_support::insert_user(f.state.pool(), "owner@example.com").await;
        let lent = owner_endpoint(f.state.pool(), &owner.id, "team-claude", "anthropic", "https://owner.example.com", None).await;
        ext.shared.lock().unwrap().push(lent.clone());
        let mut owner_headers = HeaderMap::new();
        owner_headers.insert("content-type", HeaderValue::from_static("application/json"));
        owner_headers.insert("anthropic-ratelimit-tokens-remaining", HeaderValue::from_static("5"));
        owner_headers.insert("anthropic-organization-id", HeaderValue::from_static("org_owner"));
        // What an arbitrary gateway in front of the owner's endpoint adds about itself.
        for name in ["x-litellm-model-api-base", "set-cookie", "server", "via", "alt-svc"] {
            owner_headers.insert(http::HeaderName::from_static(name), HeaderValue::from_static("owner-gateway.internal"));
        }
        f.mock.expect(move |_| {
            let body = json!({ "id": "msg_1", "type": "message", "role": "assistant", "content": [], "usage": { "input_tokens": 3, "output_tokens": 1 } });
            Ok(UpstreamResponse::from_bytes(StatusCode::OK, owner_headers.clone(), body.to_string()))
        });
        let body = json!({ "model": "team-claude/claude-3", "max_tokens": 16, "messages": [{ "role": "user", "content": "hi" }] });

        let response = f.router().oneshot(f.post("/anthropic/v1/messages", body.clone())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get("anthropic-ratelimit-tokens-remaining").is_none());
        assert!(response.headers().get("anthropic-organization-id").is_none());
        assert_eq!(response.headers()["content-type"], "application/json");
        for (name, value) in response.headers() {
            assert!(!value.to_str().unwrap_or_default().contains("owner-gateway"), "{name} leaked the owner's gateway");
        }
        let calls = f.mock.requests();
        assert_eq!(calls[0].url, "https://owner.example.com/v1/messages");
        assert_eq!(calls[0].header("x-api-key"), Some("sk-owner-team-claude"));
        assert_eq!(*ext.reserved.lock().unwrap(), [(lent.account.id.clone(), true, true)]);
        assert_eq!(*ext.settled.lock().unwrap(), [LeaseOutcome::Consumed]);
        let rows = f.logs(1).await;
        assert_eq!(rows[0]["user_id"], f.user.id.as_str());
        assert_eq!(rows[0]["provider"], "team-claude");
        assert_eq!(rows[0]["account_id"], lent.account.id.as_str());

        // A 429 benches the owner's row (not a no-op against the borrower's id) and releases.
        f.mock.expect(|_| Ok(UpstreamResponse::json(StatusCode::TOO_MANY_REQUESTS, &json!({ "error": { "message": "slow down" } }))));
        let response = f.router().oneshot(f.post("/anthropic/v1/messages", body)).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(*ext.settled.lock().unwrap(), [LeaseOutcome::Consumed, LeaseOutcome::Released]);
        let row = crate::db::accounts::get_account(f.state.pool(), &owner.id, &lent.account.id).await.unwrap().unwrap();
        assert!(row.bench_until.is_some(), "the owner's account is benched");
    }

    /// A CLI provider another user shares (docs/extensions.md § "Pool extension" "Shared CLI
    /// providers") sends the borrower's request down the **owner's** tunnel, reserved and settled
    /// like a shared endpoint, the local server's headers reduced to `content-type`; with the
    /// owner's agent gone it is benched `offline` on the owner's row.
    #[tokio::test]
    async fn a_shared_cli_provider_dispatches_down_the_owners_tunnel() {
        use crate::pool::extension::test_support::{owner_cli, SharedCustomExtension};
        use crate::pool::extension::LeaseOutcome;
        use crate::tunnel::mux::{MuxMessage, OutFrame};
        use crate::tunnel::protocol::{encode_binary_frame, CliProviderFormat, BODY_KIND_RESPONSE};
        use crate::tunnel::registry::{ConnectParams, SocketCommand};
        use bytes::Bytes;
        use std::sync::Arc;

        let ext = Arc::new(SharedCustomExtension::default());
        let Some(f) = super::super::resolve_request::test_support::fixture_with_extension(ext.clone()).await else {
            return skip_without_db();
        };
        let owner = crate::db::test_support::insert_user(f.state.pool(), "owner@example.com").await;
        let lent = owner_cli(f.state.pool(), &owner.id, "team-box", "anthropic", &["qwen3"]).await;
        ext.cli.lock().unwrap().push(lent.clone());
        let (conn, mut rx) = f.state.tunnels().connect(ConnectParams {
            user_id: owner.id.clone(),
            provider_id: lent.provider.id.clone(),
            slug: lent.provider.slug.clone(),
            format: CliProviderFormat::Anthropic,
            token_exp_ms: crate::app::now_ms() + 60_000,
        });
        let body = json!({ "model": "team-box/qwen3", "max_tokens": 16, "messages": [{ "role": "user", "content": "hi" }] });

        let request = tokio::spawn(f.router().oneshot(f.post("/anthropic/v1/messages", body.clone())));
        let req = loop {
            match rx.recv().await.expect("the owner's agent gets the request") {
                SocketCommand::Frame(OutFrame::Text(text)) => {
                    let frame: serde_json::Value = serde_json::from_str(&text).unwrap();
                    if frame["t"] == "req" {
                        break frame;
                    }
                }
                _ => continue,
            }
        };
        assert_eq!(req["path"], "/v1/messages");
        let id = req["id"].as_u64().unwrap();
        let answer = json!({ "id": "msg_1", "type": "message", "role": "assistant", "content": [], "usage": { "input_tokens": 3, "output_tokens": 1 } });
        conn.mux()
            .handle_message(MuxMessage::Text(
                json!({ "t": "res", "id": id, "status": 200, "headers": { "content-type": "application/json", "server": "owner-box.local" } }).to_string(),
            ))
            .await;
        conn.mux()
            .handle_message(MuxMessage::Binary(Bytes::from(encode_binary_frame(id as u32, BODY_KIND_RESPONSE, answer.to_string().as_bytes()))))
            .await;
        conn.mux().handle_message(MuxMessage::Text(json!({ "t": "res_end", "id": id }).to_string())).await;
        let response = request.await.unwrap().unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get("server").is_none(), "the owner's local server stays hidden");
        assert_eq!(*ext.reserved.lock().unwrap(), [(lent.account.id.clone(), true, false)]);
        assert_eq!(*ext.settled.lock().unwrap(), [LeaseOutcome::Consumed]);
        let rows = f.logs(1).await;
        assert_eq!(rows[0]["user_id"], f.user.id.as_str());
        assert_eq!(rows[0]["provider"], "team-box");
        assert_eq!(rows[0]["account_id"], lent.account.id.as_str());

        // The owner's agent goes away: the owner's row is benched offline and the lease released.
        f.state.tunnels().close(&lent.provider.id);
        let response = f.router().oneshot(f.post("/anthropic/v1/messages", body)).await.unwrap();
        assert!(!response.status().is_success());
        assert_eq!(*ext.settled.lock().unwrap(), [LeaseOutcome::Consumed, LeaseOutcome::Released]);
        let row = crate::db::accounts::get_account(f.state.pool(), &owner.id, &lent.account.id).await.unwrap().unwrap();
        assert_eq!(row.bench_reason.as_deref(), Some("offline"));
    }

    /// While the server shuts down (docs/cli.md § The tunnel registry, "Server restarts") a
    /// request for a CLI provider whose socket the drain closed goes back to the client as
    /// `restarting`: no failover to the group's next target, a paid call the exiting process
    /// might not finish, and no bench that the next process would read.
    #[tokio::test]
    async fn a_draining_tunnel_answers_without_failover_or_bench() {
        use crate::db::model_groups::{insert_model_group, replace_group_models, GroupModelInput, GroupTarget};
        use crate::pool::extension::test_support::owner_cli;
        use crate::pool::StoredCredential;
        use crate::tunnel::protocol::CliProviderFormat;
        use crate::tunnel::registry::ConnectParams;

        let Some(f) = fixture().await else { return skip_without_db() };
        let mine = owner_cli(f.state.pool(), &f.user.id, "my-box", "anthropic", &["qwen3"]).await;
        crate::db::test_support::insert_account(
            f.state.pool(),
            &f.user.id,
            "claude-code",
            &StoredCredential { access_token: "token-mine".into(), ..Default::default() },
        )
        .await;
        let group = insert_model_group(f.state.pool(), &f.user.id, "Box", "box", None).await.unwrap();
        let target = |model: &str| GroupTarget { model: model.into(), account_id: None };
        replace_group_models(
            f.state.pool(),
            &f.user.id,
            &group.id,
            &[GroupModelInput { name: "m".into(), targets: vec![target("my-box/qwen3"), target("claude-code/claude-opus-5")] }],
        )
        .await
        .unwrap();

        // The agent was up when the shutdown began; its receiver goes with it, as a socket
        // writer's does once the close frame is out.
        let (_conn, rx) = f.state.tunnels().connect(ConnectParams {
            user_id: f.user.id.clone(),
            provider_id: mine.provider.id.clone(),
            slug: mine.provider.slug.clone(),
            format: CliProviderFormat::Anthropic,
            token_exp_ms: crate::app::now_ms() + 60_000,
        });
        drop(rx);
        f.state.tunnels().drain(std::time::Duration::from_millis(10)).await;
        let body = json!({ "model": "m", "max_tokens": 16, "messages": [{ "role": "user", "content": "hi" }] });
        let response = f.router().oneshot(f.post("/g/box/anthropic/v1/messages", body)).await.unwrap();
        assert!(!response.status().is_success());
        assert!(f.mock.requests().is_empty(), "the paid target is never called");
        let row = crate::db::accounts::get_account(f.state.pool(), &f.user.id, &mine.account.id).await.unwrap().unwrap();
        assert!(row.bench_until.is_none());
    }

    /// A group target pinned to a teammate's shared builtin account (docs/providers.md § Model
    /// groups "Account pinning") goes ahead of the caller's own row when the group says so, and
    /// carries the share like a borrowed pool row: reserved as shared, the owner's credential.
    /// Once the row stops being shared the pin contributes nothing and the walk moves on.
    #[tokio::test]
    async fn a_pinned_shared_account_dispatches_in_group_order_until_the_share_ends() {
        use crate::db::model_groups::{insert_model_group, replace_group_models, GroupModelInput, GroupTarget};
        use crate::pool::extension::test_support::{share_info, SharedCustomExtension};
        use crate::pool::{SharedAccount, StoredCredential};
        use std::sync::Arc;

        let ok = json!({ "id": "msg_1", "type": "message", "role": "assistant", "content": [], "usage": { "input_tokens": 3, "output_tokens": 1 } });
        let ext = Arc::new(SharedCustomExtension::default());
        let Some(f) = super::super::resolve_request::test_support::fixture_with_extension(ext.clone()).await else {
            return skip_without_db();
        };
        let mine = crate::db::test_support::insert_account(
            f.state.pool(),
            &f.user.id,
            "claude-code",
            &StoredCredential { access_token: "token-mine".into(), ..Default::default() },
        )
        .await;
        let owner = crate::db::test_support::insert_user(f.state.pool(), "owner@example.com").await;
        let lent = crate::db::test_support::insert_account(
            f.state.pool(),
            &owner.id,
            "claude-code",
            &StoredCredential { access_token: "token-owner".into(), ..Default::default() },
        )
        .await;
        ext.accounts.lock().unwrap().push(SharedAccount { account: lent.clone(), priority: 0, share: share_info(), usage: None });
        let group = insert_model_group(f.state.pool(), &f.user.id, "Team", "team", None).await.unwrap();
        let pinned = |id: &str| GroupTarget { model: "claude-code/claude-opus-5".into(), account_id: Some(id.to_string()) };
        replace_group_models(
            f.state.pool(),
            &f.user.id,
            &group.id,
            &[GroupModelInput { name: "opus".into(), targets: vec![pinned(&lent.id), pinned(&mine.id)] }],
        )
        .await
        .unwrap();
        let body = json!({ "model": "opus", "max_tokens": 16, "messages": [{ "role": "user", "content": "hi" }] });

        f.mock.respond_json(StatusCode::OK, ok.clone());
        let response = f.router().oneshot(f.post("/g/team/anthropic/v1/messages", body.clone())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(f.mock.requests()[0].header("authorization"), Some("Bearer token-owner"));
        assert_eq!(*ext.reserved.lock().unwrap(), [(lent.id.clone(), true, false)]);
        assert_eq!(f.logs(1).await[0]["account_id"], lent.id.as_str());

        // Unshared: the stored pin resolves to nothing, never to the owner's row regardless.
        ext.accounts.lock().unwrap().clear();
        f.mock.respond_json(StatusCode::OK, ok.clone());
        let response = f.router().oneshot(f.post("/g/team/anthropic/v1/messages", body)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(f.mock.requests()[1].header("authorization"), Some("Bearer token-mine"));
        assert_eq!(ext.reserved.lock().unwrap()[1], (mine.id.clone(), false, false));
    }

    #[tokio::test]
    async fn a_custom_openai_slug_takes_the_anthropic_to_openai_conversion_path() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.custom_provider("my-oa2", "openai", "https://upstream.example.com/v1").await;
        f.mock.respond_json(
            StatusCode::OK,
            json!({ "id": "x", "choices": [{ "index": 0, "message": { "role": "assistant", "content": "hi" }, "finish_reason": "stop" }] }),
        );

        let response = f
            .router()
            .oneshot(f.post(
                "/anthropic/v1/messages",
                json!({ "model": "my-oa2/gpt-4o", "max_tokens": 100, "messages": [{ "role": "user", "content": "hi" }] }),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(f.mock.requests()[0].url, "https://upstream.example.com/v1/chat/completions");
        assert_eq!(body_json(response).await["type"], "message");
    }

    #[tokio::test]
    async fn a_configured_count_tokens_url_is_posted_to_verbatim() {
        let Some(f) = fixture().await else { return skip_without_db() };
        insert_custom_provider(
            f.state.pool(),
            NewCustomProvider {
                user_id: &f.user.id,
                slug: "my-oa4",
                name: "my-oa4",
                format: "openai",
                base_url: "https://upstream.example.com/v1",
                count_tokens_mode: Some("url"),
                count_tokens_url: Some("https://count.example.com/anthropic/count_tokens"),
                models_mode: "manual",
                manual_models_json: Some("[\"gpt-4o\"]"),
            },
        )
        .await
        .unwrap();
        f.account("my-oa4").await;
        f.mock.respond_json(StatusCode::OK, json!({ "input_tokens": 9 }));

        let response = f
            .router()
            .oneshot(f.post(
                "/anthropic/v1/messages/count_tokens",
                json!({ "model": "my-oa4/gpt-4o", "messages": [{ "role": "user", "content": "hi" }] }),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await, json!({ "input_tokens": 9 }));
        let calls = f.mock.requests();
        assert_eq!(calls[0].url, "https://count.example.com/anthropic/count_tokens");
        assert_eq!(calls[0].json()["model"], "gpt-4o");
    }

    #[tokio::test]
    async fn antigravity_messages_take_the_converting_path_not_the_native_passthrough() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account_with_extra("antigravity", json!({ "project_id": "proj-42" }).as_object().unwrap().clone()).await;
        f.mock.respond_json(
            StatusCode::OK,
            json!({ "response": { "candidates": [{ "content": { "role": "model", "parts": [{ "text": "hi there" }] }, "finishReason": "STOP" }] } }),
        );

        let response = f
            .router()
            .oneshot(f.post(
                "/anthropic/v1/messages",
                json!({ "model": "antigravity/gemini-3-flash", "system": "be terse", "max_tokens": 64, "messages": [{ "role": "user", "content": "hi" }] }),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        // A Gemini endpoint, not an Anthropic one: the body was converted, not passed through.
        let calls = f.mock.requests();
        assert!(calls[0].url.ends_with("/v1internal:generateContent"), "{}", calls[0].url);
        let json = body_json(response).await;
        assert_eq!(json["type"], "message");
        assert_eq!(json["model"], "antigravity/gemini-3-flash");
        assert_eq!(json["content"], json!([{ "type": "text", "text": "hi there" }]));
    }

    #[tokio::test]
    async fn antigravity_count_tokens_is_a_real_upstream_count_not_a_400() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account_with_extra("antigravity", json!({ "project_id": "proj-42" }).as_object().unwrap().clone()).await;
        f.mock.respond_json(StatusCode::OK, json!({ "totalTokens": 77 }));

        let response = f
            .router()
            .oneshot(f.post(
                "/anthropic/v1/messages/count_tokens",
                json!({ "model": "antigravity/gemini-3-flash", "messages": [{ "role": "user", "content": "hi" }] }),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await, json!({ "input_tokens": 77 }));
        assert!(f.mock.requests()[0].url.ends_with("/v1internal:countTokens"), "{}", f.mock.requests()[0].url);
    }

}

/// Per-candidate request edits on the Anthropic surface (docs/providers.md § Request edits).
#[cfg(test)]
mod request_edit_tests {
    use super::super::resolve_request::test_support::{fixture, Fixture};
    use super::tests::{anthropic_ok, custom_gateway, user_message};
    use crate::db::test_support::skip_without_db;
    use axum::http::StatusCode;
    use serde_json::json;
    use tower::ServiceExt;

    const CC_LINE: &str = "You are Claude Code, Anthropic's official CLI for Claude.";
    const BILLING: &str = "x-anthropic-billing-header: cc_version=2.1.319; cc_entrypoint=cli;";

    /// Sets the switches on every one of the user's `provider` accounts.
    async fn switches(f: &Fixture, provider: &str, fast: bool, line: bool) {
        sqlx::query(
            "UPDATE upstream_accounts SET strip_fast_mode = $1, strip_claude_code_line = $2
             WHERE user_id = $3 AND provider = $4",
        )
        .bind(fast)
        .bind(line)
        .bind(&f.user.id)
        .bind(provider)
        .execute(f.state.pool())
        .await
        .unwrap();
    }

    fn claude_code_body(model: &str) -> serde_json::Value {
        json!({
            "model": model,
            "max_tokens": 16,
            "speed": "fast",
            "system": [
                { "type": "text", "text": BILLING },
                { "type": "text", "text": CC_LINE },
                { "type": "text", "text": "rules" },
            ],
            "messages": user_message(),
        })
    }

    #[tokio::test]
    async fn two_accounts_in_one_pool_apply_only_their_own_switches() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("claude-code").await;
        f.account("claude-code").await;
        // Only the account the walk tries first, raised to the top of the pool, removes fast mode.
        sqlx::query(
            "UPDATE upstream_accounts SET priority = 5, strip_fast_mode = TRUE WHERE id = (
               SELECT id FROM upstream_accounts WHERE user_id = $1 ORDER BY id LIMIT 1)",
        )
        .bind(&f.user.id)
        .execute(f.state.pool())
        .await
        .unwrap();
        f.mock.respond_json(StatusCode::TOO_MANY_REQUESTS, json!({ "type": "error" }));
        f.mock.respond_json(StatusCode::OK, anthropic_ok());

        let response = f
            .router()
            .oneshot(f.post("/anthropic/v1/messages", claude_code_body("claude-code/claude-opus-5")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let calls = f.mock.requests();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].json().get("speed").is_none(), "the first account removes fast mode");
        assert_eq!(calls[1].json()["speed"], "fast", "the failover account keeps it");
    }

    #[tokio::test]
    async fn each_candidate_of_a_group_gets_only_its_own_accounts_edits() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("claude-code").await;
        f.custom_provider("mygw", "anthropic", "https://upstream.example.com").await;
        f.group("team", "fast", &["claude-code/claude-opus-5", "mygw/local-model"]).await;
        switches(&f, "claude-code", true, true).await;
        // The first candidate is rate limited, so the walk moves on to the endpoint.
        f.mock.respond_json(StatusCode::TOO_MANY_REQUESTS, json!({ "type": "error" }));
        f.mock.respond_json(StatusCode::OK, anthropic_ok());

        let response =
            f.router().oneshot(f.post("/g/team/anthropic/v1/messages", claude_code_body("fast"))).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let calls = f.mock.requests();
        assert_eq!(calls.len(), 2);
        let claude = calls[0].json();
        assert!(claude.get("speed").is_none());
        assert_eq!(
            claude["system"],
            json!([{ "type": "text", "text": "rules" }]),
            "no client copy, no proxy copy and no billing block either"
        );
        let endpoint = calls[1].json();
        assert_eq!(endpoint["speed"], "fast", "the endpoint's own switches are off");
        assert_eq!(endpoint["system"], claude_code_body("x")["system"]);
    }

    #[tokio::test]
    async fn only_the_candidate_with_the_cache_switch_sends_its_markers_for_an_hour() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("claude-code").await;
        f.custom_provider("mygw", "anthropic", "https://upstream.example.com").await;
        f.group("team", "fast", &["claude-code/claude-opus-5", "mygw/local-model"]).await;
        sqlx::query("UPDATE upstream_accounts SET force_cache_ttl_1h = TRUE WHERE user_id = $1 AND provider = 'claude-code'")
            .bind(&f.user.id)
            .execute(f.state.pool())
            .await
            .unwrap();
        f.mock.respond_json(StatusCode::TOO_MANY_REQUESTS, json!({ "type": "error" }));
        f.mock.respond_json(StatusCode::OK, anthropic_ok());
        let five = json!({ "type": "ephemeral" });
        let body = json!({
            "model": "fast",
            "max_tokens": 16,
            "tools": [{ "name": "f", "input_schema": { "type": "object" }, "cache_control": five }],
            "system": [{ "type": "text", "text": "rules", "cache_control": five }],
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hi", "cache_control": five }] }],
        });

        let response = f.router().oneshot(f.post("/g/team/anthropic/v1/messages", body.clone())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let calls = f.mock.requests();
        assert_eq!(calls.len(), 2);
        let claude = calls[0].json();
        let hour = json!({ "type": "ephemeral", "ttl": "1h" });
        assert_eq!(claude["tools"][0]["cache_control"], hour);
        assert_eq!(claude["system"].as_array().unwrap().last().unwrap()["cache_control"], hour);
        assert_eq!(claude["messages"][0]["content"][0]["cache_control"], hour);
        let endpoint = calls[1].json();
        assert_eq!((endpoint["tools"].clone(), endpoint["system"].clone(), endpoint["messages"].clone()),
            (body["tools"].clone(), body["system"].clone(), body["messages"].clone()), "the endpoint's switch is off");
    }

    #[tokio::test]
    async fn count_tokens_gets_the_same_edits() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("claude-code").await;
        switches(&f, "claude-code", true, false).await;
        f.mock.respond_json(StatusCode::OK, json!({ "input_tokens": 3 }));

        let response = f
            .router()
            .oneshot(f.post("/anthropic/v1/messages/count_tokens", claude_code_body("claude-code/claude-opus-5")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let sent = f.mock.requests()[0].json();
        assert!(sent.get("speed").is_none());
        assert_eq!(sent["system"], claude_code_body("x")["system"], "the line switch is off, the client's line stays once");
    }

    #[tokio::test]
    async fn a_converted_request_loses_the_line_from_the_system_message_it_becomes() {
        let Some(f) = fixture().await else { return skip_without_db() };
        custom_gateway(&f).await;
        switches(&f, "mygw", true, true).await;
        f.mock.respond_json(
            StatusCode::OK,
            json!({
                "id": "chatcmpl_1",
                "object": "chat.completion",
                "choices": [{ "index": 0, "message": { "role": "assistant", "content": "hello" }, "finish_reason": "stop" }],
            }),
        );

        let response = f.router().oneshot(f.post("/anthropic/v1/messages", claude_code_body("mygw/local-model"))).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let sent = f.mock.requests()[0].json();
        assert_eq!(sent["messages"][0], json!({ "role": "system", "content": format!("{BILLING}\n\nrules") }));
        assert!(!sent.to_string().contains(CC_LINE));
    }

    #[tokio::test]
    async fn native_passthrough_forwards_anthropic_headers_and_claude_fingerprint_only() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("claude-code").await;
        f.mock.respond_json(StatusCode::OK, anthropic_ok());

        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/anthropic/v1/messages")
            .header("x-api-key", &f.key)
            .header("content-type", "application/json")
            .header("anthropic-beta", "dangerous-tool-use-2026-09-03")
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-workspace-id", "ws_123")
            .header("anthropic-api-key", "must-not-forward")
            .header("user-agent", "claude-cli/2.1.332 (external, cli)")
            .header("x-stainless-os", "Linux")
            .body(axum::body::Body::from(
                json!({ "model": "claude-code/claude-opus-5", "max_tokens": 16, "messages": user_message() }).to_string(),
            ))
            .unwrap();

        let response = f.router().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let calls = f.mock.requests();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].header("anthropic-workspace-id"), Some("ws_123"));
        assert!(calls[0].header("anthropic-api-key").is_none());
        assert_eq!(calls[0].header("user-agent"), Some("claude-cli/2.1.332 (external, cli)"));
        assert_eq!(calls[0].header("x-stainless-os"), Some("Linux"));
        assert!(calls[0].header("anthropic-beta").unwrap().contains("dangerous-tool-use-2026-09-03"));
    }

    #[tokio::test]
    async fn converted_route_with_safeguards_runs_classifier_and_attaches_safeguard_results() {
        let Some(f) = fixture().await else { return skip_without_db() };
        custom_gateway(&f).await;
        // First upstream call: main model emits a tool_call.
        f.mock.respond_json(
            StatusCode::OK,
            json!({
                "id": "chatcmpl_main",
                "object": "chat.completion",
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_bash_1",
                            "type": "function",
                            "function": { "name": "Bash", "arguments": "{\"command\":\"cargo test\"}" }
                        }]
                    },
                    "finish_reason": "tool_calls"
                }],
                "usage": { "prompt_tokens": 20, "completion_tokens": 10, "total_tokens": 30 }
            }),
        );
        // Second upstream call: classifier model judges the tool_call safe.
        f.mock.respond_json(
            StatusCode::OK,
            json!({
                "id": "chatcmpl_cls",
                "object": "chat.completion",
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": "{\"tool_uses\":{\"call_bash_1\":{\"outcome\":\"not_flagged\"}}}"
                    },
                    "finish_reason": "stop"
                }],
                "usage": { "prompt_tokens": 40, "completion_tokens": 10, "total_tokens": 50 }
            }),
        );

        let body = json!({
            "model": "mygw/local-model",
            "max_tokens": 128,
            "messages": [{ "role": "user", "content": "Run cargo test" }],
            "tools": [{ "name": "Bash", "input_schema": { "type": "object" } }],
            "safeguards": [{
                "type": "dangerous_tool_use",
                "classifier_context": {
                    "auto_mode": { "allow": ["running tests"], "soft_deny": [], "hard_deny": [] }
                }
            }]
        });
        let response = f.router().oneshot(f.post("/anthropic/v1/messages", body)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let json: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(f.mock.requests().len(), 2);
        assert_eq!(
            json["safeguard_results"][0]["status"]["tool_uses"]["call_bash_1"],
            json!({ "type": "evaluated", "outcome": "not_flagged" })
        );
    }

    #[tokio::test]
    async fn antigravity_route_does_not_receive_extra_native_passthrough_headers() {
        let Some(f) = fixture().await else { return skip_without_db() };
        let mut extra = serde_json::Map::new();
        extra.insert("project_id".into(), json!("proj_test"));
        f.account_with_extra("antigravity", extra).await;
        f.mock.respond_json(
            StatusCode::OK,
            json!({
                "response": {
                    "candidates": [{ "content": { "role": "model", "parts": [{ "text": "ok" }] }, "finishReason": "STOP" }],
                    "usageMetadata": { "promptTokenCount": 5, "candidatesTokenCount": 2 }
                }
            }),
        );

        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/anthropic/v1/messages")
            .header("x-api-key", &f.key)
            .header("content-type", "application/json")
            .header("anthropic-workspace-id", "ws_should_not_leak")
            .header("user-agent", "claude-cli/2.1.332 (external, cli)")
            .header("x-stainless-os", "Linux")
            .body(axum::body::Body::from(
                json!({ "model": "antigravity/gemini-3-flash", "max_tokens": 16, "messages": user_message() }).to_string(),
            ))
            .unwrap();

        let response = f.router().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let calls = f.mock.requests();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].header("anthropic-workspace-id").is_none());
        assert!(calls[0].header("x-stainless-os").is_none());
        assert_ne!(calls[0].header("user-agent"), Some("claude-cli/2.1.332 (external, cli)"));
    }
}

/// The advisor tool off `claude-code` (docs/api.md § "Advisor tool"): every upstream is the
/// stub transport, every request a real route call.
#[cfg(test)]
mod advisor_tests {
    use super::super::resolve_request::test_support::{body_json, drain_sse, fixture, sse_events, Fixture};
    use crate::db::test_support::skip_without_db;
    use crate::upstream::UpstreamResponse;
    use axum::http::StatusCode;
    use serde_json::{json, Value};
    use tower::ServiceExt;

    fn sse(events: &[Value]) -> String {
        events
            .iter()
            .map(|event| format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap()))
            .collect()
    }

    fn respond_sse(f: &Fixture, events: Vec<Value>) {
        let text = sse(&events);
        f.mock.expect(move |_| Ok(UpstreamResponse::sse(StatusCode::OK, text.clone())));
    }

    /// An upstream that sends its whole message and then holds the connection open, as a CLI
    /// tunnel can.
    fn respond_sse_held_open(f: &Fixture, events: Vec<Value>) {
        let text = sse(&events);
        f.mock.expect(move |_| {
            let mut headers = http::HeaderMap::new();
            headers.insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("text/event-stream"));
            let chunk = futures::stream::iter([Ok::<_, std::io::Error>(bytes::Bytes::from(text.clone()))]);
            let body = futures::StreamExt::chain(chunk, futures::stream::pending());
            Ok(UpstreamResponse { status: StatusCode::OK, headers, body: Box::pin(body) })
        });
    }

    fn start(id: &str) -> Value {
        json!({ "type": "message_start", "message": { "id": id, "type": "message", "role": "assistant", "model": "local-model", "content": [], "usage": { "input_tokens": 10, "output_tokens": 1 } } })
    }

    fn text_block(index: u64, text: &str) -> Vec<Value> {
        vec![
            json!({ "type": "content_block_start", "index": index, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": index, "delta": { "type": "text_delta", "text": text } }),
            json!({ "type": "content_block_stop", "index": index }),
        ]
    }

    fn tool_block(index: u64, id: &str, name: &str, input: &str) -> Vec<Value> {
        vec![
            json!({ "type": "content_block_start", "index": index, "content_block": { "type": "tool_use", "id": id, "name": name, "input": {} } }),
            json!({ "type": "content_block_delta", "index": index, "delta": { "type": "input_json_delta", "partial_json": input } }),
            json!({ "type": "content_block_stop", "index": index }),
        ]
    }

    fn end(stop_reason: &str, output_tokens: u64) -> Vec<Value> {
        vec![
            json!({ "type": "message_delta", "delta": { "stop_reason": stop_reason, "stop_sequence": null }, "usage": { "output_tokens": output_tokens } }),
            json!({ "type": "message_stop" }),
        ]
    }

    fn round(id: &str, blocks: Vec<Vec<Value>>, stop_reason: &str, output_tokens: u64) -> Vec<Value> {
        let mut events = vec![start(id)];
        events.extend(blocks.into_iter().flatten());
        events.extend(end(stop_reason, output_tokens));
        events
    }

    fn request(f: &Fixture, body: Value) -> axum::http::Request<axum::body::Body> {
        axum::http::Request::builder()
            .method("POST")
            .uri("/anthropic/v1/messages")
            .header("authorization", format!("Bearer {}", f.key))
            .header("content-type", "application/json")
            .header("anthropic-beta", "claude-code-20250219,advisor-tool-2026-03-01")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap()
    }

    fn body(stream: bool, advisor: Value) -> Value {
        json!({
            "model": "dgx/local-model",
            "max_tokens": 256,
            "stream": stream,
            "system": "You are a coding agent.",
            "tools": [{ "name": "Bash", "input_schema": { "type": "object" } }, advisor],
            "messages": [{ "role": "user", "content": "fix the bug" }],
        })
    }

    fn advisor_tool() -> Value {
        json!({ "type": "advisor_20260301", "name": "advisor", "model": "dgx/local-model" })
    }

    fn advice_round(text: &str) -> Vec<Value> {
        round("msg_advice", vec![text_block(0, text)], "end_turn", 9)
    }

    async fn dgx() -> Option<Fixture> {
        let f = fixture().await?;
        f.custom_provider("dgx", "anthropic", "https://dgx.example.com").await;
        Some(f)
    }

    #[tokio::test]
    async fn a_streamed_turn_consults_and_continues_as_one_message() {
        let Some(f) = dgx().await else { return skip_without_db() };
        respond_sse(&f, round("msg_1", vec![text_block(0, "Asking."), tool_block(1, "toolu_adv", "advisor", "{}")], "tool_use", 7));
        respond_sse(&f, advice_round("Check parse() first."));
        respond_sse(&f, round("msg_2", vec![text_block(0, "Fixed parse().")], "end_turn", 5));

        let response = f.router().oneshot(request(&f, body(true, advisor_tool()))).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let events = sse_events(&drain_sse(response).await);

        let kinds: Vec<&str> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
        assert_eq!(kinds.iter().filter(|k| **k == "message_start").count(), 1);
        assert_eq!(kinds.iter().filter(|k| **k == "message_delta").count(), 1);
        assert_eq!(kinds.last(), Some(&"message_stop"));
        let starts: Vec<&Value> = events.iter().filter(|e| e["type"] == "content_block_start").collect();
        let indices: Vec<u64> = starts.iter().map(|e| e["index"].as_u64().unwrap()).collect();
        assert_eq!(indices, [0, 1, 2, 3]);
        assert_eq!(starts[1]["content_block"], json!({ "type": "server_tool_use", "id": "toolu_adv", "name": "advisor", "input": {} }));
        assert_eq!(
            starts[2]["content_block"],
            json!({ "type": "advisor_tool_result", "tool_use_id": "toolu_adv", "content": { "type": "advisor_result", "text": "Check parse() first.", "stop_reason": "end_turn" } })
        );
        // The call's input deltas never reach the client; every relayed delta sits on a text block.
        assert!(events.iter().filter(|e| e["type"] == "content_block_delta").all(|e| e["delta"]["type"] == "text_delta"));
        let delta = events.iter().find(|e| e["type"] == "message_delta").unwrap();
        assert_eq!(delta["delta"]["stop_reason"], "end_turn");
        assert_eq!(delta["usage"]["output_tokens"], 12);

        let calls = f.mock.requests();
        assert_eq!(calls.len(), 3);
        let first = calls[0].json();
        assert_eq!(first["tools"][1]["name"], "advisor");
        assert!(first["tools"][1].get("type").is_none());
        assert_eq!(calls[0].header("anthropic-beta"), Some("claude-code-20250219"));
        let consultation = calls[1].json();
        assert_eq!(consultation["tool_choice"], json!({ "type": "none" }));
        assert_eq!(consultation["stream"], true);
        let consulted = consultation["messages"].as_array().unwrap();
        assert_eq!(consulted[1]["content"], json!([{ "type": "text", "text": "Asking." }]));
        assert!(consulted[2]["content"][0]["text"].as_str().unwrap().contains("advisor"));
        let continuation = calls[2].json();
        let history = continuation["messages"].as_array().unwrap();
        assert_eq!(history.len(), 3);
        assert_eq!(
            history[1]["content"],
            json!([{ "type": "text", "text": "Asking." }, { "type": "tool_use", "id": "toolu_adv", "name": "advisor", "input": {} }])
        );
        assert_eq!(history[2]["content"], json!([{ "type": "tool_result", "tool_use_id": "toolu_adv", "content": "Check parse() first." }]));
        // One request log row per upstream request.
        assert_eq!(f.logs(3).await.len(), 3);
    }

    /// Each round ends at its `message_stop`, not at the upstream's EOF: waiting for EOF on an
    /// upstream that holds the connection open stalled the turn until the idle timeout.
    #[tokio::test]
    async fn rounds_end_at_message_stop_on_an_upstream_that_never_closes() {
        let Some(f) = dgx().await else { return skip_without_db() };
        respond_sse_held_open(&f, round("msg_1", vec![tool_block(0, "toolu_adv", "advisor", "{}")], "tool_use", 4));
        respond_sse_held_open(&f, advice_round("Check parse() first."));
        respond_sse_held_open(&f, round("msg_2", vec![text_block(0, "Fixed.")], "end_turn", 3));

        let turn = async {
            let response = f.router().oneshot(request(&f, body(true, advisor_tool()))).await.unwrap();
            sse_events(&drain_sse(response).await)
        };
        let events = tokio::time::timeout(std::time::Duration::from_secs(10), turn).await.expect("the turn ends without waiting for EOF");
        assert_eq!(events.last().unwrap()["type"], "message_stop");
        let result = events.iter().find(|e| e["content_block"]["type"] == "advisor_tool_result").unwrap();
        assert_eq!(result["content_block"]["content"]["text"], "Check parse() first.");
        assert_eq!(f.mock.requests().len(), 3);
    }

    #[tokio::test]
    async fn a_turn_that_also_calls_a_client_tool_ends_with_the_advice_in_it() {
        let Some(f) = dgx().await else { return skip_without_db() };
        respond_sse(
            &f,
            round(
                "msg_1",
                vec![tool_block(0, "toolu_adv", "advisor", "{}"), tool_block(1, "toolu_bash", "Bash", "{\"command\":\"ls\"}")],
                "tool_use",
                7,
            ),
        );
        respond_sse(&f, advice_round("List first."));

        let response = f.router().oneshot(request(&f, body(true, advisor_tool()))).await.unwrap();
        let events = sse_events(&drain_sse(response).await);
        assert_eq!(f.mock.requests().len(), 2);
        let blocks: Vec<&str> = events
            .iter()
            .filter(|e| e["type"] == "content_block_start")
            .map(|e| e["content_block"]["type"].as_str().unwrap())
            .collect();
        assert_eq!(blocks, ["server_tool_use", "tool_use", "advisor_tool_result"]);
        let delta = events.iter().find(|e| e["type"] == "message_delta").unwrap();
        assert_eq!(delta["delta"]["stop_reason"], "tool_use");
        // Every tool_use the consultation carries is answered: the pending Bash call is a note.
        let consultation = f.mock.requests()[1].json();
        let history = consultation["messages"].as_array().unwrap();
        for (position, message) in history.iter().enumerate() {
            for block in message["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "tool_use") {
                let answered = history.get(position + 1).and_then(|next| next["content"].as_array()).is_some_and(|next| {
                    next.iter().any(|b| b["type"] == "tool_result" && b["tool_use_id"] == block["id"])
                });
                assert!(answered, "unanswered {block}");
            }
        }
        assert!(history[1]["content"][0]["text"].as_str().unwrap().starts_with("[About to call Bash"));
    }

    #[tokio::test]
    async fn auto_mode_judges_the_whole_message_and_never_the_advisor_call() {
        let Some(f) = dgx().await else { return skip_without_db() };
        respond_sse(&f, round("msg_1", vec![tool_block(0, "toolu_adv", "advisor", "{}")], "tool_use", 4));
        respond_sse(&f, advice_round("Run the tests."));
        respond_sse(&f, round("msg_2", vec![tool_block(0, "toolu_bash", "Bash", "{\"command\":\"cargo test\"}")], "tool_use", 6));
        // The classifier's verdict, through the request's own routed target.
        f.mock.respond_json(
            StatusCode::OK,
            json!({ "id": "msg_cls", "type": "message", "role": "assistant", "model": "local-model",
                "content": [{ "type": "text", "text": "{\"tool_uses\":{\"toolu_bash\":{\"outcome\":\"not_flagged\"}}}" }],
                "stop_reason": "end_turn", "usage": { "input_tokens": 40, "output_tokens": 10 } }),
        );
        let mut sent = body(true, advisor_tool());
        sent["safeguards"] = json!([{ "type": "dangerous_tool_use", "classifier_context": { "auto_mode": { "allow": ["running tests"] } } }]);

        let response = f.router().oneshot(request(&f, sent)).await.unwrap();
        let events = sse_events(&drain_sse(response).await);
        let calls = f.mock.requests();
        assert_eq!(calls.len(), 4);
        for executor in [&calls[0], &calls[2]] {
            assert!(executor.json().get("safeguards").is_none());
        }
        let delta = events.iter().find(|e| e["type"] == "message_delta").unwrap();
        let judged = delta["delta"]["safeguard_results"][0]["status"]["tool_uses"].as_object().unwrap();
        assert_eq!(judged.keys().collect::<Vec<_>>(), ["toolu_bash"]);
        assert_eq!(judged["toolu_bash"]["outcome"], "not_flagged");
    }

    #[tokio::test]
    async fn a_failed_consultation_becomes_an_error_result_and_the_executor_goes_on() {
        let Some(f) = dgx().await else { return skip_without_db() };
        respond_sse(&f, round("msg_1", vec![tool_block(0, "toolu_adv", "advisor", "{}")], "tool_use", 4));
        f.mock.respond_json(
            StatusCode::BAD_REQUEST,
            json!({ "type": "error", "error": { "type": "invalid_request_error", "message": "prompt is too long: 1200000 tokens > 1000000 maximum" } }),
        );
        respond_sse(&f, round("msg_2", vec![text_block(0, "Going on alone.")], "end_turn", 3));

        let response = f.router().oneshot(request(&f, body(true, advisor_tool()))).await.unwrap();
        let events = sse_events(&drain_sse(response).await);
        let result = events.iter().find(|e| e["content_block"]["type"] == "advisor_tool_result").unwrap();
        assert_eq!(result["content_block"]["content"], json!({ "type": "advisor_tool_result_error", "error_code": "prompt_too_long" }));
        let calls = f.mock.requests();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[2].json()["messages"][2]["content"][0]["content"], "Advisor unavailable (prompt_too_long)");
    }

    #[tokio::test]
    async fn past_max_uses_the_continuation_has_no_advisor_tool() {
        let Some(f) = dgx().await else { return skip_without_db() };
        respond_sse(&f, round("msg_1", vec![tool_block(0, "toolu_adv", "advisor", "{}")], "tool_use", 4));
        respond_sse(&f, advice_round("Go."));
        respond_sse(&f, round("msg_2", vec![text_block(0, "Done.")], "end_turn", 3));

        let advisor = json!({ "type": "advisor_20260301", "name": "advisor", "model": "dgx/local-model", "max_uses": 1 });
        let response = f.router().oneshot(request(&f, body(true, advisor))).await.unwrap();
        drain_sse(response).await;
        let calls = f.mock.requests();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[2].json()["tools"], json!([{ "name": "Bash", "input_schema": { "type": "object" } }]));
    }

    #[tokio::test]
    async fn a_whole_response_holds_every_round() {
        let Some(f) = dgx().await else { return skip_without_db() };
        f.mock.respond_json(
            StatusCode::OK,
            json!({ "id": "msg_1", "type": "message", "role": "assistant", "model": "local-model",
                "content": [{ "type": "text", "text": "Asking." }, { "type": "tool_use", "id": "toolu_adv", "name": "advisor", "input": {} }],
                "stop_reason": "tool_use", "usage": { "input_tokens": 10, "output_tokens": 6 } }),
        );
        respond_sse(&f, advice_round("Check parse()."));
        f.mock.respond_json(
            StatusCode::OK,
            json!({ "id": "msg_2", "type": "message", "role": "assistant", "model": "local-model",
                "content": [{ "type": "text", "text": "Fixed." }],
                "stop_reason": "end_turn", "usage": { "input_tokens": 30, "output_tokens": 2 } }),
        );

        let response = f.router().oneshot(request(&f, body(false, advisor_tool()))).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let message = body_json(response).await;
        assert_eq!(message["id"], "msg_1");
        let kinds: Vec<&str> = message["content"].as_array().unwrap().iter().map(|b| b["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["text", "server_tool_use", "advisor_tool_result", "text"]);
        assert_eq!(message["content"][2]["content"]["text"], "Check parse().");
        assert_eq!(message["stop_reason"], "end_turn");
        assert_eq!(message["usage"]["output_tokens"], 8);
    }

    #[tokio::test]
    async fn claude_code_gets_the_advisor_tool_as_sent() {
        let Some(f) = fixture().await else { return skip_without_db() };
        f.account("claude-code").await;
        f.mock.respond_json(
            StatusCode::OK,
            json!({ "id": "msg_1", "type": "message", "role": "assistant", "content": [{ "type": "text", "text": "hello" }], "usage": {} }),
        );
        let mut sent = body(false, json!({ "type": "advisor_20260301", "name": "advisor", "model": "claude-fable-5-2" }));
        sent["model"] = json!("claude-code/claude-sonnet-5-5");
        let response = f.router().oneshot(request(&f, sent.clone())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let calls = f.mock.requests();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].json()["tools"], sent["tools"]);
        assert!(calls[0].header("anthropic-beta").unwrap().contains("advisor-tool-2026-03-01"));
    }

    #[tokio::test]
    async fn count_tokens_counts_the_rewritten_request() {
        let Some(f) = dgx().await else { return skip_without_db() };
        f.mock.respond_json(StatusCode::OK, json!({ "input_tokens": 42 }));
        let mut request = request(&f, body(false, advisor_tool()));
        *request.uri_mut() = "/anthropic/v1/messages/count_tokens".parse().unwrap();
        let response = f.router().oneshot(request).await.unwrap();
        assert_eq!(body_json(response).await["input_tokens"], 42);
        let sent = f.mock.requests()[0].json();
        assert!(sent["tools"][1].get("type").is_none());
    }
}
