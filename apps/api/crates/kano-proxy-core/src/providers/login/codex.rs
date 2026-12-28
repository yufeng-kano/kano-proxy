//! Codex device login: OpenAI holds the PKCE pair and hands the verifier over with the code.

use axum::http::StatusCode;
use base64::Engine;
use serde_json::{json, Value};

use super::{failure_detail, CompletedLogin, LoginRefusal, OAuthTokens, StartedLogin};
use crate::auth::google::form;
use crate::db::accounts::iso_from_ms;
use crate::pool::StoredCredential;
use crate::providers::codex;
use crate::providers::codex_usage::{fetch_codex_usage_json, usage_payload_value};
use crate::providers::identity::{codex_identity, pick_account_label};
use crate::upstream::UpstreamRequest;
use crate::AppState;

const USER_CODE_URL: &str = "https://auth.openai.com/api/accounts/deviceauth/usercode";
const DEVICE_TOKEN_URL: &str = "https://auth.openai.com/api/accounts/deviceauth/token";
/// Must match the public Codex CLI OAuth client registration.
const REDIRECT_URI: &str = "https://auth.openai.com/deviceauth/callback";
const VERIFICATION_URI: &str = "https://auth.openai.com/codex/device";

pub(super) async fn start(cx: &AppState) -> Result<StartedLogin, LoginRefusal> {
    let client_id = codex::client_id(cx);
    // A form body is rejected by OpenAI with model_attributes_type, so this is JSON.
    let request = UpstreamRequest::post(USER_CODE_URL)
        .header("accept", "application/json")
        .json(&json!({ "client_id": client_id }));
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
    let Some(device_auth_id) = device.get("device_auth_id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return Err(LoginRefusal::bad_gateway("device code response missing device_auth_id"));
    };
    let Some(user_code) = device.get("user_code").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return Err(LoginRefusal::bad_gateway("device code response missing user_code"));
    };
    // `interval` arrives as a number or a numeric string; anything else falls back to 5.
    let interval = match device.get("interval") {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()).unwrap_or(5.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()).unwrap_or(5.0),
        _ => 5.0,
    };
    // A whole interval goes out as an integer (`7`, not `7.0`).
    let interval = if interval.fract() == 0.0 { Value::from(interval as i64) } else { Value::from(interval) };

    let pending = json!({ "client_id": client_id, "device_auth_id": device_auth_id, "user_code": user_code });
    let fields = json!({ "user_code": user_code, "verification_uri": VERIFICATION_URI, "interval": interval });
    Ok(StartedLogin { pending, fields })
}

pub(super) async fn complete(cx: &AppState, pending: &Value) -> Result<CompletedLogin, LoginRefusal> {
    let field = |key: &str| pending.get(key).and_then(Value::as_str).map(str::to_string);
    let (Some(client_id), Some(device_auth_id), Some(user_code)) =
        (field("client_id"), field("device_auth_id"), field("user_code"))
    else {
        return Err(LoginRefusal::bad_request("invalid Codex device login state; start again"));
    };

    let token_request = UpstreamRequest::post(DEVICE_TOKEN_URL)
        .header("accept", "application/json")
        .json(&json!({ "device_auth_id": device_auth_id, "user_code": user_code }));
    let token_response = match cx.transport().send(token_request).await {
        Ok(response) => response,
        Err(e) => return Err(LoginRefusal::bad_request(format!("Codex device token failed: {e}"))),
    };
    let token_status = token_response.status;
    let token_text = token_response.text().await.unwrap_or_default();
    // The pending 403/404 responses may not be JSON.
    let device_token: Value = serde_json::from_str(&token_text).unwrap_or(Value::Null);
    let device_error = device_token.get("error").and_then(Value::as_str);
    if device_error == Some("authorization_pending") || device_error == Some("slow_down") {
        return Err(LoginRefusal::bad_request(device_error.unwrap_or_default()));
    }
    if token_status == StatusCode::FORBIDDEN || token_status == StatusCode::NOT_FOUND {
        return Err(LoginRefusal::bad_request(format!("token {}", token_status.as_u16())));
    }
    if !token_status.is_success() {
        let detail = failure_detail(token_status, device_error.unwrap_or(&token_text));
        return Err(LoginRefusal::bad_request(format!("Codex device token failed: {detail}")));
    }
    let Some(authorization_code) =
        device_token.get("authorization_code").and_then(Value::as_str).filter(|s| !s.is_empty())
    else {
        return Err(LoginRefusal::bad_request("Codex device token response missing authorization_code"));
    };
    let Some(code_verifier) = device_token.get("code_verifier").and_then(Value::as_str).filter(|s| !s.is_empty())
    else {
        return Err(LoginRefusal::bad_request("Codex device token response missing code_verifier"));
    };

    let form = form(&[
        ("grant_type", "authorization_code"),
        ("client_id", &client_id),
        ("code", authorization_code),
        ("code_verifier", code_verifier),
        ("redirect_uri", REDIRECT_URI),
    ]);
    let exchange = UpstreamRequest::post(codex::TOKEN_URL)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(form.into());
    let exchange_response = match cx.transport().send(exchange).await {
        Ok(response) => response,
        Err(e) => return Err(LoginRefusal::bad_request(format!("Codex OAuth token exchange failed: {e}"))),
    };
    if !exchange_response.status.is_success() {
        let status = exchange_response.status;
        let detail = failure_detail(status, &exchange_response.text().await.unwrap_or_default());
        return Err(LoginRefusal::bad_request(format!("Codex OAuth token exchange failed: {detail}")));
    }
    let tokens: OAuthTokens = match exchange_response.json_value().await.map(serde_json::from_value) {
        Ok(Ok(tokens)) => tokens,
        _ => return Err(LoginRefusal::bad_request("complete failed")),
    };

    let account_id = extract_chatgpt_account_id(&tokens.access_token);
    // `codex_identity` is pure; the usage payload it reads for the plan comes from the same
    // endpoint the adapter uses, so this module makes no provider-specific call of its own.
    let usage_payload = match account_id.as_deref() {
        Some(id) if !id.is_empty() => fetch_codex_usage_json(cx, &tokens.access_token, id)
            .await
            .payload
            .as_ref()
            .map(usage_payload_value),
        _ => None,
    };
    let identity = codex_identity(&tokens.access_token, usage_payload.as_ref());
    let fallback = match account_id.as_deref() {
        Some(id) => format!("codex:{}", id.chars().take(8).collect::<String>()),
        None => "codex".to_string(),
    };
    let label = pick_account_label(identity.email.as_deref(), None, &fallback);
    let credential = StoredCredential {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
        expires_at: extract_jwt_expiry_iso(&tokens.access_token).or_else(|| tokens.expires_at(cx.now_ms())),
        account_id: account_id.clone(),
        client_id: Some(client_id),
        email: identity.email.clone(),
        ..Default::default()
    };
    let meta = json!({ "email": identity.email, "plan_type": identity.plan, "account_id": account_id });
    Ok(CompletedLogin { credential, label, external_account_id: account_id, meta })
}

fn jwt_claims(access_token: &str) -> Option<Value> {
    let mid = access_token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(mid).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn extract_chatgpt_account_id(access_token: &str) -> Option<String> {
    jwt_claims(access_token)?
        .get("https://api.openai.com/auth")?
        .get("chatgpt_account_id")?
        .as_str()
        .map(str::to_string)
}

fn extract_jwt_expiry_iso(access_token: &str) -> Option<String> {
    let exp = jwt_claims(access_token)?.get("exp")?.as_f64()?;
    Some(iso_from_ms((exp * 1000.0) as i64))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(claims: Value) -> String {
        let mid = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        format!("header.{mid}.signature")
    }

    #[test]
    fn jwt_claims_are_read_tolerantly() {
        let t = token(json!({ "https://api.openai.com/auth": { "chatgpt_account_id": "acc-1" }, "exp": 1_700_000_000 }));
        assert_eq!(extract_chatgpt_account_id(&t).as_deref(), Some("acc-1"));
        assert_eq!(extract_jwt_expiry_iso(&t).as_deref(), Some("2023-11-14T22:13:20.000Z"));
        assert_eq!(extract_chatgpt_account_id("not-a-jwt"), None);
        assert_eq!(extract_jwt_expiry_iso("not-a-jwt"), None);
        assert_eq!(extract_jwt_expiry_iso(&token(json!({ "exp": "soon" }))), None);
        assert_eq!(extract_chatgpt_account_id(&token(json!({}))), None);
    }
}
