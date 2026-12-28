//! `/api/providers`, the session-authenticated surface behind the admin Providers page
//! (docs/admin-ui.md § Providers page). The account list with its computed status dot is
//! [`accounts`], the provider sign-in flows are [`login`] (docs/auth.md § Provider accounts), and
//! what changes one account or one pool is here. A decrypted credential never leaves this module.

mod accounts;
mod login;
#[cfg(test)]
mod test_support;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use serde_json::{json, Map, Value};

use crate::auth::session::SessionUser;
use crate::crypto::token_crypto::encrypt_json;
use crate::db::accounts::{
    get_account, insert_account, list_accounts, remove_account, set_account_priorities, update_account_settings,
    AccountRow, AccountSettingsUpdate, NewAccount,
};
use crate::db::cli::get_cli_provider_by_slug;
use crate::db::custom_providers::get_custom_provider_by_slug;
use crate::db::provider_settings::set_provider_strategy;
use crate::http::errors::{admin_error as error, internal_error};
use crate::pool::bench::clear_bench;
use crate::pool::extension::ListSharedOptions;
use crate::pool::{SharedAccount, StoredCredential};
use crate::providers::registry::get_adapter;
use crate::providers::ProviderId;
use crate::routing::strategy::DEFAULT_STRATEGY;
use crate::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/{provider}", patch(set_strategy))
        .route("/{provider}/accounts", get(accounts::list))
        .route("/{provider}/accounts/import", post(import_account))
        .route("/{provider}/accounts/order", put(reorder))
        .route("/{provider}/accounts/{id}", patch(patch_account).delete(delete_account))
        .route("/{provider}/accounts/{id}/unpause", post(unpause))
        .route("/{provider}/login", post(login::start))
        .route("/{provider}/login/{id}/complete", post(login::complete))
}

fn invalid_provider() -> Response {
    error(StatusCode::BAD_REQUEST, "invalid provider")
}

/// The request body as JSON, or `None` when it is absent or unparsable.
fn parse_body(bytes: &Bytes) -> Option<Value> {
    serde_json::from_slice(bytes).ok()
}

/// A body that is absent, unparsable or not an object reads as `{}`.
fn object_body(bytes: &Bytes) -> Map<String, Value> {
    match parse_body(bytes) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// The row's `account_meta_json` object, without the usage snapshot's newer facts.
fn meta_object(row: &AccountRow) -> Option<Map<String, Value>> {
    let raw = row.account_meta_json.as_deref()?;
    match serde_json::from_str(raw) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// The rows other users share with this viewer for one builtin provider
/// (docs/extensions.md § "Pool extension"). Always `[]` with no pool extension — no
/// extension, no cross-user lookup anywhere in the core.
async fn shared_accounts(
    cx: &AppState,
    user_id: &str,
    provider: Option<ProviderId>,
    options: ListSharedOptions,
) -> Vec<SharedAccount> {
    let (Some(ext), Some(provider)) = (cx.pool_extension(), provider) else { return Vec::new() };
    ext.list_shared(cx, user_id, provider, options).await.unwrap_or_default()
}

// ---------------------------------------------------------------- PATCH /:provider

/// Sets the pool's routing strategy (docs/providers.md § Routing module): body `{strategy}`,
/// only `ordered` accepted today. Upserts `provider_settings` — a missing row means `ordered`,
/// so this is the only writer of that table.
async fn set_strategy(
    State(state): State<AppState>,
    session: SessionUser,
    Path(provider): Path<String>,
    body: Bytes,
) -> Response {
    let Some(provider) = ProviderId::parse(&provider) else { return invalid_provider() };
    let Some(body) = parse_body(&body) else {
        return error(StatusCode::BAD_REQUEST, "invalid strategy");
    };
    let raw = body.get("strategy").and_then(Value::as_str);
    if raw != Some(DEFAULT_STRATEGY) {
        return error(StatusCode::BAD_REQUEST, &format!("strategy must be \"{DEFAULT_STRATEGY}\""));
    }
    if set_provider_strategy(state.pool(), &session.user.id, provider.as_str(), DEFAULT_STRATEGY).await.is_err() {
        return internal_error();
    }
    Json(json!({ "ok": true, "strategy": DEFAULT_STRATEGY })).into_response()
}

// ------------------------------------------------------- PATCH /:provider/accounts/:id

async fn patch_account(
    State(state): State<AppState>,
    session: SessionUser,
    Path((provider, id)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let Some(Value::Object(body)) = parse_body(&body) else {
        return error(StatusCode::BAD_REQUEST, "invalid body");
    };
    // Outer `None` = field absent, keep the stored value; `Some(None)` = clear.
    let custom_label: Option<Option<String>> = match body.get("custom_label") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Some(None)
            } else if trimmed.chars().count() > 64 {
                return error(StatusCode::BAD_REQUEST, "custom_label too long");
            } else {
                Some(Some(trimmed.to_string()))
            }
        }
        Some(_) => return error(StatusCode::BAD_REQUEST, "invalid custom_label"),
    };
    let mut flags = [None, None, None, None];
    for (slot, key) in
        flags.iter_mut().zip(["allow_credits", "strip_fast_mode", "strip_claude_code_line", "force_cache_ttl_1h"])
    {
        *slot = match body.get(key) {
            None => None,
            Some(Value::Bool(b)) => Some(*b),
            Some(_) => return error(StatusCode::BAD_REQUEST, &format!("invalid {key}")),
        };
    }
    let [allow_credits, strip_fast_mode, strip_claude_code_line, force_cache_ttl_1h] = flags;
    // Outer `None` = field absent, keep stored value; `Some(None)` = clear (`null` or `{}`).
    let request_body_json: Option<Option<String>> = match body.get("request_body") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::Object(map)) if map.is_empty() => Some(None),
        Some(Value::Object(map)) => {
            let Ok(serialized) = serde_json::to_string(map) else {
                return error(StatusCode::BAD_REQUEST, "invalid request_body");
            };
            if serialized.len() > crate::proxy::request_edits::MAX_REQUEST_BODY_BYTES {
                return error(StatusCode::BAD_REQUEST, "request_body too large");
            }
            Some(Some(serialized))
        }
        Some(_) => return error(StatusCode::BAD_REQUEST, "invalid request_body"),
    };
    if custom_label.is_none() && flags.iter().all(Option::is_none) && request_body_json.is_none() {
        return error(StatusCode::BAD_REQUEST, "nothing to update");
    }
    let builtin = ProviderId::parse(&provider);
    // Spillover spends paid credits and needs the adapter's stored `credits` fact, so only an
    // adapter that declares it may opt in (docs/providers.md § Codex "Credit spillover").
    if allow_credits.is_some() && !builtin.is_some_and(|p| get_adapter(p).supports_credit_spillover()) {
        return error(StatusCode::BAD_REQUEST, "allow_credits is not supported for this provider");
    }
    // Both adapters build the upstream body field by field and never carry a fast-mode field,
    // so the switch would promise something it cannot do (docs/providers.md § Request edits).
    if strip_fast_mode.is_some() && matches!(builtin, Some(ProviderId::Grok | ProviderId::Antigravity)) {
        return error(StatusCode::BAD_REQUEST, "strip_fast_mode is not supported for this provider");
    }
    // Custom request fields are for custom endpoints and CLI providers only — builtin adapters
    // own their upstream wire shape (docs/providers.md § Request edits).
    if request_body_json.is_some() && builtin.is_some() {
        return error(StatusCode::BAD_REQUEST, "request_body is not supported for this provider");
    }
    // Only an upstream that reads Anthropic `cache_control` gets anything from the cache TTL: a
    // conversion to any other wire drops the markers (docs/providers.md § Request edits). A slug
    // that is not one of the caller's endpoints or CLI providers goes on to the row's 404.
    if force_cache_ttl_1h.is_some() {
        let anthropic = match builtin {
            Some(builtin) => builtin == ProviderId::ClaudeCode,
            None => {
                let user_id = &session.user.id;
                let format = match get_custom_provider_by_slug(state.pool(), user_id, &provider).await {
                    Err(_) => return internal_error(),
                    Ok(Some(row)) => Some(row.format),
                    Ok(None) => match get_cli_provider_by_slug(state.pool(), user_id, &provider).await {
                        Err(_) => return internal_error(),
                        Ok(row) => row.map(|r| r.format),
                    },
                };
                format.is_none_or(|f| f == "anthropic")
            }
        };
        if !anthropic {
            return error(StatusCode::BAD_REQUEST, "force_cache_ttl_1h is not supported for this provider");
        }
    }

    // A flag or custom body is checked against the path's provider above, so the row must be
    // that provider's too. For a custom endpoint or CLI provider the path is its slug, which
    // only its owner's rows carry.
    let provider_scope = (flags.iter().any(Option::is_some) || request_body_json.is_some()).then_some(provider.as_str());
    let update = AccountSettingsUpdate {
        custom_label: custom_label.as_ref().map(Option::as_deref),
        allow_credits,
        strip_fast_mode,
        strip_claude_code_line,
        force_cache_ttl_1h,
        request_body_json: request_body_json.as_ref().map(Option::as_deref),
    };
    match update_account_settings(state.pool(), &session.user.id, &id, provider_scope, update).await {
        Err(_) => internal_error(),
        Ok(Some(stored)) => Json(json!({
            "ok": true,
            "custom_label": stored.custom_label,
            "allow_credits": stored.allow_credits,
            "strip_fast_mode": stored.strip_fast_mode,
            "strip_claude_code_line": stored.strip_claude_code_line,
            "force_cache_ttl_1h": stored.force_cache_ttl_1h,
            "request_body": crate::proxy::request_edits::parse_request_body_json(stored.request_body_json.as_deref()).map(Value::Object),
        }))
        .into_response(),
        // A row the viewer borrows exists, but changing it is the owner's right.
        Ok(None) => forbidden_or_not_found(&state, &session.user.id, &provider, &id).await,
    }
}

/// For an id that is not the caller's own: a row the viewer borrows rather than owns is the
/// owner's alone to change (403); anything else is a 404.
async fn forbidden_or_not_found(state: &AppState, user_id: &str, provider: &str, id: &str) -> Response {
    let shared = shared_accounts(state, user_id, ProviderId::parse(provider), ListSharedOptions::default()).await;
    if shared.iter().any(|s| s.account.id == id) {
        return error(StatusCode::FORBIDDEN, "forbidden");
    }
    error(StatusCode::NOT_FOUND, "not found")
}

// ------------------------------------------------------- PUT /:provider/accounts/order

/// Rewrites the viewer's whole pool order for one provider: body `{ids}` lists **every** row of
/// the merged pool — own and borrowed — exactly once, first routed first. Own rows take their
/// new value on `upstream_accounts.priority`; a borrowed row is ordered through
/// `set_shared_priority`, inside the viewer's pool only, never the owner's (docs/extensions.md
/// § "Pool extension"). Priorities are renumbered `n..1`, so a later bind (`MAX + 1`) still
/// lands on top.
async fn reorder(
    State(state): State<AppState>,
    session: SessionUser,
    Path(provider): Path<String>,
    body: Bytes,
) -> Response {
    let Some(provider) = ProviderId::parse(&provider) else { return invalid_provider() };
    let user_id = &session.user.id;
    let ids: Option<Vec<String>> = object_body(&body)
        .get("ids")
        .and_then(Value::as_array)
        .and_then(|list| list.iter().map(|v| v.as_str().map(str::to_string)).collect());
    let Some(ids) = ids else { return error(StatusCode::BAD_REQUEST, "ids must be an array of account ids") };

    let Ok(own) = list_accounts(state.pool(), user_id, provider.as_str()).await else {
        return internal_error();
    };
    let shared = shared_accounts(&state, user_id, Some(provider), ListSharedOptions::default()).await;
    let mut expected: Vec<&str> =
        own.iter().map(|a| a.id.as_str()).chain(shared.iter().map(|s| s.account.id.as_str())).collect();
    let mut sent: Vec<&str> = ids.iter().map(String::as_str).collect();
    expected.sort_unstable();
    sent.sort_unstable();
    if expected != sent {
        return error(StatusCode::BAD_REQUEST, "ids must list every account of this pool exactly once");
    }

    let total = ids.len() as i32;
    let ranked = || ids.iter().enumerate().map(|(i, id)| (id, total - i as i32));
    let own_priorities: Vec<(String, i32)> =
        ranked().filter(|(id, _)| own.iter().any(|a| &a.id == *id)).map(|(id, p)| (id.clone(), p)).collect();
    if set_account_priorities(state.pool(), user_id, &own_priorities).await.is_err() {
        return internal_error();
    }
    for (id, priority) in ranked().filter(|(id, _)| shared.iter().any(|s| &s.account.id == *id)) {
        let Some(ext) = state.pool_extension() else { return internal_error() };
        match ext.set_shared_priority(&state, user_id, id, priority).await {
            Ok(true) => {}
            // The share was withdrawn between the read above and this write.
            Ok(false) => return error(StatusCode::CONFLICT, "the pool changed; reload and try again"),
            Err(_) => return internal_error(),
        }
    }
    Json(json!({ "ok": true })).into_response()
}

// ------------------------------------------------ POST /:provider/accounts/:id/unpause

async fn unpause(
    State(state): State<AppState>,
    session: SessionUser,
    Path((provider, id)): Path<(String, String)>,
) -> Response {
    let Some(provider) = ProviderId::parse(&provider) else { return invalid_provider() };
    let user_id = &session.user.id;
    let row = match get_account(state.pool(), user_id, &id).await {
        Ok(row) => row,
        Err(_) => return internal_error(),
    };
    let Some(row) = row.filter(|r| r.provider == provider.as_str()) else {
        // Unpausing someone else's account is the owner's call, not a borrower's.
        return forbidden_or_not_found(&state, user_id, provider.as_str(), &id).await;
    };
    if clear_bench(state.pool(), user_id, provider.as_str(), &row.id).await.is_err() {
        return internal_error();
    }
    Json(json!({ "ok": true })).into_response()
}

// ------------------------------------------------------ DELETE /:provider/accounts/:id

async fn delete_account(
    State(state): State<AppState>,
    session: SessionUser,
    Path((provider, id)): Path<(String, String)>,
) -> Response {
    let Some(provider) = ProviderId::parse(&provider) else { return invalid_provider() };
    let user_id = &session.user.id;
    // A custom endpoint's or CLI provider's key row is removed with its provider, never here.
    let owned = match get_account(state.pool(), user_id, &id).await {
        Ok(row) => row.is_some_and(|r| r.provider == provider.as_str()),
        Err(_) => return internal_error(),
    };
    if !owned {
        // Only the owner can unbind an account the viewer merely borrows.
        return forbidden_or_not_found(&state, user_id, provider.as_str(), &id).await;
    }
    match remove_account(state.pool(), user_id, &id).await {
        Err(_) => internal_error(),
        Ok(true) => Json(json!({ "ok": true })).into_response(),
        Ok(false) => forbidden_or_not_found(&state, user_id, provider.as_str(), &id).await,
    }
}

// ------------------------------------------------- POST /:provider/accounts/import

/// Manual credential ingest for bootstrapping / tests (session required).
async fn import_account(
    State(state): State<AppState>,
    session: SessionUser,
    Path(provider): Path<String>,
    body: Bytes,
) -> Response {
    let Some(provider) = ProviderId::parse(&provider) else { return invalid_provider() };
    if state.config().token_encryption_key.is_none() {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "TOKEN_ENCRYPTION_KEY not configured");
    }
    let body = object_body(&body);
    let text = |key: &str| body.get(key).and_then(Value::as_str).map(str::to_string);
    let Some(access_token) = text("access_token").filter(|s| !s.is_empty()) else {
        return error(StatusCode::BAD_REQUEST, "access_token required");
    };
    let email = text("email");
    let account_id = text("account_id");
    let credential = StoredCredential {
        access_token,
        refresh_token: text("refresh_token"),
        expires_at: text("expires_at"),
        account_id: account_id.clone(),
        email: email.clone(),
        client_id: text("client_id"),
        token_endpoint: text("token_endpoint"),
        extra: None,
        issued_at: None,
        refresh_expires_at: None,
    };
    let Ok(encrypted) = encrypt_json(state.config().token_encryption_key.as_deref(), &credential) else {
        return internal_error();
    };
    let meta = json!({ "email": email }).to_string();
    let label = text("label").or(email);
    match insert_account(
        state.pool(),
        NewAccount {
            user_id: &session.user.id,
            provider: provider.as_str(),
            encrypted_payload: &encrypted,
            label: label.as_deref(),
            external_account_id: account_id.as_deref(),
            account_meta_json: Some(&meta),
            priority: None,
        },
    )
    .await
    {
        Ok(row) => Json(json!({ "ok": true, "id": row.id })).into_response(),
        Err(_) => internal_error(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::test_support::*;
    use crate::db::test_support::{TEST_TOKEN_KEY, insert_user, skip_without_db, test_pool, test_state};
    use crate::upstream::MockTransport;
    use sqlx::PgPool;
    use std::sync::Arc;

    // ------------------------------------------- PATCH /:provider/accounts/:id custom_label

    #[tokio::test]
    async fn sets_a_custom_label_and_the_list_returns_it_as_label_and_custom_label() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("stored@example.com")).await;
        let before = stored_row(&pool, &user.id, "acc_1").await;

        let patch = call(
            &state,
            request("PATCH", "/api/providers/claude-code/accounts/acc_1", Some(&cookie), Some(json!({ "custom_label": "  Work Claude  " }))),
        )
        .await;
        assert_eq!(patch.status(), StatusCode::OK);
        assert_eq!(body_json(patch).await, json!({ "ok": true, "custom_label": "Work Claude", "allow_credits": false, "strip_fast_mode": false, "strip_claude_code_line": false, "force_cache_ttl_1h": false, "request_body": null }));

        let after = stored_row(&pool, &user.id, "acc_1").await;
        assert_eq!(after.custom_label.as_deref(), Some("Work Claude"));
        assert_eq!(after.label, before.label);
        assert_eq!(after.priority, before.priority);
        assert_eq!(after.encrypted_payload, before.encrypted_payload);
        assert_eq!(after.account_meta_json, before.account_meta_json);

        stub_claude_usage(&transport, 1, "upstream@example.com");
        let get = call(&state, request("GET", "/api/providers/claude-code/accounts", Some(&cookie), None)).await;
        assert_eq!(get.status(), StatusCode::OK);
        let json = body_json(get).await;
        assert_eq!(json["accounts"][0]["label"], "Work Claude");
        assert_eq!(json["accounts"][0]["custom_label"], "Work Claude");
        assert_eq!(json["accounts"][0]["account"]["email"], "upstream@example.com");
    }

    #[tokio::test]
    async fn a_custom_label_survives_an_identity_sync_on_the_next_read() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("stored@example.com")).await;

        let patch = call(
            &state,
            request("PATCH", "/api/providers/claude-code/accounts/acc_1", Some(&cookie), Some(json!({ "custom_label": "Keep this name" }))),
        )
        .await;
        assert_eq!(patch.status(), StatusCode::OK);

        stub_claude_usage(&transport, 1, "first@example.com");
        call(&state, request("GET", "/api/providers/claude-code/accounts", Some(&cookie), None)).await;
        stub_claude_usage(&transport, 1, "changed@example.com");
        // ?refresh=true: the identity sync under test only runs on a live fetch, and a plain
        // second read inside the TTL is served from the usage cache.
        let get = call(&state, request("GET", "/api/providers/claude-code/accounts?refresh=true", Some(&cookie), None)).await;

        let json = body_json(get).await;
        assert_eq!(json["accounts"][0]["label"], "Keep this name");
        assert_eq!(json["accounts"][0]["custom_label"], "Keep this name");
        assert_eq!(json["accounts"][0]["account"]["email"], "changed@example.com");
        let row = stored_row(&pool, &user.id, "acc_1").await;
        assert_eq!(row.label.as_deref(), Some("changed@example.com"));
        assert_eq!(row.custom_label.as_deref(), Some("Keep this name"));
    }

    #[tokio::test]
    async fn null_and_the_empty_string_both_clear_the_custom_label() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("stored@example.com")).await;
        stub_claude_usage(&transport, 2, "fallback@example.com");

        let uri = "/api/providers/claude-code/accounts/acc_1";
        assert_eq!(
            call(&state, request("PATCH", uri, Some(&cookie), Some(json!({ "custom_label": "Temporary name" })))).await.status(),
            StatusCode::OK
        );
        let cleared = call(&state, request("PATCH", uri, Some(&cookie), Some(json!({ "custom_label": null })))).await;
        assert_eq!(cleared.status(), StatusCode::OK);
        assert_eq!(body_json(cleared).await, json!({ "ok": true, "custom_label": null, "allow_credits": false, "strip_fast_mode": false, "strip_claude_code_line": false, "force_cache_ttl_1h": false, "request_body": null }));
        let listed = call(&state, request("GET", "/api/providers/claude-code/accounts", Some(&cookie), None)).await;
        let json = body_json(listed).await;
        assert_eq!(json["accounts"][0]["label"], "fallback@example.com");
        assert_eq!(json["accounts"][0]["custom_label"], Value::Null);

        assert_eq!(
            call(&state, request("PATCH", uri, Some(&cookie), Some(json!({ "custom_label": "Temporary again" })))).await.status(),
            StatusCode::OK
        );
        let cleared = call(&state, request("PATCH", uri, Some(&cookie), Some(json!({ "custom_label": "" })))).await;
        assert_eq!(cleared.status(), StatusCode::OK);
        assert_eq!(body_json(cleared).await, json!({ "ok": true, "custom_label": null, "allow_credits": false, "strip_fast_mode": false, "strip_claude_code_line": false, "force_cache_ttl_1h": false, "request_body": null }));
        let listed = call(&state, request("GET", "/api/providers/claude-code/accounts?refresh=true", Some(&cookie), None)).await;
        let json = body_json(listed).await;
        assert_eq!(json["accounts"][0]["label"], "fallback@example.com");
        assert_eq!(json["accounts"][0]["custom_label"], Value::Null);
    }

    #[tokio::test]
    async fn a_bad_custom_label_is_refused_and_never_crosses_users() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("stored@example.com")).await;
        let uri = "/api/providers/claude-code/accounts/acc_1";

        let long = call(&state, request("PATCH", uri, Some(&cookie), Some(json!({ "custom_label": "x".repeat(65) })))).await;
        assert_eq!(long.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(long).await, json!({ "error": "custom_label too long" }));

        let typed = call(&state, request("PATCH", uri, Some(&cookie), Some(json!({ "custom_label": 42 })))).await;
        assert_eq!(typed.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(typed).await, json!({ "error": "invalid custom_label" }));

        // Another user's account id is a 404, never an edit.
        let other = insert_user(&pool, "user_2@example.com").await;
        seed_account(&pool, &other.id, "acc_user_2", "claude-code", 7, account_meta("other@example.com")).await;
        let theirs = call(
            &state,
            request("PATCH", "/api/providers/claude-code/accounts/acc_user_2", Some(&cookie), Some(json!({ "custom_label": "not yours" }))),
        )
        .await;
        assert_eq!(theirs.status(), StatusCode::NOT_FOUND);
        assert_eq!(stored_row(&pool, &other.id, "acc_user_2").await.custom_label, None);

        // And the whole group requires a session.
        let anon = call(&state, request("PATCH", uri, None, Some(json!({ "custom_label": "no session" })))).await;
        assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);
    }

    // ------------------------------------------- PATCH /:provider/accounts/:id allow_credits

    #[tokio::test]
    async fn allow_credits_on_an_own_codex_row_persists_without_touching_custom_label() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "codex", 7, account_meta("seat@example.com")).await;
        let uri = "/api/providers/codex/accounts/acc_1";
        call(&state, request("PATCH", uri, Some(&cookie), Some(json!({ "custom_label": "Work" })))).await;
        let before = stored_row(&pool, &user.id, "acc_1").await;
        assert!(!before.allow_credits, "spillover defaults off");

        let on = call(&state, request("PATCH", uri, Some(&cookie), Some(json!({ "allow_credits": true })))).await;
        assert_eq!(on.status(), StatusCode::OK);
        assert_eq!(body_json(on).await, json!({ "ok": true, "custom_label": "Work", "allow_credits": true, "strip_fast_mode": false, "strip_claude_code_line": false, "force_cache_ttl_1h": false, "request_body": null }));
        let after = stored_row(&pool, &user.id, "acc_1").await;
        assert!(after.allow_credits);
        assert_eq!(after.custom_label.as_deref(), Some("Work"));
        assert_eq!((after.label, after.priority, after.encrypted_payload), (before.label, before.priority, before.encrypted_payload));

        // And the reverse: a rename alone leaves the opt-in as stored.
        let renamed = call(&state, request("PATCH", uri, Some(&cookie), Some(json!({ "custom_label": null })))).await;
        assert_eq!(body_json(renamed).await, json!({ "ok": true, "custom_label": null, "allow_credits": true, "strip_fast_mode": false, "strip_claude_code_line": false, "force_cache_ttl_1h": false, "request_body": null }));
        assert!(stored_row(&pool, &user.id, "acc_1").await.allow_credits);

        let both =
            call(&state, request("PATCH", uri, Some(&cookie), Some(json!({ "custom_label": "Both", "allow_credits": false })))).await;
        assert_eq!(body_json(both).await, json!({ "ok": true, "custom_label": "Both", "allow_credits": false, "strip_fast_mode": false, "strip_claude_code_line": false, "force_cache_ttl_1h": false, "request_body": null }));

        for (body, message) in [
            (json!({}), "nothing to update"),
            (json!({ "allow_credits": "yes" }), "invalid allow_credits"),
            (json!([true]), "invalid body"),
        ] {
            let res = call(&state, request("PATCH", uri, Some(&cookie), Some(body))).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST);
            assert_eq!(body_json(res).await, json!({ "error": message }));
        }
        let row = stored_row(&pool, &user.id, "acc_1").await;
        assert_eq!((row.custom_label.as_deref(), row.allow_credits), (Some("Both"), false));
    }

    #[tokio::test]
    async fn allow_credits_is_refused_on_a_provider_without_spillover() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_claude", "claude-code", 7, account_meta("seat@example.com")).await;

        let res = call(
            &state,
            request("PATCH", "/api/providers/claude-code/accounts/acc_claude", Some(&cookie), Some(json!({ "allow_credits": true, "custom_label": "x" }))),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(res).await, json!({ "error": "allow_credits is not supported for this provider" }));
        let row = stored_row(&pool, &user.id, "acc_claude").await;
        assert_eq!((row.custom_label, row.allow_credits), (None, false), "a refused body writes nothing");

        // A codex path cannot flip a claude-code row either.
        let crossed = call(
            &state,
            request("PATCH", "/api/providers/codex/accounts/acc_claude", Some(&cookie), Some(json!({ "allow_credits": true }))),
        )
        .await;
        assert_eq!(crossed.status(), StatusCode::NOT_FOUND);
        assert!(!stored_row(&pool, &user.id, "acc_claude").await.allow_credits);
    }

    #[tokio::test]
    async fn allow_credits_on_a_shared_codex_row_is_403() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let mut row = borrowed_row("shared_codex", "user_2");
        row.provider = "codex".into();
        let ext = Arc::new(FakeExtension {
            shared_provider: Some(ProviderId::Codex),
            shared: vec![SharedAccount { account: row, priority: 3, share: share_info(), usage: None }],
            ..Default::default()
        });
        let state = state_with_extension(pool.clone(), MockTransport::new(), ext);
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;

        let res = call(
            &state,
            request("PATCH", "/api/providers/codex/accounts/shared_codex", Some(&cookie), Some(json!({ "allow_credits": true }))),
        )
        .await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert_eq!(body_json(res).await, json!({ "error": "forbidden" }));
    }

    // ----------------------------------------------------------------- PATCH /:provider

    #[tokio::test]
    async fn the_strategy_write_accepts_only_ordered_and_upserts_one_row() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;

        let anon = call(&state, request("PATCH", "/api/providers/claude-code", None, Some(json!({ "strategy": "ordered" })))).await;
        assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);

        let bad_provider =
            call(&state, request("PATCH", "/api/providers/not-a-provider", Some(&cookie), Some(json!({ "strategy": "ordered" })))).await;
        assert_eq!(bad_provider.status(), StatusCode::BAD_REQUEST);

        let ok = call(&state, request("PATCH", "/api/providers/claude-code", Some(&cookie), Some(json!({ "strategy": "ordered" })))).await;
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(body_json(ok).await, json!({ "ok": true, "strategy": "ordered" }));
        let rows: Vec<(String, String, String)> =
            sqlx::query_as("SELECT user_id, provider, strategy FROM provider_settings").fetch_all(&pool).await.unwrap();
        assert_eq!(rows, vec![(user.id.clone(), "claude-code".to_string(), "ordered".to_string())]);

        // A second PATCH updates the existing row rather than inserting a duplicate.
        call(&state, request("PATCH", "/api/providers/claude-code", Some(&cookie), Some(json!({ "strategy": "ordered" })))).await;
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider_settings").fetch_one(&pool).await.unwrap();
        assert_eq!(count, 1);

        // Any other value is refused and writes nothing new.
        let other = call(
            &state,
            request("PATCH", "/api/providers/grok", Some(&cookie), Some(json!({ "strategy": "usage-balanced" }))),
        )
        .await;
        assert_eq!(other.status(), StatusCode::BAD_REQUEST);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider_settings").fetch_one(&pool).await.unwrap();
        assert_eq!(count, 1);
    }

    // ------------------------------------- PATCH /:provider/accounts/:id request edits

    #[tokio::test]
    async fn each_account_keeps_its_own_switches_and_the_list_reads_them_back() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 2, account_meta("one@example.com")).await;
        seed_account(&pool, &user.id, "acc_2", "claude-code", 1, account_meta("two@example.com")).await;
        let patch = |body: Value| request("PATCH", "/api/providers/claude-code/accounts/acc_1", Some(&cookie), Some(body));

        let fast = call(&state, patch(json!({ "strip_fast_mode": true }))).await;
        assert_eq!(fast.status(), StatusCode::OK);
        assert_eq!(
            body_json(fast).await,
            json!({ "ok": true, "custom_label": null, "allow_credits": false, "strip_fast_mode": true, "strip_claude_code_line": false, "force_cache_ttl_1h": false, "request_body": null })
        );
        let line = call(&state, patch(json!({ "strip_claude_code_line": true }))).await;
        assert_eq!(body_json(line).await["strip_fast_mode"], true, "a write keeps the switch it was not sent");
        let one = stored_row(&pool, &user.id, "acc_1").await;
        assert_eq!((one.strip_fast_mode, one.strip_claude_code_line, one.custom_label), (true, true, None));
        let two = stored_row(&pool, &user.id, "acc_2").await;
        assert_eq!((two.strip_fast_mode, two.strip_claude_code_line), (false, false), "the other account keeps its own");

        stub_claude_usage(&transport, 2, "upstream@example.com");
        let json = claude_accounts(&state, &cookie, false).await;
        let rows: Vec<(String, bool, bool)> = json["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| {
                (a["id"].as_str().unwrap().to_string(), a["strip_fast_mode"].as_bool().unwrap(), a["strip_claude_code_line"].as_bool().unwrap())
            })
            .collect();
        assert_eq!(rows, [("acc_1".to_string(), true, true), ("acc_2".to_string(), false, false)]);
        assert!(json.get("strip_fast_mode").is_none(), "nothing at the pool level any more");
        let settings: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider_settings").fetch_one(&pool).await.unwrap();
        assert_eq!(settings, 0);
    }

    #[tokio::test]
    async fn the_switch_write_refuses_bad_input_and_other_providers_rows() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_grok", "grok", 1, account_meta("g@example.com")).await;
        seed_account(&pool, &user.id, "acc_codex", "codex", 1, account_meta("c@example.com")).await;
        let patch = |provider: &str, id: &str, body: Value| {
            request("PATCH", &format!("/api/providers/{provider}/accounts/{id}"), Some(&cookie), Some(body))
        };

        for (provider, id, body, message) in [
            ("grok", "acc_grok", json!({ "strip_fast_mode": "yes" }), "invalid strip_fast_mode"),
            ("grok", "acc_grok", json!({ "custom_label": "x", "strip_claude_code_line": 1 }), "invalid strip_claude_code_line"),
            ("grok", "acc_grok", json!({ "strip_fast_mode": false }), "strip_fast_mode is not supported for this provider"),
            ("antigravity", "acc_x", json!({ "strip_fast_mode": true, "strip_claude_code_line": true }), "strip_fast_mode is not supported for this provider"),
        ] {
            let res = call(&state, patch(provider, id, body)).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{provider}");
            assert_eq!(body_json(res).await["error"], message);
        }
        // A switch is written only on a row of the path's provider: the grok refusal above
        // cannot be had by naming a provider that allows it.
        let crossed = call(&state, patch("claude-code", "acc_grok", json!({ "strip_fast_mode": true }))).await;
        assert_eq!(crossed.status(), StatusCode::NOT_FOUND);
        let grok = stored_row(&pool, &user.id, "acc_grok").await;
        assert_eq!((grok.strip_fast_mode, grok.strip_claude_code_line, grok.custom_label), (false, false, None), "a refused body writes nothing");

        let line = call(&state, patch("grok", "acc_grok", json!({ "strip_claude_code_line": true }))).await;
        assert_eq!(line.status(), StatusCode::OK, "every provider takes the Claude Code line switch");
        let fast = call(&state, patch("codex", "acc_codex", json!({ "strip_fast_mode": true }))).await;
        assert_eq!(fast.status(), StatusCode::OK);
        assert!(stored_row(&pool, &user.id, "acc_codex").await.strip_fast_mode);
    }

    #[tokio::test]
    async fn the_switch_write_takes_the_callers_own_custom_and_cli_rows_only() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let (other, _) = signed_in(&state, "user_2@example.com").await;
        seed_account(&pool, &user.id, "acc_endpoint", "my-endpoint", 1, json!({})).await;
        seed_account(&pool, &user.id, "acc_box", "box", 1, json!({})).await;
        seed_account(&pool, &other.id, "acc_their_box", "their-box", 1, json!({})).await;
        let patch = |provider: &str, id: &str| {
            request("PATCH", &format!("/api/providers/{provider}/accounts/{id}"), Some(&cookie), Some(json!({ "strip_fast_mode": true })))
        };

        for (slug, id) in [("my-endpoint", "acc_endpoint"), ("box", "acc_box")] {
            assert_eq!(call(&state, patch(slug, id)).await.status(), StatusCode::OK, "{slug}");
        }
        for (slug, id) in [("their-box", "acc_their_box"), ("box", "acc_endpoint"), ("nobody", "acc_box")] {
            assert_eq!(call(&state, patch(slug, id)).await.status(), StatusCode::NOT_FOUND, "{slug}/{id}");
        }
        let stored: Vec<String> =
            sqlx::query_scalar("SELECT id FROM upstream_accounts WHERE strip_fast_mode ORDER BY id").fetch_all(&pool).await.unwrap();
        assert_eq!(stored, ["acc_box", "acc_endpoint"]);
    }

    #[tokio::test]
    async fn the_cache_switch_is_taken_only_where_anthropic_reads_cache_control() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        for (slug, format) in [("gw-anthropic", "anthropic"), ("gw-openai", "openai")] {
            crate::db::custom_providers::insert_custom_provider(
                &pool,
                crate::db::custom_providers::NewCustomProvider {
                    user_id: &user.id, slug, name: slug, format, base_url: "https://upstream.example.com",
                    count_tokens_mode: None, count_tokens_url: None, models_mode: "auto", manual_models_json: None,
                },
            )
            .await
            .unwrap()
            .unwrap();
        }
        for (slug, format) in [("box-anthropic", "anthropic"), ("box-openai", "openai")] {
            crate::db::cli::insert_cli_provider(
                &pool,
                crate::db::cli::NewCliProvider {
                    user_id: &user.id, device_id: None, slug, name: slug, format, models_json: None, model_filter_json: None,
                },
            )
            .await
            .unwrap()
            .unwrap();
        }
        let rows = [
            ("claude-code", "acc_claude", true),
            ("codex", "acc_codex", false),
            ("grok", "acc_grok", false),
            ("antigravity", "acc_anti", false),
            ("gw-anthropic", "acc_gw_a", true),
            ("gw-openai", "acc_gw_o", false),
            ("box-anthropic", "acc_box_a", true),
            ("box-openai", "acc_box_o", false),
        ];
        for (provider, id, _) in rows {
            seed_account(&pool, &user.id, id, provider, 1, json!({})).await;
        }

        for (provider, id, accepted) in rows {
            let body = json!({ "force_cache_ttl_1h": true, "strip_claude_code_line": true });
            let res =
                call(&state, request("PATCH", &format!("/api/providers/{provider}/accounts/{id}"), Some(&cookie), Some(body))).await;
            if accepted {
                assert_eq!(res.status(), StatusCode::OK, "{provider}");
                assert_eq!(body_json(res).await["force_cache_ttl_1h"], true);
            } else {
                assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{provider}");
                assert_eq!(body_json(res).await["error"], "force_cache_ttl_1h is not supported for this provider");
            }
        }
        // A refusal writes nothing, not even the other switch in the same body.
        let stored: Vec<(String, bool, bool)> = sqlx::query_as(
            "SELECT id, force_cache_ttl_1h, strip_claude_code_line FROM upstream_accounts WHERE force_cache_ttl_1h OR strip_claude_code_line ORDER BY id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let on = |id: &str| (id.to_string(), true, true);
        assert_eq!(stored, [on("acc_box_a"), on("acc_claude"), on("acc_gw_a")]);
        stub_claude_usage(&transport, 1, "upstream@example.com");
        let listed = claude_accounts(&state, &cookie, false).await;
        assert_eq!(listed["accounts"][0]["force_cache_ttl_1h"], true, "the list reads it back");

        let invalid = call(
            &state,
            request("PATCH", "/api/providers/claude-code/accounts/acc_claude", Some(&cookie), Some(json!({ "force_cache_ttl_1h": "1h" }))),
        )
        .await;
        assert_eq!(body_json(invalid).await["error"], "invalid force_cache_ttl_1h");
        let unknown = call(
            &state,
            request("PATCH", "/api/providers/nobody/accounts/acc_claude", Some(&cookie), Some(json!({ "force_cache_ttl_1h": true }))),
        )
        .await;
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND, "a slug that is none of the caller's goes on to the row lookup");
    }

    #[tokio::test]
    async fn request_body_accepts_custom_and_cli_accounts_in_both_formats_and_refuses_builtins() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;

        for (slug, format) in [("gw-openai", "openai"), ("gw-anthropic", "anthropic")] {
            sqlx::query(
                "INSERT INTO custom_providers (id, user_id, slug, name, format, base_url, models_mode, sort_order, created_at, updated_at)
                 VALUES ($1, $2, $3, $3, $4, 'https://example.test/v1', 'auto', 0, $5, $5)",
            )
            .bind(format!("cp_{slug}")).bind(&user.id).bind(slug).bind(format).bind(NOW)
            .execute(&pool).await.unwrap();
        }
        for (slug, format) in [("box-openai", "openai"), ("box-anthropic", "anthropic")] {
            sqlx::query(
                "INSERT INTO cli_providers (id, user_id, slug, name, format, sort_order, created_at, updated_at)
                 VALUES ($1, $2, $3, $3, $4, 0, $5, $5)",
            )
            .bind(format!("clip_{slug}")).bind(&user.id).bind(slug).bind(format).bind(NOW)
            .execute(&pool).await.unwrap();
        }
        let rows = [
            ("claude-code", "acc_claude", false),
            ("codex", "acc_codex", false),
            ("grok", "acc_grok", false),
            ("antigravity", "acc_ag", false),
            ("gw-openai", "acc_gw_o", true),
            ("gw-anthropic", "acc_gw_a", true),
            ("box-openai", "acc_box_o", true),
            ("box-anthropic", "acc_box_a", true),
        ];
        for (provider, id, _) in rows {
            seed_account(&pool, &user.id, id, provider, 1, json!({})).await;
        }

        let payload = json!({
            "prompt_cache_key": "{{session_id}}",
            "prompt_cache_retention": "24h",
            "nested": { "flag": false },
        });
        for (provider, id, accepted) in rows {
            let res = call(
                &state,
                request(
                    "PATCH",
                    &format!("/api/providers/{provider}/accounts/{id}"),
                    Some(&cookie),
                    Some(json!({ "request_body": payload })),
                ),
            )
            .await;
            if accepted {
                assert_eq!(res.status(), StatusCode::OK, "{provider}");
                assert_eq!(body_json(res).await["request_body"], payload);
            } else {
                assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{provider}");
                assert_eq!(body_json(res).await["error"], "request_body is not supported for this provider");
            }
        }

        // Empty object and null both clear; absent keeps the stored value.
        let untouched = call(
            &state,
            request("PATCH", "/api/providers/gw-openai/accounts/acc_gw_o", Some(&cookie), Some(json!({ "strip_fast_mode": true }))),
        )
        .await;
        assert_eq!(body_json(untouched).await["request_body"], payload, "omitting request_body keeps it");

        let cleared_empty = call(
            &state,
            request("PATCH", "/api/providers/gw-openai/accounts/acc_gw_o", Some(&cookie), Some(json!({ "request_body": {} }))),
        )
        .await;
        assert_eq!(cleared_empty.status(), StatusCode::OK);
        assert_eq!(body_json(cleared_empty).await["request_body"], Value::Null);

        let cleared_null = call(
            &state,
            request("PATCH", "/api/providers/gw-anthropic/accounts/acc_gw_a", Some(&cookie), Some(json!({ "request_body": null }))),
        )
        .await;
        assert_eq!(cleared_null.status(), StatusCode::OK);
        assert_eq!(body_json(cleared_null).await["request_body"], Value::Null);

        // Non-object and >16 KiB payloads are refused.
        for bad in [json!("text"), json!([1, 2]), json!(42), json!(true)] {
            let res = call(
                &state,
                request("PATCH", "/api/providers/gw-openai/accounts/acc_gw_o", Some(&cookie), Some(json!({ "request_body": bad }))),
            )
            .await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST);
            assert_eq!(body_json(res).await["error"], "invalid request_body");
        }
        let oversized = json!({ "big": "x".repeat(crate::proxy::request_edits::MAX_REQUEST_BODY_BYTES + 1) });
        let too_large = call(
            &state,
            request("PATCH", "/api/providers/gw-openai/accounts/acc_gw_o", Some(&cookie), Some(json!({ "request_body": oversized }))),
        )
        .await;
        assert_eq!(too_large.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(too_large).await["error"], "request_body too large");
    }

    // ------------------------------------------- POST /:provider/accounts/:id/unpause

    #[tokio::test]
    async fn unpause_is_scoped_to_the_owner_the_provider_and_a_real_row() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let now = state.now_ms();

        let anon = call(&state, request("POST", "/api/providers/claude-code/accounts/acc_1/unpause", None, None)).await;
        assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);

        let bad_provider =
            call(&state, request("POST", "/api/providers/my-endpoint/accounts/acc_1/unpause", Some(&cookie), None)).await;
        assert_eq!(bad_provider.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(bad_provider).await, json!({ "error": "invalid provider" }));

        let missing =
            call(&state, request("POST", "/api/providers/claude-code/accounts/acc_missing/unpause", Some(&cookie), None)).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(body_json(missing).await, json!({ "error": "not found" }));

        // Another user's benched account stays benched.
        let other = insert_user(&pool, "user_2@example.com").await;
        seed_account(&pool, &other.id, "acc_user_2", "claude-code", 7, account_meta("o@example.com")).await;
        crate::pool::bench::mark_benched(&pool, &other.id, "claude-code", "acc_user_2", 300_000, "429", now).await.unwrap();
        let theirs =
            call(&state, request("POST", "/api/providers/claude-code/accounts/acc_user_2/unpause", Some(&cookie), None)).await;
        assert_eq!(theirs.status(), StatusCode::NOT_FOUND);
        assert!(crate::pool::bench::is_benched(&pool, &other.id, "acc_user_2", now).await.unwrap());

        // A row whose provider does not match the path stays benched too.
        seed_account(&pool, &user.id, "acc_grok", "grok", 7, account_meta("g@example.com")).await;
        crate::pool::bench::mark_benched(&pool, &user.id, "grok", "acc_grok", 300_000, "429", now).await.unwrap();
        let mismatched =
            call(&state, request("POST", "/api/providers/claude-code/accounts/acc_grok/unpause", Some(&cookie), None)).await;
        assert_eq!(mismatched.status(), StatusCode::NOT_FOUND);
        assert!(crate::pool::bench::is_benched(&pool, &user.id, "acc_grok", now).await.unwrap());
    }

    #[tokio::test]
    async fn unpause_nulls_the_bench_columns_and_is_idempotent() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let now = state.now_ms();
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("stored@example.com")).await;
        crate::pool::bench::mark_benched(&pool, &user.id, "claude-code", "acc_1", 300_000, "429", now).await.unwrap();
        assert!(crate::pool::bench::is_benched(&pool, &user.id, "acc_1", now).await.unwrap());

        let uri = "/api/providers/claude-code/accounts/acc_1/unpause";
        let res = call(&state, request("POST", uri, Some(&cookie), None)).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, json!({ "ok": true }));
        assert!(!crate::pool::bench::is_benched(&pool, &user.id, "acc_1", now).await.unwrap());
        let row = stored_row(&pool, &user.id, "acc_1").await;
        assert!(row.bench_until.is_none() && row.bench_reason.is_none());

        stub_claude_usage(&transport, 1, "stored@example.com");
        let listed = claude_accounts(&state, &cookie, false).await;
        assert_ne!(listed["accounts"][0]["status"], "benched");

        // Unpausing an account that is not benched is still a 200.
        let again = call(&state, request("POST", uri, Some(&cookie), None)).await;
        assert_eq!(again.status(), StatusCode::OK);
        assert_eq!(body_json(again).await, json!({ "ok": true }));
    }

    // ----------------------------------------------------------- mutations on a borrowed row

    #[tokio::test]
    async fn every_owner_only_mutation_on_a_borrowed_row_is_403_not_404() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = state_with_extension(pool.clone(), MockTransport::new(), borrowing_extension(true));
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;

        for (method, path, body) in [
            ("PATCH", "/api/providers/grok/accounts/shared_1", Some(json!({ "custom_label": "mine" }))),
            ("PATCH", "/api/providers/grok/accounts/shared_1", Some(json!({ "strip_claude_code_line": true }))),
            ("POST", "/api/providers/grok/accounts/shared_1/unpause", None),
            ("DELETE", "/api/providers/grok/accounts/shared_1", None),
        ] {
            let res = call(&state, request(method, path, Some(&cookie), body)).await;
            assert_eq!(res.status(), StatusCode::FORBIDDEN, "{method} {path}");
            assert_eq!(body_json(res).await, json!({ "error": "forbidden" }));
        }

        // An id that is neither owned nor shared is still 404.
        let ghost = call(&state, request("DELETE", "/api/providers/grok/accounts/ghost", Some(&cookie), None)).await;
        assert_eq!(ghost.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn delete_removes_only_an_own_row_of_the_paths_builtin_provider() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_grok", "grok", 1, json!({})).await;
        seed_account(&pool, &user.id, "acc_endpoint", "my-endpoint", 1, json!({})).await;
        let remaining = |pool: PgPool, user_id: String| async move {
            let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM upstream_accounts WHERE user_id = $1 ORDER BY id")
                .bind(user_id)
                .fetch_all(&pool)
                .await
                .unwrap();
            ids
        };

        // A custom endpoint's key row is not a builtin account.
        let custom = call(&state, request("DELETE", "/api/providers/my-endpoint/accounts/acc_endpoint", Some(&cookie), None)).await;
        assert_eq!(custom.status(), StatusCode::BAD_REQUEST);
        // Nor is it reachable through a builtin path, and neither is another provider's row.
        for path in ["/api/providers/grok/accounts/acc_endpoint", "/api/providers/codex/accounts/acc_grok"] {
            let res = call(&state, request("DELETE", path, Some(&cookie), None)).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
        }
        assert_eq!(remaining(pool.clone(), user.id.clone()).await, ["acc_endpoint", "acc_grok"]);

        let ok = call(&state, request("DELETE", "/api/providers/grok/accounts/acc_grok", Some(&cookie), None)).await;
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(remaining(pool.clone(), user.id.clone()).await, ["acc_endpoint"]);
    }

    // ------------------------------------------------------ PUT /:provider/accounts/order

    #[tokio::test]
    async fn reorder_renumbers_own_rows_and_orders_a_borrowed_row_through_the_extension() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let ext = borrowing_extension(true);
        let recorder = ext.clone();
        let state = state_with_extension(pool.clone(), MockTransport::new(), ext);
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "own_1", "grok", 9, account_meta("one@example.com")).await;
        seed_account(&pool, &user.id, "own_2", "grok", 4, account_meta("two@example.com")).await;

        let body = json!({ "ids": ["own_2", "shared_1", "own_1"] });
        let res = call(&state, request("PUT", "/api/providers/grok/accounts/order", Some(&cookie), Some(body))).await;
        assert_eq!(res.status(), StatusCode::OK);

        let own: Vec<(String, i32)> =
            list_accounts(&pool, &user.id, "grok").await.unwrap().into_iter().map(|r| (r.id, r.priority)).collect();
        assert_eq!(own, vec![("own_2".to_string(), 3), ("own_1".to_string(), 1)]);
        // The borrowed row takes the slot between them, in the viewer's pool only.
        assert!(recorder.calls.lock().unwrap().iter().any(|(name, viewer, priority)| {
            name == "set_shared_priority:shared_1" && viewer == &user.id && *priority == 2
        }));
    }

    #[tokio::test]
    async fn reorder_refuses_a_list_that_is_not_the_whole_pool_and_writes_nothing() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = state_with_extension(pool.clone(), MockTransport::new(), borrowing_extension(true));
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let (other, _) = signed_in(&state, "user_3@example.com").await;
        seed_account(&pool, &user.id, "own_1", "grok", 9, account_meta("one@example.com")).await;
        seed_account(&pool, &other.id, "theirs", "grok", 5, account_meta("theirs@example.com")).await;

        for ids in [
            json!(["own_1"]),                         // the borrowed row is missing
            json!(["own_1", "shared_1", "own_1"]),    // a duplicate
            json!(["own_1", "shared_1", "theirs"]),   // someone else's row
            json!("own_1"),
        ] {
            let res =
                call(&state, request("PUT", "/api/providers/grok/accounts/order", Some(&cookie), Some(json!({ "ids": ids })))).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        }
        assert_eq!(stored_row(&pool, &user.id, "own_1").await.priority, 9);
        assert_eq!(stored_row(&pool, &other.id, "theirs").await.priority, 5);
    }

    #[tokio::test]
    async fn reorder_is_a_conflict_when_the_extension_no_longer_shares_the_row() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let ext = borrowing_extension(false);
        let recorder = ext.clone();
        let state = state_with_extension(pool.clone(), MockTransport::new(), ext);
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "own_1", "grok", 9, account_meta("one@example.com")).await;

        // The share was withdrawn between the pool read and the write: the client must reload,
        // not believe the borrowed row moved.
        let body = json!({ "ids": ["shared_1", "own_1"] });
        let res = call(&state, request("PUT", "/api/providers/grok/accounts/order", Some(&cookie), Some(body))).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(res).await, json!({ "error": "the pool changed; reload and try again" }));
        assert!(recorder.calls.lock().unwrap().iter().any(|(name, _, _)| name == "set_shared_priority:shared_1"));
    }

    // ---------------------------------------------------- POST /:provider/accounts/import

    #[tokio::test]
    async fn import_binds_an_encrypted_credential_and_never_echoes_it() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;

        let missing = call(
            &state,
            request("POST", "/api/providers/grok/accounts/import", Some(&cookie), Some(json!({ "email": "a@b.c" }))),
        )
        .await;
        assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(missing).await, json!({ "error": "access_token required" }));

        let res = call(
            &state,
            request(
                "POST",
                "/api/providers/grok/accounts/import",
                Some(&cookie),
                Some(json!({ "access_token": "imported-token", "email": "a@b.c", "account_id": "acct-9" })),
            ),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let json = body_json(res).await;
        assert_eq!(json["ok"], true);
        assert!(!json.to_string().contains("imported-token"));

        let rows = list_accounts(&pool, &user.id, "grok").await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].external_account_id.as_deref(), Some("acct-9"));
        assert_eq!(rows[0].label.as_deref(), Some("a@b.c"));
        let credential: StoredCredential =
            crate::crypto::token_crypto::decrypt_json(Some(TEST_TOKEN_KEY), &rows[0].encrypted_payload).unwrap();
        assert_eq!(credential.access_token, "imported-token");
    }
}
