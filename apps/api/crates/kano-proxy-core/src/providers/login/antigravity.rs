//! Antigravity login. Antigravity is a *confidential* Google OAuth client: no PKCE, and the
//! client secret is required on the code exchange and on every refresh.
//!
//! **The credential pair is not in this repository, on purpose.** Both halves come from
//! `ANTIGRAVITY_OAUTH_CLIENT_ID` / `ANTIGRAVITY_OAUTH_CLIENT_SECRET`; with either unset the
//! provider refuses to start a login rather than falling back to something baked in
//! (docs/auth.md § Antigravity). Endpoints, scopes and the callback port are configuration, not
//! secrets.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::{failure_detail, Callback, CompletedLogin, LoginRefusal, OAuthTokens, StartedLogin};
use crate::auth::google::form;
use crate::auth::pkce::build_state_token;
use crate::pool::StoredCredential;
use crate::providers::antigravity::{self, bootstrap_antigravity_project};
use crate::providers::identity::{fetch_antigravity_identity, pick_account_label};
use crate::upstream::UpstreamRequest;
use crate::AppState;

const AUTHORIZE_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
/// The only redirect this client has registered: Google rejects any other value, so the proxy
/// cannot host its own callback and the user pastes the code back instead.
const REDIRECT_URI: &str = "http://localhost:51121/oauth-callback";
const SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.email https://www.googleapis.com/auth/userinfo.profile https://www.googleapis.com/auth/cclog https://www.googleapis.com/auth/experimentsandconfigs";

#[derive(Debug, Serialize, Deserialize)]
struct Pending {
    client_id: String,
    oauth_state: String,
    redirect_uri: String,
}

pub(super) fn start(cx: &AppState) -> Result<StartedLogin, LoginRefusal> {
    let Some((client_id, _)) = antigravity::oauth_client(cx) else {
        return Err(LoginRefusal::bad_request(
            "Antigravity is not configured on this deploy: set ANTIGRAVITY_OAUTH_CLIENT_ID and ANTIGRAVITY_OAUTH_CLIENT_SECRET.",
        ));
    };
    let oauth_state = build_state_token();
    let query = form(&[
        ("access_type", "offline"),
        ("client_id", &client_id),
        ("prompt", "consent"),
        ("redirect_uri", REDIRECT_URI),
        ("response_type", "code"),
        ("scope", SCOPE),
        ("state", &oauth_state),
    ]);
    let pending = Pending { client_id, oauth_state, redirect_uri: REDIRECT_URI.to_string() };
    Ok(StartedLogin {
        pending: serde_json::to_value(&pending).expect("pending serializes"),
        fields: json!({ "authorization_url": format!("{AUTHORIZE_URL}?{query}") }),
    })
}

/// The user's browser lands on `http://localhost:51121/oauth-callback?...`, which nothing
/// serves, so they paste either the whole failed URL or just the `code` value. Both are
/// accepted; `state` comes back only in the URL form, and its absence is reported rather than
/// waved through — a bare code carries no CSRF binding of its own.
pub(super) fn parse_callback(raw: &str) -> Result<Callback, LoginRefusal> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(LoginRefusal::bad_request("Paste the code (or the full callback URL) from the browser."));
    }
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let url = url::Url::parse(value)
            .map_err(|_| LoginRefusal::bad_request("That does not look like the callback URL. Paste it again."))?;
        let mut code = None;
        let mut state = None;
        for (k, v) in url.query_pairs() {
            match k.as_ref() {
                "error" => return Err(LoginRefusal::bad_request(format!("Google returned \"{v}\". Restart the login flow."))),
                "code" => code = Some(v.into_owned()),
                "state" => state = Some(v.into_owned()),
                _ => {}
            }
        }
        let code = code
            .ok_or_else(|| LoginRefusal::bad_request("The callback URL carries no code. Restart the login flow."))?;
        return Ok(Callback { code, oauth_state: state });
    }
    Ok(Callback { code: value.to_string(), oauth_state: None })
}

pub(super) async fn complete(cx: &AppState, pending: Value, callback: &Callback) -> Result<CompletedLogin, LoginRefusal> {
    let Some((_, client_secret)) = antigravity::oauth_client(cx) else {
        return Err(LoginRefusal::bad_request("Antigravity is not configured on this deploy."));
    };
    let Ok(pending) = serde_json::from_value::<Pending>(pending) else {
        return Err(LoginRefusal::bad_request("complete failed"));
    };
    let tokens = exchange(cx, &pending, callback, &client_secret).await?;
    let identity = fetch_antigravity_identity(cx, &tokens.access_token).await;
    let label = pick_account_label(identity.email.as_deref(), identity.display_name.as_deref(), "antigravity");
    // Resolve the CloudCode project once, here, so the dispatch path never pays for
    // loadCodeAssist/onboardUser (docs/providers.md § Antigravity). A failure must not lose the
    // tokens the user just approved — the adapter retries the bootstrap on first use.
    let project = bootstrap_antigravity_project(cx, &tokens.access_token).await.ok();
    let mut credential = StoredCredential {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
        expires_at: tokens.expires_at(cx.now_ms()),
        client_id: Some(pending.client_id.clone()),
        token_endpoint: Some(antigravity::TOKEN_URL.to_string()),
        email: identity.email.clone(),
        ..Default::default()
    };
    if let Some(project) = &project {
        let mut extra = Map::new();
        extra.insert("project_id".into(), json!(project.project_id));
        credential.extra = Some(extra);
    }
    let meta = json!({
        "email": identity.email,
        "display_name": identity.display_name,
        "plan_type": project.as_ref().map(|p| p.tier_id.clone()),
    });
    Ok(CompletedLogin { credential, label, external_account_id: None, meta })
}

/// A pasted bare code names no state; only a returned one is checked against the pending login.
async fn exchange(
    cx: &AppState,
    pending: &Pending,
    callback: &Callback,
    client_secret: &str,
) -> Result<OAuthTokens, LoginRefusal> {
    if callback.oauth_state.as_ref().is_some_and(|s| *s != pending.oauth_state) {
        return Err(LoginRefusal::bad_request("Authorization state mismatch. Restart the login flow."));
    }
    let body = form(&[
        ("grant_type", "authorization_code"),
        ("code", &callback.code),
        ("client_id", &pending.client_id),
        ("client_secret", client_secret),
        ("redirect_uri", &pending.redirect_uri),
    ]);
    let request = UpstreamRequest::post(antigravity::TOKEN_URL)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body.into());
    let response = cx.transport().send(request).await.map_err(|e| LoginRefusal::bad_request(e.to_string()))?;
    if !response.status.is_success() {
        let status = response.status;
        let detail = failure_detail(status, &response.text().await.unwrap_or_default());
        return Err(LoginRefusal::bad_request(format!("Antigravity OAuth token exchange failed: {detail}")));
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
    async fn the_authorize_url_asks_for_offline_consent() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let mut config = test_config();
        config.antigravity_oauth_client_id = Some("client-1".into());
        config.antigravity_oauth_client_secret = Some("secret".into());
        let started = start(&AppState::builder(config, pool).transport(MockTransport::new()).build()).unwrap();
        let url = started.fields["authorization_url"].as_str().unwrap();
        assert!(url.contains("access_type=offline"));
        assert!(url.contains("prompt=consent"));
        assert!(!url.contains("code_challenge"), "this client has no PKCE");
        assert_eq!(started.pending["redirect_uri"], REDIRECT_URI);
    }

    #[test]
    fn the_paste_accepts_a_url_or_a_bare_code() {
        let pasted = |raw: &str| parse_callback(raw).map_err(|refusal| refusal.message);
        assert_eq!(
            pasted("http://localhost:51121/oauth-callback?code=abc&state=s1").unwrap(),
            Callback { code: "abc".into(), oauth_state: Some("s1".into()) }
        );
        assert_eq!(pasted("  abc  ").unwrap(), Callback { code: "abc".into(), oauth_state: None });
        assert!(pasted("").is_err());
        assert!(pasted("http://localhost:51121/oauth-callback?error=access_denied").unwrap_err().contains("access_denied"));
        assert!(pasted("http://localhost:51121/oauth-callback").unwrap_err().contains("no code"));
    }

    #[tokio::test]
    async fn a_bare_code_skips_the_state_check_but_a_wrong_state_does_not() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "access_token": "at" }));
        let state = test_state(pool, transport.clone());
        let pending = Pending { client_id: "client-1".into(), oauth_state: "s1".into(), redirect_uri: REDIRECT_URI.into() };
        let callback = |oauth_state: Option<&str>| Callback { code: "code".into(), oauth_state: oauth_state.map(str::to_string) };

        assert!(exchange(&state, &pending, &callback(Some("wrong")), "secret").await.is_err());
        let tokens = exchange(&state, &pending, &callback(None), "secret").await.unwrap();
        assert_eq!(tokens.access_token, "at");
        assert_eq!(tokens.refresh_token, None);
        let body = String::from_utf8(transport.requests()[0].body.clone().unwrap().to_vec()).unwrap();
        assert!(body.contains("client_secret=secret"));
        assert!(body.contains("grant_type=authorization_code"));
    }
}
