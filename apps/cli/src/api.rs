//! HTTP client for the /cli/v1 surface (docs/cli.md § Server routes) plus
//! the local target probes and the group-endpoint catalog read `agent setup`
//! verifies with. Never logs tokens, keys or bodies.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::state::{State, StateFile};

#[derive(Debug, Deserialize)]
pub struct LoginStart {
    pub request_id: String,
    pub verify_url: String,
}

/// The first token pair's access token is not read: commands mint their own through the
/// rotation path, which also exercises persist-before-use.
#[derive(Debug, Deserialize)]
pub struct LoginComplete {
    pub device_id: String,
    pub refresh_token: String,
}

#[derive(Debug, Deserialize)]
struct TokenPair {
    refresh_token: String,
    access_token: String,
}

#[derive(Debug, Deserialize)]
pub struct ProviderItem {
    pub id: String,
    pub slug: String,
    pub format: String,
    pub connected: bool,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub models_updated_at: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreatedProvider {
    pub id: String,
    pub slug: String,
}

/// One row of `GET /cli/v1/models` — the user's live catalog (docs/cli.md § Server routes).
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct CatalogModel {
    pub id: String,
    pub provider: String,
    pub upstream: String,
}

/// `GET /cli/v1/models`: the live catalog, and why a provider lists nothing.
#[derive(Debug, Deserialize)]
pub struct Catalog {
    #[serde(default, rename = "data")]
    pub models: Vec<CatalogModel>,
    /// Missing from a server older than the field.
    #[serde(default)]
    pub providers: Vec<ProviderStatus>,
}

#[derive(Debug, Deserialize)]
pub struct ProviderStatus {
    pub provider: String,
    /// Why its model list could not be read; `None` when it could.
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreatedKey {
    pub id: String,
    pub name: String,
    /// The plaintext, exactly once. Written into the agent's config and dropped.
    pub key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GroupTarget {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GroupModel {
    pub name: String,
    pub targets: Vec<GroupTarget>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Group {
    pub id: String,
    pub slug: String,
    #[serde(default)]
    pub models: Vec<GroupModel>,
    /// `None`: a server that predates launch settings.
    #[serde(default)]
    pub launch: Option<LaunchSettings>,
}

/// What `agent launch claude-code` does without flags (docs/cli.md § Command surface).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchSettings {
    pub chrome: bool,
    pub remote_control: bool,
    pub separate_model: bool,
}

impl LaunchSettings {
    /// What the server gives a new group.
    pub const DEFAULT: Self = Self { chrome: true, remote_control: true, separate_model: false };
    /// A launch before there were settings.
    pub const OFF: Self = Self { chrome: false, remote_control: false, separate_model: false };
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("kano-proxy-cli/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("reqwest client builds")
}

/// A non-2xx answer from the server, with the `error` its JSON body carried, if any.
#[derive(Debug)]
pub struct ServerAnswer {
    status: reqwest::StatusCode,
    error: Option<String>,
}

impl std::fmt::Display for ServerAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.error {
            Some(error) => write!(f, "server said ({}): {error}", self.status),
            None => write!(f, "server answered {}", self.status),
        }
    }
}

impl std::error::Error for ServerAnswer {}

fn api_error(status: reqwest::StatusCode, body: &str) -> anyhow::Error {
    #[derive(Deserialize)]
    struct Err1 {
        error: String,
    }
    let error = serde_json::from_str::<Err1>(body).ok().map(|e| e.error);
    anyhow::Error::new(ServerAnswer { status, error })
}

async fn post_json<T: for<'de> Deserialize<'de>>(
    url: &str,
    body: serde_json::Value,
    bearer: Option<&str>,
) -> Result<T> {
    let mut req = client().post(url).json(&body);
    if let Some(token) = bearer {
        req = req.bearer_auth(token);
    }
    send_json(req, url).await
}

/// Send and return the body of a 2xx answer; any other status becomes the server's error.
async fn send_text(req: reqwest::RequestBuilder, url: &str) -> Result<String> {
    let res = req.send().await.with_context(|| format!("cannot reach {url}"))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(api_error(status, &text));
    }
    Ok(text)
}

async fn send_json<T: for<'de> Deserialize<'de>>(req: reqwest::RequestBuilder, url: &str) -> Result<T> {
    let text = send_text(req, url).await?;
    serde_json::from_str(&text).with_context(|| format!("unexpected response from {url}"))
}

/// `DELETE` that reports the `gone` status as `Ok(false)` — "already gone" is a success for
/// the callers that pass one (a key revoked from the web UI, a group deleted there).
async fn delete(url: &str, access_token: &str, gone: Option<reqwest::StatusCode>) -> Result<bool> {
    let res = client().delete(url).bearer_auth(access_token).send().await.with_context(|| format!("cannot reach {url}"))?;
    let status = res.status();
    if Some(status) == gone {
        return Ok(false);
    }
    if !status.is_success() {
        let text = res.text().await.unwrap_or_default();
        return Err(api_error(status, &text));
    }
    Ok(true)
}

pub async fn login_start(base_url: &str, device_name: &str) -> Result<LoginStart> {
    post_json(
        &format!("{base_url}/cli/v1/login/start"),
        json!({ "device_name": device_name }),
        None,
    )
    .await
}

pub async fn login_complete(base_url: &str, request_id: &str, code: &str) -> Result<LoginComplete> {
    post_json(
        &format!("{base_url}/cli/v1/login/complete"),
        json!({ "request_id": request_id, "code": code }),
        None,
    )
    .await
}

/// Bounded well under the 30s stale-lock threshold in state.rs: a refresh
/// that outlived the lock could see a sibling break it, read the old token,
/// and trip the server's reuse-as-theft revocation.
async fn rotate_token(base_url: &str, refresh_token: &str) -> Result<TokenPair> {
    let url = format!("{base_url}/cli/v1/token");
    let req = client().post(&url).timeout(std::time::Duration::from_secs(20)).json(&json!({ "refresh_token": refresh_token }));
    send_json(req, &url).await
}

/// Rotate the refresh token and return a fresh access token.
///
/// The order is the contract (docs/cli.md § Device auth): take the lock,
/// re-read the state (a sibling process may have rotated first), call the
/// server, persist the new refresh token, and only then hand out the access
/// token. HTTP 401 means the device is revoked or unregistered — callers exit
/// with a message to run `kano-proxy login` again rather than retrying.
pub async fn fresh_access_token(file: &StateFile) -> Result<String> {
    let _lock = file.acquire_lock()?;
    let mut state = file.load()?;
    let refresh = state
        .refresh_token
        .clone()
        .context("this device is not signed in — run `kano-proxy login` first")?;
    let base = state.base_url.clone();
    let pair = rotate_token(&base, &refresh).await.map_err(|e| {
        if is_auth_rejection(&e) {
            e.context("this device was revoked or signed out on the server — run `kano-proxy login` again")
        } else {
            e
        }
    })?;
    state.refresh_token = Some(pair.refresh_token);
    file.save(&state)
        .context("could not persist the rotated refresh token — refusing to continue")?;
    Ok(pair.access_token)
}

pub async fn list_providers(base_url: &str, access_token: &str) -> Result<Vec<ProviderItem>> {
    #[derive(Deserialize)]
    struct Wrapper {
        providers: Vec<ProviderItem>,
    }
    let url = format!("{base_url}/cli/v1/providers");
    let text = send_text(client().get(&url).bearer_auth(access_token), &url).await?;
    let w: Wrapper = serde_json::from_str(&text).context("unexpected providers response")?;
    Ok(w.providers)
}

pub async fn create_provider(
    base_url: &str,
    access_token: &str,
    slug: &str,
    format: &str,
    expose: &[String],
    initial_models: &[String],
) -> Result<CreatedProvider> {
    let mut body = json!({ "slug": slug, "format": format });
    if !expose.is_empty() {
        body["expose"] = json!(expose);
    }
    if !initial_models.is_empty() {
        body["initial_models"] = json!(initial_models);
    }
    post_json(&format!("{base_url}/cli/v1/providers"), body, Some(access_token)).await
}

pub async fn delete_provider(base_url: &str, access_token: &str, id: &str) -> Result<()> {
    delete(&format!("{base_url}/cli/v1/providers/{id}"), access_token, None).await.map(drop)
}

/// `DELETE /cli/v1/device` — the device revokes itself (`kano-proxy logout`). A 401 means
/// the server already forgot it (revoked from the web UI): `Ok(false)`, nothing to do.
pub async fn delete_device(base_url: &str, access_token: &str) -> Result<bool> {
    delete(&format!("{base_url}/cli/v1/device"), access_token, Some(reqwest::StatusCode::UNAUTHORIZED)).await
}

/// `GET /cli/v1/models` — what `agent setup` picks from. Live, never invented.
pub async fn list_models(base_url: &str, access_token: &str) -> Result<Catalog> {
    let url = format!("{base_url}/cli/v1/models");
    send_json(client().get(&url).bearer_auth(access_token), &url).await
}

pub async fn create_key(base_url: &str, access_token: &str, name: &str) -> Result<CreatedKey> {
    post_json(&format!("{base_url}/cli/v1/keys"), json!({ "name": name }), Some(access_token)).await
}

/// Mint the key of one `agent launch` session: marked `launch`, the only kind the claude.ai
/// connector routes accept (docs/mcp-connectors.md § Routes). A server older than the flag
/// ignores it and mints an ordinary device key.
pub async fn create_launch_key(base_url: &str, access_token: &str, name: &str) -> Result<CreatedKey> {
    post_json(&format!("{base_url}/cli/v1/keys"), json!({ "name": name, "launch": true }), Some(access_token)).await
}

/// Revoke a key this device minted. `Ok(false)` when it was already gone.
pub async fn delete_key(base_url: &str, access_token: &str, id: &str) -> Result<bool> {
    delete(&format!("{base_url}/cli/v1/keys/{id}"), access_token, Some(reqwest::StatusCode::NOT_FOUND)).await
}

pub async fn list_groups(base_url: &str, access_token: &str) -> Result<Vec<Group>> {
    #[derive(Deserialize)]
    struct Wrapper {
        #[serde(default)]
        groups: Vec<Group>,
    }
    let url = format!("{base_url}/cli/v1/model-groups");
    let w: Wrapper = send_json(client().get(&url).bearer_auth(access_token), &url).await?;
    Ok(w.groups)
}

pub async fn create_group(base_url: &str, access_token: &str, name: &str, slug: &str, models: &[GroupModel]) -> Result<Group> {
    post_json(
        &format!("{base_url}/cli/v1/model-groups"),
        json!({ "name": name, "slug": slug, "models": models }),
        Some(access_token),
    )
    .await
}

pub async fn update_group_models(base_url: &str, access_token: &str, id: &str, models: &[GroupModel]) -> Result<Group> {
    let url = format!("{base_url}/cli/v1/model-groups/{id}");
    send_json(client().put(&url).bearer_auth(access_token).json(&json!({ "models": models })), &url).await
}

/// `launch` names only the settings to change: another client may have changed the others.
pub async fn update_group_launch(base_url: &str, access_token: &str, id: &str, launch: &Map<String, Value>) -> Result<Group> {
    let url = format!("{base_url}/cli/v1/model-groups/{id}");
    send_json(client().put(&url).bearer_auth(access_token).json(&json!({ "launch": launch })), &url).await
}

pub async fn delete_group(base_url: &str, access_token: &str, id: &str) -> Result<bool> {
    delete(&format!("{base_url}/cli/v1/model-groups/{id}"), access_token, Some(reqwest::StatusCode::NOT_FOUND)).await
}

/// A `GET …/models` list in the shape both wires share: `{data: [{id}, …]}`.
#[derive(Deserialize)]
struct ModelList {
    #[serde(default)]
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    id: Option<String>,
}

/// The verification read after `agent setup`: the group endpoint's own catalog, with the key
/// just minted — a catalog read costs nothing upstream and proves the key, the endpoint and
/// the names line up (docs/cli.md § Command surface). `base` is the group base the agent
/// will use (`…/g/<slug>/anthropic` or `…/g/<slug>/openai/v1`).
pub async fn list_group_endpoint_models(group_base: &str, api_key: &str) -> Result<Vec<String>> {
    let url = if group_base.ends_with("/v1") { format!("{group_base}/models") } else { format!("{group_base}/v1/models") };
    let list: ModelList = send_json(client().get(&url).bearer_auth(api_key).timeout(std::time::Duration::from_secs(20)), &url).await?;
    Ok(list.data.into_iter().filter_map(|e| e.id).collect())
}

/// What `GET <base>/g/<slug>/mcp` answers (docs/mcp-connectors.md): the group's MCP account and
/// its claude.ai connectors. `account` is `None` when the group has none.
#[derive(Debug, Deserialize)]
pub struct McpListing {
    pub account: Option<McpAccount>,
    #[serde(default)]
    pub servers: Vec<McpServer>,
}

#[derive(Debug, Deserialize)]
pub struct McpAccount {
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct McpServer {
    pub id: String,
    pub name: String,
}

/// The group's claude.ai connectors, read with the launch's key. `Ok(None)` is a server
/// without the route (`404`: it predates connectors); any other refusal is an error carrying
/// the server's own message.
pub async fn list_group_mcp(url: &str, api_key: &str) -> Result<Option<McpListing>> {
    let res = client()
        .get(url)
        .bearer_auth(api_key)
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        .with_context(|| format!("cannot reach {url}"))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        let message = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|body| body["error"]["message"].as_str().map(str::to_string));
        bail!(message.unwrap_or_else(|| format!("server answered {status}")));
    }
    Ok(Some(serde_json::from_str(&text).with_context(|| format!("unexpected response from {url}"))?))
}

/// `GET <target>/models` (openai) / `GET <target>/v1/models` (anthropic) →
/// bare model ids. The catalog the agent pushes upstream (docs/cli.md
/// § Model catalog).
pub async fn probe_local_models(format: &str, target: &str, target_key: Option<&str>) -> Result<Vec<String>> {
    let url = match format {
        "anthropic" => format!("{}/v1/models", target.trim_end_matches('/')),
        _ => format!("{}/models", target.trim_end_matches('/')),
    };
    let mut req = client().get(&url).timeout(std::time::Duration::from_secs(10));
    if let Some(key) = target_key {
        req = match format {
            "anthropic" => req.header("x-api-key", key).header("anthropic-version", "2023-06-01"),
            _ => req.bearer_auth(key),
        };
    }
    let res = req.send().await.with_context(|| format!("cannot reach {url}"))?;
    if !res.status().is_success() {
        bail!("models probe answered {}", res.status());
    }
    let list: ModelList = res.json().await.context("models probe returned unexpected JSON")?;
    Ok(list.data.into_iter().filter_map(|e| e.id).filter(|id| !id.is_empty()).collect())
}

/// True for hosts where cleartext HTTP cannot cross a network: `localhost`
/// or an actual loopback IP **literal** — a DNS name that merely starts with
/// "127." (e.g. `127.proxy.example.com`) is routable and must not pass.
fn is_loopback_host(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if bare == "localhost" {
        return true;
    }
    bare.parse::<std::net::IpAddr>().map(|ip| ip.is_loopback()).unwrap_or(false)
}

/// Base URL sanity for login input. Cleartext HTTP is allowed only for
/// loopback hosts: against a remote origin it would carry the pairing
/// response, every rotating refresh token, and the WebSocket bearer token
/// past an on-path observer.
pub fn normalize_base_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(trimmed).map_err(|_| anyhow!("base URL must be a full http(s) origin"))?;
    let host = url.host_str().filter(|h| !h.is_empty()).context("base URL is missing a host")?;
    match url.scheme() {
        "https" => {}
        "http" if is_loopback_host(host) => {}
        "http" => bail!("http:// is only allowed for localhost — use https:// for {host}"),
        other => bail!("unsupported scheme {other}:// — use https://"),
    }
    Ok(trimmed.to_string())
}

/// Whether an error from this module is the server refusing the device's credentials
/// (401), as opposed to the network or a server fault — the one case where the fix is
/// signing in again.
pub fn is_auth_rejection(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.to_string().contains("(401 Unauthorized)"))
}

/// Whether an error from this module is the server's own answer (any status), as opposed
/// to a request whose fate is unknown — a `POST` that failed this way may still have
/// taken effect.
pub fn is_server_answer(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        let text = c.to_string();
        text.starts_with("server said (") || text.starts_with("server answered ")
    })
}

/// Whether the same call may succeed if made again: the server could not be reached, or
/// it answered that it is down, overloaded or slow (`5xx`, `408`, `429`) — what a server
/// restart looks like from here. A 401, any other answer and every local failure are not.
pub fn is_transient(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<reqwest::Error>().is_some_and(|err| !err.is_builder())
            || c.downcast_ref::<ServerAnswer>().is_some_and(|answer| {
                answer.status.is_server_error()
                    || answer.status == reqwest::StatusCode::REQUEST_TIMEOUT
                    || answer.status == reqwest::StatusCode::TOO_MANY_REQUESTS
            })
    })
}

/// Require a signed-in device, with a uniform message.
pub fn require_signed_in(state: &State) -> Result<()> {
    if !state.signed_in() {
        bail!("this device is not signed in — run `kano-proxy login` first");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unreachable_or_struggling_server_is_transient() {
        let answer = |code: u16, body: &str| api_error(reqwest::StatusCode::from_u16(code).unwrap(), body);
        for code in [500, 502, 503, 504, 408, 429] {
            assert!(is_transient(&answer(code, "")), "{code}");
        }
        // A context on top, as fresh_access_token adds, keeps the answer readable.
        assert!(is_transient(&answer(502, "<html>").context("refresh failed")));
        for code in [400, 401, 403, 404] {
            assert!(!is_transient(&answer(code, r#"{"error":"nope"}"#)), "{code}");
        }
        assert!(!is_transient(&anyhow!("could not persist the rotated refresh token")));
        // The wording other commands match on is unchanged.
        assert!(is_auth_rejection(&answer(401, r#"{"error":"invalid refresh token"}"#)));
        assert!(is_server_answer(&answer(503, "")));
    }

    #[tokio::test]
    async fn an_unreachable_server_is_transient() {
        // A port that was just freed: nothing listens, so the connect is refused at once.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}/cli/v1/token");
        let err = send_text(client().post(&url), &url).await.unwrap_err();
        assert!(is_transient(&err), "{err:#}");
    }

    #[test]
    fn normalizes_base_urls() {
        assert_eq!(normalize_base_url(" https://proxy.example.com/ ").unwrap(), "https://proxy.example.com");
        assert_eq!(normalize_base_url("http://127.0.0.1:8787").unwrap(), "http://127.0.0.1:8787");
        assert_eq!(normalize_base_url("http://localhost:8787").unwrap(), "http://localhost:8787");
        assert!(normalize_base_url("proxy.example.com").is_err());
        assert!(normalize_base_url("https://").is_err());
        // Cleartext to a routable host would expose the whole token family —
        // including a DNS name that merely *looks* like a loopback literal.
        assert!(normalize_base_url("http://proxy.example.com").is_err());
        assert!(normalize_base_url("http://127.proxy.example.com").is_err());
        assert!(normalize_base_url("ftp://proxy.example.com").is_err());
        assert_eq!(normalize_base_url("http://[::1]:8787").unwrap(), "http://[::1]:8787");
    }
}
