//! `/api/custom-providers`, the session-authenticated CRUD behind the admin's BYO endpoints
//! (docs/providers.md § Custom providers).
//!
//! Every user-supplied URL passes the SSRF/loop guard on create, update and test; the stored
//! API key is returned only as a non-secret mask, never in plaintext.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::auth::session::SessionUser;
use crate::crypto::token_crypto::{decrypt_json, encrypt_json};
use crate::db::accounts::{
    insert_account, list_accounts, list_accounts_by_provider, update_account_payload, AccountIdentity, AccountRow,
    NewAccount,
};
use crate::db::custom_providers::{
    create_refusal, delete_custom_provider, get_custom_provider_by_id,
    insert_custom_provider, list_custom_providers, lock_custom_provider, rename_custom_provider_slug, reorder_custom_providers,
    update_custom_provider_fields, CreateRefusal, CustomProviderPatch, CustomProviderRow, NewCustomProvider, SlugRename, SlugRenameOutcome,
    MAX_CUSTOM_PROVIDERS_PER_USER,
};
use crate::http::errors::{admin_error as error, internal_error, not_found};
use crate::pool::bench::{bench_until_from_row, clear_bench};
use crate::pool::extension::{ListSharedOptions, SharedCustomProvider};
use crate::routing::candidates::viewer_shared_custom;
use crate::pool::StoredCredential;
use crate::utils::custom_provider::{
    is_models_mode, mask_api_key, parse_manual_models, validate_api_key,
    validate_base_url_length, validate_manual_models, validate_name, CustomProviderFormat,
};
use crate::utils::upstream_url::{validate_upstream_base_url, UpstreamUrlCheckOpts};
use crate::upstream::UpstreamRequest;
use crate::AppState;

/// The test-connection probe never waits longer than this for the models endpoint.
const TEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list).post(create))
        .route("/order", put(reorder))
        .route("/test", post(test_connection))
        .route("/{id}", put(update).delete(remove))
        .route("/{id}/unpause", post(unpause))
}

fn bad_request(message: &str) -> Response {
    error(StatusCode::BAD_REQUEST, message)
}

fn invalid_json() -> Response {
    bad_request("invalid JSON")
}

/// The request body as JSON, or `None` (every writing handler's `400 invalid JSON`).
fn parse_body(bytes: &Bytes) -> Option<Value> {
    serde_json::from_slice(bytes).ok()
}

/// Bare lowercase hostnames for the SSRF/loop guard's "own host" check.
fn hosts_from_request(state: &AppState, headers: &HeaderMap) -> UpstreamUrlCheckOpts {
    let header = headers
        .get(axum::http::header::HOST)
        .or_else(|| headers.get("x-forwarded-host"))
        .and_then(|v| v.to_str().ok());
    let request_host = header.map(|h| h.split(':').next().unwrap_or(h).to_ascii_lowercase());
    let app_url_host = url::Url::parse(&state.config().app_url).ok().and_then(|u| u.host_str().map(str::to_lowercase));
    UpstreamUrlCheckOpts { request_host, app_url_host, field_name: None }
}

fn with_field(opts: &UpstreamUrlCheckOpts, field: &str) -> UpstreamUrlCheckOpts {
    UpstreamUrlCheckOpts { field_name: Some(field.to_string()), ..opts.clone() }
}

/// Only two states surfaced for custom cards — no standby/unusable nuance.
fn compute_status(accounts: &[AccountRow], now_ms: i64) -> &'static str {
    if accounts.iter().any(|a| bench_until_from_row(a, now_ms).is_none()) {
        "active"
    } else {
        "benched"
    }
}

fn key_mask_from_account(row: Option<&AccountRow>) -> Option<String> {
    let raw = row?.account_meta_json.as_deref()?;
    let meta: Value = serde_json::from_str(raw).ok()?;
    meta.get("key_mask").and_then(Value::as_str).map(str::to_string)
}

async fn to_list_item(state: &AppState, user_id: &str, row: &CustomProviderRow) -> Result<Value, sqlx::Error> {
    let accounts = list_accounts(state.pool(), user_id, &row.slug).await?;
    Ok(list_item(row, &accounts, state.now_ms()))
}

fn is_count_tokens_mode(v: &Value) -> bool {
    matches!(v.as_str(), Some("estimate" | "url" | "off"))
}

fn validate_count_tokens_url_value(raw: &str, opts: &UpstreamUrlCheckOpts) -> Result<String, String> {
    if let Some(err) = validate_base_url_length(raw, "count_tokens_url") {
        return Err(err);
    }
    validate_upstream_base_url(raw, &with_field(opts, "count_tokens_url"))
}

/// One provider's read shape, from its account rows (`list_accounts` order).
fn list_item(row: &CustomProviderRow, accounts: &[AccountRow], now_ms: i64) -> Value {
    let account = accounts.first();
    json!({
        "id": row.id,
        "slug": row.slug,
        "name": row.name,
        "format": row.format,
        "base_url": row.base_url,
        "count_tokens_mode": row.count_tokens_mode,
        "count_tokens_url": row.count_tokens_url,
        "models_mode": row.models_mode,
        "manual_models": parse_manual_models(row.manual_models_json.as_deref()),
        "key_mask": key_mask_from_account(account),
        // The provider's single upstream_accounts row (its stored API key) — lets the Groups
        // picker pin a target to this endpoint's key like any other account (docs/auth.md).
        // null if the account row is somehow missing.
        "account_id": account.map(|a| a.id.clone()),
        "status": compute_status(accounts, now_ms),
        // The request edits on that account row (docs/providers.md § Request edits),
        // written through `PATCH /api/providers/:slug/accounts/:account_id`.
        "strip_fast_mode": account.is_some_and(|a| a.strip_fast_mode),
        "strip_claude_code_line": account.is_some_and(|a| a.strip_claude_code_line),
        "force_cache_ttl_1h": account.is_some_and(|a| a.force_cache_ttl_1h),
        "request_body": account.and_then(|a| crate::convert::request_edits::parse_request_body_json(a.request_body_json.as_deref())).map(Value::Object),
    })
}

async fn list_items(state: &AppState, user_id: &str, rows: &[CustomProviderRow]) -> Result<Vec<Value>, sqlx::Error> {
    let slugs: Vec<&str> = rows.iter().map(|row| row.slug.as_str()).collect();
    let accounts = list_accounts_by_provider(state.pool(), user_id, &slugs).await?;
    let now_ms = state.now_ms();
    Ok(rows.iter().map(|row| list_item(row, accounts.get(&row.slug).map_or(&[], Vec::as_slice), now_ms)).collect())
}

// ------------------------------------------------------------------------------- GET /

/// One endpoint another user shares with the caller (docs/extensions.md § "Pool
/// extension"): what a borrower may see and nothing that locates or unlocks it, so no base
/// URL, count-tokens URL, key mask or manual model list.
fn to_shared_item(shared: &SharedCustomProvider, shadowed: bool, now_ms: i64) -> Value {
    json!({
        "id": shared.provider.id,
        "slug": shared.provider.slug,
        "name": shared.provider.name,
        "format": shared.provider.format,
        "status": compute_status(std::slice::from_ref(&shared.account), now_ms),
        "account_id": shared.account.id,
        "share": {
            "teamId": shared.share.team_id,
            "teamName": shared.share.team_name,
            "ownerLabel": shared.share.owner_label,
        },
        // The pool extension's own bars for this viewer, as on a shared account row.
        "usage": shared.usage.as_ref().map(|u| json!({ "windows": u.windows })),
        // The viewer's own custom or CLI provider of the same slug wins every request.
        "shadowed": shadowed,
        // The owner's request edits, read-only here: they are the ones that apply.
        // Only a boolean for custom request fields — never the owner's JSON payload.
        "strip_fast_mode": shared.account.strip_fast_mode,
        "strip_claude_code_line": shared.account.strip_claude_code_line,
        "force_cache_ttl_1h": shared.account.force_cache_ttl_1h,
        "has_request_body": crate::convert::request_edits::parse_request_body_json(shared.account.request_body_json.as_deref()).is_some(),
    })
}

async fn list(State(state): State<AppState>, session: SessionUser) -> Response {
    let user_id = &session.user.id;
    let Ok(rows) = list_custom_providers(state.pool(), user_id).await else {
        return internal_error();
    };
    let Ok(providers) = list_items(&state, user_id, &rows).await else {
        return internal_error();
    };
    let Ok(shared_rows) = viewer_shared_custom(&state, user_id, ListSharedOptions { usage: true }).await else {
        return internal_error();
    };
    let now = state.now_ms();
    let shared: Vec<Value> = shared_rows.iter().map(|s| to_shared_item(&s.endpoint, s.shadowed, now)).collect();
    Json(json!({ "providers": providers, "shared": shared })).into_response()
}

// ------------------------------------------------------------------------------ POST /

/// Why a provider create was refused, for both kinds: custom endpoints here and CLI providers on
/// `/cli/v1` share one slug namespace and one cap (docs/cli.md § Data model). `own` is the slug
/// clash with the kind being created, which needs no naming.
pub(super) async fn create_refused(state: &AppState, user_id: &str, slug: &str, own: CreateRefusal) -> Response {
    let taken = |by: &str| error(StatusCode::CONFLICT, &format!("slug \"{slug}\" is already in use{by}"));
    match create_refusal(state.pool(), user_id, slug).await {
        Err(_) => internal_error(),
        Ok(Some(CreateRefusal::CapReached)) => {
            bad_request(&format!("maximum of {MAX_CUSTOM_PROVIDERS_PER_USER} providers reached (custom + CLI)"))
        }
        Ok(Some(refusal)) if refusal == own => taken(""),
        Ok(Some(CreateRefusal::CustomSlug)) => taken(" by a custom provider"),
        Ok(Some(CreateRefusal::CliSlug)) => taken(" by a CLI provider"),
        Ok(None) => error(StatusCode::CONFLICT, "could not create the provider — try again"),
    }
}

async fn create(
    State(state): State<AppState>,
    session: SessionUser,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if state.config().token_encryption_key.is_none() {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "TOKEN_ENCRYPTION_KEY not configured");
    }
    let Some(Value::Object(body)) = parse_body(&body) else { return invalid_json() };

    let text = |key: &str| body.get(key).and_then(Value::as_str).unwrap_or("");
    let name = text("name").trim().to_string();
    let slug = text("slug").trim().to_lowercase();
    let base_url_raw = text("base_url").trim().to_string();
    let count_tokens_url_raw = text("count_tokens_url").trim().to_string();
    let api_key = text("api_key").to_string();
    let models_mode = body.get("models_mode").cloned().unwrap_or(json!("auto"));

    let Some(format) = body.get("format").and_then(Value::as_str).and_then(CustomProviderFormat::parse) else {
        return bad_request("format must be 'openai' or 'anthropic'");
    };
    if let Some(err) = crate::utils::custom_provider::validate_slug(&slug) {
        return bad_request(&err);
    }
    if let Some(err) = validate_name(&name) {
        return bad_request(&err);
    }
    if let Some(err) = validate_api_key(&api_key) {
        return bad_request(&err);
    }
    if !is_models_mode(&models_mode) {
        return bad_request("models_mode must be 'auto' or 'manual'");
    }
    let manual_models = match validate_manual_models(body.get("manual_models")) {
        Ok(models) => models,
        Err(err) => return bad_request(&err),
    };
    if let Some(err) = validate_base_url_length(&base_url_raw, "base_url") {
        return bad_request(&err);
    }

    let opts = hosts_from_request(&state, &headers);
    let base_url = match validate_upstream_base_url(&base_url_raw, &opts) {
        Ok(url) => url,
        Err(err) => return bad_request(&err),
    };

    // An anthropic-format provider already derives count_tokens from base_url — setting either
    // count_tokens field there is rejected rather than silently stored.
    let explicit_mode = match body.get("count_tokens_mode") {
        None => None,
        Some(value) => {
            if !is_count_tokens_mode(value) {
                return bad_request("count_tokens_mode must be 'estimate', 'url', or 'off'");
            }
            if format != CustomProviderFormat::Openai {
                return bad_request("count_tokens_mode is only supported when format is \"openai\"");
            }
            value.as_str()
        }
    };
    if !count_tokens_url_raw.is_empty() && format != CustomProviderFormat::Openai {
        return bad_request("count_tokens_url is only supported when format is \"openai\"");
    }

    let (count_tokens_mode, count_tokens_url): (&str, Option<String>) = if format != CustomProviderFormat::Openai {
        ("estimate", None)
    } else {
        match explicit_mode {
            Some("url") => {
                if count_tokens_url_raw.is_empty() {
                    return bad_request("count_tokens_url is required when count_tokens_mode is \"url\"");
                }
                match validate_count_tokens_url_value(&count_tokens_url_raw, &opts) {
                    Ok(url) => ("url", Some(url)),
                    Err(err) => return bad_request(&err),
                }
            }
            Some(mode) => (mode, None),
            None => {
                if count_tokens_url_raw.is_empty() {
                    ("estimate", None)
                } else {
                    match validate_count_tokens_url_value(&count_tokens_url_raw, &opts) {
                        Ok(url) => ("url", Some(url)),
                        Err(err) => return bad_request(&err),
                    }
                }
            }
        }
    };

    let credential = StoredCredential { access_token: api_key.clone(), ..Default::default() };
    let Ok(encrypted) = encrypt_json(state.config().token_encryption_key.as_deref(), &credential) else {
        return internal_error();
    };
    let meta = json!({ "key_mask": mask_api_key(&api_key) }).to_string();
    let manual_models_json = (!manual_models.is_empty()).then(|| json!(manual_models).to_string());
    let input = NewCustomProvider {
        user_id: &session.user.id,
        slug: &slug,
        name: &name,
        format: format.as_str(),
        base_url: &base_url,
        count_tokens_mode: Some(count_tokens_mode),
        count_tokens_url: count_tokens_url.as_deref(),
        models_mode: models_mode.as_str().unwrap_or("auto"),
        manual_models_json: manual_models_json.as_deref(),
    };
    let account = NewAccount {
        user_id: &session.user.id,
        provider: &slug,
        encrypted_payload: &encrypted,
        label: Some(&name),
        account_meta_json: Some(&meta),
        ..Default::default()
    };
    // The endpoint and its key land together: an endpoint without its key would hold the slug
    // and answer nothing.
    let created = async {
        let mut tx = state.pool().begin().await?;
        let Some(row) = insert_custom_provider(&mut *tx, input).await? else { return Ok(None) };
        insert_account(&mut *tx, account).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(Some(row))
    }
    .await;
    let row = match created {
        Ok(Some(row)) => row,
        Ok(None) => return create_refused(&state, &session.user.id, &slug, CreateRefusal::CustomSlug).await,
        Err(_) => return internal_error(),
    };

    match to_list_item(&state, &session.user.id, &row).await {
        Ok(item) => (StatusCode::CREATED, Json(item)).into_response(),
        Err(_) => internal_error(),
    }
}

// -------------------------------------------------------------------------- PUT /order

async fn reorder(State(state): State<AppState>, session: SessionUser, body: Bytes) -> Response {
    let Some(body) = parse_body(&body) else { return invalid_json() };
    let Value::Object(body) = body else { return bad_request("body must be an object") };
    let ids: Option<Vec<String>> = body
        .get("ids")
        .and_then(Value::as_array)
        .and_then(|ids| ids.iter().map(|id| id.as_str().map(str::to_string)).collect());
    let Some(ids) = ids else { return bad_request("ids must be an array of strings") };

    let Ok(rows) = list_custom_providers(state.pool(), &session.user.id).await else {
        return internal_error();
    };
    let expected: std::collections::HashSet<&str> = rows.iter().map(|r| r.id.as_str()).collect();
    let received: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
    if received.len() != ids.len() || received.len() != expected.len() || ids.iter().any(|id| !expected.contains(id.as_str()))
    {
        return bad_request("ids must list every custom provider exactly once");
    }

    if reorder_custom_providers(state.pool(), &session.user.id, &ids).await.is_err() {
        return internal_error();
    }
    let Ok(updated) = list_custom_providers(state.pool(), &session.user.id).await else {
        return internal_error();
    };
    match list_items(&state, &session.user.id, &updated).await {
        Ok(providers) => Json(json!({ "providers": providers })).into_response(),
        Err(_) => internal_error(),
    }
}

// ---------------------------------------------------------------------------- PUT /:id

async fn update(
    State(state): State<AppState>,
    session: SessionUser,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let existing = match get_custom_provider_by_id(state.pool(), &session.user.id, &id).await {
        Ok(Some(row)) => row,
        Ok(None) => return not_found(),
        Err(_) => return internal_error(),
    };
    let Some(Value::Object(body)) = parse_body(&body) else { return invalid_json() };

    // A differing slug is a model-prefix rename (docs/providers.md § Custom endpoints): same
    // shape and reserved-word rules as create; uniqueness is checked inside the rename itself.
    let mut new_slug: Option<String> = None;
    if let Some(value) = body.get("slug") {
        let slug = value.as_str().unwrap_or("").trim().to_lowercase();
        if slug != existing.slug {
            if let Some(err) = crate::utils::custom_provider::validate_slug(&slug) {
                return bad_request(&err);
            }
            new_slug = Some(slug);
        }
    }
    if body.get("format").is_some_and(|v| v.as_str() != Some(existing.format.as_str())) {
        return bad_request("format is immutable");
    }

    let mut name: Option<String> = None;
    if let Some(value) = body.get("name") {
        let trimmed = value.as_str().unwrap_or("").trim().to_string();
        if let Some(err) = validate_name(&trimmed) {
            return bad_request(&err);
        }
        name = Some(trimmed);
    }

    let opts = hosts_from_request(&state, &headers);
    let mut base_url: Option<String> = None;
    if let Some(value) = body.get("base_url") {
        let raw = value.as_str().unwrap_or("").trim().to_string();
        if let Some(err) = validate_base_url_length(&raw, "base_url") {
            return bad_request(&err);
        }
        match validate_upstream_base_url(&raw, &opts) {
            Ok(url) => base_url = Some(url),
            Err(err) => return bad_request(&err),
        }
    }

    // Checked against the stored (immutable) format, not any format in this body.
    // On openai: explicit `count_tokens_mode: "url"` requires a valid `count_tokens_url` (either
    // in this body or already stored); `"estimate"` and `"off"` clear `count_tokens_url` to null.
    // Backward compat when `count_tokens_mode` is omitted: a non-empty `count_tokens_url` selects
    // `"url"` and clearing it with `""`/`null` falls back to `"estimate"`.
    let explicit_mode = match body.get("count_tokens_mode") {
        None => None,
        Some(value) => {
            if !is_count_tokens_mode(value) {
                return bad_request("count_tokens_mode must be 'estimate', 'url', or 'off'");
            }
            if existing.format != "openai" {
                return bad_request("count_tokens_mode is only supported when format is \"openai\"");
            }
            value.as_str()
        }
    };
    let parsed_url_field: Option<Option<String>> = if let Some(value) = body.get("count_tokens_url") {
        let raw = value.as_str().unwrap_or("").trim().to_string();
        if raw.is_empty() {
            Some(None)
        } else {
            if existing.format != "openai" {
                return bad_request("count_tokens_url is only supported when format is \"openai\"");
            }
            match validate_count_tokens_url_value(&raw, &opts) {
                Ok(url) => Some(Some(url)),
                Err(err) => return bad_request(&err),
            }
        }
    } else {
        None
    };

    let (count_tokens_mode, count_tokens_url): (Option<&str>, Option<Option<String>>) = match explicit_mode {
        Some("url") => {
            let effective_url = match &parsed_url_field {
                Some(Some(url)) => Some(url.clone()),
                Some(None) => None,
                None => existing.count_tokens_url.clone(),
            };
            if effective_url.is_none() {
                return bad_request("count_tokens_url is required when count_tokens_mode is \"url\"");
            }
            (Some("url"), parsed_url_field)
        }
        Some(mode) => (Some(mode), Some(None)),
        None => match parsed_url_field {
            Some(Some(url)) => (Some("url"), Some(Some(url))),
            Some(None) => (Some("estimate"), Some(None)),
            None => (None, None),
        },
    };

    let mut models_mode: Option<String> = None;
    if let Some(value) = body.get("models_mode") {
        if !is_models_mode(value) {
            return bad_request("models_mode must be 'auto' or 'manual'");
        }
        models_mode = value.as_str().map(str::to_string);
    }

    let mut manual_models_json: Option<String> = None;
    if body.get("manual_models").is_some() {
        match validate_manual_models(body.get("manual_models")) {
            Ok(models) => manual_models_json = Some(json!(models).to_string()),
            Err(err) => return bad_request(&err),
        }
    }

    // Blank/omitted api_key means "keep the stored key" — never echoed back, so the admin UI
    // cannot round-trip it, and a no-op edit must not error.
    let mut api_key: Option<String> = None;
    if let Some(value) = body.get("api_key").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        if let Some(err) = validate_api_key(value) {
            return bad_request(&err);
        }
        api_key = Some(value.to_string());
    }

    let new_key = match &api_key {
        None => None,
        Some(api_key) => {
            if state.config().token_encryption_key.is_none() {
                return error(StatusCode::INTERNAL_SERVER_ERROR, "TOKEN_ENCRYPTION_KEY not configured");
            }
            let credential = StoredCredential { access_token: api_key.clone(), ..Default::default() };
            let Ok(encrypted) = encrypt_json(state.config().token_encryption_key.as_deref(), &credential) else {
                return internal_error();
            };
            Some((encrypted, json!({ "key_mask": mask_api_key(api_key) }).to_string()))
        }
    };
    // One transaction, so an edit is stored whole or not at all. The rename goes first: it is the
    // one write that can be refused after validation (409). The slug is read back from the locked
    // row: `existing` was loaded before this transaction, and another edit may have renamed it.
    let written = async {
        let mut tx = state.pool().begin().await?;
        if let Some(slug) = &new_slug {
            let renamed = rename_custom_provider_slug(&mut *tx, &session.user.id, &id, slug).await?;
            if !matches!(renamed, SlugRename::Renamed(_)) {
                return Ok(renamed);
            }
        }
        let Some(slug) = lock_custom_provider(&mut *tx, &session.user.id, &id).await? else {
            return Ok(SlugRename::NotFound);
        };
        update_custom_provider_fields(
            &mut *tx,
            &id,
            CustomProviderPatch {
                name: name.as_deref(),
                base_url: base_url.as_deref(),
                count_tokens_mode,
                count_tokens_url: count_tokens_url.as_ref().map(|v| v.as_deref()),
                models_mode: models_mode.as_deref(),
                manual_models_json: manual_models_json.as_deref(),
            },
        )
        .await?;
        if let Some((encrypted, meta)) = &new_key {
            match list_accounts(&mut *tx, &session.user.id, &slug).await?.first() {
                Some(row) => {
                    let identity = AccountIdentity { label: None, account_meta_json: Some(meta) };
                    update_account_payload(&mut *tx, &row.id, encrypted, Some(identity)).await?;
                }
                None => {
                    let account = NewAccount {
                        user_id: &session.user.id,
                        provider: &slug,
                        encrypted_payload: encrypted,
                        label: Some(name.as_deref().unwrap_or(&existing.name)),
                        account_meta_json: Some(meta),
                        ..Default::default()
                    };
                    insert_account(&mut *tx, account).await?;
                }
            }
        }
        tx.commit().await?;
        Ok::<_, sqlx::Error>(SlugRename::Renamed(SlugRenameOutcome::default()))
    }
    .await;
    match written {
        Ok(SlugRename::Renamed(_)) => {}
        Ok(SlugRename::Taken) => {
            let slug = new_slug.unwrap_or_default();
            return error(StatusCode::CONFLICT, &format!("slug \"{slug}\" is already in use"));
        }
        Ok(SlugRename::NotFound) => return not_found(),
        Err(_) => return internal_error(),
    }

    let updated = match get_custom_provider_by_id(state.pool(), &session.user.id, &id).await {
        Ok(row) => row.unwrap_or(existing),
        Err(_) => return internal_error(),
    };
    match to_list_item(&state, &session.user.id, &updated).await {
        Ok(item) => Json(item).into_response(),
        Err(_) => internal_error(),
    }
}

// ------------------------------------------------------------------------- DELETE /:id

async fn remove(State(state): State<AppState>, session: SessionUser, Path(id): Path<String>) -> Response {
    match delete_custom_provider(state.pool(), &session.user.id, &id).await {
        Ok(true) => Json(json!({ "ok": true })).into_response(),
        Ok(false) => not_found(),
        Err(_) => internal_error(),
    }
}

// -------------------------------------------------------------------- POST /:id/unpause

async fn unpause(State(state): State<AppState>, session: SessionUser, Path(id): Path<String>) -> Response {
    let existing = match get_custom_provider_by_id(state.pool(), &session.user.id, &id).await {
        Ok(Some(row)) => row,
        Ok(None) => return not_found(),
        Err(_) => return internal_error(),
    };
    let Ok(accounts) = list_accounts(state.pool(), &session.user.id, &existing.slug).await else {
        return internal_error();
    };
    for account in &accounts {
        if clear_bench(state.pool(), &session.user.id, &existing.slug, &account.id).await.is_err() {
            return internal_error();
        }
    }
    Json(json!({ "ok": true })).into_response()
}

// ----------------------------------------------------------------------------- POST /test

/// GET the models endpoint for a format and map the outcome. Never echoes the key or body.
async fn test_custom_provider_connection(
    state: &AppState,
    format: CustomProviderFormat,
    base_url: &str,
    api_key: &str,
) -> Value {
    let url = match format {
        CustomProviderFormat::Anthropic => format!("{base_url}/v1/models"),
        CustomProviderFormat::Openai => format!("{base_url}/models"),
    };
    let request = match format {
        CustomProviderFormat::Anthropic => {
            UpstreamRequest::get(url).header("x-api-key", api_key).header("anthropic-version", "2023-06-01")
        }
        CustomProviderFormat::Openai => UpstreamRequest::get(url).header("authorization", &format!("Bearer {api_key}")),
    }
    .timeout(TEST_TIMEOUT);

    let Ok(response) = state.transport().send(request).await else {
        return json!({ "ok": false, "error": "unreachable/timeout" });
    };
    let status = response.status;
    if status == StatusCode::NOT_FOUND {
        return json!({
            "ok": true,
            "models_count": Value::Null,
            "note": "reachable; no models endpoint — use manual model ids",
        });
    }
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return json!({ "ok": false, "error": format!("auth rejected ({})", status.as_u16()) });
    }
    if !status.is_success() {
        return json!({ "ok": false, "error": format!("HTTP {}", status.as_u16()) });
    }
    let json_body = response.json_value().await.unwrap_or(Value::Null);
    let ids: Vec<String> = json_body
        .get("data")
        .and_then(Value::as_array)
        .map(|models| {
            models.iter().filter_map(|m| m.get("id").and_then(Value::as_str).filter(|s| !s.is_empty())).map(str::to_string).collect()
        })
        .unwrap_or_default();
    json!({ "ok": true, "models_count": ids.len(), "sample": ids.iter().take(5).collect::<Vec<_>>() })
}

async fn test_connection(
    State(state): State<AppState>,
    session: SessionUser,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(Value::Object(body)) = parse_body(&body) else { return invalid_json() };

    let format;
    let base_url;
    let api_key;
    match body.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        Some(id) => {
            let row = match get_custom_provider_by_id(state.pool(), &session.user.id, id).await {
                Ok(Some(row)) => row,
                Ok(None) => return not_found(),
                Err(_) => return internal_error(),
            };
            let Some(parsed) = CustomProviderFormat::parse(&row.format) else { return internal_error() };
            format = parsed;
            base_url = body
                .get("base_url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&row.base_url)
                .to_string();
            let Ok(accounts) = list_accounts(state.pool(), &session.user.id, &row.slug).await else {
                return internal_error();
            };
            let Some(account) = accounts.first() else {
                return Json(json!({ "ok": false, "error": "no stored key for this provider" })).into_response();
            };
            if state.config().token_encryption_key.is_none() {
                return error(StatusCode::INTERNAL_SERVER_ERROR, "TOKEN_ENCRYPTION_KEY not configured");
            }
            let credential: StoredCredential =
                match decrypt_json(state.config().token_encryption_key.as_deref(), &account.encrypted_payload) {
                    Ok(credential) => credential,
                    Err(_) => return internal_error(),
                };
            api_key = credential.access_token;
        }
        None => {
            let Some(parsed) = body.get("format").and_then(Value::as_str).and_then(CustomProviderFormat::parse) else {
                return bad_request("format must be 'openai' or 'anthropic'");
            };
            format = parsed;
            base_url = body.get("base_url").and_then(Value::as_str).unwrap_or("").trim().to_string();
            api_key = body.get("api_key").and_then(Value::as_str).unwrap_or("").to_string();
            if api_key.is_empty() {
                return bad_request("api_key is required");
            }
        }
    }

    let opts = hosts_from_request(&state, &headers);
    let checked = match validate_upstream_base_url(&base_url, &opts) {
        Ok(url) => url,
        Err(err) => return bad_request(&err),
    };
    Json(test_custom_provider_connection(&state, format, &checked, &api_key).await).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::session::create_session;
    use crate::db::test_support::{insert_user, skip_without_db, test_pool, test_router, test_state, TEST_TOKEN_KEY};
    use crate::upstream::{MockTransport, TransportError, UpstreamResponse};
    use axum::body::Body;
    use axum::http::{header, Request};
    use http_body_util::BodyExt;
    use sqlx::PgPool;
    use tower::ServiceExt;

    const API_KEY: &str = "sk-upstream-secret-key-value";

    async fn body_json(response: Response) -> Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn signed_in(state: &AppState, email: &str) -> (crate::db::users::UserRow, String) {
        let user = insert_user(state.pool(), email).await;
        let (_, cookie) = create_session(state, &user.id, false).await.unwrap();
        (user, cookie.split(';').next().unwrap().to_string())
    }

    fn request(method: &str, uri: &str, cookie: Option<&str>, body: Option<Value>) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "app.example.com")
            .header(header::ORIGIN, "https://app.example.com")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(cookie) = cookie {
            builder = builder.header(header::COOKIE, cookie);
        }
        builder.body(body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty)).unwrap()
    }

    async fn call(state: &AppState, req: Request<Body>) -> Response {
        test_router(state.clone()).oneshot(req).await.unwrap()
    }

    fn valid_create_body() -> Value {
        json!({
            "name": "My Endpoint",
            "slug": "my-endpoint",
            "format": "openai",
            "base_url": "https://upstream.example.com/v1",
            "api_key": API_KEY,
        })
    }

    fn with(overrides: Value) -> Value {
        let mut body = valid_create_body();
        for (k, v) in overrides.as_object().unwrap() {
            body[k] = v.clone();
        }
        body
    }

    async fn create_provider(state: &AppState, cookie: &str, overrides: Value) -> Response {
        call(state, request("POST", "/api/custom-providers", Some(cookie), Some(with(overrides)))).await
    }

    async fn created(state: &AppState, cookie: &str, overrides: Value) -> Value {
        let res = create_provider(state, cookie, overrides).await;
        assert_eq!(res.status(), StatusCode::CREATED);
        body_json(res).await
    }

    async fn listed(state: &AppState, cookie: &str) -> Value {
        body_json(call(state, request("GET", "/api/custom-providers", Some(cookie), None)).await).await
    }

    async fn stored_accounts(pool: &PgPool, user_id: &str, slug: &str) -> Vec<AccountRow> {
        list_accounts(pool, user_id, slug).await.unwrap()
    }

    // --------------------------------------------------------------- POST / (create)

    #[tokio::test]
    async fn create_returns_201_with_a_masked_key_and_never_the_raw_key() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;

        let anon = call(&state, request("POST", "/api/custom-providers", None, None)).await;
        assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);

        let json = created(&state, &cookie, json!({})).await;
        assert_eq!(json["slug"], "my-endpoint");
        assert_eq!(json["name"], "My Endpoint");
        assert_eq!(json["format"], "openai");
        assert_eq!(json["base_url"], "https://upstream.example.com/v1");
        assert_eq!(json["models_mode"], "auto");
        assert_eq!(json["manual_models"], json!([]));
        assert_eq!(json["status"], "active");
        assert_eq!(json["key_mask"], "sk-ups…alue");
        assert_eq!(json["count_tokens_url"], Value::Null);
        assert!(!json.to_string().contains(API_KEY));
        // docs/auth.md: account_id is the provider's single upstream_accounts row (its stored
        // API key) — the Groups picker pins targets to it.
        let accounts = stored_accounts(&pool, &user.id, "my-endpoint").await;
        assert_eq!(json["account_id"], accounts[0].id);

        // The key is stored encrypted and decrypts back to the original value.
        let credential: StoredCredential = decrypt_json(Some(TEST_TOKEN_KEY), &accounts[0].encrypted_payload).unwrap();
        assert_eq!(credential.access_token, API_KEY);
    }

    #[tokio::test]
    async fn account_id_is_null_when_the_account_row_is_missing() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        created(&state, &cookie, json!({})).await;

        // Simulate the account row going missing without the provider row itself being deleted
        // (should never happen via the normal API, but the field must degrade to null).
        crate::db::accounts::delete_accounts_for_provider(&pool, &user.id, "my-endpoint").await.unwrap();
        assert_eq!(listed(&state, &cookie).await["providers"][0]["account_id"], Value::Null);
    }

    #[tokio::test]
    async fn create_refuses_every_invalid_field() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;

        for bad in [
            json!({ "format": "openrouter" }),
            json!({ "slug": "grok" }),
            json!({ "slug": "a" }),
            json!({ "name": "" }),
            json!({ "api_key": "" }),
            json!({ "models_mode": "live" }),
            json!({ "manual_models": (0..101).map(|i| format!("m{i}")).collect::<Vec<_>>() }),
            json!({ "base_url": format!("https://upstream.example.com/{}", "a".repeat(290)) }),
            json!({ "base_url": "http://upstream.example.com/v1" }),
            // The SSRF/loop guard also refuses this deploy's own APP_URL host.
            json!({ "base_url": "https://app.example.com/v1" }),
        ] {
            let res = create_provider(&state, &cookie, bad.clone()).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad} should be refused");
        }
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM custom_providers").fetch_one(&pool).await.unwrap();
        assert_eq!(count, 0, "a refused create writes nothing");
    }

    #[tokio::test]
    async fn create_stores_manual_models_and_appends_new_providers_last() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;

        let manual =
            created(&state, &cookie, json!({ "models_mode": "manual", "manual_models": ["model-a", "model-b"] })).await;
        assert_eq!(manual["manual_models"], json!(["model-a", "model-b"]));

        created(&state, &cookie, json!({ "slug": "second-endpoint", "name": "Second" })).await;
        let json = listed(&state, &cookie).await;
        let slugs: Vec<&str> =
            json["providers"].as_array().unwrap().iter().map(|p| p["slug"].as_str().unwrap()).collect();
        assert_eq!(slugs, vec!["my-endpoint", "second-endpoint"]);
        // Appended by position, not by the created_at tie-break.
        let orders: Vec<i32> =
            list_custom_providers(&pool, &user.id).await.unwrap().iter().map(|r| r.sort_order).collect();
        assert_eq!(orders, vec![0, 1]);
    }

    #[tokio::test]
    async fn a_slug_is_unique_per_user_and_the_cap_is_shared_with_cli_providers() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;
        created(&state, &cookie, json!({})).await;

        let duplicate = create_provider(&state, &cookie, json!({ "name": "Second" })).await;
        assert_eq!(duplicate.status(), StatusCode::CONFLICT);

        // The same slug is free for a different user.
        let (_, other_cookie) = signed_in(&state, "user_2@example.com").await;
        assert_eq!(create_provider(&state, &other_cookie, json!({})).await.status(), StatusCode::CREATED);

        // The 20-provider budget counts custom rows.
        for i in 0..19 {
            created(&state, &cookie, json!({ "slug": format!("existing-{i}"), "name": format!("Existing {i}") })).await;
        }
        let capped = create_provider(&state, &cookie, json!({ "slug": "one-too-many", "name": "Too many" })).await;
        assert_eq!(capped.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn a_create_whose_key_cannot_be_stored_leaves_the_slug_free() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;
        sqlx::query("ALTER TABLE upstream_accounts ADD CONSTRAINT refuse_writes CHECK (provider <> 'my-endpoint')")
            .execute(&pool)
            .await
            .unwrap();

        let failed = create_provider(&state, &cookie, json!({})).await;
        assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(listed(&state, &cookie).await["providers"], json!([]));

        sqlx::query("ALTER TABLE upstream_accounts DROP CONSTRAINT refuse_writes").execute(&pool).await.unwrap();
        created(&state, &cookie, json!({})).await;
    }

    #[tokio::test]
    async fn an_edit_whose_key_cannot_be_stored_changes_nothing() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;
        let id = created(&state, &cookie, json!({})).await["id"].as_str().unwrap().to_string();
        let before = listed(&state, &cookie).await;
        // The rename and the field edits pass, the key write after them does not.
        sqlx::query("ALTER TABLE upstream_accounts ADD CONSTRAINT refuse_writes CHECK (account_meta_json NOT LIKE '%sk-new%') NOT VALID")
            .execute(&pool)
            .await
            .unwrap();

        let edit = json!({ "slug": "renamed-endpoint", "name": "Renamed", "api_key": "sk-new-key-after-rename" });
        let failed = call(&state, request("PUT", &format!("/api/custom-providers/{id}"), Some(&cookie), Some(edit))).await;
        assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(listed(&state, &cookie).await, before);
    }

    // ------------------------------------------------------------------ GET / (list)

    #[tokio::test]
    async fn rows_with_an_equal_sort_order_list_by_created_at() {
        // Persisted rows share sort_order 0 (the column default and every user's first
        // endpoint), so the created_at tie-break decides their order.
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        for (id, slug, created_at) in [
            ("cprov_later", "later-endpoint", "2026-01-02T00:00:00.000Z"),
            ("cprov_earlier", "earlier-endpoint", "2026-01-01T00:00:00.000Z"),
        ] {
            sqlx::query(
                "INSERT INTO custom_providers (id, user_id, slug, name, format, base_url, count_tokens_url,
                 models_mode, manual_models_json, sort_order, created_at, updated_at)
                 VALUES ($1, $2, $3, $3, 'openai', 'https://x.example.com/v1', NULL, 'auto', NULL, 0, $4, $4)",
            )
            .bind(id)
            .bind(&user.id)
            .bind(slug)
            .bind(created_at)
            .execute(&pool)
            .await
            .unwrap();
        }

        let json = listed(&state, &cookie).await;
        let slugs: Vec<&str> =
            json["providers"].as_array().unwrap().iter().map(|p| p["slug"].as_str().unwrap()).collect();
        assert_eq!(slugs, vec!["earlier-endpoint", "later-endpoint"]);
    }

    #[tokio::test]
    async fn the_list_is_per_user_masked_and_reports_the_bench_state() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());

        let anon = call(&state, request("GET", "/api/custom-providers", None, None)).await;
        assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);

        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        created(&state, &cookie, json!({})).await;
        let json = listed(&state, &cookie).await;
        assert_eq!(json["providers"].as_array().unwrap().len(), 1);
        assert_eq!(json["providers"][0]["slug"], "my-endpoint");
        assert_eq!(json["providers"][0]["status"], "active");
        assert_eq!(json["providers"][0]["key_mask"], "sk-ups…alue");
        assert!(!json.to_string().contains(API_KEY));

        let account_id = stored_accounts(&pool, &user.id, "my-endpoint").await[0].id.clone();
        crate::pool::bench::mark_benched(&pool, &user.id, "my-endpoint", &account_id, 300_000, "429", state.now_ms())
            .await
            .unwrap();
        assert_eq!(listed(&state, &cookie).await["providers"][0]["status"], "benched");

        // Another user sees none of it, and with no pool extension nothing is shared.
        let (_, other) = signed_in(&state, "user_2@example.com").await;
        assert_eq!(listed(&state, &other).await["providers"], json!([]));
        assert_eq!(listed(&state, &other).await["shared"], json!([]));
    }

    // ------------------------------------------------- endpoints shared by a pool extension

    use crate::pool::extension::test_support::{owner_endpoint, SharedCustomExtension};
    use crate::providers::{AccountUsage, UsageWindow};
    use std::sync::Arc;

    const OWNER_BASE_URL: &str = "https://owner-gateway.example.com/v1";

    /// An owner lending `team-gw` (with bars for the viewer) and `mine` through an extension.
    async fn lending_state() -> Option<(AppState, Arc<SharedCustomExtension>, Vec<SharedCustomProvider>)> {
        let pool = test_pool().await?;
        let owner = insert_user(&pool, "owner@example.com").await;
        let mut team = owner_endpoint(&pool, &owner.id, "team-gw", "anthropic", OWNER_BASE_URL, Some(&["owner-only-model"])).await;
        team.usage = Some(AccountUsage {
            windows: vec![UsageWindow { label: "Allowance".into(), utilization: Some(40.0), resets_at: None, value: None, scope: None, window_seconds: None }],
            show_credits: false,
        });
        sqlx::query("UPDATE upstream_accounts SET strip_fast_mode = TRUE WHERE id = $1").bind(&team.account.id).execute(&pool).await.unwrap();
        team.account.strip_fast_mode = true;
        let mine = owner_endpoint(&pool, &owner.id, "mine", "openai", OWNER_BASE_URL, None).await;
        let lent = vec![team, mine];
        let ext = SharedCustomExtension::lending(lent.clone());
        let state = crate::pool::extension::test_support::state_with_extension(pool, MockTransport::new(), ext.clone());
        Some((state, ext, lent))
    }

    #[tokio::test]
    async fn the_list_carries_shared_endpoints_without_anything_that_locates_or_unlocks_them() {
        let Some((state, ext, lent)) = lending_state().await else { return skip_without_db() };
        let (_, cookie) = signed_in(&state, "borrower@example.com").await;
        // The borrower's own `mine` shadows the owner's.
        created(&state, &cookie, json!({ "slug": "mine" })).await;

        let json = listed(&state, &cookie).await;
        assert_eq!(json["providers"].as_array().unwrap().len(), 1, "the own list is unchanged");
        let shared = json["shared"].as_array().unwrap();
        assert_eq!(shared.len(), 2);
        let mut keys: Vec<&str> = shared[0].as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "account_id", "force_cache_ttl_1h", "format", "has_request_body", "id", "name", "shadowed", "share", "slug", "status",
                "strip_claude_code_line", "strip_fast_mode", "usage",
            ]
        );
        assert_eq!(shared[0]["id"], lent[0].provider.id);
        assert_eq!(shared[0]["slug"], "team-gw");
        assert_eq!(shared[0]["format"], "anthropic");
        assert_eq!(shared[0]["status"], "active");
        assert_eq!(shared[0]["account_id"], lent[0].account.id);
        assert_eq!(shared[0]["share"], json!({ "teamId": "team_1", "teamName": "Acme", "ownerLabel": "owner@example.com" }));
        assert_eq!(shared[0]["usage"]["windows"][0]["utilization"], 40.0);
        assert_eq!(shared[0]["shadowed"], false);
        assert_eq!(shared[0]["strip_fast_mode"], true, "the owner's request edits, which are the ones that apply");
        assert_eq!(shared[1]["slug"], "mine");
        assert_eq!(shared[1]["shadowed"], true);
        assert_eq!(shared[1]["usage"], Value::Null);
        let text = json["shared"].to_string();
        for secret in [OWNER_BASE_URL, "sk-owner", "owner-only-model", "key_mask", "count_tokens_url", "manual_models"] {
            assert!(!text.contains(secret), "{secret} leaked into the borrower's list");
        }
        assert_eq!(*ext.list_calls.lock().unwrap(), [true], "the list asks for the pool extension's bars");
    }

    #[tokio::test]
    async fn every_write_on_a_shared_endpoint_is_a_404_for_the_borrower() {
        let Some((state, _, lent)) = lending_state().await else { return skip_without_db() };
        let (_, cookie) = signed_in(&state, "borrower@example.com").await;
        let team = &lent[0];
        crate::pool::bench::mark_benched(state.pool(), &team.provider.user_id, "team-gw", &team.account.id, 300_000, "429", state.now_ms())
            .await
            .unwrap();
        let id = &team.provider.id;
        for (method, uri, body) in [
            ("PUT", format!("/api/custom-providers/{id}"), Some(json!({ "name": "Taken over", "api_key": "sk-borrower-key-value" }))),
            ("DELETE", format!("/api/custom-providers/{id}"), None),
            ("POST", format!("/api/custom-providers/{id}/unpause"), None),
            ("POST", "/api/custom-providers/test".to_string(), Some(json!({ "id": id }))),
            (
                "PATCH",
                format!("/api/providers/team-gw/accounts/{}", team.account.id),
                Some(json!({ "strip_fast_mode": false, "custom_label": "mine now" })),
            ),
        ] {
            let res = call(&state, request(method, &uri, Some(&cookie), body)).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{method} {uri}");
        }
        let stored = get_custom_provider_by_id(state.pool(), &team.provider.user_id, id).await.unwrap().expect("still there");
        assert_eq!(stored.name, team.provider.name);
        let account = stored_accounts(state.pool(), &team.provider.user_id, "team-gw").await.remove(0);
        assert_eq!(account.encrypted_payload, team.account.encrypted_payload);
        assert!(account.strip_fast_mode && account.custom_label.is_none());
        assert!(bench_until_from_row(&account, state.now_ms()).is_some(), "the owner's bench is theirs to clear");
    }

    // ------------------------------------------------------------------ PUT /order

    #[tokio::test]
    async fn the_order_write_persists_the_requested_order_and_returns_the_list_shape() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());

        let anon = call(&state, request("PUT", "/api/custom-providers/order", None, Some(json!({ "ids": [] })))).await;
        assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);

        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let first = created(&state, &cookie, json!({ "slug": "first-endpoint", "name": "first" })).await["id"]
            .as_str()
            .unwrap()
            .to_string();
        let second = created(&state, &cookie, json!({ "slug": "second-endpoint", "name": "second" })).await["id"]
            .as_str()
            .unwrap()
            .to_string();

        let res = call(
            &state,
            request("PUT", "/api/custom-providers/order", Some(&cookie), Some(json!({ "ids": [second, first] }))),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let json = body_json(res).await;
        let ids: Vec<&str> = json["providers"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec![second.as_str(), first.as_str()]);
        // Renumbered densely, in the requested order.
        let orders: Vec<i32> =
            list_custom_providers(&pool, &user.id).await.unwrap().iter().map(|r| r.sort_order).collect();
        assert_eq!(orders, vec![0, 1]);
        let slugs: Vec<String> = listed(&state, &cookie).await["providers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["slug"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(slugs, vec!["second-endpoint".to_string(), "first-endpoint".to_string()]);
    }

    #[tokio::test]
    async fn a_malformed_id_list_is_refused_without_changing_the_stored_order() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;
        let first = created(&state, &cookie, json!({ "slug": "first-endpoint", "name": "first" })).await["id"]
            .as_str()
            .unwrap()
            .to_string();
        let second = created(&state, &cookie, json!({ "slug": "second-endpoint", "name": "second" })).await["id"]
            .as_str()
            .unwrap()
            .to_string();
        // Another user's id is as foreign as an invented one.
        let (_, other_cookie) = signed_in(&state, "user_2@example.com").await;
        let theirs = created(&state, &other_cookie, json!({ "slug": "theirs", "name": "theirs" })).await["id"]
            .as_str()
            .unwrap()
            .to_string();
        let before: Vec<String> = listed(&state, &cookie).await["providers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["slug"].as_str().unwrap().to_string())
            .collect();

        for bad in [
            json!({ "ids": [second.clone()] }),
            json!({ "ids": [first.clone(), second.clone(), "cprov_foreign"] }),
            json!({ "ids": [first.clone(), first.clone()] }),
            json!({ "ids": [first.clone(), theirs] }),
            json!({ "ids": "not-an-array" }),
            json!({ "ids": [1, 2] }),
        ] {
            let res = call(&state, request("PUT", "/api/custom-providers/order", Some(&cookie), Some(bad.clone()))).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad} should be refused");
            let after: Vec<String> = listed(&state, &cookie).await["providers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["slug"].as_str().unwrap().to_string())
                .collect();
            assert_eq!(after, before);
        }
    }

    // -------------------------------------------------------------------- PUT /:id

    #[tokio::test]
    async fn update_is_scoped_to_the_owner_and_keeps_the_stored_key_when_none_is_sent() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;

        let unknown = call(
            &state,
            request("PUT", "/api/custom-providers/nonexistent", Some(&cookie), Some(json!({ "name": "x" }))),
        )
        .await;
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);

        let id = created(&state, &cookie, json!({})).await["id"].as_str().unwrap().to_string();
        let (_, other_cookie) = signed_in(&state, "user_2@example.com").await;
        let theirs = call(
            &state,
            request("PUT", &format!("/api/custom-providers/{id}"), Some(&other_cookie), Some(json!({ "name": "x" }))),
        )
        .await;
        assert_eq!(theirs.status(), StatusCode::NOT_FOUND);

        let res = call(
            &state,
            request(
                "PUT",
                &format!("/api/custom-providers/{id}"),
                Some(&cookie),
                Some(json!({ "name": "Renamed", "base_url": "https://new-upstream.example.com/v1" })),
            ),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let json = body_json(res).await;
        assert_eq!(json["name"], "Renamed");
        assert_eq!(json["base_url"], "https://new-upstream.example.com/v1");
        assert_eq!(json["key_mask"], "sk-ups…alue");
        let accounts = stored_accounts(&pool, &user.id, "my-endpoint").await;
        // Same account row throughout — updates replace the key in place.
        assert_eq!(json["account_id"], accounts[0].id);
        let credential: StoredCredential = decrypt_json(Some(TEST_TOKEN_KEY), &accounts[0].encrypted_payload).unwrap();
        assert_eq!(credential.access_token, API_KEY);

        // A blank api_key keeps the stored key (no-op).
        let blank = call(
            &state,
            request("PUT", &format!("/api/custom-providers/{id}"), Some(&cookie), Some(json!({ "api_key": "" }))),
        )
        .await;
        assert_eq!(blank.status(), StatusCode::OK);
        let accounts = stored_accounts(&pool, &user.id, "my-endpoint").await;
        let credential: StoredCredential = decrypt_json(Some(TEST_TOKEN_KEY), &accounts[0].encrypted_payload).unwrap();
        assert_eq!(credential.access_token, API_KEY);
    }

    #[tokio::test]
    async fn update_replaces_the_stored_key_and_mask_in_place() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let id = created(&state, &cookie, json!({})).await["id"].as_str().unwrap().to_string();

        let res = call(
            &state,
            request(
                "PUT",
                &format!("/api/custom-providers/{id}"),
                Some(&cookie),
                Some(json!({ "api_key": "sk-brand-new-rotated-key-9999" })),
            ),
        )
        .await;
        let json = body_json(res).await;
        assert_ne!(json["key_mask"], "sk-ups…alue");
        let accounts = stored_accounts(&pool, &user.id, "my-endpoint").await;
        // Still exactly one account row — replaced in place, not duplicated.
        assert_eq!(accounts.len(), 1);
        let credential: StoredCredential = decrypt_json(Some(TEST_TOKEN_KEY), &accounts[0].encrypted_payload).unwrap();
        assert_eq!(credential.access_token, "sk-brand-new-rotated-key-9999");
    }

    #[tokio::test]
    async fn format_is_immutable_and_a_bad_base_url_or_slug_is_refused() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;
        let id = created(&state, &cookie, json!({})).await["id"].as_str().unwrap().to_string();
        let uri = format!("/api/custom-providers/{id}");

        for bad in [
            json!({ "format": "anthropic" }),
            json!({ "base_url": "https://127.0.0.1/v1" }),
            json!({ "slug": "grok" }),
            json!({ "slug": "a" }),
            json!({ "slug": "Bad Slug" }),
            json!({ "slug": 7 }),
        ] {
            let res = call(&state, request("PUT", &uri, Some(&cookie), Some(bad.clone()))).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad} should be refused");
        }

        // Re-sending the same slug/format is a no-op, not an error.
        let same = call(
            &state,
            request("PUT", &uri, Some(&cookie), Some(json!({ "slug": "my-endpoint", "format": "openai", "name": "Still fine" }))),
        )
        .await;
        assert_eq!(same.status(), StatusCode::OK);
        assert_eq!(body_json(same).await["slug"], "my-endpoint");
    }

    #[tokio::test]
    async fn renaming_the_slug_moves_the_key_the_pool_settings_and_the_group_targets() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let provider = created(&state, &cookie, json!({})).await;
        let id = provider["id"].as_str().unwrap().to_string();
        let account_id = provider["account_id"].as_str().unwrap().to_string();
        let line = call(
            &state,
            request(
                "PATCH",
                &format!("/api/providers/my-endpoint/accounts/{account_id}"),
                Some(&cookie),
                Some(json!({ "strip_claude_code_line": true })),
            ),
        )
        .await;
        assert_eq!(line.status(), StatusCode::OK);
        crate::db::provider_settings::set_provider_strategy(&pool, &user.id, "my-endpoint", "ordered").await.unwrap();
        // An orphaned settings row under the target slug must not block the rename.
        crate::db::provider_settings::set_provider_strategy(&pool, &user.id, "renamed-endpoint", "ordered").await.unwrap();
        let group = call(
            &state,
            request(
                "POST",
                "/api/model-groups",
                Some(&cookie),
                Some(json!({
                    "name": "Mixed",
                    "slug": "mixed",
                    "models": [{
                        "name": "gpt-4o",
                        "targets": [
                            "my-endpoint/gpt-4o",
                            { "model": "my-endpoint/gpt-4o", "account_id": account_id },
                            "grok/grok-4.5",
                        ],
                    }],
                })),
            ),
        )
        .await;
        assert_eq!(group.status(), StatusCode::CREATED);

        let res = call(
            &state,
            request(
                "PUT",
                &format!("/api/custom-providers/{id}"),
                Some(&cookie),
                Some(json!({ "slug": " Renamed-Endpoint ", "name": "Renamed", "api_key": "sk-new-key-after-rename" })),
            ),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let json = body_json(res).await;
        assert_eq!(json["slug"], "renamed-endpoint");
        assert_eq!(json["name"], "Renamed");
        assert_eq!(json["account_id"], account_id, "the key row moves, it is not recreated");
        assert_eq!(json["key_mask"], mask_api_key("sk-new-key-after-rename"));
        assert_eq!((json["strip_fast_mode"].clone(), json["strip_claude_code_line"].clone()), (json!(false), json!(true)), "the switches move with the key row");

        assert!(stored_accounts(&pool, &user.id, "my-endpoint").await.is_empty());
        let moved = stored_accounts(&pool, &user.id, "renamed-endpoint").await;
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].id, account_id);
        let settings: Vec<String> =
            sqlx::query_scalar("SELECT provider FROM provider_settings WHERE user_id = $1 ORDER BY provider")
                .bind(&user.id)
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(settings, vec!["renamed-endpoint".to_string()]);

        let groups = body_json(call(&state, request("GET", "/api/model-groups", Some(&cookie), None)).await).await;
        let targets = &groups["groups"][0]["models"][0]["targets"];
        assert_eq!(targets[0]["model"], "renamed-endpoint/gpt-4o");
        assert_eq!(targets[1]["model"], "renamed-endpoint/gpt-4o");
        assert_eq!(targets[1]["account_id"], account_id, "a pinned target keeps its pin");
        assert_eq!(targets[2]["model"], "grok/grok-4.5", "other providers' targets are untouched");
        assert_eq!(
            groups["groups"][0]["models"][0]["routing"]["targets"][1]["reason"],
            Value::Null,
            "the pinned target still resolves under the new prefix"
        );

        // The old prefix is free again and the new one is what the list reports.
        let listed = listed(&state, &cookie).await;
        assert_eq!(listed["providers"][0]["slug"], "renamed-endpoint");
        let reused = create_provider(&state, &cookie, json!({ "slug": "my-endpoint", "name": "Reused" })).await;
        assert_eq!(reused.status(), StatusCode::CREATED);
    }

    #[tokio::test]
    async fn a_rename_onto_a_taken_slug_is_a_conflict_that_changes_nothing() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let (_, other_cookie) = signed_in(&state, "user_2@example.com").await;
        let id = created(&state, &cookie, json!({})).await["id"].as_str().unwrap().to_string();
        created(&state, &cookie, json!({ "slug": "second-endpoint", "name": "Second" })).await;
        crate::db::cli::insert_cli_provider(
            &pool,
            crate::db::cli::NewCliProvider {
                user_id: &user.id,
                device_id: None,
                slug: "cli-endpoint",
                name: "cli",
                format: "openai",
                models_json: None,
                model_filter_json: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
        created(&state, &other_cookie, json!({ "slug": "theirs", "name": "Theirs" })).await;
        let uri = format!("/api/custom-providers/{id}");

        for taken in ["second-endpoint", "cli-endpoint"] {
            let res =
                call(&state, request("PUT", &uri, Some(&cookie), Some(json!({ "slug": taken, "name": "Changed" })))).await;
            assert_eq!(res.status(), StatusCode::CONFLICT, "{taken} should be refused");
            let stored = get_custom_provider_by_id(&pool, &user.id, &id).await.unwrap().unwrap();
            assert_eq!(stored.slug, "my-endpoint");
            assert_eq!(stored.name, "My Endpoint", "a refused rename applies none of the other fields");
        }

        // Another user's slug is a different namespace.
        let res = call(&state, request("PUT", &uri, Some(&cookie), Some(json!({ "slug": "theirs" })))).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await["slug"], "theirs");
        // ...and the owner cannot rename someone else's provider at all.
        let res = call(&state, request("PUT", &uri, Some(&other_cookie), Some(json!({ "slug": "mine-now" })))).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    // ------------------------------------------------------------- count_tokens_mode & url

    #[tokio::test]
    async fn count_tokens_mode_and_url_are_validated_on_create_and_only_for_the_openai_format() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;

        // Default mode on openai is estimate with null url.
        let def = created(&state, &cookie, json!({ "slug": "def-est" })).await;
        assert_eq!(def["count_tokens_mode"], "estimate");
        assert_eq!(def["count_tokens_url"], Value::Null);

        // Explicit off mode clears any url.
        let off = created(&state, &cookie, json!({ "slug": "mode-off", "count_tokens_mode": "off" })).await;
        assert_eq!(off["count_tokens_mode"], "off");
        assert_eq!(off["count_tokens_url"], Value::Null);

        // Backward-compat: omitting count_tokens_mode with a URL selects "url".
        let ok = created(&state, &cookie, json!({ "slug": "compat-url", "count_tokens_url": "https://count.example.com/anthropic/count_tokens" })).await;
        assert_eq!(ok["count_tokens_mode"], "url");
        assert_eq!(ok["count_tokens_url"], "https://count.example.com/anthropic/count_tokens");

        // Explicit url mode with a valid URL succeeds.
        let explicit_url = created(
            &state,
            &cookie,
            json!({
                "slug": "explicit-url",
                "count_tokens_mode": "url",
                "count_tokens_url": "https://count.example.com/anthropic/count_tokens",
            }),
        )
        .await;
        assert_eq!(explicit_url["count_tokens_mode"], "url");
        assert_eq!(explicit_url["count_tokens_url"], "https://count.example.com/anthropic/count_tokens");

        for bad in [
            json!({ "slug": "b1", "count_tokens_url": "http://count.example.com/count_tokens" }),
            json!({ "slug": "b2", "count_tokens_url": "https://127.0.0.1/count_tokens" }),
            json!({ "slug": "b3", "count_tokens_url": format!("https://count.example.com/{}", "a".repeat(290)) }),
            json!({ "slug": "b4", "count_tokens_mode": "url" }),
            json!({ "slug": "b5", "count_tokens_mode": "bogus" }),
            json!({
                "slug": "b6",
                "format": "anthropic",
                "base_url": "https://upstream.example.com",
                "count_tokens_url": "https://count.example.com/count_tokens",
            }),
            json!({
                "slug": "b7",
                "format": "anthropic",
                "base_url": "https://upstream.example.com",
                "count_tokens_mode": "off",
            }),
        ] {
            let res = create_provider(&state, &cookie, bad.clone()).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad} should be refused");
        }
    }

    #[tokio::test]
    async fn count_tokens_mode_and_url_transition_cleanly_on_update() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;
        let stored = "https://count.example.com/count_tokens";

        for (idx, (label, patch, expected_mode, expected_url)) in [
            ("omitted keeps stored mode and url", json!({ "name": "Renamed" }), "url", json!(stored)),
            ("clearing url without mode falls back to estimate", json!({ "count_tokens_url": "" }), "estimate", Value::Null),
            ("null url without mode falls back to estimate", json!({ "count_tokens_url": null }), "estimate", Value::Null),
            (
                "replacing url keeps url mode",
                json!({ "count_tokens_url": "https://other.example.com/count" }),
                "url",
                json!("https://other.example.com/count"),
            ),
            ("switching to off clears url", json!({ "count_tokens_mode": "off" }), "off", Value::Null),
            ("switching to estimate clears url", json!({ "count_tokens_mode": "estimate" }), "estimate", Value::Null),
            ("explicit url mode without url keeps existing url", json!({ "count_tokens_mode": "url" }), "url", json!(stored)),
        ]
        .into_iter()
        .enumerate()
        {
            let id = created(
                &state,
                &cookie,
                json!({ "slug": format!("s{idx}"), "count_tokens_url": stored }),
            )
            .await["id"]
                .as_str()
                .unwrap()
                .to_string();
            let res = call(&state, request("PUT", &format!("/api/custom-providers/{id}"), Some(&cookie), Some(patch))).await;
            assert_eq!(res.status(), StatusCode::OK, "{label}");
            let body = body_json(res).await;
            assert_eq!(body["count_tokens_mode"], expected_mode, "{label}");
            assert_eq!(body["count_tokens_url"], expected_url, "{label}");
        }

        // Switching to `url` with no stored URL and no URL in the body is refused, as is an
        // invalid URL or setting either field on an anthropic-format provider.
        let openai = created(&state, &cookie, json!({ "slug": "openai-endpoint" })).await["id"].as_str().unwrap().to_string();
        for bad in [
            json!({ "count_tokens_mode": "url" }),
            json!({ "count_tokens_mode": "invalid" }),
            json!({ "count_tokens_url": "https://127.0.0.1/count_tokens" }),
        ] {
            let res = call(
                &state,
                request("PUT", &format!("/api/custom-providers/{openai}"), Some(&cookie), Some(bad.clone())),
            )
            .await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad} should be refused");
        }

        let anthropic = created(
            &state,
            &cookie,
            json!({ "slug": "my-claude-endpoint", "format": "anthropic", "base_url": "https://upstream.example.com" }),
        )
        .await["id"]
            .as_str()
            .unwrap()
            .to_string();
        for bad in [json!({ "count_tokens_url": stored }), json!({ "count_tokens_mode": "off" })] {
            let res = call(
                &state,
                request("PUT", &format!("/api/custom-providers/{anthropic}"), Some(&cookie), Some(bad.clone())),
            )
            .await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad} should be refused on anthropic");
        }
    }

    // ----------------------------------------------------------------- DELETE /:id

    #[tokio::test]
    async fn delete_removes_the_provider_and_its_accounts_and_never_crosses_users() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;

        let unknown = call(&state, request("DELETE", "/api/custom-providers/nonexistent", Some(&cookie), None)).await;
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);

        let id = created(&state, &cookie, json!({})).await["id"].as_str().unwrap().to_string();
        assert_eq!(stored_accounts(&pool, &user.id, "my-endpoint").await.len(), 1);
        crate::db::provider_settings::set_provider_strategy(&pool, &user.id, "my-endpoint", "ordered").await.unwrap();

        let (_, other_cookie) = signed_in(&state, "user_2@example.com").await;
        let theirs = call(&state, request("DELETE", &format!("/api/custom-providers/{id}"), Some(&other_cookie), None)).await;
        assert_eq!(theirs.status(), StatusCode::NOT_FOUND);
        assert_eq!(stored_accounts(&pool, &user.id, "my-endpoint").await.len(), 1);

        let res = call(&state, request("DELETE", &format!("/api/custom-providers/{id}"), Some(&cookie), None)).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, json!({ "ok": true }));
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM custom_providers").fetch_one(&pool).await.unwrap();
        assert_eq!(count, 0);
        assert!(stored_accounts(&pool, &user.id, "my-endpoint").await.is_empty());
        let settings: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider_settings").fetch_one(&pool).await.unwrap();
        assert_eq!(settings, 0, "a later endpoint under the same slug inherits nothing");
    }

    // ---------------------------------------------------------- POST /:id/unpause

    #[tokio::test]
    async fn unpause_clears_the_bench_without_touching_the_stored_key() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let now = state.now_ms();

        let anon = call(&state, request("POST", "/api/custom-providers/cprov_1/unpause", None, None)).await;
        assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);

        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let unknown = call(&state, request("POST", "/api/custom-providers/nonexistent/unpause", Some(&cookie), None)).await;
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
        assert_eq!(body_json(unknown).await, json!({ "error": "not found" }));

        let id = created(&state, &cookie, json!({})).await["id"].as_str().unwrap().to_string();
        let account = stored_accounts(&pool, &user.id, "my-endpoint").await.remove(0);
        crate::pool::bench::mark_benched(&pool, &user.id, "my-endpoint", &account.id, 300_000, "429", now).await.unwrap();
        assert_eq!(listed(&state, &cookie).await["providers"][0]["status"], "benched");

        // Another user's provider id is a 404 and leaves the bench alone.
        let (_, other_cookie) = signed_in(&state, "user_2@example.com").await;
        let theirs = call(&state, request("POST", &format!("/api/custom-providers/{id}/unpause"), Some(&other_cookie), None)).await;
        assert_eq!(theirs.status(), StatusCode::NOT_FOUND);
        assert!(crate::pool::bench::is_benched(&pool, &user.id, &account.id, now).await.unwrap());

        let res = call(&state, request("POST", &format!("/api/custom-providers/{id}/unpause"), Some(&cookie), None)).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, json!({ "ok": true }));
        assert!(!crate::pool::bench::is_benched(&pool, &user.id, &account.id, now).await.unwrap());
        assert_eq!(stored_accounts(&pool, &user.id, "my-endpoint").await[0].encrypted_payload, account.encrypted_payload);
        assert_eq!(listed(&state, &cookie).await["providers"][0]["status"], "active");

        // Unpausing a provider that is not benched is still a 200.
        let again = call(&state, request("POST", &format!("/api/custom-providers/{id}/unpause"), Some(&cookie), None)).await;
        assert_eq!(again.status(), StatusCode::OK);
        assert_eq!(body_json(again).await, json!({ "ok": true }));
    }

    // -------------------------------------------------------------------- POST /test

    async fn test_probe(state: &AppState, cookie: &str, body: Value) -> Response {
        call(state, request("POST", "/api/custom-providers/test", Some(cookie), Some(body))).await
    }

    fn probe_body() -> Value {
        json!({ "format": "openai", "base_url": "https://upstream.example.com/v1", "api_key": "sk-test" })
    }

    #[tokio::test]
    async fn the_test_probe_maps_every_upstream_outcome() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;

        transport.respond_json(StatusCode::OK, json!({ "data": [{ "id": "m1" }, { "id": "m2" }] }));
        let json = body_json(test_probe(&state, &cookie, probe_body()).await).await;
        assert_eq!(json, json!({ "ok": true, "models_count": 2, "sample": ["m1", "m2"] }));

        transport.expect(|_| Ok(UpstreamResponse::from_bytes(StatusCode::NOT_FOUND, Default::default(), "not found")));
        let json = body_json(test_probe(&state, &cookie, probe_body()).await).await;
        assert_eq!(json["ok"], true);
        assert_eq!(json["models_count"], Value::Null);
        assert!(json["note"].as_str().unwrap().contains("no models endpoint"));

        transport.expect(|_| Ok(UpstreamResponse::from_bytes(StatusCode::UNAUTHORIZED, Default::default(), "nope")));
        let json = body_json(test_probe(&state, &cookie, probe_body()).await).await;
        assert_eq!(json, json!({ "ok": false, "error": "auth rejected (401)" }));

        transport.expect(|_| Err(TransportError::Other("simulated network failure".into())));
        let json = body_json(test_probe(&state, &cookie, probe_body()).await).await;
        assert_eq!(json, json!({ "ok": false, "error": "unreachable/timeout" }));

        transport.expect(|_| Ok(UpstreamResponse::from_bytes(StatusCode::INTERNAL_SERVER_ERROR, Default::default(), "boom")));
        let json = body_json(test_probe(&state, &cookie, probe_body()).await).await;
        assert_eq!(json, json!({ "ok": false, "error": "HTTP 500" }));
    }

    #[tokio::test]
    async fn the_test_probe_runs_the_url_guard_before_probing() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        // The transport has no handler: any upstream call would panic before the assertion.
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;

        let res = test_probe(
            &state,
            &cookie,
            json!({ "format": "openai", "base_url": "http://insecure.example.com", "api_key": "sk-test" }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(transport.requests().is_empty());
    }

    #[tokio::test]
    async fn the_test_probe_uses_the_stored_key_for_a_saved_provider() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;
        let id = created(&state, &cookie, json!({})).await["id"].as_str().unwrap().to_string();
        transport.respond_json(StatusCode::OK, json!({ "data": [] }));

        let res = test_probe(&state, &cookie, json!({ "id": id })).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(transport.requests()[0].header("authorization"), Some(format!("Bearer {API_KEY}").as_str()));
        assert_eq!(transport.requests()[0].url, "https://upstream.example.com/v1/models");

        // An unknown id is a 404 before any probe.
        let missing = test_probe(&state, &cookie, json!({ "id": "cprov_missing" })).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }
}
