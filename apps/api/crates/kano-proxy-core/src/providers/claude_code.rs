//! The Claude Code provider (docs/providers.md § Claude Code,
//! docs/auth.md § Claude Code OAuth).
//!
//! Two surfaces share one upstream: the native `/anthropic` passthrough (auth injection,
//! faithful beta merge, fixed system prepend) and the `/openai/v1` conversion path, which
//! authors the Anthropic body itself through `proxy::openai_anthropic`. Every call goes
//! through `cx.transport()`; SSE bodies are piped, never buffered.

use std::borrow::Cow;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::response::Response;
use http::{header, HeaderMap, StatusCode};
use serde_json::{json, Map, Value};

use crate::pool::{AcquiredAccount, StoredCredential};
use crate::providers::refresh::{refresh_oauth_credential, RefreshError};
use crate::providers::types::{
    AdapterError, CallExtras, ChatCompletionRequest, DynAdapter, FetchedUsage, ListedModels, ProviderAdapter, UpstreamModel,
    UsageWindow,
};
use crate::providers::ProviderId;
use crate::proxy::dispatch::json_response;
use crate::proxy::openai_anthropic::{
    add_conversion_cache_control, anthropic_sse_to_openai_stream, anthropic_to_openai_response, move_retired_output_format,
    openai_to_anthropic_messages, AnthropicMessagesInput,
};
use crate::proxy::request_edits::{BILLING_HEADER_PREFIX, CLAUDE_CODE_LINES};
use crate::upstream::{TransportError, UpstreamRequest, UpstreamResponse};
use crate::utils::reasoning::map_reasoning;
use crate::AppState;

const ANTHROPIC_API: &str = "https://api.anthropic.com";
const OAUTH_TOKEN: &str = "https://console.anthropic.com/v1/oauth/token";
/// Claude Code's interactive line, the one the "Remove the Claude Code line" switch removes too.
const REQUIRED_SYSTEM: &str = CLAUDE_CODE_LINES[1];
/// What Claude Code's interactive line and its Agent SDK variant both start with: a client
/// system that already has it needs no second copy.
const CLAUDE_CODE_LINE_PREFIX: &str = "You are Claude Code, Anthropic's official CLI for Claude";

const DEFAULT_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";

/// The Claude Code user agent sent when a client sends none of its own.
pub(crate) const FALLBACK_USER_AGENT: &str = "claude-cli/2.1.280 (external, cli)";

/// Claude Code CLI client fingerprint. The OAuth upstream expects requests to look like the
/// CLI that owns these tokens; a real client's own values are forwarded when it sends them —
/// these are only the fallback for surfaces with no client headers to relay.
const CLAUDE_CLIENT_FINGERPRINT: [(&str, &str); 5] = [
    ("user-agent", FALLBACK_USER_AGENT),
    ("x-stainless-package-version", "0.112.1"),
    ("x-stainless-runtime-version", "v26.3.0"),
    ("x-stainless-os", "MacOS"),
    ("x-stainless-arch", "arm64"),
];

/// The fingerprint value for `name`, preferring whatever the client already sent so a genuine
/// Claude Code client keeps its own identity end to end.
fn fingerprint_value(headers: Option<&HeaderMap>, name: &str, fallback: &str) -> String {
    headers
        .and_then(|h| h.get(name))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

/// Adds every fingerprint field to `req` (client value first, baseline otherwise).
fn with_client_fingerprint(mut req: UpstreamRequest, headers: Option<&HeaderMap>) -> UpstreamRequest {
    for (name, fallback) in CLAUDE_CLIENT_FINGERPRINT {
        req = req.header(name, &fingerprint_value(headers, name, fallback));
    }
    req
}

fn client_id(cx: &AppState) -> String {
    cx.config().claude_code_oauth_client_id.clone().unwrap_or_else(|| DEFAULT_CLIENT_ID.to_string())
}

/// How long before the access token runs out the refresh is first tried. It is the notice the
/// operator gets for a sign-in that ends unannounced: a refresh refused now leaves the old token
/// working until its expiry, and the Providers page says so (docs/providers.md § Sign-in state).
/// The token lives eight hours, so four hours of notice means refreshing every four hours
/// instead of every eight. A sign-in ending on its stated date is announced days ahead instead
/// (`refresh_expires_at`).
const REFRESH_LEAD_MS: i64 = 4 * 60 * 60 * 1000;

/// The lead for one credential: [`REFRESH_LEAD_MS`], but never more than half the token's own
/// life. A lead as long as the life would make every freshly granted token due at once, and
/// every request would refresh. The life is only known for a token this build was granted
/// (`issued_at`); one from before it gets the plain lead, and its replacement carries the stamp.
fn refresh_lead_ms(credential: &StoredCredential, expires_ms: i64) -> i64 {
    let life = credential
        .issued_at
        .as_deref()
        .and_then(crate::db::accounts::parse_iso_ms)
        .map(|issued| expires_ms - issued)
        .filter(|life| *life > 0);
    life.map_or(REFRESH_LEAD_MS, |life| REFRESH_LEAD_MS.min(life / 2))
}

/// `refreshOAuthCredential` with the Claude expiry rule: refresh within [`REFRESH_LEAD_MS`] of
/// expiry, or when the stored expiry is missing/unparseable, and only when there is a refresh
/// token at all.
async fn refresh_claude(cx: &AppState, account: AcquiredAccount) -> AcquiredAccount {
    let now = crate::app::now_ms();
    let fallback_client_id = client_id(cx);
    refresh_oauth_credential(
        cx,
        account,
        move |credential: &StoredCredential| {
            if credential.refresh_token.is_none() {
                return false;
            }
            let exp = credential
                .expires_at
                .as_deref()
                .and_then(crate::db::accounts::parse_iso_ms)
                .unwrap_or(0);
            exp == 0 || exp - refresh_lead_ms(credential, exp) <= now
        },
        move |credential: &StoredCredential| {
            let credential = credential.clone();
            let client_id = credential.client_id.clone().filter(|c| !c.is_empty()).unwrap_or_else(|| fallback_client_id.clone());
            async move {
                let body = json!({
                    "grant_type": "refresh_token",
                    "refresh_token": credential.refresh_token,
                    "client_id": client_id,
                });
                let res = cx
                    .transport()
                    .send(UpstreamRequest::post(OAUTH_TOKEN).json(&body))
                    .await
                    .map_err(|_| RefreshError::Unusable)?;
                if !res.status.is_success() {
                    return Err(RefreshError::from_response(res).await);
                }
                let json = res.json_value().await.map_err(|_| RefreshError::Unusable)?;
                let access_token =
                    json.get("access_token").and_then(Value::as_str).ok_or(RefreshError::Unusable)?.to_string();
                let refresh_token = json
                    .get("refresh_token")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| credential.refresh_token.clone());
                let granted = crate::app::now_ms();
                // The grant is stamped only with a fresh expiry: against a kept one it would
                // misstate the life.
                let (expires_at, issued_at) = match json.get("expires_in").and_then(Value::as_f64) {
                    Some(seconds) => (
                        Some(crate::db::accounts::iso_from_ms(granted + (seconds * 1000.0) as i64)),
                        Some(crate::db::accounts::iso_from_ms(granted)),
                    ),
                    None => (credential.expires_at.clone(), None),
                };
                // The sign-in's own end. A refresh that does not restate it leaves the stored one,
                // as Claude Code's client does.
                let refresh_expires_at = match json.get("refresh_token_expires_in").and_then(Value::as_f64) {
                    Some(seconds) => Some(crate::db::accounts::iso_from_ms(granted + (seconds * 1000.0) as i64)),
                    None => credential.refresh_expires_at.clone(),
                };
                Ok(StoredCredential { access_token, refresh_token, expires_at, issued_at, refresh_expires_at, ..credential })
            }
        },
    )
    .await
}

/// How long the model list may take, so one slow account does not hold up the next one's turn
/// (docs/providers.md § Catalog).
const LIST_MODELS_TIMEOUT: Duration = Duration::from_secs(10);

const EFFORT_BETA: &str = "effort-2025-11-24";

/// The only two betas the Claude Code OAuth upstream requires to accept a request at all.
/// Always first, in this order, on every native-passthrough and conversion-path request.
const REQUIRED_BETAS: [&str; 2] = ["oauth-2025-04-20", "claude-code-20250219"];

/// Feature betas the `/openai/v1` conversion path opts into unconditionally, since there the
/// proxy authors the upstream Anthropic request itself and has no client beta header to be
/// faithful to. NOT used by the native passthrough — see [`resolve_beta_header`].
const CONVERSION_BETAS: [&str; 2] = ["interleaved-thinking-2025-05-14", "fine-grained-tool-streaming-2025-05-14"];

/// Builds an `anthropic-beta` header value: `REQUIRED_BETAS` first, then each comma-separated
/// entry of `extras` in order, deduped against the required pair and against earlier entries.
fn beta_headers<'a>(extras: impl IntoIterator<Item = &'a str>) -> String {
    let mut betas: Vec<&str> = REQUIRED_BETAS.to_vec();
    for part in extras.into_iter().flat_map(|extra| extra.split(',')) {
        let t = part.trim();
        if !t.is_empty() && !betas.contains(&t) {
            betas.push(t);
        }
    }
    betas.join(",")
}

/// `anthropic-beta` for the native `/anthropic` passthrough — faithful, not opinionated: the
/// two OAuth-required betas, then the client's own list verbatim (deduped, order preserved).
/// Feature betas are never force-added here; `effort-2025-11-24` is the one exception, added
/// automatically when the (patched) body carries `output_config`, deduped the same way.
fn resolve_beta_header(client_beta: Option<&str>, has_output_config: bool) -> String {
    beta_headers(client_beta.into_iter().chain(has_output_config.then_some(EFFORT_BETA)))
}

/// Idempotent fixed system line (docs/providers.md § Claude Code "Required system line"): added
/// unless the system already opens with Claude Code's own line, where "opens" skips a leading
/// billing-header block, which Anthropic requires first and unchanged. A line further down does
/// not count: the upstream reads the identity at the front.
fn prepend_required_system(mut body: Map<String, Value>) -> Map<String, Value> {
    let required = json!({ "type": "text", "text": REQUIRED_SYSTEM });
    let system = body.entry("system").or_insert(Value::Null);
    match system {
        Value::String(sys) => {
            if !sys.starts_with(CLAUDE_CODE_LINE_PREFIX) {
                let text = std::mem::take(sys);
                *system = json!([required, { "type": "text", "text": text }]);
            }
        }
        Value::Array(sys) => {
            fn text_of(block: &Value) -> Option<&str> {
                if block.get("type").and_then(Value::as_str) != Some("text") {
                    return None;
                }
                block.get("text").and_then(Value::as_str)
            }
            let at = usize::from(sys.first().and_then(text_of).is_some_and(|t| t.starts_with(BILLING_HEADER_PREFIX)));
            if !sys.get(at).and_then(text_of).is_some_and(|text| text.starts_with(CLAUDE_CODE_LINE_PREFIX)) {
                sys.insert(at, required);
            }
        }
        _ => *system = json!([required]),
    }
    body
}

/// The upstream response as the client sees it on a passthrough surface: status and headers
/// kept, body piped (framing headers are recomputed by the server).
fn passthrough(res: UpstreamResponse) -> Response {
    let mut builder = Response::builder().status(res.status);
    for (name, value) in res.headers.iter() {
        if name == header::CONTENT_LENGTH || name == header::TRANSFER_ENCODING {
            continue;
        }
        builder = builder.header(name, value);
    }
    builder.body(Body::from_stream(res.body)).expect("response builds")
}

/// Shared native-passthrough forward for `/v1/messages` and `/v1/messages/count_tokens` —
/// same auth injection, beta header resolution and required-system prepend either needs.
async fn forward_to_anthropic(
    url: &str,
    cx: &AppState,
    account: &AcquiredAccount,
    body: &Value,
    headers: &HeaderMap,
    extras: &CallExtras,
) -> Result<Response, AdapterError> {
    let acc = refresh_claude(cx, account.clone()).await;
    let raw = body.as_object().cloned().unwrap_or_default();
    // With "Remove the Claude Code line" on, the caller already removed the client's copies and
    // the proxy adds none of its own (docs/providers.md § Request edits).
    let prepended = if extras.edits.strip_claude_code_line { raw } else { prepend_required_system(raw) };
    // Keep the body already owned unless the output_format move had to rewrite it.
    let patched = match move_retired_output_format(&prepended) {
        Cow::Owned(moved) => moved,
        borrowed => {
            drop(borrowed);
            prepended
        }
    };
    let client_beta = headers.get("anthropic-beta").and_then(|v| v.to_str().ok());
    let has_output_config = patched.contains_key("output_config");
    let anthropic_version = headers.get("anthropic-version").and_then(|v| v.to_str().ok()).unwrap_or("2023-06-01");

    let mut req = UpstreamRequest::post(url)
        .json(&Value::Object(patched))
        .header("authorization", &format!("Bearer {}", acc.credential.access_token))
        .header("anthropic-version", anthropic_version)
        .header("anthropic-beta", &resolve_beta_header(client_beta, has_output_config));
    for (name, value) in headers.iter() {
        let key = name.as_str();
        if key.starts_with("anthropic-")
            && key != "anthropic-beta"
            && key != "anthropic-version"
            && !key.ends_with("-key")
            && !key.ends_with("-token")
            && value.to_str().is_ok_and(|v| !v.trim().is_empty())
        {
            req.headers.insert(name.clone(), value.clone());
        }
    }
    req = with_client_fingerprint(req, Some(headers));
    if let Some(timeout) = extras.first_byte_timeout {
        req = req.timeout(timeout);
    }
    Ok(passthrough(cx.transport().send(req).await?))
}

/// Model-id prefix of the Fable family — the only Claude Code models gated per seat
/// (docs/providers.md § Claude Code "Fable seat eligibility").
pub const FABLE_MODEL_PREFIX: &str = "claude-fable";

/// The quota scope Fable models draw on: Fable has its own weekly cap inside the account's
/// allowance, and spending it leaves the other models usable (docs/providers.md § Claude Code
/// "Fable weekly limit").
pub const FABLE_QUOTA_SCOPE: &str = "Fable";

pub struct ClaudeCodeAdapter;

/// The builtin claude-code adapter (`providers::registry` wires it in).
pub fn adapter() -> DynAdapter {
    std::sync::Arc::new(ClaudeCodeAdapter)
}

#[async_trait]
impl ProviderAdapter for ClaudeCodeAdapter {
    fn id(&self) -> &str {
        ProviderId::ClaudeCode.as_str()
    }

    async fn refresh_if_needed(&self, cx: &AppState, account: AcquiredAccount) -> Result<AcquiredAccount, AdapterError> {
        Ok(refresh_claude(cx, account).await)
    }

    // A standard Team seat has no Fable: Anthropic answers with a bare 429 that the pool would
    // otherwise treat as a rate limit and bench the whole account for 300s. Team Premium
    // reports the Max plan's tier string (default_claude_max_5x; the plan was Max 5x until
    // 2026-10-30) — the same test Claude Code CLI 2.1.259's isTeamPremiumSubscriber runs. Every other case, including a missing profile, fails open.
    fn supports_model(&self, meta: Option<&Map<String, Value>>, upstream_model: &str) -> bool {
        if !upstream_model.starts_with(FABLE_MODEL_PREFIX) {
            return true;
        }
        if meta.and_then(|m| m.get("plan_type")).and_then(Value::as_str) != Some("claude_team") {
            return true;
        }
        match meta.and_then(|m| m.get("rate_limit_tier")) {
            Some(Value::String(tier)) => tier == "default_claude_max_5x",
            _ => true,
        }
    }

    fn quota_scope(&self, upstream_model: &str) -> Option<&'static str> {
        upstream_model.starts_with(FABLE_MODEL_PREFIX).then_some(FABLE_QUOTA_SCOPE)
    }

    fn has_list_models(&self) -> bool {
        true
    }

    async fn list_models(&self, cx: &AppState, account: &AcquiredAccount) -> ListedModels {
        let acc = refresh_claude(cx, account.clone()).await;
        let req = with_client_fingerprint(
            UpstreamRequest::get(format!("{ANTHROPIC_API}/v1/models?limit=100"))
                .header("authorization", &format!("Bearer {}", acc.credential.access_token))
                .header("anthropic-version", "2023-06-01")
                .header("anthropic-beta", "oauth-2025-04-20"),
            None,
        );
        // Headers and body together, and never the refresh above: a refresh cut short can lose the
        // token it was just granted.
        let fetched = tokio::time::timeout(LIST_MODELS_TIMEOUT, async {
            let res = cx.transport().send(req).await?;
            Ok::<_, TransportError>((res.status, res.json_value().await))
        })
        .await
        .unwrap_or(Err(TransportError::Timeout));
        let (status, body) = match fetched {
            Ok(answer) => answer,
            Err(e) => return ListedModels { models: Vec::new(), error: Some(e.to_string()) },
        };
        if !status.is_success() {
            let status = status.as_u16();
            // Why Anthropic refused goes to the server log only: the section's error is also what a
            // teammate borrowing the account reads.
            let body = body.unwrap_or_default();
            let reason: String =
                body.pointer("/error/message").and_then(Value::as_str).unwrap_or_default().chars().take(200).collect();
            tracing::warn!(account_id = %acc.row.id, status, reason, "Claude model list refused");
            return ListedModels { models: Vec::new(), error: Some(format!("models {status}")) };
        }
        let json = match body {
            Ok(json) => json,
            Err(e) => return ListedModels { models: Vec::new(), error: Some(e.to_string()) },
        };
        let models = json
            .get("data")
            .and_then(Value::as_array)
            .map(|data| {
                data.iter()
                    .filter_map(|m| {
                        let id = m.get("id").and_then(Value::as_str).filter(|id| !id.is_empty())?;
                        Some(UpstreamModel {
                            id: id.to_string(),
                            display_name: m.get("display_name").and_then(Value::as_str).map(str::to_string),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        ListedModels { models, error: None }
    }

    fn has_messages(&self) -> bool {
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
        forward_to_anthropic(&format!("{ANTHROPIC_API}/v1/messages"), cx, account, body, headers, extras).await
    }

    fn has_count_tokens(&self) -> bool {
        true
    }

    async fn count_tokens(
        &self,
        cx: &AppState,
        account: &AcquiredAccount,
        body: &Value,
        headers: &HeaderMap,
        extras: &CallExtras,
    ) -> Result<Response, AdapterError> {
        forward_to_anthropic(&format!("{ANTHROPIC_API}/v1/messages/count_tokens"), cx, account, body, headers, extras).await
    }

    async fn chat_completions(
        &self,
        cx: &AppState,
        account: &AcquiredAccount,
        req: &ChatCompletionRequest,
        extras: &CallExtras,
    ) -> Result<Response, AdapterError> {
        let acc = refresh_claude(cx, account.clone()).await;
        let mapped = map_reasoning(ProviderId::ClaudeCode, req.reasoning_effort);
        let anthropic_body = openai_to_anthropic_messages(&AnthropicMessagesInput {
            model: req.upstream_model.clone(),
            messages: req.messages.clone(),
            max_tokens: req.max_tokens.unwrap_or(4096),
            stream: req.stream,
            tools: req.tools.clone(),
            tool_choice: req.tool_choice.clone(),
            response_format: req.response_format.clone(),
            thinking: mapped.get("thinking").cloned(),
            output_config: mapped.get("output_config").cloned(),
            stop: req.stop.clone(),
            temperature: req.temperature,
            top_p: req.top_p,
        });
        // Proxy-placed cache breakpoints (docs/api.md § Prompt cache), applied after the fixed
        // prepend so the system marker lands on the last block. No prepend with "Remove the
        // Claude Code line" on (docs/providers.md § Request edits).
        let system = if extras.edits.strip_claude_code_line {
            anthropic_body
        } else {
            prepend_required_system(anthropic_body)
        };
        // "Keep prompt cache for 1 hour" gives the message markers the conversation TTL too.
        let conversation =
            req.prompt_cache_key.as_deref().is_some_and(|k| !k.is_empty()) || extras.edits.force_cache_ttl_1h;
        let with_system = add_conversion_cache_control(system, conversation);
        let mut upstream = UpstreamRequest::post(format!("{ANTHROPIC_API}/v1/messages"))
            .json(&Value::Object(with_system))
            .header("authorization", &format!("Bearer {}", acc.credential.access_token))
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-beta", &beta_headers(CONVERSION_BETAS.into_iter().chain([EFFORT_BETA])));
        // No client headers to relay on this surface — the proxy authors the whole upstream
        // request, so the fallback fingerprint is all there is.
        upstream = with_client_fingerprint(upstream, None);
        if let Some(timeout) = extras.first_byte_timeout {
            upstream = upstream.timeout(timeout);
        }
        let res = cx.transport().send(upstream).await?;

        if req.stream == Some(true) {
            if !res.status.is_success() {
                return Ok(passthrough(res));
            }
            // Same model id as the non-stream path: client-facing provider/model.
            let status = res.status;
            let body = anthropic_sse_to_openai_stream(res.body, &req.raw_model);
            return Ok(Response::builder()
                .status(status)
                .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
                .header(header::CACHE_CONTROL, "no-cache")
                .body(Body::from_stream(body))
                .expect("response builds"));
        }

        let status = res.status;
        let content_type = res.content_type().unwrap_or("application/json").to_string();
        let text = res.text().await.map_err(|e| AdapterError::Other(e.into()))?;
        if !status.is_success() {
            return Ok(Response::builder()
                .status(status)
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from(text))
                .expect("response builds"));
        }
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(message)) => {
                let openai = anthropic_to_openai_response(&message, &req.raw_model);
                Ok(json_response(StatusCode::OK, &Value::Object(openai)))
            }
            _ => Ok(Response::builder().status(status).body(Body::from(text)).expect("response builds")),
        }
    }

    fn has_fetch_usage(&self) -> bool {
        true
    }

    async fn fetch_usage(&self, cx: &AppState, account: &AcquiredAccount) -> FetchedUsage {
        let acc = refresh_claude(cx, account.clone()).await;
        let authorized = |url: String| {
            with_client_fingerprint(
                UpstreamRequest::get(url)
                    .header("authorization", &format!("Bearer {}", acc.credential.access_token))
                    .header("anthropic-beta", "oauth-2025-04-20")
                    .header("anthropic-version", "2023-06-01"),
                None,
            )
        };
        let (usage_res, profile_res) = futures::future::join(
            cx.transport().send(authorized(format!("{ANTHROPIC_API}/api/oauth/usage"))),
            cx.transport().send(authorized(format!("{ANTHROPIC_API}/api/oauth/profile"))),
        )
        .await;

        let usage_res = match usage_res {
            Ok(res) => res,
            Err(e) => return FetchedUsage { stale: true, error: Some(e.to_string()), ..Default::default() },
        };
        if !usage_res.status.is_success() {
            let error = format!("usage {}", usage_res.status.as_u16());
            return FetchedUsage { stale: true, error: Some(error), ..Default::default() };
        }
        let usage = usage_res.json_value().await.unwrap_or(Value::Null);
        let profile = match profile_res {
            Ok(res) if res.status.is_success() => res.json_value().await.unwrap_or(Value::Null),
            _ => Value::Null,
        };

        let mut windows: Vec<UsageWindow> = Vec::new();
        for (key, label, seconds) in [("five_hour", "5h", 18_000), ("seven_day", "Week", 604_800)] {
            let Some(window) = usage.get(key).filter(|v| !v.is_null()) else { continue };
            // An explicitly null `utilization` is a limit that does not apply (a verified Ultra
            // account's 5-hour limit, 2026-10-30): Claude Code's /usage hides that window too.
            if window.get("utilization").is_some_and(Value::is_null) {
                continue;
            }
            windows.push(UsageWindow {
                label: label.to_string(),
                utilization: window.get("utilization").and_then(Value::as_f64),
                resets_at: window.get("resets_at").and_then(Value::as_str).map(str::to_string),
                value: None,
                scope: None,
                window_seconds: Some(seconds),
            });
        }
        if let Some(limits) = usage.get("limits").and_then(Value::as_array) {
            for lim in limits {
                if lim.get("kind").and_then(Value::as_str) != Some("weekly_scoped") {
                    continue;
                }
                // Entries in `limits[]` carry the percent as `percent`, while the top-level
                // `five_hour`/`seven_day` objects call the same number `utilization`.
                let pct = lim.get("percent").and_then(Value::as_f64).or_else(|| lim.get("utilization").and_then(Value::as_f64));
                let model = lim.get("scope").and_then(|s| s.get("model"));
                let display_name = model.and_then(|m| m.get("display_name")).and_then(Value::as_str).filter(|s| !s.is_empty());
                let model_id = model.and_then(|m| m.get("id")).and_then(Value::as_str);
                // A Fable row gates Fable requests only. Any other scoped row stays account-wide:
                // the proxy cannot tell which requests it covers.
                let is_fable = display_name.is_some_and(|n| n.to_lowercase().contains("fable"))
                    || model_id.is_some_and(|id| id.starts_with(FABLE_MODEL_PREFIX));
                windows.push(UsageWindow {
                    label: display_name.unwrap_or("scoped").to_string(),
                    utilization: pct,
                    resets_at: lim.get("resets_at").and_then(Value::as_str).map(str::to_string),
                    value: None,
                    scope: is_fable.then(|| FABLE_QUOTA_SCOPE.to_string()),
                    // Only `weekly_scoped` entries get here, and the kind is the length.
                    window_seconds: Some(604_800),
                });
            }
        }

        // Only keys with a value: this object is spread over the stored `account_meta_json`,
        // and an explicit undefined would erase a plan fact the seat rule (supports_model)
        // reads whenever the profile call failed or came back without an organization.
        let email = profile
            .get("account")
            .and_then(|a| a.get("email"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| acc.credential.email.clone());
        let mut profile_account = Map::new();
        profile_account.insert("email".into(), email.map(Value::String).unwrap_or(Value::Null));
        let org = profile.get("organization");
        if let Some(plan) = org.and_then(|o| o.get("organization_type")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            profile_account.insert("plan_type".into(), json!(plan));
        }
        if let Some(tier) = org.and_then(|o| o.get("rate_limit_tier")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            profile_account.insert("rate_limit_tier".into(), json!(tier));
        }
        // Anthropic's own name for the plan ("Ultra" since the 2026-10-30 rename; the ids above
        // did not change). Unlike the ids it may simply be absent, so an organization without a
        // usable one stores null: a stored name must not outlive a plan change.
        if let Some(org) = org.filter(|o| o.is_object()) {
            let name = org
                .get("plan_display_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.chars().count() <= 40);
            profile_account.insert("plan_display_name".into(), name.map_or(Value::Null, |n| json!(n)));
        }
        FetchedUsage { windows, account: profile_account, ..Default::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{insert_account, insert_user, skip_without_db, test_pool, test_state};
    use crate::upstream::MockTransport;
    use http::HeaderValue;
    use std::sync::Arc;

    // ------------------------------------------------------------------ anthropic-beta

    #[test]
    fn the_beta_header_leads_with_the_required_pair_and_keeps_the_clients_list_verbatim() {
        let base = "oauth-2025-04-20,claude-code-20250219";
        let features = "fine-grained-tool-streaming-2025-05-14,context-management-2025-06-27,interleaved-thinking-2025-05-14";
        for (client, output_config, expected) in [
            (None, false, base.to_string()),
            (Some(""), false, base.to_string()),
            (Some("context-management-2025-06-27"), false, format!("{base},context-management-2025-06-27")),
            // A client copy of a required beta, or a repeat, is not doubled.
            (Some("oauth-2025-04-20"), false, base.to_string()),
            (Some("claude-code-20250219,context-management-2025-06-27"), false, format!("{base},context-management-2025-06-27")),
            (Some("foo,foo,bar"), false, format!("{base},foo,bar")),
            // Feature betas are the client's choice: forwarded in its order, never added.
            (Some(features), false, format!("{base},{features}")),
            // `output_config` brings the effort beta, once, after the client's own.
            (None, true, format!("{base},{EFFORT_BETA}")),
            (Some("context-management-2025-06-27"), true, format!("{base},context-management-2025-06-27,{EFFORT_BETA}")),
            (Some(EFFORT_BETA), true, format!("{base},{EFFORT_BETA}")),
        ] {
            assert_eq!(resolve_beta_header(client, output_config), expected, "{client:?} output_config={output_config}");
        }
    }

    // ----------------------------------------------------------------- supports_model

    #[test]
    fn supports_model_fable_seat_eligibility() {
        let adapter = ClaudeCodeAdapter;
        let meta = |v: Value| v.as_object().cloned().unwrap();
        let team_standard = meta(json!({ "plan_type": "claude_team", "rate_limit_tier": "default_raven" }));
        // A standard Team seat cannot serve a claude-fable model.
        assert!(!adapter.supports_model(Some(&team_standard), "claude-fable-5-1"));
        assert!(!adapter.supports_model(Some(&team_standard), "claude-fable-5-1[1m]"));
        // The same seat serves every non-Fable model.
        assert!(adapter.supports_model(Some(&team_standard), "claude-sonnet-5"));
        assert!(adapter.supports_model(Some(&team_standard), "claude-opus-5"));
        // Team Premium reports the Max plan's tier string (Max 5x before the rename) and stays eligible.
        let premium = meta(json!({ "plan_type": "claude_team", "rate_limit_tier": "default_claude_max_5x" }));
        assert!(adapter.supports_model(Some(&premium), "claude-fable-5-1"));
        // Max plans are eligible regardless of tier.
        for tier in ["default_claude_max_5x", "default_claude_max_20x"] {
            let max = meta(json!({ "plan_type": "claude_max", "rate_limit_tier": tier }));
            assert!(adapter.supports_model(Some(&max), "claude-fable-5-1"));
        }
        // Fails open on missing facts.
        assert!(adapter.supports_model(None, "claude-fable-5-1"));
        assert!(adapter.supports_model(Some(&Map::new()), "claude-fable-5-1"));
        assert!(adapter.supports_model(Some(&meta(json!({ "email": "x@example.com" }))), "claude-fable-5-1"));
        assert!(adapter.supports_model(Some(&meta(json!({ "plan_type": "claude_team" }))), "claude-fable-5-1"));
        assert!(adapter.supports_model(Some(&meta(json!({ "plan_type": "claude_team", "rate_limit_tier": 42 }))), "claude-fable-5-1"));
    }

    #[test]
    fn only_fable_models_draw_on_the_fable_scope() {
        let adapter = ClaudeCodeAdapter;
        for model in ["claude-fable-5-1", "claude-fable-5-2[1m]"] {
            assert_eq!(adapter.quota_scope(model), Some(FABLE_QUOTA_SCOPE), "{model}");
        }
        for model in ["claude-opus-5", "claude-sonnet-5", "claude-haiku-5"] {
            assert_eq!(adapter.quota_scope(model), None, "{model}");
        }
    }

    // ----------------------------------------------------------------- adapter calls

    /// An account whose credential never needs refreshing (no refresh token), so the adapter
    /// tests exercise exactly the upstream call under test.
    async fn account(pool: &sqlx::PgPool) -> AcquiredAccount {
        let user = insert_user(pool, &format!("cc-{}@example.com", crate::ids::new_id("t"))).await;
        let credential = StoredCredential { access_token: "tok_test".into(), ..Default::default() };
        let row = insert_account(pool, &user.id, "claude-code", &credential).await;
        AcquiredAccount { row, credential }
    }

    fn message_json() -> Value {
        json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "text", "text": "hi" }],
            "stop_reason": "end_turn",
            "usage": { "input_tokens": 1, "output_tokens": 1 },
        })
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(http::HeaderName::from_bytes(name.as_bytes()).unwrap(), HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    fn chat_request(messages: Value, tools: Option<Value>, prompt_cache_key: Option<&str>) -> ChatCompletionRequest {
        ChatCompletionRequest {
            raw_model: "claude-code/claude-opus-5".into(),
            upstream_model: "claude-opus-5".into(),
            messages: messages.as_array().cloned().unwrap(),
            tools,
            prompt_cache_key: prompt_cache_key.map(str::to_string),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn chat_completions_places_the_proxy_cache_breakpoints_after_the_fixed_system_prepend() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, message_json());
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(&pool).await;

        let req = chat_request(
            json!([
                { "role": "system", "content": "instructions" },
                { "role": "user", "content": "q1" },
                { "role": "assistant", "content": "a1" },
                { "role": "user", "content": "q2" },
            ]),
            Some(json!([{ "type": "function", "function": { "name": "f", "parameters": { "type": "object", "properties": {} } } }])),
            Some("thread-1"),
        );
        ClaudeCodeAdapter.chat_completions(&cx, &account, &req, &CallExtras::default()).await.unwrap();

        let sent = transport.requests()[0].json();
        let system = sent["system"].as_array().unwrap();
        assert_eq!(system.len(), 2);
        // The prepend is block 0 and carries no marker; the client's own system text is the
        // marked last block.
        assert!(system[0].get("cache_control").is_none());
        assert_eq!(system[1]["text"], json!("instructions"));
        assert_eq!(system[1]["cache_control"], json!({ "type": "ephemeral", "ttl": "1h" }));
        assert_eq!(sent["tools"][0]["cache_control"], json!({ "type": "ephemeral", "ttl": "1h" }));
        let messages = sent["messages"].as_array().unwrap();
        assert_eq!(messages[2]["content"], json!([{ "type": "text", "text": "q2", "cache_control": { "type": "ephemeral", "ttl": "1h" } }]));
        assert_eq!(messages[0]["content"], json!([{ "type": "text", "text": "q1", "cache_control": { "type": "ephemeral", "ttl": "1h" } }]));
        assert!(!serde_json::to_string(&messages[1]).unwrap().contains("cache_control"));
        assert_eq!(serde_json::to_string(&sent).unwrap().matches("\"cache_control\"").count(), 4);
    }

    #[tokio::test]
    async fn the_cache_switch_gives_the_message_markers_an_hour_without_a_prompt_cache_key() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, message_json());
        transport.respond_json(StatusCode::OK, message_json());
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(&pool).await;
        let messages = json!([
            { "role": "user", "content": "q1" },
            { "role": "assistant", "content": "a1" },
            { "role": "user", "content": "q2" },
        ]);
        let req = chat_request(messages, None, None);
        let forced = CallExtras {
            edits: crate::providers::types::RequestEdits { force_cache_ttl_1h: true, ..Default::default() },
            ..Default::default()
        };
        ClaudeCodeAdapter.chat_completions(&cx, &account, &req, &CallExtras::default()).await.unwrap();
        ClaudeCodeAdapter.chat_completions(&cx, &account, &req, &forced).await.unwrap();

        let sent = transport.requests();
        let tail = |i: usize| sent[i].json()["messages"][2]["content"][0]["cache_control"].clone();
        assert_eq!(tail(0), json!({ "type": "ephemeral" }), "off: a one-shot caller keeps the 5-minute default");
        assert_eq!(tail(1), json!({ "type": "ephemeral", "ttl": "1h" }));
        assert_eq!(sent[1].json()["messages"][0]["content"][0]["cache_control"], json!({ "type": "ephemeral", "ttl": "1h" }));
    }

    // ------------------------------------------------------- required system line

    const BILLING: &str = "x-anthropic-billing-header: cc_version=2.1.319; cc_entrypoint=cli;";

    fn system_after_prepend(system: Value) -> Value {
        let body = json!({ "system": system }).as_object().cloned().unwrap();
        prepend_required_system(body).remove("system").unwrap()
    }

    #[test]
    fn the_line_goes_behind_a_leading_billing_block_and_in_front_otherwise() {
        let line = json!({ "type": "text", "text": REQUIRED_SYSTEM });
        let billing = json!({ "type": "text", "text": BILLING });
        let rules = json!({ "type": "text", "text": "rules" });
        assert_eq!(system_after_prepend(json!([billing, rules])), json!([billing, line, rules]));
        assert_eq!(system_after_prepend(json!([rules])), json!([line, rules]));
        assert_eq!(system_after_prepend(json!("rules")), json!([line, { "type": "text", "text": "rules" }]));
        assert_eq!(system_after_prepend(Value::Null), json!([line]));
        // A client line further down is not the opening line the upstream checks for.
        let late = json!({ "type": "text", "text": REQUIRED_SYSTEM });
        assert_eq!(system_after_prepend(json!([rules, late])), json!([line, rules, late]));
        assert_eq!(system_after_prepend(json!([billing, rules, late])), json!([billing, line, rules, late]));
    }

    #[test]
    fn the_prefix_matches_both_claude_code_lines() {
        assert!(CLAUDE_CODE_LINES[..2].iter().all(|line| line.starts_with(CLAUDE_CODE_LINE_PREFIX)));
    }

    #[test]
    fn a_system_that_already_has_claude_codes_line_gets_no_second_copy() {
        let sdk = "You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK.";
        for identity in [REQUIRED_SYSTEM, sdk] {
            // Claude Code 2.1.319's own shape: billing block first, identity second.
            let system = json!([
                { "type": "text", "text": BILLING },
                { "type": "text", "text": identity, "cache_control": { "type": "ephemeral" } },
                { "type": "text", "text": "rules" },
            ]);
            assert_eq!(system_after_prepend(system.clone()), system, "{identity}");
            let text = json!(format!("{identity}\n\nrules"));
            assert_eq!(system_after_prepend(text.clone()), text);
        }
    }

    #[tokio::test]
    async fn with_the_line_switch_on_neither_surface_adds_the_line() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, message_json());
        transport.respond_json(StatusCode::OK, message_json());
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(&pool).await;
        let extras = CallExtras {
            edits: crate::providers::types::RequestEdits { strip_claude_code_line: true, ..Default::default() },
            ..Default::default()
        };

        let native = json!({ "model": "claude-opus-5", "system": [{ "type": "text", "text": BILLING }], "messages": [] });
        ClaudeCodeAdapter.messages(&cx, &account, &native, &HeaderMap::new(), &extras).await.unwrap();
        let req = chat_request(json!([{ "role": "user", "content": "hi" }]), None, None);
        ClaudeCodeAdapter.chat_completions(&cx, &account, &req, &extras).await.unwrap();

        let sent = transport.requests();
        assert_eq!(sent[0].json()["system"], json!([{ "type": "text", "text": BILLING }]));
        assert!(!serde_json::to_string(&sent[1].json()).unwrap().contains(REQUIRED_SYSTEM));
    }

    #[tokio::test]
    async fn chat_completions_sends_the_exact_unchanged_anthropic_beta_header() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, message_json());
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(&pool).await;

        let req = chat_request(json!([{ "role": "user", "content": "hi" }]), None, None);
        let res = ClaudeCodeAdapter.chat_completions(&cx, &account, &req, &CallExtras::default()).await.unwrap();

        let recorded = transport.requests();
        assert_eq!(recorded[0].url, "https://api.anthropic.com/v1/messages");
        assert_eq!(
            recorded[0].header("anthropic-beta"),
            Some("oauth-2025-04-20,claude-code-20250219,interleaved-thinking-2025-05-14,fine-grained-tool-streaming-2025-05-14,effort-2025-11-24")
        );
        assert_eq!(res.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn count_tokens_forwards_with_the_same_header_construction_as_messages() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "input_tokens": 42 }));
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(&pool).await;

        let res = ClaudeCodeAdapter
            .count_tokens(
                &cx,
                &account,
                &json!({ "model": "claude-opus-5", "messages": [{ "role": "user", "content": "hi" }] }),
                &headers(&[("anthropic-beta", "context-management-2025-06-27")]),
                &CallExtras::default(),
            )
            .await
            .unwrap();

        let recorded = transport.requests();
        assert_eq!(recorded[0].url, "https://api.anthropic.com/v1/messages/count_tokens");
        assert_eq!(recorded[0].method, http::Method::POST);
        assert_eq!(recorded[0].header("authorization"), Some("Bearer tok_test"));
        assert_eq!(recorded[0].header("anthropic-version"), Some("2023-06-01"));
        assert_eq!(recorded[0].header("anthropic-beta"), Some("oauth-2025-04-20,claude-code-20250219,context-management-2025-06-27"));
        // Idempotent required-system prepend, same as the messages() adapter path.
        let sent = recorded[0].json();
        assert_eq!(sent["system"], json!([{ "type": "text", "text": REQUIRED_SYSTEM }]));
        assert_eq!(sent["model"], json!("claude-opus-5"));
        assert_eq!(res.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn count_tokens_adds_the_effort_beta_when_the_body_carries_output_config() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "input_tokens": 1 }));
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(&pool).await;

        ClaudeCodeAdapter
            .count_tokens(
                &cx,
                &account,
                &json!({ "model": "claude-opus-5", "messages": [], "output_config": { "effort": "high" } }),
                &HeaderMap::new(),
                &CallExtras::default(),
            )
            .await
            .unwrap();

        assert_eq!(transport.requests()[0].header("anthropic-beta"), Some("oauth-2025-04-20,claude-code-20250219,effort-2025-11-24"));
    }

    #[tokio::test]
    async fn count_tokens_never_streams_and_returns_the_upstream_error_as_is() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::BAD_REQUEST, json!({ "error": { "message": "bad request" } }));
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(&pool).await;

        let res = ClaudeCodeAdapter
            .count_tokens(&cx, &account, &json!({ "model": "claude-opus-5", "messages": [] }), &HeaderMap::new(), &CallExtras::default())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(res.into_body(), 64 * 1024).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({ "error": { "message": "bad request" } }));
    }

    #[tokio::test]
    async fn messages_moves_a_clients_top_level_output_format_to_output_config_format() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, message_json());
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(&pool).await;

        ClaudeCodeAdapter
            .messages(
                &cx,
                &account,
                &json!({
                    "model": "claude-opus-5",
                    "max_tokens": 10,
                    "messages": [{ "role": "user", "content": "hi" }],
                    "output_format": { "type": "json_schema", "schema": { "type": "object" } },
                }),
                &HeaderMap::new(),
                &CallExtras::default(),
            )
            .await
            .unwrap();

        let sent = transport.requests()[0].json();
        assert!(sent.get("output_format").is_none());
        assert_eq!(sent["output_config"], json!({ "format": { "type": "json_schema", "schema": { "type": "object" } } }));
    }

    // ------------------------------------------------------------ client fingerprint

    #[tokio::test]
    async fn sends_the_cli_fingerprint_on_the_native_passthrough() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({}));
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(&pool).await;

        ClaudeCodeAdapter
            .messages(&cx, &account, &json!({ "model": "m", "messages": [] }), &HeaderMap::new(), &CallExtras::default())
            .await
            .unwrap();

        let recorded = transport.requests();
        assert_eq!(recorded[0].header("user-agent"), Some(CLAUDE_CLIENT_FINGERPRINT[0].1));
        assert_eq!(recorded[0].header("x-stainless-os"), Some("MacOS"));
        assert_eq!(recorded[0].header("x-stainless-arch"), Some("arm64"));
    }

    #[tokio::test]
    async fn prefers_the_real_clients_own_fingerprint_when_it_sent_one() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({}));
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(&pool).await;

        ClaudeCodeAdapter
            .messages(
                &cx,
                &account,
                &json!({ "model": "m", "messages": [] }),
                &headers(&[("user-agent", "claude-cli/9.9.9 (external, vscode)"), ("x-stainless-os", "Linux")]),
                &CallExtras::default(),
            )
            .await
            .unwrap();

        let recorded = transport.requests();
        assert_eq!(recorded[0].header("user-agent"), Some("claude-cli/9.9.9 (external, vscode)"));
        assert_eq!(recorded[0].header("x-stainless-os"), Some("Linux"));
        // Unsent fields still fall back to the baseline.
        assert_eq!(recorded[0].header("x-stainless-arch"), Some("arm64"));
    }

    #[tokio::test]
    async fn sends_the_fallback_fingerprint_on_the_conversion_surface() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({}));
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(&pool).await;

        let req = chat_request(json!([]), None, None);
        ClaudeCodeAdapter.chat_completions(&cx, &account, &req, &CallExtras::default()).await.unwrap();
        assert_eq!(transport.requests()[0].header("user-agent"), Some(CLAUDE_CLIENT_FINGERPRINT[0].1));
    }

    // ------------------------------------------------------------------ fetch_usage

    /// Answers the two concurrent GETs fetch_usage makes, by URL rather than by call order.
    fn stub_usage(transport: &Arc<MockTransport>, usage: Value, profile: Value, usage_status: StatusCode, profile_status: StatusCode) {
        for _ in 0..2 {
            let usage = usage.clone();
            let profile = profile.clone();
            transport.expect(move |req| {
                if req.url.contains("/api/oauth/usage") {
                    Ok(UpstreamResponse::json(usage_status, &usage))
                } else if req.url.contains("/api/oauth/profile") {
                    Ok(UpstreamResponse::json(profile_status, &profile))
                } else {
                    panic!("unexpected upstream request {}", req.url)
                }
            });
        }
    }

    async fn usage_for(pool: &sqlx::PgPool, usage: Value, profile: Value) -> FetchedUsage {
        let transport = MockTransport::new();
        stub_usage(&transport, usage, profile, StatusCode::OK, StatusCode::OK);
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(pool).await;
        ClaudeCodeAdapter.fetch_usage(&cx, &account).await
    }

    /// Every Claude window is the 5-hour one or a weekly one, so the label gives the length.
    fn window(label: &str, utilization: Option<f64>, resets_at: Option<&str>) -> UsageWindow {
        let window_seconds = Some(if label == "5h" { 18_000 } else { 604_800 });
        UsageWindow { label: label.into(), utilization, resets_at: resets_at.map(str::to_string), value: None, scope: None, window_seconds }
    }

    #[tokio::test]
    async fn fetch_usage_maps_windows_and_keeps_the_percent_scale() {
        let Some(pool) = test_pool().await else { return skip_without_db() };

        // REGRESSION: five_hour.utilization = 1 (meaning 1%) must stay 1 exactly.
        let usage = usage_for(&pool, json!({ "five_hour": { "utilization": 1, "resets_at": "2026-08-03T12:00:00Z" } }), json!({})).await;
        assert_eq!(usage.windows, vec![window("5h", Some(1.0), Some("2026-08-03T12:00:00Z"))]);

        // A mid-range percent passes through unchanged.
        let usage = usage_for(&pool, json!({ "five_hour": { "utilization": 73, "resets_at": null } }), json!({})).await;
        assert_eq!(usage.windows[0].utilization, Some(73.0));

        // 100 (fully used) passes through unchanged.
        let usage = usage_for(&pool, json!({ "seven_day": { "utilization": 100, "resets_at": "2026-08-10T00:00:00Z" } }), json!({})).await;
        assert_eq!(usage.windows, vec![window("Week", Some(100.0), Some("2026-08-10T00:00:00Z"))]);

        // A present window with no utilization field maps to null, not 0.
        let usage = usage_for(&pool, json!({ "five_hour": { "resets_at": "2026-08-03T12:00:00Z" } }), json!({})).await;
        assert_eq!(usage.windows, vec![window("5h", None, Some("2026-08-03T12:00:00Z"))]);

        // Both windows map to their own labeled entries.
        let usage = usage_for(
            &pool,
            json!({
                "five_hour": { "utilization": 12, "resets_at": "2026-08-03T12:00:00Z" },
                "seven_day": { "utilization": 34, "resets_at": "2026-08-10T00:00:00Z" },
            }),
            json!({}),
        )
        .await;
        assert_eq!(
            usage.windows,
            vec![window("5h", Some(12.0), Some("2026-08-03T12:00:00Z")), window("Week", Some(34.0), Some("2026-08-10T00:00:00Z"))]
        );
    }

    #[tokio::test]
    async fn fetch_usage_reads_scoped_weekly_limits_from_percent() {
        let Some(pool) = test_pool().await else { return skip_without_db() };

        // REGRESSION: a weekly_scoped limit carries its percent as `percent`, not
        // `utilization`; shape copied from a real /api/oauth/usage response.
        let usage = usage_for(
            &pool,
            json!({
                "limits": [
                    { "kind": "session", "group": "session", "percent": 22, "resets_at": "2026-08-05T00:00:00Z", "scope": null },
                    { "kind": "weekly_all", "group": "weekly", "percent": 62, "resets_at": "2026-08-05T00:00:00Z", "scope": null },
                    {
                        "kind": "weekly_scoped", "group": "weekly", "percent": 59, "severity": "normal",
                        "resets_at": "2026-08-05T00:00:00Z", "scope": { "model": { "id": null, "display_name": "Fable" } },
                        "is_active": false,
                    },
                ]
            }),
            json!({}),
        )
        .await;
        // The Fable row carries the Fable scope, so it gates Fable requests only.
        let fable = |utilization, resets_at| UsageWindow { scope: Some(FABLE_QUOTA_SCOPE.into()), ..window("Fable", utilization, resets_at) };
        assert_eq!(usage.windows, vec![fable(Some(59.0), Some("2026-08-05T00:00:00Z"))]);

        // A Fable model id tags the row too, whatever its display name.
        let usage = usage_for(
            &pool,
            json!({ "limits": [{ "kind": "weekly_scoped", "percent": 100, "scope": { "model": { "id": "claude-fable-5-2", "display_name": "Weekly · FABLE 5.2" } } }] }),
            json!({}),
        )
        .await;
        assert_eq!(usage.windows[0].scope.as_deref(), Some(FABLE_QUOTA_SCOPE));
        assert_eq!(usage.windows[0].label, "Weekly · FABLE 5.2");

        // Labeled from scope.model.display_name; non-weekly_scoped entries are ignored. A scoped
        // row for any other model stays untagged, gating the whole account.
        let usage = usage_for(
            &pool,
            json!({
                "limits": [
                    { "kind": "weekly_scoped", "percent": 42, "resets_at": "2026-08-05T00:00:00Z", "scope": { "model": { "display_name": "Claude Opus 5" } } },
                    { "kind": "something_else", "percent": 99 },
                ]
            }),
            json!({}),
        )
        .await;
        assert_eq!(usage.windows, vec![window("Claude Opus 5", Some(42.0), Some("2026-08-05T00:00:00Z"))]);

        // No display name falls back to the label "scoped".
        let usage = usage_for(&pool, json!({ "limits": [{ "kind": "weekly_scoped", "percent": 5 }] }), json!({})).await;
        assert_eq!(usage.windows, vec![window("scoped", Some(5.0), None)]);

        // Neither percent nor utilization maps to null, not 0.
        let usage = usage_for(
            &pool,
            json!({ "limits": [{ "kind": "weekly_scoped", "scope": { "model": { "display_name": "Fable" } } }] }),
            json!({}),
        )
        .await;
        assert_eq!(usage.windows, vec![fable(None, None)]);
    }

    #[tokio::test]
    async fn fetch_usage_account_meta_comes_from_the_profile_response() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let usage = usage_for(
            &pool,
            json!({ "five_hour": { "utilization": 10 } }),
            json!({
                "account": { "email": "user@example.com" },
                "organization": { "organization_type": "claude_max", "rate_limit_tier": "tier_4" },
            }),
        )
        .await;
        // An organization without a plan name clears a stored one rather than leaving it.
        assert_eq!(
            Value::Object(usage.account),
            json!({ "email": "user@example.com", "plan_type": "claude_max", "rate_limit_tier": "tier_4", "plan_display_name": null })
        );
    }

    #[tokio::test]
    async fn fetch_usage_keeps_the_plan_name_and_skips_a_limit_that_does_not_apply() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        // A verified Ultra account has no 5-hour limit (2026-10-30). No such response has been
        // seen, so every shape Claude Code's /usage hides is skipped: null, and null utilization.
        for five_hour in [json!(null), json!({ "utilization": null, "resets_at": null })] {
            let usage = usage_for(
                &pool,
                json!({ "five_hour": five_hour, "seven_day": { "utilization": 34, "resets_at": "2026-11-07T00:00:00Z" } }),
                json!({}),
            )
            .await;
            assert_eq!(usage.windows, vec![window("Week", Some(34.0), Some("2026-11-07T00:00:00Z"))], "{five_hour}");
        }

        let usage = usage_for(
            &pool,
            json!({ "seven_day": { "utilization": 34, "resets_at": "2026-11-07T00:00:00Z" } }),
            json!({
                "account": { "email": "user@example.com" },
                "organization": {
                    "organization_type": "claude_max",
                    "rate_limit_tier": "default_claude_max_20x",
                    "plan_display_name": "Ultra",
                },
            }),
        )
        .await;
        assert_eq!(usage.windows, vec![window("Week", Some(34.0), Some("2026-11-07T00:00:00Z"))]);
        assert_eq!(usage.account.get("plan_display_name"), Some(&json!("Ultra")));
        assert_eq!(usage.account.get("rate_limit_tier"), Some(&json!("default_claude_max_20x")));

        // Not a short plain string: stored as no name, never half-trusted.
        for name in [json!(""), json!("   "), json!("x".repeat(41)), json!(42)] {
            let usage = usage_for(
                &pool,
                json!({ "seven_day": { "utilization": 1 } }),
                json!({ "organization": { "organization_type": "claude_max", "plan_display_name": name } }),
            )
            .await;
            assert_eq!(usage.account.get("plan_display_name"), Some(&Value::Null), "{name}");
        }

        // No organization at all (a failed or empty profile read) writes no plan facts, so the
        // merge into `account_meta_json` leaves the stored ones as they were.
        let usage = usage_for(&pool, json!({ "seven_day": { "utilization": 1 } }), json!({})).await;
        assert!(!usage.account.contains_key("plan_display_name"));
        assert!(!usage.account.contains_key("plan_type"));
    }

    #[tokio::test]
    async fn fetch_usage_account_email_falls_back_to_the_credential() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        stub_usage(&transport, json!({ "five_hour": { "utilization": 10 } }), json!({}), StatusCode::OK, StatusCode::OK);
        let cx = test_state(pool.clone(), transport.clone());
        let mut account = account(&pool).await;
        account.credential.email = Some("cred@example.com".into());

        let usage = ClaudeCodeAdapter.fetch_usage(&cx, &account).await;
        assert_eq!(usage.account.get("email"), Some(&json!("cred@example.com")));
    }

    #[tokio::test]
    async fn fetch_usage_non_ok_returns_stale_with_the_documented_error_string() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        stub_usage(&transport, json!({}), json!({}), StatusCode::TOO_MANY_REQUESTS, StatusCode::OK);
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(&pool).await;

        let usage = ClaudeCodeAdapter.fetch_usage(&cx, &account).await;
        assert!(usage.windows.is_empty());
        assert!(usage.account.is_empty());
        assert!(usage.stale);
        assert_eq!(usage.error.as_deref(), Some("usage 429"));
        assert!(!usage.edge_blocked);
    }

    // ------------------------------------------------------------------ list_models

    #[tokio::test]
    async fn list_models_maps_ids_and_reports_a_non_ok_status() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "data": [{ "id": "claude-opus-5", "display_name": "Opus 5" }, { "id": "" }, { "display_name": "no id" }] }));
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(&pool).await;

        let listed = ClaudeCodeAdapter.list_models(&cx, &account).await;
        assert_eq!(listed.models, vec![UpstreamModel { id: "claude-opus-5".into(), display_name: Some("Opus 5".into()) }]);
        assert_eq!(listed.error, None);
        assert_eq!(transport.requests()[0].url, "https://api.anthropic.com/v1/models?limit=100");
        assert_eq!(transport.requests()[0].header("anthropic-beta"), Some("oauth-2025-04-20"));

        let transport = MockTransport::new();
        transport.respond_json(StatusCode::UNAUTHORIZED, json!({}));
        let cx = test_state(pool.clone(), transport.clone());
        let listed = ClaudeCodeAdapter.list_models(&cx, &account).await;
        assert!(listed.models.is_empty());
        assert_eq!(listed.error.as_deref(), Some("models 401"));
    }

    /// A refusal whose body never ends gives up instead of holding up every account after it.
    #[tokio::test]
    async fn list_models_gives_up_on_an_answer_that_stalls() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.expect(|_| {
            Ok(UpstreamResponse::new(StatusCode::FORBIDDEN, HeaderMap::new(), Box::pin(futures::stream::pending())))
        });
        let cx = test_state(pool.clone(), transport);
        let account = account(&pool).await;
        // Nothing below touches the database, so the clock can jump to the deadline.
        tokio::time::pause();
        let listed = ClaudeCodeAdapter.list_models(&cx, &account).await;
        assert!(listed.models.is_empty());
        assert_eq!(listed.error, Some(TransportError::Timeout.to_string()));
    }

    // ----------------------------------------------------------- refresh_if_needed

    #[tokio::test]
    async fn refresh_if_needed_exchanges_an_expired_credential() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "access_token": "new-token", "expires_in": 3600 }));
        let cx = test_state(pool.clone(), transport.clone());
        let user = insert_user(&pool, "cc-refresh@example.com").await;
        let credential = StoredCredential {
            access_token: "old".into(),
            refresh_token: Some("rt".into()),
            expires_at: Some("2020-01-01T00:00:00.000Z".into()),
            ..Default::default()
        };
        let row = insert_account(&pool, &user.id, "claude-code", &credential).await;

        let refreshed = ClaudeCodeAdapter.refresh_if_needed(&cx, AcquiredAccount { row, credential }).await.unwrap();
        assert_eq!(refreshed.credential.access_token, "new-token");
        assert_eq!(refreshed.credential.refresh_token.as_deref(), Some("rt"));
        let sent = transport.requests()[0].json();
        assert_eq!(transport.requests()[0].url, OAUTH_TOKEN);
        assert_eq!(sent["grant_type"], json!("refresh_token"));
        assert_eq!(sent["refresh_token"], json!("rt"));
        assert_eq!(sent["client_id"], json!(DEFAULT_CLIENT_ID));
    }

    /// The refresh is first tried four hours before the access token runs out. When the token
    /// endpoint refuses, the old token is still served and the row says until when
    /// (docs/providers.md § Sign-in state); outside the lead nothing is sent at all.
    #[tokio::test]
    async fn the_refresh_starts_four_hours_early_and_a_refusal_leaves_the_old_token_in_use() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::BAD_REQUEST, json!({ "error": "invalid_grant" }));
        let cx = test_state(pool.clone(), transport.clone());
        let user = insert_user(&pool, "cc-early@example.com").await;
        let expiring_in = |ms: i64| StoredCredential {
            access_token: "old".into(),
            refresh_token: Some("rt".into()),
            expires_at: Some(crate::db::accounts::iso_from_ms(crate::app::now_ms() + ms)),
            ..Default::default()
        };

        let far = expiring_in(REFRESH_LEAD_MS + 60_000);
        let row = insert_account(&pool, &user.id, "claude-code", &far).await;
        ClaudeCodeAdapter.refresh_if_needed(&cx, AcquiredAccount { row, credential: far }).await.unwrap();
        assert!(transport.requests().is_empty(), "not due yet");

        let near = expiring_in(REFRESH_LEAD_MS - 60_000);
        let row = insert_account(&pool, &user.id, "claude-code", &near).await;
        let out = ClaudeCodeAdapter
            .refresh_if_needed(&cx, AcquiredAccount { row: row.clone(), credential: near.clone() })
            .await
            .unwrap();
        assert_eq!(transport.requests().len(), 1);
        assert_eq!(out.credential.access_token, "old");
        let until_ms = crate::db::accounts::parse_iso_ms(near.expires_at.as_deref().unwrap()).unwrap();
        assert_eq!(
            crate::pool::sign_in::sign_in_state(&out.row, crate::app::now_ms()),
            crate::pool::sign_in::SignIn::Expiring { until_ms }
        );

        // An answer that does not name the grant (an edge's 403, say) is recorded and paced, but
        // it is not a reason to tell the operator to sign in again.
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::FORBIDDEN, json!({ "error": { "type": "forbidden" } }));
        let cx = test_state(pool.clone(), transport.clone());
        let blocked = expiring_in(REFRESH_LEAD_MS - 60_000);
        let row = insert_account(&pool, &user.id, "claude-code", &blocked).await;
        let out = ClaudeCodeAdapter.refresh_if_needed(&cx, AcquiredAccount { row, credential: blocked }).await.unwrap();
        let failure = crate::pool::sign_in::read_refresh_failure(&out.row).expect("recorded");
        assert_eq!((failure.status, failure.refused), (Some(403), false));
        assert_eq!(crate::pool::sign_in::sign_in_state(&out.row, crate::app::now_ms()), crate::pool::sign_in::SignIn::Ok);
    }

    /// The lead is capped at half the token's life. A token granted for one hour is not due the
    /// moment it arrives just because an hour is less than the four-hour lead: without the cap
    /// every request would refresh it again.
    #[tokio::test]
    async fn a_token_shorter_lived_than_the_lead_is_not_refreshed_on_every_request() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "access_token": "hour-token", "expires_in": 3600 }));
        let cx = test_state(pool.clone(), transport.clone());
        let user = insert_user(&pool, "cc-short@example.com").await;
        let expired = StoredCredential {
            access_token: "old".into(),
            refresh_token: Some("rt".into()),
            expires_at: Some("2020-01-01T00:00:00.000Z".into()),
            ..Default::default()
        };
        let row = insert_account(&pool, &user.id, "claude-code", &expired).await;

        let granted = ClaudeCodeAdapter.refresh_if_needed(&cx, AcquiredAccount { row, credential: expired }).await.unwrap();
        assert_eq!(granted.credential.access_token, "hour-token");
        assert!(granted.credential.issued_at.is_some(), "the grant is stamped");
        // The very next request, and one twenty minutes in: the token has more than half its hour left.
        let again = ClaudeCodeAdapter.refresh_if_needed(&cx, granted.clone()).await.unwrap();
        assert_eq!(again.credential.access_token, "hour-token");
        assert_eq!(transport.requests().len(), 1, "one refresh, not one per request");

        let now = crate::app::now_ms();
        let iso = crate::db::accounts::iso_from_ms;
        let aged = |issued_ago_ms: i64| StoredCredential {
            issued_at: Some(iso(now - issued_ago_ms)),
            expires_at: Some(iso(now - issued_ago_ms + 3_600_000)),
            ..granted.credential.clone()
        };
        assert_eq!(refresh_lead_ms(&aged(0), now + 3_600_000), 1_800_000);
        let due = |credential: &StoredCredential| {
            let exp = crate::db::accounts::parse_iso_ms(credential.expires_at.as_deref().unwrap()).unwrap();
            exp - refresh_lead_ms(credential, exp) <= now
        };
        assert!(!due(&aged(20 * 60_000)));
        assert!(due(&aged(31 * 60_000)), "past the halfway point it is");
        // An eight-hour grant gets the whole lead, and a credential with no stamp the plain one.
        let eight_hours = StoredCredential { issued_at: Some(iso(now)), ..granted.credential.clone() };
        assert_eq!(refresh_lead_ms(&eight_hours, now + 8 * 3_600_000), REFRESH_LEAD_MS);
        let unstamped = StoredCredential { issued_at: None, ..granted.credential.clone() };
        assert_eq!(refresh_lead_ms(&unstamped, now + 3_600_000), REFRESH_LEAD_MS);
    }

    /// The provider states when the sign-in itself ends (`refresh_token_expires_in`). A refresh
    /// that restates it moves the stored date; one that does not leaves it where it was, so the
    /// notice is never lost to a refresh.
    #[tokio::test]
    async fn a_refresh_keeps_or_updates_the_sign_ins_stated_end() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "access_token": "second", "expires_in": 28_800 }));
        transport.respond_json(
            StatusCode::OK,
            json!({ "access_token": "third", "expires_in": 28_800, "refresh_token_expires_in": 86_400 }),
        );
        let cx = test_state(pool.clone(), transport.clone());
        let user = insert_user(&pool, "cc-ends@example.com").await;
        let stated = "2031-01-01T00:00:00.000Z";
        let first = StoredCredential {
            access_token: "first".into(),
            refresh_token: Some("rt".into()),
            expires_at: Some("2020-01-01T00:00:00.000Z".into()),
            refresh_expires_at: Some(stated.into()),
            ..Default::default()
        };
        let row = insert_account(&pool, &user.id, "claude-code", &first).await;

        let second = ClaudeCodeAdapter.refresh_if_needed(&cx, AcquiredAccount { row, credential: first }).await.unwrap();
        assert_eq!(second.credential.access_token, "second");
        assert_eq!(second.credential.refresh_expires_at.as_deref(), Some(stated), "not restated, so kept");

        let expired = StoredCredential { expires_at: Some("2020-01-01T00:00:00.000Z".into()), ..second.credential.clone() };
        crate::pool::acquire::save_credential(&cx, &second.row.id, &expired, None).await.unwrap();
        let row = crate::db::accounts::get_account(&pool, &user.id, &second.row.id).await.unwrap().unwrap();
        let third = ClaudeCodeAdapter.refresh_if_needed(&cx, AcquiredAccount { row, credential: expired }).await.unwrap();
        assert_eq!(third.credential.access_token, "third");
        let ends_in = crate::db::accounts::parse_iso_ms(third.credential.refresh_expires_at.as_deref().unwrap()).unwrap()
            - crate::app::now_ms();
        assert!((86_000_000..=86_400_000).contains(&ends_in), "a day from the refresh that restated it: {ends_in}");
    }

    #[tokio::test]
    async fn refresh_if_needed_leaves_a_credential_without_a_refresh_token_alone() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let cx = test_state(pool.clone(), transport.clone());
        let account = account(&pool).await;
        let out = ClaudeCodeAdapter.refresh_if_needed(&cx, account).await.unwrap();
        assert_eq!(out.credential.access_token, "tok_test");
        assert!(transport.requests().is_empty());
    }
}
