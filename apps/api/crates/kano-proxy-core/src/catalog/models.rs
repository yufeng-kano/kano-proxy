//! The model catalog for one user's bound providers (docs/api.md § Models, docs/cli.md § Model catalog).
//!
//! Builtin pools are queried live through their adapter (codex has no models endpoint, so it
//! contributes nothing — no invented catalog); custom providers are manual or live per
//! `models_mode`; CLI providers report their own list through the tunnel and are read straight
//! from storage. Nothing here fabricates a model.
//!
//! The one-hour `models:v1:<user>:<provider>` cache is kept (unlike the per-account usage
//! cache): the client-facing `/openai/v1/models` and `/anthropic/v1/models` are called by API
//! clients with no frontend cache. A failure is kept for a minute only. `force` bypasses both.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::app::now_ms;
use crate::db::accounts::{list_accounts, AccountRow};
use crate::db::cli::{exposed_cli_models, list_cli_providers};
use crate::db::custom_providers::{list_custom_providers, CustomProviderRow};
use crate::pool::acquire::{acquire, AcquiredAccount};
use crate::pool::bench::bench_until_from_row;
use crate::pool::extension::ListSharedOptions;
use crate::providers::registry::get_adapter;
use crate::providers::types::UpstreamModel;
use crate::providers::{ProviderId, PROVIDERS};
use crate::routing::candidates::{custom_provider_adapter, viewer_shared_cli, viewer_shared_custom};
use crate::utils::custom_provider::parse_manual_models;
use crate::AppState;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogModel {
    pub id: String,
    /// Builtin `ProviderId`, or a custom/CLI provider's slug.
    pub provider: String,
    pub upstream: String,
    pub display_name: String,
    pub owned_by: String,
}

impl CatalogModel {
    fn new(provider: &str, model: &UpstreamModel) -> Self {
        Self {
            id: format!("{provider}/{}", model.id),
            provider: provider.to_string(),
            upstream: model.id.clone(),
            display_name: model
                .display_name
                .clone()
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| model.id.clone()),
            owned_by: provider.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProviderModelsSection {
    pub provider: String,
    pub models: Vec<CatalogModel>,
    pub error: Option<String>,
}

impl ProviderModelsSection {
    fn fresh(provider: &str, models: Vec<CatalogModel>, error: Option<String>) -> Self {
        Self { provider: provider.to_string(), models, error }
    }

    fn from_cache(provider: &str, cached: CachedModels) -> Self {
        Self { provider: provider.to_string(), models: cached.models, error: cached.error }
    }
}

const MODELS_CACHE_TTL: Duration = Duration::from_secs(3600);

/// How long a failed read is kept: long enough that polling clients do not each reach a failing
/// upstream, short enough that the list is back soon after the upstream answers again.
const MODELS_ERROR_CACHE_TTL: Duration = Duration::from_secs(60);

/// Once the walk over a provider's accounts has run this long, no further account is asked. An
/// adapter gives one list request 10 s, so a single account that times out still leaves the next
/// one its turn, and an upstream that hangs for everyone is not asked once per account.
const ACCOUNT_WALK_BUDGET: Duration = Duration::from_secs(15);

/// The only error a borrower sees on a shared endpoint's section: no upstream text.
pub const SHARED_MODELS_ERROR: &str = "models unavailable";

/// `provider` is a builtin `ProviderId` or a custom provider's slug.
fn models_cache_key(user_id: &str, provider: &str) -> String {
    format!("models:v1:{user_id}:{provider}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedModels {
    models: Vec<CatalogModel>,
    error: Option<String>,
}

/// The cache expires entries itself, at the TTL they were written with, so a hit is always fresh.
async fn read_models_cache(cx: &AppState, user_id: &str, provider: &str) -> Option<CachedModels> {
    cx.cache().get_json(&models_cache_key(user_id, provider)).await
}

async fn write_models_cache(cx: &AppState, user_id: &str, provider: &str, models: Vec<CatalogModel>, error: Option<String>) {
    let ttl = if error.is_some() { MODELS_ERROR_CACHE_TTL } else { MODELS_CACHE_TTL };
    let snapshot = CachedModels { models, error };
    cx.cache().put_json(&models_cache_key(user_id, provider), &snapshot, ttl).await;
}

/// The bound, non-benched, decryptable accounts among `rows`, in order: the ones a live list can
/// be queried with. Lazy, so a credential is decrypted only when its turn comes.
fn usable_accounts<'a>(
    cx: &'a AppState,
    rows: impl IntoIterator<Item = AccountRow> + 'a,
) -> impl Iterator<Item = AcquiredAccount> + 'a {
    let now = now_ms();
    rows.into_iter()
        .filter(move |row| bench_until_from_row(row, now).is_none())
        .filter_map(move |row| acquire(cx, row).ok())
}

/// The live list of a builtin provider, from the first usable account that answers
/// (docs/providers.md § Catalog). `shared` are the rows a pool extension offers this viewer
/// (docs/extensions.md § "Pool extension"), asked only after the viewer's own rows; their
/// credential is decrypted here exactly like an own one and never returned to the client.
async fn fetch_provider_models(
    cx: &AppState,
    user_id: &str,
    provider: ProviderId,
    force: bool,
    shared: Vec<AccountRow>,
) -> ProviderModelsSection {
    let slug = provider.as_str();
    if !force {
        if let Some(cached) = read_models_cache(cx, user_id, slug).await {
            return ProviderModelsSection::from_cache(slug, cached);
        }
    }

    let adapter = get_adapter(provider);
    if !adapter.has_list_models() {
        return ProviderModelsSection::fresh(slug, Vec::new(), Some("provider has no listModels".into()));
    }

    let own = list_accounts(cx.pool(), user_id, slug).await.unwrap_or_default();
    let started = Instant::now();
    let mut first_error: Option<String> = None;
    for account in usable_accounts(cx, own.into_iter().chain(shared)) {
        // A refresh failure is not a catalog failure: the stored credential still gets a turn, and
        // the adapter reports whatever the upstream says about it.
        let account = match adapter.refresh_if_needed(cx, account.clone()).await {
            Ok(refreshed) => refreshed,
            Err(error) => {
                tracing::debug!(%error, provider = slug, "catalog credential refresh failed");
                account
            }
        };

        let result = adapter.list_models(cx, &account).await;
        let Some(error) = result.error else {
            let models: Vec<CatalogModel> = result.models.iter().map(|m| CatalogModel::new(slug, m)).collect();
            write_models_cache(cx, user_id, slug, models.clone(), None).await;
            return ProviderModelsSection::fresh(slug, models, None);
        };
        tracing::warn!(provider = slug, account_id = %account.row.id, %error, "account could not list its models");
        first_error.get_or_insert(error);
        if started.elapsed() >= ACCOUNT_WALK_BUDGET {
            break;
        }
    }

    // No usable account at all is not cached: the next read should see one as soon as it exists.
    if first_error.is_some() {
        write_models_cache(cx, user_id, slug, Vec::new(), first_error.clone()).await;
    }
    ProviderModelsSection::fresh(slug, Vec::new(), first_error)
}

/// manual → the stored manual list. auto → live `list_models` with an acquired key (same
/// cache as built-ins, keyed by the row's **owner** and slug, so a shared endpoint's owner and
/// borrowers read one entry); on failure, or when no usable key exists to query, fall back to
/// the manual list if non-empty, else empty. Never fabricates a catalog. `shared_account` is
/// the one key a shared endpoint lends; without it the caller's own rows are queried.
async fn fetch_custom_provider_models(
    cx: &AppState,
    row: &CustomProviderRow,
    shared_account: Option<AccountRow>,
    force: bool,
) -> ProviderModelsSection {
    let user_id = row.user_id.as_str();
    let manual_models = || -> Vec<CatalogModel> {
        parse_manual_models(row.manual_models_json.as_deref())
            .into_iter()
            .map(|id| CatalogModel::new(&row.slug, &UpstreamModel { id, display_name: None }))
            .collect()
    };

    if row.models_mode == "manual" {
        return ProviderModelsSection::fresh(&row.slug, manual_models(), None);
    }

    if !force {
        if let Some(cached) = read_models_cache(cx, user_id, &row.slug).await {
            return ProviderModelsSection::from_cache(&row.slug, cached);
        }
    }

    let rows = match shared_account {
        Some(account) => vec![account],
        None => list_accounts(cx.pool(), user_id, &row.slug).await.unwrap_or_default(),
    };
    let Some(account) = usable_accounts(cx, rows).next() else {
        // No usable key to query live — same "don't cache aggressively" policy as built-ins.
        return ProviderModelsSection::fresh(&row.slug, manual_models(), None);
    };

    let adapter = custom_provider_adapter(row);
    if !adapter.has_list_models() {
        return ProviderModelsSection::fresh(&row.slug, manual_models(), None);
    }

    let result = adapter.list_models(cx, &account).await;
    if let Some(error) = result.error {
        let fallback = manual_models();
        write_models_cache(cx, user_id, &row.slug, fallback.clone(), Some(error.clone())).await;
        return ProviderModelsSection::fresh(&row.slug, fallback, Some(error));
    }

    let models: Vec<CatalogModel> = result.models.iter().map(|m| CatalogModel::new(&row.slug, m)).collect();
    write_models_cache(cx, user_id, &row.slug, models.clone(), None).await;
    ProviderModelsSection::fresh(&row.slug, models, None)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ListModelsOptions {
    /// Bypass the one-hour cache (`?refresh=true`).
    pub force: bool,
}

pub struct UserModels {
    pub models: Vec<CatalogModel>,
    pub providers: Vec<ProviderModelsSection>,
}

impl UserModels {
    /// The `providers` rows of `GET /api/models` and `GET /cli/v1/models`: every section, and why
    /// it lists nothing when its list could not be read.
    pub fn provider_errors(&self) -> Vec<serde_json::Value> {
        self.providers.iter().map(|p| serde_json::json!({ "provider": p.provider, "error": p.error })).collect()
    }
}

/// Live models for a user. Only providers with bound accounts are queried.
pub async fn list_models_for_user(cx: &AppState, user_id: &str, opts: ListModelsOptions) -> UserModels {
    let mut sections: Vec<ProviderModelsSection> = Vec::new();

    for provider in PROVIDERS {
        // A builtin provider counts as bound when the viewer has rows of their own **or** rows
        // shared with them (docs/extensions.md § "Pool extension"); the shared credential
        // only ever leaves this process as an upstream Authorization header, never in the
        // response.
        let shared: Vec<AccountRow> = match cx.pool_extension() {
            Some(ext) => match ext.list_shared(cx, user_id, provider, ListSharedOptions::default()).await {
                Ok(rows) => rows.into_iter().map(|s| s.account).collect(),
                Err(error) => {
                    tracing::error!(%error, "pool extension listShared failed for the model catalog");
                    Vec::new()
                }
            },
            None => Vec::new(),
        };
        sections.push(fetch_provider_models(cx, user_id, provider, opts.force, shared).await);
    }

    for row in list_custom_providers(cx.pool(), user_id).await.unwrap_or_default() {
        sections.push(fetch_custom_provider_models(cx, &row, None, opts.force).await);
    }

    // CLI providers (docs/cli.md § Model catalog): one section per provider, straight from the
    // stored agent report with the expose filter applied at read time — no fetch, no cache, no
    // fabrication. An offline agent keeps showing its last real report; one that never connected
    // shows empty.
    for row in list_cli_providers(cx.pool(), user_id).await.unwrap_or_default() {
        let models = exposed_cli_models(row.models_json.as_deref(), row.model_filter_json.as_deref())
            .into_iter()
            .map(|id| CatalogModel::new(&row.slug, &UpstreamModel { id, display_name: None }))
            .collect();
        sections.push(ProviderModelsSection::fresh(&row.slug, models, None));
    }

    // Custom endpoints shared with the viewer (docs/extensions.md § "Pool extension"), each
    // queried with its shared key. One the viewer's own slug shadows is unreachable for them, so
    // it lists nothing.
    for shared in viewer_shared_custom(cx, user_id, ListSharedOptions::default()).await.unwrap_or_default() {
        if shared.shadowed {
            continue;
        }
        let endpoint = shared.endpoint;
        let mut section = fetch_custom_provider_models(cx, &endpoint.provider, Some(endpoint.account), opts.force).await;
        // The adapter's error text is the owner's to read: a connect error names their base
        // URL. It is replaced here, not in the cache entry the owner shares with borrowers.
        if section.error.is_some() {
            section.error = Some(SHARED_MODELS_ERROR.to_string());
        }
        sections.push(section);
    }

    // CLI providers shared with the viewer: the owner's stored report under the owner's expose
    // filter, exactly the section the owner reads. Nothing is fetched, so no error can leak.
    for shared in viewer_shared_cli(cx, user_id, ListSharedOptions::default()).await.unwrap_or_default() {
        if shared.shadowed {
            continue;
        }
        let row = shared.provider.provider;
        let models = exposed_cli_models(row.models_json.as_deref(), row.model_filter_json.as_deref())
            .into_iter()
            .map(|id| CatalogModel::new(&row.slug, &UpstreamModel { id, display_name: None }))
            .collect();
        sections.push(ProviderModelsSection::fresh(&row.slug, models, None));
    }

    // Model groups are deliberately absent here: each group is its own endpoint whose
    // /models lists its names (docs/api.md § Group endpoints).
    let models = sections.iter().flat_map(|s| s.models.iter().cloned()).collect();
    UserModels { models, providers: sections }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{skip_without_db, test_pool, test_state};
    use crate::pool::StoredCredential;
    use crate::upstream::{MockTransport, UpstreamResponse};
    use http::StatusCode;
    use serde_json::json;
    use sqlx::PgPool;

    async fn seed_user(pool: &PgPool) -> String {
        let user = crate::db::test_support::insert_user(pool, &format!("cat-{}@example.com", crate::ids::new_id(""))).await;
        user.id
    }

    async fn seed_custom_provider(
        pool: &PgPool,
        user_id: &str,
        slug: &str,
        format: &str,
        models_mode: &str,
        manual: Option<&str>,
    ) {
        let base = if format == "openai" { "https://upstream.example.com/v1" } else { "https://upstream.example.com" };
        sqlx::query(
            "INSERT INTO custom_providers (id, user_id, slug, name, format, base_url, models_mode,
                                           manual_models_json, sort_order, created_at, updated_at)
             VALUES ($1, $2, $3, $3, $4, $5, $6, $7, 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
        )
        .bind(format!("cprov_{user_id}_{slug}"))
        .bind(user_id)
        .bind(slug)
        .bind(format)
        .bind(base)
        .bind(models_mode)
        .bind(manual)
        .execute(pool)
        .await
        .expect("seed custom provider");
    }

    async fn seed_key(pool: &PgPool, user_id: &str, provider: &str) {
        crate::db::test_support::insert_account(
            pool,
            user_id,
            provider,
            &StoredCredential { access_token: "sk-test".into(), ..Default::default() },
        )
        .await;
    }

    fn section<'a>(sections: &'a [ProviderModelsSection], slug: &str) -> Option<&'a ProviderModelsSection> {
        sections.iter().find(|s| s.provider == slug)
    }

    fn ids(models: &[CatalogModel], slug: &str) -> Vec<String> {
        models.iter().filter(|m| m.provider == slug).map(|m| m.id.clone()).collect()
    }

    #[tokio::test]
    async fn manual_mode_returns_the_stored_list_without_ever_fetching() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        // A transport with no queued handler panics on any call, so "never fetches" is enforced.
        let state = test_state(pool, MockTransport::new());
        let user = seed_user(state.pool()).await;
        seed_custom_provider(
            state.pool(),
            &user,
            "manual-ep",
            "openai",
            "manual",
            Some(&json!(["model-a", "model-b"]).to_string()),
        )
        .await;
        seed_key(state.pool(), &user, "manual-ep").await;

        let out = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        assert_eq!(ids(&out.models, "manual-ep"), ["manual-ep/model-a", "manual-ep/model-b"]);
        assert_eq!(section(&out.providers, "manual-ep").unwrap().error, None);
    }

    #[tokio::test]
    async fn auto_mode_fetches_live_models_and_prefixes_ids_with_the_slug() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "data": [{ "id": "live-model" }] }));
        let state = test_state(pool, transport.clone());
        let user = seed_user(state.pool()).await;
        seed_custom_provider(state.pool(), &user, "auto-ep", "openai", "auto", None).await;
        seed_key(state.pool(), &user, "auto-ep").await;

        let out = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        assert_eq!(ids(&out.models, "auto-ep"), ["auto-ep/live-model"]);
        assert_eq!(transport.requests().len(), 1);
    }

    #[tokio::test]
    async fn auto_mode_caches_the_live_result_for_the_one_hour_window() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "data": [{ "id": "m1" }] }));
        let state = test_state(pool, transport.clone());
        let user = seed_user(state.pool()).await;
        seed_custom_provider(state.pool(), &user, "cached-ep", "openai", "auto", None).await;
        seed_key(state.pool(), &user, "cached-ep").await;

        list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        let second = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        assert_eq!(transport.requests().len(), 1, "the second call is served from the cache");
        assert_eq!(ids(&second.models, "cached-ep"), ["cached-ep/m1"]);
    }

    #[tokio::test]
    async fn the_cache_is_per_user_even_for_the_same_slug() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "data": [{ "id": "a" }] }));
        transport.respond_json(StatusCode::OK, json!({ "data": [{ "id": "b" }] }));
        let state = test_state(pool, transport.clone());
        let first = seed_user(state.pool()).await;
        let second = seed_user(state.pool()).await;
        for user in [&first, &second] {
            seed_custom_provider(state.pool(), user, "same-ep", "openai", "auto", None).await;
            seed_key(state.pool(), user, "same-ep").await;
        }

        let a = list_models_for_user(&state, &first, ListModelsOptions::default()).await;
        let b = list_models_for_user(&state, &second, ListModelsOptions::default()).await;
        assert_eq!(transport.requests().len(), 2, "the second user never reads the first user's entry");
        assert_eq!(ids(&a.models, "same-ep"), ["same-ep/a"]);
        assert_eq!(ids(&b.models, "same-ep"), ["same-ep/b"]);
        let again = list_models_for_user(&state, &first, ListModelsOptions::default()).await;
        assert_eq!(ids(&again.models, "same-ep"), ["same-ep/a"]);
        assert_eq!(transport.requests().len(), 2);
    }

    #[tokio::test]
    async fn force_bypasses_the_cache() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "data": [{ "id": "m1" }] }));
        transport.respond_json(StatusCode::OK, json!({ "data": [{ "id": "m2" }] }));
        let state = test_state(pool, transport.clone());
        let user = seed_user(state.pool()).await;
        seed_custom_provider(state.pool(), &user, "force-ep", "openai", "auto", None).await;
        seed_key(state.pool(), &user, "force-ep").await;

        list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        let refreshed =
            list_models_for_user(&state, &user, ListModelsOptions { force: true }).await;
        assert_eq!(transport.requests().len(), 2);
        assert_eq!(ids(&refreshed.models, "force-ep"), ["force-ep/m2"]);
    }

    #[tokio::test]
    async fn an_auto_mode_failure_falls_back_to_a_non_empty_manual_list() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.expect(|_| {
            Ok(UpstreamResponse::from_bytes(StatusCode::INTERNAL_SERVER_ERROR, Default::default(), "server error"))
        });
        let state = test_state(pool, transport.clone());
        let user = seed_user(state.pool()).await;
        seed_custom_provider(
            state.pool(),
            &user,
            "fallback-ep",
            "openai",
            "auto",
            Some(&json!(["manual-fallback"]).to_string()),
        )
        .await;
        seed_key(state.pool(), &user, "fallback-ep").await;

        let out = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        assert_eq!(ids(&out.models, "fallback-ep"), ["fallback-ep/manual-fallback"]);
        assert_eq!(section(&out.providers, "fallback-ep").unwrap().error.as_deref(), Some("models 500"));
    }

    #[tokio::test]
    async fn an_auto_mode_failure_with_no_manual_list_returns_empty_never_fabricated() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.expect(|_| {
            Ok(UpstreamResponse::from_bytes(StatusCode::INTERNAL_SERVER_ERROR, Default::default(), "server error"))
        });
        let state = test_state(pool, transport);
        let user = seed_user(state.pool()).await;
        seed_custom_provider(state.pool(), &user, "empty-ep", "openai", "auto", None).await;
        seed_key(state.pool(), &user, "empty-ep").await;

        let out = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        assert!(ids(&out.models, "empty-ep").is_empty());
    }

    #[tokio::test]
    async fn auto_mode_with_no_usable_account_falls_back_to_the_manual_list_without_fetching() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool, MockTransport::new());
        let user = seed_user(state.pool()).await;
        seed_custom_provider(
            state.pool(),
            &user,
            "no-key-ep",
            "anthropic",
            "auto",
            Some(&json!(["manual-only"]).to_string()),
        )
        .await;
        // No account row at all.

        let out = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        assert_eq!(ids(&out.models, "no-key-ep"), ["no-key-ep/manual-only"]);
    }

    #[tokio::test]
    async fn a_benched_or_undecryptable_account_is_never_used_to_query() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool, MockTransport::new());
        let user = seed_user(state.pool()).await;
        seed_custom_provider(state.pool(), &user, "benched-ep", "openai", "auto", None).await;
        seed_key(state.pool(), &user, "benched-ep").await;
        sqlx::query("UPDATE upstream_accounts SET bench_until = $1 WHERE user_id = $2")
            .bind(crate::db::accounts::iso_from_ms(now_ms() + 600_000))
            .bind(&user)
            .execute(state.pool())
            .await
            .unwrap();

        // The transport has no handler, so any live call would panic.
        let out = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        assert!(ids(&out.models, "benched-ep").is_empty());
    }

    #[tokio::test]
    async fn an_anthropic_format_provider_queries_base_v1_models() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "data": [{ "id": "claude-3" }] }));
        let state = test_state(pool, transport.clone());
        let user = seed_user(state.pool()).await;
        seed_custom_provider(state.pool(), &user, "claude-like", "anthropic", "auto", None).await;
        seed_key(state.pool(), &user, "claude-like").await;

        list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        assert_eq!(transport.requests()[0].url, "https://upstream.example.com/v1/models");
    }

    #[tokio::test]
    async fn cli_providers_report_their_own_list_with_the_expose_filter_applied() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool, MockTransport::new());
        let user = seed_user(state.pool()).await;
        sqlx::query(
            "INSERT INTO cli_providers (id, user_id, slug, name, format, models_json, model_filter_json,
                                        sort_order, created_at, updated_at)
             VALUES ('cli_1', $1, 'laptop', 'laptop', 'openai', $2, $3, 0,
                     '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
        )
        .bind(&user)
        .bind(json!(["a", "b", "c"]).to_string())
        .bind(json!(["a", "c"]).to_string())
        .execute(state.pool())
        .await
        .unwrap();

        let out = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        assert_eq!(ids(&out.models, "laptop"), ["laptop/a", "laptop/c"]);
        let section = section(&out.providers, "laptop").unwrap();
        assert_eq!(section.error, None);
    }

    /// A CLI provider lent by a pool extension lists the owner's stored report under the owner's
    /// expose filter, unless the viewer's own slug shadows it.
    #[tokio::test]
    async fn a_shared_cli_provider_lists_the_owners_exposed_report() {
        use crate::pool::extension::test_support::owner_cli;
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let owner = crate::db::test_support::insert_user(&pool, "owner@example.com").await;
        let lent = owner_cli(&pool, &owner.id, "team-box", "openai", &["a", "b", "c"]).await;
        sqlx::query("UPDATE cli_providers SET model_filter_json = $1 WHERE id = $2")
            .bind(json!(["a", "c"]).to_string())
            .bind(&lent.provider.id)
            .execute(&pool)
            .await
            .unwrap();
        let lent = crate::pool::extension::SharedCliProvider {
            provider: crate::db::cli::get_cli_provider_by_id(&pool, &owner.id, &lent.provider.id).await.unwrap().unwrap(),
            ..lent
        };
        let state = crate::pool::extension::test_support::state_with_extension(
            pool,
            MockTransport::new(),
            crate::pool::extension::test_support::SharedCustomExtension::lending_cli(vec![lent]),
        );
        let user = seed_user(state.pool()).await;

        let out = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        assert_eq!(ids(&out.models, "team-box"), ["team-box/a", "team-box/c"]);

        sqlx::query(
            "INSERT INTO cli_providers (id, user_id, slug, name, format, sort_order, created_at, updated_at)
             VALUES ('cli_own', $1, 'team-box', 'mine', 'openai', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
        )
        .bind(&user)
        .execute(state.pool())
        .await
        .unwrap();
        let out = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        assert!(ids(&out.models, "team-box").is_empty(), "a shadowed share lists nothing; the own section is empty");
        assert_eq!(out.providers.iter().filter(|p| p.provider == "team-box").count(), 1);
    }

    #[tokio::test]
    async fn model_groups_are_absent_from_the_shared_catalog() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool, MockTransport::new());
        let user = seed_user(state.pool()).await;
        sqlx::query(
            "INSERT INTO model_groups (id, user_id, name, slug, strategy, created_at, updated_at)
             VALUES ('mgrp_1', $1, 'opus', 'team', 'ordered', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
        )
        .bind(&user)
        .execute(state.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO model_group_models (id, user_id, group_id, name, targets_json, created_at, updated_at)
             VALUES ('mgmodel_1', $1, 'mgrp_1', 'opus', $2, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
        )
        .bind(&user)
        .bind(json!(["claude-code/claude-opus-5"]).to_string())
        .execute(state.pool())
        .await
        .unwrap();

        let out = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        assert!(out.models.iter().all(|m| m.id != "opus"));
        assert!(out.models.iter().all(|m| m.provider != "group"));
        assert!(section(&out.providers, "group").is_none());
        // A group is never expanded into its targets either.
        assert!(out.models.iter().all(|m| m.id != "claude-code/claude-opus-5"));
    }

    #[tokio::test]
    async fn every_builtin_pool_gets_a_section_even_with_nothing_bound() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool, MockTransport::new());
        let user = seed_user(state.pool()).await;
        let out = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        let mut provider_ids: Vec<String> = out.providers.iter().map(|s| s.provider.clone()).collect();
        provider_ids.sort();
        assert_eq!(provider_ids, ["antigravity", "claude-code", "codex", "grok", "opencode-go"]);
        assert!(out.models.is_empty(), "nothing bound means nothing listed, never an invented catalog");
    }

    // ------------------------------------------- custom endpoints shared through the extension

    use crate::pool::extension::test_support::{owner_endpoint, state_with_extension, SharedCustomExtension};

    fn lending_state(pool: PgPool, transport: std::sync::Arc<MockTransport>, lent: Vec<crate::pool::extension::SharedCustomProvider>) -> AppState {
        state_with_extension(pool, transport, SharedCustomExtension::lending(lent))
    }

    #[tokio::test]
    async fn a_shared_endpoint_lists_under_its_slug_with_the_shared_key_and_the_owners_cache_entry() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.respond_json(StatusCode::OK, json!({ "data": [{ "id": "live-model" }] }));
        let owner = seed_user(&pool).await;
        let lent = owner_endpoint(&pool, &owner, "team-gw", "openai", "https://owner.example.com/v1", None).await;
        let state = lending_state(pool.clone(), transport.clone(), vec![lent]);
        let borrower = seed_user(&pool).await;

        let out = list_models_for_user(&state, &borrower, ListModelsOptions::default()).await;
        assert_eq!(ids(&out.models, "team-gw"), ["team-gw/live-model"]);
        let calls = transport.requests();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].url, "https://owner.example.com/v1/models");
        assert_eq!(calls[0].header("authorization"), Some("Bearer sk-owner-team-gw"));

        // The owner reads the entry the borrower filled (the transport has nothing queued, so a
        // live call would panic).
        let own = list_models_for_user(&state, &owner, ListModelsOptions::default()).await;
        assert_eq!(ids(&own.models, "team-gw"), ["team-gw/live-model"]);
    }

    #[tokio::test]
    async fn a_manual_shared_endpoint_lists_its_stored_models_and_an_own_slug_shadows_one() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let owner = seed_user(&pool).await;
        let manual = owner_endpoint(&pool, &owner, "manual-gw", "openai", "https://owner.example.com/v1", Some(&["m1"])).await;
        let dup = owner_endpoint(&pool, &owner, "dup-gw", "openai", "https://owner.example.com/v1", Some(&["theirs"])).await;
        // Any live call would panic: nothing is queued.
        let state = lending_state(pool.clone(), MockTransport::new(), vec![manual, dup]);
        let borrower = seed_user(&pool).await;
        seed_custom_provider(&pool, &borrower, "dup-gw", "openai", "manual", Some(&json!(["own"]).to_string())).await;

        let out = list_models_for_user(&state, &borrower, ListModelsOptions::default()).await;
        assert_eq!(ids(&out.models, "manual-gw"), ["manual-gw/m1"]);
        assert_eq!(ids(&out.models, "dup-gw"), ["dup-gw/own"]);
        assert_eq!(out.providers.iter().filter(|s| s.provider == "dup-gw").count(), 1);
    }

    #[tokio::test]
    async fn a_shared_endpoints_failure_reaches_the_borrower_without_any_upstream_text() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.expect(|_| {
            Err(crate::upstream::TransportError::Connect(
                "error sending request for url (https://owner-gateway.internal/v1/models)".into(),
            ))
        });
        let owner = seed_user(&pool).await;
        let lent = owner_endpoint(&pool, &owner, "team-gw", "openai", "https://owner-gateway.internal/v1", None).await;
        let state = lending_state(pool.clone(), transport, vec![lent]);
        let borrower = seed_user(&pool).await;

        let out = list_models_for_user(&state, &borrower, ListModelsOptions::default()).await;
        let borrowed = section(&out.providers, "team-gw").unwrap();
        assert_eq!(borrowed.error.as_deref(), Some(SHARED_MODELS_ERROR));
        assert!(!format!("{:?}", out.providers).contains("owner-gateway"));

        // The owner reads the same cache entry (a second live call would panic) and keeps the
        // real text.
        let own = list_models_for_user(&state, &owner, ListModelsOptions::default()).await;
        let theirs = section(&own.providers, "team-gw").unwrap();
        assert!(theirs.error.as_deref().unwrap().contains("owner-gateway.internal"));
    }

    // ------------------------------------------- one refused account among several

    fn token(access_token: &str) -> StoredCredential {
        StoredCredential { access_token: access_token.into(), ..Default::default() }
    }

    fn refuse(transport: &MockTransport) {
        transport.respond_json(
            StatusCode::FORBIDDEN,
            json!({ "type": "error", "error": { "type": "permission_error", "message": "not allowed for this organization" } }),
        );
    }

    #[tokio::test]
    async fn an_account_the_upstream_refuses_is_passed_over_for_the_next_one() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        refuse(&transport);
        transport.respond_json(StatusCode::OK, json!({ "data": [{ "id": "claude-opus-5" }] }));
        let state = test_state(pool, transport.clone());
        let user = seed_user(state.pool()).await;
        let refused = crate::db::test_support::insert_account(state.pool(), &user, "claude-code", &token("refused")).await;
        crate::db::test_support::insert_account(state.pool(), &user, "claude-code", &token("working")).await;
        sqlx::query("UPDATE upstream_accounts SET priority = 2 WHERE id = $1").bind(&refused.id).execute(state.pool()).await.unwrap();

        let out = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        assert_eq!(ids(&out.models, "claude-code"), ["claude-code/claude-opus-5"]);
        assert_eq!(section(&out.providers, "claude-code").unwrap().error, None);
        let asked: Vec<String> = transport.requests().iter().map(|r| r.header("authorization").unwrap().to_string()).collect();
        assert_eq!(asked, ["Bearer refused", "Bearer working"], "pool order");
        // The catalog says nothing about whether the account serves requests, so it is not benched.
        let row = crate::db::accounts::get_account(state.pool(), &user, &refused.id).await.unwrap().unwrap();
        assert_eq!(row.bench_until, None);

        let again = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
        assert_eq!(ids(&again.models, "claude-code"), ["claude-code/claude-opus-5"], "cached: nothing is queued for a third call");
    }

    #[tokio::test]
    async fn a_shared_account_lists_the_models_when_the_viewers_own_is_refused() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        refuse(&transport);
        transport.respond_json(StatusCode::OK, json!({ "data": [{ "id": "claude-opus-5" }] }));
        let owner = seed_user(&pool).await;
        let lent = crate::pool::extension::SharedAccount {
            account: crate::db::test_support::insert_account(&pool, &owner, "claude-code", &token("lent")).await,
            priority: 0,
            share: crate::pool::extension::test_support::share_info(),
            usage: None,
        };
        let extension = SharedCustomExtension { accounts: std::sync::Mutex::new(vec![lent]), ..Default::default() };
        let state = state_with_extension(pool.clone(), transport, std::sync::Arc::new(extension));
        let viewer = seed_user(&pool).await;
        crate::db::test_support::insert_account(&pool, &viewer, "claude-code", &token("own")).await;

        let out = list_models_for_user(&state, &viewer, ListModelsOptions::default()).await;
        assert_eq!(ids(&out.models, "claude-code"), ["claude-code/claude-opus-5"]);
        assert_eq!(section(&out.providers, "claude-code").unwrap().error, None);
    }

    #[tokio::test]
    async fn when_every_account_fails_the_first_ones_error_is_reported_and_kept() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let transport = MockTransport::new();
        transport.expect(|_| Ok(UpstreamResponse::from_bytes(StatusCode::SERVICE_UNAVAILABLE, Default::default(), "")));
        refuse(&transport);
        let state = test_state(pool, transport.clone());
        let user = seed_user(state.pool()).await;
        for access_token in ["a", "b"] {
            crate::db::test_support::insert_account(state.pool(), &user, "claude-code", &token(access_token)).await;
        }

        for _ in 0..2 {
            let out = list_models_for_user(&state, &user, ListModelsOptions::default()).await;
            assert!(ids(&out.models, "claude-code").is_empty());
            assert_eq!(section(&out.providers, "claude-code").unwrap().error.as_deref(), Some("models 503"));
        }
        assert_eq!(transport.requests().len(), 2, "the second read is served from the cache");
    }

    #[test]
    fn client_model_ids_use_the_provider_slash_upstream_shape() {
        let model = CatalogModel::new("claude-code", &UpstreamModel { id: "claude-opus-4-6".into(), display_name: None });
        assert_eq!(model.id, "claude-code/claude-opus-4-6");
        assert_eq!(model.display_name, "claude-opus-4-6");
        assert_eq!(model.owned_by, "claude-code");
        let named = CatalogModel::new("grok", &UpstreamModel { id: "grok-4.5".into(), display_name: Some("Grok".into()) });
        assert_eq!(named.display_name, "Grok");
    }
}
