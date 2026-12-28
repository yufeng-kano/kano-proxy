//! `/api/providers`, the session-authenticated surface behind the admin Providers page
//! (docs/admin-ui.md § Providers page) and the provider login flows (docs/auth.md § Provider
//! accounts).
//!
//! Three things live here and nowhere else: the account list with its computed status dot,
//! the OAuth login start/complete handlers for the builtin providers, and the pool's
//! routing-strategy write. Every upstream call goes through `cx.transport()`; a decrypted
//! credential never leaves this module.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use futures::stream::{self, StreamExt};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::auth::pkce::parse_code_hash_state;
use crate::auth::provider_oauth::{
    antigravity_oauth_client, begin_antigravity_authorization, begin_claude_authorization, exchange_antigravity_code,
    exchange_claude_code, extract_chatgpt_account_id, extract_jwt_expiry_iso, parse_antigravity_callback,
    AntigravityOAuth, CodexDeviceAuth, OAuthTokens, PendingAntigravityOAuth, PendingOAuth,
};
use crate::auth::session::SessionUser;
use crate::crypto::token_crypto::encrypt_json;
use crate::db::accounts::{
    UsageSnapshot,
    account_profile_meta, acquire_usage_lock, get_account, insert_account, is_usage_fresh, iso_from_ms, list_accounts,
    parse_iso_ms, read_usage_snapshot, remove_account, replace_account_credential,
    set_account_priorities, update_account_settings, AccountRow, AccountSettingsUpdate, NewAccount,
};
use crate::db::oauth_states::{
    delete_expired_states, delete_state, get_provider_state, insert_provider_state, list_provider_states,
    OAuthLoginStateRow, LOGIN_STATE_TTL_MS,
};
use crate::db::provider_settings::{get_provider_strategy, set_provider_strategy};
use crate::db::cli::get_cli_provider_by_slug;
use crate::db::custom_providers::get_custom_provider_by_slug;
use crate::http::errors::{admin_error as error, internal_error};
use crate::ids::{new_id, now_iso};
use crate::pool::bench::{bench_until_from_row, clear_bench, scope_bench_until_from_row};
use crate::pool::extension::ListSharedOptions;
use crate::pool::sign_in::{sign_in_end_notice, sign_in_state, SignIn};
use crate::pool::{SharedAccount, StoredCredential};
use crate::providers::antigravity::bootstrap_antigravity_project;
use crate::providers::claude_code::{FABLE_MODEL_PREFIX, FABLE_QUOTA_SCOPE};
use crate::providers::codex_usage::{fetch_codex_usage_json, usage_payload_value};
use crate::providers::identity::{
    codex_identity, fetch_antigravity_identity, fetch_claude_identity, fetch_grok_identity, fetch_opencode_identity,
    pick_account_label,
};
use crate::providers::opencode_go;
use crate::providers::registry::get_adapter;
use crate::providers::types::{DynAdapter, UsageWindow};
use crate::providers::usage_refresh::fetch_and_persist_usage;
use crate::providers::ProviderId;
use crate::routing::facts::{credits_usable, usage_window_unusable_until, windows_unusable_until};
use crate::routing::strategy::DEFAULT_STRATEGY;
use crate::upstream::UpstreamRequest;
use crate::AppState;

/// Grok's public device-flow client, used when `GROK_OAUTH_CLIENT_ID` is unset.
const GROK_DEFAULT_CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const GROK_DEVICE_CODE_URL: &str = "https://auth.x.ai/oauth2/device/code";
const GROK_TOKEN_URL: &str = "https://auth.x.ai/oauth2/token";
const GROK_SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";
const CODEX_VERIFICATION_URI: &str = "https://auth.openai.com/codex/device";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/{provider}", patch(set_strategy))
        .route("/{provider}/accounts", get(list_accounts_route))
        .route("/{provider}/accounts/import", post(import_account))
        .route("/{provider}/accounts/order", put(reorder))
        .route("/{provider}/accounts/{id}", patch(patch_account).delete(delete_account))
        .route("/{provider}/accounts/{id}/unpause", post(unpause))
        .route("/{provider}/login", post(login))
        .route("/{provider}/login/{id}/complete", post(login_complete))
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

// --------------------------------------------------------------- GET /:provider/accounts

#[derive(Debug, Deserialize, Default)]
struct AccountsQuery {
    refresh: Option<String>,
}

/// One row of `GET /:provider/accounts`, before the status pass rewrites `status`.
struct AccountView {
    id: String,
    status: &'static str,
    label: String,
    custom_label: Option<String>,
    account: Option<Map<String, Value>>,
    usage_windows: Option<Vec<Value>>,
    /// A shared Codex row's stored `credits`, where the pool extension shows them to this viewer.
    /// Always `None` on an own row, whose credits ride in `account`.
    usage_credits: Option<Value>,
    error: Option<String>,
    share: Option<crate::pool::ShareInfo>,
    /// The row's own opt-in; always `false` on a shared row (the owner's setting).
    allow_credits: bool,
    /// The account's request edits (docs/providers.md § Request edits). On a shared row these
    /// are the owner's, read-only to the viewer, since they are the ones that apply.
    strip_fast_mode: bool,
    strip_claude_code_line: bool,
    force_cache_ttl_1h: bool,
    /// Routable only because of credits: opted in, credits usable, an account-wide window
    /// exhausted (docs/providers.md § Routing module status surfaces).
    on_credits: bool,
    /// A bench is running on the row right now, whatever `status` says: an expired sign-in
    /// reads `reauth` with or without one, and Resume needs to know which.
    benched: bool,
    /// Set while the refresh token has been refused but the access token still works
    /// (docs/providers.md § Sign-in state): when requests through this account stop. Own rows
    /// only.
    sign_in_expires_at: Option<String>,
    // Routing facts behind the dot, never serialized: the router's merge key (the row's
    // priority in the viewer's pool, then created_at), the end of the limit that reads
    // "limited" (computed before any pool extension bar is added, so those never colour the dot), and
    // whether the row can serve Fable right now: a seat with Fable whose Fable scope is neither
    // spent nor benched (always true for adapters without either rule).
    priority: i32,
    created_at: String,
    limited_until: Option<i64>,
    serves_fable: bool,
}

impl AccountView {
    fn to_json(&self) -> Value {
        let mut out = json!({
            "id": self.id,
            "status": self.status,
            "label": self.label,
            "custom_label": self.custom_label,
            "account": self.account,
            "usage": self.usage_windows.as_ref().map(|w| match &self.usage_credits {
                Some(credits) => json!({ "windows": w, "credits": credits }),
                None => json!({ "windows": w }),
            }),
            "error": self.error,
            "allow_credits": self.allow_credits,
            "on_credits": self.on_credits,
            "strip_fast_mode": self.strip_fast_mode,
            "strip_claude_code_line": self.strip_claude_code_line,
            "force_cache_ttl_1h": self.force_cache_ttl_1h,
            "benched": self.benched,
            "sign_in_expires_at": self.sign_in_expires_at,
        });
        if let Some(share) = &self.share {
            out["share"] = json!({
                "teamId": share.team_id,
                "teamName": share.team_name,
                "ownerLabel": share.owner_label,
            });
        }
        out
    }
}

/// The end the provider stated for this row's sign-in, once it is close enough to be worth a
/// notice (docs/providers.md § Sign-in state "Stated end"). It lives inside the encrypted
/// credential, so the payload is decrypted here, and only for Claude Code, the one provider
/// that states one; an unreadable payload simply has none.
fn stated_sign_in_end(state: &AppState, provider: ProviderId, row: &AccountRow, now_ms: i64) -> Option<i64> {
    if provider != ProviderId::ClaudeCode {
        return None;
    }
    let key = state.config().token_encryption_key.as_deref();
    let credential: StoredCredential = crate::crypto::token_crypto::decrypt_json(key, &row.encrypted_payload).ok()?;
    sign_in_end_notice(&credential, now_ms)
}

/// `401`, `unauthorized` or `invalid.?token` ("invalid token", "invalid_token",
/// "invalidtoken"), case-insensitively, in the stored usage error text.
fn looks_unauthorized(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("401")
        || lower.contains("unauthorized")
        || lower.match_indices("invalid").any(|(at, needle)| {
            let rest = &lower[at + needle.len()..];
            // The one optional character between the words may be multi-byte.
            rest.starts_with("token") || rest.chars().next().is_some_and(|c| rest[c.len_utf8()..].starts_with("token"))
        })
}

/// The display label precedence the Providers page shows: the user's own name first, then the
/// upstream identity, then whatever the row was bound with.
fn display_label(row: &AccountRow, meta: Option<&Map<String, Value>>) -> String {
    let from_meta = |key: &str| meta.and_then(|m| m.get(key)).and_then(Value::as_str).filter(|s| !s.is_empty());
    let custom = row.custom_label.as_deref().filter(|s| !s.is_empty());
    // One OpenCode login can hold several workspaces, each its own subscription.
    if let (None, Some(email), Some(org)) = (custom, from_meta("email"), from_meta("org_name")) {
        return format!("{email} ({org})");
    }
    custom
        .or_else(|| from_meta("email"))
        .or_else(|| from_meta("display_name"))
        .or_else(|| from_meta("username"))
        .or_else(|| row.label.as_deref().filter(|s| !s.is_empty()))
        .unwrap_or(&row.id)
        .to_string()
}

/// The row's `account_meta_json` object, without the usage snapshot's newer facts.
fn meta_object(row: &AccountRow) -> Option<Map<String, Value>> {
    let raw = row.account_meta_json.as_deref()?;
    match serde_json::from_str(raw) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn windows_json(windows: &[UsageWindow]) -> Vec<Value> {
    windows.iter().map(|w| serde_json::to_value(w).expect("usage window serializes")).collect()
}

fn merged_meta(base: Option<Map<String, Value>>, extra: Option<&Map<String, Value>>) -> Option<Map<String, Value>> {
    let Some(extra) = extra else { return base };
    let mut out = base.unwrap_or_default();
    for (k, v) in extra {
        out.insert(k.clone(), v.clone());
    }
    Some(out)
}

/// How many of the viewer's own accounts are asked for usage at once. One slow upstream then
/// delays its own row, not the sum of the pool, and a large pool cannot take every connection.
const USAGE_FETCH_CONCURRENCY: usize = 4;

/// What [`account_usage`] found for one row. The default is an account whose adapter reports no
/// usage, or whose first fetch another caller is still making.
#[derive(Default)]
struct OwnUsage {
    snapshot: Option<UsageSnapshot>,
    error: Option<String>,
    /// The upstream refused the sign-in itself, so the row reads `reauth`.
    unauthorized: bool,
}

/// Usage for one of the viewer's own rows: cache hit, single-flight fetch, or the stored
/// snapshot when another caller holds the lock (docs/providers.md § Usage cache).
async fn account_usage(cx: &AppState, row: &AccountRow, adapter: &DynAdapter, force: bool) -> OwnUsage {
    if !adapter.has_fetch_usage() {
        return OwnUsage::default();
    }
    let fresh = !force && is_usage_fresh(row, cx.now_ms());
    let mut cached = if fresh { read_usage_snapshot(row) } else { None };
    let lock_token = match cached {
        Some(_) => None,
        None => acquire_usage_lock(cx.pool(), &row.id).await.ok().flatten(),
    };
    // Lost the lock: another request is already calling upstream, so serve whatever snapshot
    // exists rather than queueing behind it.
    if cached.is_none() && lock_token.is_none() {
        cached = read_usage_snapshot(row);
    }

    let (snapshot, error) = match (cached, lock_token) {
        (Some(cached), _) => {
            let error = cached.error.clone();
            (Some(cached), error)
        }
        (None, None) => return OwnUsage::default(),
        // Shared core with the routing module's background refresh — the lock/fetch/write
        // sequence itself lives in `usage_refresh`, never duplicated here.
        (None, Some(lock_token)) => match fetch_and_persist_usage(cx, row, adapter.as_ref(), &lock_token).await {
            Ok(snapshot) => {
                let error = snapshot.error.clone();
                (Some(snapshot), error)
            }
            // Serve the unchanged snapshot too: one upstream hiccup must not blank the usage
            // bars for the request that encountered it.
            Err(error) => (read_usage_snapshot(row), Some(error)),
        },
    };
    // Sign-in expired (docs/providers.md § Usage cache): an unauthorized usage error, whether
    // or not old windows survived the snapshot merge — a dead refresh token keeps them, and
    // they must not make the row read active. A usage 403 bot-wall never counts: chat can still
    // work.
    let edge_blocked = snapshot.as_ref().is_some_and(|s| s.edge_blocked);
    let unauthorized = !edge_blocked && error.as_deref().is_some_and(looks_unauthorized);
    OwnUsage { snapshot, error, unauthorized }
}

async fn list_accounts_route(
    State(state): State<AppState>,
    session: SessionUser,
    Path(provider): Path<String>,
    Query(query): Query<AccountsQuery>,
) -> Response {
    let Some(provider) = ProviderId::parse(&provider) else { return invalid_provider() };
    let user_id = &session.user.id;

    // Usage is cached 2 min server-side behind a single-flight lock, so N devices cost one
    // upstream call, not N (docs/providers.md § Usage cache).
    let force = query.refresh.as_deref() == Some("true");
    let Ok(rows) = list_accounts(state.pool(), user_id, provider.as_str()).await else {
        return internal_error();
    };
    let adapter = get_adapter(provider);
    // The scope a claude-fable request draws on. Claude Code only: another provider's scope for
    // that name (Antigravity reads it as "Other") has nothing to do with the Fable route.
    let fable_scope = (provider == ProviderId::ClaudeCode).then_some(FABLE_QUOTA_SCOPE);
    let now = state.now_ms();

    // A task of its own, so a page closed mid-read does not cancel it: a fetch may first refresh
    // the account's sign-in, and a refresh dropped before it is stored loses the new token.
    let reads = tokio::spawn({
        let (cx, adapter) = (state.clone(), adapter.clone());
        async move {
            let fetches: Vec<_> = rows.iter().map(|row| account_usage(&cx, row, &adapter, force)).collect();
            let usages: Vec<OwnUsage> = stream::iter(fetches).buffered(USAGE_FETCH_CONCURRENCY).collect().await;
            (rows, usages)
        }
    });
    let Ok((rows, usages)) = reads.await else { return internal_error() };

    let mut accounts: Vec<AccountView> = Vec::with_capacity(rows.len());
    for (row, usage) in rows.iter().zip(usages) {
        let benched = bench_until_from_row(row, now).is_some();
        // An expired sign-in is read off the row's recorded sign-in failures, which outlive the
        // bench: the row keeps reading `reauth` after its 401 bench runs out, until a request
        // or a refresh succeeds or the operator signs in again. A 401 bench reads `reauth` on
        // its own too, since recording the refusal beside it is best-effort.
        let sign_in = sign_in_state(row, now);
        let provisional = match (sign_in, benched, row.bench_reason.as_deref()) {
            _ if usage.unauthorized => "reauth",
            (SignIn::Expired, _, _) | (_, true, Some("401")) => "reauth",
            (_, true, _) => "benched",
            (_, false, _) => "standby",
        };
        let account = merged_meta(meta_object(row), usage.snapshot.as_ref().and_then(|s| s.account.as_ref()));
        let mut view = AccountView {
            id: row.id.clone(),
            priority: row.priority,
            // Provisional only — the pass after this loop assigns active / standby / limited
            // from the routing facts, in list order.
            status: provisional,
            label: display_label(row, account.as_ref()),
            custom_label: row.custom_label.clone(),
            account,
            usage_windows: usage.snapshot.map(|s| s.windows),
            usage_credits: None,
            error: usage.error,
            share: None,
            allow_credits: row.allow_credits,
            strip_fast_mode: row.strip_fast_mode,
            strip_claude_code_line: row.strip_claude_code_line,
            force_cache_ttl_1h: row.force_cache_ttl_1h,
            on_credits: false,
            benched,
            sign_in_expires_at: match sign_in {
                SignIn::Expiring { until_ms } => Some(iso_from_ms(until_ms)),
                // Nothing has failed yet: the only deadline is the one the provider stated.
                SignIn::Ok => stated_sign_in_end(&state, provider, row, now).map(iso_from_ms),
                SignIn::Expired => None,
            },
            created_at: row.created_at.clone(),
            limited_until: None,
            serves_fable: true,
        };

        // The dot has no model to scope by, so it reads only the account-wide windows. An
        // exhausted one does not limit a row that spills over to usable credits — the same rule
        // the router applies (routing::facts::usage_window_unusable_until).
        let exhausted = view.usage_windows.as_ref().and_then(|w| windows_unusable_until(w, None, now));
        view.on_credits = exhausted.is_some() && row.allow_credits && credits_usable(view.account.as_ref());
        view.limited_until = if view.on_credits { None } else { exhausted };
        // The Fable route also passes over a row whose Fable scope is spent or benched, as the
        // router does for a claude-fable request (docs/providers.md § Claude Code "Fable weekly
        // limit"). Read off the same fresh windows as the dot.
        let fable_blocked = fable_scope.is_some_and(|scope| {
            view.usage_windows.as_ref().and_then(|w| windows_unusable_until(w, Some(scope), now)).is_some()
                || scope_bench_until_from_row(row, scope, now).is_some()
        });
        view.serves_fable = adapter.supports_model(view.account.as_ref(), FABLE_MODEL_PREFIX) && !fable_blocked;
        accounts.push(view);
    }

    // The pool extension's own bars on the viewer's own rows (an allowance on an account they lend
    // out), placed before the upstream windows. Added after `limited_until` was read so they
    // never colour the routing dot.
    if let Some(ext) = state.pool_extension() {
        if !accounts.is_empty() {
            let ids: Vec<String> = accounts.iter().map(|a| a.id.clone()).collect();
            let extra: HashMap<String, Vec<UsageWindow>> =
                ext.own_bars(&state, user_id, provider, &ids).await.unwrap_or_default();
            for account in &mut accounts {
                let Some(bars) = extra.get(&account.id).filter(|b| !b.is_empty()) else { continue };
                let mut windows = windows_json(bars);
                windows.extend(account.usage_windows.take().unwrap_or_default());
                account.usage_windows = Some(windows);
            }
        }
    }

    // Rows shared with the viewer, collected after the viewer's own pool and merged into
    // routing order below. **No usage surface of the core's own**: probe errors and the
    // upstream identity blob belong to the owner's page, nothing here ever triggers an upstream
    // usage call for someone else's account, and what the borrower does see is what the
    // extension hands them.
    for shared in shared_accounts(&state, user_id, Some(provider), ListSharedOptions { usage: true }).await {
        let row = &shared.account;
        // The extension decides whether this borrower sees the owner's credits; the balance is
        // the row's own stored facts, and Codex's alone (docs/extensions.md § Pool extension).
        let show_credits = provider == ProviderId::Codex && shared.usage.as_ref().is_some_and(|u| u.show_credits);
        let usage_credits = show_credits
            .then(|| account_profile_meta(row).and_then(|meta| meta.get("credits").cloned()).filter(Value::is_object))
            .flatten();
        // As on an own row: an account-wide window is exhausted, yet the router's own rule keeps
        // the row usable, which only its credits can.
        let limited = usage_window_unusable_until(row, None, now);
        let exhausted = read_usage_snapshot(row).and_then(|s| windows_unusable_until(&s.windows, None, now));
        let on_credits = usage_credits.is_some() && exhausted.is_some() && limited.is_none();
        let benched = bench_until_from_row(row, now).is_some();
        accounts.push(AccountView {
            id: row.id.clone(),
            priority: shared.priority,
            status: if benched { "benched" } else { "standby" },
            // No identity blob of the owner's: the row's own names only.
            label: display_label(row, None),
            custom_label: row.custom_label.clone(),
            account: None,
            // The extension's own bars for the borrower (an allowance), and the account's stored
            // windows only where the pool extension shows them.
            usage_windows: shared.usage.as_ref().map(|u| windows_json(&u.windows)),
            usage_credits,
            error: None,
            share: Some(shared.share.clone()),
            allow_credits: false,
            strip_fast_mode: row.strip_fast_mode,
            strip_claude_code_line: row.strip_claude_code_line,
            force_cache_ttl_1h: row.force_cache_ttl_1h,
            on_credits,
            benched,
            sign_in_expires_at: None,
            created_at: row.created_at.clone(),
            limited_until: limited,
            // The owner's plan facts decide the seat rule here as they do in the router; they
            // only feed this yes/no and never reach the borrower.
            serves_fable: adapter.supports_model(account_profile_meta(row).as_ref(), FABLE_MODEL_PREFIX)
                && fable_scope.is_none_or(|scope| {
                    usage_window_unusable_until(row, Some(scope), now).is_none()
                        && scope_bench_until_from_row(row, scope, now).is_none()
                }),
        });
    }

    // The dot says where a request goes right now, so it is the router's own walk over the
    // same stored facts: an exhausted usage window is "limited", not active, and "active"
    // lands on the first account the ordered walk would actually pick. A Claude Code pool
    // carries the Fable route on the same dot (docs/admin-ui.md § Providers page). Shared rows
    // are appended to the list, but the router merges them into the pool by
    // `(priority DESC, created_at DESC)`, so the dot has to be assigned in that order.
    let mut route_order: Vec<usize> = (0..accounts.len()).collect();
    route_order.sort_by(|&x, &y| {
        accounts[y].priority.cmp(&accounts[x].priority).then_with(|| accounts[y].created_at.cmp(&accounts[x].created_at))
    });
    let mut routed = false;
    let mut fable_routed = false;
    for &i in &route_order {
        if accounts[i].status == "benched" || accounts[i].status == "reauth" {
            // Not routing at all, so not routing on credits either.
            accounts[i].on_credits = false;
            continue;
        }
        if accounts[i].limited_until.is_some() {
            accounts[i].status = "limited";
            continue;
        }
        let fable = accounts[i].serves_fable;
        if !routed {
            routed = true;
            fable_routed = fable;
            accounts[i].status = if fable { "active" } else { "active_no_fable" };
            continue;
        }
        if fable && !fable_routed {
            fable_routed = true;
            accounts[i].status = "active_fable";
            continue;
        }
        accounts[i].status = "standby";
    }

    // The pool's routing strategy (docs/providers.md § Routing module) — no separate read
    // route; `PATCH /api/providers/:provider` is the only writer.
    let Ok(strategy) = get_provider_strategy(state.pool(), user_id, provider.as_str()).await else {
        return internal_error();
    };

    // The list is returned in that same merged order, so the page's list-position assumptions
    // (first row is Primary) match where traffic goes.
    let ordered: Vec<Value> = route_order.iter().map(|&i| accounts[i].to_json()).collect();
    Json(json!({ "accounts": ordered, "strategy": strategy })).into_response()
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

// ------------------------------------------------------------- POST /:provider/login

/// What one provider's login start produced: the pending payload `complete` reads back, and the
/// response fields besides `login_id` (an object). `Err` is the refusal's status and message.
type Started = Result<(Value, Value), (StatusCode, String)>;

async fn login(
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

    let started = match provider {
        ProviderId::ClaudeCode => Ok(claude_login(&state)),
        ProviderId::Codex => codex_login(&state).await,
        ProviderId::Antigravity => antigravity_login(&state),
        ProviderId::Grok => grok_login(&state).await,
        ProviderId::OpencodeGo => opencode_go_login(&state).await,
    };
    let (mut payload, fields) = match started {
        Ok(started) => started,
        Err((status, message)) => return error(status, &message),
    };
    // Every complete path either deserializes the payload into a struct that ignores unknown
    // keys or reads named fields off the `Value`, so the reconnect id rides along unseen.
    if let (Some(id), Some(map)) = (&reconnect, payload.as_object_mut()) {
        map.insert("reconnect_account_id".into(), json!(id));
    }
    let login_id = new_id("login");
    let expires = iso_from_ms(state.now_ms() + LOGIN_STATE_TTL_MS);
    let stored = insert_provider_state(
        state.pool(),
        &login_id,
        &session.user.id,
        provider.as_str(),
        &payload.to_string(),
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

fn claude_login(state: &AppState) -> (Value, Value) {
    let begun = begin_claude_authorization(state.config().claude_code_oauth_client_id.as_deref());
    let payload = serde_json::to_value(&begun.pending).expect("pending serializes");
    (payload, json!({ "authorization_url": begun.authorization_url }))
}

/// `HTTP <status>` when an upstream failure carried no text of its own.
fn failure_detail(status: StatusCode, text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        format!("HTTP {}", status.as_u16())
    } else {
        text.to_string()
    }
}

async fn codex_login(state: &AppState) -> Started {
    let client_id = state
        .config()
        .codex_oauth_client_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(CodexDeviceAuth::CLIENT_ID)
        .to_string();
    // A form body is rejected by OpenAI with model_attributes_type, so this is JSON.
    let request = UpstreamRequest::post(CodexDeviceAuth::USER_CODE_URL)
        .header("accept", "application/json")
        .json(&json!({ "client_id": client_id }));
    let response = match state.transport().send(request).await {
        Ok(response) => response,
        Err(e) => return Err((StatusCode::BAD_GATEWAY, format!("device code failed: {e}"))),
    };
    if !response.status.is_success() {
        let status = response.status;
        let detail = failure_detail(status, &response.text().await.unwrap_or_default());
        return Err((StatusCode::BAD_GATEWAY, format!("device code failed: {detail}")));
    }
    let device = response.json_value().await.unwrap_or(Value::Null);
    let Some(device_auth_id) = device.get("device_auth_id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return Err((StatusCode::BAD_GATEWAY, "device code response missing device_auth_id".into()));
    };
    let Some(user_code) = device.get("user_code").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return Err((StatusCode::BAD_GATEWAY, "device code response missing user_code".into()));
    };
    // `interval` arrives as a number or a numeric string; anything else falls back to 5.
    let interval = match device.get("interval") {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()).unwrap_or(5.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()).unwrap_or(5.0),
        _ => 5.0,
    };
    // A whole interval goes out as an integer (`7`, not `7.0`).
    let interval = if interval.fract() == 0.0 { Value::from(interval as i64) } else { Value::from(interval) };

    let payload = json!({ "client_id": client_id, "device_auth_id": device_auth_id, "user_code": user_code });
    Ok((payload, json!({ "user_code": user_code, "verification_uri": CODEX_VERIFICATION_URI, "interval": interval })))
}

fn antigravity_login(state: &AppState) -> Started {
    // Unlike the others, this provider ships with no built-in client: it needs an OAuth
    // client *secret*, which is never committed here (docs/auth.md § Antigravity). Refuse
    // plainly instead of starting a flow that cannot finish.
    let Some((client_id, _)) = antigravity_oauth_client(state) else {
        return Err((
            StatusCode::BAD_REQUEST,
            "Antigravity is not configured on this deploy: set ANTIGRAVITY_OAUTH_CLIENT_ID and ANTIGRAVITY_OAUTH_CLIENT_SECRET.".into(),
        ));
    };
    // Google only accepts this client's own registered localhost redirect, so the proxy cannot
    // host a callback: the user approves, lands on a page that does not load, and pastes the
    // URL (or the bare code) back.
    let begun = begin_antigravity_authorization(&client_id);
    let payload = serde_json::to_value(&begun.pending).expect("pending serializes");
    Ok((payload, json!({ "authorization_url": begun.authorization_url })))
}

async fn grok_login(state: &AppState) -> Started {
    let client_id = state
        .config()
        .grok_oauth_client_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(GROK_DEFAULT_CLIENT_ID)
        .to_string();
    let form = form_encode(&[("client_id", client_id.as_str()), ("scope", GROK_SCOPE)]);
    let request = UpstreamRequest::post(GROK_DEVICE_CODE_URL)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form.into());
    let response = match state.transport().send(request).await {
        Ok(response) => response,
        Err(e) => return Err((StatusCode::BAD_GATEWAY, format!("device code failed: {e}"))),
    };
    if !response.status.is_success() {
        let status = response.status.as_u16();
        let text = response.text().await.unwrap_or_default();
        return Err((StatusCode::BAD_GATEWAY, format!("device code failed: {status} {text}")));
    }
    let device = response.json_value().await.unwrap_or(Value::Null);
    let device_code = device.get("device_code").and_then(Value::as_str).unwrap_or_default();
    let payload = json!({ "client_id": client_id, "device_code": device_code });
    let fields = json!({
        "user_code": device.get("user_code").cloned().unwrap_or(Value::Null),
        "verification_uri": device.get("verification_uri").cloned().unwrap_or(Value::Null),
        "verification_uri_complete": device.get("verification_uri_complete").cloned().unwrap_or(Value::Null),
        "interval": device.get("interval").cloned().unwrap_or(json!(5)),
    });
    Ok((payload, fields))
}

async fn opencode_go_login(state: &AppState) -> Started {
    let client_id = opencode_go::client_id(state);
    // `supports_org_scope` lets the user pick the workspace on the approval page.
    let request = UpstreamRequest::post(opencode_go::DEVICE_CODE_URL)
        .header("accept", "application/json")
        .header("user-agent", opencode_go::USER_AGENT)
        .json(&json!({ "client_id": client_id, "supports_org_scope": true }));
    let response = match state.transport().send(request).await {
        Ok(response) => response,
        Err(e) => return Err((StatusCode::BAD_GATEWAY, format!("device code failed: {e}"))),
    };
    if !response.status.is_success() {
        let status = response.status;
        let detail = failure_detail(status, &response.text().await.unwrap_or_default());
        return Err((StatusCode::BAD_GATEWAY, format!("device code failed: {detail}")));
    }
    let device = response.json_value().await.unwrap_or(Value::Null);
    let text = |key: &str| device.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
    let missing = |field: &str| (StatusCode::BAD_GATEWAY, format!("device code response missing {field}"));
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
        .ok_or((StatusCode::BAD_GATEWAY, "device code response names an approval page outside opencode.ai".to_string()))?;
    let interval = device.get("interval").and_then(Value::as_u64).filter(|seconds| *seconds > 0).unwrap_or(5);
    let payload = json!({ "client_id": client_id, "device_code": device_code });
    let fields = json!({
        "user_code": user_code,
        "verification_uri": page.as_str(),
        "verification_uri_complete": page.as_str(),
        "interval": interval,
    });
    Ok((payload, fields))
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

// ------------------------------------------------ POST /:provider/login/:id/complete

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

fn expiry_from_tokens(tokens: &OAuthTokens, now_ms: i64) -> Option<String> {
    tokens.expires_in.map(|secs| iso_from_ms(now_ms + secs * 1000))
}

/// Everything one completed login binds, beyond the ids the caller already holds.
struct BoundAccount<'a> {
    credential: StoredCredential,
    label: String,
    external_account_id: Option<&'a str>,
    meta: Value,
}

/// Persists the newly bound account — or, when the login was started for an existing row,
/// replaces that row's credential — and consumes the pending login row.
async fn finish_login(
    state: &AppState,
    user_id: &str,
    provider: ProviderId,
    pending: &OAuthLoginStateRow,
    bound: BoundAccount<'_>,
) -> Response {
    let Ok(encrypted) = encrypt_json(state.config().token_encryption_key.as_deref(), &bound.credential) else {
        return error(StatusCode::BAD_REQUEST, "TOKEN_ENCRYPTION_KEY not configured");
    };
    let reconnect = serde_json::from_str::<Value>(&pending.payload_json)
        .ok()
        .and_then(|p| p.get("reconnect_account_id").and_then(Value::as_str).map(str::to_string));
    if let Some(account_id) = reconnect {
        return reconnect_account(state, user_id, provider, &pending.id, &account_id, &encrypted, bound).await;
    }
    let BoundAccount { label, external_account_id, meta, .. } = bound;
    let meta_json = meta.to_string();
    let row = match insert_account(
        state.pool(),
        NewAccount {
            user_id,
            provider: provider.as_str(),
            encrypted_payload: &encrypted,
            label: Some(&label),
            external_account_id,
            account_meta_json: Some(&meta_json),
            priority: None,
        },
    )
    .await
    {
        Ok(row) => row,
        Err(_) => return internal_error(),
    };
    let _ = delete_state(state.pool(), &pending.id).await;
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
    bound: BoundAccount<'_>,
) -> Response {
    let BoundAccount { label, external_account_id, meta, .. } = bound;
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

async fn login_complete(
    State(state): State<AppState>,
    session: SessionUser,
    Path((provider, login_id)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let Some(provider) = ProviderId::parse(&provider) else { return invalid_provider() };
    let body = object_body(&body);
    let raw = body.get("code").and_then(Value::as_str).unwrap_or("").trim().to_string();

    match provider {
        ProviderId::ClaudeCode => claude_complete(&state, &session, &login_id, &raw).await,
        ProviderId::Codex => codex_complete(&state, &session, &login_id).await,
        ProviderId::Antigravity => antigravity_complete(&state, &session, &login_id, &raw).await,
        ProviderId::Grok => grok_complete(&state, &session, &login_id).await,
        ProviderId::OpencodeGo => opencode_go_complete(&state, &session, &login_id).await,
    }
}

fn expired_login() -> Response {
    error(StatusCode::BAD_REQUEST, "login expired; start again")
}

async fn claude_complete(state: &AppState, session: &SessionUser, login_id: &str, raw: &str) -> Response {
    let provider = ProviderId::ClaudeCode;
    let (code, oauth_state) = match parse_code_hash_state(raw) {
        Ok(parsed) => parsed,
        Err(message) => return error(StatusCode::BAD_REQUEST, &message),
    };
    let Some(state_row) =
        load_pending_login(state, &session.user.id, provider, login_id, Some(&oauth_state)).await
    else {
        return expired_login();
    };
    let Ok(pending) = serde_json::from_str::<PendingOAuth>(&state_row.payload_json) else {
        return error(StatusCode::BAD_REQUEST, "complete failed");
    };
    let tokens = match exchange_claude_code(state, &code, &oauth_state, &pending).await {
        Ok(tokens) => tokens,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.to_string()),
    };
    let identity = fetch_claude_identity(state, &tokens.access_token).await;
    let label = pick_account_label(identity.email.as_deref(), identity.display_name.as_deref(), "claude");
    let credential = StoredCredential {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
        expires_at: expiry_from_tokens(&tokens, state.now_ms()),
        issued_at: Some(iso_from_ms(state.now_ms())),
        refresh_expires_at: tokens.refresh_token_expires_in.map(|secs| iso_from_ms(state.now_ms() + secs * 1000)),
        client_id: Some(pending.client_id.clone()),
        email: identity.email.clone(),
        ..Default::default()
    };
    let meta = json!({ "email": identity.email, "display_name": identity.display_name });
    let bound = BoundAccount { credential, label, external_account_id: None, meta };
    finish_login(state, &session.user.id, provider, &state_row, bound).await
}

async fn codex_complete(state: &AppState, session: &SessionUser, login_id: &str) -> Response {
    let provider = ProviderId::Codex;
    let Some(state_row) = load_pending_login(state, &session.user.id, provider, login_id, None).await else {
        return expired_login();
    };
    let pending: Value = serde_json::from_str(&state_row.payload_json).unwrap_or(Value::Null);
    let field = |key: &str| pending.get(key).and_then(Value::as_str).map(str::to_string);
    let (Some(client_id), Some(device_auth_id), Some(user_code)) =
        (field("client_id"), field("device_auth_id"), field("user_code"))
    else {
        return error(StatusCode::BAD_REQUEST, "invalid Codex device login state; start again");
    };

    let token_request = UpstreamRequest::post(CodexDeviceAuth::DEVICE_TOKEN_URL)
        .header("accept", "application/json")
        .json(&json!({ "device_auth_id": device_auth_id, "user_code": user_code }));
    let token_response = match state.transport().send(token_request).await {
        Ok(response) => response,
        Err(e) => return error(StatusCode::BAD_REQUEST, &format!("Codex device token failed: {e}")),
    };
    let token_status = token_response.status;
    let token_text = token_response.text().await.unwrap_or_default();
    // The pending 403/404 responses may not be JSON.
    let device_token: Value = serde_json::from_str(&token_text).unwrap_or(Value::Null);
    let device_error = device_token.get("error").and_then(Value::as_str);
    if device_error == Some("authorization_pending") || device_error == Some("slow_down") {
        return error(StatusCode::BAD_REQUEST, device_error.unwrap_or_default());
    }
    if token_status == StatusCode::FORBIDDEN || token_status == StatusCode::NOT_FOUND {
        return error(StatusCode::BAD_REQUEST, &format!("token {}", token_status.as_u16()));
    }
    if !token_status.is_success() {
        let detail = failure_detail(token_status, device_error.unwrap_or(&token_text));
        return error(StatusCode::BAD_REQUEST, &format!("Codex device token failed: {detail}"));
    }
    let Some(authorization_code) =
        device_token.get("authorization_code").and_then(Value::as_str).filter(|s| !s.is_empty())
    else {
        return error(StatusCode::BAD_REQUEST, "Codex device token response missing authorization_code");
    };
    let Some(code_verifier) = device_token.get("code_verifier").and_then(Value::as_str).filter(|s| !s.is_empty())
    else {
        return error(StatusCode::BAD_REQUEST, "Codex device token response missing code_verifier");
    };

    let form = form_encode(&[
        ("grant_type", "authorization_code"),
        ("client_id", &client_id),
        ("code", authorization_code),
        ("code_verifier", code_verifier),
        ("redirect_uri", CodexDeviceAuth::REDIRECT_URI),
    ]);
    let exchange = UpstreamRequest::post(CodexDeviceAuth::TOKEN_URL)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(form.into());
    let exchange_response = match state.transport().send(exchange).await {
        Ok(response) => response,
        Err(e) => return error(StatusCode::BAD_REQUEST, &format!("Codex OAuth token exchange failed: {e}")),
    };
    if !exchange_response.status.is_success() {
        let status = exchange_response.status;
        let detail = failure_detail(status, &exchange_response.text().await.unwrap_or_default());
        return error(StatusCode::BAD_REQUEST, &format!("Codex OAuth token exchange failed: {detail}"));
    }
    let tokens: OAuthTokens = match exchange_response.json_value().await.map(serde_json::from_value) {
        Ok(Ok(tokens)) => tokens,
        _ => return error(StatusCode::BAD_REQUEST, "complete failed"),
    };

    let account_id = extract_chatgpt_account_id(&tokens.access_token);
    // `codex_identity` is pure; the usage payload it reads for the plan comes from the same
    // endpoint the adapter uses, so this module makes no provider-specific call of its own.
    let usage_payload = match account_id.as_deref() {
        Some(id) if !id.is_empty() => fetch_codex_usage_json(state, &tokens.access_token, id)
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
        expires_at: extract_jwt_expiry_iso(&tokens.access_token).or_else(|| expiry_from_tokens(&tokens, state.now_ms())),
        account_id: account_id.clone(),
        client_id: Some(client_id),
        email: identity.email.clone(),
        ..Default::default()
    };
    let meta = json!({ "email": identity.email, "plan_type": identity.plan, "account_id": account_id });
    let bound = BoundAccount { credential, label, external_account_id: account_id.as_deref(), meta };
    finish_login(state, &session.user.id, provider, &state_row, bound).await
}

async fn antigravity_complete(state: &AppState, session: &SessionUser, login_id: &str, raw: &str) -> Response {
    let provider = ProviderId::Antigravity;
    let (code, oauth_state) = match parse_antigravity_callback(raw) {
        Ok(parsed) => parsed,
        Err(message) => return error(StatusCode::BAD_REQUEST, &message),
    };
    let Some(state_row) = load_pending_login(state, &session.user.id, provider, login_id, oauth_state.as_deref()).await
    else {
        return expired_login();
    };
    let Some((_, client_secret)) = antigravity_oauth_client(state) else {
        return error(StatusCode::BAD_REQUEST, "Antigravity is not configured on this deploy.");
    };
    let Ok(pending) = serde_json::from_str::<PendingAntigravityOAuth>(&state_row.payload_json) else {
        return error(StatusCode::BAD_REQUEST, "complete failed");
    };
    let tokens = match exchange_antigravity_code(state, &code, oauth_state.as_deref(), &pending, &client_secret).await {
        Ok(tokens) => tokens,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.to_string()),
    };
    let identity = fetch_antigravity_identity(state, &tokens.access_token).await;
    let label = pick_account_label(identity.email.as_deref(), identity.display_name.as_deref(), "antigravity");
    // Resolve the CloudCode project once, here, so the dispatch path never pays for
    // loadCodeAssist/onboardUser (docs/providers.md § Antigravity). A failure must not lose the
    // tokens the user just approved — the adapter retries the bootstrap on first use.
    let project = bootstrap_antigravity_project(state, &tokens.access_token).await.ok();
    let mut credential = StoredCredential {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
        expires_at: expiry_from_tokens(&tokens, state.now_ms()),
        client_id: Some(pending.client_id.clone()),
        token_endpoint: Some(AntigravityOAuth::TOKEN_URL.to_string()),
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
    let bound = BoundAccount { credential, label, external_account_id: None, meta };
    finish_login(state, &session.user.id, provider, &state_row, bound).await
}

async fn grok_complete(state: &AppState, session: &SessionUser, login_id: &str) -> Response {
    let provider = ProviderId::Grok;
    let Some(state_row) = load_pending_login(state, &session.user.id, provider, login_id, None).await else {
        return expired_login();
    };
    let payload: Value = serde_json::from_str(&state_row.payload_json).unwrap_or(Value::Null);
    let field = |key: &str| payload.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let client_id = field("client_id");
    let form = form_encode(&[
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ("device_code", &field("device_code")),
        ("client_id", &client_id),
    ]);
    let request = UpstreamRequest::post(GROK_TOKEN_URL)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form.into());
    let response = match state.transport().send(request).await {
        Ok(response) => response,
        Err(e) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": "token 0", "detail": e.to_string() }))).into_response()
        }
    };
    if !response.status.is_success() {
        let status = response.status.as_u16();
        let detail = response.text().await.unwrap_or_default();
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("token {status}"), "detail": detail })),
        )
            .into_response();
    }
    let tokens: OAuthTokens = match response.json_value().await.map(serde_json::from_value) {
        Ok(Ok(tokens)) => tokens,
        _ => return error(StatusCode::BAD_REQUEST, "complete failed"),
    };
    let identity = fetch_grok_identity(state, &tokens.access_token).await;
    let label = pick_account_label(identity.email.as_deref(), identity.display_name.as_deref(), "grok");
    let credential = StoredCredential {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
        expires_at: expiry_from_tokens(&tokens, state.now_ms()),
        client_id: (!client_id.is_empty()).then_some(client_id),
        token_endpoint: Some(GROK_TOKEN_URL.to_string()),
        email: identity.email.clone(),
        ..Default::default()
    };
    let meta = json!({ "email": identity.email, "display_name": identity.display_name });
    let bound = BoundAccount { credential, label, external_account_id: None, meta };
    finish_login(state, &session.user.id, provider, &state_row, bound).await
}

async fn opencode_go_complete(state: &AppState, session: &SessionUser, login_id: &str) -> Response {
    let provider = ProviderId::OpencodeGo;
    let Some(state_row) = load_pending_login(state, &session.user.id, provider, login_id, None).await else {
        return expired_login();
    };
    let pending: Value = serde_json::from_str(&state_row.payload_json).unwrap_or(Value::Null);
    let request = UpstreamRequest::post(opencode_go::TOKEN_URL)
        .header("accept", "application/json")
        .header("user-agent", opencode_go::USER_AGENT)
        .json(&json!({
            "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
            "device_code": pending["device_code"],
            "client_id": pending["client_id"],
        }));
    let response = match state.transport().send(request).await {
        Ok(response) => response,
        Err(e) => return error(StatusCode::BAD_REQUEST, &format!("OpenCode device token failed: {e}")),
    };
    let status = response.status;
    let text = response.text().await.unwrap_or_default();
    let answer: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let device_error = answer.get("error").and_then(Value::as_str);
    match device_error {
        Some(code @ ("authorization_pending" | "slow_down")) => return error(StatusCode::BAD_REQUEST, code),
        // Final: the same code can never be approved, so the pending login goes with it.
        Some(code @ ("access_denied" | "expired_token")) => {
            let _ = delete_state(state.pool(), &state_row.id).await;
            return error(StatusCode::BAD_REQUEST, code);
        }
        _ => {}
    }
    if !status.is_success() {
        let detail = failure_detail(status, device_error.unwrap_or(&text));
        return error(StatusCode::BAD_REQUEST, &format!("OpenCode device token failed: {detail}"));
    }
    let org_id = answer.get("org_id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let Ok(tokens) = serde_json::from_value::<OAuthTokens>(answer) else {
        return error(StatusCode::BAD_REQUEST, "complete failed");
    };
    let identity = fetch_opencode_identity(state, &tokens.access_token, org_id).await;
    let label = match (&identity.email, &identity.org_name) {
        (Some(email), Some(org)) => format!("{email} ({org})"),
        (email, org) => pick_account_label(email.as_deref(), org.as_deref(), "opencode-go"),
    };
    let credential = StoredCredential {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
        expires_at: expiry_from_tokens(&tokens, state.now_ms()),
        issued_at: Some(iso_from_ms(state.now_ms())),
        account_id: identity.org_id.clone(),
        client_id: pending["client_id"].as_str().map(str::to_string),
        email: identity.email.clone(),
        ..Default::default()
    };
    let meta = json!({ "email": identity.email, "org_name": identity.org_name });
    let bound = BoundAccount { credential, label, external_account_id: identity.org_id.as_deref(), meta };
    finish_login(state, &session.user.id, provider, &state_row, bound).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::session::create_session;
    use crate::db::accounts::{acquire_refresh_lock, iso_from_ms, parse_iso_ms, set_account_custom_label};
    use crate::db::test_support::{
        insert_user, skip_without_db, test_config, test_pool, test_router, test_state, TEST_TOKEN_KEY,
    };
    use crate::db::users::UserRow;
    use crate::pool::extension::{ListSharedOptions, PoolExtension, ReserveContext, ReserveOutcome, ShareInfo};
    use crate::providers::AccountUsage;
    use crate::routing::types::RoutingCandidate;
    use crate::upstream::{MockTransport, TransportError, UpstreamResponse};
    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::{header, Request};
    use base64::Engine;
    use http_body_util::BodyExt;
    use sqlx::PgPool;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    const NOW: &str = "2026-01-01T00:00:00.000Z";

    async fn body_json(response: Response) -> Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn signed_in(state: &AppState, email: &str) -> (UserRow, String) {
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

    /// One `upstream_accounts` row with a known payload, a stored upstream label, and whatever
    /// profile facts the case needs.
    async fn seed_account(pool: &PgPool, user_id: &str, id: &str, provider: &str, priority: i32, meta: Value) {
        seed_account_at(pool, user_id, id, provider, priority, meta, NOW).await
    }

    async fn seed_account_at(
        pool: &PgPool,
        user_id: &str,
        id: &str,
        provider: &str,
        priority: i32,
        meta: Value,
        created_at: &str,
    ) {
        let blob =
            encrypt_json(Some(TEST_TOKEN_KEY), &StoredCredential { access_token: "tok_test".into(), ..Default::default() })
                .unwrap();
        sqlx::query(
            "INSERT INTO upstream_accounts
             (id, user_id, provider, external_account_id, label, custom_label, priority, encrypted_payload,
              account_meta_json, created_at, updated_at)
             VALUES ($1, $2, $3, NULL, 'old-upstream-label', NULL, $4, $5, $6, $7, $7)",
        )
        .bind(id)
        .bind(user_id)
        .bind(provider)
        .bind(priority)
        .bind(&blob)
        .bind(meta.to_string())
        .bind(created_at)
        .execute(pool)
        .await
        .unwrap();
    }

    fn account_meta(email: &str) -> Value {
        json!({ "email": email })
    }

    /// Answers the two concurrent GETs `claude-code`'s `fetch_usage` makes, by URL rather than
    /// by call order, `rounds` times. `calls` counts only the usage reads — the whole point of
    /// the server-side cache is how many of those reach upstream.
    fn stub_claude(
        transport: &Arc<MockTransport>,
        rounds: usize,
        email: &str,
        calls: Arc<AtomicUsize>,
        usage: Arc<dyn Fn(usize) -> (StatusCode, Value) + Send + Sync>,
    ) {
        for _ in 0..(rounds * 2) {
            let email = email.to_string();
            let calls = calls.clone();
            let usage = usage.clone();
            transport.expect(move |req| {
                if req.url.contains("/api/oauth/usage") {
                    let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                    let (status, body) = usage(n);
                    Ok(UpstreamResponse::json(status, &body))
                } else if req.url.contains("/api/oauth/profile") {
                    Ok(UpstreamResponse::json(StatusCode::OK, &json!({ "account": { "email": email } })))
                } else {
                    panic!("unexpected upstream request {}", req.url)
                }
            });
        }
    }

    /// The fixed 10%-utilization stub.
    fn stub_claude_usage(transport: &Arc<MockTransport>, rounds: usize, email: &str) -> Arc<AtomicUsize> {
        let calls = Arc::new(AtomicUsize::new(0));
        stub_claude(
            transport,
            rounds,
            email,
            calls.clone(),
            Arc::new(|_| (StatusCode::OK, json!({ "five_hour": { "utilization": 10 } }))),
        );
        calls
    }

    /// Utilization varies per call so a cached response is distinguishable from a fresh one.
    fn counting_claude_usage(transport: &Arc<MockTransport>, rounds: usize) -> Arc<AtomicUsize> {
        let calls = Arc::new(AtomicUsize::new(0));
        stub_claude(
            transport,
            rounds,
            "u@example.com",
            calls.clone(),
            Arc::new(|n| (StatusCode::OK, json!({ "five_hour": { "utilization": n * 10 } }))),
        );
        calls
    }

    async fn stored_row(pool: &PgPool, user_id: &str, id: &str) -> AccountRow {
        get_account(pool, user_id, id).await.unwrap().unwrap()
    }

    #[test]
    fn looks_unauthorized_matches_the_sign_in_signals_and_never_panics_on_multibyte_text() {
        for (text, expected) in [
            ("usage 401", true),
            ("Unauthorized", true),
            ("invalid token", true),
            ("INVALID_TOKEN", true),
            ("invalidtoken", true),
            ("invalid\u{2026}token", true),
            ("invalid \u{2026}token", false),
            ("invalid\u{2026}", false),
            ("usage 429", false),
        ] {
            assert_eq!(looks_unauthorized(text), expected, "{text}");
        }
    }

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

    // ------------------------------------------------ GET /codex/accounts credit spillover

    /// A codex row whose credential carries a ChatGPT account id, so `fetch_usage` really calls
    /// the (stubbed) `/wham/usage`.
    async fn seed_codex_account(pool: &PgPool, user_id: &str, id: &str, priority: i32, allow_credits: bool) {
        seed_account(pool, user_id, id, "codex", priority, account_meta(&format!("{id}@example.com"))).await;
        let blob = encrypt_json(
            Some(TEST_TOKEN_KEY),
            &StoredCredential { access_token: "tok_test".into(), account_id: Some(format!("chatgpt_{id}")), ..Default::default() },
        )
        .unwrap();
        sqlx::query("UPDATE upstream_accounts SET encrypted_payload = $1, allow_credits = $2 WHERE id = $3")
            .bind(blob)
            .bind(allow_credits)
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
    }

    /// `/wham/usage` with an exhausted weekly window and the given `credits`.
    fn stub_codex_usage(transport: &Arc<MockTransport>, rounds: usize, credits: Value) {
        let reset_at = (crate::app::now_ms() + 3 * 24 * 60 * 60 * 1000) / 1000;
        for _ in 0..rounds {
            let credits = credits.clone();
            transport.expect(move |req| {
                assert!(req.url.ends_with("/wham/usage"), "unexpected upstream request {}", req.url);
                Ok(UpstreamResponse::json(
                    StatusCode::OK,
                    &json!({
                        "plan_type": "plus",
                        "rate_limit": { "allowed": false, "limit_reached": true, "primary_window": {
                            "used_percent": 100, "limit_window_seconds": 604800, "reset_at": reset_at } },
                        "credits": credits,
                    }),
                ))
            });
        }
    }

    async fn codex_accounts(state: &AppState, cookie: &str, refresh: bool) -> Value {
        let uri = if refresh { "/api/providers/codex/accounts?refresh=true" } else { "/api/providers/codex/accounts" };
        body_json(call(state, request("GET", uri, Some(cookie), None)).await).await
    }

    fn credit_rows(json: &Value) -> Vec<(String, String, bool, bool)> {
        json["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| {
                (
                    a["id"].as_str().unwrap().to_string(),
                    a["status"].as_str().unwrap().to_string(),
                    a["allow_credits"].as_bool().unwrap(),
                    a["on_credits"].as_bool().unwrap(),
                )
            })
            .collect()
    }

    /// Answers a usage read only once `barrier` holds as many as it was built for, with each
    /// account's own `used_percent`.
    struct UsageTogether {
        barrier: tokio::sync::Barrier,
        used_percent: HashMap<String, i64>,
    }

    #[async_trait::async_trait]
    impl crate::upstream::UpstreamTransport for UsageTogether {
        async fn send(&self, req: UpstreamRequest) -> Result<UpstreamResponse, crate::upstream::TransportError> {
            self.barrier.wait().await;
            let used = self.used_percent[req.headers["chatgpt-account-id"].to_str().unwrap()];
            let window = json!({ "used_percent": used, "limit_window_seconds": 604800, "reset_at": 4102444800_i64 });
            Ok(UpstreamResponse::json(StatusCode::OK, &json!({ "plan_type": "plus", "rate_limit": { "primary_window": window } })))
        }
    }

    #[tokio::test]
    async fn usage_is_read_for_several_accounts_at_once_and_stays_with_its_account() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = Arc::new(UsageTogether {
            barrier: tokio::sync::Barrier::new(3),
            used_percent: [("chatgpt_acc_a", 10), ("chatgpt_acc_b", 20), ("chatgpt_acc_c", 30)]
                .map(|(id, used)| (id.to_string(), used))
                .into(),
        });
        let state = test_state(pool.clone(), transport);
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_codex_account(&pool, &user.id, "acc_a", 1, false).await;
        seed_codex_account(&pool, &user.id, "acc_b", 3, false).await;
        seed_codex_account(&pool, &user.id, "acc_c", 2, false).await;

        // One at a time, the first read would wait for the other two forever.
        let json = tokio::time::timeout(std::time::Duration::from_secs(20), codex_accounts(&state, &cookie, false))
            .await
            .expect("the three usage reads overlap");
        let read: Vec<(&str, f64)> = json["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| (a["id"].as_str().unwrap(), a["usage"]["windows"][0]["utilization"].as_f64().unwrap()))
            .collect();
        assert_eq!(read, vec![("acc_b", 20.0), ("acc_c", 30.0), ("acc_a", 10.0)]);
    }

    #[tokio::test]
    async fn a_usage_read_outlives_the_request_that_started_it() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = Arc::new(UsageTogether {
            barrier: tokio::sync::Barrier::new(2),
            used_percent: [("chatgpt_acc_a".to_string(), 10)].into(),
        });
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_codex_account(&pool, &user.id, "acc_a", 1, false).await;

        // The client goes away once the fetch holds its lock, and only then upstream answers.
        {
            let request = codex_accounts(&state, &cookie, false);
            tokio::pin!(request);
            while stored_row(&pool, &user.id, "acc_a").await.usage_fetching_at.is_none() {
                assert!(tokio::time::timeout(std::time::Duration::from_millis(10), &mut request).await.is_err());
            }
        }
        transport.barrier.wait().await;
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while stored_row(&pool, &user.id, "acc_a").await.usage_snapshot_json.is_none() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the read is stored after its request is gone");
    }

    #[tokio::test]
    async fn an_exhausted_codex_row_routes_on_stored_credits_only_when_it_opted_in() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_codex_account(&pool, &user.id, "acc_opted", 9, true).await;
        seed_codex_account(&pool, &user.id, "acc_plain", 1, false).await;
        stub_codex_usage(&transport, 2, json!({ "has_credits": true, "unlimited": false, "balance": "25.5", "approx_cloud_messages": [3, 5] }));

        let json = codex_accounts(&state, &cookie, false).await;
        assert_eq!(
            credit_rows(&json),
            vec![
                ("acc_opted".to_string(), "active".to_string(), true, true),
                ("acc_plain".to_string(), "limited".to_string(), false, false),
            ]
        );
        let stored = json!({ "has_credits": true, "unlimited": false, "balance": "25.5" });
        assert_eq!(json["accounts"][0]["account"]["credits"], stored);
        let meta: Value = serde_json::from_str(stored_row(&pool, &user.id, "acc_opted").await.account_meta_json.as_deref().unwrap()).unwrap();
        assert_eq!(meta["credits"], stored, "credits land in account_meta_json");

        // The router agrees with the dot: the opted-in row is usable, the other is not.
        let now = state.now_ms();
        assert!(crate::routing::facts::facts_for_row(&stored_row(&pool, &user.id, "acc_opted").await, None, now).usable);
        assert!(!crate::routing::facts::facts_for_row(&stored_row(&pool, &user.id, "acc_plain").await, None, now).usable);

        // Upstream drops the credit pool: the explicit null overwrites the stored one, so the
        // opted-in row is limited again rather than spending credits it no longer has.
        stub_codex_usage(&transport, 2, Value::Null);
        let json = codex_accounts(&state, &cookie, true).await;
        assert_eq!(
            credit_rows(&json),
            vec![
                ("acc_opted".to_string(), "limited".to_string(), true, false),
                ("acc_plain".to_string(), "limited".to_string(), false, false),
            ]
        );
        let meta: Value = serde_json::from_str(stored_row(&pool, &user.id, "acc_opted").await.account_meta_json.as_deref().unwrap()).unwrap();
        assert_eq!(meta["credits"], Value::Null);
        assert!(!crate::routing::facts::facts_for_row(&stored_row(&pool, &user.id, "acc_opted").await, None, now).usable);
    }

    #[tokio::test]
    async fn an_opted_in_row_without_usable_credits_stays_limited() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_codex_account(&pool, &user.id, "acc_none", 9, true).await;
        seed_codex_account(&pool, &user.id, "acc_zero", 8, true).await;
        stub_codex_usage(&transport, 1, json!({ "has_credits": false, "unlimited": false, "balance": "40" }));
        stub_codex_usage(&transport, 1, json!({ "has_credits": true, "unlimited": false, "balance": "0" }));

        let json = codex_accounts(&state, &cookie, false).await;
        assert_eq!(
            credit_rows(&json),
            vec![
                ("acc_none".to_string(), "limited".to_string(), true, false),
                ("acc_zero".to_string(), "limited".to_string(), true, false),
            ]
        );
    }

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
        assert_eq!(json["verification_uri"], CODEX_VERIFICATION_URI);
        assert_eq!(json["interval"], 7);

        let requests = transport.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].url, CodexDeviceAuth::USER_CODE_URL);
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
        assert_eq!(requests[0].url, CodexDeviceAuth::DEVICE_TOKEN_URL);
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
        assert_eq!(requests[0].url, CodexDeviceAuth::DEVICE_TOKEN_URL);
        assert_eq!(requests[1].url, CodexDeviceAuth::TOKEN_URL);
        assert_eq!(requests[1].header("content-type"), Some("application/x-www-form-urlencoded"));
        assert_eq!(requests[1].header("accept"), Some("application/json"));
        let form: std::collections::HashMap<String, String> =
            url::form_urlencoded::parse(requests[1].body.as_deref().unwrap()).into_owned().collect();
        assert_eq!(form["grant_type"], "authorization_code");
        assert_eq!(form["client_id"], "codex-client");
        assert_eq!(form["code"], "approved-code");
        assert_eq!(form["code_verifier"], "upstream-verifier");
        assert_eq!(form["redirect_uri"], CodexDeviceAuth::REDIRECT_URI);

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

    // --------------------------------------------------- GET /:provider/accounts usage cache

    async fn claude_accounts(state: &AppState, cookie: &str, refresh: bool) -> Value {
        let uri = if refresh { "/api/providers/claude-code/accounts?refresh=true" } else { "/api/providers/claude-code/accounts" };
        body_json(call(state, request("GET", uri, Some(cookie), None)).await).await
    }

    #[tokio::test]
    async fn a_second_read_inside_the_ttl_is_served_from_cache() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("stored@example.com")).await;
        let calls = counting_claude_usage(&transport, 2);

        let first = claude_accounts(&state, &cookie, false).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(first["accounts"][0]["usage"]["windows"][0]["utilization"], 10.0);

        // A second device polling inside the TTL must not reach upstream, and must see the
        // same numbers the first one saw.
        let second = claude_accounts(&state, &cookie, false).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(second["accounts"][0]["usage"]["windows"][0]["utilization"], 10.0);
    }

    #[tokio::test]
    async fn a_stale_snapshot_refetches_synchronously_and_returns_the_fresh_value() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("stored@example.com")).await;
        let calls = counting_claude_usage(&transport, 2);

        claude_accounts(&state, &cookie, false).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        age_usage(&pool, "acc_1", 121_000).await;

        let after = claude_accounts(&state, &cookie, false).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(after["accounts"][0]["usage"]["windows"][0]["utilization"], 20.0);
    }

    async fn age_usage(pool: &PgPool, id: &str, by_ms: i64) {
        sqlx::query("UPDATE upstream_accounts SET usage_fetched_at = $1 WHERE id = $2")
            .bind(iso_from_ms(crate::app::now_ms() - by_ms))
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn refresh_true_bypasses_the_cache() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("stored@example.com")).await;
        let calls = counting_claude_usage(&transport, 2);

        claude_accounts(&state, &cookie, false).await;
        let refreshed = claude_accounts(&state, &cookie, true).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(refreshed["accounts"][0]["usage"]["windows"][0]["utilization"], 20.0);
    }

    #[tokio::test]
    async fn a_reader_that_loses_the_lock_serves_the_stored_snapshot() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("stored@example.com")).await;
        let calls = counting_claude_usage(&transport, 2);

        claude_accounts(&state, &cookie, false).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Stale snapshot + a lock someone else is holding: the loser must return the old value
        // rather than queue up a second upstream call.
        age_usage(&pool, "acc_1", 121_000).await;
        sqlx::query("UPDATE upstream_accounts SET usage_fetching_at = $1 WHERE id = 'acc_1'")
            .bind(now_iso())
            .execute(&pool)
            .await
            .unwrap();

        let res = claude_accounts(&state, &cookie, false).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(res["accounts"][0]["usage"]["windows"][0]["utilization"], 10.0);
    }

    #[tokio::test]
    async fn a_lock_left_behind_by_a_dead_request_is_broken() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("stored@example.com")).await;
        let calls = counting_claude_usage(&transport, 1);
        // A lock older than 30s means its holder is gone; it must not wedge the account's
        // usage forever.
        sqlx::query("UPDATE upstream_accounts SET usage_fetching_at = $1 WHERE id = 'acc_1'")
            .bind(iso_from_ms(crate::app::now_ms() - 31_000))
            .execute(&pool)
            .await
            .unwrap();

        claude_accounts(&state, &cookie, false).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(stored_row(&pool, &user.id, "acc_1").await.usage_fetching_at.is_none());
    }

    #[tokio::test]
    async fn an_upstream_failure_keeps_the_previous_windows_and_releases_the_lock() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("stored@example.com")).await;
        counting_claude_usage(&transport, 1);

        claude_accounts(&state, &cookie, false).await;
        assert!(stored_row(&pool, &user.id, "acc_1").await.usage_snapshot_json.is_some());

        age_usage(&pool, "acc_1", 121_000).await;
        for _ in 0..2 {
            transport.expect(|_| Err(TransportError::Other("upstream down".into())));
        }

        let res = claude_accounts(&state, &cookie, false).await;
        assert!(res["accounts"][0]["error"].as_str().unwrap().contains("upstream down"));
        // One hiccup must not blank the bars for every device sharing this cache, and must not
        // leave the lock held.
        assert_eq!(res["accounts"][0]["usage"]["windows"][0]["utilization"], 10.0);
        let row = stored_row(&pool, &user.id, "acc_1").await;
        assert_eq!(read_usage_snapshot(&row).unwrap().windows[0]["utilization"], 10.0);
        assert!(row.usage_fetching_at.is_none());
    }

    #[tokio::test]
    async fn a_cached_reauth_account_stays_reauth() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("stored@example.com")).await;
        for _ in 0..2 {
            transport.expect(|_| Ok(UpstreamResponse::from_bytes(StatusCode::UNAUTHORIZED, Default::default(), "nope")));
        }

        let live = claude_accounts(&state, &cookie, false).await;
        assert_eq!(live["accounts"][0]["status"], "reauth");

        // The snapshot stores error/edgeBlocked precisely so the cached read re-derives the
        // same status instead of silently reporting "active".
        let cached = claude_accounts(&state, &cookie, false).await;
        assert_eq!(cached["accounts"][0]["status"], "reauth");
    }

    #[tokio::test]
    async fn an_exhausted_window_reads_limited_and_active_moves_to_the_next_account() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        // Higher priority sorts first — this is the pool's primary account.
        seed_account(&pool, &user.id, "acc_first", "claude-code", 9, account_meta("first@example.com")).await;
        seed_account(&pool, &user.id, "acc_second", "claude-code", 1, account_meta("second@example.com")).await;
        let resets_at = iso_from_ms(crate::app::now_ms() + 3 * 60 * 60 * 1000);
        let exhausted = json!({ "five_hour": { "utilization": 100, "resets_at": resets_at } });
        stub_claude(
            &transport,
            2,
            "u@example.com",
            Arc::new(AtomicUsize::new(0)),
            Arc::new(move |_| (StatusCode::OK, exhausted.clone())),
        );

        let both = claude_accounts(&state, &cookie, false).await;
        // Every account limited: nothing is Active, because nothing would serve a request
        // until a window resets (docs/providers.md § Routing module).
        let statuses: Vec<&str> =
            both["accounts"].as_array().unwrap().iter().map(|a| a["status"].as_str().unwrap()).collect();
        assert_eq!(statuses, vec!["limited", "limited"]);

        // Now only the primary is exhausted: Active moves to the account the ordered walk
        // would actually pick.
        sqlx::query("UPDATE upstream_accounts SET usage_snapshot_json = $1 WHERE id = 'acc_second'")
            .bind(
                json!({
                    "windows": [{ "label": "5h", "utilization": 41, "resets_at": resets_at }],
                    "account": {},
                    "error": null,
                    "stale": false,
                    "edgeBlocked": false,
                })
                .to_string(),
            )
            .execute(&pool)
            .await
            .unwrap();

        let mixed = claude_accounts(&state, &cookie, false).await;
        let rows: Vec<(&str, &str)> = mixed["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| (a["id"].as_str().unwrap(), a["status"].as_str().unwrap()))
            .collect();
        assert_eq!(rows, vec![("acc_first", "limited"), ("acc_second", "active")]);
    }

    #[tokio::test]
    async fn an_already_reset_window_is_not_a_limit_fact() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("stored@example.com")).await;
        // 100% but the reset is in the past: the skip self-expires even off a stale snapshot,
        // so this account is usable again.
        let past = iso_from_ms(crate::app::now_ms() - 1000);
        stub_claude(
            &transport,
            1,
            "u@example.com",
            Arc::new(AtomicUsize::new(0)),
            Arc::new(move |_| (StatusCode::OK, json!({ "five_hour": { "utilization": 100, "resets_at": past } }))),
        );

        let res = claude_accounts(&state, &cookie, false).await;
        assert_eq!(res["accounts"][0]["status"], "active");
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

    #[tokio::test]
    async fn the_accounts_list_carries_the_strategy_and_defaults_to_ordered() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;

        assert_eq!(claude_accounts(&state, &cookie, false).await["strategy"], "ordered");
        call(&state, request("PATCH", "/api/providers/claude-code", Some(&cookie), Some(json!({ "strategy": "ordered" })))).await;
        assert_eq!(claude_accounts(&state, &cookie, false).await["strategy"], "ordered");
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

    // --------------------------------- the Fable route on the Claude Code status dot

    const TEAM_STANDARD: &str = "default_raven";
    const TEAM_PREMIUM: &str = "default_claude_max_5x";

    fn plan(plan_type: &str, tier: &str) -> Value {
        json!({ "email": "seat@example.com", "plan_type": plan_type, "rate_limit_tier": tier })
    }

    fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    /// The profile stub carries no organization, so the seeded plan facts are what the route
    /// reads — the shape of a cached snapshot in production.
    #[tokio::test]
    async fn the_claude_code_dot_carries_the_fable_route() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let state = test_state(pool.clone(), transport.clone());
        let standard = plan("claude_team", TEAM_STANDARD);
        let max = plan("claude_max", TEAM_PREMIUM);
        let premium_team = plan("claude_team", TEAM_PREMIUM);
        let no_plan = account_meta("stored@example.com");
        // (case, rows in priority order as (id, plan facts, paused), the statuses they read)
        let cases = [
            (
                "a first seat without Fable, then the next eligible one",
                vec![("team", &standard, false), ("max_a", &max, false), ("max_b", &max, false)],
                vec!["active_no_fable", "active_fable", "standby"],
            ),
            (
                "a first seat with Fable is plain active, nothing below it active_fable",
                vec![("premium", &premium_team, false), ("max", &max, false)],
                vec!["active", "standby"],
            ),
            (
                "a paused Fable seat never takes active_fable",
                vec![("team", &standard, false), ("max_a", &max, true), ("max_b", &max, false)],
                vec!["active_no_fable", "benched", "active_fable"],
            ),
            (
                "a pool with no Fable seat has no purple row",
                vec![("team_a", &standard, false), ("team_b", &standard, false)],
                vec!["active_no_fable", "standby"],
            ),
            ("no stored plan facts fails open to plain active", vec![("fresh", &no_plan, false)], vec!["active"]),
        ];
        for (n, (case, rows, expected)) in cases.into_iter().enumerate() {
            let (user, cookie) = signed_in(&state, &format!("fable_{n}@example.com")).await;
            for (i, (id, meta, paused)) in rows.iter().enumerate() {
                let id = format!("{n}_{id}");
                seed_account(&pool, &user.id, &id, "claude-code", 15 - i as i32, (*meta).clone()).await;
                if *paused {
                    crate::pool::bench::mark_benched(&pool, &user.id, "claude-code", &id, 60_000, "429", state.now_ms())
                        .await
                        .unwrap();
                }
            }
            stub_claude_usage(&transport, rows.len(), "upstream@example.com");
            let json = claude_accounts(&state, &cookie, false).await;
            let read: Vec<(String, String)> = statuses(&json);
            let want: Vec<(String, String)> =
                rows.iter().zip(expected.iter()).map(|((id, _, _), status)| (format!("{n}_{id}"), status.to_string())).collect();
            assert_eq!(read, want, "{case}");
        }
    }

    #[tokio::test]
    async fn a_spent_fable_limit_moves_only_the_fable_route() {
        // REGRESSION (owner report 2026-12-07): Week 77% with Fable 100% read Limit reached and
        // the account served nothing. Fable's own cap gates Fable only (docs/providers.md
        // § Claude Code "Fable weekly limit"), so the row stays active for every other model
        // and Fable moves to the next account.
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "fable_spent@example.com").await;
        let max = plan("claude_max", TEAM_PREMIUM);
        seed_account(&pool, &user.id, "spent", "claude-code", 2, max.clone()).await;
        seed_account(&pool, &user.id, "fresh", "claude-code", 1, max).await;
        let reset = "2099-01-01T00:00:00Z";
        let week = json!({ "label": "Week", "utilization": 77, "resets_at": reset, "window_seconds": 604_800 });
        let fable = json!({ "label": "Fable", "utilization": 100, "resets_at": reset, "scope": "Fable", "window_seconds": 604_800 });
        seed_snapshot(&pool, "spent", json!([week, fable]), None, false).await;
        seed_snapshot(&pool, "fresh", json!([{ "label": "Week", "utilization": 10, "resets_at": reset }]), None, false).await;
        let json = claude_accounts(&state, &cookie, false).await;
        assert_eq!(
            statuses(&json),
            vec![("spent".to_string(), "active_no_fable".to_string()), ("fresh".to_string(), "active_fable".to_string())]
        );

        // A bench on the Fable scope alone (a 429 on a Fable request) reads the same way.
        seed_snapshot(&pool, "spent", json!([week]), None, false).await;
        crate::pool::bench::mark_scope_benched(&pool, &user.id, "claude-code", "spent", FABLE_QUOTA_SCOPE, 60_000, "429", state.now_ms())
            .await
            .unwrap();
        let json = claude_accounts(&state, &cookie, false).await;
        assert_eq!(
            statuses(&json),
            vec![("spent".to_string(), "active_no_fable".to_string()), ("fresh".to_string(), "active_fable".to_string())]
        );

        // Antigravity maps a claude-fable name to its "Other" scope; a full Other bar there is
        // not the Fable route, and its pool never shows the two Fable states.
        seed_account(&pool, &user.id, "ag_other", "antigravity", 2, account_meta("ag@example.com")).await;
        seed_account(&pool, &user.id, "ag_next", "antigravity", 1, account_meta("ag2@example.com")).await;
        let other = json!({ "label": "Other Week", "utilization": 100, "resets_at": reset, "scope": "Other" });
        seed_snapshot(&pool, "ag_other", json!([other]), None, false).await;
        seed_snapshot(&pool, "ag_next", json!([]), None, false).await;
        let res = call(&state, request("GET", "/api/providers/antigravity/accounts", Some(&cookie), None)).await;
        assert_eq!(
            statuses(&body_json(res).await),
            vec![("ag_other".to_string(), "active".to_string()), ("ag_next".to_string(), "standby".to_string())]
        );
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
                if req.url == AntigravityOAuth::TOKEN_URL {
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
        assert_eq!(credential.token_endpoint.as_deref(), Some(AntigravityOAuth::TOKEN_URL));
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
                if req.url == AntigravityOAuth::TOKEN_URL {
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

    // ------------------------------------------------ the pool extension's borrower view

    fn share_info() -> ShareInfo {
        ShareInfo { team_id: "team_1".into(), team_name: "Acme".into(), owner_label: "owner@example.com".into() }
    }

    fn borrowed_row(id: &str, owner: &str) -> AccountRow {
        AccountRow {
            id: id.into(),
            user_id: owner.into(),
            provider: "grok".into(),
            external_account_id: None,
            label: Some(id.into()),
            custom_label: None,
            priority: 1,
            encrypted_payload: encrypt_json(
                Some(TEST_TOKEN_KEY),
                &StoredCredential { access_token: format!("token-{id}"), ..Default::default() },
            )
            .unwrap(),
            account_meta_json: None,
            usage_snapshot_json: None,
            usage_fetched_at: None,
            usage_fetching_at: None,
            bench_until: None,
            bench_reason: None,
            bench_scopes_json: None,
            refreshing_at: None, refresh_failure_json: None, sign_in_rejected_at: None,
            edge_strikes: 0,
            edge_strike_at: None,
            allow_credits: false,
            strip_fast_mode: false,
            strip_claude_code_line: false,
            force_cache_ttl_1h: false,
            request_body_json: None,
            created_at: NOW.into(),
            updated_at: NOW.into(),
        }
    }

    /// A `PoolExtension` whose calls are recorded; every method defaults to "nothing shared".
    #[derive(Default)]
    struct FakeExtension {
        /// The provider the shared rows belong to; `None` means grok.
        shared_provider: Option<ProviderId>,
        shared: Vec<SharedAccount>,
        shared_with_usage: Option<Vec<SharedAccount>>,
        bars: Vec<UsageWindow>,
        set_shared_priority_ok: bool,
        calls: Mutex<Vec<(String, String, i32)>>,
    }

    #[async_trait]
    impl PoolExtension for FakeExtension {
        async fn list_shared(
            &self,
            _cx: &AppState,
            viewer_user_id: &str,
            provider: ProviderId,
            options: ListSharedOptions,
        ) -> anyhow::Result<Vec<SharedAccount>> {
            self.calls.lock().unwrap().push(("list_shared".into(), viewer_user_id.into(), options.usage as i32));
            if provider != self.shared_provider.unwrap_or(ProviderId::Grok) {
                return Ok(Vec::new());
            }
            if options.usage {
                if let Some(with_usage) = &self.shared_with_usage {
                    return Ok(with_usage.clone());
                }
            }
            Ok(self.shared.clone())
        }
        async fn reserve_attempt(
            &self,
            _cx: &AppState,
            _ctx: ReserveContext<'_>,
            _candidate: &RoutingCandidate,
        ) -> anyhow::Result<ReserveOutcome> {
            Ok(ReserveOutcome::Ungoverned)
        }
        async fn set_shared_priority(
            &self,
            _cx: &AppState,
            viewer_user_id: &str,
            account_id: &str,
            priority: i32,
        ) -> anyhow::Result<bool> {
            self.calls.lock().unwrap().push((format!("set_shared_priority:{account_id}"), viewer_user_id.into(), priority));
            Ok(self.set_shared_priority_ok)
        }
        async fn own_bars(
            &self,
            _cx: &AppState,
            viewer_user_id: &str,
            _provider: ProviderId,
            account_ids: &[String],
        ) -> anyhow::Result<HashMap<String, Vec<UsageWindow>>> {
            self.calls.lock().unwrap().push((format!("own_bars:{}", account_ids.join(",")), viewer_user_id.into(), 0));
            Ok(account_ids.iter().map(|id| (id.clone(), self.bars.clone())).collect())
        }
    }

    fn state_with_extension(pool: PgPool, transport: Arc<MockTransport>, ext: Arc<FakeExtension>) -> AppState {
        AppState::builder(test_config(), pool).transport(transport).pool_extension(Some(ext)).build()
    }

    async fn grok_accounts(state: &AppState, cookie: &str) -> Value {
        body_json(call(state, request("GET", "/api/providers/grok/accounts", Some(cookie), None)).await).await
    }

    #[tokio::test]
    async fn a_shared_row_is_listed_with_its_share_descriptor_and_no_usage_surface() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let mut row = borrowed_row("shared_1", "user_2");
        row.label = Some("owner-seat".into());
        row.strip_fast_mode = true;
        let ext = Arc::new(FakeExtension {
            shared: vec![SharedAccount { account: row, priority: 3, share: share_info(), usage: None }],
            ..Default::default()
        });
        let state = state_with_extension(pool.clone(), transport.clone(), ext);
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;
        // A borrower must never trigger the owner's usage probe: the transport has no handler,
        // so any request would panic.

        let json = grok_accounts(&state, &cookie).await;
        assert_eq!(json["accounts"].as_array().unwrap().len(), 1);
        assert_eq!(json["accounts"][0]["id"], "shared_1");
        assert_eq!(json["accounts"][0]["label"], "owner-seat");
        assert_eq!(json["accounts"][0]["usage"], Value::Null);
        assert_eq!(json["accounts"][0]["error"], Value::Null);
        assert_eq!(json["accounts"][0]["account"], Value::Null);
        assert_eq!(
            json["accounts"][0]["share"],
            json!({ "teamId": "team_1", "teamName": "Acme", "ownerLabel": "owner@example.com" })
        );
        // The owner's switches are the ones that apply to the row, so the borrower sees them.
        assert_eq!((json["accounts"][0]["strip_fast_mode"].clone(), json["accounts"][0]["strip_claude_code_line"].clone()), (json!(true), json!(false)));
        assert!(!json.to_string().contains("token-shared_1"));
        assert!(transport.requests().is_empty());
    }

    #[tokio::test]
    async fn the_extensions_own_bars_for_a_shared_row_are_passed_through_and_asked_for() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let windows = vec![UsageWindow {
            label: "Team · 100 requests / month".into(),
            utilization: Some(42.0),
            resets_at: None,
            value: None,
            scope: None,
            window_seconds: None,
        }];
        let ext = Arc::new(FakeExtension {
            shared_with_usage: Some(vec![SharedAccount {
                account: borrowed_row("shared_1", "user_2"),
                priority: 3,
                share: share_info(),
                usage: Some(AccountUsage { windows: windows.clone(), show_credits: false }),
            }]),
            ..Default::default()
        });
        let recorder = ext.clone();
        let state = state_with_extension(pool.clone(), transport.clone(), ext);
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;

        let json = grok_accounts(&state, &cookie).await;
        assert_eq!(json["accounts"][0]["id"], "shared_1");
        assert_eq!(json["accounts"][0]["usage"]["windows"][0]["label"], "Team · 100 requests / month");
        assert_eq!(json["accounts"][0]["usage"]["windows"][0]["utilization"], 42.0);
        assert!(recorder
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(name, viewer, usage)| name == "list_shared" && viewer == &user.id && *usage == 1));
    }

    #[tokio::test]
    async fn a_shared_codex_row_shows_credits_and_on_credits_only_where_the_extension_asks() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        let credits = json!({ "has_credits": true, "unlimited": false, "balance": "25.5" });
        // The owner opted in, Week is exhausted and the stored credits are usable: the router
        // keeps the row on credits for everyone.
        let mut row = borrowed_row("shared_codex", "user_2");
        row.provider = "codex".into();
        row.allow_credits = true;
        row.account_meta_json = Some(json!({ "email": "owner-seat@example.com", "credits": credits }).to_string());
        row.usage_snapshot_json = Some(
            json!({ "windows": [{ "label": "Week", "utilization": 100.0, "resets_at": "2999-01-01T00:00:00.000Z" }] })
                .to_string(),
        );
        let week = UsageWindow {
            label: "Week".into(),
            utilization: Some(100.0),
            resets_at: Some("2999-01-01T00:00:00.000Z".into()),
            value: None,
            scope: None,
            window_seconds: None,
        };
        let listed = |row: AccountRow, show_credits: bool, email: &'static str| {
            let provider = ProviderId::parse(&row.provider).unwrap();
            let ext = Arc::new(FakeExtension {
                shared_provider: Some(provider),
                shared_with_usage: Some(vec![SharedAccount {
                    account: row,
                    priority: 3,
                    share: share_info(),
                    usage: Some(AccountUsage { windows: vec![week.clone()], show_credits }),
                }]),
                ..Default::default()
            });
            let state = state_with_extension(pool.clone(), transport.clone(), ext);
            async move {
                let (_, cookie) = signed_in(&state, email).await;
                let uri = format!("/api/providers/{}/accounts", provider.as_str());
                body_json(call(&state, request("GET", &uri, Some(&cookie), None)).await).await["accounts"][0].clone()
            }
        };

        // Asked for: the row's own stored balance and the badge, and nothing else of the
        // identity blob, nor the opt-in.
        let shown = listed(row.clone(), true, "user_1@example.com").await;
        assert_eq!(shown["usage"]["credits"], credits);
        assert_eq!(shown["status"], "active");
        assert_eq!(shown["on_credits"], true);
        assert_eq!(shown["allow_credits"], false);
        assert_eq!(shown["account"], Value::Null);
        assert!(!shown.to_string().contains("owner-seat@example.com"));

        // Not asked for: neither, while the dot still follows the owner's routing.
        let hidden = listed(row.clone(), false, "user_3@example.com").await;
        assert!(hidden["usage"].get("credits").is_none());
        assert_eq!(hidden["status"], "active");
        assert_eq!(hidden["on_credits"], false);

        // The balance is Codex's: another provider's row never carries one, even when asked.
        let grok = listed(AccountRow { provider: "grok".into(), ..row.clone() }, true, "user_4@example.com").await;
        assert!(grok["usage"].get("credits").is_none());
        assert_eq!(grok["on_credits"], false);

        // Paused: the balance is still shown, but a row that routes nowhere is not on credits.
        let paused = AccountRow {
            bench_until: Some("2999-01-01T00:00:00.000Z".into()),
            bench_reason: Some("429".into()),
            ..row.clone()
        };
        let paused = listed(paused, true, "user_5@example.com").await;
        assert_eq!(paused["usage"]["credits"], credits);
        assert_eq!(paused["status"], "benched");
        assert_eq!(paused["on_credits"], false);

        // A borrower's page never probes the owner's account.
        assert!(transport.requests().is_empty());
    }

    #[tokio::test]
    async fn own_bars_are_placed_before_the_upstream_windows_without_touching_the_dot() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        // The viewer's own usage probe is allowed to fail; it must not decide the dot.
        for _ in 0..6 {
            transport.expect(|_| Ok(UpstreamResponse::from_bytes(StatusCode::INTERNAL_SERVER_ERROR, Default::default(), "upstream down")));
        }
        let bar = UsageWindow {
            label: "Request".into(),
            utilization: Some(100.0),
            resets_at: Some("2999-01-01T00:00:00.000Z".into()),
            value: Some("100 / 100".into()),
            scope: None,
            window_seconds: None,
        };
        let ext = Arc::new(FakeExtension { bars: vec![bar.clone()], ..Default::default() });
        let recorder = ext.clone();
        let state = state_with_extension(pool.clone(), transport.clone(), ext);
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "own_1", "grok", 1, account_meta("own@example.com")).await;

        let json = grok_accounts(&state, &cookie).await;
        assert!(recorder
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(name, viewer, _)| name == "own_bars:own_1" && viewer == &user.id));
        let windows = json["accounts"][0]["usage"]["windows"].as_array().unwrap();
        assert_eq!(windows[0]["label"], "Request");
        assert_eq!(windows[0]["value"], "100 / 100");
        // A full allowance bar is the pool extension's business; the routing dot still reads active.
        assert_eq!(json["accounts"][0]["status"], "active");
    }

    #[tokio::test]
    async fn the_list_follows_the_routers_merged_order_with_a_higher_shared_row_first() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        for _ in 0..6 {
            transport.expect(|req| {
                assert!(!req.url.contains("shared_1"), "shared rows are never probed");
                Ok(UpstreamResponse::from_bytes(StatusCode::INTERNAL_SERVER_ERROR, Default::default(), "upstream down"))
            });
        }
        let ext = Arc::new(FakeExtension {
            shared: vec![SharedAccount {
                account: borrowed_row("shared_1", "user_2"),
                priority: 9,
                share: share_info(),
                usage: None,
            }],
            ..Default::default()
        });
        let state = state_with_extension(pool.clone(), transport.clone(), ext);
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "own_1", "grok", 1, account_meta("own@example.com")).await;

        let json = grok_accounts(&state, &cookie).await;
        let rows: Vec<(&str, &str)> = json["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| (a["id"].as_str().unwrap(), a["status"].as_str().unwrap()))
            .collect();
        assert_eq!(rows, vec![("shared_1", "active"), ("own_1", "standby")]);
    }

    // ----------------------------------------------------------- mutations on a borrowed row

    fn borrowing_extension(ok: bool) -> Arc<FakeExtension> {
        Arc::new(FakeExtension {
            shared: vec![SharedAccount {
                account: borrowed_row("shared_1", "user_2"),
                priority: 3,
                share: share_info(),
                usage: None,
            }],
            set_shared_priority_ok: ok,
            ..Default::default()
        })
    }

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

    // --------------------------------------------------- status: "reauth" (sign-in expired)

    /// A fresh cached snapshot, so the list read serves it without any upstream call.
    async fn seed_snapshot(pool: &PgPool, id: &str, windows: Value, error: Option<&str>, edge_blocked: bool) {
        sqlx::query("UPDATE upstream_accounts SET usage_snapshot_json = $1, usage_fetched_at = $2 WHERE id = $3")
            .bind(
                json!({ "windows": windows, "account": {}, "error": error, "stale": error.is_some(), "edgeBlocked": edge_blocked })
                    .to_string(),
            )
            .bind(now_iso())
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
    }

    fn statuses(json: &Value) -> Vec<(String, String)> {
        json["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| (a["id"].as_str().unwrap().to_string(), a["status"].as_str().unwrap().to_string()))
            .collect()
    }

    #[tokio::test]
    async fn old_windows_kept_by_the_merge_do_not_hide_a_usage_401() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_1", "claude-code", 7, account_meta("seat@example.com")).await;
        // The dead-refresh-token shape: the snapshot merge kept the last good windows.
        seed_snapshot(&pool, "acc_1", json!([{ "label": "5h", "utilization": 10 }]), Some("usage 401"), false).await;

        let json = claude_accounts(&state, &cookie, false).await;
        assert_eq!(json["accounts"][0]["status"], "reauth");
        assert_eq!(json["accounts"][0]["error"], "usage 401");
        assert_eq!(json["accounts"][0]["usage"]["windows"][0]["utilization"], 10);
    }

    #[tokio::test]
    async fn a_401_bench_reads_reauth_while_other_benches_stay_benched() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let now = state.now_ms();
        for (id, priority, reason) in [("acc_401", 9, "401"), ("acc_429", 5, "429"), ("acc_ok", 1, "")] {
            seed_account(&pool, &user.id, id, "claude-code", priority, account_meta("seat@example.com")).await;
            seed_snapshot(&pool, id, json!([]), None, false).await;
            if !reason.is_empty() {
                crate::pool::bench::mark_benched(&pool, &user.id, "claude-code", id, 60_000, reason, now)
                    .await
                    .unwrap();
            }
        }

        let json = claude_accounts(&state, &cookie, false).await;
        assert_eq!(
            statuses(&json),
            pairs(&[("acc_401", "reauth"), ("acc_429", "benched"), ("acc_ok", "active")])
        );
    }

    /// What `sign_in_state` reads, written the way the refresh single-flight writes it.
    async fn seed_refresh_failure(pool: &PgPool, id: &str, status: Option<u16>, refused: bool, expires_in_ms: i64, now: i64) {
        let failure = crate::pool::sign_in::RefreshFailure {
            at: iso_from_ms(now),
            status,
            refused,
            expires_at: Some(iso_from_ms(now + expires_in_ms)),
        };
        sqlx::query("UPDATE upstream_accounts SET refresh_failure_json = $1 WHERE id = $2")
            .bind(serde_json::to_string(&failure).unwrap())
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
    }

    /// The report behind the sign-in columns: a 401 bench ran out and the row read active again
    /// with the sign-in still dead. The status follows the recorded refusal, not the bench, and
    /// Resume clears the bench without pretending the sign-in is back.
    #[tokio::test]
    async fn an_expired_sign_in_reads_reauth_with_or_without_a_running_bench() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let now = state.now_ms();
        for (id, priority) in [("acc_dead", 9), ("acc_ok", 1)] {
            seed_account(&pool, &user.id, id, "claude-code", priority, account_meta("seat@example.com")).await;
            seed_snapshot(&pool, id, json!([]), None, false).await;
        }
        crate::pool::sign_in::mark_sign_in_rejected(&pool, &user.id, "claude-code", "acc_dead", now).await.unwrap();
        // The bench that came with the 401 is already over.
        crate::pool::bench::mark_benched(&pool, &user.id, "claude-code", "acc_dead", 300_000, "401", now - 400_000)
            .await
            .unwrap();

        let json = claude_accounts(&state, &cookie, false).await;
        assert_eq!(statuses(&json), pairs(&[("acc_dead", "reauth"), ("acc_ok", "active")]));
        assert_eq!(json["accounts"][0]["benched"], false);
        assert_eq!(json["accounts"][0]["sign_in_expires_at"], Value::Null);

        // Upstream refuses it again: still reauth, and now there is a bench to resume.
        crate::pool::bench::mark_benched(&pool, &user.id, "claude-code", "acc_dead", 300_000, "401", now)
            .await
            .unwrap();
        let json = claude_accounts(&state, &cookie, false).await;
        assert_eq!((&json["accounts"][0]["status"], &json["accounts"][0]["benched"]), (&json!("reauth"), &json!(true)));

        let uri = "/api/providers/claude-code/accounts/acc_dead/unpause";
        assert_eq!(call(&state, request("POST", uri, Some(&cookie), None)).await.status(), StatusCode::OK);
        let json = claude_accounts(&state, &cookie, false).await;
        assert_eq!((&json["accounts"][0]["status"], &json["accounts"][0]["benched"]), (&json!("reauth"), &json!(false)));
        assert!(stored_row(&pool, &user.id, "acc_dead").await.sign_in_rejected_at.is_some(), "unpause is not a sign-in");

        // A request went through: the sign-in is back, and the row is the pool's first choice again.
        crate::pool::sign_in::clear_sign_in_failure(&pool, &user.id, "acc_dead", false).await.unwrap();
        let json = claude_accounts(&state, &cookie, false).await;
        assert_eq!(statuses(&json), pairs(&[("acc_dead", "active"), ("acc_ok", "standby")]));
    }

    /// A refused refresh while the old access token still works: the row keeps routing and says
    /// when it stops. A refresh that merely failed says nothing, and once the token has run out
    /// either one is an expired sign-in.
    #[tokio::test]
    async fn a_refused_refresh_reports_when_the_sign_in_stops_working() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        let now = state.now_ms();
        for (id, priority) in [("acc_refused", 9), ("acc_flaky", 5), ("acc_lapsed", 1)] {
            seed_account(&pool, &user.id, id, "claude-code", priority, account_meta("seat@example.com")).await;
            seed_snapshot(&pool, id, json!([]), None, false).await;
        }
        seed_refresh_failure(&pool, "acc_refused", Some(400), true, 1_200_000, now).await;
        // A 403 that does not name the grant is an edge or a client problem, not the sign-in.
        seed_refresh_failure(&pool, "acc_flaky", Some(403), false, 1_200_000, now).await;
        seed_refresh_failure(&pool, "acc_lapsed", Some(503), false, -1_000, now).await;

        let json = claude_accounts(&state, &cookie, false).await;
        assert_eq!(
            statuses(&json),
            pairs(&[("acc_refused", "active"), ("acc_flaky", "standby"), ("acc_lapsed", "reauth")])
        );
        assert_eq!(json["accounts"][0]["sign_in_expires_at"], iso_from_ms(now + 1_200_000).as_str());
        assert_eq!(json["accounts"][1]["sign_in_expires_at"], Value::Null);
        assert_eq!(json["accounts"][2]["sign_in_expires_at"], Value::Null);
    }

    #[tokio::test]
    async fn a_usage_429_or_an_edge_blocked_error_never_reads_reauth() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (user, cookie) = signed_in(&state, "user_1@example.com").await;
        seed_account(&pool, &user.id, "acc_429", "claude-code", 9, account_meta("a@example.com")).await;
        seed_snapshot(&pool, "acc_429", json!([{ "label": "5h", "utilization": 10 }]), Some("usage 429"), false).await;
        seed_account(&pool, &user.id, "acc_edge", "claude-code", 5, account_meta("b@example.com")).await;
        seed_snapshot(&pool, "acc_edge", json!([]), Some("usage 401 unauthorized"), true).await;

        let json = claude_accounts(&state, &cookie, false).await;
        assert_eq!(statuses(&json), pairs(&[("acc_429", "active"), ("acc_edge", "standby")]));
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
                if req.url == crate::auth::provider_oauth::ClaudeOAuth::TOKEN_URL {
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
