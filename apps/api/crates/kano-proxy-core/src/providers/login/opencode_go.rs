//! OpenCode Go device login. The user picks the workspace on OpenCode's approval page.

use serde_json::{json, Value};

use super::{failure_detail, CompletedLogin, LoginRefusal, OAuthTokens, StartedLogin};
use crate::db::accounts::iso_from_ms;
use crate::pool::StoredCredential;
use crate::providers::identity::{fetch_opencode_identity, pick_account_label};
use crate::providers::opencode_go;
use crate::upstream::UpstreamRequest;
use crate::AppState;

pub(super) async fn start(cx: &AppState) -> Result<StartedLogin, LoginRefusal> {
    let client_id = opencode_go::client_id(cx);
    // `supports_org_scope` lets the user pick the workspace on the approval page.
    let request = UpstreamRequest::post(opencode_go::DEVICE_CODE_URL)
        .header("accept", "application/json")
        .header("user-agent", opencode_go::USER_AGENT)
        .json(&json!({ "client_id": client_id, "supports_org_scope": true }));
    let response = match cx.transport().send(request).await {
        Ok(response) => response,
        Err(e) => return Err(LoginRefusal::bad_gateway(format!("device code failed: {e}"))),
    };
    if !response.status.is_success() {
        let status = response.status;
        let detail = failure_detail(status, &response.text().await.unwrap_or_default());
        return Err(LoginRefusal::bad_gateway(format!("device code failed: {detail}")));
    }
    let device = response.json_value().await.unwrap_or(Value::Null);
    let text = |key: &str| device.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
    let missing = |field: &str| LoginRefusal::bad_gateway(format!("device code response missing {field}"));
    let device_code = text("device_code").ok_or_else(|| missing("device_code"))?;
    let user_code = text("user_code").ok_or_else(|| missing("user_code"))?;
    let page = text("verification_uri_complete").ok_or_else(|| missing("verification_uri_complete"))?;
    // The user's browser is sent here, so nothing but OpenCode's own site will do. The address may
    // be relative to the console.
    let page = url::Url::parse(opencode_go::CONSOLE_BASE)
        .and_then(|console| console.join(page))
        .ok()
        .filter(|url| {
            url.scheme() == "https"
                && url.host_str() == Some("opencode.ai")
                && url.port().is_none()
                && url.username().is_empty()
                && url.password().is_none()
        })
        .ok_or_else(|| LoginRefusal::bad_gateway("device code response names an approval page outside opencode.ai"))?;
    let interval = device.get("interval").and_then(Value::as_u64).filter(|seconds| *seconds > 0).unwrap_or(5);
    let pending = json!({ "client_id": client_id, "device_code": device_code });
    let fields = json!({
        "user_code": user_code,
        "verification_uri": page.as_str(),
        "verification_uri_complete": page.as_str(),
        "interval": interval,
    });
    Ok(StartedLogin { pending, fields })
}

pub(super) async fn complete(cx: &AppState, pending: &Value) -> Result<CompletedLogin, LoginRefusal> {
    let request = UpstreamRequest::post(opencode_go::TOKEN_URL)
        .header("accept", "application/json")
        .header("user-agent", opencode_go::USER_AGENT)
        .json(&json!({
            "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
            "device_code": pending["device_code"],
            "client_id": pending["client_id"],
        }));
    let response = match cx.transport().send(request).await {
        Ok(response) => response,
        Err(e) => return Err(LoginRefusal::bad_request(format!("OpenCode device token failed: {e}"))),
    };
    let status = response.status;
    let text = response.text().await.unwrap_or_default();
    let answer: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let device_error = answer.get("error").and_then(Value::as_str);
    match device_error {
        Some(code @ ("authorization_pending" | "slow_down")) => return Err(LoginRefusal::bad_request(code)),
        Some(code @ ("access_denied" | "expired_token")) => {
            return Err(LoginRefusal { is_final: true, ..LoginRefusal::bad_request(code) });
        }
        _ => {}
    }
    if !status.is_success() {
        let detail = failure_detail(status, device_error.unwrap_or(&text));
        return Err(LoginRefusal::bad_request(format!("OpenCode device token failed: {detail}")));
    }
    let org_id = answer.get("org_id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let Ok(tokens) = serde_json::from_value::<OAuthTokens>(answer) else {
        return Err(LoginRefusal::bad_request("complete failed"));
    };
    let identity = fetch_opencode_identity(cx, &tokens.access_token, org_id).await;
    let label = match (&identity.email, &identity.org_name) {
        (Some(email), Some(org)) => format!("{email} ({org})"),
        (email, org) => pick_account_label(email.as_deref(), org.as_deref(), "opencode-go"),
    };
    let credential = StoredCredential {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
        expires_at: tokens.expires_at(cx.now_ms()),
        issued_at: Some(iso_from_ms(cx.now_ms())),
        account_id: identity.org_id.clone(),
        client_id: pending["client_id"].as_str().map(str::to_string),
        email: identity.email.clone(),
        ..Default::default()
    };
    let meta = json!({ "email": identity.email, "org_name": identity.org_name });
    Ok(CompletedLogin { credential, label, external_account_id: identity.org_id, meta })
}
