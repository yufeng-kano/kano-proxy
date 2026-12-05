//! A model group's claude.ai connectors (docs/mcp-connectors.md): `GET /g/{slug}/mcp` lists
//! the group's MCP account's connectors, `POST|DELETE /g/{slug}/mcp/{server_id}` relays MCP
//! Streamable HTTP to Anthropic's MCP proxy with that account's own token.
//!
//! The token never leaves the server, only launch keys get in, and each call adds one to the
//! key's `mcp_connector_use` row for that connector — no method, tool name or content.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde_json::{json, Value};

use crate::db::keys::LaunchKey;
use crate::db::mcp_connector_use::{record_call, ConnectorCall};
use crate::db::model_groups::get_group_by_slug;
use crate::db::AccountRow;
use crate::extensions::ApiKeyIdentity;
use crate::http::errors::ApiError;
use crate::pool::acquire::acquire;
use crate::pool::AcquiredAccount;
use crate::providers::registry::get_adapter;
use crate::providers::ProviderId;
use crate::upstream::transport::TransportError;
use crate::upstream::{UpstreamRequest, UpstreamResponse};
use crate::AppState;

const MCP_SERVERS_URL: &str = "https://api.anthropic.com/v1/mcp_servers";
const MCP_PROXY_URL: &str = "https://mcp-proxy.anthropic.com/v1/mcp";
/// The beta Claude Code sends with the connector list.
const MCP_SERVERS_BETA: &str = "mcp-servers-2025-12-04";
/// A JSON-RPC message is small; this only bounds what one request may make the proxy hold.
pub(crate) const MAX_RELAY_BODY: usize = 4 * 1024 * 1024;
/// A tool call can take minutes before its first byte.
const RELAY_FIRST_BYTE: Duration = Duration::from_secs(600);
const LIST_FIRST_BYTE: Duration = Duration::from_secs(30);
/// Pages of the connector list read at most (1000 connectors each).
const MAX_LIST_PAGES: usize = 10;
/// Request headers relayed upstream. Never `authorization` / `x-api-key`: those are the
/// client's proxy key.
const FORWARDED_REQUEST_HEADERS: [&str; 7] = [
    "content-type",
    "accept",
    "mcp-session-id",
    "mcp-protocol-version",
    "mcp-method",
    "last-event-id",
    "x-mcp-client-session-id",
];
const FORWARDED_RESPONSE_HEADERS: [&str; 3] = ["content-type", "mcp-session-id", "cache-control"];

fn mcp_error(status: StatusCode, code: &str, message: &str) -> Response {
    let error_type = match status.as_u16() {
        403 => "permission_error",
        404 | 405 | 413 => "invalid_request_error",
        _ => "api_error",
    };
    ApiError::openai(status, message, error_type, code).into_response()
}

fn reauth_required() -> Response {
    mcp_error(
        StatusCode::BAD_GATEWAY,
        "mcp_reauth_required",
        "the group's MCP account cannot reach its claude.ai connectors: sign in to this Claude account again on the Providers page to grant connector access",
    )
}

fn transport_failure(error: &TransportError) -> Response {
    match error {
        TransportError::Timeout => {
            mcp_error(StatusCode::GATEWAY_TIMEOUT, "mcp_upstream_timeout", "the claude.ai connector did not answer in time")
        }
        _ => mcp_error(StatusCode::BAD_GATEWAY, "mcp_upstream_unavailable", "the claude.ai connector service could not be reached"),
    }
}

/// `^[A-Za-z0-9_-]{1,128}$` — what goes into the upstream path.
fn valid_server_id(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The key may use these routes only when a CLI device minted it for one `agent launch` session
/// (docs/mcp-connectors.md § Routes "Keys"). `Err` is the response.
async fn require_launch_key(state: &AppState, identity: &ApiKeyIdentity) -> Result<LaunchKey, Box<Response>> {
    match crate::db::keys::launch_key(state.pool(), &identity.api_key_id).await {
        Ok(Some(key)) => Ok(key),
        Ok(None) => Err(Box::new(mcp_error(
            StatusCode::FORBIDDEN,
            "mcp_launch_key_required",
            "claude.ai connectors are only served to the key of a running `kano-proxy agent launch` session",
        ))),
        Err(_) => Err(Box::new(crate::http::errors::internal_error())),
    }
}

/// Connector display names the list route has returned, by connector id, so a relayed call is
/// recorded under its name without asking Anthropic again (docs/mcp-connectors.md § What is
/// recorded). Bounded: cleared when full, a restart forgets it.
static SERVER_NAMES: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
const MAX_SERVER_NAMES: usize = 4096;

fn remember_server_name(id: &str, name: &str) {
    let Ok(mut names) = SERVER_NAMES.lock() else { return };
    if names.len() >= MAX_SERVER_NAMES && !names.contains_key(id) {
        names.clear();
    }
    names.insert(id.to_string(), name.to_string());
}

fn server_name(id: &str) -> Option<String> {
    SERVER_NAMES.lock().ok()?.get(id).cloned()
}

/// One relayed call on the key's row for this connector. Best-effort and off the request path:
/// the relayed answer never waits for, or fails with, the write.
fn record(state: &AppState, identity: &ApiKeyIdentity, key: LaunchKey, account: (String, Option<String>), server_id: &str, failed: bool) {
    let pool = state.pool().clone();
    let user_id = identity.user_id.clone();
    let api_key_id = identity.api_key_id.clone();
    let server_id = server_id.to_string();
    let server_name = server_name(&server_id);
    tokio::spawn(async move {
        let call = ConnectorCall {
            user_id: &user_id,
            api_key_id: &api_key_id,
            api_key_name: &key.name,
            device_id: key.device_id.as_deref(),
            device_name: key.device_name.as_deref(),
            account_id: &account.0,
            account_label: account.1.as_deref(),
            server_id: &server_id,
            server_name: server_name.as_deref(),
            failed,
        };
        if let Err(error) = record_call(&pool, &call).await {
            tracing::warn!(server_id = %server_id, error = %error, "mcp connector use not recorded");
        }
    });
}

/// The group behind the slug and its MCP account, both scoped to the key's owner. `Ok(None)`
/// account = the group has none (or it no longer resolves).
async fn group_account(state: &AppState, identity: &ApiKeyIdentity, slug: &str) -> Result<Option<AccountRow>, Box<Response>> {
    let group = match get_group_by_slug(state.pool(), &identity.user_id, slug).await {
        Ok(Some(group)) => group,
        Ok(None) => {
            return Err(Box::new(mcp_error(StatusCode::NOT_FOUND, "not_found", &format!("unknown group endpoint \"{slug}\""))))
        }
        Err(_) => return Err(Box::new(crate::http::errors::internal_error())),
    };
    let Some(account_id) = group.mcp_account_id.as_deref() else { return Ok(None) };
    // The owner check again at read time: the column cannot name another user's row through
    // the API, and a read never widens what it names.
    super::model_groups::own_claude_account(state, &group.user_id, account_id)
        .await
        .map_err(|_| Box::new(crate::http::errors::internal_error()))
}

/// The account's credential, refreshed through the normal single-flight refresh when due.
async fn fresh_credential(state: &AppState, row: AccountRow) -> Result<AcquiredAccount, Box<Response>> {
    let account = acquire(state, row).map_err(|_| Box::new(reauth_required()))?;
    get_adapter(ProviderId::ClaudeCode)
        .refresh_if_needed(state, account)
        .await
        .map_err(|_| Box::new(mcp_error(StatusCode::BAD_GATEWAY, "mcp_upstream_unavailable", "the account's sign-in could not be refreshed")))
}

fn label(row: &AccountRow) -> Option<String> {
    row.custom_label.clone().or_else(|| row.label.clone())
}

/// `GET /g/{slug}/mcp`
pub(crate) async fn list(
    State(state): State<AppState>,
    Extension(identity): Extension<ApiKeyIdentity>,
    Path(slug): Path<String>,
) -> Response {
    if let Err(response) = require_launch_key(&state, &identity).await {
        return *response;
    }
    let row = match group_account(&state, &identity, &slug).await {
        Ok(Some(row)) => row,
        Ok(None) => return Json(json!({ "account": null, "servers": [] })).into_response(),
        Err(response) => return *response,
    };
    let account_json = json!({ "id": row.id, "label": label(&row) });
    let account_id_for_log = row.id.clone();
    let account = match fresh_credential(&state, row).await {
        Ok(account) => account,
        Err(response) => return *response,
    };

    let mut servers = Vec::new();
    let mut page: Option<String> = None;
    for _ in 0..MAX_LIST_PAGES {
        let url = match &page {
            None => format!("{MCP_SERVERS_URL}?limit=1000"),
            Some(token) => format!("{MCP_SERVERS_URL}?limit=1000&page={}", urlencoding_component(token)),
        };
        let request = UpstreamRequest::get(url)
            .header("authorization", &format!("Bearer {}", account.credential.access_token))
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-beta", MCP_SERVERS_BETA)
            .header("user-agent", crate::providers::claude_code::FALLBACK_USER_AGENT)
            .timeout(LIST_FIRST_BYTE);
        let response = match state.transport().send(request).await {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(account_id = %account_id_for_log, error = %error, "mcp connector list unreachable");
                return transport_failure(&error);
            }
        };
        let status = response.status;
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            tracing::warn!(account_id = %account_id_for_log, status = status.as_u16(), "mcp connector list refused");
            return reauth_required();
        }
        if !status.is_success() {
            tracing::warn!(account_id = %account_id_for_log, status = status.as_u16(), "mcp connector list failed");
            return mcp_error(StatusCode::BAD_GATEWAY, "mcp_upstream_unavailable", &format!("the connector list answered {}", status.as_u16()));
        }
        let Ok(body) = response.json_value().await else {
            return mcp_error(StatusCode::BAD_GATEWAY, "mcp_upstream_unavailable", "the connector list was unreadable");
        };
        servers.extend(body.get("data").and_then(Value::as_array).into_iter().flatten().filter_map(|entry| {
            let id = entry.get("id").and_then(Value::as_str).filter(|id| valid_server_id(id))?;
            let name = entry.get("display_name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).unwrap_or(id);
            remember_server_name(id, name);
            Some(json!({ "id": id, "name": name }))
        }));
        page = body.get("next_page").and_then(Value::as_str).filter(|p| !p.is_empty()).map(str::to_string);
        if page.is_none() {
            break;
        }
    }
    Json(json!({ "account": account_json, "servers": servers })).into_response()
}

/// Percent-encodes a page token for a query string (RFC 3986 unreserved bytes stay).
fn urlencoding_component(raw: &str) -> String {
    raw.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// `GET|POST|DELETE /g/{slug}/mcp/{server_id}`
pub(crate) async fn relay(
    State(state): State<AppState>,
    Extension(identity): Extension<ApiKeyIdentity>,
    Path((slug, server_id)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let key = match require_launch_key(&state, &identity).await {
        Ok(key) => key,
        Err(response) => return *response,
    };
    if !valid_server_id(&server_id) {
        return mcp_error(StatusCode::NOT_FOUND, "not_found", "unknown connector");
    }
    if method != Method::POST && method != Method::DELETE {
        // No standalone notification stream: Claude Code turns it off for claude.ai connectors
        // itself, and the spec lets a server answer 405.
        let mut response = mcp_error(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed", "this connector takes POST and DELETE");
        response.headers_mut().insert(header::ALLOW, HeaderValue::from_static("POST, DELETE"));
        return response;
    }
    let row = match group_account(&state, &identity, &slug).await {
        Ok(Some(row)) => row,
        Ok(None) => return mcp_error(StatusCode::NOT_FOUND, "mcp_not_configured", "this group has no MCP account"),
        Err(response) => return *response,
    };
    let Ok(body) = axum::body::to_bytes(body, MAX_RELAY_BODY).await else {
        return mcp_error(StatusCode::PAYLOAD_TOO_LARGE, "request_too_large", "an MCP request body is limited to 4 MiB");
    };
    let account_id = row.id.clone();
    let account_label = label(&row);
    let response = relay_with(&state, &identity, row, &method, &server_id, &headers, body).await;
    // A DELETE only ends the MCP session; what is counted is the calls.
    if method == Method::POST {
        let failed = !response.status().is_success();
        record(&state, &identity, key, (account_id, account_label), &server_id, failed);
    }
    response
}

async fn relay_with(
    state: &AppState,
    identity: &ApiKeyIdentity,
    row: AccountRow,
    method: &Method,
    server_id: &str,
    headers: &HeaderMap,
    body: Bytes,
) -> Response {
    let account_id = row.id.clone();
    let account = match fresh_credential(state, row).await {
        Ok(account) => account,
        Err(response) => return *response,
    };

    let request = relay_request(method, server_id, headers, &identity.api_key_id, &account.credential.access_token, body);
    let response = match state.transport().send(request).await {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(account_id = %account_id, server_id = %server_id, error = %error, "mcp relay unreachable");
            return transport_failure(&error);
        }
    };
    if response.status == StatusCode::UNAUTHORIZED || response.status == StatusCode::FORBIDDEN {
        // Never a 401 to an HTTP MCP client: it would start OAuth against the proxy.
        tracing::warn!(account_id = %account_id, server_id = %server_id, status = response.status.as_u16(), "mcp relay refused");
        return reauth_required();
    }
    if !response.status.is_success() {
        tracing::warn!(account_id = %account_id, server_id = %server_id, status = response.status.as_u16(), "mcp relay failed");
    }
    relayed_response(response)
}

/// Anthropic's MCP proxy requires `x-mcp-client-session-id`, which Claude Code sends only to
/// its own claude.ai transport. Stand-in when the client sends none: UUID-shaped, derived from
/// the key so one launch keeps one id, and never the key id itself.
fn client_session_id(api_key_id: &str) -> String {
    use sha2::Digest;
    let hex = hex::encode(sha2::Sha256::digest(format!("kano-proxy mcp client session\0{api_key_id}")));
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

fn relay_request(
    method: &Method,
    server_id: &str,
    headers: &HeaderMap,
    api_key_id: &str,
    access_token: &str,
    body: Bytes,
) -> UpstreamRequest {
    let url = format!("{MCP_PROXY_URL}/{server_id}");
    let mut request = if *method == Method::DELETE { UpstreamRequest::delete(url) } else { UpstreamRequest::post(url) };
    for name in FORWARDED_REQUEST_HEADERS {
        if let Some(value) = headers.get(name) {
            request.headers.insert(name, value.clone());
        }
    }
    if !request.headers.contains_key("x-mcp-client-session-id") {
        request = request.header("x-mcp-client-session-id", &client_session_id(api_key_id));
    }
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.trim().is_empty())
        .unwrap_or(crate::providers::claude_code::FALLBACK_USER_AGENT);
    request = request
        .header("user-agent", user_agent)
        .header("authorization", &format!("Bearer {access_token}"))
        .timeout(RELAY_FIRST_BYTE);
    if !body.is_empty() {
        request = request.body(body);
    }
    request
}

/// Status and body pass through, the body streamed as it arrives; only the MCP headers stay.
fn relayed_response(upstream: UpstreamResponse) -> Response {
    let mut response = Response::new(Body::from_stream(upstream.body));
    *response.status_mut() = upstream.status;
    for name in FORWARDED_RESPONSE_HEADERS {
        if let Some(value) = upstream.headers.get(name) {
            response.headers_mut().insert(name, value.clone());
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use bytes::Bytes;
    use futures::StreamExt;
    use serde_json::{json, Value};
    use tower::ServiceExt;

    use super::super::resolve_request::test_support::{body_json, fixture, Fixture};
    use super::valid_server_id;
    use crate::db::model_groups::set_group_mcp_account;
    use crate::db::test_support::{insert_account, insert_user, skip_without_db};
    use crate::pool::StoredCredential;
    use crate::upstream::transport::TransportError;
    use crate::upstream::UpstreamResponse;

    /// A launch key a device minted for the fixture's user.
    async fn device_key(f: &Fixture) -> String {
        let device = crate::db::cli::insert_cli_device(f.state.pool(), &f.user.id, "my-mac", "hash").await.unwrap();
        crate::db::keys::create_launch_key(f.state.pool(), &f.user.id, &device.id, "claude-code-launch@my-mac").await.unwrap().plaintext
    }

    /// The user's connector-use rows once the relay's off-path write landed.
    async fn use_rows(f: &Fixture, expected: usize) -> Vec<crate::db::mcp_connector_use::ConnectorUse> {
        for _ in 0..100 {
            let rows = crate::db::mcp_connector_use::list_for_user(f.state.pool(), &f.user.id, 200).await.unwrap();
            if rows.iter().map(|r| r.calls as usize).sum::<usize>() >= expected {
                return rows;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        crate::db::mcp_connector_use::list_for_user(f.state.pool(), &f.user.id, 200).await.unwrap()
    }

    async fn claude_account(f: &Fixture, user_id: &str, token: &str) -> String {
        let credential = StoredCredential { access_token: token.into(), ..Default::default() };
        insert_account(f.state.pool(), user_id, "claude-code", &credential).await.id
    }

    /// A `claude-code` group with `account` as its MCP account.
    async fn group_with_account(f: &Fixture, account: Option<&str>) {
        f.group("claude-code", "opus", &["claude-code/claude-opus-5"]).await;
        let group = crate::db::model_groups::get_group_by_slug(f.state.pool(), &f.user.id, "claude-code").await.unwrap().unwrap();
        set_group_mcp_account(f.state.pool(), &group.id, account).await.unwrap();
    }

    fn request(method: &str, path: &str, key: &str, body: Option<Value>) -> Request<Body> {
        let builder = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {key}"))
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", "sess-1");
        match body {
            Some(body) => builder.header("content-type", "application/json").body(Body::from(body.to_string())).unwrap(),
            None => builder.body(Body::empty()).unwrap(),
        }
    }

    #[test]
    fn server_ids_that_could_leave_the_upstream_path_are_refused() {
        assert!(valid_server_id("mcpsrv_01AbC-x_9"));
        for bad in ["", "../v1/messages", "a/b", "a?b", "a%2Fb", "a b", &"x".repeat(129)] {
            assert!(!valid_server_id(bad), "{bad:?}");
        }
    }

    /// A key made on the Access page — one that may sit in any third-party tool — and an
    /// `agent setup` key, which lives on in the agent's config file, never reach the owner's
    /// connectors, on either route; nothing goes upstream and nothing is recorded.
    #[tokio::test]
    async fn only_a_launch_key_may_list_or_call_connectors() {
        let Some(f) = fixture().await else { return skip_without_db() };
        let account = claude_account(&f, &f.user.id, "tok-own").await;
        group_with_account(&f, Some(&account)).await;
        let device = crate::db::cli::insert_cli_device(f.state.pool(), &f.user.id, "my-mac", "hash").await.unwrap();
        let setup_key = crate::db::keys::create_key_for_device(f.state.pool(), &f.user.id, Some(&device.id), "claude-code-launch@my-mac", None)
            .await
            .unwrap()
            .plaintext;

        for key in [&f.key, &setup_key] {
            for (method, path) in [("GET", "/g/claude-code/mcp"), ("POST", "/g/claude-code/mcp/mcpsrv_1")] {
                let response = f.router().oneshot(request(method, path, key, Some(json!({})))).await.unwrap();
                assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
                assert_eq!(body_json(response).await["error"]["code"], "mcp_launch_key_required", "{path}");
            }
        }
        assert!(f.mock.requests().is_empty());
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(use_rows(&f, 0).await.is_empty());
    }

    /// One row per key and connector counts every relayed POST and the failed ones, under the
    /// name the list returned, and stays readable after the session's key and then its device
    /// are gone — which is when it is wanted.
    #[tokio::test]
    async fn connector_use_is_counted_per_key_and_outlives_the_key_and_its_device() {
        let Some(f) = fixture().await else { return skip_without_db() };
        let device = crate::db::cli::insert_cli_device(f.state.pool(), &f.user.id, "my-mac", "hash").await.unwrap();
        let launch = crate::db::keys::create_launch_key(f.state.pool(), &f.user.id, &device.id, "claude-code-launch@my-mac").await.unwrap();
        let account = claude_account(&f, &f.user.id, "tok-own").await;
        group_with_account(&f, Some(&account)).await;
        f.mock.respond_json(StatusCode::OK, json!({ "data": [{ "id": "mcpsrv_gmail", "display_name": "Gmail" }], "next_page": null }));
        f.mock.respond_json(StatusCode::OK, json!({ "jsonrpc": "2.0", "id": 0, "result": {} }));
        f.mock.respond_json(StatusCode::OK, json!({ "jsonrpc": "2.0", "id": 1, "result": {} }));
        f.mock.respond_json(StatusCode::BAD_REQUEST, json!({ "error": { "message": "bad" } }));
        f.mock.respond_json(StatusCode::OK, json!({ "jsonrpc": "2.0", "id": 2, "result": {} }));

        let key = &launch.plaintext;
        assert_eq!(f.router().oneshot(request("GET", "/g/claude-code/mcp", key, None)).await.unwrap().status(), StatusCode::OK);
        for _ in 0..2 {
            f.router().oneshot(request("POST", "/g/claude-code/mcp/mcpsrv_gmail", key, Some(json!({})))).await.unwrap();
        }
        f.router().oneshot(request("POST", "/g/claude-code/mcp/mcpsrv_drive", key, Some(json!({})))).await.unwrap();
        // Ending the MCP session is not a call.
        f.router().oneshot(request("DELETE", "/g/claude-code/mcp/mcpsrv_gmail", key, None)).await.unwrap();

        let rows = use_rows(&f, 3).await;
        let gmail = rows.iter().find(|r| r.server_id == "mcpsrv_gmail").expect("gmail row");
        let drive = rows.iter().find(|r| r.server_id == "mcpsrv_drive").expect("drive row");
        assert_eq!((gmail.calls, gmail.failures, gmail.server_name.as_deref()), (2, 0, Some("Gmail")));
        assert_eq!((drive.calls, drive.failures, drive.server_name.as_deref()), (1, 1, None), "never listed: recorded by id");
        assert_eq!((gmail.api_key_name.as_str(), gmail.device_name.as_deref(), gmail.key_live), ("claude-code-launch@my-mac", Some("my-mac"), true));

        assert!(crate::db::keys::delete_key(f.state.pool(), &f.user.id, &launch.row.id).await.unwrap());
        let after_key = crate::db::mcp_connector_use::list_for_user(f.state.pool(), &f.user.id, 200).await.unwrap();
        assert_eq!(after_key.len(), 2, "the session's key is gone, its record is not");
        assert!(after_key.iter().all(|r| !r.key_live));
        sqlx::query("DELETE FROM cli_devices WHERE id = $1").bind(&device.id).execute(f.state.pool()).await.unwrap();
        let after_device = crate::db::mcp_connector_use::list_for_user(f.state.pool(), &f.user.id, 200).await.unwrap();
        assert_eq!(after_device, after_key, "revoking the device keeps it too, names and all");
    }

    /// No MCP account is an empty list, not an error, so a launch simply adds nothing.
    #[tokio::test]
    async fn a_group_without_an_mcp_account_lists_nothing() {
        let Some(f) = fixture().await else { return skip_without_db() };
        let key = device_key(&f).await;
        group_with_account(&f, None).await;
        let response = f.router().oneshot(request("GET", "/g/claude-code/mcp", &key, None)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await, json!({ "account": null, "servers": [] }));

        let response = f.router().oneshot(request("POST", "/g/claude-code/mcp/mcpsrv_1", &key, Some(json!({})))).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(f.mock.requests().is_empty());
    }

    /// The list reads every page with the account's own token and answers id + name only.
    #[tokio::test]
    async fn the_list_follows_pages_with_the_accounts_token() {
        let Some(f) = fixture().await else { return skip_without_db() };
        let key = device_key(&f).await;
        let account = claude_account(&f, &f.user.id, "tok-own").await;
        group_with_account(&f, Some(&account)).await;
        f.mock.respond_json(
            StatusCode::OK,
            json!({ "data": [{ "id": "mcpsrv_a", "display_name": "Gmail", "url": "https://gmail.example" }, { "id": "../evil", "display_name": "x" }], "next_page": "p 2" }),
        );
        f.mock.respond_json(StatusCode::OK, json!({ "data": [{ "id": "mcpsrv_b", "display_name": "Google Drive" }], "next_page": null }));

        let response = f.router().oneshot(request("GET", "/g/claude-code/mcp", &key, None)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert_eq!(body["account"]["id"], account.as_str());
        assert_eq!(
            body["servers"],
            json!([{ "id": "mcpsrv_a", "name": "Gmail" }, { "id": "mcpsrv_b", "name": "Google Drive" }]),
            "an id that could leave the upstream path is dropped"
        );

        let sent = f.mock.requests();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].url, "https://api.anthropic.com/v1/mcp_servers?limit=1000");
        assert_eq!(sent[1].url, "https://api.anthropic.com/v1/mcp_servers?limit=1000&page=p%202");
        for s in &sent {
            assert_eq!(s.header("authorization"), Some("Bearer tok-own"));
            assert_eq!(s.header("anthropic-beta"), Some("mcp-servers-2025-12-04"));
        }
    }

    /// An account without connector access is never a 401 to the client (an HTTP MCP client would
    /// start OAuth against the proxy): it is `mcp_reauth_required`, on both routes.
    #[tokio::test]
    async fn an_upstream_refusal_asks_for_a_new_sign_in_instead_of_a_401() {
        let Some(f) = fixture().await else { return skip_without_db() };
        let key = device_key(&f).await;
        let account = claude_account(&f, &f.user.id, "tok-old-scope").await;
        group_with_account(&f, Some(&account)).await;
        f.mock.respond_json(StatusCode::FORBIDDEN, json!({ "error": { "type": "permission_error" } }));
        f.mock.respond_json(StatusCode::UNAUTHORIZED, json!({ "error": { "type": "authentication_error" } }));

        for (method, path) in [("GET", "/g/claude-code/mcp"), ("POST", "/g/claude-code/mcp/mcpsrv_a")] {
            let response = f.router().oneshot(request(method, path, &key, Some(json!({ "jsonrpc": "2.0" })))).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_GATEWAY, "{path}");
            assert_eq!(body_json(response).await["error"]["code"], "mcp_reauth_required", "{path}");
        }
    }

    /// The relay sends the account's token and the MCP headers — never the client's key — and
    /// passes the status, the session header and the SSE body straight back.
    #[tokio::test]
    async fn the_relay_swaps_the_key_for_the_accounts_token_and_streams_the_answer() {
        let Some(f) = fixture().await else { return skip_without_db() };
        let key = device_key(&f).await;
        let account = claude_account(&f, &f.user.id, "tok-own").await;
        group_with_account(&f, Some(&account)).await;
        f.mock.expect(|_| {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert("content-type", "text/event-stream".parse().unwrap());
            headers.insert("mcp-session-id", "sess-2".parse().unwrap());
            headers.insert("set-cookie", "upstream=1".parse().unwrap());
            let chunks = futures::stream::iter([
                Ok::<_, std::io::Error>(Bytes::from_static(b"event: message\n")),
                Ok(Bytes::from_static(b"data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n\n")),
            ]);
            Ok(UpstreamResponse::new(StatusCode::OK, headers, Box::pin(chunks)))
        });

        let rpc = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let response = f.router().oneshot(request("POST", "/g/claude-code/mcp/mcpsrv_a", &key, Some(rpc.clone()))).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(response.headers()["mcp-session-id"], "sess-2");
        assert!(response.headers().get("set-cookie").is_none(), "only the MCP headers come back");
        let mut stream = response.into_body().into_data_stream();
        let mut text = Vec::new();
        while let Some(chunk) = stream.next().await {
            text.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(String::from_utf8(text).unwrap(), "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n\n");

        let sent = f.mock.requests();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].url, "https://mcp-proxy.anthropic.com/v1/mcp/mcpsrv_a");
        assert_eq!(sent[0].header("authorization"), Some("Bearer tok-own"));
        assert!(!sent[0].headers.values().any(|v| v.to_str().is_ok_and(|v| v.contains(&key))), "the proxy key never travels");
        assert_eq!(sent[0].header("mcp-session-id"), Some("sess-1"));
        assert_eq!(sent[0].header("accept"), Some("application/json, text/event-stream"));
        assert_eq!(sent[0].json(), rpc);
    }

    /// Anthropic's MCP proxy answers 400 without `x-mcp-client-session-id`, which Claude Code
    /// does not send to a `--mcp-config` server: the relay fills in one id per key — the same on
    /// every call of a launch, another for another launch, never the key id — and keeps the
    /// client's own when it sends one.
    #[tokio::test]
    async fn every_relayed_call_carries_one_client_session_id_per_key() {
        let Some(f) = fixture().await else { return skip_without_db() };
        let key = device_key(&f).await;
        let device = crate::db::cli::insert_cli_device(f.state.pool(), &f.user.id, "my-laptop", "hash-2").await.unwrap();
        let other = crate::db::keys::create_launch_key(f.state.pool(), &f.user.id, &device.id, "claude-code-launch@my-laptop").await.unwrap();
        let account = claude_account(&f, &f.user.id, "tok-own").await;
        group_with_account(&f, Some(&account)).await;
        for _ in 0..4 {
            f.mock.respond_json(StatusCode::OK, json!({ "jsonrpc": "2.0", "id": 1, "result": {} }));
        }

        let rpc = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" });
        for k in [&key, &key, &other.plaintext] {
            let response = f.router().oneshot(request("POST", "/g/claude-code/mcp/mcpsrv_a", k, Some(rpc.clone()))).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
        let mut own = request("POST", "/g/claude-code/mcp/mcpsrv_a", &key, Some(rpc.clone()));
        own.headers_mut().insert("x-mcp-client-session-id", "client-chosen".parse().unwrap());
        assert_eq!(f.router().oneshot(own).await.unwrap().status(), StatusCode::OK);

        let ids: Vec<String> =
            f.mock.requests().iter().map(|r| r.header("x-mcp-client-session-id").expect("always sent").to_owned()).collect();
        assert_eq!(ids[0], ids[1], "one launch keeps one id");
        assert_ne!(ids[0], ids[2], "another key gets another id");
        assert_eq!(ids[3], "client-chosen", "the client's own id is kept");
        let keys = crate::db::keys::list_keys(f.state.pool(), &f.user.id).await.unwrap();
        for id in &ids[..3] {
            assert_eq!(id.len(), 36, "UUID-shaped: {id}");
            assert!(!keys.iter().any(|k| id.contains(&k.id)), "the key id never travels");
        }
    }

    /// An expired MCP session's 404 reaches the client as a 404 — the signal to initialize again.
    #[tokio::test]
    async fn an_upstream_404_stays_a_404() {
        let Some(f) = fixture().await else { return skip_without_db() };
        let key = device_key(&f).await;
        let account = claude_account(&f, &f.user.id, "tok-own").await;
        group_with_account(&f, Some(&account)).await;
        f.mock.respond_json(StatusCode::NOT_FOUND, json!({ "error": "session not found" }));
        let response = f.router().oneshot(request("DELETE", "/g/claude-code/mcp/mcpsrv_a", &key, None)).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(f.mock.requests()[0].method, axum::http::Method::DELETE);
    }

    /// No standalone stream, and a slow upstream is a 504, not a hang or a 401.
    #[tokio::test]
    async fn get_is_405_and_a_timeout_is_504() {
        let Some(f) = fixture().await else { return skip_without_db() };
        let key = device_key(&f).await;
        let account = claude_account(&f, &f.user.id, "tok-own").await;
        group_with_account(&f, Some(&account)).await;

        let response = f.router().oneshot(request("GET", "/g/claude-code/mcp/mcpsrv_a", &key, None)).await.unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(response.headers()["allow"], "POST, DELETE");

        f.mock.expect(|_| Err(TransportError::Timeout));
        let response = f.router().oneshot(request("POST", "/g/claude-code/mcp/mcpsrv_a", &key, Some(json!({})))).await.unwrap();
        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
    }

    /// An oversized body is refused before any upstream call.
    #[tokio::test]
    async fn an_oversized_body_is_413() {
        let Some(f) = fixture().await else { return skip_without_db() };
        let key = device_key(&f).await;
        let account = claude_account(&f, &f.user.id, "tok-own").await;
        group_with_account(&f, Some(&account)).await;
        let big = vec![b'x'; super::MAX_RELAY_BODY + 1];
        let req = Request::builder()
            .method("POST")
            .uri("/g/claude-code/mcp/mcpsrv_a")
            .header("authorization", format!("Bearer {key}"))
            .body(Body::from(big))
            .unwrap();
        let response = f.router().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert!(f.mock.requests().is_empty());
    }

    /// The stored id is checked against the group's owner on every read: a row that is not the
    /// owner's own `claude-code` account (here another user's, written behind the API's back)
    /// is no account at all.
    #[tokio::test]
    async fn another_users_account_is_never_used_even_if_stored() {
        let Some(f) = fixture().await else { return skip_without_db() };
        let key = device_key(&f).await;
        let other = insert_user(f.state.pool(), "neighbour@example.com").await;
        let theirs = claude_account(&f, &other.id, "tok-theirs").await;
        group_with_account(&f, Some(&theirs)).await;

        let response = f.router().oneshot(request("GET", "/g/claude-code/mcp", &key, None)).await.unwrap();
        assert_eq!(body_json(response).await, json!({ "account": null, "servers": [] }));
        let response = f.router().oneshot(request("POST", "/g/claude-code/mcp/mcpsrv_a", &key, Some(json!({})))).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(f.mock.requests().is_empty());
    }
}
