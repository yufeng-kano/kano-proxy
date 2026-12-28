//! `GET /:provider/accounts`: the pool in routing order, each account with its usage and the
//! status dot that says where the next request goes.

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures::stream::{self, StreamExt};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::{invalid_provider, meta_object, shared_accounts};
use crate::auth::session::SessionUser;
use crate::db::accounts::{
    account_profile_meta, acquire_usage_lock, is_usage_fresh, iso_from_ms, list_accounts, read_usage_snapshot,
    AccountRow, UsageSnapshot,
};
use crate::db::provider_settings::get_provider_strategy;
use crate::http::errors::internal_error;
use crate::pool::bench::{bench_until_from_row, scope_bench_until_from_row};
use crate::pool::extension::ListSharedOptions;
use crate::pool::sign_in::{sign_in_end_notice, sign_in_state, SignIn};
use crate::pool::{ShareInfo, SharedAccount, StoredCredential};
use crate::providers::claude_code::{FABLE_MODEL_PREFIX, FABLE_QUOTA_SCOPE};
use crate::providers::registry::get_adapter;
use crate::providers::types::{DynAdapter, UsageWindow};
use crate::providers::usage_refresh::fetch_and_persist_usage;
use crate::providers::ProviderId;
use crate::routing::facts::{credits_usable, usage_window_unusable_until, windows_unusable_until};
use crate::AppState;

#[derive(Debug, Deserialize, Default)]
pub(super) struct AccountsQuery {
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
    share: Option<ShareInfo>,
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

pub(super) async fn list(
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

    let pool = PoolView {
        state: &state,
        provider,
        adapter,
        fable_scope: (provider == ProviderId::ClaudeCode).then_some(FABLE_QUOTA_SCOPE),
        now,
    };
    let mut accounts: Vec<AccountView> = rows.iter().zip(usages).map(|(row, usage)| pool.own(row, usage)).collect();
    pool.add_own_bars(user_id, &mut accounts).await;
    // Rows shared with the viewer. **No usage surface of the core's own**: probe errors and the
    // upstream identity blob belong to the owner's page, nothing here ever triggers an upstream
    // usage call for someone else's account, and what the borrower does see is what the
    // extension hands them.
    let shared = shared_accounts(&state, user_id, Some(provider), ListSharedOptions { usage: true }).await;
    accounts.extend(shared.iter().map(|shared| pool.borrowed(shared)));

    // The router's own order: it merges shared rows into the pool by priority, then newest. The
    // list is returned in it too, so the first row is the one the page calls Primary.
    accounts.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| b.created_at.cmp(&a.created_at)));
    assign_dot(&mut accounts);

    // The pool's routing strategy (docs/providers.md § Routing module) — no separate read
    // route; `PATCH /api/providers/:provider` is the only writer.
    let Ok(strategy) = get_provider_strategy(state.pool(), user_id, provider.as_str()).await else {
        return internal_error();
    };
    let accounts: Vec<Value> = accounts.iter().map(AccountView::to_json).collect();
    Json(json!({ "accounts": accounts, "strategy": strategy })).into_response()
}

/// What every row of one list is read against.
struct PoolView<'a> {
    state: &'a AppState,
    provider: ProviderId,
    adapter: DynAdapter,
    /// The scope a claude-fable request draws on. Claude Code only: another provider's scope for
    /// that name (Antigravity reads it as "Other") has nothing to do with the Fable route.
    fable_scope: Option<&'static str>,
    now: i64,
}

impl PoolView<'_> {
    fn own(&self, row: &AccountRow, usage: OwnUsage) -> AccountView {
        let now = self.now;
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
            // Provisional only: [`assign_dot`] sets active / standby / limited.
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
                SignIn::Ok => stated_sign_in_end(self.state, self.provider, row, now).map(iso_from_ms),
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
        let windows = view.usage_windows.as_deref().unwrap_or_default();
        let fable_spent = self.fable_scope.is_some_and(|scope| windows_unusable_until(windows, Some(scope), now).is_some());
        view.serves_fable = self.serves_fable(row, view.account.as_ref(), fable_spent);
        view
    }

    /// The pool extension's own bars on the viewer's own rows (an allowance on an account they
    /// lend out), placed before the upstream windows. Added after `limited_until` was read so
    /// they never colour the routing dot.
    async fn add_own_bars(&self, user_id: &str, accounts: &mut [AccountView]) {
        let Some(ext) = self.state.pool_extension().filter(|_| !accounts.is_empty()) else { return };
        let ids: Vec<String> = accounts.iter().map(|a| a.id.clone()).collect();
        let extra: HashMap<String, Vec<UsageWindow>> =
            ext.own_bars(self.state, user_id, self.provider, &ids).await.unwrap_or_default();
        for account in accounts {
            let Some(bars) = extra.get(&account.id).filter(|b| !b.is_empty()) else { continue };
            let mut windows = windows_json(bars);
            windows.extend(account.usage_windows.take().unwrap_or_default());
            account.usage_windows = Some(windows);
        }
    }

    fn borrowed(&self, shared: &SharedAccount) -> AccountView {
        let now = self.now;
        let row = &shared.account;
        // The extension decides whether this borrower sees the owner's credits; the balance is
        // the row's own stored facts, and Codex's alone (docs/extensions.md § Pool extension).
        let show_credits = self.adapter.supports_credit_spillover() && shared.usage.as_ref().is_some_and(|u| u.show_credits);
        let usage_credits = show_credits
            .then(|| account_profile_meta(row).and_then(|meta| meta.get("credits").cloned()).filter(Value::is_object))
            .flatten();
        // As on an own row: an account-wide window is exhausted, yet the router's own rule keeps
        // the row usable, which only its credits can.
        let limited = usage_window_unusable_until(row, None, now);
        let exhausted = read_usage_snapshot(row).and_then(|s| windows_unusable_until(&s.windows, None, now));
        let on_credits = usage_credits.is_some() && exhausted.is_some() && limited.is_none();
        let benched = bench_until_from_row(row, now).is_some();
        AccountView {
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
            serves_fable: self.serves_fable(
                row,
                account_profile_meta(row).as_ref(),
                self.fable_scope.is_some_and(|scope| usage_window_unusable_until(row, Some(scope), now).is_some()),
            ),
        }
    }

    /// Whether the router would pick the row for a claude-fable request (docs/providers.md
    /// § Claude Code "Fable weekly limit"): a seat with Fable, whose Fable scope is neither spent
    /// nor benched. Always true for an adapter without either rule.
    fn serves_fable(&self, row: &AccountRow, account: Option<&Map<String, Value>>, fable_spent: bool) -> bool {
        let benched =
            self.fable_scope.is_some_and(|scope| scope_bench_until_from_row(row, scope, self.now).is_some());
        self.adapter.supports_model(account, FABLE_MODEL_PREFIX) && !fable_spent && !benched
    }
}

/// The dot says where a request goes right now, so it is the router's own walk over the same
/// stored facts, in the router's order: an exhausted usage window is "limited", not active, and
/// "active" lands on the first account the walk would actually pick. A Claude Code pool carries
/// the Fable route on the same dot (docs/admin-ui.md § Providers page).
fn assign_dot(accounts: &mut [AccountView]) {
    let mut routed = false;
    let mut fable_routed = false;
    for account in accounts {
        if account.status == "benched" || account.status == "reauth" {
            // Not routing at all, so not routing on credits either.
            account.on_credits = false;
        } else if account.limited_until.is_some() {
            account.status = "limited";
        } else if !routed {
            routed = true;
            fable_routed = account.serves_fable;
            account.status = if account.serves_fable { "active" } else { "active_no_fable" };
        } else if account.serves_fable && !fable_routed {
            fable_routed = true;
            account.status = "active_fable";
        } else {
            account.status = "standby";
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::test_support::*;
    use axum::http::StatusCode;
    use crate::crypto::token_crypto::encrypt_json;
    use crate::ids::now_iso;
    use crate::db::test_support::{TEST_TOKEN_KEY, skip_without_db, test_pool, test_state};
    use crate::providers::AccountUsage;
    use crate::upstream::{MockTransport, TransportError, UpstreamRequest, UpstreamResponse};
    use sqlx::PgPool;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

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

    // --------------------------------------------------- GET /:provider/accounts usage cache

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

    #[tokio::test]
    async fn the_accounts_list_carries_the_strategy_and_defaults_to_ordered() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool.clone(), MockTransport::new());
        let (_, cookie) = signed_in(&state, "user_1@example.com").await;

        assert_eq!(claude_accounts(&state, &cookie, false).await["strategy"], "ordered");
        call(&state, request("PATCH", "/api/providers/claude-code", Some(&cookie), Some(json!({ "strategy": "ordered" })))).await;
        assert_eq!(claude_accounts(&state, &cookie, false).await["strategy"], "ordered");
    }

    // --------------------------------- the Fable route on the Claude Code status dot

    const TEAM_STANDARD: &str = "default_raven";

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

    // ------------------------------------------------ the pool extension's borrower view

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

    // --------------------------------------------------- status: "reauth" (sign-in expired)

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
}
