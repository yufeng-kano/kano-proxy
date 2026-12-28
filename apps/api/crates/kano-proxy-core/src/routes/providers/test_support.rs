//! Fixtures the route tests of this module share.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use crate::AppState;
use crate::auth::session::create_session;
use crate::crypto::token_crypto::encrypt_json;
use crate::db::accounts::{AccountRow, get_account, iso_from_ms};
use crate::db::test_support::{TEST_TOKEN_KEY, insert_user, test_config, test_router};
use crate::db::users::UserRow;
use crate::ids::now_iso;
use crate::pool::{ShareInfo, SharedAccount, StoredCredential};
use crate::pool::extension::{ListSharedOptions, PoolExtension, ReserveContext, ReserveOutcome};
use crate::providers::{ProviderId, UsageWindow};
use crate::routing::types::RoutingCandidate;
use crate::upstream::{MockTransport, UpstreamResponse};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt;

pub(super) const NOW: &str = "2026-01-01T00:00:00.000Z";

pub(super) async fn body_json(response: Response) -> Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

pub(super) async fn signed_in(state: &AppState, email: &str) -> (UserRow, String) {
    let user = insert_user(state.pool(), email).await;
    let (_, cookie) = create_session(state, &user.id, false).await.unwrap();
    (user, cookie.split(';').next().unwrap().to_string())
}

pub(super) fn request(method: &str, uri: &str, cookie: Option<&str>, body: Option<Value>) -> Request<Body> {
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

pub(super) async fn call(state: &AppState, req: Request<Body>) -> Response {
    test_router(state.clone()).oneshot(req).await.unwrap()
}

/// One `upstream_accounts` row with a known payload, a stored upstream label, and whatever
/// profile facts the case needs.
pub(super) async fn seed_account(pool: &PgPool, user_id: &str, id: &str, provider: &str, priority: i32, meta: Value) {
    seed_account_at(pool, user_id, id, provider, priority, meta, NOW).await
}

pub(super) async fn seed_account_at(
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

pub(super) fn account_meta(email: &str) -> Value {
    json!({ "email": email })
}

/// Answers the two concurrent GETs `claude-code`'s `fetch_usage` makes, by URL rather than
/// by call order, `rounds` times. `calls` counts only the usage reads — the whole point of
/// the server-side cache is how many of those reach upstream.
pub(super) fn stub_claude(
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
pub(super) fn stub_claude_usage(transport: &Arc<MockTransport>, rounds: usize, email: &str) -> Arc<AtomicUsize> {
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
pub(super) fn counting_claude_usage(transport: &Arc<MockTransport>, rounds: usize) -> Arc<AtomicUsize> {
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

pub(super) async fn stored_row(pool: &PgPool, user_id: &str, id: &str) -> AccountRow {
    get_account(pool, user_id, id).await.unwrap().unwrap()
}

pub(super) fn share_info() -> ShareInfo {
    ShareInfo { team_id: "team_1".into(), team_name: "Acme".into(), owner_label: "owner@example.com".into() }
}

pub(super) fn borrowed_row(id: &str, owner: &str) -> AccountRow {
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
pub(super) struct FakeExtension {
    /// The provider the shared rows belong to; `None` means grok.
    pub(super) shared_provider: Option<ProviderId>,
    pub(super) shared: Vec<SharedAccount>,
    pub(super) shared_with_usage: Option<Vec<SharedAccount>>,
    pub(super) bars: Vec<UsageWindow>,
    pub(super) set_shared_priority_ok: bool,
    pub(super) calls: Mutex<Vec<(String, String, i32)>>,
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

pub(super) fn state_with_extension(pool: PgPool, transport: Arc<MockTransport>, ext: Arc<FakeExtension>) -> AppState {
    AppState::builder(test_config(), pool).transport(transport).pool_extension(Some(ext)).build()
}

pub(super) async fn grok_accounts(state: &AppState, cookie: &str) -> Value {
    body_json(call(state, request("GET", "/api/providers/grok/accounts", Some(cookie), None)).await).await
}

pub(super) async fn claude_accounts(state: &AppState, cookie: &str, refresh: bool) -> Value {
    let uri = if refresh { "/api/providers/claude-code/accounts?refresh=true" } else { "/api/providers/claude-code/accounts" };
    body_json(call(state, request("GET", uri, Some(cookie), None)).await).await
}

pub(super) const TEAM_PREMIUM: &str = "default_claude_max_5x";

pub(super) fn plan(plan_type: &str, tier: &str) -> Value {
    json!({ "email": "seat@example.com", "plan_type": plan_type, "rate_limit_tier": tier })
}

/// A fresh cached snapshot, so the list read serves it without any upstream call.
pub(super) async fn seed_snapshot(pool: &PgPool, id: &str, windows: Value, error: Option<&str>, edge_blocked: bool) {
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

/// What `sign_in_state` reads, written the way the refresh single-flight writes it.
pub(super) async fn seed_refresh_failure(pool: &PgPool, id: &str, status: Option<u16>, refused: bool, expires_in_ms: i64, now: i64) {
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

pub(super) fn borrowing_extension(ok: bool) -> Arc<FakeExtension> {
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
