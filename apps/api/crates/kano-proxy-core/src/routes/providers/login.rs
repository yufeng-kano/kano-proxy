//! `POST /:provider/login` and `POST /:provider/login/:id/complete`: what every provider's
//! sign-in shares. The pending row, the reconnect guard and the encrypted account are here; the
//! provider's own flow is `providers::login`.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Map, Value};

use super::{forbidden_or_not_found, invalid_provider, meta_object, object_body};
use crate::auth::session::SessionUser;
use crate::crypto::token_crypto::encrypt_json;
use crate::db::accounts::{
    get_account, insert_account, iso_from_ms, parse_iso_ms, replace_account_credential, NewAccount,
};
use crate::db::oauth_states::{
    delete_expired_states, delete_state, get_provider_state, insert_provider_state, list_provider_states,
    OAuthLoginStateRow, LOGIN_STATE_TTL_MS,
};
use crate::http::errors::{admin_error as error, internal_error};
use crate::ids::{new_id, now_iso};
use crate::providers::login::{self, CompletedLogin, LoginRefusal, StartedLogin};
use crate::providers::ProviderId;
use crate::AppState;

fn refused(refusal: LoginRefusal) -> Response {
    let mut body = json!({ "error": refusal.message });
    if let Some(detail) = refusal.detail {
        body["detail"] = json!(detail);
    }
    (refusal.status, Json(body)).into_response()
}

pub(super) async fn start(
    State(state): State<AppState>,
    session: SessionUser,
    Path(provider): Path<String>,
    body: Bytes,
) -> Response {
    let Some(provider) = ProviderId::parse(&provider) else { return invalid_provider() };
    // An optional `{account_id}` reconnects that existing row instead of binding a new one
    // (docs/auth.md § Management routes). Checked before any upstream call.
    let reconnect = match object_body(&body).get("account_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => Some(id.clone()),
        Some(_) => return error(StatusCode::BAD_REQUEST, "invalid account_id"),
    };
    if let Some(id) = &reconnect {
        match get_account(state.pool(), &session.user.id, id).await {
            Err(_) => return internal_error(),
            Ok(Some(row)) if row.provider == provider.as_str() => {}
            // Re-signing someone else's account is the owner's call, not a borrower's.
            Ok(_) => return forbidden_or_not_found(&state, &session.user.id, provider.as_str(), id).await,
        }
    }

    // Also opportunistically pruned here on the same path that adds new rows, ahead of
    // whatever the next daily retention sweep does (docs/logging.md).
    let _ = delete_expired_states(state.pool(), &now_iso()).await;

    let StartedLogin { mut pending, fields } = match login::start(&state, provider).await {
        Ok(started) => started,
        Err(refusal) => return refused(refusal),
    };
    // Every provider reads the keys it stored and ignores the rest, so the reconnect id rides
    // along unseen.
    if let (Some(id), Some(map)) = (&reconnect, pending.as_object_mut()) {
        map.insert("reconnect_account_id".into(), json!(id));
    }
    let login_id = new_id("login");
    let expires = iso_from_ms(state.now_ms() + LOGIN_STATE_TTL_MS);
    let stored = insert_provider_state(
        state.pool(),
        &login_id,
        &session.user.id,
        provider.as_str(),
        &pending.to_string(),
        &expires,
    )
    .await;
    if stored.is_err() {
        return internal_error();
    }
    let mut out = json!({ "login_id": login_id });
    if let (Some(out), Value::Object(fields)) = (out.as_object_mut(), fields) {
        out.extend(fields);
    }
    Json(out).into_response()
}

pub(super) async fn complete(
    State(state): State<AppState>,
    session: SessionUser,
    Path((provider, login_id)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let Some(provider) = ProviderId::parse(&provider) else { return invalid_provider() };
    let user_id = &session.user.id;
    let body = object_body(&body);
    let pasted = body.get("code").and_then(Value::as_str).unwrap_or("").trim();
    let callback = match login::parse_callback(provider, pasted) {
        Ok(callback) => callback,
        Err(refusal) => return refused(refusal),
    };
    let Some(login) = load_pending_login(&state, user_id, provider, &login_id, callback.oauth_state.as_deref()).await
    else {
        return error(StatusCode::BAD_REQUEST, "login expired; start again");
    };
    let pending = serde_json::from_str(&login.payload_json).unwrap_or(Value::Null);
    match login::complete(&state, provider, pending, &callback).await {
        Ok(completed) => finish_login(&state, user_id, provider, &login, completed).await,
        Err(refusal) => {
            if refusal.is_final {
                let _ = delete_state(state.pool(), &login.id).await;
            }
            refused(refusal)
        }
    }
}

/// The pending login for this (user, provider): by id first, then — because the dialog may
/// carry the wrong id — by the `oauth_state` the pasted callback returned. Expired rows never
/// match.
async fn load_pending_login(
    state: &AppState,
    user_id: &str,
    provider: ProviderId,
    login_id: &str,
    oauth_state: Option<&str>,
) -> Option<OAuthLoginStateRow> {
    let now = state.now_ms();
    let live = |row: &OAuthLoginStateRow| parse_iso_ms(&row.expires_at).is_some_and(|at| at >= now);
    if let Ok(Some(row)) = get_provider_state(state.pool(), user_id, provider.as_str(), login_id).await {
        if live(&row) {
            return Some(row);
        }
    }
    let oauth_state = oauth_state?;
    let rows = list_provider_states(state.pool(), user_id, provider.as_str()).await.ok()?;
    rows.into_iter().find(|row| {
        live(row)
            && serde_json::from_str::<Value>(&row.payload_json)
                .ok()
                .and_then(|p| p.get("oauth_state").and_then(Value::as_str).map(str::to_string))
                .as_deref()
                == Some(oauth_state)
    })
}

/// Persists the newly bound account — or, when the login was started for an existing row,
/// replaces that row's credential — and consumes the pending login row.
async fn finish_login(
    state: &AppState,
    user_id: &str,
    provider: ProviderId,
    login: &OAuthLoginStateRow,
    completed: CompletedLogin,
) -> Response {
    let Ok(encrypted) = encrypt_json(state.config().token_encryption_key.as_deref(), &completed.credential) else {
        return error(StatusCode::BAD_REQUEST, "TOKEN_ENCRYPTION_KEY not configured");
    };
    let reconnect = serde_json::from_str::<Value>(&login.payload_json)
        .ok()
        .and_then(|p| p.get("reconnect_account_id").and_then(Value::as_str).map(str::to_string));
    if let Some(account_id) = reconnect {
        return reconnect_account(state, user_id, provider, &login.id, &account_id, &encrypted, completed).await;
    }
    let CompletedLogin { label, external_account_id, meta, .. } = completed;
    let meta_json = meta.to_string();
    let row = match insert_account(
        state.pool(),
        NewAccount {
            user_id,
            provider: provider.as_str(),
            encrypted_payload: &encrypted,
            label: Some(&label),
            external_account_id: external_account_id.as_deref(),
            account_meta_json: Some(&meta_json),
            priority: None,
        },
    )
    .await
    {
        Ok(row) => row,
        Err(_) => return internal_error(),
    };
    let _ = delete_state(state.pool(), &login.id).await;
    Json(json!({ "ok": true, "token_id": row.id, "label": label })).into_response()
}

/// Reconnect (docs/auth.md § Management routes): the identity guard, then one in-place
/// credential replacement that keeps the row's id, priority and custom label.
async fn reconnect_account(
    state: &AppState,
    user_id: &str,
    provider: ProviderId,
    state_row_id: &str,
    account_id: &str,
    encrypted: &str,
    completed: CompletedLogin,
) -> Response {
    let CompletedLogin { label, external_account_id, meta, .. } = completed;
    let external_account_id = external_account_id.as_deref();
    // The upstream code is already spent, so every outcome below consumes the pending login.
    let _ = delete_state(state.pool(), state_row_id).await;
    let removed = || error(StatusCode::NOT_FOUND, "account was removed; add it again");
    let row = match get_account(state.pool(), user_id, account_id).await {
        Ok(row) => row.filter(|r| r.provider == provider.as_str()),
        Err(_) => return internal_error(),
    };
    let Some(row) = row else { return removed() };

    let mut stored_meta = meta_object(&row).unwrap_or_default();
    let email = |m: &Map<String, Value>| m.get("email").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let old_email = email(&stored_meta);
    let new_email = meta.as_object().and_then(email);
    let old_external = row.external_account_id.as_deref();
    let mismatch = match (old_email.as_deref(), new_email.as_deref()) {
        (Some(old), Some(new)) if !old.eq_ignore_ascii_case(new) => Some((new, old)),
        _ => match (old_external, external_account_id) {
            (Some(old), Some(new)) if old != new => Some((new, old)),
            _ => None,
        },
    };
    if let Some((new, old)) = mismatch {
        // Two workspaces of one login differ by id alone; their labels say which is which.
        let (new, old) = match row.label.as_deref() {
            Some(stored) if new_email.is_some() && new_email == old_email && stored != label => (label.as_str(), stored),
            _ => (new, old),
        };
        return error(
            StatusCode::CONFLICT,
            &format!(
                "Signed in as {new}, but this row is {old}. Sign in with {old}, or use Add account for a different account."
            ),
        );
    }

    // Every OpenCode Go request names its workspace, so a sign-in that did not say which one it is
    // for cannot stand in for the one stored here.
    if provider == ProviderId::OpencodeGo && old_external.is_some() && external_account_id.is_none() {
        return error(StatusCode::BAD_GATEWAY, "OpenCode did not say which workspace this sign-in is for. Try again.");
    }

    // New keys win, but a key the login did not return (or returned as null) keeps its stored
    // value — plan facts the Fable seat rule reads must survive a reconnect.
    if let Value::Object(fresh) = meta {
        for (key, value) in fresh {
            if !value.is_null() {
                stored_meta.insert(key, value);
            }
        }
    }
    let meta_json = Value::Object(stored_meta).to_string();
    match replace_account_credential(
        state.pool(),
        user_id,
        account_id,
        encrypted,
        &label,
        external_account_id,
        &meta_json,
    )
    .await
    {
        Ok(true) => {
            Json(json!({ "ok": true, "token_id": account_id, "label": label, "reconnected": true })).into_response()
        }
        Ok(false) => removed(),
        Err(_) => internal_error(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::remove_account;
    use super::super::test_support::*;
    use base64::Engine;
    use crate::db::accounts::{acquire_refresh_lock, list_accounts, set_account_custom_label};
    use crate::db::test_support::{TEST_TOKEN_KEY, insert_user, skip_without_db, test_config, test_pool, test_state};
    use crate::pool::StoredCredential;
    use crate::upstream::{MockTransport, UpstreamResponse};
    use sqlx::PgPool;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    // ------------------------------------------------------------------- Codex device OAuth

    fn codex_jwt(claims: Value) -> String {
        let mid = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        format!("eyJhbGciOiJub25lIn0.{mid}.signature")
    }

    fn codex_state(pool_state: &AppState, client_id: Option<&str>) -> AppState {
        let mut config = test_config();
        config.codex_oauth_client_id = client_id.map(str::to_string);
        AppState::builder(config, pool_state.pool().clone())
            .transport(pool_state.transport().clone())
            .build()
    }

    async fn seed_codex_login(pool: &PgPool, user_id: &str, login_id: &str, client_id: &str) {
        insert_provider_state(
            pool,
            login_id,
            user_id,
            "codex",
            &json!({ "client_id": client_id, "device_auth_id": "device-auth-id", "user_code": "ABCD-EFGH" }).to_string(),
            &iso_from_ms(crate::app::now_ms() + 60_000),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn codex_login_starts_the_device_flow_with_json_and_returns_the_polling_shape() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let base = test_state(pool.clone(), transport.clone());
        let state = codex_state(&base, Some("codex-client-override"));
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        transport.respond_json(
            StatusCode::OK,
            json!({ "device_auth_id": "device-auth-id", "user_code": "ABCD-EFGH", "interval": "7" }),
        );

        let res = call(&state, request("POST", "/api/providers/codex/login", Some(&cookie), None)).await;
        assert_eq!(res.status(), StatusCode::OK);
        let json = body_json(res).await;
        assert!(json["login_id"].as_str().is_some());
        assert_eq!(json["user_code"], "ABCD-EFGH");
        assert_eq!(json["verification_uri"], "https://auth.openai.com/codex/device");
        assert_eq!(json["interval"], 7);

        let requests = transport.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].url, "https://auth.openai.com/api/accounts/deviceauth/usercode");
        assert_eq!(requests[0].method, axum::http::Method::POST);
        // A form body is rejected by OpenAI with model_attributes_type.
        assert_eq!(requests[0].header("content-type"), Some("application/json"));
        assert_eq!(requests[0].header("accept"), Some("application/json"));
        assert_eq!(requests[0].json(), json!({ "client_id": "codex-client-override" }));

        let stored: String = sqlx::query_scalar("SELECT payload_json FROM oauth_login_states WHERE user_id = $1")
            .bind(&user.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&stored).unwrap(),
            json!({ "client_id": "codex-client-override", "device_auth_id": "device-auth-id", "user_code": "ABCD-EFGH" })
        );
    }

    #[tokio::test]
    async fn codex_login_defaults_the_polling_interval_when_openai_omits_it() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;
        transport.respond_json(StatusCode::OK, json!({ "device_auth_id": "device-auth-id", "user_code": "ABCD-EFGH" }));

        let res = call(&state, request("POST", "/api/providers/codex/login", Some(&cookie), None)).await;
        assert_eq!(body_json(res).await["interval"], 5);
    }

    #[tokio::test]
    async fn codex_complete_returns_a_nested_403_as_pending_without_exchanging_tokens() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_codex_login(&pool, &user.id, "login_pending", "codex-client").await;
        transport.respond_json(
            StatusCode::FORBIDDEN,
            json!({ "error": { "message": "Authorization pending", "code": "deviceauth_authorization_pending" } }),
        );

        let res = call(&state, request("POST", "/api/providers/codex/login/login_pending/complete", Some(&cookie), None)).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(res).await, json!({ "error": "token 403" }));

        let requests = transport.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].url, "https://auth.openai.com/api/accounts/deviceauth/token");
        assert_eq!(requests[0].header("content-type"), Some("application/json"));
        assert_eq!(requests[0].header("accept"), Some("application/json"));
        assert_eq!(requests[0].json(), json!({ "device_auth_id": "device-auth-id", "user_code": "ABCD-EFGH" }));
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM oauth_login_states").fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 1, "the pending login survives a poll");
    }

    #[tokio::test]
    async fn codex_complete_treats_slow_down_and_404_as_pending_and_names_a_real_failure() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;

        seed_codex_login(&pool, &user.id, "login_slow_down", "client").await;
        transport.respond_json(StatusCode::BAD_REQUEST, json!({ "error": "slow_down" }));
        let res = call(&state, request("POST", "/api/providers/codex/login/login_slow_down/complete", Some(&cookie), None)).await;
        assert_eq!(body_json(res).await, json!({ "error": "slow_down" }));

        seed_codex_login(&pool, &user.id, "login_404", "client").await;
        transport.expect(|_| Ok(UpstreamResponse::from_bytes(StatusCode::NOT_FOUND, Default::default(), "not ready")));
        let res = call(&state, request("POST", "/api/providers/codex/login/login_404/complete", Some(&cookie), None)).await;
        assert_eq!(body_json(res).await, json!({ "error": "token 404" }));

        seed_codex_login(&pool, &user.id, "login_failed", "client").await;
        transport.respond_json(StatusCode::BAD_REQUEST, json!({ "error": "access_denied" }));
        let res = call(&state, request("POST", "/api/providers/codex/login/login_failed/complete", Some(&cookie), None)).await;
        assert_eq!(body_json(res).await, json!({ "error": "Codex device token failed: access_denied" }));
    }

    #[tokio::test]
    async fn codex_complete_exchanges_the_approved_code_with_the_server_issued_verifier() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_codex_login(&pool, &user.id, "login_approved", "codex-client").await;
        let jwt = codex_jwt(json!({
            "exp": 1_800_000_000,
            "email": "codex@example.com",
            "https://api.openai.com/auth": { "chatgpt_account_id": "account-123" },
        }));

        transport.respond_json(
            StatusCode::OK,
            json!({ "authorization_code": "approved-code", "code_verifier": "upstream-verifier" }),
        );
        let token_body = json!({ "access_token": jwt, "refresh_token": "refresh-token", "expires_in": 3600 });
        transport.expect(move |_| Ok(UpstreamResponse::json(StatusCode::OK, &token_body)));
        // The usage probe behind `codex_identity` is bot-walled; the JWT still names the email.
        for _ in 0..2 {
            transport.expect(|_| Ok(UpstreamResponse::from_bytes(StatusCode::FORBIDDEN, Default::default(), "not available")));
        }

        let res = call(&state, request("POST", "/api/providers/codex/login/login_approved/complete", Some(&cookie), None)).await;
        assert_eq!(res.status(), StatusCode::OK);
        let json = body_json(res).await;
        assert_eq!(json["ok"], true);
        assert_eq!(json["label"], "codex@example.com");
        assert!(json["token_id"].as_str().is_some());

        let requests = transport.requests();
        assert_eq!(requests[0].url, "https://auth.openai.com/api/accounts/deviceauth/token");
        assert_eq!(requests[1].url, crate::providers::codex::TOKEN_URL);
        assert_eq!(requests[1].header("content-type"), Some("application/x-www-form-urlencoded"));
        assert_eq!(requests[1].header("accept"), Some("application/json"));
        let form: std::collections::HashMap<String, String> =
            url::form_urlencoded::parse(requests[1].body.as_deref().unwrap()).into_owned().collect();
        assert_eq!(form["grant_type"], "authorization_code");
        assert_eq!(form["client_id"], "codex-client");
        assert_eq!(form["code"], "approved-code");
        assert_eq!(form["code_verifier"], "upstream-verifier");
        assert_eq!(form["redirect_uri"], "https://auth.openai.com/deviceauth/callback");

        let rows = list_accounts(&pool, &user.id, "codex").await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].external_account_id.as_deref(), Some("account-123"));
        assert_eq!(rows[0].label.as_deref(), Some("codex@example.com"));
        assert_eq!(
            rows[0].account_meta_json.as_deref(),
            Some(r#"{"email":"codex@example.com","plan_type":null,"account_id":"account-123"}"#)
        );
        let credential: StoredCredential =
            crate::crypto::token_crypto::decrypt_json(Some(TEST_TOKEN_KEY), &rows[0].encrypted_payload).unwrap();
        assert_eq!(credential.access_token, jwt);
        assert_eq!(credential.refresh_token.as_deref(), Some("refresh-token"));
        assert_eq!(credential.account_id.as_deref(), Some("account-123"));
        assert_eq!(credential.client_id.as_deref(), Some("codex-client"));
        assert_eq!(credential.email.as_deref(), Some("codex@example.com"));
        assert_eq!(credential.expires_at.as_deref(), Some("2027-01-15T08:00:00.000Z"));
        let states: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM oauth_login_states").fetch_one(&pool).await.unwrap();
        assert_eq!(states, 0, "the pending login is consumed");
    }

    // --------------------------------------------------------------- Antigravity login

    const AG_CLIENT_ID: &str = "test-client.apps.googleusercontent.com";

    const AG_CLIENT_SECRET: &str = "test-client-secret";

    /// The client pair is never committed, so every test that reaches OAuth supplies one.
    fn antigravity_state(pool: PgPool, transport: Arc<MockTransport>, configured: bool) -> AppState {
        let mut config = test_config();
        if configured {
            config.antigravity_oauth_client_id = Some(AG_CLIENT_ID.into());
            config.antigravity_oauth_client_secret = Some(AG_CLIENT_SECRET.into());
        }
        AppState::builder(config, pool).transport(transport).build()
    }

    async fn start_antigravity_login(state: &AppState, cookie: &str) -> (String, String) {
        let res = call(state, request("POST", "/api/providers/antigravity/login", Some(cookie), None)).await;
        assert_eq!(res.status(), StatusCode::OK);
        let json = body_json(res).await;
        let url = url::Url::parse(json["authorization_url"].as_str().unwrap()).unwrap();
        let oauth_state = url.query_pairs().find(|(k, _)| k == "state").unwrap().1.into_owned();
        (json["login_id"].as_str().unwrap().to_string(), oauth_state)
    }

    #[tokio::test]
    async fn antigravity_login_stores_the_pending_state_and_returns_the_authorize_url() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = antigravity_state(pool.clone(), MockTransport::new(), true);
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;

        let (_, oauth_state) = start_antigravity_login(&state, &cookie).await;
        let row: (String, String) =
            sqlx::query_as("SELECT provider, payload_json FROM oauth_login_states WHERE user_id = $1")
                .bind(&user.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(row.0, "antigravity");
        let payload: Value = serde_json::from_str(&row.1).unwrap();
        assert_eq!(payload["client_id"], AG_CLIENT_ID);
        assert_eq!(payload["oauth_state"], oauth_state);
    }

    #[tokio::test]
    async fn antigravity_login_refuses_plainly_when_the_deploy_has_no_client() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = antigravity_state(pool.clone(), MockTransport::new(), false);
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;

        let res = call(&state, request("POST", "/api/providers/antigravity/login", Some(&cookie), None)).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(body_json(res).await["error"].as_str().unwrap().contains("ANTIGRAVITY_OAUTH_CLIENT_ID"));
        // No half-started login row is left behind.
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM oauth_login_states").fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 0);

        // And the route requires a session.
        let anon = call(&state, request("POST", "/api/providers/antigravity/login", None, None)).await;
        assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn antigravity_complete_exchanges_the_code_resolves_the_project_and_encrypts_the_credential() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = antigravity_state(pool.clone(), transport.clone(), true);
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let (login_id, oauth_state) = start_antigravity_login(&state, &cookie).await;

        for _ in 0..3 {
            transport.expect(|req| {
                if req.url == crate::providers::antigravity::TOKEN_URL {
                    Ok(UpstreamResponse::json(
                        StatusCode::OK,
                        &json!({ "access_token": "at-1", "refresh_token": "rt-1", "expires_in": 3600 }),
                    ))
                } else if req.url.contains("userinfo") {
                    Ok(UpstreamResponse::json(StatusCode::OK, &json!({ "email": "a@b.com", "name": "A B" })))
                } else if req.url.contains("loadCodeAssist") {
                    Ok(UpstreamResponse::json(
                        StatusCode::OK,
                        &json!({ "cloudaicompanionProject": "proj-42", "allowedTiers": [{ "id": "pro-tier", "isDefault": true }] }),
                    ))
                } else {
                    panic!("unexpected upstream request {}", req.url)
                }
            });
        }

        let res = call(
            &state,
            request(
                "POST",
                &format!("/api/providers/antigravity/login/{login_id}/complete"),
                Some(&cookie),
                Some(json!({ "code": format!("http://localhost:51121/oauth-callback?code=code-1&state={oauth_state}") })),
            ),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let json = body_json(res).await;
        assert_eq!(json["ok"], true);
        assert_eq!(json["label"], "a@b.com");

        let rows = list_accounts(&pool, &user.id, "antigravity").await.unwrap();
        assert_eq!(rows.len(), 1);
        let credential: StoredCredential =
            crate::crypto::token_crypto::decrypt_json(Some(TEST_TOKEN_KEY), &rows[0].encrypted_payload).unwrap();
        assert_eq!(credential.access_token, "at-1");
        assert_eq!(credential.refresh_token.as_deref(), Some("rt-1"));
        assert_eq!(credential.email.as_deref(), Some("a@b.com"));
        assert_eq!(credential.token_endpoint.as_deref(), Some(crate::providers::antigravity::TOKEN_URL));
        // Project id rides inside the encrypted payload — no new column.
        let extra = credential.extra.unwrap();
        assert_eq!(extra["project_id"], "proj-42");
        // The tier is a display fact: it lands in the account meta, not the credential.
        let meta: Value = serde_json::from_str(rows[0].account_meta_json.as_deref().unwrap()).unwrap();
        assert_eq!(meta["plan_type"], "pro-tier");
        // The pending state is consumed, not left behind for replay.
        let states: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM oauth_login_states").fetch_one(&pool).await.unwrap();
        assert_eq!(states, 0);
    }

    #[tokio::test]
    async fn antigravity_complete_still_binds_the_account_when_the_project_bootstrap_fails() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = antigravity_state(pool.clone(), transport.clone(), true);
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let (login_id, oauth_state) = start_antigravity_login(&state, &cookie).await;

        for _ in 0..6 {
            transport.expect(|req| {
                if req.url == crate::providers::antigravity::TOKEN_URL {
                    Ok(UpstreamResponse::json(StatusCode::OK, &json!({ "access_token": "at-1" })))
                } else if req.url.contains("userinfo") {
                    Ok(UpstreamResponse::json(StatusCode::OK, &json!({ "email": "a@b.com" })))
                } else {
                    Ok(UpstreamResponse::from_bytes(StatusCode::INTERNAL_SERVER_ERROR, Default::default(), "nope"))
                }
            });
        }

        let res = call(
            &state,
            request(
                "POST",
                &format!("/api/providers/antigravity/login/{login_id}/complete"),
                Some(&cookie),
                Some(json!({ "code": format!("x?code=1&state={oauth_state}") })),
            ),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let rows = list_accounts(&pool, &user.id, "antigravity").await.unwrap();
        let credential: StoredCredential =
            crate::crypto::token_crypto::decrypt_json(Some(TEST_TOKEN_KEY), &rows[0].encrypted_payload).unwrap();
        assert_eq!(credential.access_token, "at-1");
        assert!(credential.extra.is_none());
    }

    #[tokio::test]
    async fn antigravity_complete_rejects_a_forged_state_before_any_token_is_requested() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = antigravity_state(pool.clone(), transport.clone(), true);
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let (login_id, _) = start_antigravity_login(&state, &cookie).await;

        let res = call(
            &state,
            request(
                "POST",
                &format!("/api/providers/antigravity/login/{login_id}/complete"),
                Some(&cookie),
                Some(json!({ "code": "http://localhost:51121/oauth-callback?code=code-1&state=forged" })),
            ),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        // The CSRF check must happen before any token is requested.
        assert!(transport.requests().is_empty());
        assert!(list_accounts(&pool, &user.id, "antigravity").await.unwrap().is_empty());
    }

    // ------------------------------------------- reconnect: OAuth for an existing account row

    async fn start_claude_reconnect(state: &AppState, cookie: &str, account_id: &str) -> (String, String) {
        let res = call(
            state,
            request("POST", "/api/providers/claude-code/login", Some(cookie), Some(json!({ "account_id": account_id }))),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let json = body_json(res).await;
        let url = url::Url::parse(json["authorization_url"].as_str().unwrap()).unwrap();
        let oauth_state = url.query_pairs().find(|(k, _)| k == "state").unwrap().1.into_owned();
        (json["login_id"].as_str().unwrap().to_string(), oauth_state)
    }

    // ------------------------------------------------------------- OpenCode Go device OAuth

    fn device_answer(page: &str) -> Value {
        json!({ "device_code": "device-code", "user_code": "ABCD-EFGH", "verification_uri_complete": page, "expires_in": 600, "interval": 5 })
    }

    /// The token answer and the two identity reads an OpenCode Go completion makes.
    fn stub_opencode_login(transport: &Arc<MockTransport>, tokens: Value, orgs: Value) {
        transport.respond_json(StatusCode::OK, tokens);
        transport.respond_json(StatusCode::OK, json!({ "id": "user_1", "email": "me@example.com" }));
        transport.respond_json(StatusCode::OK, orgs);
    }

    async fn start_opencode_login(state: &AppState, transport: &Arc<MockTransport>, cookie: &str, body: Option<Value>) -> String {
        transport.respond_json(StatusCode::OK, device_answer("/console/device?code=ABCD-EFGH"));
        let res = call(state, request("POST", "/api/providers/opencode-go/login", Some(cookie), body)).await;
        assert_eq!(res.status(), StatusCode::OK);
        body_json(res).await["login_id"].as_str().unwrap().to_string()
    }

    async fn complete_opencode(state: &AppState, cookie: &str, login_id: &str) -> Response {
        call(state, request("POST", &format!("/api/providers/opencode-go/login/{login_id}/complete"), Some(cookie), None)).await
    }

    #[tokio::test]
    async fn opencode_go_login_asks_for_a_workspace_and_sends_the_browser_to_opencode_only() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;
        let start = || async { call(&state, request("POST", "/api/providers/opencode-go/login", Some(&cookie), None)).await };

        transport.respond_json(StatusCode::OK, device_answer("/console/device?code=ABCD-EFGH"));
        let res = start().await;
        assert_eq!(res.status(), StatusCode::OK);
        let json = body_json(res).await;
        assert_eq!(json["user_code"], "ABCD-EFGH");
        assert_eq!(json["verification_uri_complete"], "https://opencode.ai/console/device?code=ABCD-EFGH");
        assert_eq!(json["interval"], 5);
        let sent = &transport.requests()[0];
        assert_eq!(sent.url, "https://opencode.ai/console/auth/device/code");
        assert_eq!(sent.json(), json!({ "client_id": "opencode-cli", "supports_org_scope": true }));
        assert_eq!(count(&pool, "oauth_login_states").await, 1);

        for page in ["https://evil.example/device", "http://opencode.ai/device", "//evil.example", "https://x@opencode.ai/", "javascript:alert(1)", ""] {
            transport.respond_json(StatusCode::OK, device_answer(page));
            assert_eq!(start().await.status(), StatusCode::BAD_GATEWAY, "{page:?} is refused");
        }
        assert_eq!(count(&pool, "oauth_login_states").await, 1, "a refused start leaves nothing pending");
    }

    #[tokio::test]
    async fn opencode_go_complete_waits_then_binds_the_workspace_the_token_names() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let login_id = start_opencode_login(&state, &transport, &cookie, None).await;

        for code in ["authorization_pending", "slow_down"] {
            transport.respond_json(StatusCode::BAD_REQUEST, json!({ "error": code }));
            let res = complete_opencode(&state, &cookie, &login_id).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST);
            assert_eq!(body_json(res).await, json!({ "error": code }));
        }
        assert_eq!(
            transport.requests()[1].json(),
            json!({ "grant_type": "urn:ietf:params:oauth:grant-type:device_code", "device_code": "device-code", "client_id": "opencode-cli" })
        );

        stub_opencode_login(
            &transport,
            json!({ "access_token": "at", "refresh_token": "rt", "expires_in": 3600, "org_id": "wrk_b" }),
            json!([{ "id": "wrk_a", "name": "Alpha" }, { "id": "wrk_b", "name": "Beta" }]),
        );
        let res = complete_opencode(&state, &cookie, &login_id).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await["label"], "me@example.com (Beta)");
        let row = &list_accounts(&pool, &user.id, "opencode-go").await.unwrap()[0];
        assert_eq!(row.external_account_id.as_deref(), Some("wrk_b"));
        assert_eq!(
            serde_json::from_str::<Value>(row.account_meta_json.as_deref().unwrap()).unwrap(),
            json!({ "email": "me@example.com", "org_name": "Beta" })
        );
        let credential: StoredCredential =
            crate::crypto::token_crypto::decrypt_json(Some(TEST_TOKEN_KEY), &row.encrypted_payload).unwrap();
        assert_eq!((credential.access_token.as_str(), credential.refresh_token.as_deref()), ("at", Some("rt")));
        assert_eq!((credential.account_id.as_deref(), credential.client_id.as_deref()), (Some("wrk_b"), Some("opencode-cli")));
        assert!(credential.issued_at.is_some() && credential.expires_at.is_some());
        assert_eq!(count(&pool, "oauth_login_states").await, 0);
    }

    /// The tokens are spent the moment they are granted, so a failed identity read still binds them;
    /// with no workspace named, the first by name is taken.
    #[tokio::test]
    async fn opencode_go_complete_binds_without_a_named_workspace_or_an_identity() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;
        let tokens = json!({ "access_token": "at", "refresh_token": "rt", "expires_in": 3600 });

        let login_id = start_opencode_login(&state, &transport, &cookie, None).await;
        stub_opencode_login(&transport, tokens.clone(), json!([{ "id": "wrk_z", "name": "Zeta" }, { "id": "wrk_a", "name": "Alpha" }]));
        assert_eq!(body_json(complete_opencode(&state, &cookie, &login_id).await).await["label"], "me@example.com (Alpha)");

        let login_id = start_opencode_login(&state, &transport, &cookie, None).await;
        transport.respond_json(StatusCode::OK, tokens);
        for _ in 0..2 {
            transport.respond_json(StatusCode::INTERNAL_SERVER_ERROR, json!({}));
        }
        let res = complete_opencode(&state, &cookie, &login_id).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await["label"], "opencode-go");
    }

    #[tokio::test]
    async fn opencode_go_complete_drops_a_login_that_can_never_be_approved() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;
        for code in ["access_denied", "expired_token"] {
            let login_id = start_opencode_login(&state, &transport, &cookie, None).await;
            transport.respond_json(StatusCode::BAD_REQUEST, json!({ "error": code }));
            assert_eq!(body_json(complete_opencode(&state, &cookie, &login_id).await).await, json!({ "error": code }));
            assert_eq!(count(&pool, "oauth_login_states").await, 0);
            // The next poll says so without asking upstream again.
            let asked = transport.requests().len();
            assert_eq!(body_json(complete_opencode(&state, &cookie, &login_id).await).await, json!({ "error": "login expired; start again" }));
            assert_eq!(transport.requests().len(), asked);
        }
    }

    #[tokio::test]
    async fn an_opencode_go_reconnect_to_another_workspace_is_409_and_names_both() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_go", "opencode-go", 7, json!({ "email": "me@example.com", "org_name": "Alpha" })).await;
        sqlx::query("UPDATE upstream_accounts SET external_account_id = 'wrk_a', label = 'me@example.com (Alpha)' WHERE id = 'acc_go'")
            .execute(&pool)
            .await
            .unwrap();
        let login_id = start_opencode_login(&state, &transport, &cookie, Some(json!({ "account_id": "acc_go" }))).await;
        stub_opencode_login(
            &transport,
            json!({ "access_token": "at", "refresh_token": "rt", "expires_in": 3600, "org_id": "wrk_b" }),
            json!([{ "id": "wrk_a", "name": "Alpha" }, { "id": "wrk_b", "name": "Beta" }]),
        );
        let res = complete_opencode(&state, &cookie, &login_id).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert!(body_json(res).await["error"]
            .as_str()
            .unwrap()
            .starts_with("Signed in as me@example.com (Beta), but this row is me@example.com (Alpha)."));
    }

    #[tokio::test]
    async fn an_opencode_go_reconnect_that_names_no_workspace_leaves_the_row_as_it_was() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_go", "opencode-go", 7, json!({ "email": "me@example.com" })).await;
        sqlx::query("UPDATE upstream_accounts SET external_account_id = 'wrk_a' WHERE id = 'acc_go'").execute(&pool).await.unwrap();
        let before = stored_row(&pool, &user.id, "acc_go").await;
        let login_id = start_opencode_login(&state, &transport, &cookie, Some(json!({ "account_id": "acc_go" }))).await;
        stub_opencode_login(&transport, json!({ "access_token": "at", "refresh_token": "rt", "expires_in": 3600 }), json!([]));
        assert_eq!(complete_opencode(&state, &cookie, &login_id).await.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(stored_row(&pool, &user.id, "acc_go").await, before);
    }

    #[tokio::test]
    async fn two_opencode_go_workspaces_of_one_login_are_listed_apart() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        for (id, priority, org) in [("acc_a", 2, "Alpha"), ("acc_b", 1, "Beta")] {
            seed_account(&pool, &user.id, id, "opencode-go", priority, json!({ "email": "me@example.com", "org_name": org })).await;
            transport.respond_json(StatusCode::OK, json!({ "usage": { "rolling": { "status": "ok", "percent": 1 } } }));
        }
        set_account_custom_label(&pool, &user.id, "acc_b", Some("Work")).await.unwrap();
        let json = body_json(call(&state, request("GET", "/api/providers/opencode-go/accounts", Some(&cookie), None)).await).await;
        assert_eq!(json["accounts"][0]["label"], "me@example.com (Alpha)");
        assert_eq!(json["accounts"][1]["label"], "Work", "the user's own name still comes first");
    }

    /// The token exchange and the profile read a Claude Code completion makes.
    fn stub_claude_login(transport: &Arc<MockTransport>, account: Value) {
        for _ in 0..2 {
            let account = account.clone();
            transport.expect(move |req| {
                if req.url == crate::providers::claude_code::OAUTH_TOKEN {
                    Ok(UpstreamResponse::json(
                        StatusCode::OK,
                        // The sign-in itself ends in three days, as the provider states it.
                        &json!({
                            "access_token": "at-new",
                            "refresh_token": "rt-new",
                            "expires_in": 3600,
                            "refresh_token_expires_in": 259_200
                        }),
                    ))
                } else if req.url.contains("/api/oauth/profile") {
                    Ok(UpstreamResponse::json(StatusCode::OK, &json!({ "account": account })))
                } else {
                    panic!("unexpected upstream request {}", req.url)
                }
            });
        }
    }

    async fn complete_claude(state: &AppState, cookie: &str, login_id: &str, oauth_state: &str) -> Response {
        call(
            state,
            request(
                "POST",
                &format!("/api/providers/claude-code/login/{login_id}/complete"),
                Some(cookie),
                Some(json!({ "code": format!("code-1#{oauth_state}") })),
            ),
        )
        .await
    }

    async fn count(pool: &PgPool, table: &str) -> i64 {
        sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}")).fetch_one(pool).await.unwrap()
    }

    #[tokio::test]
    async fn a_reconnect_replaces_the_credential_in_place_and_keeps_the_rows_place() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let now = state.now_ms();
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, plan("team", TEAM_PREMIUM)).await;
        set_account_custom_label(&pool, &user.id, "acc_1", Some("Work")).await.unwrap();
        crate::pool::bench::mark_benched(&pool, &user.id, "claude-code", "acc_1", 60_000, "401", now)
            .await
            .unwrap();
        seed_snapshot(&pool, "acc_1", json!([{ "label": "5h", "utilization": 10 }]), Some("usage 401"), false).await;
        crate::pool::sign_in::mark_sign_in_rejected(&pool, &user.id, "claude-code", "acc_1", now).await.unwrap();
        seed_refresh_failure(&pool, "acc_1", Some(400), true, -1_000, now).await;
        acquire_refresh_lock(&pool, "acc_1").await.unwrap().unwrap();
        let before = stored_row(&pool, &user.id, "acc_1").await;

        let (login_id, oauth_state) = start_claude_reconnect(&state, &cookie, "acc_1").await;
        let pending: String = sqlx::query_scalar("SELECT payload_json FROM oauth_login_states WHERE id = $1")
            .bind(&login_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        let pending: Value = serde_json::from_str(&pending).unwrap();
        assert_eq!(pending["reconnect_account_id"], "acc_1");
        assert_eq!(pending["oauth_state"], oauth_state.as_str());

        // Same person, different case: still the same account.
        stub_claude_login(&transport, json!({ "email": "SEAT@example.com" }));
        let res = complete_claude(&state, &cookie, &login_id, &oauth_state).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({ "ok": true, "token_id": "acc_1", "label": "SEAT@example.com", "reconnected": true })
        );

        assert_eq!(count(&pool, "upstream_accounts").await, 1, "no new row");
        assert_eq!(count(&pool, "oauth_login_states").await, 0, "the pending login is consumed");
        let after = stored_row(&pool, &user.id, "acc_1").await;
        assert_eq!(after.priority, before.priority);
        assert_eq!(after.custom_label.as_deref(), Some("Work"));
        assert_eq!(after.created_at, before.created_at);
        assert_eq!(after.label.as_deref(), Some("SEAT@example.com"));
        assert!(after.bench_until.is_none() && after.bench_reason.is_none() && after.bench_scopes_json.is_none());
        assert!(after.usage_snapshot_json.is_none() && after.usage_fetched_at.is_none() && after.usage_fetching_at.is_none());
        assert!(after.refreshing_at.is_none());
        assert!(after.refresh_failure_json.is_none() && after.sign_in_rejected_at.is_none(), "a new sign-in starts clean");
        let credential: StoredCredential =
            crate::crypto::token_crypto::decrypt_json(Some(TEST_TOKEN_KEY), &after.encrypted_payload).unwrap();
        assert_eq!(credential.access_token, "at-new");
        assert_eq!(credential.refresh_token.as_deref(), Some("rt-new"));
        let ends = credential.refresh_expires_at.clone().expect("the sign-in's stated end is kept");
        let ends_in = parse_iso_ms(&ends).unwrap() - state.now_ms();
        assert!((259_000_000..=259_200_000).contains(&ends_in), "three days from the sign-in: {ends_in}");
        // The login's keys win; the plan facts it does not return (and its null display_name)
        // leave the stored ones alone.
        let meta: Value = serde_json::from_str(after.account_meta_json.as_deref().unwrap()).unwrap();
        assert_eq!(
            meta,
            json!({ "email": "SEAT@example.com", "plan_type": "team", "rate_limit_tier": TEAM_PREMIUM })
        );

        // The cleared cache means the next read fetches fresh usage and the status recomputes.
        let calls = stub_claude_usage(&transport, 1, "seat@example.com");
        let listed = claude_accounts(&state, &cookie, false).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(listed["accounts"][0]["status"], "active");
        // Three days is inside the week of notice, so the working row already says when it ends.
        assert_eq!(listed["accounts"][0]["sign_in_expires_at"], ends.as_str());

        // A month out it says nothing yet.
        let later = StoredCredential { refresh_expires_at: Some(iso_from_ms(state.now_ms() + 30 * 86_400_000)), ..credential };
        crate::pool::acquire::save_credential(&state, "acc_1", &later, None).await.unwrap();
        let listed = claude_accounts(&state, &cookie, false).await;
        assert_eq!(listed["accounts"][0]["sign_in_expires_at"], Value::Null);
    }

    #[tokio::test]
    async fn a_reconnect_signed_in_as_someone_else_is_409_and_leaves_the_row_untouched() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("seat@example.com")).await;
        let before = stored_row(&pool, &user.id, "acc_1").await;

        let (login_id, oauth_state) = start_claude_reconnect(&state, &cookie, "acc_1").await;
        stub_claude_login(&transport, json!({ "email": "other@example.com" }));
        let res = complete_claude(&state, &cookie, &login_id, &oauth_state).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(
            body_json(res).await,
            json!({ "error": "Signed in as other@example.com, but this row is seat@example.com. Sign in with seat@example.com, or use Add account for a different account." })
        );
        assert_eq!(stored_row(&pool, &user.id, "acc_1").await, before);
        assert_eq!(count(&pool, "upstream_accounts").await, 1);
        // The code is spent, so the pending login is consumed either way.
        assert_eq!(count(&pool, "oauth_login_states").await, 0);
    }

    #[tokio::test]
    async fn a_reconnect_compares_the_profile_email_not_its_display_name() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        // The usage read stores the profile's real email, so that is what the row holds.
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("seat@example.com")).await;

        let (login_id, oauth_state) = start_claude_reconnect(&state, &cookie, "acc_1").await;
        stub_claude_login(&transport, json!({ "email": "seat@example.com", "display_name": "Seat" }));
        let res = complete_claude(&state, &cookie, &login_id, &oauth_state).await;
        assert_eq!(res.status(), StatusCode::OK);
        let meta: Value =
            serde_json::from_str(stored_row(&pool, &user.id, "acc_1").await.account_meta_json.as_deref().unwrap()).unwrap();
        assert_eq!((&meta["email"], &meta["display_name"]), (&json!("seat@example.com"), &json!("Seat")));
    }

    #[tokio::test]
    async fn a_codex_reconnect_to_a_different_chatgpt_account_is_409() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_codex", "codex", 7, json!({})).await;
        sqlx::query("UPDATE upstream_accounts SET external_account_id = 'account-123' WHERE id = 'acc_codex'")
            .execute(&pool)
            .await
            .unwrap();
        let before = stored_row(&pool, &user.id, "acc_codex").await;
        // The pending row the codex start writes for a reconnect, extra key included.
        insert_provider_state(
            &pool,
            "login_reconnect",
            &user.id,
            "codex",
            &json!({
                "client_id": "codex-client",
                "device_auth_id": "device-auth-id",
                "user_code": "ABCD-EFGH",
                "reconnect_account_id": "acc_codex",
            })
            .to_string(),
            &iso_from_ms(crate::app::now_ms() + 60_000),
        )
        .await
        .unwrap();
        let jwt = codex_jwt(json!({ "https://api.openai.com/auth": { "chatgpt_account_id": "account-999" } }));
        transport.respond_json(StatusCode::OK, json!({ "authorization_code": "code", "code_verifier": "verifier" }));
        let token_body = json!({ "access_token": jwt, "refresh_token": "rt" });
        transport.expect(move |_| Ok(UpstreamResponse::json(StatusCode::OK, &token_body)));
        for _ in 0..2 {
            transport.expect(|_| Ok(UpstreamResponse::from_bytes(StatusCode::FORBIDDEN, Default::default(), "walled")));
        }

        let res =
            call(&state, request("POST", "/api/providers/codex/login/login_reconnect/complete", Some(&cookie), None)).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert!(body_json(res).await["error"].as_str().unwrap().starts_with("Signed in as account-999, but this row is account-123."));
        assert_eq!(stored_row(&pool, &user.id, "acc_codex").await, before);
        assert_eq!(count(&pool, "upstream_accounts").await, 1);
    }

    #[tokio::test]
    async fn a_reconnect_whose_row_was_removed_meanwhile_is_404_and_binds_nothing() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("seat@example.com")).await;

        let (login_id, oauth_state) = start_claude_reconnect(&state, &cookie, "acc_1").await;
        remove_account(&pool, &user.id, "acc_1").await.unwrap();
        stub_claude_login(&transport, json!({ "email": "seat@example.com" }));
        let res = complete_claude(&state, &cookie, &login_id, &oauth_state).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert_eq!(body_json(res).await, json!({ "error": "account was removed; add it again" }));
        assert_eq!(count(&pool, "upstream_accounts").await, 0);
    }

    #[tokio::test]
    async fn a_reconnect_start_refuses_a_row_that_is_not_the_callers_for_this_provider() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = state_with_extension(pool.clone(), transport.clone(), borrowing_extension(true));
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let other = insert_user(&pool, "user_2@example.com").await;
        seed_account(&pool, &other.id, "acc_theirs", "claude-code", 7, account_meta("o@example.com")).await;
        seed_account(&pool, &user.id, "acc_grok", "grok", 7, account_meta("g@example.com")).await;

        for (path, id) in [
            ("/api/providers/claude-code/login", "acc_theirs"),
            ("/api/providers/claude-code/login", "acc_grok"),
            ("/api/providers/claude-code/login", "acc_missing"),
        ] {
            let res = call(&state, request("POST", path, Some(&cookie), Some(json!({ "account_id": id })))).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{id}");
            assert_eq!(body_json(res).await, json!({ "error": "not found" }));
        }
        // A row shared with the caller is the owner's to re-sign.
        let shared =
            call(&state, request("POST", "/api/providers/grok/login", Some(&cookie), Some(json!({ "account_id": "shared_1" }))))
                .await;
        assert_eq!(shared.status(), StatusCode::FORBIDDEN);
        assert_eq!(body_json(shared).await, json!({ "error": "forbidden" }));
        let typed =
            call(&state, request("POST", "/api/providers/claude-code/login", Some(&cookie), Some(json!({ "account_id": 7 }))))
                .await;
        assert_eq!(typed.status(), StatusCode::BAD_REQUEST);

        assert_eq!(count(&pool, "oauth_login_states").await, 0, "no pending login was started");
        assert!(transport.requests().is_empty(), "refused before any upstream call");
    }
}
