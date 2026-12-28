//! Claude Code login: browser PKCE. The callback page shows `code#state`, which the user pastes.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{failure_detail, Callback, CompletedLogin, LoginRefusal, OAuthTokens, StartedLogin};
use crate::auth::google::form;
use crate::auth::pkce::{build_pkce_pair, build_state_token, parse_code_hash_state};
use crate::db::accounts::iso_from_ms;
use crate::pool::StoredCredential;
use crate::providers::claude_code;
use crate::providers::identity::{fetch_claude_identity, pick_account_label};
use crate::upstream::UpstreamRequest;
use crate::AppState;

const AUTHORIZE_URL: &str = "https://claude.ai/oauth/authorize";
const REDIRECT_URI: &str = "https://console.anthropic.com/oauth/code/callback";
/// `user:mcp_servers` lets a group's MCP account list and call its claude.ai connectors
/// (docs/mcp-connectors.md); Claude Code requests it for the same client.
const SCOPE: &str = "org:create_api_key user:profile user:inference user:mcp_servers";

#[derive(Debug, Serialize, Deserialize)]
struct Pending {
    client_id: String,
    code_verifier: String,
    oauth_state: String,
    redirect_uri: String,
}

pub(super) fn start(cx: &AppState) -> StartedLogin {
    let pkce = build_pkce_pair();
    let oauth_state = build_state_token();
    let client_id = claude_code::client_id(cx);
    let query = form(&[
        ("code", "true"),
        ("client_id", &client_id),
        ("response_type", "code"),
        ("redirect_uri", REDIRECT_URI),
        ("scope", SCOPE),
        ("code_challenge", &pkce.code_challenge),
        ("code_challenge_method", "S256"),
        ("state", &oauth_state),
    ]);
    let pending = Pending {
        client_id,
        code_verifier: pkce.code_verifier,
        oauth_state,
        redirect_uri: REDIRECT_URI.to_string(),
    };
    StartedLogin {
        pending: serde_json::to_value(&pending).expect("pending serializes"),
        fields: json!({ "authorization_url": format!("{AUTHORIZE_URL}?{query}") }),
    }
}

pub(super) fn parse_callback(raw: &str) -> Result<Callback, LoginRefusal> {
    let (code, oauth_state) = parse_code_hash_state(raw).map_err(LoginRefusal::bad_request)?;
    Ok(Callback { code, oauth_state: Some(oauth_state) })
}

pub(super) async fn complete(cx: &AppState, pending: Value, callback: &Callback) -> Result<CompletedLogin, LoginRefusal> {
    let Ok(pending) = serde_json::from_value::<Pending>(pending) else {
        return Err(LoginRefusal::bad_request("complete failed"));
    };
    let tokens = exchange(cx, &pending, callback).await?;
    let identity = fetch_claude_identity(cx, &tokens.access_token).await;
    let label = pick_account_label(identity.email.as_deref(), identity.display_name.as_deref(), "claude");
    let credential = StoredCredential {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
        expires_at: tokens.expires_at(cx.now_ms()),
        issued_at: Some(iso_from_ms(cx.now_ms())),
        refresh_expires_at: tokens.refresh_token_expires_in.map(|secs| iso_from_ms(cx.now_ms() + secs * 1000)),
        client_id: Some(pending.client_id.clone()),
        email: identity.email.clone(),
        ..Default::default()
    };
    let meta = json!({ "email": identity.email, "display_name": identity.display_name });
    Ok(CompletedLogin { credential, label, external_account_id: None, meta })
}

async fn exchange(cx: &AppState, pending: &Pending, callback: &Callback) -> Result<OAuthTokens, LoginRefusal> {
    if callback.oauth_state.as_deref() != Some(pending.oauth_state.as_str()) {
        return Err(LoginRefusal::bad_request("Authorization state mismatch. Restart the login flow."));
    }
    let request = UpstreamRequest::post(claude_code::OAUTH_TOKEN).json(&json!({
        "grant_type": "authorization_code",
        "code": callback.code,
        "state": pending.oauth_state,
        "client_id": pending.client_id,
        "code_verifier": pending.code_verifier,
        "redirect_uri": pending.redirect_uri,
    }));
    let response = cx.transport().send(request).await.map_err(|e| LoginRefusal::bad_request(e.to_string()))?;
    if !response.status.is_success() {
        let status = response.status;
        let detail = failure_detail(status, &response.text().await.unwrap_or_default());
        return Err(LoginRefusal::bad_request(format!("Claude OAuth token exchange failed: {detail}")));
    }
    let body = response.bytes().await.map_err(|e| LoginRefusal::bad_request(e.to_string()))?;
    serde_json::from_slice(&body).map_err(|e| LoginRefusal::bad_request(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{skip_without_db, test_config, test_pool, test_state};
    use crate::upstream::MockTransport;
    use axum::http::StatusCode;

    #[tokio::test]
    async fn the_authorize_url_carries_the_pkce_challenge() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let started = start(&test_state(pool.clone(), MockTransport::new()));
        let url = started.fields["authorization_url"].as_str().unwrap();
        let pending: Pending = serde_json::from_value(started.pending.clone()).unwrap();
        assert!(url.starts_with("https://claude.ai/oauth/authorize?"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains(&format!("client_id={}", claude_code::DEFAULT_CLIENT_ID)));
        assert!(url.contains(&format!("state={}", pending.oauth_state)));
        assert_eq!(pending.redirect_uri, REDIRECT_URI);
        assert!(!pending.code_verifier.is_empty());

        // An operator-configured client id overrides the public default.
        let mut config = test_config();
        config.claude_code_oauth_client_id = Some("custom".into());
        let state = AppState::builder(config, pool).transport(MockTransport::new()).build();
        assert_eq!(start(&state).pending["client_id"], "custom");
    }

    #[tokio::test]
    async fn the_exchange_binds_state_and_posts_the_verifier() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "access_token": "at", "refresh_token": "rt", "expires_in": 3600 }));
        let state = test_state(pool, transport.clone());
        let pending: Pending = serde_json::from_value(start(&state).pending).unwrap();
        let callback = |oauth_state: &str| Callback { code: "code".into(), oauth_state: Some(oauth_state.into()) };

        let refused = exchange(&state, &pending, &callback("not-the-state")).await.unwrap_err();
        assert!(refused.message.contains("state mismatch"));
        assert!(transport.requests().is_empty(), "a mismatched state never reaches the provider");

        let tokens = exchange(&state, &pending, &callback(&pending.oauth_state)).await.unwrap();
        assert_eq!(tokens, OAuthTokens { access_token: "at".into(), refresh_token: Some("rt".into()), expires_in: Some(3600), refresh_token_expires_in: None });
        let body = transport.requests()[0].json();
        assert_eq!(body["code_verifier"], pending.code_verifier);
        assert_eq!(body["grant_type"], "authorization_code");
    }
}
