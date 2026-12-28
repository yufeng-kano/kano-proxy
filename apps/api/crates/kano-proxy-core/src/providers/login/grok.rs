//! Grok device login.

use serde_json::{json, Value};

use super::{CompletedLogin, LoginRefusal, OAuthTokens, StartedLogin};
use crate::auth::google::form;
use crate::pool::StoredCredential;
use crate::providers::grok;
use crate::providers::identity::{fetch_grok_identity, pick_account_label};
use crate::upstream::UpstreamRequest;
use crate::AppState;

const DEVICE_CODE_URL: &str = "https://auth.x.ai/oauth2/device/code";
const TOKEN_URL: &str = "https://auth.x.ai/oauth2/token";
const SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";

pub(super) async fn start(cx: &AppState) -> Result<StartedLogin, LoginRefusal> {
    let client_id = grok::client_id(cx);
    let form = form(&[("client_id", client_id.as_str()), ("scope", SCOPE)]);
    let request = UpstreamRequest::post(DEVICE_CODE_URL)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form.into());
    let response = match cx.transport().send(request).await {
        Ok(response) => response,
        Err(e) => return Err(LoginRefusal::bad_gateway(format!("device code failed: {e}"))),
    };
    if !response.status.is_success() {
        let status = response.status.as_u16();
        let text = response.text().await.unwrap_or_default();
        return Err(LoginRefusal::bad_gateway(format!("device code failed: {status} {text}")));
    }
    let device = response.json_value().await.unwrap_or(Value::Null);
    let device_code = device.get("device_code").and_then(Value::as_str).unwrap_or_default();
    let pending = json!({ "client_id": client_id, "device_code": device_code });
    let fields = json!({
        "user_code": device.get("user_code").cloned().unwrap_or(Value::Null),
        "verification_uri": device.get("verification_uri").cloned().unwrap_or(Value::Null),
        "verification_uri_complete": device.get("verification_uri_complete").cloned().unwrap_or(Value::Null),
        "interval": device.get("interval").cloned().unwrap_or(json!(5)),
    });
    Ok(StartedLogin { pending, fields })
}

pub(super) async fn complete(cx: &AppState, pending: &Value) -> Result<CompletedLogin, LoginRefusal> {
    let field = |key: &str| pending.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let client_id = field("client_id");
    let form = form(&[
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ("device_code", &field("device_code")),
        ("client_id", &client_id),
    ]);
    let request = UpstreamRequest::post(TOKEN_URL)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form.into());
    let response = match cx.transport().send(request).await {
        Ok(response) => response,
        Err(e) => return Err(LoginRefusal { detail: Some(e.to_string()), ..LoginRefusal::bad_request("token 0") }),
    };
    if !response.status.is_success() {
        let status = response.status.as_u16();
        let detail = response.text().await.unwrap_or_default();
        return Err(LoginRefusal { detail: Some(detail), ..LoginRefusal::bad_request(format!("token {status}")) });
    }
    let tokens: OAuthTokens = match response.json_value().await.map(serde_json::from_value) {
        Ok(Ok(tokens)) => tokens,
        _ => return Err(LoginRefusal::bad_request("complete failed")),
    };
    let identity = fetch_grok_identity(cx, &tokens.access_token).await;
    let label = pick_account_label(identity.email.as_deref(), identity.display_name.as_deref(), "grok");
    let credential = StoredCredential {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
        expires_at: tokens.expires_at(cx.now_ms()),
        client_id: (!client_id.is_empty()).then_some(client_id),
        token_endpoint: Some(TOKEN_URL.to_string()),
        email: identity.email.clone(),
        ..Default::default()
    };
    let meta = json!({ "email": identity.email, "display_name": identity.display_name });
    Ok(CompletedLogin { credential, label, external_account_id: None, meta })
}
